//! Инспектор «Параметры»: inspect_* по типам сущностей, виджеты
//! drag_f32/drag_vec3, конверсии цвета.
//!
//! (этап R2a: механический вынос из editor.rs без изменения логики)

use super::*;

/// Редактирование отдельных карт .gdm с пикером, DnD, сбросом и превью.
fn decal_material_texture_row_ui(
    ui: &mut egui::Ui,
    _session: &mut EditorSession,
    label: &str,
    slot: &mut Option<crate::scene::GesRef>,
) -> bool {
    use crate::content_browser::AssetKind;
    let mut dirty = false;
    ui.push_id(("decal_texture", label), |ui| {
        ui.horizontal(|ui| {
            ui.label(label);
            let previous = slot.as_ref().map(|ref_| ref_.path.as_str());
            match asset_pick_ui_labeled(
                ui,
                egui::Id::new("decal_texture_pick"),
                &[AssetKind::Texture],
                previous,
                previous.and_then(|path| path.rsplit('/').next()),
            ) {
                PickChange::None => {}
                PickChange::Clear => {
                    *slot = None;
                    dirty = true;
                }
                PickChange::Assign(path) => {
                    if previous != Some(path.as_str()) {
                        *slot = Some(crate::scene::GesRef { uid: 0, path });
                        dirty = true;
                    }
                }
            }
        });
    });
    dirty
}

/// Убираем прежние множители .gdm, прежде чем применять изменённый ассет.
/// Значения пятна остаются исходными, а Tint/Alpha не накапливаются.
fn decal_unapply_material(
    snapshot: &mut graphon_render::snapshot::DecalSnapshot,
    old: &crate::graphon_material::DecalMaterial,
) {
    let mut base = snapshot.color.to_array();
    for (channel, old_tint) in base.iter_mut().zip(old.tint) {
        *channel = if old_tint.abs() > 0.000001 {
            *channel / old_tint
        } else {
            1.0
        };
    }
    snapshot.color = Vec3::from_array(base);
    snapshot.alpha = if old.alpha.abs() > 0.000001 {
        snapshot.alpha / old.alpha
    } else {
        1.0
    };
}

