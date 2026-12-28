//! Snapshot of indexed resources consumed on the cancellable listing worker.
//! The filesystem directory inventory also contains empty directories: paths
//! inferred from asset metadata alone are not a complete navigation tree.
use super::*;
use crate::{asset_db::AssetEntry as Record, background::CancelToken, refs_index::RefsIndex};
use std::collections::BTreeMap;
use std::sync::OnceLock;

#[derive(Default)]
pub(super) struct Catalog {
    records: Arc<HashMap<String, Record>>,
    dirty_project: Option<crate::project::ProjectSettings>,
    fresh_refs: OnceLock<RefsIndex>,
    user_tags: BTreeMap<String, Vec<String>>,
    by_folder: OnceLock<HashMap<String, Vec<String>>>,
    duplicate_hashes: OnceLock<HashSet<u64>>,
}

impl Catalog {
    fn folder_members(&self, folder: &str) -> &[String] {
        self.by_folder
            .get_or_init(|| {
                let mut index: HashMap<String, Vec<String>> = HashMap::new();
                for path in self.records.keys() {
                    index
                        .entry(parent_of(path).to_owned())
                        .or_default()
                        .push(path.clone());
                }
                index
            })
            .get(folder)
            .map_or(&[], Vec::as_slice)
    }
}

pub(super) struct IndexedRequest {
    catalog: Arc<Catalog>,
    refs: Arc<RefsIndex>,
    expr: query::QueryExpr,
    search_active: bool,
    has_filters: bool,
    sort: BrowserSort,
    descending: bool,
    range: RecentlyAddedRange,
    collection: HashSet<u64>,
    recent: HashMap<String, usize>,
    scene: HashSet<String>,
}

fn ui_entry(record: &Record) -> Option<AssetEntry> {
    if record.rel.split('/').any(|part| part.starts_with('.'))
        || is_blend(Path::new(&record.file_name))
        || is_speedtree_raw(Path::new(&record.file_name))
    {
        return None;
    }
    let kind = classify(&record.file_name)?;
    Some(AssetEntry {
        name: record.file_name.clone(),
        rel: record.rel.clone(),
        kind,
        size: record.size,
        modified: (record.mtime != 0)
            .then(|| {
                std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(record.mtime))
            })
            .flatten(),
    })
}

fn needs_field(expr: &query::QueryExpr, field: query::QueryField) -> bool {
    use query::QueryExpr::*;
    match expr {
        Term(t) => t.field == field,
        And(xs) | Or(xs) => xs.iter().any(|x| needs_field(x, field)),
        Not(x) => needs_field(x, field),
        True => false,
    }
}

// Folder search stays part of ordinary text search. Metadata-only predicates
// (uid, type:mesh, hash, tags, dates ...) cannot manufacture directory results.
fn directory_matches(expr: &query::QueryExpr, rel: &str) -> bool {
    fn matches(expr: &query::QueryExpr, path: &str, name: &str) -> Option<bool> {
        use query::{CompareOp, QueryExpr::*, QueryField};
        match expr {
            Term(t) => {
                let v = t.value.replace('\\', "/").to_lowercase();
                let test = |s: &str| match t.op {
                    CompareOp::Eq => s == v,
                    CompareOp::Contains => s.contains(&v),
                    CompareOp::Gt => s > v.as_str(),
                    CompareOp::Lt => s < v.as_str(),
                };
                Some(match t.field {
                    QueryField::Any | QueryField::Path => test(path),
                    QueryField::Name => test(name),
                    QueryField::Type => test("folder"),
                    _ => return None,
                })
            }
            True => Some(true),
            Not(x) => matches(x, path, name).map(|v| !v),
            And(xs) => xs
                .iter()
                .try_fold(true, |v, x| Some(v && matches(x, path, name)?)),
            Or(xs) => Some(xs.iter().any(|x| matches(x, path, name) == Some(true))),
        }
    }
    let lowercase = rel.to_lowercase();
    matches(expr, &lowercase, last_seg(&lowercase)) == Some(true)
}

/// A reference is available only through a valid root-relative regular file.
/// The established browser guard rejects traversal, Windows device/ADS names,
/// and redirects (including Windows junctions) on every existing component.
fn unindexed_reference_exists(root: &Path, rel: &str) -> bool {
    fs_ops::checked_rel(root, rel, false)
        .ok()
        .and_then(|path| std::fs::symlink_metadata(path).ok())
        .is_some_and(|meta| meta.is_file() && !fs_ops::is_redirected(&meta))
}

