//! Игровой UI: загрузка `.gui`-документов в ЕДИНЫЙ рантайм мира
//! (Этап 1, docs/ui.md — документ уровня settings.ui_doc; Этап 3 —
//! канвасы объектов: документ каждой сущности с компонентом Canvas
//! мержится в рантайм с префиксом `#<id>/`, см. UiDocument::append_prefixed).
//! Шрифты — из assets/fonts: ключ "default" резолвится в
//! roboto-regular.ttf (Apache-2.0, скачан с зеркала jsdelivr), остальные
//! ключи — `<key>.ttf`. Документ парсится serde_yaml_ng; раскладка и bake —
//! в graphon_ui (renderer-agnostic).

use crate::world::World;
use std::path::Path;

fn fonts_root() -> std::path::PathBuf {
    Path::new(crate::asset_ids::ASSETS_ROOT).join("fonts")
}

impl World {
    /// Догрузить UI-источник с диска и пересобрать рантайм.
    pub fn load_ui_source(&mut self, rel: &str) -> Result<(), String> {
        let path = Path::new(crate::asset_ids::ASSETS_ROOT).join(rel);
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let doc: graphon_ui::UiDocument =
            serde_yaml_ng::from_str(&text).map_err(|e| format!("разбор .gui: {e}"))?;
        self.ui_src.insert(rel.to_string(), doc);
        self.rebuild_ui();
        Ok(())
    }

    /// Применить правку документа из строки (undo/redo дизайнера, Этап 2:
    /// снапшоты без диска). rel — глобальный документ или канвас объекта.
    pub fn apply_ui_source_str(&mut self, rel: &str, text: &str) -> Result<(), String> {
        let doc: graphon_ui::UiDocument =
            serde_yaml_ng::from_str(text).map_err(|e| format!("разбор .gui: {e}"))?;
        self.ui_src.insert(rel.to_string(), doc);
        self.rebuild_ui();
        Ok(())
    }

    /// Собрать единый рантайм UI мира из ui_src: глобальный документ
    /// (world.ui_doc) первым, затем канвасы объектов с компонентом Canvas
    /// в порядке возрастания id (позже смержен — выше в z-порядке, ввод
    /// адресует верхний). Битый/отсутствующий канвас — WARN и пропуск,
    /// остальное рисуется.
    pub(crate) fn rebuild_ui(&mut self) {
        let mut mega = graphon_ui::UiDocument {
            version: 1,
            elements: Vec::new(),
        };
        if let Some(rel) = self.ui_doc.clone() {
            match self.ui_src.get(&rel) {
                Some(doc) => {
                    mega = doc.clone();
                }
                None => log::warn!("UI-документ «{rel}» не загружен — пропуск"),
            }
        }
        let mut canvases: Vec<(u64, String)> = self
            .instances
            .iter()
            .filter_map(|o| o.canvas.as_ref().map(|c| (o.id, c.clone())))
            .collect();
        canvases.sort_by_key(|(id, _)| *id);
        for (id, rel) in canvases {
            match self.ui_src.get(&rel) {
                Some(doc) => {
                    if let Err(e) = mega.append_prefixed(&format!("#{id}/"), doc) {
                        log::warn!("канвас #{id} («{rel}»): {e}");
                    }
                }
                None => log::warn!("канвас #{id}: документ «{rel}» не загружен — пропуск"),
            }
        }
        if mega.elements.is_empty() {
            *self.ui.borrow_mut() = None;
            return;
        }
        let fonts = collect_fonts(&mega);
        let runtime = graphon_ui::UiRuntime::new(mega, fonts);
        *self.ui.borrow_mut() = Some(runtime);
    }
}

/// Загрузить/пересобрать UI-рантайм из rel-пути `.gui` (assets-root).
/// Документ становится глобальным документом сцены.
pub fn load_ui_doc(world: &mut World, rel: &str) -> Result<(), String> {
    world.ui_doc = Some(rel.to_string());
    world.load_ui_source(rel)
}

/// Загрузить все UI-источники сцены: глобальный документ + канвасы
/// объектов. Точка входа из загрузчика мира (world/load.rs).
pub fn load_scene_ui(world: &mut World) {
    if let Some(rel) = world.ui_doc.clone() {
        if let Err(e) = world.load_ui_source(&rel) {
            log::warn!("UI-документ «{rel}»: {e}");
        }
    }
    let canvas_rels: Vec<String> = world
        .instances
        .iter()
        .filter_map(|o| o.canvas.clone())
        .collect();
    for rel in canvas_rels {
        if let Err(e) = world.load_ui_source(&rel) {
            log::warn!("канвас «{rel}»: {e}");
        }
    }
    world.rebuild_ui();
}

/// Пересобрать рантайм, только если `rel` — активный документ сцены
/// (сохранение из дизайнера и правки вотчера чужого .gui не трогают мир).
/// Этап 3: актуален и для .gui канвасов объектов — реимпорт их ловит.
pub fn reload_ui_doc_if_active(world: &mut World, rel: &str) -> Result<(), String> {
    let is_active = world.ui_doc.as_deref() == Some(rel)
        || world.instances.iter().any(|o| o.canvas.as_deref() == Some(rel));
    if !is_active {
        return Ok(());
    }
    world.load_ui_source(rel)
}

/// Собрать шрифты документа: уникальные ключи Text/Button → fontdb.
pub(crate) fn collect_fonts(doc: &graphon_ui::UiDocument) -> graphon_ui::CosmicFonts {
    let mut fonts = graphon_ui::CosmicFonts::new();
    let mut keys: Vec<String> = Vec::new();
    for el in &doc.elements {
        for c in &el.components {
            match c {
                graphon_ui::Component::Text(t) => {
                    if !keys.contains(&t.font) {
                        keys.push(t.font.clone());
                    }
                }
                graphon_ui::Component::Button(b) => {
                    if !keys.contains(&b.font) {
                        keys.push(b.font.clone());
                    }
                }
                _ => {}
            }
        }
    }
    for key in keys {
        let file = if key == "default" {
            "roboto-regular.ttf".to_string()
        } else {
            format!("{key}.ttf")
        };
        let fpath = fonts_root().join(&file);
        match std::fs::read(&fpath) {
            Ok(data) => {
                if let Err(e) = fonts.add_font(&key, data) {
                    log::warn!("шрифт UI «{key}» ({file}): {e}");
                }
            }
            Err(e) => log::warn!("шрифт UI «{key}» ({file}): {e}"),
        }
    }
    fonts
}
