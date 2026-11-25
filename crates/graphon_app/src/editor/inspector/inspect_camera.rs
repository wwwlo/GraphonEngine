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
    });

    let mut tags = before.tags.clone();
    let tags_dirty = tags_edit_section(ui, world, &mut tags);
    // Игровой UI (канвас .gui): правки идут в общий снимок камеры.
    if before.canvas.is_some() {
        let guis = gui_assets_of(world);
        canvas_section_ui(ui, &guis, &mut canvas, &mut dirty_canvas);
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
    let before = v.clone();
    let name = before.name.clone();
    let (mut pos, rot, mut scale) = decompose_trs(before.local);
    let mut rot_deg = vec3(rot.x.to_degrees(), rot.y.to_degrees(), rot.z.to_degrees());
    let mut unbound = before.unbound;
    let mut priority = before.priority;
    let mut blend_radius = before.blend_radius;
    let mut blend_weight = before.blend_weight;
    let mut overrides = before.overrides.clone();
    let mut added_field: Option<String> = None;
    let mut removed_field: Option<String> = None;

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
        "Параметры (оверрайды)",
        |ui| {
            if overrides.is_empty() {
                ui.small("нет — добавьте из выпадающего списка");
            }
            for key in overrides.keys().cloned().collect::<Vec<_>>() {
                let Some(value) = overrides.get_mut(&key) else {
                    continue;
                };
                ui.horizontal(|ui| {
                    ui.label(&key);
                    match value {
                        graphon_render::shader_graph::SgParamValue::Scalar(x) => {
                            dirty_overrides |=
                                ui.add(egui::DragValue::new(x).speed(0.02)).changed();
                        }
                        graphon_render::shader_graph::SgParamValue::Vec3(arr) => {
                            for c in arr.iter_mut() {
                                dirty_overrides |= ui
                                    .add_sized([60.0, 18.0], egui::DragValue::new(c).speed(0.02))
                                    .changed();
                            }
                        }
                        other => {
                            ui.label(format!("{other:?}"));
                        }
                    }
                    if ui
                        .small_button("×")
                        .on_hover_text("Убрать оверрайд")
                        .clicked()
                    {
                        removed_field = Some(key.clone());
                    }
                });
            }
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.label("Добавить:");
                egui::ComboBox::from_id_salt("postvol_add_field")
                    .selected_text("поле…")
                    .show_ui(ui, |ui| {
                        for name in crate::world::post_volume_fields() {
                            if overrides.contains_key(name) {
                                continue;
                            }
                            if ui.selectable_label(false, name).clicked() {
                                let default = if name == crate::world::POST_VOLUME_COLOR_FIELD {
                                    graphon_render::shader_graph::SgParamValue::Vec3([0.0; 3])
                                } else {
                                    graphon_render::shader_graph::SgParamValue::Scalar(0.0)
                                };
                                overrides.insert(name.to_string(), default);
                                added_field = Some(name.to_string());
                            }
                        }
                    });
            });
        },
    );

    if added_field.is_some() || removed_field.is_some() {
        if let Some(key) = removed_field {
            overrides.remove(&key);
        }
        dirty_overrides = true;
    }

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
        after.unbound = unbound;
        after.priority = priority;
        after.blend_radius = blend_radius;
        after.blend_weight = blend_weight;
    }
    if dirty_overrides {
        after.overrides = overrides;
    }
    let slot = EntitySlot::PostVolume(vi);
    let Some(before_v) = world.get_entity(slot) else {
        return;
    };
    if tags_dirty {
        world.tag_version += 1;
    }
    world.set_entity(slot, EntityValue::PostVolume(after.clone()));
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::PostVolume(after));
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
    let Some(v) = world.fog_volume_nodes.get(vi) else {
        return;
    };
    let before = v.clone();
    let name = before.name.clone();
    let (mut pos, rot, _scale) = decompose_trs(before.local);
    let mut rot_deg = vec3(rot.x.to_degrees(), rot.y.to_degrees(), rot.z.to_degrees());
    let mut radius = before.radius;
    let mut tint = srgb_of(Vec3::from_array(before.tint));
    let mut density = before.density;

    let mut dirty_name = false;
    let mut dirty_transform = false;
    let mut dirty_sphere = false;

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

    let mut paste = false;
    section_ui(
        ui,
        "fogvol_transform",
        "Трансформ (центр сферы)",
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

    section_ui(ui, "fogvol_sphere", "Сфера", |ui| {
        dirty_sphere |= ui
            .add(
                egui::DragValue::new(&mut radius)
                    .speed(0.05)
                    .range(0.1..=100.0)
                    .prefix("Радиус, м "),
            )
            .changed();
        ui.horizontal(|ui| {
            ui.label("Цвет");
            if ui.color_edit_button_srgb(&mut tint).changed() {
                dirty_sphere = true;
            }
        });
        dirty_sphere |= ui
            .add(
                egui::DragValue::new(&mut density)
                    .speed(0.005)
                    .range(0.0..=1.0)
                    .prefix("Плотность "),
            )
            .changed();
    });

    let mut tags = before.tags.clone();
    let tags_dirty = tags_edit_section(ui, world, &mut tags);
    if !dirty_name && !dirty_transform && !dirty_sphere && !tags_dirty {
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
    if dirty_sphere {
        after.radius = radius;
        after.tint = lin_of(tint).to_array();
        after.density = density;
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
    session.push_entity_edit(world, slot, before_v, EntityValue::FogVolume(after));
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

    section_ui(ui, "reflprobe_sphere", "Сфера влияния", |ui| {
        dirty_probe |= ui
            .add(
                egui::DragValue::new(&mut radius)
                    .speed(0.05)
                    .range(0.1..=200.0)
                    .prefix("Радиус, м "),
            )
            .changed();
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
    }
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
}
