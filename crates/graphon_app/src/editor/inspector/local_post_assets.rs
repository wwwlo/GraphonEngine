//! Editor for opt-in spatial LUT/dirt and authored graph passes.
use super::{EditorSession, World, camera_post};
use crate::scene::{GesRef, LocalDefault, LocalPostInput, LocalPostResources};

pub(super) fn controls(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    resources: &mut LocalPostResources,
    volume: u64,
) -> bool {
    egui::CollapsingHeader::new("Ресурсы и пост-материалы").id_salt("volume_optical_inputs")
        .show(ui,|ui|{
            let mut dirty=image_input(ui,world,session,&mut resources.lut_asset,true);
            dirty|=image_input(ui,world,session,&mut resources.dirt_mask,false);
            ui.separator();
            ui.strong("Локальные пост-материалы");
            ui.weak("В каждой стадии: сцена, камера, затем активные зоны по приоритету. Вес зоны смешивает результат прохода с его входом.");
            let owner = session.scene_of_entity(volume);
            let editable = owner.is_some() && session.can_switch_active_scene(world) && !crate::editor::save_prompt::pending(session);
            if let Some(edit) = ui.add_enabled_ui(editable, |ui| camera_post::stack_ui(ui, world, &resources.post_stack, true, (crate::post_stage_ui::sortable::owner(session, owner), volume))).inner {
                dirty|=camera_post::apply_edit(ui,world,session,&mut resources.post_stack,edit).is_some();
            }
            dirty
        }).body_returned.unwrap_or(false)
}

fn image_input(
    ui: &mut egui::Ui,
    world: &World,
    session: &mut EditorSession,
    slot: &mut Option<LocalPostInput>,
    lut: bool,
) -> bool {
    let (label, neutral, extensions) = if lut {
        ("Таблица цвета LUT", "Нейтральная", &["cube"][..])
    } else {
        ("Маска Lens Dirt", "Встроенная", &["png", "jpg", "jpeg"][..])
    };
    ui.push_id(label, |ui| {
        let mut dirty = false;
        let mut active = slot.is_some();
        if ui
            .checkbox(&mut active, label)
            .on_hover_text("Отключено: наследовать результат предыдущих зон.")
            .changed()
        {
            *slot = active.then_some(LocalPostInput::Default(LocalDefault::Default));
            dirty = true;
        }
        let Some(input) = slot else { return dirty };
        let path = input.asset().map(|a| a.path.as_str()).unwrap_or(neutral);
        ui.add(egui::Label::new(path).truncate())
            .on_hover_text(path);
        if let Some(error) = input.asset().and_then(|a| world.local_input_error(a, lut)) {
            ui.colored_label(ui.visuals().warn_fg_color, error);
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Выбрать файл…").clicked() {
                match crate::post_stage_ui::choose_project_asset(label, label, extensions) {
                    Ok(Some(path)) => {
                        *input = LocalPostInput::Asset(GesRef {
                            uid: world.assets.uid_of(&path).unwrap_or_default(),
                            path,
                        });
                        dirty = true;
                    }
                    Ok(None) => {}
                    Err(e) => session.add_toast(crate::toast::Kind::Warn, e),
                }
            }
            if ui
                .add_enabled(input.asset().is_some(), egui::Button::new(neutral))
                .clicked()
            {
                *input = LocalPostInput::Default(LocalDefault::Default);
                dirty = true;
            }
        });
        dirty
    })
    .inner
}