/// Инспектор пустышки (этап 20): имя и трансформ; префаб-связанная —
/// бейдж и revert. Материала нет — рисовать нечего.
pub(crate) fn inspect_group(
    ui: &mut egui::Ui,
    world: &mut World,
    gi: usize,
    session: &mut EditorSession,
) {
    let Some(g) = world.groups.get(gi) else {
        return;
    };
    let before = g.clone();
    let name = before.name.clone();
    let (mut pos, rot, mut scale) = decompose_trs(before.transform);
    let mut rot_deg = vec3(rot.x.to_degrees(), rot.y.to_degrees(), rot.z.to_degrees());

    let mut dirty_name = false;
    let mut dirty_transform = false;
    let mut tags = before.tags.clone();
    let mut dirty_tags = false;
    // Игровой UI (канвас .gui): рабочая копия компонента. Секция видна
    // только когда канвас есть — «＋Canvas»-объект; пустышка без канваса
    // остаётся без секции (UI навешивается объектом или DnD из браузера).
    let mut canvas = before.canvas.clone();
    let mut dirty_canvas = false;
    let mut spline = before.spline.clone();
    let mut dirty_spline = false;
    let mut reflection_plane = before.reflection_plane.clone();
    let mut dirty_plane = false;

    // Сущность префаб-инстанса: бейдж + revert (тот же механизм, что у
    // объектов — слоты обобщены).
    if let Some(link) = world.link_of(world.groups[gi].id) {
        let source = world
            .prefab_instances
            .iter()
            .find(|i| i.instance_id == link.instance_id)
            .map(|i| i.source_path.clone())
            .unwrap_or_default();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("◈ префаб").weak());
            ui.small(&source);
        });
        crate::editor::prefab_overrides::button(ui,world,link.instance_id);
        if ui.button("Вернуть ноду из префаба").clicked() {
            session.revert_entity(world, EntitySlot::Group(gi));
            return;
        }
        ui.separator();
    }

    let mut name_edit = name.clone();
    // Общая секция ноды (как у Unigine): имя, тип, id. Носитель канваса
    // читается как свой тип («Канвас»), а не безликая пустышка.
    dirty_name |= name_edit_ui(ui, &mut name_edit);
    type_id_rows_ui(
        ui,
        if before.reflection_plane.is_some() {
            "Плоскость отражения"
        } else if before.spline.is_some() {
            "Сплайн"
        } else if before.canvas.is_some() {
            "Канвас"
        } else {
            type_label_of(EntitySlot::Group(gi))
        },
        before.id,
    );
    ui.add_space(4.0);

    let mut paste = false;
    section_ui(ui, "grp_transform", "Трансформ", |ui| {
        paste |= transform_clip_menu_ui(ui, session, pos, rot_deg, Some(scale));
        dirty_transform |= drag_vec3_reset(ui, "Позиция", &mut pos, 0.05, Vec3::ZERO);
        dirty_transform |= drag_vec3_reset(ui, "Поворот°", &mut rot_deg, 1.0, Vec3::ZERO);
        dirty_transform |= drag_vec3_reset(ui, "Масштаб", &mut scale, 0.05, Vec3::ONE);
    });
    if paste {
        if let Some(cb) = session.transform_clipboard {
            cb.paste_into(&mut pos, &mut rot_deg, Some(&mut scale));
            dirty_transform = true;
        }
    }

    if let Some(plane) = &mut reflection_plane {
        section_ui(ui, "grp_reflection_plane", "Планарное отражение", |ui| {
            dirty_plane |= ui.checkbox(&mut plane.enabled, "Захват включён").changed();
            dirty_plane |= ui.checkbox(&mut plane.bounded, "Ограничить область").changed();
            if plane.bounded {
                ui.weak("Размер: 1 × 1 м при единичном масштабе. Меняйте масштаб X и Z в трансформе.");
            }
            ui.horizontal_wrapped(|ui| {
                ui.label("Масштаб захвата");
                dirty_plane |= ui.add(egui::DragValue::new(&mut plane.scale)
                    .range(0.25..=1.0).speed(0.01)).changed();
            });
            dirty_plane |= ui.checkbox(&mut plane.shadows, "Тени в отражении").changed();
            ui.weak("Поверхность лежит в локальной плоскости XZ. Нормаль направлена вдоль +Y.");
        });
    }
    node_script_section_ui(ui, world, session, EntitySlot::Group(gi));
    deformable_section_ui(ui, world, session, before.id);
    if before.canvas.is_some() {
        canvas_section_ui(ui, world, &mut canvas, &mut dirty_canvas);
    }
    if reflection_plane.is_none() && spline.is_none()
        && ui
            .button("＋ Добавить компонент «Сплайн»")
            .on_hover_text("Преобразовать пустышку в scene-level spline, сохранив hierarchy")
            .clicked()
    {
        spline = Some(crate::scene::SceneSpline::default());
        dirty_spline = true;
    }

    let mut remove_spline = false;
    if let Some(component) = spline.as_mut() {
        section_ui(ui, "grp_spline", "Сплайн", |ui| {
            dirty_spline |= spline_component_ui(ui, component, before.transform);
            ui.separator();
            if ui
                .button("Удалить компонент сплайна")
                .on_hover_text("Группа и её дочерние сущности сохранятся")
                .clicked()
            {
                remove_spline = true;
            }
        });
    }
    if remove_spline {
        spline = None;
        dirty_spline = true;
    }
    dirty_tags = tags_edit_section(ui, world, &mut tags);

    if !dirty_name && !dirty_transform && !dirty_tags && !dirty_canvas && !dirty_spline && !dirty_plane {
        return;
    }
    let mut after = before.clone();
    if dirty_plane { after.reflection_plane = reflection_plane; }
    if dirty_name {
        after.name = name_edit;
    }
    if dirty_tags {
        after.tags = tags;
    }
    if dirty_canvas {
        after.canvas = canvas;
    }
    if dirty_spline {
        after.spline = spline;
    }
    if dirty_transform {
        let rot_rad = vec3(
            rot_deg.x.to_radians(),
            rot_deg.y.to_radians(),
            rot_deg.z.to_radians(),
        );
        // Мировой трансформ → локаль родителя (дети едут вместе).
        let m = trs(pos, rot_rad, scale);
        after.local = match world_transform_of_parent(world, before.parent) {
            Some(pw) => pw.inverse() * m,
            None => m,
        };
    }
    let slot = EntitySlot::Group(gi);
    let Some(before_v) = world.get_entity(slot) else {
        return;
    };
    if after.tags != before.tags {
        world.tag_version += 1;
    }
    world.set_entity(slot, EntityValue::Group(after.clone()));
    world.recompute_hierarchy();
    world.touch();
    if dirty_canvas {
        // Состав канвасов сцены изменился — единый рантайм UI пересобирается
        // целиком (world/ui.rs rebuild_ui: глобальный + канвасы сущностей).
        world.rebuild_ui();
    }
    session.push_entity_edit(world, slot, before_v, EntityValue::Group(after));
}

