//! Настройки редактора вне контента проекта (этап 15e) — избранное и
//! сохранённые поиски Content Browser. Аналог Saved Searches Unity (папка
//! Preferences) и favorites Unigine: это пользовательские данные, а не
//! ассеты, поэтому живут вне assets/ — `%APPDATA%\graphon\editor_settings.yaml`
//! (Windows; фолбэк — файл в домашнем каталоге).
//!
//! Загрузка — при старте редактора, сохранение — при каждом изменении
//! (файл крошечный; конкурентной записи нет — UI-поток один).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Сохранённый поисковый запрос: имя, строка поиска и включённые типы
/// (пустой вектор = все типы).
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug, Default)]
pub struct SavedSearch {
    pub name: String,
    pub query: String,
    #[serde(default)]
    pub kinds: Vec<String>,
}

/// Пользовательские настройки Content Browser.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug, Default)]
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
    /// `~/.graphon/editor_settings.yaml`. None — нет ни одного каталога.
    fn config_path() -> Option<PathBuf> {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return Some(PathBuf::from(appdata).join("graphon").join("editor_settings.yaml"));
        }
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(|home| PathBuf::from(home).join(".graphon_editor_settings.yaml"))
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

    /// Путь избранного ассета после переноса/переименования файла (DB1).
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

    /// Замена путей избранного после переноса/переименования (DB1):
    /// точная — для файла, префиксная — для папки (с её содержимым).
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
}
