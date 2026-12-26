//! Scene-global material stack. A row is a scene slot, never a stage-local parameter page.
use super::{EditorSession, World};
use crate::post_stage_ui::{choose_project_post, hint, label, name_of, parameter_edit, stage_of};
use graphon_render::shader_graph::PostStage;

pub(super) fn controls(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    egui::CollapsingHeader::new("Глобальные пост-материалы")
        .id_salt("scene_global_post_materials")
        .show(ui, |ui| {
            ui.weak("Список активной сцены, общий для её камер. Стадия задаётся в свойствах Post Graph.");
            let editable = !world.playing && !session.sequence_editor.preview && !crate::editor::save_prompt::pending(session);
            ui.add_enabled_ui(editable, |ui| material_list(ui, world, session));
            if !editable {
                ui.weak("Правка доступна после остановки Play или предпросмотра.");
            }
        });
}

fn material_list(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let ids = world.post_graph_uids.clone();
    let limit = graphon_render::resources::MAX_POST_STACK_ENTRIES;
    if ids.len() > limit {
        ui.weak(format!(
            "В кадре используются только первые {limit} загруженных материалов."
        ));
    }
    let mut next = None;
    let mut dropped = false;
    for stage in PostStage::ALL.into_iter().map(Some).chain([None]) {
        let slots: Vec<_> = (0..ids.len())
            .filter(|&i| stage_of(world, ids[i]) == stage)
            .collect();
        if slots.is_empty() {
            continue;
        }
        if let Some(s) = stage {
            ui.strong(label(s)).on_hover_text(hint(s));
        } else {
            ui.strong("Недоступны");
        }
        let moved = crate::post_stage_ui::sortable::show(
            ui,
            (
                "global",
                crate::post_stage_ui::sortable::owner(session, Some(session.active_scene())),
                stage,
            ),
            &ids,
            &slots,
            stage.is_some(),
            |slot| egui::Id::new(ids[slot]),
            |ui, row, grip| {
                let i = slots[row];
                let uid = ids[i];
                ui.push_id("global_post_row", |ui| {
                    ui.horizontal(|ui| {
                        grip.draw(ui);
                        for (arrow, target, tooltip) in [
                            (
                                "↑",
                                row.checked_sub(1).and_then(|r| slots.get(r)),
                                "Раньше внутри стадии",
                            ),
                            ("↓", slots.get(row + 1), "Позже внутри стадии"),
                        ] {
                            if ui
                                .add_enabled(
                                    stage.is_some() && target.is_some(),
                                    egui::Button::new(arrow).small(),
                                )
                                .on_hover_text(tooltip)
                                .clicked()
                            {
                                if let Some(&j) = target {
                                    let mut after = ids.clone();
                                    after.swap(i, j);
                                    next = Some(after);
                                }
                            }
                        }
                        if ui
                            .small_button("×")
                            .on_hover_text("Убрать из сцены")
                            .clicked()
                        {
                            let mut after = ids.clone();
                            after.remove(i);
                            next = Some(after);
                        }
                        let name = name_of(world, uid);
                        ui.add(egui::Label::new(&name).truncate())
                            .on_hover_text(world.shader_rel_of(uid).unwrap_or(name));
                    });
                    parameter_controls(ui, world, session, uid);
                });
            },
        );
        if let Some(moved) = moved {
            dropped = true;
            let mut after = ids.clone();
            moved.apply(&mut after, &slots);
            next = Some(after);
        }
    }
    if let Some(index) = session.scene_index(session.active_scene()) {
        for key in session.scenes[index].unresolved_post(world) {
            ui.add(egui::Label::new(format!("Недоступен: {key}")).truncate())
                .on_hover_text(format!("{key}\nНе исполняется; ссылка сохранена в сцене."));
        }
    }
    if let Some(after) = next {
        if dropped {
            session.drop_post(world, after);
        } else {
            session.push_post(world, after);
        }
    }
    if ui
        .add_enabled(
            ids.len() < limit,
            egui::Button::new("Добавить пост-материал…"),
        )
        .on_disabled_hover_text("Пост-цепочка заполнена")
        .clicked()
    {
        choose_asset(world, session);
    }
    if !ids.is_empty() && ui.small_button("Убрать все доступные").clicked() {
        session.push_post(world, Vec::new());
    }
}

fn choose_asset(world: &mut World, session: &mut EditorSession) {
    match choose_project_post("Глобальный пост-материал сцены") {
        Ok(Some(path)) => session.add_post_graph(world, &path),
        Ok(None) => {}
        Err(e) => session.add_toast(crate::toast::Kind::Warn, e),
    }
}

fn parameter_controls(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession, uid: u64) {
    let empty = Default::default();
    let current = world.post_sg_params.get(&uid).unwrap_or(&empty);
    if let Some((name, value)) = parameter_edit(ui, world, uid, current) {
        let mut next = current.clone();
        if let Some(value) = value {
            next.insert(name, value);
        } else {
            next.remove(&name);
        }
        session.push_post_params(world, uid, next);
    }
}
