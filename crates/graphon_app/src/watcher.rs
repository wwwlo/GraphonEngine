//! Файловый вотчер assets/ (этап 15d) — авто-реимпорт как в Unigine:
//! внешние правки ассетов (сохранение из DCC, синхронизация VCS) ловятся
//! `notify`'м, пачка событий сглаживается дебаунсом и раз в кадр
//! выгребается главным циклом (main.rs): изменившийся ассет реимпортируется
//! на месте ([`crate::world::World::reimport_asset`]), структурные события
//! (папки, переименования) дают полный рескан.
//!
//! Фильтрация шума: `.runtimes` и неизвестные расширения игнорируются.
//! Изменение `.meta` направляется к исходному ассету: импортные настройки
//! и UID могут измениться извне. Самостоятельная запись `.meta` не вызывает
//! цикл, потому что refresh_meta записывает файл лишь при изменении полей.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use notify::Watcher as _;

/// Пауза тишины перед отдачей пачки (DCC пишут файлы несколькими событиями).
pub const DEBOUNCE: Duration = Duration::from_millis(300);

/// Событие ассет-системы после фильтрации и слияния пачки.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssetEvent {
    /// Файл ассета создан/изменён/удалён (rel от корня, «/»).
    Changed(String),
    /// Структурное изменение (папки, переименования, ошибки вотчера) —
    /// полный рескан реестра/базы и инвалидация браузера.
    Structural,
}

/// Живой вотчер корня ассетов. None при ошибке запуска — редактор живёт
/// без авто-реимпорта (кнопка Reimport работает как раньше).
pub struct Watcher {
    root: PathBuf,
    rx: Receiver<notify::Result<notify::Event>>,
    _watcher: notify::RecommendedWatcher,
    buffer: Vec<AssetEvent>,
    last_event: Option<Instant>,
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
        log::info!("вотчер ассетов: {} (авто-реимпорт вкл)", root.display());
        Some(Watcher {
            root: root.to_path_buf(),
            rx,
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
        if quiet && !self.buffer.is_empty() {
            merge(std::mem::take(&mut self.buffer))
        } else {
            Vec::new()
        }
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
    // Папка/переименование — по виду события (путь мог уже исчезнуть):
    // структурное событие, полный рескан.
    let folder_event = match (&event.kind, event.paths.first()) {
        (EventKind::Create(notify::event::CreateKind::Folder), _) => true,
        (EventKind::Remove(notify::event::RemoveKind::Folder), _) => true,
        (EventKind::Modify(notify::event::ModifyKind::Name(_)), _) => true,
        (_, Some(p)) => p.is_dir(),
        _ => false,
    };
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
        // Неклассифицируемое: папка/переименование — структурное,
        // файл-шум (.blend1, temp) — игнор.
        if folder_event {
            out.push(AssetEvent::Structural);
        }
    }
    out
}

/// rel-путь от корня вотчера с «/»; вне корня — None.
fn root_rel(path: &Path, root: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    Some(rel.to_string_lossy().replace('\\', "/"))
}

/// Слияние пачки: уникальные Changed + не больше одного Structural
/// (чистая функция — тесты).
fn merge(events: Vec<AssetEvent>) -> Vec<AssetEvent> {
    let mut out: Vec<AssetEvent> = Vec::new();
    let mut structural = false;
    for e in events {
        match e {
            AssetEvent::Structural => structural = true,
            changed @ AssetEvent::Changed(_) => {
                if !out.contains(&changed) {
                    out.push(changed);
                }
            }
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

        // Создание/удаление папки — структурное событие.
        let out = map_event(
            &ev(
                notify::EventKind::Create(CreateKind::Folder),
                r"assets\meshes\new",
            ),
            root,
        );
        assert_eq!(out, vec![AssetEvent::Structural]);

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
