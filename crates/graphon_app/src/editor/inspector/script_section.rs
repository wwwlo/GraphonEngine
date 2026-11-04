//! Секция «Скрипт» огня/пушки в инспекторе (этап R10: механический вынос из inspector.rs без изменения логики).
use super::*;

/// Секция «Скрипт» огня/пустышки: статус, «Снять», «Граф…» — как у камер
/// (35b). Назначение — DnD .geb из браузера на выделенную сущность;
/// правки применяются немедленно через entity-слот (undo — снимок узла).
pub(crate) fn node_script_section_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    slot: EntitySlot,
) {
    let uid = match slot {
        EntitySlot::Light(i) => world.lights.get(i).and_then(|l| l.behavior_graph),
        EntitySlot::Group(i) => world.groups.get(i).and_then(|g| g.behavior_graph),
        _ => None,
    };
    let mut clear = false;
    section_ui(ui, "node_script", "Скрипт", |ui| match uid {
        None => {
            ui.label("нет (DnD .geb из браузера)");
        }
        Some(uid) => {
            let path = world
                .assets
                .path_of(uid)
                .unwrap_or("<не в реестре>")
                .to_string();
            ui.label(path);
            if ui.small_button("Снять").clicked() {
                clear = true;
            }
            if ui.small_button("Граф…").clicked() {
                if let Some(rel) = world.behavior_graph_paths.get(&uid).cloned() {
                    session.behavior_editing = Some(rel);
                    session.behavior_editor_open = true;
                }
            }
        }
    });
    if !clear {
        return;
    }
    let before_v = world.get_entity(slot);
    match slot {
        EntitySlot::Light(i) => {
            if let Some(l) = world.lights.get_mut(i) {
                l.behavior_graph = None;
            }
        }
        EntitySlot::Group(i) => {
            if let Some(g) = world.groups.get_mut(i) {
                g.behavior_graph = None;
            }
        }
        _ => {}
    }
    world.touch();
    if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
        session.push_entity_edit(world, slot, b, a);
    }
}
