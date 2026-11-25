//! Пикеры ресурсов дизайнера `.gui`: короткая подпись, полный путь в hover.

use crate::content_browser::AssetKind;
use crate::editor::inspector::{asset_pick_ui_labeled_filtered, PickChange};

pub(super) fn asset_path_edit(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    kinds: &[AssetKind],
    current: &mut String,
) -> bool {
    let short = if current.is_empty() {
        "(нет)".to_string()
    } else {
        current.rsplit('/').next().unwrap_or(current).to_string()
    };
    let before = current.clone();
    match asset_pick_ui_labeled_filtered(
        ui,
        ui.id().with(id),
        kinds,
        (!current.is_empty()).then_some(current.as_str()),
        Some(&short),
        |rel| {
            kinds != [AssetKind::Texture]
                || std::path::Path::new(rel)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
        },
    ) {
        PickChange::Assign(rel) => *current = rel,
        PickChange::Clear => current.clear(),
        PickChange::None => {}
    }
    *current != before
}

pub(super) fn font_edit(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    current: &mut String,
    options: &[String],
) -> bool {
    let before = current.clone();
    egui::ComboBox::from_id_salt(ui.id().with(id))
        .selected_text(if current.is_empty() {
            "default"
        } else {
            current.as_str()
        })
        .show_ui(ui, |ui| {
            for key in options {
                ui.selectable_value(&mut *current, key.clone(), key);
            }
            if !current.is_empty() && !options.iter().any(|key| key == current) {
                let _ = ui.selectable_label(true, format!("{current} (отсутствует)"));
            }
        });
    *current != before
}

pub(super) fn load_font_options() -> Vec<String> {
    let root = crate::world::ui::ui_assets_root().join("fonts");
    let mut out = vec!["default".to_string()];
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ttf"))
            {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    if stem != "roboto-regular" && !out.iter().any(|key| key == stem) {
                        out.push(stem.to_string());
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| a.cmp(b));
    out
}
