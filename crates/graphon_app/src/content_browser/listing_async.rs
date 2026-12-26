//! Directory discovery is read-only. Only the UI thread publishes entries and mutates selection.
//! One worker and one replaceable queued task; at most two completions before the next drain
//! (we drain before *every* submit). The worker wakes egui after publication, not every frame.
use super::*;
use crate::background::{BackgroundExecutor, CancelToken, TaskId, TaskKey};

#[derive(Default)]
pub(super) struct ListingLoader {
    executor: Option<BackgroundExecutor>,
    last_frame: Option<u64>,
    reveal_root: Option<PathBuf>,
    pending: Option<TaskId>,
    pub(super) error: Option<String>,
    tree_ready: bool,
    reveal_names_pending: bool,
    tree_only: bool,
}

impl Drop for ListingLoader {
    fn drop(&mut self) {
        if let Some(executor) = &mut self.executor {
            executor.cancel_and_detach();
        }
    }
}

impl ListingLoader {
    fn key() -> TaskKey {
        // Fixed replacement key. Unique TaskId distinguishes even A -> B -> A.
        TaskKey::new("asset-browser-listing", "current", 0)
    }

    fn invalidate(&mut self) {
        if self.pending.take().is_some() {
            if let Some(executor) = &self.executor {
                executor.cancel(&Self::key());
            }
        }
        self.tree_only = false;
        self.reveal_names_pending = false;
        self.reveal_root = None;
        self.error = None;
    }
}

struct Request {
    root: PathBuf,
    folder: String,
    search: String,
    favorites: HashSet<String>,
    cached_names: Arc<HashMap<String, Vec<String>>>,
    filters: KindFilters,
    need_tree: bool,
    tree_only: bool,
}

struct Snapshot {
    folder: String,
    entries: Option<Vec<AssetEntry>>,
    dirs: Option<Vec<String>>,
    mesh_names: HashMap<String, Vec<String>>,
}

impl Request {
    fn read(self, token: &CancelToken) -> Result<Snapshot, String> {
        fs_ops::checked_rel(&self.root, "", true)?;
        let folder = navigation::nearest_location(&self.root, &self.folder);
        // Old behavior when the selected directory disappeared: recover to its nearest
        // live parent and drop the stale search. This is decided from the same disk snapshot.
        let query = if folder == self.folder {
            self.search.trim()
        } else {
            ""
        };
        let query = query.replace('\\', "/").to_lowercase();
        let favorites = query.is_empty() && folder == FAVORITES_REL;
        let normal = query.is_empty() && !favorites && folder != BUILTIN_REL;
        let full = self.need_tree || favorites || !query.is_empty();
        let mut dirs = self.need_tree.then(Vec::new);
        let mut entries = (!self.tree_only || self.folder != folder).then(Vec::new);
        let current = || !token.is_cancelled();
        if full {
            let mut stack = vec![scan_dir_checked(&self.root, "", &current)?.into_iter()];
            while let Some(iter) = stack.last_mut() {
                if !current() {
                    return Err("Отменено".into());
                }
                let Some(entry) = iter.next() else {
                    stack.pop();
                    continue;
                };
                if entry.kind == AssetKind::Folder {
                    if let Some(out) = &mut dirs {
                        out.push(entry.rel.clone());
                    }
                    stack.push(scan_dir_checked(&self.root, &entry.rel, &current)?.into_iter());
                }
                if let Some(out) = &mut entries {
                    let matched = if !query.is_empty() {
                        entry.rel.to_lowercase().contains(&query)
                    } else if favorites {
                        entry.kind != AssetKind::Folder && self.favorites.contains(&entry.rel)
                    } else {
                        normal && parent_of(&entry.rel) == folder
                    };
                    if matched && self.filters.allows(entry.kind) {
                        out.push(entry);
                    }
                }
            }
            if !query.is_empty() {
                if let Some(entries) = &mut entries {
                    sort_search_results(entries);
                }
            }
        } else if normal {
            if let Some(out) = &mut entries {
                *out = scan_dir_checked(&self.root, &folder, &current)?;
                out.retain(|entry| self.filters.allows(entry.kind));
            }
        }
        let mut mesh_names = HashMap::new();
        if let Some(selected) = &entries {
            for e in selected {
                if !current() {
                    return Err("Отменено".into());
                }
                if e.kind == AssetKind::Mesh
                    && Browser::needs_mesh_names(&e.rel)
                    && !self.cached_names.contains_key(&e.rel)
                {
                    mesh_names.insert(
                        e.rel.clone(),
                        Browser::read_browser_mesh_names(&self.root, &e.rel),
                    );
                }
            }
        }
        Ok(Snapshot {
            folder,
            entries,
            dirs,
            mesh_names,
        })
    }
}

impl Browser {
    fn tree_snapshot_ready(&self) -> bool {
        // A nonempty installed inventory has always been authoritative.
        // The extra bit records a *successfully scanned empty* project.
        self.listing_loader.tree_ready || !self.tree_dirs.is_empty()
    }