// === этап R10: механический вынос из inspector.rs без изменения логики ===
mod camera_post;
#[cfg(test)]
mod camera_post_tests;
mod deformable;
mod gameplay;
pub(crate) use gameplay::gameplay_value_row;
mod inspect_camera;
mod inspect_particles;
mod inspect_world;
mod local_post_assets;
mod local_post_profile;
mod material_pass_advanced;
mod object;
mod components;
pub(crate) mod audio_source;
mod object_material;
mod script_section;
mod shader_rows_cache;
mod surface_rows_cache;
mod virtual_rows;
mod time_of_day_ui;
mod weather_ui;
pub(crate) use shader_rows_cache::ShaderRowsCache;
pub(crate) use surface_rows_cache::SurfaceRowsCache;
mod spline;
#[cfg(test)]
mod tests;
mod vehicle;
mod widgets;

pub(crate) use deformable::*;

pub(crate) use inspect_camera::*;
pub(crate) use inspect_particles::*;
pub(crate) use inspect_world::*;
pub(crate) use object::*;
pub(crate) use object_material::*;
pub(crate) use script_section::*;
pub(crate) use spline::*;
pub(crate) use vehicle::*;
pub(crate) use widgets::*;

/// радиус через слот; полный список правок — панель «Освещение».
pub(crate) fn inspect_light(
    ui: &mut egui::Ui,
    world: &mut World,
    li: usize,
    session: &mut EditorSession,
) {
    let Some(light) = world.lights.get(li) else {
        return;
    };
    if prefab_badge_ui(ui, world, session, light.id, EntitySlot::Light(li)) {
        return;
    }
    let before = world.lights[li].clone();
    // Рабочая копия: строки light_rows правят её, apply забирает целиком.
    let mut work = before.clone();
    let mut name_edit = before.name.clone();

    let mut dirty = name_edit_ui(ui, &mut name_edit);
    type_id_rows_ui(ui, type_label_of(EntitySlot::Light(li)), before.id);
    ui.add_space(4.0);
    section_ui(ui, "light_settings", "Свет", |ui| {
        dirty |= light_rows(ui, &mut work);
        ui.add_space(4.0);
        ui.small("узел «Иерархии»: перетаскивание на объект — свет едет с ним");
    });

    node_script_section_ui(ui, world, session, EntitySlot::Light(li));
    dirty |= tags_edit_section(ui, world, &mut work.tags);

    if !dirty {
        return;
    }
    let mut after = work;
    after.name = name_edit;
    let slot = EntitySlot::Light(li);
    let Some(before_v) = world.get_entity(slot) else {
        return;
    };
    if after.tags != before.tags {
        world.tag_version += 1;
    }
    world.set_entity(slot, EntityValue::Light(after.clone()));
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::Light(after));
}

