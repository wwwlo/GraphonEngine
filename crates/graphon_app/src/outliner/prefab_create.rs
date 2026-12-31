//! Small, explicit authoring menus. A context click on an unselected row
//! never exports some other, previously selected subtree.
use super::*;

pub(crate) fn asset_name_form(
    ui: &mut egui::Ui,
    key: egui::Id,
    suggested: &str,
    hint: &str,
    action: &str,
) -> Option<String> {
    let mut name = ui
        .data_mut(|d| d.get_temp::<String>(key))
        .unwrap_or_else(|| suggested.into());
    ui.label("Имя шаблона");
    ui.add(egui::TextEdit::singleline(&mut name).desired_width(200.0));
    ui.add(egui::Label::new(hint).wrap());
    let valid = crate::content_browser::valid_entry_name(&name) && name.trim() == name;
    let submit = ui.add_enabled(valid, egui::Button::new(action)).clicked();
    if submit {
        ui.data_mut(|d| d.remove::<String>(key));
        Some(name)
    } else {
        ui.data_mut(|d| d.insert_temp(key, name));
        None
    }
}

pub(super) fn hierarchy_menu(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    clicked: u64,
    name: &str,
) {
    if world.playing {
        return;
    }
    ui.menu_button("Создать префаб-копию…", |ui| {
        let ids: Vec<_> = session
            .selected_entity_slots(world)
            .into_iter()
            .filter_map(|s| world.slot_entity_id(s))
            .collect();
        let selection = if ids.contains(&clicked) {
            ids
        } else {
            vec![clicked]
        };
        let key = ui.id().with(("create_prefab_copy", &selection));
        if let Some((folder, name)) = hierarchy_form(ui, key, name) {
            session.create_prefab_from_ids(world, &selection, &name, &folder);
            ui.close();
        }
    });
}

fn hierarchy_form(ui: &mut egui::Ui, key: egui::Id, suggested: &str) -> Option<(String, String)> {
    let folder_key = key.with("folder");
    let mut folder = ui
        .data_mut(|d| d.get_temp::<String>(folder_key))
        .unwrap_or_else(|| "prefabs".to_owned());
    ui.label("Папка в assets");
    ui.add(
        egui::TextEdit::singleline(&mut folder)
            .desired_width(200.)
            .hint_text("Корень assets"),
    );
    ui.data_mut(|d| d.insert_temp(folder_key, folder.clone()));
    let name = asset_name_form(
        ui,
        key,
        suggested,
        "Исходные ноды и их ID останутся в сцене.",
        "Создать копию",
    )?;
    ui.data_mut(|d| d.remove::<String>(folder_key));
    Some((folder, name))
}

#[cfg(test)]
mod tests {
    #[test]
    fn prefab_create_controls_are_visible_and_copy_is_explicit() {
        let ctx = egui::Context::default();
        for width in [320., 720.] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 240.),
                )),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                super::hierarchy_form(ui, egui::Id::new("new-prefab"), "Building");
            });
            let has = |needle: &str| {
                out.shapes.iter().any(|clip| match &clip.shape {
                    egui::Shape::Text(t) => {
                        t.galley.job.text.contains(needle)
                            && clip.clip_rect.contains(
                                egui::Rect::from_min_size(t.pos, t.galley.size()).center(),
                            )
                    }
                    _ => false,
                })
            };
            let ok = [
                "Папка в assets",
                "prefabs",
                "Имя шаблона",
                "Building",
                "Исходные ноды",
                "Создать копию",
            ]
            .iter()
            .all(|s| has(s));
            out.textures_delta.clear();
            assert!(ok, "hidden prefab form controls at {width}");
        }
    }
}
