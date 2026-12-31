//! Generic Inspector for project-defined .gcs gameplay components.
//! No item/door/puzzle-specific UI code is needed for additional schemas.

use super::*;
use crate::scene::{GameplayPropertySchema, GameplaySchemaRegistry, GameplayValue};

pub(crate) fn gameplay_value_row(
    ui: &mut egui::Ui,
    world: &World,
    value: &mut GameplayValue,
    property: &GameplayPropertySchema,
) -> bool {
    match value {
        GameplayValue::Bool(current) => ui.checkbox(current, "").changed(),
        GameplayValue::Int(current) => {
            let min = property.min.unwrap_or(i64::MIN as f64) as i64;
            let max = property.max.unwrap_or(i64::MAX as f64) as i64;
            ui.add(egui::DragValue::new(current).speed(1).range(min..=max))
                .changed()
        }
        GameplayValue::Float(current) => {
            let min = property.min.unwrap_or(f32::MIN as f64) as f32;
            let max = property.max.unwrap_or(f32::MAX as f64) as f32;
            ui.add(egui::DragValue::new(current).speed(0.05).range(min..=max))
                .changed()
        }
        GameplayValue::String(current) => ui
            .add(egui::TextEdit::singleline(current).desired_width(175.0))
            .changed(),
        GameplayValue::Vec3(values) => {
            let mut dirty = false;
            ui.horizontal(|ui| {
                for (idx, axis) in ["X", "Y", "Z"].into_iter().enumerate() {
                    dirty |= ui
                        .add(
                            egui::DragValue::new(&mut values[idx])
                                .prefix(axis)
                                .speed(0.1),
                        )
                        .changed();
                }
            });
            dirty
        }
        GameplayValue::Entity(target) => {
            let name = world
                .instances
                .iter()
                .find(|obj| obj.id == *target)
                .map(|obj| obj.name.as_str())
                .or_else(|| {
                    world
                        .groups
                        .iter()
                        .find(|group| group.id == *target)
                        .map(|group| group.name.as_str())
                })
                .unwrap_or(if *target == 0 {
                    "Нет"
                } else {
                    "Ссылка не найдена"
                });
            let mut dirty = false;
            egui::ComboBox::from_id_salt(("gameplay_entity", ui.id()))
                .selected_text(format!("{name} (#{target})"))
                .show_ui(ui, |ui| {
                    dirty |= ui.selectable_value(target, 0, "Нет").changed();
                    egui::ScrollArea::vertical()
                        .max_height(240.0)
                        .show(ui, |ui| {
                            for obj in &world.instances {
                                dirty |= ui
                                    .selectable_value(
                                        target,
                                        obj.id,
                                        format!("{} · #{}", obj.name, obj.id),
                                    )
                                    .changed();
                            }
                            for group in &world.groups {
                                dirty |= ui
                                    .selectable_value(
                                        target,
                                        group.id,
                                        format!("{} · #{}", group.name, group.id),
                                    )
                                    .changed();
                            }
                        });
                });
            dirty
        }
        GameplayValue::Asset(reference) => {
            let mut dirty = false;
            ui.horizontal(|ui| {
                ui.label("UID");
                dirty |= ui
                    .add(egui::DragValue::new(&mut reference.uid).speed(1))
                    .changed();
                dirty |= ui
                    .add(
                        egui::TextEdit::singleline(&mut reference.path)
                            .hint_text("Asset reference")
                            .desired_width(175.0),
                    )
                    .changed();
            });
            dirty
        }
        GameplayValue::Object(fields) => {
            let mut dirty = false;
            for (name, entry) in fields.iter_mut() {
                ui.push_id(name, |ui| {
                    ui.label(name);
                    let nested = GameplayPropertySchema {
                        label: name.clone(),
                        default: entry.clone(),
                        min: None,
                        max: None,
                        element_default: None,
                        tooltip: String::new(),
                        formerly: Vec::new(),
                    };
                    dirty |= gameplay_value_row(ui, world, entry, &nested);
                });
            }
            dirty
        }
        GameplayValue::List(items) => {
            let mut dirty = false;
            let mut remove = None;
            let base = property.element_default.as_ref();
            for (index, item) in items.iter_mut().enumerate() {
                ui.push_id(index, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(format!("#{index}"));
                        let mut nested = property.clone();
                        nested.default = base.cloned().unwrap_or_else(|| item.clone());
                        nested.min = None;
                        nested.max = None;
                        nested.element_default = None;
                        dirty |= gameplay_value_row(ui, world, item, &nested);
                        if ui.small_button("Удалить").clicked() {
                            remove = Some(index);
                        }
                    });
                });
            }
            if let Some(index) = remove {
                items.remove(index);
                dirty = true;
            }
            if let Some(default) = base {
                if ui.small_button("＋ элемент").clicked() {
                    items.push(default.clone());
                    dirty = true;
                }
            }
            dirty
        }
    }
}

pub(super) fn gameplay_fields_ui(
    ui: &mut egui::Ui,
    world: &World,
    idx: usize,
    name: &str,
    edits: &mut ObjectInspectorDraft,
    registry: Option<&GameplaySchemaRegistry>,
) {
    let Some(schema) = registry.and_then(|r| r.schemas.get(name)) else {
        ui.colored_label(
            egui::Color32::YELLOW,
            "Схема отсутствует; данные сохраняются без изменений",
        );
        return;
    };
    if !edits.dirty_gameplay {
        edits.sync_gameplay(&world.instances[idx]);
    }
    let Some(fields) = edits.gameplay.get_mut(name) else {
        return;
    };
    for (field_name, property) in &schema.properties {
        ui.push_id(field_name, |ui| {
            ui.label(if property.label.is_empty() {
                field_name.as_str()
            } else {
                property.label.as_str()
            });
            let mut value = fields
                .get(field_name)
                .cloned()
                .unwrap_or_else(|| property.default.clone());
            if property.validate(&value).is_err() {
                ui.colored_label(egui::Color32::YELLOW, "Неверный тип/диапазон");
                if ui.small_button("Сбросить").clicked() {
                    value = property.default.clone();
                    fields.insert(field_name.clone(), value.clone());
                    edits.dirty_gameplay = true;
                }
            } else if gameplay_value_row(ui, world, &mut value, property) {
                fields.insert(field_name.clone(), value);
                edits.dirty_gameplay = true;
            }
        });
    }
    if let Err(error) = schema.validate(fields) {
        ui.colored_label(egui::Color32::YELLOW, error);
    }
}

#[cfg(test)]
#[path = "generated_component_tests.rs"]
mod generated_component_tests;

#[path = "generated_component.rs"]
pub(super) mod generated;
