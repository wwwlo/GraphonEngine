//! Настройки редактора вне контента проекта (этапы 15e и 27) — избранное и
//! сохранённые поиски Content Browser, состояние панелей/окон, вьюпорт,
//! геометрия окна ОС и последняя сцена. Аналог Saved Searches Unity (папка
//! Preferences) и favorites Unigine: это пользовательские данные, а не
//! ассеты, поэтому живут вне assets/ — `%APPDATA%\graphon\editor_settings.yaml`
//! (Windows; фолбэк — файл в домашнем каталоге).
//!
//! Загрузка — при старте редактора, сохранение — диффом не чаще раза в ~2 с
//! из кадра (файл крошечный; конкурентной записи нет — UI-поток один).
//! `GRAPHON_SETTINGS=off` выключает чтение и запись (детерминизм смоуков),
//! `GRAPHON_SETTINGS=<путь>` подменяет файл (тесты).

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::content_browser::KindFilters;

/// Сохранённый поисковый запрос: имя, строка поиска и включённые типы
/// (пустой вектор = все типы).
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug, Default)]
pub struct SavedSearch {
    pub name: String,
    pub query: String,
    #[serde(default)]
    pub kinds: Vec<String>,
}

/// Геометрия окна ОС (этап 27): физический размер и позиция. При
/// развёрнутом окне размер/позиция не обновляются — хранится нормальное
/// (восстановленное) состояние, чтобы «Свернуть в окно» вернуло разумное.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct WindowPrefs {
    /// Физический размер окна, px.
    #[serde(default = "default_window_size")]
    pub size: [u32; 2],
    /// Физическая позиция левого верхнего угла (None — пускать ОС само).
    #[serde(default)]
    pub pos: Option<[i32; 2]>,
    /// Окно развёрнуто на весь экран.
    #[serde(default)]
    pub maximized: bool,
}

fn default_window_size() -> [u32; 2] {
    // Дублирует INITIAL_SIZE из main.rs (crate::main недоступен из либы).
    [1280, 720]
}

impl Default for WindowPrefs {
    fn default() -> Self {
        Self { size: default_window_size(), pos: None, maximized: false }
    }
}

/// Состояние панелей и окон UI (этапы 27 и 29): флаги открытости,
/// прикрепление окон к сторонам экрана, поиски, раскрытые деревья, фильтры
/// типов. Позиции/размеры плавающих окон egui не сохраняются (egui
/// persistence выключен) — только флаги.
// Без Eq: float_rects (39e) несёт f32 — PartialEq достаточно.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct UiPrefs {
    /// Весь UI редактора показан (F1).
    #[serde(default = "default_true")]
    pub visible: bool,
    /// Плавающие окна: «GraphonEngine», «История», «Анимация»
    /// («Освещение»/«Звук» удалены в 39d — узел «Мир» в «Иерархии»).
    #[serde(default = "default_true")]
    pub main_open: bool,
    #[serde(default = "default_true")]
    pub history_open: bool,
    #[serde(default = "default_true")]
    pub anim_open: bool,
    /// Док-панели: Content Browser (Ctrl+B), «Параметры» (Ctrl+I),
    /// «Иерархия» (Ctrl+H).
    #[serde(default)]
    pub browser_open: bool,
    #[serde(default = "default_true")]
    pub details_open: bool,
    #[serde(default = "default_true")]
    pub outliner_open: bool,
    /// Плавающее окно «Частицы».
    #[serde(default)]
    pub particles_open: bool,
    /// Редакторы графов открыты (без загруженного ассета — окно с выбором).
    #[serde(default)]
    pub shader_editor_open: bool,
    #[serde(default)]
    pub behavior_editor_open: bool,
    /// Прикрепление к стороне экрана (этап 29): true — док-панель, false —
    /// плавающее окно. Три классических дока прикреплены по умолчанию,
    /// бывшие плавающие окна — нет.
    #[serde(default = "default_true")]
    pub details_docked: bool,
    #[serde(default = "default_true")]
    pub outliner_docked: bool,
    #[serde(default = "default_true")]
    pub browser_docked: bool,
    #[serde(default)]
    pub main_docked: bool,
    #[serde(default)]
    pub history_docked: bool,
    #[serde(default)]
    pub anim_docked: bool,
    #[serde(default)]
    pub particles_docked: bool,
    #[serde(default)]
    pub shader_editor_docked: bool,
    #[serde(default)]
    pub behavior_editor_docked: bool,
    /// Прямоугольники [x, y, w, h] плавающих окон по заголовку (этап 39e):
    /// раскладка панелей переживает перезапуск, как в Unity/UE.
    #[serde(default)]
    pub float_rects: BTreeMap<String, [f32; 4]>,
    /// Поиск и раскрытые узлы дерева «Иерархии» (сортированный список).
    #[serde(default)]
    pub outliner_search: String,
    #[serde(default)]
    pub outliner_expanded: Vec<String>,
    /// Активная вкладка «Параметров» (PM3): ключ PanelTab — «node»/«physics».
    #[serde(default)]
    pub details_tab: String,
    /// Content Browser: папка (rel), поиск, раскрытые узлы, фильтры типов.
    #[serde(default)]
    pub browser_cwd: String,
    #[serde(default)]
    pub browser_search: String,
    #[serde(default)]
    pub browser_expanded: Vec<String>,
    #[serde(default)]
    pub browser_filters: KindFilters,
}

