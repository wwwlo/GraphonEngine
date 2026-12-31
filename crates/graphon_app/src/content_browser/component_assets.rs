//! Asset-level component authoring. Opening a document is read-only. Edits to
//! a shared profile never go through an entity inspector or dirty its scene.
use super::{AssetKind, EditorSession, World};
use crate::scene::{GameplayFields, GameplayProfile, GameplaySchema, GesRef};
use std::path::Path;

pub(super) struct AssetDraft {
    schema: GameplaySchema,
    link: Option<GesRef>,
    original: GameplayFields,
    fields: GameplayFields,
    error: Option<String>,
}

pub(super) fn open(
    ctx: &egui::Context,
    world: &mut World,
    session: &mut EditorSession,
    kind: AssetKind,
    rel: &str,
) -> Result<(), String> {
    if session
        .browser
        .component_asset
        .as_ref()
        .is_some_and(|d| d.fields != d.original)
    {
        return Err("Сохраните или отмените правки открытого профиля.".into());
    }
    let root = Path::new(crate::asset_ids::ASSETS_ROOT);
    if world.component_schemas.is_none() {
        world.reload_component_schemas_in(root)?;
    }
    let registry = world
        .component_schemas
        .as_deref()
        .ok_or("Реестр компонентов не загружен")?;
    let path = crate::asset_ids::checked_index_path(root, rel).ok_or("Недопустимый путь ассета")?;
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let (name, link, fields) = match kind {
        AssetKind::GameplayProfile => {
            let profile: GameplayProfile =
                serde_yaml_ng::from_slice(&bytes).map_err(|e| e.to_string())?;
            let reference = GesRef {
                uid: world
                    .assets
                    .uid_of(rel)
                    .ok_or("Профиль не зарегистрирован")?,
                path: rel.into(),
            };
            let original = registry
                .profile_values(&profile.component, &reference)?
                .clone();
            (profile.component, Some(reference), original)
        }
        AssetKind::GameplaySchema => {
            let schema: GameplaySchema =
                serde_yaml_ng::from_slice(&bytes).map_err(|e| e.to_string())?;
            if let Some(message) = registry.diagnostic(&schema.name) {
                return Err(message.into());
            }
            if let Some(graph) = registry.bound_behavior(&schema.name) {
                if registry
                    .schema_ref(&schema.name)
                    .is_none_or(|r| r.path != rel)
                {
                    return Err("Путь не соответствует типу компонента".into());
                }
                session.behavior_editing = Some(graph.path.clone());
                session.behavior_editor_open = true;
                crate::editor::focus_dock_pane(ctx, crate::editor::DockPane::Behavior);
                return Ok(());
            }
            session.browser.component_asset = Some(AssetDraft {
                schema,
                link: None,
                original: Default::default(),
                fields: Default::default(),
                error: None,
            });
            return Ok(());
        }
        _ => return Err("Не является ассетом компонента".into()),
    };
    let schema = registry
        .schemas
        .get(&name)
        .ok_or("Тип компонента отсутствует")?
        .clone();
    session.browser.component_asset = Some(AssetDraft {
        schema,
        link,
        original: fields.clone(),
        fields,
        error: None,
    });
    Ok(())
}