    pub(super) fn invalidate_listing(&mut self) {
        self.listing_loader.invalidate();
        self.listing = None;
        self.tile_slots = None;
        self.order.clear();
    }

    pub(super) fn invalidate_tree(&mut self) {
        self.listing_loader.tree_ready = false;
        self.tree_dirs.clear();
        self.tree_rows = None;
        self.tree_order.clear();
    }

    /// Synchronous explicit "reveal" has already verified the UID / selected path.
    /// Keep that selection immediately usable without recursively discovering every directory here.
    pub(super) fn finish_reveal_listing(&mut self, root: &Path, mut entries: Vec<AssetEntry>) {
        self.invalidate_listing();
        entries.retain(|entry| self.filters.allows(entry.kind));
        self.listing_loader.reveal_names_pending = entries.iter().any(|e| {
            e.kind == AssetKind::Mesh
                && Browser::needs_mesh_names(&e.rel)
                && !self.mesh_names.contains_key(&e.rel)
        });
        self.listing = Some(entries.into());
        self.tree_rows = None;
        self.listing_loader.tree_only =
            !self.tree_snapshot_ready() && !self.listing_loader.reveal_names_pending;
        if self.listing_loader.tree_only || self.listing_loader.reveal_names_pending {
            self.listing_loader.reveal_root = Some(root.to_path_buf());
        }
    }

    pub(super) fn tick_listing(&mut self, ctx: &egui::Context) {
        if self.listing.is_some()
            && !self.listing_loader.tree_only
            && !self.listing_loader.reveal_names_pending
        {
            return;
        }
        if self.listing_loader.error.is_some() {
            return;
        }
        let frame = ctx.cumulative_frame_nr();
        if self.listing_loader.last_frame.replace(frame) == Some(frame) {
            return;
        }
        let ready = self.listing_loader.executor.as_ref().and_then(|executor| {
            executor
                .drain_ready()
                .into_iter()
                .find(|c| Some(c.id) == self.listing_loader.pending && c.is_current())
        });
        if let Some(done) = ready {
            self.listing_loader.pending = None;
            let result = done
                .downcast::<Result<Snapshot, String>>()
                .map_err(|error| format!("Задача сканирования: {error:?}"))
                .and_then(|v| v);
            match result {
                Ok(snapshot) => {
                    if self.cwd != snapshot.folder {
                        self.recover_scanned_location(&snapshot.folder);
                    }
                    if let Some(dirs) = snapshot.dirs {
                        self.tree_dirs = dirs;
                        self.tree_rows = None;
                        self.listing_loader.tree_ready = true;
                    }
                    if !snapshot.mesh_names.is_empty() {
                        Arc::make_mut(&mut self.mesh_names).extend(snapshot.mesh_names);
                    }
                    if let Some(entries) = snapshot.entries {
                        self.listing = Some(entries.into());
                        self.tile_slots = None;
                    }
                    self.listing_loader.tree_only = false;
                    self.listing_loader.reveal_names_pending = false;
                }
                Err(error) => self.listing_loader.error = Some(error),
            }
            return;
        }
        if self.listing_loader.pending.is_some() {
            return;
        }
        let base = self
            .listing_loader
            .reveal_root
            .as_deref()
            .unwrap_or_else(|| Path::new(ROOT));
        let root = match std::path::absolute(base) {
            Ok(root) => root,
            Err(error) => {
                self.listing_loader.error = Some(error.to_string());
                return;
            }
        };
        let request = Request {
            root,
            folder: self.cwd.clone(),
            search: self.search.clone(),
            favorites: if self.cwd == FAVORITES_REL && self.search.trim().is_empty() {
                self.settings.favorite_assets.iter().cloned().collect()
            } else {
                Default::default()
            },
            cached_names: self.mesh_names.clone(),
            filters: self.filters,
            need_tree: !self.tree_snapshot_ready(),
            tree_only: self.listing_loader.tree_only,
        };
        let context = ctx.clone();
        let executor = self
            .listing_loader
            .executor
            .get_or_insert_with(|| BackgroundExecutor::new(1, 1));
        match executor.try_submit_latest_notifying(
            ListingLoader::key(),
            move |token| request.read(&token),
            move || context.request_repaint(),
        ) {
            Ok(id) => self.listing_loader.pending = Some(id),
            Err(error) => {
                self.listing_loader.error = Some(format!("Запуск сканирования: {error:?}"))
            }
        }
    }

    pub(super) fn listing_status_ui(&mut self, ui: &mut egui::Ui) -> bool {
        if let Some(error) = &self.listing_loader.error {
            ui.label("Не удалось загрузить список ассетов");
            ui.weak(error);
            if ui.button("Повторить").clicked() {
                self.listing_loader.error = None;
                // Retry starts before painting the next frame, even when the editor is otherwise idle.
                ui.ctx().request_repaint();
            }
            return self.listing.is_none();
        }
        if self.listing.is_none() {
            // Tree navigation may invalidate after the one tick for this frame.
            if self.listing_loader.pending.is_none() {
                ui.ctx().request_repaint();
            }
            ui.weak("Загрузка списка…");
            return true;
        }
        false
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc::channel, time::Duration};

