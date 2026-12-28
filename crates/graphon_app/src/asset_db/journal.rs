//! Incremental, checksummed persistence for changes to the asset index.
//! The full snapshot remains authoritative; journal mutations replay over it.
//! A torn final append is ignored and truncated on the next editor startup.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{AssetDatabase, AssetEntry};

/// Journal batches were introduced without changing the snapshot record layout.
const JOURNAL_SCHEMA: u32 = 3;
const MAX_MUTATION_BYTES: usize = 4 * 1024 * 1024;
const COMPACT_AFTER_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", content = "value")]
pub(super) enum IndexMutation {
    Upsert(AssetEntry),
    Remove(String),
    Move {
        from: String,
        entry: AssetEntry,
    },
    /// A subtree update is replayed atomically as one checksummed journal entry.
    Batch(Vec<IndexMutation>),
}

#[derive(Serialize, Deserialize)]
struct JournalRecord {
    schema: u32,
    mutation: IndexMutation,
}

fn journal_path(root: &Path) -> std::path::PathBuf {
    AssetDatabase::index_path(root).with_extension("yaml.journal")
}

pub(super) fn append(root: &Path, mutation: &IndexMutation) -> Result<(), String> {
    let path = journal_path(root);
    let parent = path
        .parent()
        .ok_or_else(|| format!("invalid journal path: {}", path.display()))?;
    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let payload = serde_yaml_ng::to_string(&JournalRecord {
        schema: JOURNAL_SCHEMA,
        mutation: mutation.clone(),
    })
    .map_err(|error| error.to_string())?;
    if payload.len() > MAX_MUTATION_BYTES {
        return Err(format!(
            "asset index journal mutation is too large: {} bytes",
            payload.len()
        ));
    }
    let checksum = crate::asset_ids::fnv1a(payload.as_bytes());
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    write!(file, "{:x} {:016x}\n", payload.len(), checksum).map_err(|error| error.to_string())?;
    file.write_all(payload.as_bytes())
        .map_err(|error| error.to_string())?;
    file.write_all(b"\n").map_err(|error| error.to_string())?;
    file.sync_data().map_err(|error| error.to_string())
}

pub(super) fn replay(root: &Path, db: &mut AssetDatabase, repair_tail: bool) -> Result<(), String> {
    let path = journal_path(root);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let mut offset = 0usize;
    let mut recovered = false;
    while offset < bytes.len() {
        let Some(header_end) = bytes[offset..]
            .iter()
            .position(|byte| *byte == b'\n')
            .map(|index| offset + index)
        else {
            recovered = true;
            break;
        };
        let Some(header) = std::str::from_utf8(&bytes[offset..header_end]).ok() else {
            recovered = true;
            break;
        };
        let mut fields = header.split_whitespace();
        let length = fields
            .next()
            .and_then(|value| usize::from_str_radix(value, 16).ok());
        let hash = fields
            .next()
            .and_then(|value| u64::from_str_radix(value, 16).ok());
        if fields.next().is_some()
            || !length.is_some_and(|len| len <= MAX_MUTATION_BYTES)
            || hash.is_none()
        {
            recovered = true;
            break;
        }
        let length = length.unwrap_or_default();
        let start = header_end + 1;
        let Some(end) = start.checked_add(length) else {
            recovered = true;
            break;
        };
        if end >= bytes.len() || bytes[end] != b'\n' {
            recovered = true;
            break;
        }
        let payload = &bytes[start..end];
        if crate::asset_ids::fnv1a(payload) != hash.unwrap_or_default() {
            recovered = true;
            break;
        }
        let Ok(payload) = std::str::from_utf8(payload) else {
            recovered = true;
            break;
        };
        let Ok(record) = serde_yaml_ng::from_str::<JournalRecord>(payload) else {
            recovered = true;
            break;
        };
        // Accept v2 single-mutation journals during an upgrade, and v3
        // checksummed batch journals created by this version.
        if record.schema != super::INDEX_SCHEMA && record.schema != JOURNAL_SCHEMA {
            return Err(format!(
                "unsupported asset index journal schema {}",
                record.schema
            ));
        }
        apply_mutation(db, record.mutation);
        offset = end + 1;
    }
    if recovered && repair_tail {
        log::warn!(
            "asset index journal: truncated or invalid tail at byte {offset} in {}",
            path.display()
        );
        // Retain every verified mutation and discard only a torn tail. If the
        // directory is read-only, reading remains possible at next startup.
        if let Err(error) = OpenOptions::new()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_len(offset as u64))
        {
            log::warn!("asset index journal recovery failed: {error}");
        }
    }
    Ok(())
}

fn apply_mutation(db: &mut AssetDatabase, mutation: IndexMutation) {
    match mutation {
        IndexMutation::Upsert(entry) => {
            std::sync::Arc::make_mut(&mut db.records).insert(entry.rel.clone(), entry);
        }
        IndexMutation::Remove(rel) => {
            std::sync::Arc::make_mut(&mut db.records).remove(&rel);
        }
        IndexMutation::Move { from, entry } => {
            std::sync::Arc::make_mut(&mut db.records).remove(&from);
            std::sync::Arc::make_mut(&mut db.records).insert(entry.rel.clone(), entry);
        }
        IndexMutation::Batch(mutations) => {
            for mutation in mutations {
                apply_mutation(db, mutation);
            }
        }
    }
}

/// Keep incremental startup bounded by compacting large journals into the
/// already atomic snapshot path. This is intentionally a size limit, not a
/// periodic full rescan or a per-asset snapshot rewrite.
pub(super) fn needs_compaction(root: &Path) -> bool {
    std::fs::metadata(journal_path(root)).is_ok_and(|metadata| metadata.len() > COMPACT_AFTER_BYTES)
}

pub(super) fn clear(root: &Path) -> Result<(), String> {
    let path = journal_path(root);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_ids::MetaKind;

    #[test]
    fn replays_valid_prefix_after_torn_tail() {
        let root = std::env::temp_dir().join(format!(
            "graphon_asset_journal_{}_{}",
            std::process::id(),
            "torn"
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let entry = AssetEntry {
            uid: 42,
            rel: "a.png".into(),
            kind: MetaKind::Texture,
            hash: 7,
            size: 2,
            mtime: 9,
            settings: None,
            runtime_hash: None,
            file_name: "a.png".into(),
            extension: "png".into(),
            created: 9,
            discovered: 9,
            imported: 9,
            tags: vec!["tag".into()],
            source_asset: None,
            import_status: Default::default(),
            dependency_count: 0,
            reverse_dependency_count: 0,
        };
        append(&root, &IndexMutation::Upsert(entry)).unwrap();
        let path = journal_path(&root);
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"100 0000000000000000\npartial").unwrap();
        drop(file);

        let mut db = AssetDatabase::default();
        let with_unfinished_append = std::fs::metadata(&path).unwrap().len();
        replay(&root, &mut db, false).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            with_unfinished_append
        );
        replay(&root, &mut db, true).unwrap();
        assert_eq!(db.records["a.png"].uid, 42);
        assert!(std::fs::metadata(path).unwrap().len() < 500);
        let _ = std::fs::remove_dir_all(root);
    }
}
