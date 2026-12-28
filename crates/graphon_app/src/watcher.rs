//! Файловый вотчер assets/ (этап 15d) — авто-реимпорт как в Unigine:
//! внешние правки ассетов (сохранение из DCC, синхронизация VCS) ловятся
//! `notify`'м, пачка событий сглаживается дебаунсом и раз в кадр
//! выгребается главным циклом (main.rs): изменившийся ассет реимпортируется
//! на месте ([`crate::world::World::reimport_asset`]), структурные события
//! (папки, переименования) обновляют только затронутое поддерево.
//!
//! Фильтрация шума: `.runtimes` и неизвестные расширения игнорируются.
//! Изменение `.meta` направляется к исходному ассету: импортные настройки
//! и UID могут измениться извне. Самостоятельная запись `.meta` не вызывает
//! цикл, потому что refresh_meta записывает файл лишь при изменении полей.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, sync_channel, Receiver, SyncSender};
use std::time::UNIX_EPOCH;
use std::time::{Duration, Instant};

use notify::Watcher as _;

/// Пауза тишины перед отдачей пачки (DCC пишут файлы несколькими событиями).
pub const DEBOUNCE: Duration = Duration::from_millis(300);
/// Maximum offline changes dispatched to the UI on one frame.
const RECONCILE_EVENTS_PER_FRAME: usize = 16;

/// Событие ассет-системы после фильтрации и слияния пачки.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum AssetEvent {
    /// Файл ассета создан/изменён/удалён (rel от корня, «/»).
    Changed(String),
    /// A folder created, removed, or renamed. Reconcile this subtree
    /// alone; both rename endpoints are reported independently.
    TreeChanged(String),
    /// Lost watcher state (for example, backend error): full recovery scan.
    Structural,
}

/// Живой вотчер корня ассетов. None при ошибке запуска — редактор живёт
/// без авто-реимпорта (кнопка Reimport работает как раньше).
pub struct Watcher {
    root: PathBuf,
    rx: Receiver<notify::Result<notify::Event>>,
    reconciliation_rx: Receiver<AssetEvent>,
    _watcher: notify::RecommendedWatcher,
    buffer: Vec<AssetEvent>,
    last_event: Option<Instant>,
}

/// Reconcile changes made while the editor was closed without hashing or
/// reimporting on the editor thread. New paths are emitted before deletions,
/// allowing the database to transfer metadata by stable UID.
fn discover_offline_changes(root: &Path, tx: &SyncSender<AssetEvent>) -> Result<(), String> {
    let mut previous = match crate::asset_db::AssetDatabase::read_persistent(root, false) {
        Ok(db) => std::sync::Arc::unwrap_or_clone(db.records),
        Err(error) => {
            // The World already performs a full scan for an invalid index.
            log::debug!("startup asset reconciliation skipped: {error}");
            return Ok(());
        }
    };
    let modified_secs = |metadata: &std::fs::Metadata| {
        metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs())
    };
    if !crate::asset_ids::asset_scan_metadata(root).is_some_and(|meta| meta.is_dir()) {
        return Ok(());
    }
    let mut dirs = vec![root.to_path_buf()];
    let mut complete = true;
    while let Some(dir) = dirs.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) => {
                log::warn!(
                    "asset reconciliation cannot read {}: {error}",
                    dir.display()
                );
                complete = false;
                continue;
            }
        };
        for result in entries {
            let entry = match result {
                Ok(entry) => entry,
                Err(error) => {
                    log::warn!("asset reconciliation directory read: {error}");
                    complete = false;
                    continue;
                }
            };
            let path = entry.path();
            let metadata = match std::fs::symlink_metadata(&path) {
                Ok(metadata) if crate::asset_ids::is_redirected(&metadata) => continue,
                Ok(metadata) => metadata,
                Err(error) => {
                    log::warn!("asset reconciliation metadata {}: {error}", path.display());
                    complete = false;
                    continue;
                }
            };
            let file_type = metadata.file_type();
            if file_type.is_dir() {
                let name = entry.file_name();
                if name.to_str().is_some_and(|name| {
                    name != crate::asset_ids::RUNTIMES_DIR && name != ".graphon"
                }) {
                    dirs.push(path);
                }
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if crate::asset_ids::meta_kind_of(name).is_none() {
                continue;
            }
            let Ok(relative) = path.strip_prefix(root) else {
                continue;
            };
            let rel = relative.to_string_lossy().replace('\\', "/");
            let prior = previous.remove(&rel);
            let changed = prior.as_ref().is_none_or(|record| {
                record.size != metadata.len()
                    || modified_secs(&metadata) != Some(record.mtime)
                    || std::fs::metadata(crate::asset_ids::meta_path_of(&path))
                        .ok()
                        .and_then(|meta| modified_secs(&meta))
                        != Some(record.imported)
            });
            if changed && tx.send(AssetEvent::Changed(rel)).is_err() {
                return Ok(());
            }
        }
    }
    // Never interpret a permission error or partially unreadable subtree as
    // mass deletion. Live notify events will still reconcile later changes.
    if complete {
        for rel in previous.into_keys() {
            if crate::asset_ids::asset_file_gone(root, &rel)
                && tx.send(AssetEvent::Changed(rel)).is_err()
            {
                return Ok(());
            }
        }
    }
    Ok(())
}

