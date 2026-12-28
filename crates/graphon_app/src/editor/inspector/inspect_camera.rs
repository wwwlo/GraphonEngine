//! Инспектор камеры + пост-объёмов (этап R10: механический вынос из inspector.rs без изменения логики).
use super::*;

/// Инспектор камеры (этап 21a): имя, трансформ, проекция, поведение Play.
/// Имя сущности-родителя для комбобокса (v2: родителем может быть любой
/// тип; декали — «Декаль {id}»).
fn parent_name_of(world: &World, p: u64) -> String {
    crate::editor::EditorSession::entity_slot_of_id(world, p)
        .map(|slot| world.entity_name(slot))
        .unwrap_or_else(|| format!("id {p}"))
}

/// Кандидаты-родители (v2): все сущности мира, кроме самой сущности.
fn parent_candidates_ui(
    ui: &mut egui::Ui,
    world: &World,
    self_id: u64,
    current: Option<u64>,
    new_parent: &mut Option<u64>,
) {
    if ui
        .selectable_label(current.is_none(), "Без родителя")
        .clicked()
    {
        *new_parent = None;
    }
    macro_rules! cand {
        ($vec:ident) => {
            for x in world.$vec.iter() {
                if x.id == self_id {
                    continue;
                }
                if ui
                    .selectable_label(current == Some(x.id), &x.name)
                    .clicked()
                {
                    *new_parent = Some(x.id);
                }
            }
        };
        ($vec:ident, decal) => {
            for x in world.$vec.iter() {
                if x.id == self_id {
                    continue;
                }
                let label = format!("Декаль {}", x.id);
                if ui.selectable_label(current == Some(x.id), &label).clicked() {
                    *new_parent = Some(x.id);
                }
            }
        };
    }
    cand!(instances);
    cand!(groups);
    cand!(cameras);
    cand!(lights);
    cand!(emitters);
    cand!(particles);
    cand!(decals, decal);
    cand!(post_volumes);
    cand!(fog_volume_nodes);
    cand!(reflection_probe_nodes);
}

pub(crate) fn inspect_camera(
    ui: &mut egui::Ui,
    world: &mut World,
    ci: usize,
    session: &mut EditorSession,
) {
    let Some(id) = world.cameras.get(ci).map(|c| c.id) else {
        return;
    };
    inspect_camera_properties(ui, world, ci, session);
    super::camera_post::controls(ui, world, session, id);
}