impl IndexedRequest {
    pub(super) fn entries(
        &self,
        root: &Path,
        folder: &str,
        dirs: &[String],
        filters: KindFilters,
        favorites: &HashSet<String>,
        token: &CancelToken,
    ) -> Result<Vec<AssetEntry>, String> {
        let catalog = &self.catalog;
        let mut entries = Vec::new();
        let global = self.search_active;
        let physical = !folder.starts_with(':');
        if global || physical {
            for rel in dirs {
                if token.is_cancelled() {
                    return Err("Отменено".into());
                }
                if (global || parent_of(rel) == folder)
                    && (!self.has_filters || directory_matches(&self.expr, rel))
                {
                    entries.push(AssetEntry::new(
                        last_seg(rel).into(),
                        rel.clone(),
                        AssetKind::Folder,
                        None,
                    ));
                }
            }
        }
        let empty = HashSet::new();
        let duplicates = if needs_field(&self.expr, query::QueryField::Duplicate) {
            catalog
                .duplicate_hashes
                .get_or_init(|| query::duplicate_hashes(catalog.records.values()))
        } else {
            &empty
        };
        use query::QueryField::{Dependency, Missing, ReferencedBy, Used};
        let uses_refs = [Used, Missing, Dependency, ReferencedBy]
            .into_iter()
            .any(|f| needs_field(&self.expr, f));
        let refs = if let Some(project) = catalog.dirty_project.as_ref().filter(|_| uses_refs) {
            // Dependency diagnostics are otherwise built lazily by the inspector.
            // A search before selecting any asset must not read an empty or stale index.
            // Build at most once per catalog snapshot and never on the egui thread.
            catalog
                .fresh_refs
                .get_or_init(|| RefsIndex::build_with_project(root, project))
        } else {
            self.refs.as_ref()
        };
        // Computed from THIS pair of immutable snapshots: changing only the
        // refs or only the assets must not retain an obsolete missing edge.
        let missing: HashSet<String> = if needs_field(&self.expr, query::QueryField::Missing) {
            // Some legitimate reference targets (e.g. .guit and .guivm) have
            // no AssetDatabase/MetaKind entry. Only these unindexed candidates
            // need filesystem validation, once per distinct target and query.
            let mut checked = HashSet::new();
            let mut missing = HashSet::new();
            for target in refs.uses_of.values().flatten() {
                if token.is_cancelled() {
                    return Err("Отменено".into());
                }
                if !target.starts_with("procedural:")
                    && !target.starts_with("builtin:")
                    && !catalog.records.contains_key(target)
                    && checked.insert(target)
                    && !unindexed_reference_exists(root, target)
                {
                    missing.insert(target.clone());
                }
            }
            missing
        } else {
            Default::default()
        };
        let runtime = query::QueryRuntime::new(refs, duplicates, &missing);
        let mut append = |record: &Record| -> Result<(), String> {
            if token.is_cancelled() {
                return Err("Отменено".into());
            }
            if !global {
                let include = match folder {
                    BUILTIN_REL => false,
                    FAVORITES_REL => favorites.contains(&record.rel),
                    RECENT_REL => self.recent.contains_key(&record.rel),
                    RECENTLY_ADDED_REL => self.range.accepts(
                        record.imported.max(record.created).max(record.discovered),
                        runtime.now_secs,
                    ),
                    SPAWN_REL => matches!(
                        classify(&record.file_name),
                        Some(AssetKind::Mesh | AssetKind::Prefab)
                    ),
                    ON_LEVEL_REL => self.scene.contains(&record.rel),
                    _ if folder.starts_with(COLLECTION_PREFIX) => {
                        self.collection.contains(&record.uid)
                    }
                    _ => physical,
                };
                if !include {
                    return Ok(());
                }
            }
            if self.has_filters {
                let mut tagged;
                let query_record = match catalog.user_tags.get(&record.rel) {
                    Some(tags) => {
                        tagged = record.clone();
                        tagged.tags = asset_tags::merge_tags(tagged.tags, tags);
                        &tagged
                    }
                    _ => record,
                };
                if !query::evaluate(&self.expr, query_record, &runtime) {
                    return Ok(());
                }
            }
            if let Some(entry) = ui_entry(record).filter(|e| filters.allows(e.kind)) {
                entries.push(entry);
            }
            Ok(())
        };
        if !global && physical {
            for path in catalog.folder_members(folder) {
                if let Some(record) = catalog.records.get(path) {
                    append(record)?;
                }
            }
        } else if global || folder != BUILTIN_REL {
            for record in catalog.records.values() {
                append(record)?;
            }
        }
        if folder == RECENT_REL && !global {
            entries.sort_by_key(|e| self.recent.get(&e.rel).copied().unwrap_or(usize::MAX));
        } else if folder == RECENTLY_ADDED_REL && !global {
            let stamp = |e: &AssetEntry| {
                catalog
                    .records
                    .get(&e.rel)
                    .map_or(0, |r| r.imported.max(r.created).max(r.discovered))
            };
            entries.sort_by(|a, b| stamp(b).cmp(&stamp(a)).then_with(|| a.rel.cmp(&b.rel)));
        } else {
            // Different directories may contain identically named entries.
            entries.sort_by(|a, b| a.rel.cmp(&b.rel));
            sort_asset_entries(&mut entries, self.sort, self.descending);
        }
        Ok(entries)
    }
}