impl Watcher {
    /// Запуск рекурсивного слежения корня. None — вотчер не поднялся.
    pub fn spawn(root: &Path) -> Option<Watcher> {
        let (tx, rx) = channel();
        let mut watcher = match notify::recommended_watcher(tx) {
            Ok(w) => w,
            Err(e) => {
                log::warn!("файловый вотчер не поднят: {e} — авто-реимпорт выключен");
                return None;
            }
        };
        if let Err(e) = watcher.watch(root, notify::RecursiveMode::Recursive) {
            log::warn!("вотчер {}: {e} — авто-реимпорт выключен", root.display());
            return None;
        }
        // Back-pressure prevents million-file imports from buffering a
        // million events or exhausting editor memory.
        let (reconciliation_tx, reconciliation_rx) = sync_channel(128);
        let startup_root = root.to_path_buf();
        if let Err(error) = std::thread::Builder::new()
            .name("graphon-asset-reconciliation".into())
            .spawn(move || {
                if let Err(error) = discover_offline_changes(&startup_root, &reconciliation_tx) {
                    log::warn!("asset index startup reconciliation failed: {error}");
                    let _ = reconciliation_tx.send(AssetEvent::Structural);
                }
            })
        {
            log::warn!("asset index reconciliation thread failed: {error}");
        }
        log::info!("вотчер ассетов: {} (авто-реимпорт вкл)", root.display());
        Some(Watcher {
            root: root.to_path_buf(),
            rx,
            reconciliation_rx,
            _watcher: watcher,
            buffer: Vec::new(),
            last_event: None,
        })
    }

    /// Выгребание пачки событий: копится, пока поток не затихнет на
    /// [`DEBOUNCE`]; пустой вектор — делать нечего (вызов раз в кадр).
    pub fn drain(&mut self) -> Vec<AssetEvent> {
        let mut got = false;
        while let Ok(msg) = self.rx.try_recv() {
            got = true;
            match msg {
                Ok(event) => self.buffer.extend(map_event(&event, &self.root)),
                Err(_) => self.buffer.push(AssetEvent::Structural),
            }
        }
        if got {
            self.last_event = Some(Instant::now());
        }
        let quiet = self.last_event.is_some_and(|t| t.elapsed() >= DEBOUNCE);
        let mut events = if quiet && !self.buffer.is_empty() {
            std::mem::take(&mut self.buffer)
        } else {
            Vec::new()
        };
        // Bounded work per editor frame even for a million-file library.
        // Unlike live DCC writes, the offline reconciliation queue does not
        // need a debounce: it already contains stable discovered paths.
        for _ in 0..RECONCILE_EVENTS_PER_FRAME {
            match self.reconciliation_rx.try_recv() {
                Ok(event) => events.push(event),
                Err(_) => break,
            }
        }
        // A case-only rename can arrive in separate notify batches. The
        // old name still opens the new file on case-insensitive NTFS.
        // Route both names to the real path so the UID/tags move before
        // any old record is removed and not re-added with the stale spelling.
        for event in &mut events {
            match event {
                AssetEvent::Changed(rel) | AssetEvent::TreeChanged(rel) => {
                    if let Some(actual) = crate::asset_ids::actual_asset_rel(&self.root, rel) {
                        *rel = actual;
                    }
                }
                AssetEvent::Structural => {}
            }
        }
        merge(events)
    }
}