fn inspect_camera_properties(
    ui: &mut egui::Ui,
    world: &mut World,
    ci: usize,
    session: &mut EditorSession,
) {
    let Some(c) = world.cameras.get(ci) else {
        return;
    };
    let before = c.clone();
    let name = before.name.clone();
    // Поза в инспекторе — ЛОКАЛЬНАЯ (35c: камера — лист иерархии, правится
    // относительно родителя; мировую пересобирает recompute_hierarchy).
    let (mut pos, rot, _) = decompose_trs(before.local);
    let mut rot_deg = vec3(rot.x.to_degrees(), rot.y.to_degrees(), rot.z.to_degrees());
    let mut fov = before.fov;
    let mut near = before.near;
    let mut far = before.far;
    let mut projection = before.projection;
    let mut ortho_size = before.ortho_size;
    let mut fly = before.fly;
    let mut speed = before.speed;
    let mut sensitivity = before.sensitivity;
    let mut active = before.active;
    let mut behavior = before.behavior_graph.clone();
    // Игровой UI (канвас .gui): рабочая копия компонента. Секция видна
    // только когда канвас есть (DnD .gui из браузера или старые сцены).
    let mut canvas = before.canvas.clone();
    let mut dirty_canvas = false;

    let mut dirty_name = false;
    let mut dirty_transform = false;
    let mut dirty_proj = false;
    let mut dirty_fly = false;

    let mut name_edit = name.clone();
    // Общая секция ноды (как у Unigine): имя, тип, id.
    dirty_name |= name_edit_ui(ui, &mut name_edit);
    type_id_rows_ui(ui, type_label_of(EntitySlot::Camera(ci)), before.id);
    ui.add_space(4.0);

    // Кнопки режима (35c): немедленные — не через after/set_entity.
    ui.horizontal(|ui| {
        let viewed = world.view_camera == Some(before.id);
        if ui
            .selectable_label(
                viewed,
                if viewed {
                    "◉ Смотрю через камеру"
                } else {
                    "👁 Смотреть через камеру"
                },
            )
            .on_hover_text("Вьюпорт рендерит из этой камеры (Edit-режим)")
            .clicked()
        {
            world.view_camera = if viewed { None } else { Some(before.id) };
        }
    });
    // Родитель (35c; v2 — любой тип): «Без родителя» или сущность. Смена —
    // set_parent_camera (мировая поза сохраняется, как attach у объектов).
    let parent_combo = egui::ComboBox::from_id_salt("cam_parent")
        .width(ui.available_width() - 74.0)
        .selected_text(match before.parent {
            None => "Без родителя".to_string(),
            Some(p) => parent_name_of(world, p),
        });
    let mut new_parent = before.parent;
    parent_combo.show_ui(ui, |ui| {
        parent_candidates_ui(ui, world, before.id, before.parent, &mut new_parent);
    });
    if new_parent != before.parent {
        let _ = world.set_parent_camera(ci, new_parent);
        return; // кадр с новой структурой — следующая перерисует поля
    }
    // Активная камера Play (35b) — эксклюзивно, немедленно.
    if ui
        .checkbox(&mut active, "Активная в Play (Main Camera)")
        .changed()
    {
        world.set_active_camera(if active { Some(ci) } else { None });
        return;
    }

    let mut paste = false;
    section_ui(ui, "cam_transform", "Трансформ", |ui| {
        // У камеры нет масштаба — копировать/вставлять нечего.
        paste |= transform_clip_menu_ui(ui, session, pos, rot_deg, None);
        dirty_transform |= drag_vec3_reset(ui, "Позиция", &mut pos, 0.05, Vec3::ZERO);
        dirty_transform |= drag_vec3_reset(ui, "Поворот°", &mut rot_deg, 1.0, Vec3::ZERO);
    });
    if paste {
        if let Some(cb) = session.transform_clipboard {
            cb.paste_into(&mut pos, &mut rot_deg, None);
            dirty_transform = true;
        }
    }

    section_ui(ui, "cam_projection", "Проекция", |ui| {
        // Вид проекции — комбобокс: перспектива (fov°) или ортография
        // (полувысота видимой области, м — как orthographicSize у Unity).
        // changed() кнопки комбобокса в egui 0.36 выбор пункта не ловит —
        // фиксируем выбор по клику пункта (паттерн родительского комбо выше).
        let mut new_projection = projection;
        egui::ComboBox::from_id_salt("cam_projection_kind")
            .selected_text(match projection {
                crate::scene::CamProjection::Perspective => "Перспектива",
                crate::scene::CamProjection::Orthographic => "Ортографическая",
            })
            .show_ui(ui, |ui| {
                for (label, kind) in [
                    ("Перспектива", crate::scene::CamProjection::Perspective),
                    ("Ортографическая", crate::scene::CamProjection::Orthographic),
                ] {
                    if ui.selectable_label(projection == kind, label).clicked() {
                        new_projection = kind;
                    }
                }
            });
        if new_projection != projection {
            projection = new_projection;
            dirty_proj = true;
        }
        match projection {
            crate::scene::CamProjection::Perspective => {
                dirty_proj |= ui
                    .add(egui::Slider::new(&mut fov, 20.0..=120.0).text("fov°"))
                    .changed();
            }
            crate::scene::CamProjection::Orthographic => {
                dirty_proj |= ui
                    .add(egui::Slider::new(&mut ortho_size, 0.1..=100.0).text("размер орто"))
                    .changed();
            }
        }
        dirty_proj |= ui
            .add(egui::Slider::new(&mut near, 0.01..=2.0).text("near"))
            .changed();
        dirty_proj |= ui
            .add(egui::Slider::new(&mut far, 10.0..=500.0).text("far"))
            .changed();
    });

    section_ui(ui, "cam_play", "Поведение Play", |ui| {
        dirty_fly |= ui.checkbox(&mut fly, "Летящая (WASD+мышь)").changed();
        if fly {
            dirty_fly |= ui
                .add(egui::Slider::new(&mut speed, 0.5..=30.0).text("скорость"))
                .changed();
            dirty_fly |= ui
                .add(egui::Slider::new(&mut sensitivity, 0.2..=8.0).text("чувств."))
                .changed();
        } else {
            ui.small("статичная точка зрения (кат-сцена)");
        }
    });

    // Скрипт камеры (35b): назначается DnD .geb из браузера на выделенную
    // камеру; здесь — статус, «Граф…», «Снять» и оверрайды параметров.
    let mut dirty_script = false;
    let mut params = before.script_params.clone();
    section_ui(ui, "cam_script", "Скрипт", |ui| {
        let section_top = ui.cursor().min;
        if let Some(super::script_section::BehaviorRowAction::Remove(uid)) =
            super::script_section::behavior_rows_ui(ui, world, session, &behavior)
        {
            behavior.retain(|&u| u != uid);
            dirty_script = true;
        }
        // Оверрайды переменных всех назначенных графов (34d-паттерн; имя
        // переменной уникально — первый встреченный граф побеждает):
        // пишутся только отличия от стартовых значений .geb.
        let mut seen: std::collections::BTreeSet<String> = Default::default();
        for uid in behavior.clone() {
            let Some(g) = world.behavior_graphs.get(&uid) else {
                continue;
            };
            for v in &g.vars {
                if !seen.insert(v.name.clone()) {
                    continue;
                }
                let current = params.get(&v.name).cloned().unwrap_or(v.value.clone());
                let mut value = current.clone();
                ui.horizontal(|ui| {
                    ui.label(&v.name);
                    match &mut value {
                        crate::behavior_graph::BgValue::F32(x) => {
                            ui.add(egui::DragValue::new(x).speed(0.05));
                        }
                        crate::behavior_graph::BgValue::Vec3(arr) => {
                            for c in arr {
                                ui.add_sized([64.0, 18.0], egui::DragValue::new(c).speed(0.05));
                            }
                        }
                        crate::behavior_graph::BgValue::Bool(b) => {
                            ui.checkbox(b, "");
                        }
                        crate::behavior_graph::BgValue::Entity(_) => {
                            ui.label("(сущность)");
                        }
                        crate::behavior_graph::BgValue::Str(s) => {
                            ui.add_sized([140.0, 18.0], egui::TextEdit::singleline(s));
                        }
                    }
                });
                if value != current {
                    if value == v.value {
                        params.remove(&v.name);
                    } else {
                        params.insert(v.name.clone(), value);
                    }
                    dirty_script = true;
                }
            }
        }
        // DnD .geb из браузера на секцию «Скрипт»: назначение камере идёт
        // тем же снимком after + push_entity_edit, что остальные поля.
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
                    if !behavior.contains(&uid) {
                        behavior.push(uid);
                        dirty_script = true;
                        session.add_toast(
                            crate::toast::Kind::Success,
                            format!("Скрипт «{}» назначен камере", drag.label),
                        );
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

    let mut tags = before.tags.clone();
    let tags_dirty = tags_edit_section(ui, world, &mut tags);
    // Игровой UI (канвас .gui): правки идут в общий снимок камеры.
    if before.canvas.is_some() {
        canvas_section_ui(ui, world, &mut canvas, &mut dirty_canvas);
    }
    if !dirty_name
        && !dirty_transform
        && !dirty_proj
        && !dirty_fly
        && !dirty_script
        && !tags_dirty
        && !dirty_canvas
    {
        return;
    }
    let mut after = before.clone();
    after.tags = tags;
    if dirty_name {
        after.name = name_edit;
    }
    if dirty_canvas {
        after.canvas = canvas;
    }
    if dirty_transform {
        let rot_rad = vec3(
            rot_deg.x.to_radians(),
            rot_deg.y.to_radians(),
            rot_deg.z.to_radians(),
        );
        let local = trs(pos, rot_rad, Vec3::ONE);
        // Мировую пересобираем сразу (extract/гизмо читают transform до
        // ближайшего update): мир = мир_родителя × local.
        after.local = local;
        after.transform = world
            .entity_parent_world_of(after.parent, after.id)
            .map_or(local, |pw| pw * local);
    }
    if dirty_proj {
        // near/far связаны: near не может съесть far.
        after.near = near;
        after.far = far.max(near + 0.1);
        after.fov = fov;
        after.projection = projection;
        after.ortho_size = ortho_size.max(0.01);
    }
    if dirty_fly {
        after.fly = fly;
        after.speed = speed;
        after.sensitivity = sensitivity;
    }
    if dirty_script {
        after.behavior_graph = behavior;
        after.script_params = params;
    }
    let slot = EntitySlot::Camera(ci);
    let Some(before_v) = world.get_entity(slot) else {
        return;
    };
    if tags_dirty {
        world.tag_version += 1;
    }
    world.set_entity(slot, EntityValue::Camera(after.clone()));
    world.touch();
    if dirty_canvas {
        // Состав канвасов сцены изменился — единый рантайм UI пересобирается
        // целиком (world/ui.rs rebuild_ui: глобальный + канвасы сущностей).
        world.rebuild_ui();
    }
    session.push_entity_edit(world, slot, before_v, EntityValue::Camera(after));
}

/// Инспектор пост-вольюма (локальный пост): имя, трансформ (масштаб =
/// полные размеры бокса), семантика UE (unbound/priority/blend_radius/
/// blend_weight) и sparse-оверрайды пост-параметров.
pub(crate) fn inspect_post_volume(
    ui: &mut egui::Ui,
    world: &mut World,
    vi: usize,
    session: &mut EditorSession,
) {
    let Some(v) = world.post_volumes.get(vi) else {
        return;
    };
    if world.playing || session.sequence_editor.preview {
        ui.disable();
    }
    let before = v.clone();
    let name = before.name.clone();
    let (mut pos, rot, mut scale) = decompose_trs(before.local);
    let mut rot_deg = vec3(rot.x.to_degrees(), rot.y.to_degrees(), rot.z.to_degrees());
    let mut unbound = before.unbound;
    let mut priority = before.priority;
    let mut blend_radius = before.blend_radius;
    let mut blend_weight = before.blend_weight;
    let mut overrides = before.overrides.clone();
    let mut profile = before.profile.clone();
    let mut shape = before.shape;

    let mut dirty_name = false;
    let mut dirty_transform = false;
    let mut dirty_zone = false;
    let mut dirty_overrides = false;

    let mut name_edit = name.clone();
    dirty_name |= name_edit_ui(ui, &mut name_edit);
    type_id_rows_ui(ui, type_label_of(EntitySlot::PostVolume(vi)), before.id);
    ui.add_space(4.0);

    // Родитель (v2 — любой тип): «Без родителя» или сущность; мировая
    // поза сохраняется.
    let parent_combo = egui::ComboBox::from_id_salt("postvol_parent")
        .width(ui.available_width() - 74.0)
        .selected_text(match before.parent {
            None => "Без родителя".to_string(),
            Some(p) => parent_name_of(world, p),
        });
    let mut new_parent = before.parent;
    parent_combo.show_ui(ui, |ui| {
        parent_candidates_ui(ui, world, before.id, before.parent, &mut new_parent);
    });
    if new_parent != before.parent {
        let _ = world.set_parent_post_volume(vi, new_parent);
        return; // кадр с новой структурой — следующая перерисует поля
    }

    let mut paste = false;
    section_ui(
        ui,
        "postvol_transform",
        "Трансформ (масштаб = размеры зоны)",
        |ui| {
            paste |= transform_clip_menu_ui(ui, session, pos, rot_deg, Some(scale));
            dirty_transform |= drag_vec3_reset(ui, "Позиция", &mut pos, 0.05, Vec3::ZERO);
            dirty_transform |= drag_vec3_reset(ui, "Поворот°", &mut rot_deg, 1.0, Vec3::ZERO);
            dirty_transform |= drag_vec3_reset(ui, "Размеры", &mut scale, 0.1, Vec3::ONE);
        },
    );
    if paste {
        if let Some(cb) = session.transform_clipboard {
            cb.paste_into(&mut pos, &mut rot_deg, Some(&mut scale));
            dirty_transform = true;
        }
    }

    section_ui(ui, "postvol_zone", "Зона (UE)", |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label("Форма:");
            dirty_zone |= ui
                .selectable_value(&mut shape, crate::scene::PostVolumeShape::Box, "Бокс")
                .changed();
            dirty_zone |= ui
                .selectable_value(&mut shape, crate::scene::PostVolumeShape::Sphere, "Сфера")
                .on_hover_text("Диаметр равен наибольшему размеру зоны.")
                .changed();
        });
        dirty_zone |= ui
            .checkbox(&mut unbound, "Unbound — весь уровень")
            .changed();
        dirty_zone |= ui
            .add(
                egui::DragValue::new(&mut priority)
                    .speed(0.1)
                    .prefix("priority "),
            )
            .changed();
        ui.add_space(2.0);
        // Радиус фоллау бессмыслен для unbound (границ нет).
        dirty_zone |= ui
            .add_enabled(
                !unbound,
                egui::Slider::new(&mut blend_radius, 0.0..=30.0).text("blend radius (фоллау)"),
            )
            .changed();
        dirty_zone |= ui
            .add(egui::Slider::new(&mut blend_weight, 0.0..=1.0).text("blend weight"))
            .changed();
        if blend_weight <= 0.0 {
            ui.small("вес 0 — волюм выключен");
        }
    });

    section_ui(
        ui,
        "postvol_settings",
        "Локальный профиль",
        |ui| {
            dirty_overrides |= super::local_post_profile::controls(
                ui,
                world,
                before.id,
                &mut profile,
                &mut overrides,
            );
            dirty_overrides |= super::local_post_assets::controls(
                ui,
                world,
                session,
                &mut profile.resources,
                before.id,
            );
        },
    );
    let mut tags = before.tags.clone();
    let tags_dirty = tags_edit_section(ui, world, &mut tags);
    if !dirty_name && !dirty_transform && !dirty_zone && !dirty_overrides && !tags_dirty {
        return;
    }
    let mut after = before.clone();
    after.tags = tags;
    if dirty_name {
        after.name = name_edit;
    }
    if dirty_transform {
        let rot_rad = vec3(
            rot_deg.x.to_radians(),
            rot_deg.y.to_radians(),
            rot_deg.z.to_radians(),
        );
        let local = trs(pos, rot_rad, scale);
        // Мировую пересобираем сразу (extract/бленд читают transform до
        // ближайшего update): мир = мир_родителя × local.
        after.local = local;
        after.transform = world
            .entity_parent_world_of(after.parent, after.id)
            .map_or(local, |pw| pw * local);
    }
    if dirty_zone {
        after.shape = shape;
        after.unbound = unbound;
        after.priority = priority;
        after.blend_radius = blend_radius;
        after.blend_weight = blend_weight;
    }
    if dirty_overrides {
        after.overrides = overrides;
        after.profile = profile;
    }
    let slot = EntitySlot::PostVolume(vi);
    let Some(before_v) = world.get_entity(slot) else {
        return;
    };
    if tags_dirty {
        world.tag_version += 1;
    }
    world.set_entity(slot, EntityValue::PostVolume(after.clone()));
    // A profile is frame data, not a geometry edit. Leave the RT/TAA scene revision intact.
    if world.link_of(before.id).is_some() {
        session.push_entity_edit(world, slot, before_v, EntityValue::PostVolume(after));
    } else {
        let gesture = ui.input(|i| i.pointer.press_start_time()).map(f64::to_bits);
        session.push_post_volume(before, after, gesture);
    }
}