fn default_true() -> bool {
    true
}

impl Default for UiPrefs {
    /// Дефолты совпадают с первым запуском редактора: все окна и доки
    /// открыты, кроме браузера/частиц/графов (те закрыты).
    fn default() -> Self {
        Self {
            visible: true,
            main_open: true,
            history_open: true,
            anim_open: true,
            browser_open: false,
            details_open: true,
            outliner_open: true,
            particles_open: false,
            shader_editor_open: false,
            behavior_editor_open: false,
            details_docked: true,
            outliner_docked: true,
            browser_docked: true,
            main_docked: false,
            history_docked: false,
            anim_docked: false,
            particles_docked: false,
            shader_editor_docked: false,
            behavior_editor_docked: false,
            outliner_search: String::new(),
            outliner_expanded: Vec::new(),
            details_tab: "node".to_string(),
            browser_cwd: String::new(),
            browser_search: String::new(),
            browser_expanded: Vec::new(),
            browser_filters: KindFilters::default(),
            float_rects: BTreeMap::new(),
        }
    }
}

/// Вьюпорт (этап 27): сетка (шаг = он же шаг Ctrl-привязки) и значки
/// сущностей.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct ViewportPrefs {
    #[serde(default = "default_true")]
    pub show_grid: bool,
    #[serde(default = "default_grid_step")]
    pub grid_step: f32,
    #[serde(default = "default_true")]
    pub show_icons: bool,
    #[serde(default)]
    pub show_icon_labels: bool,
}

fn default_grid_step() -> f32 {
    1.0
}

impl Default for ViewportPrefs {
    fn default() -> Self {
        Self {
            show_grid: true,
            grid_step: default_grid_step(),
            show_icons: true,
            show_icon_labels: false,
        }
    }
}

/// Пользовательские настройки редактора.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct EditorSettings {
    /// Избранные папки (rel от корня ассетов).
    #[serde(default)]
    pub favorite_folders: Vec<String>,
    /// Избранные ассеты (rel от корня ассетов).
    #[serde(default)]
    pub favorite_assets: Vec<String>,
    /// Сохранённые поиски (в порядке добавления).
    #[serde(default)]
    pub saved_searches: Vec<SavedSearch>,
    /// Геометрия окна ОС (этап 27).
    #[serde(default)]
    pub window: WindowPrefs,
    /// Панели и окна UI (этап 27).
    #[serde(default)]
    pub ui: UiPrefs,
    /// Вьюпорт: сетка и значки (этап 27).
    #[serde(default)]
    pub viewport: ViewportPrefs,
    /// Последняя сцена (этап 27): открывается при старте, если не задан
    /// GRAPHON_SCENE и файл существует.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_scene: Option<String>,
}

impl EditorSettings {
    /// Загрузка с диска; файла/папки нет или он битый — настройки по
    /// умолчанию (не ошибка).
    pub fn load() -> Self {
        match Self::config_path() {
            Some(path) => Self::load_from(&path).unwrap_or_default(),
            None => Self::default(),
        }
    }

