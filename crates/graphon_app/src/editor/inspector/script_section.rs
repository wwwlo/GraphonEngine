//! Секция «Скрипт» огня/пушки в инспекторе (этап R10: механический вынос из inspector.rs без изменения логики).
use super::*;

/// Секция «Скрипт» огня/пустышки: статус, «Снять», «Граф…» — как у камер
/// (35b). Назначение — DnD .geb из браузера на выделенную сущность;
/// правки применяются немедленно через entity-слот (undo — снимок узла).
/// Действие из строки списка скриптов.
pub(crate) enum BehaviorRowAction {
    /// «Снять» — убрать скрипт из списка сущности.
    Remove(u64),
}

/// Строки списка назначенных скриптов: путь + «Снять» + «Граф…» (общий
/// вид для объектов/камер/огней/групп). Пустой список — подсказка про DnD.
pub(crate) fn behavior_rows_ui(
    ui: &mut egui::Ui,
    world: &World,
    session: &mut EditorSession,
    uids: &[u64],
) -> Option<BehaviorRowAction> {
    if uids.is_empty() {
        ui.label("нет (DnD .geb из браузера)");
        return None;
    }
    let mut action = None;
    for uid in uids {
        ui.horizontal_wrapped(|ui| {
            let path = world
                .assets
                .path_of(*uid)
                .or_else(|| world.behavior_graph_paths.get(uid).map(String::as_str))
                .unwrap_or("<не в реестре>");
            ui.label(crate::sg_blackboard::clip_middle(path, 22))
                .on_hover_text(path);
            crate::content_browser::reveal_button(ui, path);
            if ui.small_button("Снять").clicked() {
                action = Some(BehaviorRowAction::Remove(*uid));
            }
            if ui.small_button("Граф…").clicked() {
                if let Some(rel) = world.behavior_graph_paths.get(uid).cloned() {
                    session.behavior_editing = Some(rel);
                    session.behavior_editor_open = true;
                }
            }
        });
    }
    action
}

pub(crate) fn node_script_section_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    slot: EntitySlot,
) {
    let uids: Vec<u64> = match slot {
        EntitySlot::Light(i) => world
            .lights
            .get(i)
            .map(|l| l.behavior_graph.clone())
            .unwrap_or_default(),
        EntitySlot::Group(i) => world
            .groups
            .get(i)
            .map(|g| g.behavior_graph.clone())
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    let mut action = None;
    let mut drop_uid: Option<u64> = None;
    section_ui(ui, "node_script", "Скрипт", |ui| {
        let section_top = ui.cursor().min;
        action = behavior_rows_ui(ui, world, session, &uids);
        // DnD .geb из браузера на секцию «Скрипт»: uid грузится и
        // добавляется существующей мутацией/undo (ниже).
        let section_rect = egui::Rect::from_min_max(section_top, ui.min_rect().max);
        if let Some(drag) = asset_drop_target(
            ui,
            section_rect,
            &[crate::content_browser::AssetKind::BehaviorGraph],
            |rel| !rel.is_empty(),
            "Назначить скрипт",
        ) {
            match world.load_behavior_graph(&drag.key) {
                Ok(uid) => {
                    if !uids.contains(&uid) {
                        drop_uid = Some(uid);
                    }
                }
                Err(e) => {
                    log::warn!("визуальный скрипт «{}»: {e}", drag.label);
                    session.add_toast(
                        crate::toast::Kind::Error,
                        format!("Скрипт «{}» не назначен: {e}", drag.label),
                    );
                }
            }
        }
    });
    if let Some(uid) = drop_uid {
        add_behavior_by_drop(world, session, slot, uid);
        session.add_toast(crate::toast::Kind::Success, "Скрипт назначен");
    }
    let Some(BehaviorRowAction::Remove(uid)) = action else {
        return;
    };
    let before_v = world.get_entity(slot);
    match slot {
        EntitySlot::Light(i) => {
            if let Some(l) = world.lights.get_mut(i) {
                l.behavior_graph.retain(|&u| u != uid);
            }
        }
        EntitySlot::Group(i) => {
            if let Some(g) = world.groups.get_mut(i) {
                g.behavior_graph.retain(|&u| u != uid);
            }
        }
        _ => {}
    }
    world.touch();
    if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
        session.push_entity_edit(world, slot, b, a);
    }
}

/// Добавить скрипт в список сущности (drop .geb на секцию «Скрипт»):
/// та же мутация свет/группа + undo-снимок узла, что у снятия.
fn add_behavior_by_drop(
    world: &mut World,
    session: &mut EditorSession,
    slot: EntitySlot,
    uid: u64,
) {
    let before_v = world.get_entity(slot);
    match slot {
        EntitySlot::Light(i) => {
            if let Some(l) = world.lights.get_mut(i) {
                if !l.behavior_graph.contains(&uid) {
                    l.behavior_graph.push(uid);
                }
            }
        }
        EntitySlot::Group(i) => {
            if let Some(g) = world.groups.get_mut(i) {
                if !g.behavior_graph.contains(&uid) {
                    g.behavior_graph.push(uid);
                }
            }
        }
        _ => return,
    }
    world.touch();
    if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
        session.push_entity_edit(world, slot, b, a);
    }
}
