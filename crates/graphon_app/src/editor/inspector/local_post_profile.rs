//! Inline, typed parameter overrides. Checking a field captures the scene value;
//! drawing the inspector never materializes an override or clamps authored data.
use crate::{
    scene::{LocalEffect, LocalPostProfile},
    world::{enabled_on_base, PostField, World, POST_FIELDS},
};
use graphon_render::shader_graph::SgParamValue as Value;
use std::collections::BTreeMap;

pub(super) fn controls(
    ui: &mut egui::Ui,
    world: &World,
    id: u64,
    profile: &mut LocalPostProfile,
    values: &mut BTreeMap<String, Value>,
) -> bool {
    use egui::{ComboBox, DragValue};
    let tab_id = ui.make_persistent_id(("local_post_effect", id));
    let mut e = ui
        .data_mut(|d| d.get_temp::<LocalEffect>(tab_id))
        .unwrap_or(LocalEffect::Bloom);
    ComboBox::from_id_salt(("post_effect", id))
        .selected_text(e.label())
        .show_ui(ui, |ui| {
            for &choice in LocalEffect::ALL {
                ui.selectable_value(&mut e, choice, choice.label());
            }
        });
    ui.data_mut(|d| d.insert_temp(tab_id, e));
    let mut changed = false;
    let mut override_switch = profile.effects.contains_key(&e);
    let mut switch = profile
        .effects
        .get(&e)
        .copied()
        .unwrap_or_else(|| enabled_on_base(world, e));
    ui.horizontal_wrapped(|ui| {
        if ui
            .checkbox(&mut override_switch, "Свое состояние")
            .on_hover_text("Без отметки наследуется нижний по приоритету профиль.")
            .changed()
        {
            if override_switch {
                profile.effects.insert(e, switch);
            } else {
                profile.effects.remove(&e);
            }
            changed = true;
        }
        if ui
            .add_enabled(override_switch, egui::Checkbox::new(&mut switch, "Включён"))
            .changed()
        {
            profile.effects.insert(e, switch);
            changed = true;
        }
    });
    for f in POST_FIELDS.iter().filter(|f| f.effect == e) {
        ui.push_id(f.key, |ui| {
            let mut active = values.contains_key(f.key);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .checkbox(&mut active, f.label)
                    .on_hover_text(f.key)
                    .changed()
                {
                    if active {
                        values.insert(f.key.into(), (f.read)(&world.post));
                    } else {
                        values.remove(f.key);
                    }
                    changed = true;
                }
                let mut value = values
                    .get(f.key)
                    .cloned()
                    .unwrap_or_else(|| (f.read)(&world.post));
                let edited = ui
                    .add_enabled_ui(active, |ui| match &mut value {
                        Value::Scalar(x) => ui.add(DragValue::new(x).speed(0.02)).changed(),
                        Value::Vec2(x) => {
                            let a = ui
                                .add(
                                    DragValue::new(&mut x[0])
                                        .speed(0.01)
                                        .range(0.0..=1.0)
                                        .clamp_existing_to_range(false),
                                )
                                .changed();
                            let b = ui
                                .add(
                                    DragValue::new(&mut x[1])
                                        .speed(0.01)
                                        .range(0.0..=1.0)
                                        .clamp_existing_to_range(false),
                                )
                                .changed();
                            a || b
                        }
                        Value::Vec3(c) => ui.color_edit_button_rgb(c).changed(),
                        Value::Bool(v) => ui.checkbox(v, "Да").changed(),
                        Value::Int(v) if f.key == "sharpen_deblur.mode" => {
                            let names = ["Legacy", "Off", "Sharpen", "Deblur"];
                            let old = v.0;
                            ComboBox::from_id_salt("mode")
                                .selected_text(names.get(old as usize).copied().unwrap_or("?"))
                                .show_ui(ui, |ui| {
                                    for (i, n) in names.into_iter().enumerate() {
                                        ui.selectable_value(&mut v.0, i as i32, n);
                                    }
                                });
                            old != v.0
                        }
                        Value::Int(x) => ui
                            .add(
                                DragValue::new(&mut x.0)
                                    .range(int_range(f))
                                    .clamp_existing_to_range(false),
                            )
                            .changed(),
                        _ => {
                            ui.weak("Несовместимый тип");
                            false
                        }
                    })
                    .inner;
                if edited {
                    values.insert(f.key.into(), value);
                    changed = true;
                }
            });
        });
    }
    changed
}
fn int_range(f: &PostField) -> std::ops::RangeInclusive<i32> {
    match f.key {
        "bokeh_dof.blade_count" => 3..=12,
        "bokeh_dof.samples" => 8..=64,
        "motion_blur.samples" => 3..=32,
        "kuwahara.radius" => 1..=8,
        _ => 0..=i32::MAX,
    }
}
