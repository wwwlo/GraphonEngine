//! Indexed tags belong to an asset UID and survive filesystem moves. Legacy
//! path-based settings are imported once an indexed identity becomes available.
use crate::{asset_db::AssetDatabase, editor_settings::EditorSettings};
use std::path::Path;

pub(super) fn merge_tags(mut indexed: Vec<String>, legacy: &[String]) -> Vec<String> {
    for tag in legacy {
        if !indexed.iter().any(|value| value.eq_ignore_ascii_case(tag)) {
            indexed.push(tag.clone());
        }
    }
    indexed.sort_by_key(|tag| tag.to_lowercase());
    indexed
}

pub(super) fn effective_tags(
    db: &AssetDatabase,
    settings: &EditorSettings,
    rel: &str,
) -> Vec<String> {
    let indexed = db
        .entry_of_rel(rel)
        .map(|r| r.tags.clone())
        .unwrap_or_default();
    let legacy = settings
        .asset_tags
        .get(rel)
        .map(Vec::as_slice)
        .unwrap_or_default();
    merge_tags(indexed, legacy)
}

pub(super) fn migrate_legacy_tags(
    root: &Path,
    db: &mut AssetDatabase,
    settings: &mut EditorSettings,
) -> bool {
    let resolved: Vec<_> = settings
        .asset_tags
        .keys()
        .filter(|rel| db.entry_of_rel(rel).is_some())
        .cloned()
        .collect();
    if resolved.is_empty() {
        return false;
    }
    for rel in &resolved {
        let merged = effective_tags(db, settings, rel);
        db.set_tags(root, rel, &merged);
    }
    // Do not discard the only legacy copy until the migrated index is durable.
    if let Err(error) = db.save_persistent(root) {
        log::warn!("legacy asset tag migration: {error}");
        return false;
    }
    for rel in resolved {
        settings.asset_tags.remove(&rel);
    }
    true
}

/// Returns true only for a user-visible modification. Removing the last tag
/// is an explicit update to the index, rather than a missing overlay.
pub(super) fn edit_tag(
    root: &Path,
    db: &mut AssetDatabase,
    settings: &mut EditorSettings,
    rel: &str,
    tag: &str,
    add: bool,
) -> bool {
    let mut tags = effective_tags(db, settings, rel);
    let tag = tag.trim();
    if add {
        if tag.is_empty()
            || tag.len() > 48
            || tag.chars().any(|c| c.is_control() || c == ':')
            || tags.iter().any(|value| value.eq_ignore_ascii_case(tag))
        {
            return false;
        }
        tags.push(tag.to_owned());
        tags.sort_by_key(|value| value.to_lowercase());
    } else {
        let before = tags.len();
        tags.retain(|value| !value.eq_ignore_ascii_case(tag));
        if tags.len() == before {
            return false;
        }
    }
    if db.entry_of_rel(rel).is_some() {
        db.set_tags(root, rel, &tags);
        if settings.asset_tags.contains_key(rel) {
            // Legacy migration may have encountered a persistence failure. Keep
            // the updated value in that fallback, never resurrect removed tags.
            if db.save_persistent(root).is_ok() {
                settings.asset_tags.remove(rel);
            } else {
                settings.asset_tags.insert(rel.to_owned(), tags);
            }
        }
    } else if tags.is_empty() {
        settings.asset_tags.remove(rel);
    } else {
        settings.asset_tags.insert(rel.to_owned(), tags);
    }
    true
}
