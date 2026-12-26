//! Scene-owned ordering. Reading HDR to make a side input is different from
//! replacing the working image; the panel makes that distinction explicit.
use super::{EditorSession, World};
use graphon_render::snapshot::{PostEffect, PostEffectOrder};

fn label(effect: PostEffect) -> &'static str {
    match effect {
        PostEffect::ShaderGraphs => "Цепочка Post Graph",
        PostEffect::DepthOfField => "DoF",
        PostEffect::Bloom => "Bloom: выборка HDR",
        PostEffect::Exposure => "Экспозиция: замер HDR",
        PostEffect::LensFlares => "Lens Flares: выборка HDR",
    }
}

pub(super) fn controls(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    egui::CollapsingHeader::new("Порядок HDR-эффектов")
        .id_salt("scene_hdr_post_order")
        .show(ui, |ui| {
            ui.weak("Сохраняется в сцене. До HDR-стека: материалы «До TAA» → TAA → Motion Blur.");
            let editable = !world.playing && !session.sequence_editor.preview;
            let before = world.post.order;
            let editable = editable && !crate::editor::save_prompt::pending(session);
            let response = ui.add_enabled_ui(editable, |ui| edit_rows(ui, &mut world.post.order, crate::post_stage_ui::sortable::owner(session, Some(session.active_scene()))));
            if response.inner {
                // Post-only changes must not invalidate TAA/lighting history.
                session.push(crate::editor::Command::PostOrder {
                    owner: session.active_scene(), before, after: world.post.order,
                });
            }
            if !editable {
                ui.weak("Правка доступна после остановки Play или предпросмотра.");
            }
            ui.weak("Post Graph и DoF меняют HDR-цвет. Остальные берут данные в указанной позиции; результат сводится при тонмаппинге.");
            ui.weak("После HDR-стека: Local Exposure → тонмаппинг → 3D LUT → пост-материалы экранного цвета → DLAA → SMAA → CAS → UI.");
        });
}

fn edit_rows(ui: &mut egui::Ui, order: &mut PostEffectOrder, owner: egui::Id) -> bool {
    let effects = *order.effects();
    let mut changed = false;
    let slots = [0, 1, 2, 3, 4];
    let moved = crate::post_stage_ui::sortable::show(
        ui,
        ("hdr", owner),
        &effects,
        &slots,
        true,
        |index| egui::Id::new(effects[index].key()),
        |ui, index, grip| {
            let effect = effects[index];
            ui.push_id(effect.key(), |ui| {
                ui.horizontal(|ui| {
                    grip.draw(ui);
                    let up = ui.add_enabled(index > 0, egui::Button::new("↑").small());
                    if up.on_hover_text("Переместить раньше").clicked() {
                        changed |= order.move_by(index, -1);
                    }
                    let down =
                        ui.add_enabled(index + 1 < effects.len(), egui::Button::new("↓").small());
                    if down.on_hover_text("Переместить позже").clicked() {
                        changed |= order.move_by(index, 1);
                    }
                    ui.label(label(effect));
                });
            });
        },
    );
    if let Some(moved) = moved {
        changed |= order.move_by(moved.from, moved.to as isize - moved.from as isize);
    }
    let reset = ui.add_enabled(
        *order != PostEffectOrder::default(),
        egui::Button::new("Исходный порядок"),
    );
    if reset
        .on_hover_text("Восстановить порядок старых сцен")
        .clicked()
    {
        *order = PostEffectOrder::default();
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests;