/// Инспектор эмиттера звука (этап 26, PM4 — полное покрытие): буфер,
/// позиция, голос (громкость/питч/луп), слышимость (затухание/дальность),
/// эффекты (реверб/эхо/окклюзия). Привязанный эмиттер позицию наследует;
/// смена буфера — панель «Звук».
pub(crate) fn inspect_emitter(
    ui: &mut egui::Ui,
    world: &mut World,
    ei: usize,
    session: &mut EditorSession,
) {
    let Some(em) = world.emitters.get(ei) else {
        return;
    };
    if prefab_badge_ui(ui, world, session, em.id, EntitySlot::Emitter(ei)) {
        return;
    }
    let before = world.emitters[ei].clone();
    let mut name_edit = before.name.clone();
    // 39: правится ЛОКАЛЬНАЯ поза (полный родитель; у корней = мировой).
    let mut pos = before.local.w_axis.truncate();
    let mut buffer = before.buffer.clone();
    let mut bus = before.bus.clone();
    let mut gain = before.gain;
    let mut pitch = before.pitch;
    let mut looping = before.looping;
    let mut reference = before.reference_distance;
    let mut max_dist = before.max_distance;
    let mut reverb = before.send_reverb;
    let mut echo = before.send_echo;
    let mut occlusion = before.occlusion;
    let mut source = before.source;
    let mut tags = before.tags.clone();

    let mut dirty = name_edit_ui(ui, &mut name_edit);
    type_id_rows_ui(ui, type_label_of(EntitySlot::Emitter(ei)), before.id);
    ui.add_space(4.0);
    section_ui(ui, "emitter_sound", "Звук", |ui| {
        dirty |= ui.checkbox(&mut source.enabled, "Источник включён").changed();
        ui.horizontal_wrapped(|ui| {
            ui.label("Режим");
            let previous = source.spatial;
            dirty |= ui.selectable_value(&mut source.spatial, false, "2D").changed();
            dirty |= ui.selectable_value(&mut source.spatial, true, "3D").changed();
            if !previous && source.spatial { source.spatialize_stereo = true; }
        });
        dirty |= ui.checkbox(&mut source.play_on_awake, "Играть при запуске").changed();
        dirty |= ui.checkbox(&mut source.editor_autoplay, "Автовоспроизведение в редакторе").changed();
        if source.spatial {
            dirty |= ui.checkbox(&mut source.spatialize_stereo, "Позиционировать стереоклип в 3D").changed();
        }
        // Буфер (39): дропдаун по библиотеке звука — окна «Звук» больше
        // нет, смена переехала сюда (до этого буфер правился только .ges).
        let keys: Vec<String> = (0..world.audio_buffers.len())
            .map(|i| world.audio_buffers.asset(i).name.clone())
            .collect();
        egui::ComboBox::from_id_salt(("emitter_buffer", ei))
            .selected_text(&before.buffer)
            .show_ui(ui, |ui| {
                for k in &keys {
                    ui.selectable_value(&mut buffer, k.clone(), k);
                }
            });
        if buffer != before.buffer {
            dirty = true;
        }
        // Превью и сведения буфера (37c): тот же канал toggle, что клик
        // по тайлу браузера — повторный клик гасит.
        ui.horizontal(|ui| {
            crate::content_browser::reveal_button(
                ui,
                buffer.strip_prefix("assets/").unwrap_or(&buffer),
            );
            if ui.small_button("▶ Превью").clicked() {
                session.browser.request_sound_preview(&buffer);
            }
            ui.small("(повторно — стоп)");
        });
        if let Some(idx) = world.audio_buffers.id_of(&buffer) {
            let a = world.audio_buffers.asset(idx);
            let kind = if a.channels >= 2 && source.spatial && source.spatialize_stereo {
                "стерео → моно для 3D"
            } else if a.channels >= 2 {
                "стерео — без 3D-панорамы"
            } else {
                "моно"
            };
            ui.small(format!(
                "{:.2} с · {} Гц · {}",
                a.duration_secs(),
                a.freq,
                kind
            ));
        }
        if let Some(host) = attach_host_name(world, before.parent) {
            ui.small(format!("привязан к «{host}» — позиция локальная"));
        }
        // Шина микшера (project.gproj): «Мастер» = пустое имя. Имени нет
        // в списке (переименована/удалена) — показывается как есть, громкость
        // даст фолбэк 1.0.
        ui.horizontal(|ui| {
            ui.label("Шина");
            let mut bus_picked = false;
            egui::ComboBox::from_id_salt(("emitter_bus", ei))
                .selected_text(if bus.is_empty() {
                    "Мастер".to_string()
                } else {
                    bus.clone()
                })
                .width(140.0)
                .show_ui(ui, |ui| {
                    // changed() кнопки комбобокса при выборе пункта не
                    // выставляется — ловим на selectable_value.
                    bus_picked |= ui
                        .selectable_value(&mut bus, String::new(), "Мастер")
                        .changed();
                    for b in &world.project.audio.buses {
                        bus_picked |= ui
                            .selectable_value(&mut bus, b.name.clone(), &b.name)
                            .changed();
                    }
                });
            if bus_picked {
                dirty = true;
            }
        });
        dirty |= drag_vec3(ui, "Позиция", &mut pos, 0.05);
        ui.label("Голос");
        dirty |= drag_f32(ui, "Громкость", &mut gain, 0.02);
        dirty |= drag_f32(ui, "Питч", &mut pitch, 0.02);
        dirty |= ui.checkbox(&mut looping, "Зациклен").changed();
        ui.add_space(4.0);
        ui.label("Слышимость");
        dirty |= drag_f32(ui, "Начало затухания", &mut reference, 0.1);
        dirty |= drag_f32(ui, "Дальность", &mut max_dist, 0.1);
        ui.label("Эффекты");
        dirty |= ui
            .add(egui::Slider::new(&mut reverb, 0.0..=1.0).text("Реверб"))
            .changed();
        dirty |= ui
            .add(egui::Slider::new(&mut echo, 0.0..=1.0).text("Эхо"))
            .changed();
        dirty |= ui
            .add(egui::Slider::new(&mut occlusion, 0.0..=1.0).text("Окклюзия"))
            .changed();
    });
    dirty |= tags_edit_section(ui, world, &mut tags);

    if !dirty {
        return;
    }
    let mut after = before.clone();
    after.name = name_edit;
    after.tags = tags;
    after.buffer = buffer;
    after.bus = bus;
    after.source = source;
    after.local.w_axis = pos.extend(1.0);
    if !source.enabled { world.audio_source_transport.remove(&before.id); }
    after.gain = gain;
    after.pitch = pitch;
    after.looping = looping;
    after.reference_distance = reference;
    after.max_distance = clamp_audio_distances(reference, max_dist);
    after.send_reverb = reverb;
    after.send_echo = echo;
    after.occlusion = occlusion;
    let slot = EntitySlot::Emitter(ei);
    let Some(before_v) = world.get_entity(slot) else {
        return;
    };
    if after.tags != before.tags {
        world.tag_version += 1;
    }
    world.set_entity(slot, EntityValue::Emitter(after.clone()));
    world.recompute_hierarchy();
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::Emitter(after));
}

