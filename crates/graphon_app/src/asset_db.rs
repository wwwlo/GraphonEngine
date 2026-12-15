//! Asset database and persistent Content Browser index.
//!
//! The database remains the single source used by runtime/editor code.  The
//! persistent index is only a serialized form of this structure; it is not a
//! second asset registry.  UID identity still belongs to `asset_ids` and
//! .meta files.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

mod journal;
use journal::IndexMutation;

use crate::asset_ids::{meta_path_of, refresh_meta, ImportSettings, MetaKind, RUNTIMES_DIR};

const INDEX_SCHEMA: u32 = 2;
const INDEX_DIR: &str = ".graphon";
const INDEX_FILE: &str = "asset_index.yaml";

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn system_time_secs(value: std::io::Result<SystemTime>) -> Option<u64> {
    value
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssetImportStatus {
    #[default]
    Ready,
    Stale,
    Missing,
    Error,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssetEntry {
    pub uid: u64,
    /// Path relative to the assets root, always using '/'.
    pub rel: String,
    pub kind: MetaKind,
    pub hash: u64,
    pub size: u64,
    /// File mtime in Unix seconds.
    pub mtime: u64,
    pub settings: Option<ImportSettings>,
    /// Source hash used by source conversions (for example .blend).
    pub runtime_hash: Option<u64>,

    /// Persistent search/index metadata.
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub extension: String,
    #[serde(default)]
    pub created: u64,
    #[serde(default)]
    pub discovered: u64,
    #[serde(default)]
    pub imported: u64,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_asset: Option<String>,
    #[serde(default)]
    pub import_status: AssetImportStatus,
    #[serde(default)]
    pub dependency_count: u32,
    #[serde(default)]
    pub reverse_dependency_count: u32,
}

impl AssetEntry {
    fn normalize_derived_fields(&mut self) {
        if self.file_name.is_empty() {
            self.file_name = Path::new(&self.rel)
                .file_name()
                .and_then(|v| v.to_str())
                .unwrap_or(&self.rel)
                .to_string();
        }
        if self.extension.is_empty() {
            self.extension = Path::new(&self.file_name)
                .extension()
                .and_then(|v| v.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
        }
        if self.created == 0 {
            self.created = self.mtime;
        }
        if self.discovered == 0 {
            self.discovered = self.created.max(self.mtime);
        }
        if self.imported == 0 {
            self.imported = self.mtime;
        }
    }
}

#[derive(Serialize, Deserialize)]
struct PersistentAssetIndex {
    schema: u32,
    saved_at: u64,
    records: Vec<AssetEntry>,
}

#[derive(Default, Clone, Debug)]
pub struct AssetDatabase {
    /// Canonical first record for each UID.  Kept for existing runtime users.
    pub by_uid: HashMap<u64, AssetEntry>,
    /// Relative path -> UID, kept for existing runtime users.
    pub by_rel: HashMap<String, u64>,
    /// Full path-keyed records. Unlike by_uid this can represent a broken
    /// project containing the same UID on more than one asset.
    pub records: HashMap<String, AssetEntry>,
    /// uid -> all colliding paths. Present only when the project is invalid.
    pub uid_conflicts: BTreeMap<u64, Vec<String>>,
    /// UIDs whose source content changed since the recorded import hash.
    pub stale: Vec<u64>,
    /// Monotonic in-session revision used by editor caches. It is not
    /// serialized; any loaded/rebuilt database starts at revision 1.
    pub revision: u64,
}

impl AssetDatabase {
    pub fn index_path(root: &Path) -> PathBuf {
        // Production uses <project>/assets -> <project>/.graphon.
        // Explicit temporary roots used by tests and tooling must not share
        // a single global <temp>/.graphon index with unrelated projects.
        let home = if root
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("assets"))
        {
            root.parent().unwrap_or(root)
        } else {
            root
        };
        home.join(INDEX_DIR).join(INDEX_FILE)
    }

    /// Full authoritative scan. This is used for explicit rebuild/recovery.
    /// The resulting index is persisted atomically enough for crash recovery:
    /// readers only ever parse the old or the complete new YAML.
    pub fn scan(root: &Path) -> Self {
        let previous = Self::load_persistent(root).ok();
        let mut db = Self::default();
        if root.is_dir() {
            db.walk(root, root, previous.as_ref());
        }
        db.rebuild_compat_maps();
        db.revision = 1;
        if let Err(error) = db.save_persistent(root) {
            log::warn!("asset index save failed: {error}");
        }
        db
    }

    /// Fast editor startup path. A valid persisted index is immediately
    /// usable; the filesystem watcher keeps it incremental during the
    /// session. Missing/corrupt/schema-mismatched indexes fall back to a
    /// complete rebuild.
    pub fn load_or_scan(root: &Path) -> Self {
        match Self::load_persistent(root) {
            Ok(mut db) => {
                // Prune files that vanished while the editor was closed.
                // This is O(index records), not a recursive filesystem walk.
                let missing: Vec<String> = db
                    .records
                    .keys()
                    .filter(|rel| !root.join(rel).is_file())
                    .cloned()
                    .collect();
                for rel in missing {
                    db.remove_and_persist(root, &rel);
                }
                db.rebuild_compat_maps();
                db
            }
            Err(error) => {
                log::info!("asset index rebuild: {error}");
                Self::scan(root)
            }
        }
    }

    fn read_snapshot(path: &Path) -> Result<PersistentAssetIndex, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let stored: PersistentAssetIndex = serde_yaml_ng::from_str(&text)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        if stored.schema != INDEX_SCHEMA {
            return Err(format!(
                "{}: schema {} != {}",
                path.display(),
                stored.schema,
                INDEX_SCHEMA
            ));
        }
        Ok(stored)
    }

    pub fn load_persistent(root: &Path) -> Result<Self, String> {
        let path = Self::index_path(root);
        let stored = match Self::read_snapshot(&path) {
            Ok(stored) => stored,
            Err(primary_error) => {
                // On Windows a snapshot replacement needs a short window
                // where the old file is parked as a backup. A crash in that
                // window must not silently discard discovery/tags/history.
                let Some(parent) = path.parent() else {
                    return Err(primary_error);
                };
                let prefix = format!(
                    "{}.bak.",
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or_default()
                );
                let mut backups: Vec<PathBuf> = std::fs::read_dir(parent)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|candidate| {
                        candidate
                            .file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| name.starts_with(&prefix))
                    })
                    .collect();
                backups.sort_by_key(|candidate| {
                    std::fs::metadata(candidate)
                        .and_then(|metadata| metadata.modified())
                        .unwrap_or(UNIX_EPOCH)
                });
                let Some((backup, stored)) = backups.into_iter().rev().find_map(|backup| {
                    Self::read_snapshot(&backup)
                        .ok()
                        .map(|stored| (backup, stored))
                }) else {
                    return Err(primary_error);
                };
                log::warn!(
                    "asset index restored from snapshot backup {}",
                    backup.display()
                );
                stored
            }
        };
        let mut db = Self::default();
        for mut entry in stored.records {
            entry.normalize_derived_fields();
            db.insert_record(entry);
        }
        journal::replay(root, &mut db)?;
        db.rebuild_compat_maps();
        db.revision = 1;
        Ok(db)
    }

    pub fn save_persistent(&self, root: &Path) -> Result<(), String> {
        let path = Self::index_path(root);
        let dir = path
            .parent()
            .ok_or_else(|| format!("index path has no parent: {}", path.display()))?;
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;

        let mut records: Vec<AssetEntry> = self.records.values().cloned().collect();
        records.sort_by(|a, b| a.rel.cmp(&b.rel));
        let body = serde_yaml_ng::to_string(&PersistentAssetIndex {
            schema: INDEX_SCHEMA,
            saved_at: now_secs(),
            records,
        })
        .map_err(|e| e.to_string())?;

        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let id = format!("{}.{seq}", std::process::id());
        let tmp = path.with_extension(format!("yaml.tmp.{id}"));
        use std::io::Write;
        {
            let mut file = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&tmp)
                .map_err(|e| format!("{}: {e}", tmp.display()))?;
            file.write_all(body.as_bytes())
                .and_then(|_| file.sync_all())
                .map_err(|e| format!("{}: {e}", tmp.display()))?;
        }

        // Windows cannot rename over an existing destination. Move the old
        // file aside first; if installing the new file fails, restore it.
        let backup = path.with_extension(format!("yaml.bak.{id}"));
        let had_old = path.exists();
        if had_old {
            std::fs::rename(&path, &backup)
                .map_err(|e| format!("{} -> {}: {e}", path.display(), backup.display()))?;
        }
        match std::fs::rename(&tmp, &path) {
            Ok(()) => {
                if had_old {
                    let _ = std::fs::remove_file(&backup);
                }
                // Snapshot now contains every mutation. Replaying a journal
                // after a crash before this clear is safe and idempotent.
                journal::clear(root)?;
                Ok(())
            }
            Err(error) => {
                let _ = std::fs::remove_file(&tmp);
                if had_old {
                    let _ = std::fs::rename(&backup, &path);
                }
                Err(format!("{}: {error}", path.display()))
            }
        }
    }

    fn walk(&mut self, root: &Path, dir: &Path, previous: Option<&AssetDatabase>) {
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        for item in read.flatten() {
            let Some(name) = item.file_name().into_string().ok() else {
                continue;
            };
            let Ok(file_type) = item.file_type() else {
                continue;
            };
            let path = item.path();
            if file_type.is_dir() {
                if name == RUNTIMES_DIR || name == INDEX_DIR {
                    continue;
                }
                self.walk(root, &path, previous);
                continue;
            }
            let Some(kind) = crate::asset_ids::meta_kind_of(&name) else {
                continue;
            };
            let Some(refreshed) = refresh_meta(&path, kind) else {
                continue;
            };
            let rel = match path.strip_prefix(root) {
                Ok(p) => p.to_string_lossy().replace('\\', "/"),
                Err(_) => continue,
            };
            let record = refreshed.record;
            let uid = record.uid;
            if refreshed.hash_changed && !self.stale.contains(&uid) {
                self.stale.push(uid);
            }
            let metadata = std::fs::metadata(&path).ok();
            let mtime = record.mtime.unwrap_or_else(|| {
                metadata
                    .as_ref()
                    .and_then(|m| system_time_secs(m.modified()))
                    .unwrap_or(0)
            });
            // A structural directory rename forces a full rebuild; keep
            // metadata by stable UID even when no old relative path matches.
            // Never steal tags from a duplicate with an existing source file.
            let prior = previous.and_then(|db| {
                db.records.get(&rel).or_else(|| {
                    db.by_uid
                        .get(&uid)
                        .filter(|entry| !root.join(&entry.rel).is_file())
                })
            });
            let discovered = prior
                .map(|entry| entry.discovered)
                .filter(|value| *value != 0)
                .unwrap_or_else(now_secs);
            let created = prior
                .map(|entry| entry.created)
                .filter(|value| *value != 0)
                .or_else(|| {
                    metadata
                        .as_ref()
                        .and_then(|m| system_time_secs(m.created()))
                })
                .unwrap_or(mtime);
            let imported = std::fs::metadata(meta_path_of(&path))
                .ok()
                .and_then(|m| system_time_secs(m.modified()))
                .unwrap_or(mtime);
            let extension = Path::new(&name)
                .extension()
                .and_then(|v| v.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            self.insert_record(AssetEntry {
                uid,
                rel,
                kind: record.kind.unwrap_or(kind),
                hash: record.hash.unwrap_or(0),
                size: record
                    .size
                    .unwrap_or_else(|| metadata.as_ref().map_or(0, |m| m.len())),
                mtime,
                settings: record.settings,
                runtime_hash: record.runtime_hash,
                file_name: name,
                extension,
                created,
                discovered,
                imported,
                tags: prior.map(|p| p.tags.clone()).unwrap_or_default(),
                source_asset: prior.and_then(|p| p.source_asset.clone()),
                import_status: if refreshed.hash_changed {
                    AssetImportStatus::Stale
                } else {
                    AssetImportStatus::Ready
                },
                dependency_count: prior.map_or(0, |p| p.dependency_count),
                reverse_dependency_count: prior.map_or(0, |p| p.reverse_dependency_count),
            });
        }
    }

    fn insert_record(&mut self, mut entry: AssetEntry) {
        entry.normalize_derived_fields();
        self.records.insert(entry.rel.clone(), entry);
    }

    fn rebuild_compat_maps(&mut self) {
        self.by_uid.clear();
        self.by_rel.clear();
        self.uid_conflicts.clear();
        let mut records: Vec<AssetEntry> = self.records.values().cloned().collect();
        records.sort_by(|a, b| a.rel.cmp(&b.rel));
        for entry in records {
            self.by_rel.insert(entry.rel.clone(), entry.uid);
            if let Some(first) = self.by_uid.get(&entry.uid) {
                if first.rel != entry.rel {
                    let paths = self
                        .uid_conflicts
                        .entry(entry.uid)
                        .or_insert_with(|| vec![first.rel.clone()]);
                    if !paths.contains(&entry.rel) {
                        paths.push(entry.rel.clone());
                    }
                    continue;
                }
            }
            self.by_uid.insert(entry.uid, entry);
        }
        for paths in self.uid_conflicts.values_mut() {
            paths.sort();
            paths.dedup();
        }
    }

    pub fn entry_of_rel(&self, rel: &str) -> Option<&AssetEntry> {
        self.records.get(rel).or_else(|| {
            let uid = self.by_rel.get(rel)?;
            self.by_uid.get(uid)
        })
    }

    pub fn entry_of_uid(&self, uid: u64) -> Option<&AssetEntry> {
        self.by_uid.get(&uid)
    }

    pub fn all_entries(&self) -> impl Iterator<Item = &AssetEntry> {
        self.records.values()
    }

    /// Synchronize user tags and dependency counts into the persistent index.
    /// This keeps query/diagnostics metadata next to the rest of the index
    /// without making EditorSettings or RefsIndex duplicate identity stores.
    pub fn sync_editor_metadata(
        &mut self,
        tags: &std::collections::BTreeMap<String, Vec<String>>,
        refs: &crate::refs_index::RefsIndex,
    ) -> bool {
        let mut changed = false;
        for entry in self.records.values_mut() {
            let new_tags = tags.get(&entry.rel).cloned().unwrap_or_default();
            let dep = refs.uses_of(&entry.rel).len().min(u32::MAX as usize) as u32;
            let rev = refs.users_of(&entry.rel).len().min(u32::MAX as usize) as u32;
            if entry.tags != new_tags
                || entry.dependency_count != dep
                || entry.reverse_dependency_count != rev
            {
                entry.tags = new_tags;
                entry.dependency_count = dep;
                entry.reverse_dependency_count = rev;
                changed = true;
            }
        }
        if changed {
            self.rebuild_compat_maps();
            self.revision = self.revision.wrapping_add(1).max(1);
        }
        changed
    }

    /// Persist the EditorSettings tag view into the query index. Settings
    /// remain the owner of user tags, the index is a searchable projection.
    pub fn set_tags(&mut self, root: &Path, rel: &str, tags: &[String]) -> bool {
        let Some(entry) = self.records.get_mut(rel) else {
            return false;
        };
        if entry.tags.as_slice() == tags {
            return false;
        }
        entry.tags = tags.to_vec();
        let updated = entry.clone();
        self.rebuild_compat_maps();
        self.revision = self.revision.wrapping_add(1).max(1);
        self.persist_mutation(root, IndexMutation::Upsert(updated));
        true
    }

    /// Incremental update of one changed asset.
    pub fn refresh_one(&mut self, root: &Path, rel: &str) -> Option<bool> {
        let path = root.join(rel);
        let kind = crate::asset_ids::meta_kind_of(
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default(),
        )?;
        let refreshed = refresh_meta(&path, kind)?;
        let record = refreshed.record;
        let uid = record.uid;
        // A filesystem rename can deliver the new path before the removal
        // event. Recover user metadata from the old UID record, but only
        // migrate it when the old path really no longer exists. If both files
        // exist, preserve both records so duplicate-UID diagnostics work.
        let moved_from = self
            .by_uid
            .get(&uid)
            .map(|entry| entry.rel.clone())
            .filter(|old_rel| old_rel != rel && !root.join(old_rel).is_file());
        let previous = self.records.get(rel).cloned().or_else(|| {
            moved_from
                .as_deref()
                .and_then(|old_rel| self.records.get(old_rel).cloned())
        });
        self.stale.retain(|&u| u != uid);
        if refreshed.hash_changed {
            self.stale.push(uid);
        }
        let metadata = std::fs::metadata(&path).ok();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(rel)
            .to_string();
        let mtime = record.mtime.unwrap_or_else(|| {
            metadata
                .as_ref()
                .and_then(|m| system_time_secs(m.modified()))
                .unwrap_or(0)
        });
        let mut entry = AssetEntry {
            uid,
            rel: rel.to_string(),
            kind: record.kind.unwrap_or(kind),
            hash: record.hash.unwrap_or(0),
            size: record
                .size
                .unwrap_or_else(|| metadata.as_ref().map_or(0, |m| m.len())),
            mtime,
            settings: record.settings,
            runtime_hash: record.runtime_hash,
            file_name: name.clone(),
            extension: Path::new(&name)
                .extension()
                .and_then(|v| v.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase(),
            created: previous
                .as_ref()
                .map(|p| p.created)
                .filter(|&value| value != 0)
                .or_else(|| {
                    metadata
                        .as_ref()
                        .and_then(|m| system_time_secs(m.created()))
                })
                .unwrap_or(mtime),
            discovered: previous
                .as_ref()
                .map(|p| p.discovered)
                .filter(|&value| value != 0)
                .unwrap_or_else(now_secs),
            imported: std::fs::metadata(meta_path_of(&path))
                .ok()
                .and_then(|m| system_time_secs(m.modified()))
                .unwrap_or(mtime),
            tags: previous
                .as_ref()
                .map(|p| p.tags.clone())
                .unwrap_or_default(),
            source_asset: previous.as_ref().and_then(|p| p.source_asset.clone()),
            import_status: if refreshed.hash_changed {
                AssetImportStatus::Stale
            } else {
                AssetImportStatus::Ready
            },
            dependency_count: previous.as_ref().map_or(0, |p| p.dependency_count),
            reverse_dependency_count: previous.as_ref().map_or(0, |p| p.reverse_dependency_count),
        };
        entry.normalize_derived_fields();
        if let Some(old_rel) = moved_from.as_deref() {
            self.records.remove(old_rel);
        }
        self.records.insert(rel.to_string(), entry.clone());
        self.rebuild_compat_maps();
        self.revision = self.revision.wrapping_add(1).max(1);
        let mutation = match moved_from {
            Some(from) => IndexMutation::Move { from, entry },
            None => IndexMutation::Upsert(entry),
        };
        self.persist_mutation(root, mutation);
        Some(refreshed.hash_changed)
    }

    fn persist_mutation(&self, root: &Path, mutation: IndexMutation) {
        let saved = if Self::index_path(root).is_file() {
            journal::append(root, &mutation)
        } else {
            self.save_persistent(root)
        };
        if let Err(error) = saved {
            log::warn!("incremental asset index persistence failed: {error}");
            if let Err(fallback) = self.save_persistent(root) {
                log::warn!("asset index snapshot recovery failed: {fallback}");
            }
        }
    }

    /// Incremental removal with durable journal entry. The in-memory and
    /// on-disk indexes now agree even if the watcher sees only a file removal.
    pub fn remove_and_persist(&mut self, root: &Path, rel: &str) {
        if !self.records.contains_key(rel) {
            return;
        }
        self.remove_rel(rel);
        self.persist_mutation(root, IndexMutation::Remove(rel.to_string()));
    }

    pub fn remove_rel(&mut self, rel: &str) {
        let removed = self.records.remove(rel);
        let uid = removed
            .as_ref()
            .map(|e| e.uid)
            .or_else(|| self.by_rel.get(rel).copied());
        if let Some(uid) = uid {
            self.stale.retain(|&u| u != uid);
        }
        self.rebuild_compat_maps();
        if removed.is_some() {
            self.revision = self.revision.wrapping_add(1).max(1);
        }
    }

    pub fn mark_missing(&mut self, rel: &str) {
        if let Some(entry) = self.records.get_mut(rel) {
            entry.import_status = AssetImportStatus::Missing;
        }
        self.rebuild_compat_maps();
    }

    pub fn len(&self) -> usize {
        self.records.len().max(self.by_uid.len())
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty() && self.by_uid.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("graphon_db_{}_{}", std::process::id(), tag));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn scan_indexes_then_detects_change() {
        let t = TempDir::new("stale");
        std::fs::create_dir_all(t.0.join("meshes")).unwrap();
        let glb = t.0.join("meshes/crate.glb");
        std::fs::write(&glb, b"v1").unwrap();

        let db = AssetDatabase::scan(&t.0);
        assert_eq!(db.len(), 1);
        assert!(db.stale.is_empty(), "first indexing is not an edit");
        let uid = db.by_rel["meshes/crate.glb"];
        let entry = db.entry_of_rel("meshes/crate.glb").expect("record");
        assert_eq!(entry.hash, crate::asset_ids::fnv1a(b"v1"));
        assert_eq!(entry.kind, MetaKind::Mesh);
        assert_eq!(entry.file_name, "crate.glb");
        assert_eq!(entry.extension, "glb");
        assert!(entry.discovered > 0);

        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(&glb, b"v2").unwrap();
        let db2 = AssetDatabase::scan(&t.0);
        assert_eq!(db2.stale, vec![uid], "modified asset is stale");
        assert_eq!(
            db2.entry_of_rel("meshes/crate.glb").unwrap().hash,
            crate::asset_ids::fnv1a(b"v2")
        );
        assert_eq!(
            db2.entry_of_rel("meshes/crate.glb").unwrap().discovered,
            entry.discovered,
            "discovery time survives rebuild"
        );
    }

    #[test]
    fn persistent_round_trip_and_corrupt_fallback() {
        let t = TempDir::new("persistent");
        std::fs::write(t.0.join("a.png"), b"a").unwrap();
        let db = AssetDatabase::scan(&t.0);
        let path = AssetDatabase::index_path(&t.0);
        assert!(path.is_file());

        let loaded = AssetDatabase::load_persistent(&t.0).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(
            loaded.entry_of_rel("a.png").unwrap().uid,
            db.entry_of_rel("a.png").unwrap().uid
        );

        std::fs::write(&path, b"not: [valid").unwrap();
        assert!(AssetDatabase::load_persistent(&t.0).is_err());
        let rebuilt = AssetDatabase::load_or_scan(&t.0);
        assert_eq!(rebuilt.len(), 1);
    }

    #[test]
    fn refresh_one_and_remove() {
        let t = TempDir::new("one");
        let a = t.0.join("a.png");
        let b = t.0.join("b.png");
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();
        let mut db = AssetDatabase::scan(&t.0);
        assert_eq!(db.len(), 2);

        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(&a, b"a2").unwrap();
        let changed = db.refresh_one(&t.0, "a.png").expect("refresh");
        assert!(changed);
        let uid_a = db.by_rel["a.png"];
        assert_eq!(db.stale, vec![uid_a]);

        db.remove_rel("b.png");
        assert_eq!(db.len(), 1);
        assert!(db.entry_of_rel("b.png").is_none());
    }

    #[test]
    fn incremental_rename_preserves_uid_tags_and_discovery() {
        let t = TempDir::new("rename_preserves_index");
        let old = t.0.join("old.png");
        let new = t.0.join("new.png");
        std::fs::write(&old, b"same content").unwrap();
        let mut db = AssetDatabase::scan(&t.0);
        let uid = db.by_rel["old.png"];
        let discovered = db.records["old.png"].discovered;
        db.records.get_mut("old.png").unwrap().tags = vec!["Environment".into()];
        db.rebuild_compat_maps();
        db.save_persistent(&t.0).unwrap();

        std::fs::rename(&old, &new).unwrap();
        std::fs::rename(meta_path_of(&old), meta_path_of(&new)).unwrap();
        db.refresh_one(&t.0, "new.png").unwrap();
        assert!(!db.records.contains_key("old.png"));
        assert_eq!(db.by_rel["new.png"], uid);
        assert_eq!(db.records["new.png"].tags, vec!["Environment"]);
        assert_eq!(db.records["new.png"].discovered, discovered);

        let mut restored = AssetDatabase::load_persistent(&t.0).unwrap();
        assert_eq!(restored.by_rel["new.png"], uid);
        assert_eq!(restored.records["new.png"].tags, vec!["Environment"]);
        restored.remove_and_persist(&t.0, "new.png");
        assert!(AssetDatabase::load_persistent(&t.0)
            .unwrap()
            .entry_of_rel("new.png")
            .is_none());
    }

    #[test]
    fn full_rebuild_preserves_metadata_on_directory_move() {
        let t = TempDir::new("folder_move");
        let before = t.0.join("original");
        let after = t.0.join("renamed");
        std::fs::create_dir_all(&before).unwrap();
        std::fs::write(before.join("crate.png"), b"a").unwrap();
        let mut db = AssetDatabase::scan(&t.0);
        let uid = db.by_rel["original/crate.png"];
        let discovered = db.records["original/crate.png"].discovered;
        let tags = vec!["Props".to_string()];
        db.set_tags(&t.0, "original/crate.png", &tags);
        std::fs::rename(&before, &after).unwrap();

        let rebuilt = AssetDatabase::scan(&t.0);
        let entry = &rebuilt.records["renamed/crate.png"];
        assert_eq!(entry.uid, uid);
        assert_eq!(entry.discovered, discovered);
        assert_eq!(entry.tags, tags);
        assert!(!rebuilt.records.contains_key("original/crate.png"));
    }

    #[test]
    fn tag_changes_are_queryable_after_restart() {
        let t = TempDir::new("persistent_tags");
        std::fs::write(t.0.join("asset.png"), b"a").unwrap();
        let mut db = AssetDatabase::scan(&t.0);
        let tags = vec!["Industrial".to_string(), "Metal".to_string()];
        assert!(db.set_tags(&t.0, "asset.png", &tags));
        assert!(!db.set_tags(&t.0, "asset.png", &tags));
        let loaded = AssetDatabase::load_persistent(&t.0).unwrap();
        assert_eq!(loaded.records["asset.png"].tags, tags);
    }

    #[test]
    fn snapshot_backup_recovers_crashed_replace() {
        let t = TempDir::new("backup_recovery");
        std::fs::write(t.0.join("a.png"), b"a").unwrap();
        let db = AssetDatabase::scan(&t.0);
        let index = AssetDatabase::index_path(&t.0);
        assert!(index.starts_with(&t.0));
        let backup = index.with_extension("yaml.bak.recover");
        std::fs::rename(&index, &backup).unwrap();
        let restored = AssetDatabase::load_persistent(&t.0).unwrap();
        assert_eq!(restored.by_rel["a.png"], db.by_rel["a.png"]);
    }

    #[test]
    fn refresh_one_unknown_is_none() {
        let t = TempDir::new("unknown");
        std::fs::write(t.0.join("notes.txt"), b"x").unwrap();
        let mut db = AssetDatabase::scan(&t.0);
        assert_eq!(db.len(), 0);
        assert_eq!(db.refresh_one(&t.0, "notes.txt"), None);
        assert_eq!(db.refresh_one(&t.0, "missing.png"), None);
    }
}

#[cfg(test)]
mod probe_tests {
    use super::*;

    #[test]
    fn scan_indexes_repo_exr() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        let db = AssetDatabase::scan(&root);
        let hits: Vec<&String> = db
            .by_rel
            .keys()
            .filter(|r| {
                let l = r.to_ascii_lowercase();
                l.ends_with(".exr") || l.ends_with(".hdr")
            })
            .collect();
        assert!(
            hits.iter().any(|r| r.ends_with("blau_river_4k.exr")),
            "scan did not index blau_river_4k.exr; HDRI files: {hits:?}"
        );
    }
}