/// Событие notify → события ассет-системы (чистая функция — тесты).
fn map_event(event: &notify::Event, root: &Path) -> Vec<AssetEvent> {
    use notify::EventKind;
    match event.kind {
        // Чтение файлов (скан, поиск) — не изменение; прочее — шум.
        EventKind::Access(_) | EventKind::Other | EventKind::Any => return Vec::new(),
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_) => {}
    }
    // Notify may deliver the old and new rename endpoints in one event,
    // or in separate events. The path that vanished is no longer a directory.
    let folder_event = matches!(
        event.kind,
        EventKind::Create(notify::event::CreateKind::Folder)
            | EventKind::Remove(notify::event::RemoveKind::Folder)
    );
    let rename_event = matches!(
        event.kind,
        EventKind::Modify(notify::event::ModifyKind::Name(_))
    );
    // A folder can itself have a dot in its name. When notify reports
    // both endpoints, the surviving destination identifies the old path.
    let renamed_directory = rename_event && event.paths.iter().any(|path| path.is_dir());
    let mut out = Vec::new();
    for path in &event.paths {
        // Служебные пути: runtime-конверсии и сайдкары пишем сами — их
        // события породили бы бесконечный цикл реимпорта.
        if path
            .components()
            .any(|c| c.as_os_str().to_string_lossy() == crate::asset_ids::RUNTIMES_DIR)
        {
            continue;
        }
        // A folder rename reports both endpoints. Process only these
        // directory prefixes; do not rebuild the entire asset database.
        if folder_event
            || renamed_directory
            || path.is_dir()
            || (rename_event && path.extension().is_none())
        {
            if let Some(rel) = root_rel(path, root) {
                if rel.is_empty() {
                    out.push(AssetEvent::Structural);
                } else {
                    out.push(AssetEvent::TreeChanged(rel));
                }
            }
            continue;
        }
        if let Some(rel) = root_rel(path, root) {
            if let Some(source) = rel.strip_suffix(".meta") {
                let name = Path::new(source)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default();
                if crate::asset_ids::meta_kind_of(name).is_some() {
                    out.push(AssetEvent::Changed(source.to_string()));
                }
                continue;
            }
        }
        if let Some(rel) = root_rel(path, root) {
            let name = Path::new(&rel)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_string();
            // П5а: sidecar-покраска `.paint` не классифицируется сам —
            // его событие мапится в source-файл. Внешняя правка .paint
            // реимпортирует меш; кисть редактора (П5c) пишет .paint на
            // commit/undo — событие проходит в реимпорт, конверсия
            // перекрашивает runtime и пишет отпечаток в .meta, после
            // чего повторные события уходят в no-op по отпечатку.
            if let Some(src_name) = graphon_render::paint::source_file_name_of(&name) {
                if crate::asset_ids::meta_kind_of(src_name).is_some() {
                    out.push(AssetEvent::Changed(
                        rel.strip_suffix(".paint").unwrap_or(&rel).to_string(),
                    ));
                    continue;
                }
            } else if crate::asset_ids::meta_kind_of(&name).is_some()
                || name.ends_with(".gstyle")
                || name.ends_with(".guivm")
                || name.ends_with(".guit")
            {
                // UI style sheets are data dependencies, not yet classified
                // as separate browser asset kinds.
                out.push(AssetEvent::Changed(rel));
                continue;
            }
        }
        // Unknown files (for example Blender backups) are noise.
    }
    out
}

/// rel-путь от корня вотчера с «/»; вне корня — None.
fn root_rel(path: &Path, root: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    Some(rel.to_string_lossy().replace('\\', "/"))
}