/// Дистанции слышимости звука: дальность полной тишины не бывает раньше
/// начала затухания (PM4).
pub(crate) fn clamp_audio_distances(reference: f32, max: f32) -> f32 {
    max.max(reference)
}

/// Инспектор декали (этап 26, PM4: + поворот): позиция/поворот/масштаб
/// пятна (со сбросами ⟳), цвет/непрозрачность/шероховатость.
pub(crate) fn inspect_decal(
    ui: &mut egui::Ui,
    world: &mut World,
    di: usize,
    session: &mut EditorSession,
) {
    let Some(_) = world.decals.get(di) else {
        return;
    };
    if prefab_badge_ui(
        ui,
        world,
        session,
        world.decals[di].id,
        EntitySlot::Decal(di),
    ) {
        return;
    }
    let before = world.decals[di].clone();
    // 39: правится ЛОКАЛЬНЫЙ трансформ пятна (полный родитель).
    let (mut pos, rot, mut scale) = decompose_trs(before.local);
    let mut rot_deg = vec3(rot.x.to_degrees(), rot.y.to_degrees(), rot.z.to_degrees());
    let mut color = srgb_of(before.snapshot.color);
    let mut alpha = before.snapshot.alpha;
    let mut roughness = before.snapshot.roughness;
    let mut tags = before.tags.clone();

    // Общая секция: у декали нет имени — только тип и id.
    type_id_rows_ui(ui, type_label_of(EntitySlot::Decal(di)), before.id);
    ui.add_space(4.0);

    // Материал декали (.gdm, 50b): назначение резолвит слои в снапшот;
    // цвет декали при назначении сбрасывается в белый (материал задаёт
    // базу, «Цвет» ниже — множитель-тинт).
    let mut mat_pick: Option<Option<crate::scene::GesRef>> = None;
    // Правка параметров .gdm (50c): поля ассета через файл (паттерн .gmat —
    // правка из UI пишет ассет); перезолв снапшота — в хвосте.
    let mut gdm_edit: Option<(
        crate::graphon_material::DecalMaterial,
        crate::graphon_material::DecalMaterial,
        bool,
    )> = None;
    section_ui(ui, "decal_material", "Материал", |ui| {
        let (change, _) = material_ref_pick_ui(
            ui,
            egui::Id::new(("decal_material", before.id)),
            &[crate::content_browser::AssetKind::DecalMaterial],
            &world.assets,
            before.material.as_ref(),
            |s| crate::sg_blackboard::clip_middle(s, 22),
        );
        match change {
            PickChange::None => {}
            PickChange::Clear => mat_pick = Some(None),
            PickChange::Assign(rel) => {
                mat_pick = Some(Some(crate::scene::GesRef {
                    uid: world.assets.uid_of(&rel).unwrap_or(0),
                    path: rel,
                }));
            }
        }
        // Параметры назначенного .gdm: файл читается на показ, правка
        // пишется в хвосте (undo на ассет не заводим — как у .gmat).
        if let Some(gesref) = &before.material {
            let path = std::path::Path::new(crate::content_browser::ROOT).join(&gesref.path);
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Ok(mut mat) = crate::graphon_material::DecalMaterial::from_gdm_str(&text) {
                    let original = mat.clone();
                    let mut edited = false;
                    ui.label("Decal Shader Graph");
                    let (change, _) = material_ref_pick_ui(
                        ui,
                        egui::Id::new(("decal_graph", before.id)),
                        &[crate::content_browser::AssetKind::ShaderGraph],
                        &world.assets,
                        mat.shader.as_ref(),
                        |s| s.rsplit('/').next().unwrap_or(s).to_owned(),
                    );
                    match change {
                        PickChange::None => {}
                        PickChange::Clear => {
                            mat.shader = None;
                            mat.sg_params.clear();
                            edited = true;
                        }
                        PickChange::Assign(rel) => match world.load_shader_graph(&rel) {
                            Ok(uid)
                                if world.shader_kind_of(uid)
                                    == Some(graphon_render::SgKind::Decal) =>
                            {
                                if mat
                                    .shader
                                    .as_ref()
                                    .is_none_or(|r| world.shader_uid_of(&r.path) != Some(uid))
                                {
                                    mat.sg_params.clear();
                                }
                                mat.shader = Some(crate::scene::GesRef { uid, path: rel });
                                edited = true;
                            }
                            Ok(_) => log::warn!("Decal material requires a Decal Shader Graph"),
                            Err(e) => log::warn!("Decal graph: {e}"),
                        },
                    }
                    if let Some(graph) = mat
                        .shader
                        .as_ref()
                        .and_then(|r| {
                            let key = crate::scene::asset_key(&world.assets, r);
                            world.shader_uid_of(&key)
                        })
                        .and_then(|uid| world.shader_graphs.get(&uid))
                    {
                        edited |= decal_param_rows_ui(
                            ui,
                            before.id,
                            &graph.params,
                            &mut mat.sg_params,
                            world,
                        );
                    }
                    ui.separator();
                    ui.label(egui::RichText::new("Текстуры ассета").strong());
                    edited |= decal_material_texture_row_ui(ui, session, "Albedo", &mut mat.albedo);
                    edited |= decal_material_texture_row_ui(ui, session, "Normal", &mut mat.normal);
                    edited |= decal_material_texture_row_ui(
                        ui,
                        session,
                        "Metallic / Roughness",
                        &mut mat.mr,
                    );
                    ui.horizontal(|ui| {
                        ui.label("Tint");
                        let mut tint_srgb = srgb_of(Vec3::from_array(mat.tint));
                        if ui.color_edit_button_srgb(&mut tint_srgb).changed() {
                            mat.tint = lin_of(tint_srgb).to_array();
                            edited = true;
                        }
                    });
                    edited |= drag_f32(ui, "Alpha ассета", &mut mat.alpha, 0.01);
                    mat.alpha = mat.alpha.clamp(0.0, 1.0);
                    edited |= drag_f32(ui, "Шероховатость ассета", &mut mat.roughness, 0.02);
                    edited |= drag_f32(ui, "Металл ассета", &mut mat.metal, 0.02);
                    ui.horizontal(|ui| {
                        edited |= ui.checkbox(&mut mat.blend_albedo, "альбедо").changed();
                        edited |= ui.checkbox(&mut mat.blend_normal, "нормали").changed();
                    });
                    ui.horizontal(|ui| {
                        edited |= ui
                            .checkbox(&mut mat.blend_roughness, "шершавость")
                            .changed();
                        edited |= ui.checkbox(&mut mat.blend_metal, "металл").changed();
                    });
                    if edited {
                        // Parameter-only edits must not multiply the stored tint/alpha again.
                        let mut fixed = mat.clone();
                        fixed.sg_params = original.sg_params.clone();
                        let fixed_changed = fixed != original;
                        gdm_edit = Some((mat, original, fixed_changed));
                    }
                }
            }
        }
    });

    let mut dirty = false;
    section_ui(ui, "decal_spot", "Пятно", |ui| {
        dirty |= drag_vec3_reset(ui, "Позиция", &mut pos, 0.05, Vec3::ZERO);
        dirty |= drag_vec3_reset(ui, "Поворот°", &mut rot_deg, 1.0, Vec3::ZERO);
        dirty |= drag_vec3_reset(ui, "Диаметр", &mut scale, 0.05, Vec3::ONE);
        ui.horizontal(|ui| {
            ui.label("Цвет");
            dirty |= ui.color_edit_button_srgb(&mut color).changed();
        });
        dirty |= drag_f32(ui, "Плотность", &mut alpha, 0.02);
        dirty |= drag_f32(ui, "Шероховатость", &mut roughness, 0.02);
    });

    let tags_dirty = tags_edit_section(ui, world, &mut tags);
    dirty |= tags_dirty;
    if !dirty && mat_pick.is_none() && gdm_edit.is_none() {
        return;
    }
    let mut after = before;
    after.tags = tags;
    let rot_rad = vec3(
        rot_deg.x.to_radians(),
        rot_deg.y.to_radians(),
        rot_deg.z.to_radians(),
    );
    after.local = trs(pos, rot_rad, scale);
    if let Some(mat_pick_inner) = mat_pick {
        // Смена материала: цвет → белый множитель, слои/флаги — из .gdm;
        // ошибка резолва — пятно остаётся прежним, ссылка сохраняется.
        after.material = mat_pick_inner.clone();
        after.snapshot.shader = 0;
        after.snapshot.sg_identity_hash = 0;
        after.snapshot.sg_params_key = 0;
        if let Some(gesref) = mat_pick_inner {
            after.snapshot.color = Vec3::ONE;
            if let Err(e) = world.resolve_decal_material(&mut after.snapshot, &gesref) {
                log::warn!("декаль {}: материал «{}»: {e}", after.id, gesref.path);
            }
        }
    } else if let Some((mat, previous_mat, fixed_changed)) = gdm_edit {
        // Правка .gdm: файл + перезагрузка ассета + перезолв снапшота.
        if let Some(gesref) = after.material.clone() {
            let path = std::path::Path::new(crate::content_browser::ROOT).join(&gesref.path);
            if let Ok(text) = mat.to_gdm_string() {
                if let Err(e) = std::fs::write(&path, text) {
                    log::warn!("материал «{}»: запись: {e}", gesref.path);
                }
            } else {
                log::warn!("материал «{}»: не согласуется", gesref.path);
            }
            if let Err(e) = world.load_decal_material(&gesref.path) {
                log::warn!("материал «{}»: {e}", gesref.path);
            }
            session.refs_dirty = true;
            if fixed_changed {
                decal_unapply_material(&mut after.snapshot, &previous_mat);
                if let Err(e) = world.resolve_decal_material(&mut after.snapshot, &gesref) {
                    log::warn!("материал «{}»: {e}", gesref.path);
                }
                // Общий .gdm должен обновлять все остальные декали, а не только выделенную.
                let related: Vec<_> = world
                    .decals
                    .iter()
                    .enumerate()
                    .filter(|(index, decal)| {
                        *index != di
                            && decal
                                .material
                                .as_ref()
                                .is_some_and(|r| r.path == gesref.path)
                    })
                    .map(|(index, _)| index)
                    .collect();
                for index in related {
                    let mut snapshot = world.decals[index].snapshot.clone();
                    decal_unapply_material(&mut snapshot, &previous_mat);
                    match world.resolve_decal_material(&mut snapshot, &gesref) {
                        Ok(()) => world.decals[index].snapshot = snapshot,
                        Err(e) => log::warn!(
                            "декаль {}: материал «{}»: {e}",
                            world.decals[index].id,
                            gesref.path
                        ),
                    }
                }
            }
        }
    } else {
        after.snapshot.color = lin_of(color);
        after.snapshot.alpha = alpha;
        after.snapshot.roughness = roughness;
    }
    let slot = EntitySlot::Decal(di);
    let Some(before_v) = world.get_entity(slot) else {
        return;
    };
    if tags_dirty {
        world.tag_version += 1;
    }
    world.set_entity(slot, EntityValue::Decal(after.clone()));
    world.recompute_hierarchy();
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::Decal(after));
}