/// Инспектор туманного объёма (сфера-лист): имя, трансформ (центр =
/// позиция ноды), сфера (радиус/цвет/плотность), теги. Запись — через
/// общий push_entity_edit (как пост-вольюм).
pub(crate) fn inspect_fog_volume(
    ui: &mut egui::Ui,
    world: &mut World,
    vi: usize,
    session: &mut EditorSession,
) {
    let editable = !world.playing
        && !session.sequence_editor.preview
        && !crate::editor::save_prompt::pending(session)
        && !session.is_locked_slot(world, EntitySlot::FogVolume(vi));
    ui.add_enabled_ui(editable, |ui| {
        inspect_fog_volume_body(ui, world, vi, session)
    });
}

fn inspect_fog_volume_body(
    ui: &mut egui::Ui,
    world: &mut World,
    vi: usize,
    session: &mut EditorSession,
) {
    use crate::scene::FogMediumMode;
    let Some(v) = world.fog_volume_nodes.get(vi) else {
        return;
    };
    let before = v.clone();
    let name = before.name.clone();
    let (mut pos, rot, mut scale) = decompose_trs(before.local);
    let mut rot_deg = vec3(rot.x.to_degrees(), rot.y.to_degrees(), rot.z.to_degrees());
    let mut radius = before.radius;
    let mut shape = before.shape;
    let mut half_extents = before.half_extents;
    let mut tint = srgb_of(Vec3::from_array(before.tint));
    let mut density = before.density;
    let mut atlas = before.atlas;
    let mut steps = before.steps;
    let mut shadow_steps = before.shadow_steps;
    let mut shadow_distance = before.shadow_distance;

    let mut dirty_name = false;
    let mut dirty_transform = false;
    let mut dirty_sphere = false;
    let mut dirty_volume = false;
    let mut reset_volume = false;

    let mut medium = before.medium.clone();
    let mut graph_pick = None;
    let mut action = None;
    let mut name_edit = name.clone();
    dirty_name |= name_edit_ui(ui, &mut name_edit);
    type_id_rows_ui(ui, type_label_of(EntitySlot::FogVolume(vi)), before.id);
    ui.add_space(4.0);

    // Родитель (v2 — любой тип): «Без родителя» или сущность; мировая
    // поза сохраняется.
    let parent_combo = egui::ComboBox::from_id_salt("fogvol_parent")
        .width(ui.available_width() - 74.0)
        .selected_text(match before.parent {
            None => "Без родителя".to_string(),
            Some(p) => parent_name_of(world, p),
        });
    let mut new_parent = before.parent;
    parent_combo.show_ui(ui, |ui| {
        parent_candidates_ui(ui, world, before.id, before.parent, &mut new_parent);
    });
    if new_parent != before.parent {
        let _ = world.set_parent_fog_volume(vi, new_parent);
        return; // кадр с новой структурой — следующая перерисует поля
    }

    let old_mode = if before.medium.mode == FogMediumMode::Legacy {
        if before.shader != 0 || before.shader_rel.is_some() {
            FogMediumMode::ShaderGraph
        } else {
            FogMediumMode::Sphere
        }
    } else {
        before.medium.mode
    };
    let mut mode = old_mode;
    crate::editor::fog_editor::mode_row(ui, &mut mode);
    if mode != old_mode {
        medium.mode = mode;
        dirty_volume = true;
    }
    let box_medium = matches!(mode, FogMediumMode::Box | FogMediumMode::BakedVolume);
    if mode == FogMediumMode::ShaderGraph {
        if let Some(message) = session.fog_tools.error_for(before.id) {
            ui.colored_label(ui.visuals().error_fg_color, message);
        }
    }
    let mut paste = false;
    section_ui(
        ui,
        "fogvol_transform",
        if mode == FogMediumMode::Sphere {
            "Трансформ (центр сферы)"
        } else {
            "Трансформ объёма"
        },
        |ui| {
            paste |= transform_clip_menu_ui(ui, session, pos, rot_deg, None);
            dirty_transform |= drag_vec3_reset(ui, "Позиция", &mut pos, 0.05, Vec3::ZERO);
            dirty_transform |= drag_vec3_reset(ui, "Поворот°", &mut rot_deg, 1.0, Vec3::ZERO);
            if box_medium {
                dirty_transform |= drag_vec3_reset(ui, "Масштаб", &mut scale, 0.01, Vec3::ONE);
            }
        },
    );
    if paste {
        if let Some(cb) = session.transform_clipboard {
            cb.paste_into(&mut pos, &mut rot_deg, None);
            dirty_transform = true;
        }
    }

    section_ui(
        ui,
        "fogvol_sphere",
        "Оптические свойства",
        |ui| {
            // Box shader volumes use half_extents, not radius. Legacy volumes are spheres.
            if mode == FogMediumMode::Sphere
                || (mode == FogMediumMode::ShaderGraph
                    && shape == graphon_render::snapshot::VolumeShape::Sphere)
            {
                dirty_sphere |= ui
                    .add(
                        egui::DragValue::new(&mut radius)
                            .speed(0.05)
                            .range(0.1..=100.0)
                            .prefix("Радиус, м "),
                    )
                    .changed();
            }
            if box_medium {
                let mut size = half_extents * 2.0;
                if drag_vec3_reset(ui, "Размер, м", &mut size, 0.1, Vec3::splat(4.0)) {
                    half_extents = size.max(Vec3::splat(0.02)) * 0.5;
                    dirty_volume = true;
                }
                dirty_volume |= ui
                    .add(egui::Slider::new(&mut medium.edge, 0.0..=0.5).text("Смягчение края"))
                    .changed();
                dirty_volume |= ui
                    .add(egui::Slider::new(&mut medium.noise_strength, 0.0..=1.0).text("Сила шума"))
                    .changed();
            }
            ui.horizontal(|ui| {
                ui.label("Цвет");
                if ui.color_edit_button_srgb(&mut tint).changed() {
                    dirty_sphere = true;
                }
            });
            // The renderer accepts optical densities above 1/m; the old UI
            // artificially prevented dense smoke even though runtime did not.
            dirty_sphere |= ui
                .add(
                    egui::DragValue::new(if mode == FogMediumMode::BakedVolume {
                        &mut medium.density_multiplier
                    } else {
                        &mut density
                    })
                    .speed(0.02)
                    .range(0.0..=50.0)
                    .prefix(if mode == FogMediumMode::BakedVolume {
                        "Множитель плотности "
                    } else {
                        "Плотность, 1/м "
                    }),
                )
                .changed();
        },
    );

    if mode == FogMediumMode::ShaderGraph {
        section_ui(
            ui,
            "fogvol_volume",
            "Объёмный материал",
            |ui| {
                match asset_pick_ui_labeled(
                    ui,
                    egui::Id::new(("fog_graph", before.id)),
                    &[crate::content_browser::AssetKind::ShaderGraph],
                    before.shader_rel.as_deref(),
                    before
                        .shader_rel
                        .as_deref()
                        .and_then(|p| p.rsplit('/').next()),
                ) {
                    PickChange::Assign(path) => graph_pick = Some(Some(path)),
                    PickChange::Clear => graph_pick = Some(None),
                    PickChange::None => {}
                }
                if before.shader == 0 {
                    ui.weak("Выберите Shader Graph класса Volume. Без графа объём не рисуется.");
                }
                if before.shader != 0 {
                    ui.label(match &before.texture {
                        Some(path) => format!("Volume Texture (RGBA): {path}"),
                        None => "Volume Texture: белый (перетащите PNG atlas)".to_string(),
                    });
                    ui.horizontal(|ui| {
                        ui.label("Форма");
                        dirty_volume |= ui
                            .selectable_value(
                                &mut shape,
                                graphon_render::snapshot::VolumeShape::Sphere,
                                "Сфера",
                            )
                            .changed();
                        dirty_volume |= ui
                            .selectable_value(
                                &mut shape,
                                graphon_render::snapshot::VolumeShape::Box,
                                "Бокс",
                            )
                            .changed();
                    });
                    if shape == graphon_render::snapshot::VolumeShape::Box {
                        dirty_volume |= drag_vec3_reset(
                            ui,
                            "Полуразмер, м",
                            &mut half_extents,
                            0.05,
                            Vec3::splat(2.0),
                        );
                        half_extents = half_extents.max(Vec3::splat(0.01));
                    }
                    // The atlas layout only influences the 2D->3D compatibility path;
                    // procedural graph volumes do not consume these dimensions.
                    if before.texture.is_some() {
                        ui.horizontal(|ui| {
                            ui.label("Atlas X×Y");
                            dirty_volume |= ui
                                .add(egui::DragValue::new(&mut atlas[0]).range(1..=64))
                                .changed();
                            ui.label("×");
                            dirty_volume |= ui
                                .add(egui::DragValue::new(&mut atlas[1]).range(1..=64))
                                .changed();
                        });
                    }
                    dirty_volume |= ui
                        .add(
                            egui::DragValue::new(&mut steps)
                                .range(4..=64)
                                .prefix("Raymarch шагов "),
                        )
                        .changed();
                    dirty_volume |= ui
                        .add(
                            egui::DragValue::new(&mut shadow_steps)
                                .range(0..=8)
                                .prefix("Self-shadow samples (0 = off) "),
                        )
                        .changed();
                    if shadow_steps > 0 {
                        dirty_volume |= ui
                            .add(
                                egui::DragValue::new(&mut shadow_distance)
                                    .speed(0.2)
                                    .range(0.1..=100.0)
                                    .prefix("Self-shadow distance, м "),
                            )
                            .changed();
                    }
                    if ui.button("Сбросить на legacy froxel").clicked() {
                        reset_volume = true;
                        dirty_volume = true;
                    }
                }
            },
        );
    }
    if mode == FogMediumMode::BakedVolume {
        action = crate::editor::fog_editor::baked_ui(
            ui,
            world,
            session,
            &before,
            &mut medium.bake,
            half_extents,
        );
        dirty_volume |= medium.bake != before.medium.bake;
    }
    let mut tags = before.tags.clone();
    let tags_dirty = tags_edit_section(ui, world, &mut tags);
    if let Some(action) = action {
        crate::editor::fog_editor::apply_action(world, session, vi, action);
        return;
    }
    if !dirty_name
        && !dirty_transform
        && !dirty_sphere
        && !dirty_volume
        && !tags_dirty
        && graph_pick.is_none()
    {
        return;
    }
    let mut after = before.clone();
    after.tags = tags;
    after.medium = medium;
    if let Some(pick) = graph_pick {
        if let Some(path) = pick {
            match world.load_shader_graph(&path) {
                Ok(uid) if world.shader_kind_of(uid) == Some(graphon_render::SgKind::Volume) => {
                    after.shader = uid;
                    after.shader_rel = Some(path);
                }
                _ => {
                    session.fog_tools.report_error(
                        before.id,
                        "Для объёма нужен Shader Graph класса Volume".into(),
                    );
                    return;
                }
            }
        } else {
            after.shader = 0;
            after.shader_rel = None;
        }
    }
    if dirty_name {
        after.name = name_edit;
    }
    if dirty_transform {
        let rot_rad = vec3(
            rot_deg.x.to_radians(),
            rot_deg.y.to_radians(),
            rot_deg.z.to_radians(),
        );
        let local = trs(pos, rot_rad, scale);
        after.local = local;
        after.transform = world
            .entity_parent_world_of(after.parent, after.id)
            .map_or(local, |pw| pw * local);
    }
    if dirty_sphere {
        after.radius = radius;
        after.tint = lin_of(tint).to_array();
        after.density = density;
    }
    if dirty_volume {
        after.shape = shape;
        after.half_extents = half_extents.max(Vec3::splat(0.01));
        after.atlas = [atlas[0].max(1), atlas[1].max(1)];
        after.steps = steps.clamp(4, 64);
        after.shadow_steps = shadow_steps.min(8);
        after.shadow_distance = shadow_distance.clamp(0.1, 100.0);
        if reset_volume {
            after.shader = 0;
            after.shader_rel = None;
            after.medium.mode = FogMediumMode::Sphere;
        }
    }
    let slot = EntitySlot::FogVolume(vi);
    let Some(before_v) = world.get_entity(slot) else {
        return;
    };
    if tags_dirty {
        world.tag_version += 1;
    }
    world.set_entity(slot, EntityValue::FogVolume(after.clone()));
    world.touch();
    if world.link_of(before.id).is_some() {
        session.push_entity_edit(world, slot, before_v, EntityValue::FogVolume(after));
    } else {
        session.fog_node_step(
            before,
            after,
            ui.input(|i| i.pointer.press_start_time()).map(f64::to_bits),
        );
    }
}