pub(crate) fn show(ctx: &egui::Context, world: &mut World, session: &mut EditorSession) {
    let Some(mut draft) = session.browser.component_asset.take() else {
        return;
    };
    let (mut save, mut close) = (false, false);
    egui::Window::new("Ассет компонента")
        .id(egui::Id::new("gameplay_asset"))
        .default_size(egui::vec2(390.0, 300.0))
        .show(ctx, |ui| {
            ui.heading(&draft.schema.name);
            let editable = draft.link.is_some();
            let dirty = draft.original != draft.fields;
            ui.horizontal(|ui| {
                if editable {
                    save = ui
                        .add_enabled(dirty, egui::Button::new("Сохранить"))
                        .clicked();
                }
                close = ui
                    .button(if dirty {
                        "Отменить правки"
                    } else {
                        "Закрыть"
                    })
                    .clicked();
            });
            if let Some(message) = &draft.error {
                ui.colored_label(egui::Color32::YELLOW, message);
            }
            if !editable {
                ui.label("Схема данных: только просмотр");
            }
            egui::ScrollArea::vertical()
                .id_salt("gameplay_asset_properties")
                .show(ui, |ui| {
                    for (name, property) in &draft.schema.properties {
                        ui.push_id(name, |ui| {
                            let keys = || std::iter::once(name).chain(property.formerly.iter());
                            let key = keys().find(|k| draft.fields.contains_key(*k));
                            let mut enabled = key.is_some();
                            let current = key
                                .and_then(|k| draft.fields.get(k))
                                .unwrap_or(&property.default);
                            let mut v = current.clone();
                            let label = if property.label.is_empty() {
                                name
                            } else {
                                &property.label
                            };
                            let mut toggle = false;
                            if editable {
                                toggle = ui
                                    .checkbox(&mut enabled, label)
                                    .on_hover_text("Переопределить значение типа")
                                    .changed();
                            } else {
                                ui.label(label);
                            }
                            let changed = ui
                                .add_enabled_ui(editable && enabled, |ui| {
                                    crate::editor::inspector::gameplay_value_row(
                                        ui, world, &mut v, property,
                                    )
                                })
                                .inner;
                            if toggle || changed {
                                for k in keys() {
                                    draft.fields.remove(k);
                                }
                                if enabled {
                                    draft.fields.insert(name.clone(), v);
                                }
                            }
                        });
                    }
                });
        });
    if save {
        let result = (|| {
            let link = draft.link.as_ref().ok_or("Нет профиля")?;
            let reg = world
                .component_schemas
                .as_deref()
                .ok_or("Реестр компонентов не загружен")?;
            if reg.profile_values(&draft.schema.name, link)? != &draft.original {
                return Err(
                    "Профиль был изменён. Отмените правки и откройте его заново.".to_string(),
                );
            }
            reg.save_profile(
                Path::new("assets/gameplay_components"),
                link,
                &draft.schema.name,
                &draft.fields,
            )
        })();
        match result {
            Ok(()) => {
                if let Err(e) = world.reload_component_schemas_in(Path::new("assets")) {
                    session.add_toast(crate::toast::Kind::Warn, e);
                }
                session.add_toast(crate::toast::Kind::Success, "Профиль компонента сохранён");
                close = true;
            }
            Err(error) => draft.error = Some(error),
        }
    }
    if !close {
        session.browser.component_asset = Some(draft);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_profile_window_paints_controls_and_typed_field_inside_clip() {
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.);
        let mut world = World::new();
        let mut session = crate::editor::test_session();
        let schema=serde_yaml_ng::from_str("name: Door\nproperties:\n  locked:\n    label: Test field\n    default: {kind: bool, data: false}").unwrap();
        session.browser.component_asset = Some(AssetDraft {
            schema,
            link: Some(GesRef {
                uid: 1,
                path: "test.gcp".into(),
            }),
            original: Default::default(),
            fields: Default::default(),
            error: None,
        });
        let mut labels = Vec::new();
        for n in 0..3 {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640., 480.),
                )),
                time: Some(n as f64 / 60.),
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| show(ui.ctx(), &mut world, &mut session));
            out.textures_delta.clear();
            labels = out
                .shapes
                .iter()
                .filter_map(|s| {
                    let egui::Shape::Text(t) = &s.shape else {
                        return None;
                    };
                    s.clip_rect
                        .contains(egui::Rect::from_min_size(t.pos, t.galley.size()).center())
                        .then(|| t.galley.job.text.clone())
                })
                .collect();
        }
        for label in ["Сохранить", "Закрыть", "Test field"] {
            assert!(labels.iter().any(|t| t == label), "{label}: {labels:?}");
        }
    }
}