    /// Сохранение на диск (тихо: недоступный диск не должен ронять UI).
    /// GRAPHON_SETTINGS=off — no-op.
    pub fn save(&self) {
        if let Some(path) = Self::config_path() {
            if let Err(e) = self.save_to(&path) {
                log::warn!("настройки редактора не сохранены: {e}");
            }
        }
    }

    pub fn load_from(path: &std::path::Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        serde_yaml_ng::from_str(&text).ok()
    }

    pub fn save_to(&self, path: &std::path::Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let body = serde_yaml_ng::to_string(self).map_err(|e| e.to_string())?;
        std::fs::write(path, body).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Путь настроек: `%APPDATA%\graphon\editor_settings.yaml`, фолбэк —
    /// `~/.graphon/editor_settings.yaml`. `GRAPHON_SETTINGS=off` — None
    /// (чтение и запись выключены), `GRAPHON_SETTINGS=<путь>` — этот путь.
    /// None — нет ни одного каталога.
    fn config_path() -> Option<PathBuf> {
        resolve_config_path(
            std::env::var_os("GRAPHON_SETTINGS").as_deref(),
            std::env::var_os("APPDATA").as_deref(),
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .as_deref(),
        )
    }

    /// Переключить папку в избранном. true — теперь в избранном.
    pub fn toggle_folder(&mut self, rel: &str) -> bool {
        toggle_string(&mut self.favorite_folders, rel)
    }

    /// Переключить ассет в избранном. true — теперь в избранном.
    pub fn toggle_asset(&mut self, rel: &str) -> bool {
        toggle_string(&mut self.favorite_assets, rel)
    }

    pub fn is_folder_favorite(&self, rel: &str) -> bool {
        self.favorite_folders.iter().any(|s| s == rel)
    }

    pub fn is_asset_favorite(&self, rel: &str) -> bool {
        self.favorite_assets.iter().any(|s| s == rel)
    }

    /// Сохранённый поиск с таким именем — заменяется, иначе добавляется.
    pub fn upsert_search(&mut self, search: SavedSearch) {
        match self.saved_searches.iter_mut().find(|s| s.name == search.name) {
            Some(slot) => *slot = search,
            None => self.saved_searches.push(search),
        }
    }

    pub fn remove_search(&mut self, name: &str) {
        self.saved_searches.retain(|s| s.name != name);
    }

    /// Точное обновление избранных ассетов после переименования (DB1).
    pub fn replace_asset_rel(&mut self, old: &str, new: &str) {
        for s in &mut self.favorite_assets {
            if s == old {
                *s = new.to_string();
            }
        }
    }

    /// Префикс-замена после переименования папки (DB1): её строка в
    /// избранных папках и все избранные ассеты внутри неё.
    pub fn replace_folder_rel(&mut self, old: &str, new: &str) {
        for s in &mut self.favorite_folders {
            if s == old {
                *s = new.to_string();
            }
        }
        let prefix = format!("{old}/");
        for s in &mut self.favorite_assets {
            if let Some(tail) = s.strip_prefix(prefix.as_str()) {
                *s = format!("{new}/{tail}");
            }
        }
    }
}

/// Чистая резолюция пути настроек (тестируемо без env): приоритет —
/// GRAPHON_SETTINGS (off | путь), затем APPDATA, затем домашний каталог.
fn resolve_config_path(
    graphon_settings: Option<&std::ffi::OsStr>,
    appdata: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    if let Some(v) = graphon_settings {
        if v == "off" {
            return None;
        }
        return Some(PathBuf::from(v));
    }
    if let Some(appdata) = appdata {
        return Some(PathBuf::from(appdata).join("graphon").join("editor_settings.yaml"));
    }
    home.map(|home| PathBuf::from(home).join(".graphon_editor_settings.yaml"))
}

/// Переключение строки в списке с сохранением порядка. true — добавлена.
fn toggle_string(list: &mut Vec<String>, value: &str) -> bool {
    match list.iter().position(|s| s == value) {
        Some(i) => {
            list.remove(i);
            false
        }
        None => {
            list.push(value.to_string());
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let p =
                std::env::temp_dir().join(format!("graphon_cfg_{}_{tag}", std::process::id()));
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

    /// Тумблеры избранного: добавить/убрать с сохранением порядка.
    #[test]
    fn toggles_add_and_remove() {
        let mut s = EditorSettings::default();
        assert!(s.toggle_folder("meshes"), "добавлена");
        assert!(s.toggle_asset("textures/grid.png"), "добавлен");
        assert!(s.toggle_asset("meshes/crate.glb"), "второй добавлен");
        assert_eq!(s.favorite_assets, ["textures/grid.png", "meshes/crate.glb"]);
        assert!(s.is_folder_favorite("meshes"));
        assert!(!s.toggle_folder("meshes"), "убрана");
        assert_eq!(s.favorite_assets, ["textures/grid.png", "meshes/crate.glb"], "папки не задели ассеты");
        assert!(s.favorite_folders.is_empty());
    }

    /// Переименование ассета/папки (DB1): точная замена у ассета и
    /// префиксная у папки (вместе с ассетами внутри неё).
    #[test]
    fn replace_rel_updates_favorites() {
        let mut s = EditorSettings::default();
        s.favorite_folders = vec!["scenes".into()];
        s.favorite_assets = vec!["scenes/a.png".into(), "meshes/b.glb".into()];
        s.replace_asset_rel("meshes/b.glb", "packs/b.glb");
        assert_eq!(s.favorite_assets, ["scenes/a.png", "packs/b.glb"]);
        s.replace_folder_rel("scenes", "cinematic");
        assert_eq!(s.favorite_folders, ["cinematic"]);
        assert_eq!(s.favorite_assets, ["cinematic/a.png", "packs/b.glb"], "ассет внутри папки уехал с ней");
    }

    /// Сохранённые поиски: upsert по имени заменяет, remove удаляет.
    #[test]
    fn saved_searches_upsert_and_remove() {
        let mut s = EditorSettings::default();
        s.upsert_search(SavedSearch {
            name: "Кубы".into(),
            query: "куб".into(),
            kinds: vec!["Mesh".into()],
        });
        s.upsert_search(SavedSearch {
            name: "Кубы".into(),
            query: "кубик".into(),
            kinds: Vec::new(),
        });
        assert_eq!(s.saved_searches.len(), 1, "замена, не дублирование");
        assert_eq!(s.saved_searches[0].query, "кубик");
        s.remove_search("Кубы");
        assert!(s.saved_searches.is_empty());
    }

    /// YAML туда-обратно: пустые списки не пишутся, поля переживают раунд.
    #[test]
    fn yaml_round_trip() {
        let t = TempDir::new("yaml");
        let path = t.0.join("editor_settings.yaml");
        let mut s = EditorSettings::default();
        s.toggle_folder("scenes");
        s.toggle_asset("sounds/ping.wav");
        s.upsert_search(SavedSearch {
            name: "Текстуры".into(),
            query: "grid".into(),
            kinds: vec!["Texture".into()],
        });
        s.save_to(&path).expect("сохранение");
        let loaded = EditorSettings::load_from(&path).expect("загрузка");
        assert_eq!(loaded, s);
        // Битый файл — настройки по умолчанию, не паника.
        std::fs::write(&path, "{").unwrap();
        assert_eq!(EditorSettings::load_from(&path), None);
    }

    /// Все секции этапа 27 переживают раунд: окно, UI, вьюпорт, сцена.
    #[test]
    fn sections_round_trip() {
        let t = TempDir::new("sections");
        let path = t.0.join("editor_settings.yaml");
        let mut s = EditorSettings::default();
        s.window = WindowPrefs { size: [1920, 1080], pos: Some([100, 50]), maximized: true };
        s.ui.browser_open = true;
        s.ui.anim_open = false;
        s.ui.outliner_search = "куб".into();
        s.ui.outliner_expanded = vec!["Комната".into(), "Комната/Стол".into()];
        // Вкладка «Параметров» (PM3).
        s.ui.details_tab = "physics".into();
        s.ui.browser_cwd = "meshes".into();
        s.ui.browser_expanded = vec!["meshes".into()];
        s.ui.browser_filters.texture = false;
        s.ui.browser_filters.sound = false;
        // Прикрепление окон (этап 29): плавающее → док и обратно.
        s.ui.details_docked = false;
        s.ui.main_docked = true;
        s.ui.anim_docked = true;
        s.ui.particles_docked = true;
        // Раскладка плавающих окон (39e): позиции переживают раунд.
        s.ui.float_rects
            .insert("Анимация".into(), [320.0, 140.0, 480.0, 360.0]);
        s.ui.behavior_editor_docked = true;
        s.viewport.show_grid = false;
        s.viewport.grid_step = 0.5;
        s.viewport.show_icons = false;
        s.viewport.show_icon_labels = true;
        s.last_scene = Some("assets/scenes/my.ges".into());
        s.save_to(&path).expect("сохранение");
        let loaded = EditorSettings::load_from(&path).expect("загрузка");
        assert_eq!(loaded, s);
    }

    /// Пустой файл настроек = дефолты всех секций (forward-compat: новые
    /// секции появляются у старых файлов сами).
    #[test]
    fn empty_file_gives_defaults() {
        let t = TempDir::new("empty");
        let path = t.0.join("editor_settings.yaml");
        std::fs::write(&path, "{}\n").unwrap();
        let loaded = EditorSettings::load_from(&path).expect("загрузка");
        assert_eq!(loaded, EditorSettings::default());
        assert_eq!(loaded.window.size, [1280, 720]);
        assert!(loaded.ui.visible && loaded.ui.main_open && loaded.ui.details_open);
        assert!(!loaded.ui.browser_open, "браузер закрыт по умолчанию");
        // Этап 29: классические доки прикреплены, окна — плавают.
        assert!(loaded.ui.details_docked && loaded.ui.outliner_docked && loaded.ui.browser_docked);
        assert!(
            !loaded.ui.main_docked
                && !loaded.ui.history_docked
                && !loaded.ui.anim_docked
                && !loaded.ui.particles_docked
                && !loaded.ui.shader_editor_docked
                && !loaded.ui.behavior_editor_docked,
            "плавающие окна по умолчанию не прикреплены"
        );
        assert!(loaded.viewport.show_grid);
    }

    /// Старый файл (только избранное, 15e) читается: новые секции — дефолт.
    #[test]
    fn legacy_favorites_file_still_loads() {
        let t = TempDir::new("legacy");
        let path = t.0.join("editor_settings.yaml");
        // Такой YAML писал этап 15e: только секция избранного.
        std::fs::write(
            &path,
            "favorite_folders:\n- meshes\nfavorite_assets: []\nsaved_searches: []\n",
        )
        .unwrap();
        let loaded = EditorSettings::load_from(&path).expect("загрузка");
        assert_eq!(loaded.favorite_folders, ["meshes"]);
        assert_eq!(loaded.window, WindowPrefs::default());
        assert_eq!(loaded.ui, UiPrefs::default());
        assert_eq!(loaded.viewport, ViewportPrefs::default());
        assert_eq!(loaded.last_scene, None);
    }

    /// Резолюция пути: GRAPHON_SETTINGS важнее APPDATA, off выключает всё,
    /// без env — APPDATA, затем домашний каталог.
    #[test]
    fn config_path_resolution() {
        use std::ffi::OsStr;
        let off = resolve_config_path(Some(OsStr::new("off")), Some(OsStr::new("A")), None);
        assert_eq!(off, None, "off — чтение и запись выключены");
        let custom =
            resolve_config_path(Some(OsStr::new("D:/tmp/s.yaml")), Some(OsStr::new("A")), None);
        assert_eq!(custom, Some(PathBuf::from("D:/tmp/s.yaml")));
        let appdata = resolve_config_path(None, Some(OsStr::new("A")), Some(OsStr::new("H")));
        assert_eq!(
            appdata,
            Some(PathBuf::from("A").join("graphon").join("editor_settings.yaml"))
        );
        let home = resolve_config_path(None, None, Some(OsStr::new("H")));
        assert_eq!(home, Some(PathBuf::from("H").join(".graphon_editor_settings.yaml")));
        assert_eq!(resolve_config_path(None, None, None), None);
    }
}