fn plain_text_expr(expr: &query::QueryExpr) -> bool {
    matches!(expr, query::QueryExpr::Term(t) if t.field == query::QueryField::Any)
}

impl Browser {
    pub(super) fn sync_index(&mut self, world: &mut World, refs: &RefsIndex, refs_dirty: bool) {
        let db = &world.asset_db;
        if db.revision == 0 && db.records.is_empty() {
            if self.catalog.take().is_some() {
                self.invalidate_listing();
            }
            return;
        }
        let first_catalog = self.catalog.is_none() && self.index_revision == 0;
        let new_db = self.index_revision != db.revision
            || self
                .catalog
                .as_ref()
                .is_none_or(|catalog| !Arc::ptr_eq(&catalog.records, &db.records));
        let project_if_dirty = refs_dirty.then_some(&world.project);
        let source_changed = self.catalog.as_ref().is_some_and(|c| {
            c.dirty_project.is_some() != refs_dirty
                || (c.fresh_refs.get().is_some() && c.dirty_project.as_ref() != project_if_dirty)
        });
        let new_refs = self.refs_snapshot.build_id() != refs.build_id();
        if new_db || source_changed {
            let mut changed = false;
            if new_db {
                changed |= self.settings.migrate_asset_collections_to_uids(db);
                changed |= asset_tags::migrate_legacy_tags(
                    Path::new(ROOT),
                    &mut world.asset_db,
                    &mut self.settings,
                );
            }
            if changed {
                self.settings.save();
            }
            let db = &world.asset_db;
            self.catalog = Some(Arc::new(Catalog {
                records: Arc::clone(&db.records),
                dirty_project: project_if_dirty.cloned(),
                user_tags: self.settings.asset_tags.clone(),
                ..Default::default()
            }));
            self.index_revision = db.revision;
        }
        if new_refs {
            self.refs_snapshot = Arc::new(refs.clone());
        }
        // An explicit reveal already synchronously validated its target. Do not
        // discard its immediately usable directory on the very first index sync.
        if self.needs_index()
            && (new_db || new_refs || source_changed)
            && !(first_catalog && self.listing.is_some())
        {
            self.invalidate_listing();
        }
    }

    pub(super) fn refresh_cached_tags(&mut self, _: &str) {
        // set_tags bumps the authoritative DB revision; the new snapshot
        // must also use EditorSettings if editing only the overlay changed.
        self.catalog = None;
        self.invalidate_listing();
    }

    pub(super) fn refresh_scene_assets(&mut self, world: &World) {
        if self.cwd != ON_LEVEL_REL {
            return;
        }
        let mut counts = HashMap::new();
        for object in &world.instances {
            let name = world.meshes.name_of(object.instance.mesh);
            if let Some(file) = name.strip_prefix("file:") {
                let rel = file.split('#').next().unwrap_or(file);
                if !rel.is_empty() {
                    *counts.entry(rel.to_owned()).or_insert(0) += 1;
                }
            }
        }
        if self.scene_counts != counts {
            self.scene_counts = counts;
            self.invalidate_listing();
        }
    }