/// Запись тела .gecube в assets/probes/<сцена>__<проба>.gecube
/// (перезапись при повторе) + .meta/uid (как write_probe_asset у APV).
fn write_reflection_probe_asset(
    world: &World,
    probe_name: &str,
    body: &[u8],
) -> Result<String, String> {
    use crate::asset_ids::{ensure_uid, MetaKind};
    let root = std::path::Path::new(crate::asset_ids::ASSETS_ROOT);
    let dir = root.join("probes");
    std::fs::create_dir_all(&dir).map_err(|e| format!("probes/: {e}"))?;
    let rel = format!(
        "probes/{}__{}.gecube",
        crate::probe_panel::sanitize_stem(&world.scene_name),
        crate::probe_panel::sanitize_stem(probe_name),
    );
    let file = crate::probes::write_gecube(body).map_err(|e| format!("{rel}: {e}"))?;
    std::fs::write(root.join(&rel), file).map_err(|e| format!("{rel}: {e}"))?;
    ensure_uid(root.join(&rel).as_path(), MetaKind::ReflectionProbeCubemap)
        .ok_or_else(|| format!("{rel}: не удалось записать .meta"))?;
    Ok(rel)
}

/// Инспектор reflection-пробы (сфера-лист, Unity Reflection Probe): имя,
/// трансформ (центр = позиция ноды), сфера влияния (радиус/кромка бленда/
/// интенсивность), теги. Запись — через общий push_entity_edit (как
/// туманный объём выше).
pub(crate) fn inspect_reflection_probe(
    ui: &mut egui::Ui,
    world: &mut World,
    vi: usize,
    session: &mut EditorSession,
) {
    let Some(node_id) = world.reflection_probe_nodes.get(vi).map(|v| v.id) else {
        return;
    };
    // Ответ бейка кубмапы (этап В): тело .gecube из рендер-потока →
    // файл assets/probes/<сцена>__<проба>.gecube + привязка к ноде
    // (undoable, как прочие поля) + догрузка пикселей в мир.
    if let Some(bake) = &session.probe_cube_bake {
        if bake.node == node_id {
            if let Ok(result) = bake.rx.try_recv() {
                session.probe_cube_bake = None;
                let vname = world
                    .reflection_probe_nodes
                    .get(vi)
                    .map(|v| v.name.clone())
                    .unwrap_or_default();
                match result {
                    Ok(body) => match write_reflection_probe_asset(world, &vname, &body) {
                        Ok(rel) => {
                            let before_v = world.get_entity(EntitySlot::ReflectionProbe(vi));
                            let Some(v) = world.reflection_probe_nodes.get(vi).cloned() else {
                                return;
                            };
                            let mut after = v.clone();
                            after.mode = crate::world::ProbeMode::Baked;
                            after.baked_rel = Some(rel.clone());
                            if let Some(before_v) = before_v {
                                world.set_entity(
                                    EntitySlot::ReflectionProbe(vi),
                                    EntityValue::ReflectionProbe(after.clone()),
                                );
                                world.touch();
                                session.push_entity_edit(
                                    world,
                                    EntitySlot::ReflectionProbe(vi),
                                    before_v,
                                    EntityValue::ReflectionProbe(after),
                                );
                            }
                            let _ = world.load_reflection_probe_baked(node_id);
                            session.add_toast(
                                crate::toast::Kind::Success,
                                format!("Проба запечена: {rel}"),
                            );
                        }
                        Err(e) => {
                            session
                                .add_toast(crate::toast::Kind::Error, format!("Бейк пробы: {e}"));
                        }
                    },
                    Err(e) => {
                        session.add_toast(crate::toast::Kind::Error, format!("Бейк пробы: {e}"));
                    }
                }
                return;
            }
        }
    }
    let Some(v) = world.reflection_probe_nodes.get(vi) else {
        return;
    };
    let before = v.clone();
    let name = before.name.clone();
    let (mut pos, rot, _scale) = decompose_trs(before.local);
    let mut rot_deg = vec3(rot.x.to_degrees(), rot.y.to_degrees(), rot.z.to_degrees());
    let mut radius = before.radius;
    let mut blend = before.blend_distance;
    let mut intensity = before.intensity;
    let mut shape = before.shape;
    let mut box_ext = before.box_half_extents;
    let mut box_off = before.box_offset;
    let mut box_proj = before.box_projection;
    let mut importance = before.importance;
    let mut mode = before.mode;
    let mut baked_rel = before.baked_rel.clone();

    let mut dirty_name = false;
    let mut dirty_transform = false;
    let mut dirty_probe = false;

    let mut name_edit = name.clone();
    dirty_name |= name_edit_ui(ui, &mut name_edit);
    type_id_rows_ui(
        ui,
        type_label_of(EntitySlot::ReflectionProbe(vi)),
        before.id,
    );
    ui.add_space(4.0);

    // Родитель (v2 — любой тип): «Без родителя» или сущность; мировая
    // поза сохраняется.
    let parent_combo = egui::ComboBox::from_id_salt("reflprobe_parent")
        .width(ui.available_width() - 74.0)
        .selected_text(match before.parent {
            None => "Без родителя".to_string(),
            Some(p) => parent_name_of(world, p),
        });
    let mut new_parent = before.parent;
    parent_combo.show_ui(ui, |ui| {
        parent_candidates_ui(ui, world, before.id, before.parent, &mut new_parent);
    });
    if new_parent != before.parent {
        let _ = world.set_parent_reflection_probe(vi, new_parent);
        return; // кадр с новой структурой — следующая перерисует поля
    }

    let mut paste = false;
    section_ui(
        ui,
        "reflprobe_transform",
        "Трансформ (точка захвата)",
        |ui| {
            paste |= transform_clip_menu_ui(ui, session, pos, rot_deg, None);
            dirty_transform |= drag_vec3_reset(ui, "Позиция", &mut pos, 0.05, Vec3::ZERO);
            dirty_transform |= drag_vec3_reset(ui, "Поворот°", &mut rot_deg, 1.0, Vec3::ZERO);
        },
    );
    if paste {
        if let Some(cb) = session.transform_clipboard {
            cb.paste_into(&mut pos, &mut rot_deg, None);
            dirty_transform = true;
        }
    }

    let is_box = shape == graphon_render::snapshot::ProbeShape::Box;
    section_ui(
        ui,
        "reflprobe_shape",
        if is_box {
            "Бокс влияния"
        } else {
            "Сфера влияния"
        },
        |ui| {
            // Форма объёма (Unity Reflection Probe — бокс).
            let mut shape_idx = if is_box { 1usize } else { 0usize };
            if egui::ComboBox::from_id_salt("reflprobe_shape_combo")
                .selected_text(["Сфера", "Бокс"][shape_idx])
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut shape_idx, 0, "Сфера").changed()
                        | ui.selectable_value(&mut shape_idx, 1, "Бокс").changed()
                })
                .inner
                .unwrap_or(false)
            {
                shape = if shape_idx == 1 {
                    graphon_render::snapshot::ProbeShape::Box
                } else {
                    graphon_render::snapshot::ProbeShape::Sphere
                };
                dirty_probe = true;
            }
            if is_box {
                dirty_probe |=
                    drag_vec3_reset(ui, "Полуразмеры, м", &mut box_ext, 0.05, Vec3::splat(2.0));
                dirty_probe |=
                    drag_vec3_reset(ui, "Смещение центра, м", &mut box_off, 0.05, Vec3::ZERO);
                dirty_probe |= ui
                    .checkbox(&mut box_proj, "Box projection (параллакс)")
                    .on_hover_text("Направление сэмпла корректируется пересечением луча с боксом")
                    .changed();
            } else {
                dirty_probe |= ui
                    .add(
                        egui::DragValue::new(&mut radius)
                            .speed(0.05)
                            .range(0.1..=200.0)
                            .prefix("Радиус, м "),
                    )
                    .changed();
            }
            dirty_probe |= ui
                .add(
                    egui::DragValue::new(&mut blend)
                        .speed(0.02)
                        .range(0.0..=20.0)
                        .prefix("Кромка бленда, м "),
                )
                .changed();
            dirty_probe |= ui
                .add(
                    egui::DragValue::new(&mut intensity)
                        .speed(0.01)
                        .range(0.0..=4.0)
                        .prefix("Интенсивность "),
                )
                .changed();
            dirty_probe |= ui
                .add(
                    egui::DragValue::new(&mut importance)
                        .speed(0.1)
                        .prefix("Важность "),
                )
                .on_hover_text("При переполнении бюджета кадра (16) выживают более важные")
                .changed();
        },
    );

    // Режим захвата (этап В; как Type у Unity Reflection Probe):
    // realtime — rolling; baked — кубмапа из .gecube (кнопка «Запечь»);
    // custom — назначенный вручную .gecube.
    section_ui(ui, "reflprobe_mode", "Захват", |ui| {
        let mut mode_idx = match mode {
            crate::world::ProbeMode::Realtime => 0usize,
            crate::world::ProbeMode::Baked => 1,
            crate::world::ProbeMode::Custom => 2,
        };
        if egui::ComboBox::from_id_salt("reflprobe_mode_combo")
            .selected_text(
                [
                    "Каждый кадр (realtime)",
                    "Запечённая (baked)",
                    "Своя кубмапа (custom)",
                ][mode_idx],
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut mode_idx, 0, "Каждый кадр (realtime)")
                    .changed()
                    | ui.selectable_value(&mut mode_idx, 1, "Запечённая (baked)")
                        .changed()
                    | ui.selectable_value(&mut mode_idx, 2, "Своя кубмапа (custom)")
                        .changed()
            })
            .inner
            .unwrap_or(false)
        {
            mode = match mode_idx {
                1 => crate::world::ProbeMode::Baked,
                2 => crate::world::ProbeMode::Custom,
                _ => crate::world::ProbeMode::Realtime,
            };
            dirty_probe = true;
        }
        match mode {
            crate::world::ProbeMode::Realtime => {}
            crate::world::ProbeMode::Baked => {
                let rel = baked_rel
                    .clone()
                    .unwrap_or_else(|| "— не запечена —".into());
                ui.label(egui::RichText::new(rel).weak());
                if session.probe_cube_bake.is_some() {
                    ui.label("Запекание…");
                } else if ui
                    .button("Запечь в ассет")
                    .on_hover_text(
                        "Захват кубмапы текущей сцены из точки пробы → assets/probes/*.gecube",
                    )
                    .clicked()
                {
                    if let Some(slot) = world.active_reflection_probe_slot(before.id) {
                        let (tx, rx) = std::sync::mpsc::channel();
                        session.probe_cube_bake = Some(crate::editor::session::ProbeCubeBake {
                            node: before.id,
                            slot,
                            tx: Some(tx),
                            rx,
                        });
                    } else {
                        session.add_toast(
                            crate::toast::Kind::Error,
                            "Бейк пробы: нода не в активном списке кадра",
                        );
                    }
                }
            }
            crate::world::ProbeMode::Custom => {
                let mut edit = baked_rel.clone().unwrap_or_default();
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut edit)
                            .hint_text("probes/….gecube")
                            .desired_width(f32::INFINITY),
                    )
                    .changed()
                {
                    baked_rel = (!edit.trim().is_empty()).then(|| edit.trim().to_string());
                    dirty_probe = true;
                }
            }
        }
    });

    let mut tags = before.tags.clone();
    let tags_dirty = tags_edit_section(ui, world, &mut tags);
    if !dirty_name && !dirty_transform && !dirty_probe && !tags_dirty {
        return;
    }
    let mut after = before.clone();
    after.tags = tags;
    if dirty_name {
        after.name = name_edit;
    }
    if dirty_transform {
        let rot_rad = vec3(
            rot_deg.x.to_radians(),
            rot_deg.y.to_radians(),
            rot_deg.z.to_radians(),
        );
        let local = trs(pos, rot_rad, Vec3::ONE);
        after.local = local;
        after.transform = world
            .entity_parent_world_of(after.parent, after.id)
            .map_or(local, |pw| pw * local);
    }
    if dirty_probe {
        after.radius = radius;
        after.blend_distance = blend;
        after.intensity = intensity;
        after.shape = shape;
        after.box_half_extents = box_ext;
        after.box_offset = box_off;
        after.box_projection = box_proj;
        after.importance = importance;
        after.mode = mode;
        after.baked_rel = baked_rel.clone();
    }
    let reload_baked = dirty_probe
        && (mode, &baked_rel) != (before.mode, &before.baked_rel)
        && mode != crate::world::ProbeMode::Realtime;
    let slot = EntitySlot::ReflectionProbe(vi);
    let Some(before_v) = world.get_entity(slot) else {
        return;
    };
    if tags_dirty {
        world.tag_version += 1;
    }
    world.set_entity(slot, EntityValue::ReflectionProbe(after.clone()));
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::ReflectionProbe(after));
    // Свежий custom-путь: догрузить пиксели (baked привязывается из
    // ответа бейка выше) — после записи ноды, загрузчик читает новый rel.
    if reload_baked {
        let _ = world.load_reflection_probe_baked(node_id);
    }
}