    #[test]
    fn hello_egui_async_listing_notification_means_result_is_readable() {
        let executor = BackgroundExecutor::new(1, 1);
        for sequence in 0..64 {
            let (tx, rx) = channel();
            executor
                .try_submit_latest_notifying(
                    ListingLoader::key(),
                    move |_| sequence,
                    move || {
                        let _ = tx.send(());
                    },
                )
                .unwrap();
            rx.recv_timeout(Duration::from_secs(3)).unwrap();
            let ready = executor.drain_ready();
            assert_eq!(ready.len(), 1);
            assert_eq!(
                ready.into_iter().next().unwrap().downcast::<i32>(),
                Ok(sequence)
            );
        }
    }

    #[test]
    fn hello_egui_async_listing_drop_does_not_wait_for_filesystem_io() {
        let executor = BackgroundExecutor::new(1, 1);
        let (entered, entered_rx) = channel();
        let (release, gate) = channel();
        let (exited, exited_rx) = channel();
        executor
            .try_submit_latest(ListingLoader::key(), move |token| {
                entered.send(()).unwrap();
                gate.recv_timeout(Duration::from_secs(4)).ok();
                exited.send(token.is_cancelled()).ok();
            })
            .unwrap();
        entered_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let mut loader = ListingLoader::default();
        loader.executor = Some(executor);
        let (dropped, drop_rx) = channel();
        std::thread::spawn(move || {
            drop(loader);
            dropped.send(()).ok();
        });
        let returned_without_join = drop_rx.recv_timeout(Duration::from_secs(2)).is_ok();
        release.send(()).ok();
        assert!(returned_without_join, "editor teardown waited for read_dir");
        assert!(exited_rx.recv_timeout(Duration::from_secs(3)).unwrap());
    }

    #[test]
    fn hello_egui_async_listing_matches_directory_search_favorites_and_empty_tree_oracle() {
        super::super::tests::sg22i_material_files::with_folder_tree_fixture(|| {
            let root = std::path::absolute(ROOT).unwrap();
            for rel in ["scenes/Pack", "scenes/Pack/Nested", ".hidden"] {
                std::fs::create_dir_all(root.join(rel)).unwrap();
            }
            for rel in [
                "scenes/Pack/Color.png",
                "scenes/Pack/Nested/Fog.geb",
                ".hidden/Pack.geb",
                "scenes/hidden.blend",
                "scenes/no_type.zzz",
            ] {
                std::fs::write(root.join(rel), []).unwrap();
            }
            let favorites: HashSet<_> = ["scenes/Pack/Color.png", "scenes/ghost.png"]
                .map(str::to_owned)
                .into_iter()
                .collect();
            let mut dirs = Vec::new();
            walk_dirs(&root, "", &mut dirs);
            for (folder, query) in [
                ("", ""),
                ("scenes", ""),
                ("scenes/Pack", ""),
                (FAVORITES_REL, ""),
                (BUILTIN_REL, ""),
                ("scenes", r"pAcK\NeStEd"),
            ] {
                for need_tree in [false, true] {
                    for texture in [false, true] {
                        let filters = KindFilters {
                            texture,
                            ..Default::default()
                        };
                        let snapshot = Request {
                            root: root.clone(),
                            folder: folder.into(),
                            search: query.into(),
                            filters,
                            favorites: favorites.clone(),
                            cached_names: Default::default(),
                            need_tree,
                            tree_only: false,
                        }
                        .read(&CancelToken::default())
                        .unwrap();
                        let mut oracle = if !query.is_empty() {
                            search_all(&root, query)
                        } else if folder == BUILTIN_REL {
                            vec![]
                        } else if folder == FAVORITES_REL {
                            let mut files = vec![];
                            walk_files(&root, "", &mut files);
                            files.retain(|e| favorites.contains(&e.rel));
                            files
                        } else {
                            scan_dir(&root, folder)
                        };
                        oracle.retain(|e| filters.allows(e.kind));
                        let keys = |entries: Vec<AssetEntry>| {
                            entries
                                .into_iter()
                                .map(|e| (e.rel, e.kind, e.size))
                                .collect::<Vec<_>>()
                        };
                        assert_eq!(keys(snapshot.entries.unwrap()), keys(oracle));
                        assert_eq!(snapshot.dirs.as_ref(), need_tree.then_some(&dirs));
                    }
                }
            }
            let mut browser = Browser::default();
            browser.listing_loader.tree_ready = true; // an already-scanned empty project
            assert!(browser.tree_snapshot_ready());
            browser.invalidate_tree();
            assert!(!browser.tree_snapshot_ready());
        });
    }
}
