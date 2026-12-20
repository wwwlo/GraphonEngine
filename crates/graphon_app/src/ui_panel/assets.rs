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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::inspector::TEST_TEXTURE_ROOT;
    use crate::texture_picker::tests::Harness;

    #[test]
    fn texture_picker_ui_designer_filters_and_assigns_png() {
        let root =
            std::env::temp_dir().join(format!("ge_ui_texture_picker_{}", std::process::id()));
        let folder = root.join("ui");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("button.png"), b"fixture").unwrap();
        std::fs::write(folder.join("button.ktx2"), b"fixture").unwrap();
        TEST_TEXTURE_ROOT.with_borrow_mut(|path| *path = Some(root.clone()));
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                TEST_TEXTURE_ROOT.with_borrow_mut(|path| *path = None);
            }
        }
        let _reset = Reset;

        let h = Harness::new();
        let mut current = String::new();
        let mut draw = |ui: &mut egui::Ui| {
            asset_path_edit(ui, "button_normal", &[AssetKind::Texture], &mut current);
        };
        let closed = h.frame(vec![], &mut draw);
        h.click(Harness::text(&closed, "(нет)").unwrap(), &mut draw);
        let found = h.frame(vec![egui::Event::Text("ui/button".into())], &mut draw);
        assert!(Harness::text(&found, "button.ktx2").is_none());
        let preview = h.click(Harness::text(&found, "ui/button.png").unwrap(), &mut draw);
        let done = h.click(Harness::text(&preview, "Выбрать").unwrap(), &mut draw);
        assert!(Harness::text(&done, "Выбрать текстуру").is_none());
        assert_eq!(current, "ui/button.png");

        std::fs::remove_file(folder.join("button.png")).unwrap();
        std::fs::remove_file(folder.join("button.ktx2")).unwrap();
        std::fs::remove_dir(folder).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
