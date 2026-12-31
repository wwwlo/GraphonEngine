//! A generated .gcs inspector edits *overrides*, never the .geb declaration or
//! the shared profile. Returning one action keeps transactions in the card owner.
use super::{gameplay_value_row, World};
use crate::scene::{GameplayFields, GameplaySchema, GameplaySchemaRegistry, GameplayValue, GesRef};

pub(in crate::editor::inspector) enum Edit {
    Field {
        key: String,
        value: Option<GameplayValue>,
    },
    Profile(Option<GesRef>),
    Create(String),
    PublishProfile,
    OpenGraph(String),
}

pub(in crate::editor::inspector) fn show(
    ui: &mut egui::Ui,
    world: &World,
    idx: usize,
    registry: &GameplaySchemaRegistry,
    schema: &GameplaySchema,
) -> Option<Edit> {
    let name = &schema.name;
    let obj = &world.instances[idx];
    let local = obj.gameplay.get(name)?;
    let source = schema.behavior.as_ref()?;
    let profile = obj.component_metadata.profile(name);
    let mut edit = None;
    let graph_error = registry.diagnostic(name);
    let resolved = registry.bound_behavior(name);
    let path = resolved.unwrap_or(source).path.as_str();
    ui.horizontal_wrapped(|ui| {
        ui.label("Граф:");
        let title = registry
            .bound_graph(name)
            .map(|g| g.name.as_str())
            .filter(|t| !t.is_empty())
            .unwrap_or(path);
        ui.label(crate::sg_blackboard::clip_middle(title, 24))
            .on_hover_text(path);
        if title != path {
            ui.weak(crate::sg_blackboard::clip_middle(path, 24))
                .on_hover_text(path);
        }
        if graph_error.is_none() && resolved.is_some() && !path.is_empty() {
            if ui.small_button("Открыть граф").clicked() {
                edit = Some(Edit::OpenGraph(path.to_owned()));
            }
        }
    });
    if let Some(reason) = graph_error {
        ui.colored_label(egui::Color32::YELLOW, reason);
        ui.weak("Сохранённые значения не изменены.");
        return edit;
    }
    let choices_id = ui.id().with(("profiles", world.scene_serial, obj.id, name));
    ui.horizontal_wrapped(|ui| {
        ui.label("Профиль:");
        let current = profile.map(|r| r.path.as_str()).unwrap_or("Без профиля");
        let choices = egui::ComboBox::from_id_salt(choices_id)
            .width(ui.available_width().clamp(36., 175.))
            .selected_text(crate::sg_blackboard::clip_middle(current, 24))
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(profile.is_none(), "Без профиля")
                    .clicked()
                {
                    edit = Some(Edit::Profile(None));
                }
                for r in registry.profile_choices(name) {
                    if ui
                        .selectable_label(
                            profile.is_some_and(|p| p.uid == r.uid),
                            crate::sg_blackboard::clip_middle(&r.path, 28),
                        )
                        .on_hover_text(&r.path)
                        .clicked()
                    {
                        edit = Some(Edit::Profile(Some(r)));
                    }
                }
            });
        choices.response.on_hover_text(current);
    });
    let form = choices_id.with("create");
    if ui.small_button("Создать .gcp…").clicked() {
        ui.data_mut(|d| d.insert_temp(form, format!("{name}Profile")));
    }
    if let Some(mut stem) = ui.data(|d| d.get_temp::<String>(form)) {
        ui.add(
            egui::TextEdit::singleline(&mut stem)
                .hint_text("Имя нового профиля")
                .desired_width(ui.available_width().min(200.)),
        );
        let mut close = false;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !stem.trim().is_empty(),
                    egui::Button::new("Создать профиль"),
                )
                .clicked()
            {
                edit = Some(Edit::Create(stem.trim().to_owned()));
                close = true;
            }
            close |= ui.small_button("Отмена").clicked();
        });
        ui.data_mut(|d| {
            if close {
                d.remove::<String>(form);
            } else {
                d.insert_temp(form, stem);
            }
        });
    }
    let shared = match profile
        .map(|r| registry.profile_values(name, r))
        .transpose()
    {
        Ok(fields) => fields,
        Err(reason) => {
            ui.colored_label(egui::Color32::YELLOW, reason);
            return edit;
        }
    };
    if let Some(reference) = profile.filter(|_| !local.is_empty()) {
        let prompt = choices_id.with(("publish", reference.uid));
        if ui
            .add_enabled(!world.playing, egui::Button::new("Записать в профиль…"))
            .on_hover_text(
                "Сохранить экспортированные локальные поля в общем .gcp (только вне Play)",
            )
            .clicked()
        {
            ui.data_mut(|d| d.insert_temp(prompt, true));
        }
        if ui.data(|d| d.get_temp::<bool>(prompt).unwrap_or(false)) {
            ui.weak("Изменится файл .gcp для всех пользователей профиля. Локальные переопределения останутся. Undo сцены не откатывает файл.");
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(!world.playing, egui::Button::new("Записать для всех"))
                    .clicked()
                {
                    edit = Some(Edit::PublishProfile);
                    ui.data_mut(|d| d.remove::<bool>(prompt));
                }
                if ui.small_button("Отмена").clicked() {
                    ui.data_mut(|d| d.remove::<bool>(prompt));
                }
            });
        }
    }
    for (key, field) in &schema.properties {
        ui.push_id(key, |ui| {
            let label = if field.label.is_empty() {
                key.as_str()
            } else {
                field.label.as_str()
            };
            ui.label(label).on_hover_text(&field.tooltip);
            let ambiguous = !local.contains_key(key)
                && field
                    .formerly
                    .iter()
                    .filter(|k| local.contains_key(*k))
                    .count()
                    > 1;
            if ambiguous {
                ui.colored_label(
                    egui::Color32::YELLOW,
                    "Конфликт прежних имён; значения сохранены",
                );
                if ui.small_button("Наследовать").clicked() {
                    edit = Some(Edit::Field {
                        key: key.clone(),
                        value: None,
                    });
                }
                return;
            }
            let authored = stored(local, key, &field.formerly);
            let mut value = authored
                .or_else(|| shared.and_then(|v| stored(v, key, &field.formerly)))
                .unwrap_or(&field.default)
                .clone();
            let valid = field.validate(&value).is_ok();
            if valid {
                if gameplay_value_row(ui, world, &mut value, field) {
                    edit = Some(Edit::Field {
                        key: key.clone(),
                        value: Some(value.clone()),
                    });
                }
            } else {
                ui.colored_label(egui::Color32::YELLOW, "Несовместимое значение сохранено");
            }
            ui.horizontal_wrapped(|ui| {
                if authored.is_some() {
                    ui.weak("Локально");
                    if ui
                        .small_button("Наследовать")
                        .on_hover_text("Удалить только локальное значение")
                        .clicked()
                    {
                        edit = Some(Edit::Field {
                            key: key.clone(),
                            value: None,
                        });
                    }
                } else {
                    ui.weak(
                        if shared.is_some_and(|v| stored(v, key, &field.formerly).is_some()) {
                            "Из профиля"
                        } else {
                            "Из графа"
                        },
                    );
                    if valid && ui.small_button("Переопределить").clicked() {
                        edit = Some(Edit::Field {
                            key: key.clone(),
                            value: Some(value),
                        });
                    }
                }
            });
        });
    }
    let hidden = local
        .keys()
        .filter(|k| {
            !schema.properties.contains_key(*k)
                && !schema.properties.values().any(|f| f.formerly.contains(k))
        })
        .count();
    if hidden > 0 {
        ui.weak(format!("Скрытые сохранённые значения: {hidden}"));
    }
    edit
}

fn stored<'a>(
    fields: &'a GameplayFields,
    key: &str,
    formerly: &[String],
) -> Option<&'a GameplayValue> {
    fields
        .get(key)
        .or_else(|| formerly.iter().rev().find_map(|k| fields.get(k)))
}
