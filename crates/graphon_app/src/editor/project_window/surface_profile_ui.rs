use crate::project::{ProjectSettings, SurfaceDefinition, SurfaceEvent};

/// Pick by readable name, persist by UID where available. Opening an old
/// scene or its dropdown does not normalize or replace the stored string.
pub(crate) fn surface_profile_picker(
    ui: &mut egui::Ui,
    id: egui::Id,
    value: &mut String,
    surfaces: &[SurfaceDefinition],
    width: f32,
) -> bool {
    let current = ProjectSettings::lookup_surface(surfaces, value);
    let shown = current.map_or_else(
        || {
            if value.is_empty() {
                "(нет)"
            } else {
                value.as_str()
            }
        },
        |s| s.name.as_str(),
    );
    let mut next = None;
    let response = egui::ComboBox::from_id_salt(id)
        .selected_text(crate::sg_blackboard::clip_middle(shown, 14))
        .width(width)
        .show_ui(ui, |ui| {
            if ui.selectable_label(value.is_empty(), "(нет)").clicked() {
                next = Some(String::new());
            }
            for s in surfaces {
                let key = s.binding_key();
                let valid = ProjectSettings::lookup_surface(surfaces, &key)
                    .is_some_and(|resolved| std::ptr::eq(s, resolved));
                if ui
                    .add_enabled_ui(valid, |ui| {
                        ui.selectable_label(current.is_some_and(|c| std::ptr::eq(c, s)), &s.name)
                    })
                    .inner
                    .clicked()
                {
                    next = Some(key);
                }
            }
            if current.is_none() && !value.is_empty() {
                ui.weak(format!("{value} (нет однозначной ссылки)"));
            }
        })
        .response;
    response.on_hover_text(shown);
    if let Some(key) = next.filter(|k| k != value) {
        *value = key;
        true
    } else {
        false
    }
}

#[derive(Debug)]
pub(super) enum Edit {
    Rename(usize, String),
    Parent(usize, Option<usize>),
}

pub(super) fn profile_settings_ui(
    ui: &mut egui::Ui,
    index: usize,
    s: &mut SurfaceDefinition,
    names: &[(String, u64)],
    edit: &mut Option<Edit>,
) -> bool {
    let mut changed = false;
    egui::CollapsingHeader::new("Профиль поверхности").id_salt(("surface_profile",index)).show(ui, |ui| {
        let draft_id = ui.make_persistent_id(("surface_profile_name",index,s.profile.uid));
        let mut draft = ui.data_mut(|d| d.get_temp::<String>(draft_id)).unwrap_or_else(|| s.name.clone());
        ui.label("Имя профиля");
        ui.horizontal(|ui| {
            if ui.add(egui::TextEdit::singleline(&mut draft).desired_width(110.0)).changed() {
                ui.data_mut(|d| d.insert_temp(draft_id,draft.clone()));
            }
            if ui.add_enabled(draft.trim() != s.name && !draft.trim().is_empty(), egui::Button::new("Применить")).clicked() {
                *edit = Some(Edit::Rename(index, draft)); ui.data_mut(|d| d.remove::<String>(draft_id));
            }
        });
        let base_label = match s.profile.base_uid {
            None => "(нет)",
            Some(uid) => names.iter().find(|(_,id)| *id == uid).map_or("База не найдена", |(name,_)| name),
        };
        ui.label("Базовый профиль");
        egui::ComboBox::from_id_salt(("profile_base",index)).selected_text(crate::sg_blackboard::clip_middle(base_label,16)).show_ui(ui, |ui| {
            if ui.selectable_label(s.profile.base_uid.is_none(),"(нет)").clicked() { *edit = Some(Edit::Parent(index,None)); }
            for (i,(name,uid)) in names.iter().enumerate().filter(|(i,_)| *i != index) {
                if ui.selectable_label(*uid != 0 && Some(*uid) == s.profile.base_uid,name).clicked() { *edit = Some(Edit::Parent(index,Some(i))); }
            }
        });
        ui.separator(); ui.label("Физика коллайдера");
        changed |= coefficient(ui, "Трение", &mut s.profile.physics.friction, 0.6, 0.0..=100.0);
        changed |= coefficient(ui, "Упругость", &mut s.profile.physics.restitution, 0.0, 0.0..=1.0);
        ui.weak("Без переопределения: значение базы или самого тела. Применяется при создании тела.");
        if s.profile.uid != 0 { ui.small(format!("UID {:016x}",s.profile.uid)); }
    });
    changed
}

fn coefficient(
    ui: &mut egui::Ui,
    label: &str,
    v: &mut Option<f32>,
    default: f32,
    range: std::ops::RangeInclusive<f32>,
) -> bool {
    let mut enabled = v.is_some();
    let mut changed = false;
    ui.horizontal(|ui| {
        if ui.checkbox(&mut enabled, label).changed() {
            *v = enabled.then_some(default);
            changed = true;
        }
        if let Some(value) = v {
            changed |= ui
                .add(egui::DragValue::new(value).speed(0.01).range(range))
                .changed();
        }
    });
    changed
}

/// Root profiles author all slots. Children may explicitly override to silence.
pub(super) fn sound_override_ui(
    ui: &mut egui::Ui,
    s: &mut SurfaceDefinition,
    event: SurfaceEvent,
    label: &str,
    changed: &mut bool,
) -> bool {
    if s.profile.base_uid.is_none() {
        return true;
    }
    let mut local = s.profile.sound_overrides.contains(&event);
    if ui
        .checkbox(&mut local, format!("Переопределить: {label}"))
        .changed()
    {
        if local {
            s.profile.sound_overrides.insert(event);
        } else {
            s.profile.sound_overrides.remove(&event);
        }
        *changed = true;
    }
    local
}