    pub(super) fn needs_index(&self) -> bool {
        if !self.advanced_filters.is_empty() {
            return true;
        }
        let text = self.search.trim();
        if text.is_empty() {
            return matches!(
                self.cwd.as_str(),
                RECENT_REL | RECENTLY_ADDED_REL | SPAWN_REL | ON_LEVEL_REL
            ) || self.cwd.starts_with(COLLECTION_PREFIX);
        }
        // Keep physical browsing and ordinary free-text searches authoritative
        // to the current disk (including not-yet-indexed files), on the existing
        // bounded worker. Structured metadata queries require the durable index.
        if text
            .split_whitespace()
            .any(|w| matches!(w.to_ascii_uppercase().as_str(), "AND" | "OR" | "NOT"))
            || text.contains(['"', '(', ')'])
        {
            return true;
        }
        match query::parse(&text.replace('\\', "/")) {
            Ok(expr) => !plain_text_expr(&expr),
            Err(_) => true,
        }
    }

    pub(super) fn indexed_request(&mut self) -> Option<IndexedRequest> {
        let catalog = self.catalog.clone()?;
        let text = self.search.trim();
        let search_active = !text.is_empty();
        let parsed = query::parse(&text.replace('\\', "/"));
        self.query_error = parsed.as_ref().err().map(ToString::to_string);
        let expr =
            parsed.unwrap_or_else(|_| query::QueryExpr::Not(Box::new(query::QueryExpr::True)));
        let advanced = self.advanced_filters.to_query_expr();
        let has_filters = search_active || !self.advanced_filters.is_empty();
        let expr = match (expr, advanced) {
            (query::QueryExpr::True, rhs) => rhs,
            (lhs, query::QueryExpr::True) => lhs,
            (lhs, rhs) => query::QueryExpr::And(vec![lhs, rhs]),
        };
        let recent = if self.cwd == RECENT_REL {
            self.settings
                .recent_assets
                .iter()
                .enumerate()
                .map(|(i, rel)| (rel.clone(), i))
                .collect()
        } else {
            HashMap::new()
        };
        let scene = if self.cwd == ON_LEVEL_REL {
            self.scene_counts.keys().cloned().collect()
        } else {
            HashSet::new()
        };
        Some(IndexedRequest {
            catalog,
            refs: Arc::clone(&self.refs_snapshot),
            expr,
            search_active,
            has_filters,
            sort: self.sort_by,
            descending: self.sort_desc,
            range: self.recently_added_range,
            collection: self
                .cwd
                .strip_prefix(COLLECTION_PREFIX)
                .into_iter()
                .flat_map(|name| self.settings.collection_uids(name))
                .copied()
                .collect(),
            recent,
            scene,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_ids::MetaKind;

    fn record(path: &str, uid: u64) -> Record {
        Record {
            uid,
            rel: path.into(),
            file_name: last_seg(path).into(),
            extension: "gsg".into(),
            kind: MetaKind::ShaderGraph,
            hash: uid,
            size: 1,
            mtime: 1,
            settings: None,
            runtime_hash: None,
            created: 1,
            discovered: 1,
            imported: 1,
            tags: vec![],
            source_asset: None,
            import_status: Default::default(),
            dependency_count: 0,
            reverse_dependency_count: 0,
        }
    }
    fn catalog(paths: &[&str]) -> Arc<Catalog> {
        Arc::new(Catalog {
            records: Arc::new(
                paths
                    .iter()
                    .enumerate()
                    .map(|(i, p)| (p.to_string(), record(p, i as u64 + 1)))
                    .collect(),
            ),
            ..Default::default()
        })
    }
    fn refs(target: &str) -> Arc<RefsIndex> {
        // Independent real build IDs, even when both builds have one edge.
        let mut refs = RefsIndex::build(Path::new("__nonexistent_index_test_root__"));
        refs.uses_of.insert("a.gsg".into(), vec![target.into()]);
        refs.users_of.insert(target.into(), vec!["a.gsg".into()]);
        Arc::new(refs)
    }
    fn results(browser: &mut Browser, folder: &str, dirs: &[String]) -> Vec<String> {
        browser
            .indexed_request()
            .unwrap()
            .entries(
                Path::new(ROOT),
                folder,
                dirs,
                KindFilters::default(),
                &HashSet::new(),
                &CancelToken::default(),
            )
            .unwrap()
            .into_iter()
            .map(|e| e.rel)
            .collect()
    }
    #[test]
    fn missing_dep_query_tracks_equal_cardinality_reference_rebuild_and_asset_recovery() {
        let mut browser = Browser::default();
        browser.search = "missing:true".into();
        browser.catalog = Some(catalog(&["a.gsg", "b.gsg"]));
        browser.refs_snapshot = refs("b.gsg");
        let first = browser.refs_snapshot.build_id();
        assert!(results(&mut browser, "", &[]).is_empty());
        browser.refs_snapshot = refs("c.gsg");
        assert_ne!(first, browser.refs_snapshot.build_id());
        assert_eq!(results(&mut browser, "", &[]), ["a.gsg"]);
        // Only catalog revision changes this time: that missing target reappears.
        browser.catalog = Some(catalog(&["a.gsg", "b.gsg", "c.gsg"]));
        assert!(results(&mut browser, "", &[]).is_empty());
    }
    #[test]
    fn cold_dependency_query_builds_read_only_refs_without_inspector_selection() {
        let root = std::env::temp_dir().join(format!(
            "ge-browser-cold-refs-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let mut mat = crate::graphon_material::GraphonMaterial::new("source");
        mat.shader = Some(crate::scene::GesRef {
            uid: 0,
            path: "missing.gsg".into(),
        });
        let file = root.join("source.gmat");
        std::fs::write(&file, mat.to_gmat_string().unwrap()).unwrap();
        let mut browser = Browser::default();
        let mut source = record("source.gmat", 1);
        source.kind = crate::asset_ids::MetaKind::Material;
        source.extension = "gmat".into();
        browser.catalog = Some(Arc::new(Catalog {
            records: Arc::new(HashMap::from([(source.rel.clone(), source)])),
            dirty_project: Some(Default::default()),
            ..Default::default()
        }));
        browser.search = "missing:true".into();
        let request = browser.indexed_request().unwrap();
        assert!(
            request.catalog.fresh_refs.get().is_none(),
            "disk reads on UI thread"
        );
        let matches = request
            .entries(
                &root,
                "",
                &[],
                KindFilters::default(),
                &HashSet::new(),
                &CancelToken::default(),
            )
            .unwrap();
        assert_eq!(
            matches.iter().map(|r| r.rel.as_str()).collect::<Vec<_>>(),
            ["source.gmat"]
        );
        assert!(request.catalog.fresh_refs.get().is_some());
        assert!(!crate::asset_ids::meta_path_of(&file).exists());
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
    #[test]
    fn missing_query_validates_unindexed_ui_reference_files() {
        let root = std::env::temp_dir().join(format!(
            "ge-browser-unindexed-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let target = "ui/templates/slot.guit";
        let path = root.join(target);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "name: slot\nelements:\n  - name: root\n").unwrap();
        let mut browser = Browser::default();
        browser.search = "missing:true".into();
        browser.catalog = Some(catalog(&["a.gsg"]));
        browser.refs_snapshot = refs(target);
        let request = browser.indexed_request().unwrap();
        let results = || {
            request
                .entries(
                    &root,
                    "",
                    &[],
                    KindFilters::default(),
                    &HashSet::new(),
                    &CancelToken::default(),
                )
                .unwrap()
                .into_iter()
                .map(|e| e.rel)
                .collect::<Vec<_>>()
        };
        assert!(
            results().is_empty(),
            "existing unindexed template is not missing"
        );
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            results(),
            ["a.gsg"],
            "deleted template is missing with unchanged snapshots"
        );
        std::fs::create_dir(&path).unwrap();
        assert_eq!(results(), ["a.gsg"], "directory is not an asset file");
        let outside = root.join("outside.guit");
        std::fs::write(&outside, "name: existing").unwrap();
        assert!(unindexed_reference_exists(&root, "outside.guit"));
        assert!(!unindexed_reference_exists(&root, "../outside.guit"));
        assert!(!unindexed_reference_exists(
            &root,
            "ui/templates/../../outside.guit"
        ));
        assert!(!unindexed_reference_exists(
            &root,
            "ui/templates/slot.guit:stream"
        ));
        std::fs::remove_file(outside).unwrap();
        std::fs::remove_dir(&path).unwrap();
        std::fs::remove_dir(path.parent().unwrap()).unwrap();
        std::fs::remove_dir(root.join("ui")).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn tag_ui_search_and_persistence_survive_external_rename() {
        use crate::asset_db::AssetDatabase;
        let root = std::env::temp_dir().join(format!(
            "ge-browser-tag-rename-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(root.join("old")).unwrap();
        let old = "old/asset.gsg";
        let new = "new/asset.gsg";
        std::fs::write(root.join(old), b"fixture").unwrap();
        let mut db = AssetDatabase::scan(&root);
        let uid = db.entry_of_rel(old).unwrap().uid;
        let mut browser = Browser::default();
        // Legacy settings only (as in editors before indexed tags).
        browser.settings.add_asset_tag(old, "A");
        assert!(asset_tags::migrate_legacy_tags(
            &root,
            &mut db,
            &mut browser.settings
        ));
        assert!(!browser.settings.asset_tags.contains_key(old));
        drop(db);
        // External move while the editor is closed: sidecar travels with the directory.
        std::fs::rename(root.join("old"), root.join("new")).unwrap();
        let mut db = AssetDatabase::load_or_scan(&root);
        db.reconcile_subtree(&root, "new").unwrap();
        db.reconcile_subtree(&root, "old").unwrap();
        assert_eq!(db.entry_of_rel(new).unwrap().uid, uid);
        assert_eq!(
            asset_tags::effective_tags(&db, &browser.settings, new),
            ["A"]
        );
        // Edit the same model through exactly the helpers used by Parameters.
        assert!(asset_tags::edit_tag(
            &root,
            &mut db,
            &mut browser.settings,
            new,
            "B",
            true
        ));
        assert_eq!(
            asset_tags::effective_tags(&db, &browser.settings, new),
            ["A", "B"]
        );
        let search = |browser: &mut Browser, db: &AssetDatabase, query: &str| {
            browser.catalog = Some(Arc::new(Catalog {
                records: db.records.clone(),
                user_tags: browser.settings.asset_tags.clone(),
                ..Default::default()
            }));
            browser.search = query.into();
            browser
                .indexed_request()
                .unwrap()
                .entries(
                    &root,
                    "",
                    &[],
                    KindFilters::default(),
                    &HashSet::new(),
                    &CancelToken::default(),
                )
                .unwrap()
                .into_iter()
                .map(|e| e.rel)
                .collect::<Vec<_>>()
        };
        assert_eq!(search(&mut browser, &db, "tag:A AND tag:B"), [new]);
        assert!(asset_tags::edit_tag(
            &root,
            &mut db,
            &mut browser.settings,
            new,
            "a",
            false
        ));
        assert_eq!(
            asset_tags::effective_tags(&db, &browser.settings, new),
            ["B"]
        );
        assert!(search(&mut browser, &db, "tag:A").is_empty());
        assert_eq!(search(&mut browser, &db, "tag:B"), [new]);
        assert!(asset_tags::edit_tag(
            &root,
            &mut db,
            &mut browser.settings,
            new,
            "B",
            false
        ));
        let db = AssetDatabase::load_persistent(&root).unwrap();
        assert!(asset_tags::effective_tags(&db, &browser.settings, new).is_empty());
        assert!(search(&mut browser, &db, "tag:B").is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn indexed_search_preserves_empty_physical_directories_and_uid_collections() {
        let mut browser = Browser::default();
        browser.catalog = Some(catalog(&["other/actual.gsg", ".private/hidden.gsg"]));
        let dirs = ["other".into(), "other/Empty".into()];
        assert_eq!(
            results(&mut browser, "other", &dirs),
            ["other/Empty", "other/actual.gsg"]
        );
        browser.search = r"OTHER\empty".into();
        assert_eq!(results(&mut browser, "", &dirs), ["other/Empty"]);
        browser.search = "type:shadergraph".into();
        assert_eq!(results(&mut browser, "", &dirs), ["other/actual.gsg"]);
        browser.search.clear();
        browser.settings.create_asset_collection("Mine");
        browser.settings.add_asset_uids_to_collection("Mine", &[1]);
        browser.cwd = format!("{COLLECTION_PREFIX}Mine");
        assert_eq!(
            results(&mut browser, ":collection/Mine", &dirs),
            ["other/actual.gsg"]
        );
    }
}