/// Deduplicate event storms in O(n) rather than scanning the output for
/// every file. An unknown structural error still forces recovery.
fn merge(events: Vec<AssetEvent>) -> Vec<AssetEvent> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut structural = false;
    for event in events {
        if event == AssetEvent::Structural {
            structural = true;
        } else if seen.insert(event.clone()) {
            out.push(event);
        }
    }
    if structural {
        out.push(AssetEvent::Structural);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{CreateKind, DataChange, ModifyKind, RemoveKind};

    fn ev(kind: notify::EventKind, path: &str) -> notify::Event {
        notify::Event::new(kind).add_path(PathBuf::from(path))
    }
    #[test]
    fn gstyle_asset_changes_are_reimported() {
        let root = Path::new("assets");
        let event = ev(
            notify::EventKind::Modify(ModifyKind::Data(DataChange::Any)),
            "assets/ui_styles/default.gstyle",
        );
        assert_eq!(
            map_event(&event, root),
            vec![AssetEvent::Changed("ui_styles/default.gstyle".to_string())],
        );
    }

    /// Фильтрация: классифицируемые файлы → Changed с rel-путём; служебные
    /// (.runtimes, .meta, .blend1) — мимо; папки — Structural.
    #[test]
    fn map_event_filters_noise() {
        let root = Path::new("assets");
        // Изменение текстуры: Changed с прямыми слэшами.
        let out = map_event(
            &ev(
                notify::EventKind::Modify(ModifyKind::Data(DataChange::Any)),
                r"assets\textures\grid.png",
            ),
            root,
        );
        assert_eq!(out, vec![AssetEvent::Changed("textures/grid.png".into())]);

        // An external sidecar edit must invalidate UID/import metadata.
        assert_eq!(
            map_event(
                &ev(
                    notify::EventKind::Modify(ModifyKind::Data(DataChange::Any)),
                    r"assets\textures\grid.png.meta",
                ),
                root,
            ),
            vec![AssetEvent::Changed("textures/grid.png".into())],
        );

        // Runtime-папка — служебная.
        assert!(map_event(
            &ev(
                notify::EventKind::Create(CreateKind::File),
                r"assets\.runtimes\ab\ab01.glb",
            ),
            root
        )
        .is_empty());

        // Файл-шум (.blend1 — бэкап Blender) игнорируется.
        assert!(map_event(
            &ev(
                notify::EventKind::Create(CreateKind::File),
                r"assets\meshes\scene.blend1",
            ),
            root
        )
        .is_empty());

        // П5а: sidecar `.paint` мапится в source-файл (правка покраски
        // извне реимпортирует меш); source неизвестного типа — шум.
        let out = map_event(
            &ev(
                notify::EventKind::Modify(ModifyKind::Data(DataChange::Any)),
                r"assets\meshes\hero.gem.paint",
            ),
            root,
        );
        assert_eq!(out, vec![AssetEvent::Changed("meshes/hero.gem".into())]);
        assert!(map_event(
            &ev(
                notify::EventKind::Modify(ModifyKind::Data(DataChange::Any)),
                r"assets\meshes\notasset.txt.paint",
            ),
            root
        )
        .is_empty());

        // Создание/удаление папки обновляет только эту папку.
        let out = map_event(
            &ev(
                notify::EventKind::Create(CreateKind::Folder),
                r"assets\meshes\new",
            ),
            root,
        );
        assert_eq!(out, vec![AssetEvent::TreeChanged("meshes/new".into())]);

        // Удаление ассета несёт путь — Changed (реимпорт поймет отсутствие).
        let out = map_event(
            &ev(
                notify::EventKind::Remove(RemoveKind::File),
                r"assets\sounds\x.wav",
            ),
            root,
        );
        assert_eq!(out, vec![AssetEvent::Changed("sounds/x.wav".into())]);

        // Чтение (доступ) — не изменение.
        assert!(map_event(
            &ev(
                notify::EventKind::Access(notify::event::AccessKind::Close(
                    notify::event::AccessMode::Read
                )),
                r"assets\sounds\x.wav"
            ),
            root
        )
        .is_empty());

        // Вне корня — мимо.
        assert!(map_event(
            &ev(notify::EventKind::Create(CreateKind::File), r"другое\x.png"),
            root
        )
        .is_empty());
    }

    #[test]
    fn folder_rename_reports_both_subtrees_without_full_rebuild() {
        use notify::event::RenameMode;
        let root = Path::new("assets");
        let rename = notify::Event::new(notify::EventKind::Modify(ModifyKind::Name(
            RenameMode::Both,
        )))
        .add_path(PathBuf::from("assets/old_folder"))
        .add_path(PathBuf::from("assets/new_folder"));
        assert_eq!(
            map_event(&rename, root),
            vec![
                AssetEvent::TreeChanged("old_folder".into()),
                AssetEvent::TreeChanged("new_folder".into()),
            ]
        );
    }

    #[test]
    fn dotted_folder_rename_treats_both_endpoints_as_directories() {
        use notify::event::RenameMode;
        let root = std::env::temp_dir().join(format!(
            "graphon_watcher_dotted_folder_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("new.v2")).unwrap();
        let rename = notify::Event::new(notify::EventKind::Modify(ModifyKind::Name(
            RenameMode::Both,
        )))
        .add_path(root.join("old.v1"))
        .add_path(root.join("new.v2"));
        assert_eq!(
            map_event(&rename, &root),
            vec![
                AssetEvent::TreeChanged("old.v1".into()),
                AssetEvent::TreeChanged("new.v2".into()),
            ]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn file_rename_only_changes_the_two_assets() {
        use notify::event::RenameMode;
        let root = Path::new("assets");
        let rename = notify::Event::new(notify::EventKind::Modify(ModifyKind::Name(
            RenameMode::Both,
        )))
        .add_path(PathBuf::from("assets/old.png"))
        .add_path(PathBuf::from("assets/new.png"));
        assert_eq!(
            map_event(&rename, root),
            vec![
                AssetEvent::Changed("old.png".into()),
                AssetEvent::Changed("new.png".into()),
            ]
        );
    }

    #[test]
    fn offline_reconciliation_detects_folder_move_before_deletion() {
        let root = std::env::temp_dir().join(format!(
            "graphon_watcher_offline_{}_{}",
            std::process::id(),
            "folder_move"
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("old")).unwrap();
        std::fs::write(root.join("old/mesh.glb"), b"mesh").unwrap();
        let mut db = crate::asset_db::AssetDatabase::scan(&root);
        let uid = db.by_rel["old/mesh.glb"];
        db.set_tags(&root, "old/mesh.glb", &["Offline".into()]);
        std::fs::rename(root.join("old"), root.join("new")).unwrap();

        // Loading the snapshot must preserve the old path long enough for a
        // new UID match to transfer its metadata during reconciliation.
        let mut loaded = crate::asset_db::AssetDatabase::load_or_scan(&root);
        assert!(loaded.records.contains_key("old/mesh.glb"));
        let (tx, rx) = sync_channel(32);
        discover_offline_changes(&root, &tx).unwrap();
        let events: Vec<AssetEvent> = rx.try_iter().collect();
        assert_eq!(
            events,
            vec![
                AssetEvent::Changed("new/mesh.glb".into()),
                AssetEvent::Changed("old/mesh.glb".into()),
            ]
        );
        for event in events {
            if let AssetEvent::Changed(rel) = event {
                if root.join(&rel).is_file() {
                    loaded.refresh_one(&root, &rel).unwrap();
                } else {
                    loaded.remove_and_persist(&root, &rel);
                }
            }
        }
        let current = &loaded.records["new/mesh.glb"];
        assert_eq!(current.uid, uid);
        assert_eq!(current.tags, vec!["Offline"]);
        assert!(!loaded.records.contains_key("old/mesh.glb"));
        let restored = crate::asset_db::AssetDatabase::load_persistent(&root).unwrap();
        assert_eq!(restored.records["new/mesh.glb"].tags, vec!["Offline"]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(windows)]
    #[test]
    fn offline_case_only_rename_reports_destination_before_source() {
        let root = std::env::temp_dir().join(format!(
            "graphon_watcher_case_rename_{}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        let old = root.join("asset.png");
        let new = root.join("Asset.png");
        std::fs::write(&old, b"content").unwrap();
        let db = crate::asset_db::AssetDatabase::scan(&root);
        let uid = db.by_rel["asset.png"];
        std::fs::rename(&old, &new).unwrap();
        std::fs::rename(
            crate::asset_ids::meta_path_of(&old),
            crate::asset_ids::meta_path_of(&new),
        )
        .unwrap();
        let (tx, rx) = sync_channel(32);
        discover_offline_changes(&root, &tx).unwrap();
        let events: Vec<AssetEvent> = rx.try_iter().collect();
        let mut loaded = crate::asset_db::AssetDatabase::load_or_scan(&root);
        for event in &events {
            if let AssetEvent::Changed(rel) = event {
                if crate::asset_ids::asset_file_gone(&root, rel) {
                    loaded.remove_and_persist(&root, rel);
                } else {
                    loaded.refresh_one(&root, rel).unwrap();
                }
            }
        }
        let result = loaded.records.get("Asset.png").map(|entry| entry.uid);
        let count = loaded.len();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            events,
            vec![
                AssetEvent::Changed("Asset.png".into()),
                AssetEvent::Changed("asset.png".into())
            ]
        );
        assert_eq!(result, Some(uid));
        assert_eq!(count, 1);
    }

    /// Слияние пачки: дубли схлопываются, Structural один в хвосте.
    #[test]
    fn merge_collapses_batch() {
        let merged = merge(vec![
            AssetEvent::Changed("a.png".into()),
            AssetEvent::Changed("a.png".into()),
            AssetEvent::Structural,
            AssetEvent::Changed("b.glb".into()),
            AssetEvent::Structural,
        ]);
        assert_eq!(
            merged,
            vec![
                AssetEvent::Changed("a.png".into()),
                AssetEvent::Changed("b.glb".into()),
                AssetEvent::Structural,
            ]
        );
        assert!(merge(Vec::new()).is_empty());
    }
}
