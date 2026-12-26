//! Camera-local instances of authored Post materials. Editing a camera does
//! not select it for rendering; stage membership always follows the asset.
use super::{EditorSession, World};
use crate::{
    post_stage_ui::{choose_project_post, hint, label, name_of, parameter_edit, stage_of},
    scene::{CameraPostEntry, GesRef},
    toast::Kind,
};
use graphon_render::{
    resources::MAX_POST_STACK_ENTRIES,
    shader_graph::{PostStage, SgKind, SgParamValue},
};

pub(super) enum Edit {
    Choose,
    Clear,
    Move(usize, usize),
    Sort(crate::post_stage_ui::sortable::Move, Vec<usize>),
    Remove(usize),
    Parameter {
        row: usize,
        name: String,
        value: Option<SgParamValue>,
    },
}

pub(super) fn controls(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    camera: u64,
) {
    let Some(c) = world.cameras.iter().find(|c| c.id == camera) else {
        return;
    };
    let editable = session.can_switch_active_scene(world)
        && session.scene_of_entity(camera).is_some()
        && !crate::editor::save_prompt::pending(session);
    let mut edit = None;
    egui::CollapsingHeader::new(egui::RichText::new("Пост-материалы камеры").strong())
        .id_salt(("camera_post_stack", camera))
        .default_open(true)
        .show(ui, |ui| {
            ui.weak("В каждой стадии: сначала материалы сцены, затем этой камеры.");
            if !editable {
                ui.weak("Правка доступна у камеры сцены вне Play и предпросмотра.");
            }
            ui.add_enabled_ui(editable, |ui| {
                ui.push_id(("camera_post", camera), |ui| {
                    edit = stack_ui(
                        ui,
                        world,
                        &c.post_stack,
                        false,
                        (
                            crate::post_stage_ui::sortable::owner(
                                session,
                                session.scene_of_entity(camera),
                            ),
                            camera,
                        ),
                    );
                });
            });
        });
    let Some(edit) = edit.filter(|_| editable) else {
        return;
    };
    let mut next = c.post_stack.clone();
    let Some(gesture) = apply_edit(ui, world, session, &mut next, edit) else {
        return;
    };
    session.edit_camera_post(world, camera, next, gesture);
}

pub(super) fn apply_edit(
    ui: &egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    next: &mut Vec<CameraPostEntry>,
    edit: Edit,
) -> Option<Option<(usize, String, u64)>> {
    let mut gesture = None;
    match edit {
        Edit::Clear => next.clear(),
        Edit::Remove(i) => {
            next.remove(i);
        }
        Edit::Move(i, j) => next.swap(i, j),
        Edit::Sort(moved, slots) => moved.apply(next, &slots),
        Edit::Parameter { row, name, value } => {
            gesture = ui
                .input(|i| i.pointer.press_start_time())
                .map(|t| (row, name.clone(), t.to_bits()));
            if let Some(value) = value {
                next[row].params.insert(name, value);
            } else {
                next[row].params.remove(&name);
            }
        }
        Edit::Choose => {
            let path = match choose_project_post("Пост-материал") {
                Ok(Some(path)) => path,
                Ok(None) => return None,
                Err(e) => {
                    session.add_toast(Kind::Warn, e);
                    return None;
                }
            };
            match load_entry(world, &path) {
                Ok(entry) => next.push(entry),
                Err(e) => {
                    session.add_toast(Kind::Error, e);
                    return None;
                }
            }
        }
    }
    Some(gesture)
}

pub(super) fn load_entry(world: &mut World, path: &str) -> Result<CameraPostEntry, String> {
    if !path.ends_with(".gsg") && !path.ends_with(".wgsl") {
        return Err("Выберите Post Graph (.gsg) или Post shader (.wgsl)".into());
    }
    let file = crate::gltf::resolve_asset_path(path);
    let known = crate::asset_ids::global_uid_of(&file)
        .or_else(|| crate::asset_ids::read_meta(&file).map(|meta| meta.uid));
    let uid = if let Some(uid) = known.filter(|&uid| {
        world
            .resolve_camera_post_uid(&GesRef {
                uid,
                path: path.into(),
            })
            .is_some()
    }) {
        uid
    } else {
        // A mistaken selection must not register a Surface, create its .meta,
        // or reset scene history. Validate before mutating the shader library.
        let source = std::fs::read_to_string(&file).map_err(|e| format!("{path}: {e}"))?;
        let kind = if path.ends_with(".wgsl") {
            graphon_render::validate_shader_code(&source).map_err(|e| e.to_string())?
        } else {
            graphon_render::ShaderGraph::from_gsg_str(&source)
                .map_err(|e| e.to_string())?
                .kind
        };
        if kind != SgKind::Post {
            return Err(format!("«{path}»: нужен шейдер класса Post"));
        }
        let uid = world.load_shader_any(path)?;
        if world.shader_kind_of(uid) != Some(SgKind::Post) {
            return Err(format!("«{path}»: класс Post изменился во время загрузки"));
        }
        uid
    };
    Ok(CameraPostEntry {
        graph: GesRef {
            uid,
            path: path.into(),
        },
        params: Default::default(),
    })
}