/// Material parameter rows use the same editors as .gmat. Reset removes the
/// override, so subsequent changes to the graph default remain live.
pub(crate) fn decal_param_rows_ui(
    ui: &mut egui::Ui,
    id: u64,
    params: &[graphon_render::shader_graph::SgParam],
    overrides: &mut std::collections::BTreeMap<String, graphon_render::shader_graph::SgParamValue>,
    world: &World,
) -> bool {
    use graphon_render::shader_graph::SgParamValue;
    let mut changed = false;
    if !params.iter().any(|p| p.exposed) {
        return false;
    }
    ui.label(egui::RichText::new("Параметры графа").strong());
    ui.push_id(("decal_params", id), |ui| {
        for p in params.iter().filter(|p| p.exposed) {
            if p.count.is_some() {
                changed |= array_override_rows_ui(ui, p, overrides);
                continue;
            }
            let mut value = overrides
                .get(&p.name)
                .filter(|v| v.ty() == p.default.ty())
                .cloned()
                .unwrap_or_else(|| p.default.clone());
            let overridden = overrides.contains_key(&p.name);
            let mut edit = false;
            let mut reset = false;
            ui.horizontal_wrapped(|ui| {
                ui.label(&p.name)
                    .on_hover_text(p.desc.as_deref().unwrap_or(if p.is_static {
                        "Статический параметр: меняет вариант шейдера"
                    } else {
                        "Значение материала; без переопределения используется граф"
                    }));
                edit |= crate::sg_blackboard::param_value_ui(
                    ui,
                    ui.id().with(&p.name),
                    &mut value,
                    Some(world),
                    p.range,
                    false,
                    p.options.as_deref(),
                    true,
                );
                if overridden && ui.small_button("сброс").clicked() {
                    reset = true;
                }
            });
            if let SgParamValue::Texture(t) = &mut value {
                edit |= crate::sg_blackboard::texture_transform_ui(
                    ui,
                    ui.id().with((&p.name, "transform")),
                    t,
                );
            }
            if reset {
                overrides.remove(&p.name);
                changed = true;
            } else if edit {
                overrides.insert(p.name.clone(), value);
                changed = true;
            }
        }
    });
    changed
}
