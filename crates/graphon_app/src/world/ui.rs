//! Игровой UI: загрузка `.gui`-документа уровня в рантайм (Этап 1,
//! docs/ui.md). Шрифты — из assets/fonts: ключ "default" резолвится в
//! roboto-regular.ttf (Apache-2.0, скачан с зеркала jsdelivr), остальные
//! ключи — `<key>.ttf`. Документ парсится serde_yaml_ng; раскладка и bake —
//! в graphon_ui (renderer-agnostic).

use crate::world::World;
use std::path::Path;

fn fonts_root() -> std::path::PathBuf {
    Path::new(crate::asset_ids::ASSETS_ROOT).join("fonts")
}

/// Загрузить/пересобрать UI-рантайм из rel-пути `.gui` (assets-root).
pub fn load_ui_doc(world: &mut World, rel: &str) -> Result<(), String> {
    let path = Path::new(crate::asset_ids::ASSETS_ROOT).join(rel);
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    load_ui_doc_from_str(world, rel, &text)
}

/// То же из текста (undo/redo Этапа 2: снапшоты без диска).
pub fn load_ui_doc_from_str(world: &mut World, rel: &str, text: &str) -> Result<(), String> {
    let doc: graphon_ui::UiDocument =
        serde_yaml_ng::from_str(text).map_err(|e| format!("разбор .gui: {e}"))?;
    let fonts = collect_fonts(&doc);
    let runtime = graphon_ui::UiRuntime::new(doc, fonts);
    world.ui_doc = Some(rel.to_string());
    *world.ui.borrow_mut() = Some(runtime);
    Ok(())
}

/// Пересобрать рантайм, только если `rel` — активный документ сцены
/// (сохранение из дизайнера и правки вотчера чужого .gui не трогают мир).
pub fn reload_ui_doc_if_active(world: &mut World, rel: &str) -> Result<(), String> {
    if world.ui_doc.as_deref() != Some(rel) {
        return Ok(());
    }
    load_ui_doc(world, rel)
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