pub(super) fn stack_ui(
    ui: &mut egui::Ui,
    world: &World,
    stack: &[CameraPostEntry],
    volume: bool,
    owner: (egui::Id, u64),
) -> Option<Edit> {
    let resolved: Vec<_> = stack
        .iter()
        .map(|e| {
            let uid = world.resolve_camera_post_uid(&e.graph);
            (uid, uid.and_then(|id| stage_of(world, id)))
        })
        .collect();
    if stack.len() > MAX_POST_STACK_ENTRIES {
        ui.weak(format!(
            "В кадре не более {MAX_POST_STACK_ENTRIES} материалов камеры."
        ));
    }
    let mut edit = None;
    for stage in PostStage::ALL.into_iter().map(Some).chain([None]) {
        let rows: Vec<_> = (0..stack.len())
            .filter(|&i| resolved[i].1 == stage)
            .collect();
        if rows.is_empty() {
            continue;
        }
        match stage {
            Some(s) => {
                ui.strong(label(s)).on_hover_text(hint(s));
            }
            None => {
                ui.strong("Недоступны")
                    .on_hover_text("Ссылки сохранены. Эти записи не исполняются.");
            }
        }
        let moved = crate::post_stage_ui::sortable::show(
            ui,
            (owner, volume, stage),
            stack,
            &rows,
            stage.is_some(),
            |slot| {
                let graph = &stack[slot].graph;
                egui::Id::new((graph.uid, &graph.path))
            },
            |ui, nth, grip| {
                let row = rows[nth];
                let entry = &stack[row];
                let uid = resolved[row].0;
                ui.push_id("post_instance_row", |ui| {
                    ui.horizontal(|ui| {
                        grip.draw(ui);
                        for (arrow, target, tooltip) in [
                            (
                                "↑",
                                nth.checked_sub(1).and_then(|n| rows.get(n)),
                                "Раньше внутри стадии",
                            ),
                            ("↓", rows.get(nth + 1), "Позже внутри стадии"),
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
                                    edit = Some(Edit::Move(row, j));
                                }
                            }
                        }
                        if ui
                            .small_button("×")
                            .on_hover_text("Убрать из этой камеры")
                            .clicked()
                        {
                            edit = Some(Edit::Remove(row));
                        }
                        let name = uid.map(|id| name_of(world, id)).unwrap_or_else(|| {
                            if entry.graph.path.is_empty() {
                                format!("UID {}", entry.graph.uid)
                            } else {
                                entry.graph.path.clone()
                            }
                        });
                        let path = uid
                            .and_then(|id| world.shader_rel_of(id))
                            .unwrap_or_else(|| entry.graph.path.clone());
                        ui.add(egui::Label::new(name).truncate())
                            .on_hover_text(format!("{path}\nUID {}", entry.graph.uid));
                    });
                    if let Some((name, value)) =
                        uid.and_then(|id| parameter_edit(ui, world, id, &entry.params))
                    {
                        edit = Some(Edit::Parameter { row, name, value });
                    }
                });
            },
        );
        if let Some(moved) = moved {
            edit = Some(Edit::Sort(moved, rows));
        }
    }
    if ui
        .add_enabled(
            stack.len() < MAX_POST_STACK_ENTRIES,
            egui::Button::new("Добавить пост-материал…"),
        )
        .on_disabled_hover_text(if volume {
            "Пост-стек зоны заполнен"
        } else {
            "Пост-стек камеры заполнен"
        })
        .clicked()
    {
        edit = Some(Edit::Choose);
    }
    if !stack.is_empty()
        && ui
            .small_button(if volume {
                "Очистить стек зоны"
            } else {
                "Очистить стек камеры"
            })
            .clicked()
    {
        edit = Some(Edit::Clear);
    }
    edit
}
