//! Инспектор «Параметры»: inspect_* по типам сущностей, виджеты
//! drag_f32/drag_vec3, конверсии цвета.
//!
//! (этап R2a: механический вынос из editor.rs без изменения логики)

use super::*;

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
        if ui.button("Вернуть ноду из префаба").clicked() {
            session.revert_entity(world, EntitySlot::Group(gi));
            return;
        }
        ui.separator();
    }

    let mut name_edit = name.clone();
    // Общая секция ноды (как у Unigine): имя, тип, id.
    dirty_name |= name_edit_ui(ui, &mut name_edit);
    type_id_rows_ui(ui, type_label_of(EntitySlot::Group(gi)), before.id);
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

    node_script_section_ui(ui, world, session, EntitySlot::Group(gi));

    if !dirty_name && !dirty_transform {
        return;
    }
    let mut after = before.clone();
    if dirty_name {
        after.name = name_edit;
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
    world.set_entity(slot, EntityValue::Group(after.clone()));
    world.recompute_hierarchy();
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::Group(after));
}

/// Секция «Скрипт» огня/пустышки: статус, «Снять», «Граф…» — как у камер
/// (35b). Назначение — DnD .geb из браузера на выделенную сущность;
/// правки применяются немедленно через entity-слот (undo — снимок узла).
fn node_script_section_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    slot: EntitySlot,
) {
    let uid = match slot {
        EntitySlot::Light(i) => world.lights.get(i).and_then(|l| l.behavior_graph),
        EntitySlot::Group(i) => world.groups.get(i).and_then(|g| g.behavior_graph),
        _ => None,
    };
    let mut clear = false;
    section_ui(ui, "node_script", "Скрипт", |ui| match uid {
        None => {
            ui.label("нет (DnD .geb из браузера)");
        }
        Some(uid) => {
            let path = world
                .assets
                .path_of(uid)
                .unwrap_or("<не в реестре>")
                .to_string();
            ui.label(path);
            if ui.small_button("Снять").clicked() {
                clear = true;
            }
            if ui.small_button("Граф…").clicked() {
                if let Some(rel) = world.behavior_graph_paths.get(&uid).cloned() {
                    session.behavior_editing = Some(rel);
                    session.behavior_editor_open = true;
                }
            }
        }
    });
    if !clear {
        return;
    }
    let before_v = world.get_entity(slot);
    match slot {
        EntitySlot::Light(i) => {
            if let Some(l) = world.lights.get_mut(i) {
                l.behavior_graph = None;
            }
        }
        EntitySlot::Group(i) => {
            if let Some(g) = world.groups.get_mut(i) {
                g.behavior_graph = None;
            }
        }
        _ => {}
    }
    world.touch();
    if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
        session.push_entity_edit(world, slot, b, a);
    }
}

/// Инспектор точечного света (этап 26): имя/позиция/цвет/интенсивность/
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

    if !dirty {
        return;
    }
    let mut after = work;
    after.name = name_edit;
    let slot = EntitySlot::Light(li);
    let Some(before_v) = world.get_entity(slot) else {
        return;
    };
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

    let mut dirty = name_edit_ui(ui, &mut name_edit);
    type_id_rows_ui(ui, type_label_of(EntitySlot::Emitter(ei)), before.id);
    ui.add_space(4.0);
    section_ui(ui, "emitter_sound", "Звук", |ui| {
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
            if ui.small_button("▶ Превью").clicked() {
                session.browser.request_sound_preview(&buffer);
            }
            ui.small("(повторно — стоп)");
        });
        if let Some(idx) = world.audio_buffers.id_of(&buffer) {
            let a = world.audio_buffers.asset(idx);
            let kind = if a.channels >= 2 {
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
                    bus_picked |= ui.selectable_value(&mut bus, String::new(), "Мастер").changed();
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

    if !dirty {
        return;
    }
    let mut after = before.clone();
    after.name = name_edit;
    after.buffer = buffer;
    after.bus = bus;
    after.local = Mat4::from_translation(pos);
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

/// Инспектор партикл-системы (этап 26): имя и позиция; поведение системы
/// правится в панели «Частицы» (Ctrl+P).
pub(crate) fn inspect_particles(
    ui: &mut egui::Ui,
    world: &mut World,
    pi: usize,
    session: &mut EditorSession,
) {
    let Some(node) = world.particles.get(pi) else {
        return;
    };
    if prefab_badge_ui(ui, world, session, node.id, EntitySlot::Particles(pi)) {
        return;
    }
    let before = world.particles[pi].clone();
    let mut name_edit = before.name.clone();
    // 39: правится ЛОКАЛЬНАЯ поза (полный родитель; у корней = мировой).
    let mut pos = before.local.w_axis.truncate();

    let mut dirty = name_edit_ui(ui, &mut name_edit);
    type_id_rows_ui(ui, type_label_of(EntitySlot::Particles(pi)), before.id);
    ui.add_space(4.0);
    section_ui(ui, "particles_pos", "Позиция", |ui| {
        if let Some(host) = attach_host_name(world, before.parent) {
            ui.small(format!("привязана к «{host}» — позиция локальная"));
        }
        dirty |= drag_vec3(ui, "Позиция", &mut pos, 0.05);
    });
    ui.small("редактор системы — панель «Частицы» (Ctrl+P)");

    if !dirty {
        return;
    }
    let mut after = before.clone();
    after.name = name_edit;
    after.local = Mat4::from_translation(pos);
    let slot = EntitySlot::Particles(pi);
    let Some(before_v) = world.get_entity(slot) else {
        return;
    };
    world.set_entity(slot, EntityValue::Particles(after.clone()));
    world.recompute_hierarchy();
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::Particles(after));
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

    // Общая секция: у декали нет имени — только тип и id.
    type_id_rows_ui(ui, type_label_of(EntitySlot::Decal(di)), before.id);
    ui.add_space(4.0);

    // Материал декали (.gdm, 50b): назначение резолвит слои в снапшот;
    // цвет декали при назначении сбрасывается в белый (материал задаёт
    // базу, «Цвет» ниже — множитель-тинт).
    let mut mat_pick: Option<Option<crate::scene::GesRef>> = None;
    // Правка параметров .gdm (50c): поля ассета через файл (паттерн .gmat —
    // правка из UI пишет ассет); перезолв снапшота — в хвосте.
    let mut gdm_edit: Option<crate::graphon_material::DecalMaterial> = None;
    section_ui(ui, "decal_material", "Материал", |ui| {
        let current = before.material.as_ref().map(|g| g.path.clone());
        let change = asset_pick_ui(
            ui,
            egui::Id::new(("decal_material", before.id)),
            &[crate::content_browser::AssetKind::DecalMaterial],
            current.as_deref(),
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
                    let mut edited = false;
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
                        gdm_edit = Some(mat);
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

    if !dirty && mat_pick.is_none() && gdm_edit.is_none() {
        return;
    }
    let mut after = before;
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
        if let Some(gesref) = mat_pick_inner {
            after.snapshot.color = Vec3::ONE;
            if let Err(e) = world.resolve_decal_material(&mut after.snapshot, &gesref) {
                log::warn!("декаль {}: материал «{}»: {e}", after.id, gesref.path);
            }
        }
    } else if let Some(mat) = gdm_edit {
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
            if let Err(e) = world.resolve_decal_material(&mut after.snapshot, &gesref) {
                log::warn!("материал «{}»: {e}", gesref.path);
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
    world.set_entity(slot, EntityValue::Decal(after.clone()));
    world.recompute_hierarchy();
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::Decal(after));
}

/// Инспектор узла «Мир» (этап 39): глобальные настройки сцены — солнце,
/// заполняющий свет, звук (мастер/доплер/реверб/эхо). Код переехал из
/// удалённых окон «Освещение»/«Звук» (World Settings как в UE / нода
/// World в Unigine): один якорь «Мир» в «Иерархии» вместо двух окон.
pub(crate) fn inspect_world(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    type_id_rows_ui(ui, "Мир", 0);
    ui.add_space(4.0);
    // Солнце: undo со слиянием цепочки ползунков (этап 8).
    section_ui(ui, "world_sun", "Освещение", |ui| {
        let sun_before = world.sun;
        let (mut az, mut el) = sun_angles(world.sun.dir_to_light);
        let mut sun_color = srgb_of(world.sun.color);
        let mut sun_dirty = drag_f32(ui, "Азимут°", &mut az, 0.5);
        sun_dirty |= drag_f32(ui, "Высота°", &mut el, 0.5);
        sun_dirty |= drag_f32(ui, "Интенсивность", &mut world.sun.intensity, 0.1);
        sun_dirty |= drag_f32(ui, "Размер источника", &mut world.sun.sun_size, 0.005);
        world.sun.sun_size = world.sun.sun_size.clamp(0.0, 1.0);
        ui.horizontal(|ui| {
            ui.label("Цвет");
            if ui.color_edit_button_srgb(&mut sun_color).changed() {
                sun_dirty = true;
            }
        });
        if sun_dirty {
            world.sun.dir_to_light = sun_dir_from_angles(az, el);
            world.sun.color = lin_of(sun_color);
            world.touch();
            session.push_sun(sun_before, world.sun);
        }
    });
    // Небо (sky-пасс): источник — процедурное / HDRI .exr / шейдер-граф
    // .gsg. Декод .exr синхронный (~0.7 c для 4k) — редкое действие, ок в
    // UI-потоке. Правки напрямую, без undo/touch: extract неба безусловен
    // каждый кадр (как туман/экспозиция в главном окне).
    section_ui(ui, "world_sky", "Небо", |ui| {
        use crate::world::SkyMode;
        ui.horizontal(|ui| {
            ui.label("Источник:");
            let mut mode = world.sky_mode;
            egui::ComboBox::from_id_salt("sky_mode_pick")
                .selected_text(match mode {
                    SkyMode::Procedural => "процедурное",
                    SkyMode::Hdri => "HDRI",
                    SkyMode::Graph => "шейдер-граф",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut mode, SkyMode::Procedural, "процедурное");
                    ui.selectable_value(&mut mode, SkyMode::Hdri, "HDRI");
                    ui.selectable_value(&mut mode, SkyMode::Graph, "шейдер-граф");
                });
            world.sky_mode = mode;
        });
        match world.sky_mode {
            SkyMode::Procedural => {
                ui.small("Градиент + диск солнца (sky_radiance).");
            }
            SkyMode::Hdri => {
                ui.horizontal(|ui| {
                    ui.label("Файл:");
                    let current = world
                        .sky_env
                        .as_ref()
                        .map(|s| s.rel.clone())
                        .unwrap_or_default();
                    let mut picked = current.clone();
                    egui::ComboBox::from_id_salt("sky_env_pick")
                        .selected_text(if current.is_empty() {
                            "не выбрано".to_string()
                        } else {
                            current.clone()
                        })
                        .show_ui(ui, |ui| {
                            let mut exrs: Vec<String> = world
                                .asset_db
                                .by_rel
                                .keys()
                                .filter(|r| {
                                    let l = r.to_ascii_lowercase();
                                    l.ends_with(".exr") || l.ends_with(".hdr")
                                })
                                .cloned()
                                .collect();
                            exrs.sort();
                            for rel in exrs {
                                ui.selectable_value(&mut picked, rel.clone(), rel);
                            }
                        });
                    // База ассетов может отстать от диска (вотчер не поднялся,
                    // редактор из другого каталога) — явный рескан.
                    if ui
                        .button("↻")
                        .on_hover_text(
                            "Пересканировать ассеты (если новый файл не появился в списке)",
                        )
                        .clicked()
                    {
                        world.rescan_assets();
                    }
                    if picked != current {
                        match crate::sky_env::load_env(
                            &std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join(&picked),
                        ) {
                            Ok(a) => {
                                world.sky_env = Some(crate::sky_env::SkyEnvState {
                                    rel: picked,
                                    width: a.width,
                                    height: a.height,
                                    key: a.key,
                                    rgba_f16: std::sync::Arc::new(a.rgba_f16),
                                });
                                world.sky_env_intensity = world.sky_env_intensity.max(1.0);
                            }
                            Err(e) => log::warn!("HDRI-небо: {e}"),
                        }
                    }
                });
                // Пустой список — почти всегда путь/файл: подсказка называет
                // корень ассетов, который сканируется (assets от CWD).
                let has_hdri = world.asset_db.by_rel.keys().any(|r| {
                    let l = r.to_ascii_lowercase();
                    l.ends_with(".exr") || l.ends_with(".hdr")
                });
                if !has_hdri {
                    let root = std::env::current_dir()
                        .map(|c| format!("{}", c.join(crate::asset_ids::ASSETS_ROOT).display()))
                        .unwrap_or_else(|_| crate::asset_ids::ASSETS_ROOT.into());
                    ui.small(format!(
                        "В базе нет .exr/.hdr. Корень ассетов: {root}. \
                         Положи файл внутрь и нажми ↻."
                    ));
                }
            }
            SkyMode::Graph => {
                ui.horizontal(|ui| {
                    ui.label("Файл:");
                    let current = world
                        .sky_graph
                        .as_ref()
                        .map(|g| g.rel.clone())
                        .unwrap_or_default();
                    let mut picked = current.clone();
                    egui::ComboBox::from_id_salt("sky_graph_pick")
                        .selected_text(if current.is_empty() {
                            "не выбрано".to_string()
                        } else {
                            current.clone()
                        })
                        .show_ui(ui, |ui| {
                            let mut gsgs: Vec<String> = world
                                .asset_db
                                .by_rel
                                .keys()
                                .filter(|r| r.to_ascii_lowercase().ends_with(".gsg"))
                                .cloned()
                                .collect();
                            gsgs.sort();
                            for rel in gsgs {
                                ui.selectable_value(&mut picked, rel.clone(), rel);
                            }
                        });
                    if picked != current {
                        // Класс проверяется после загрузки (адд-пост-паттерн):
                        // чужой класс — warn и откат выбора.
                        match world.load_shader_graph(&picked) {
                            Ok(uid) => {
                                if world
                                    .shader_graphs
                                    .get(&uid)
                                    .is_some_and(|g| g.kind == graphon_render::SgKind::Sky)
                                {
                                    world.sky_graph =
                                        Some(crate::world::SkyGraphState { rel: picked, uid });
                                    world.sky_env_intensity = world.sky_env_intensity.max(1.0);
                                } else {
                                    log::warn!(
                                        "sky-граф: «{picked}» — класс не Sky (нужен граф неба)"
                                    );
                                }
                            }
                            Err(e) => log::warn!("sky-граф: {e}"),
                        }
                    }
                });
                if world.sky_graph.is_none() {
                    ui.small("Выбери .gsg класса «небо» (sky_graph.wgsl-контракт).");
                }
            }
        }
        // Яркость — общий множитель HDRI и бейка графа (умножает sky.wgsl).
        let mut sky_intensity = world.sky_env_intensity;
        let sky_intensity_resp = ui.add_enabled(
            world.sky_mode != SkyMode::Procedural,
            egui::Slider::new(&mut sky_intensity, 0.0..=8.0).text("Яркость"),
        );
        if sky_intensity_resp.changed() {
            world.sky_env_intensity = sky_intensity;
        }
    });
    // Кастомные параметры (42a): layout проекта — таблицы surface/material.
    section_ui(
        ui,
        "world_custom_params",
        "Кастомные параметры",
        |ui| {
            custom_params_section(ui, world, session);
        },
    );
    // SSAO (GTAO) — как SSAO Godot WorldEnvironment: вкл/радиус/сила/
    // степень; undo одной командой на цепочку правок (как звук).
    section_ui(ui, "world_ssao", "SSAO", |ui| {
        let before = world.ssao;
        let mut dirty = false;
        if ui.checkbox(&mut world.ssao.enabled, "Включено").changed() {
            dirty = true;
        }
        ui.horizontal(|ui| {
            ui.label("Радиус, м");
            if ui
                .add(egui::Slider::new(&mut world.ssao.radius, 0.05..=4.0))
                .changed()
            {
                dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Интенсивность");
            if ui
                .add(egui::Slider::new(&mut world.ssao.intensity, 0.0..=8.0))
                .changed()
            {
                dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Степень");
            if ui
                .add(egui::Slider::new(&mut world.ssao.power, 0.5..=4.0))
                .changed()
            {
                dirty = true;
            }
        });
        if dirty {
            world.touch();
            session.push_ssao(before, world.ssao);
        }
    });
    // Окклюзионный куллинг (Hi-Z против пирамиды глубины кадра N−1): вкл/
    // порог кадров гистерезиса/глубинный запас/mip-сдвиг. Дефолт выключен —
    // окклюзия меняет видимость, старые сцены без секции не тронуты.
    section_ui(ui, "world_occlusion", "Окклюзия", |ui| {
        let before = world.occlusion;
        let mut dirty = false;
        if ui.checkbox(&mut world.occlusion.enabled, "Включено").changed() {
            dirty = true;
        }
        ui.horizontal(|ui| {
            ui.label("Порог, кадров");
            if ui
                .add(egui::Slider::new(&mut world.occlusion.frames, 1..=10))
                .changed()
            {
                dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Запас глубины");
            if ui
                .add(egui::Slider::new(
                    &mut world.occlusion.margin,
                    0.0005..=0.02,
                ))
                .changed()
            {
                dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Mip-сдвиг");
            if ui
                .add(egui::Slider::new(&mut world.occlusion.mip_bias, -2.0..=2.0))
                .changed()
            {
                dirty = true;
            }
        });
        if dirty {
            world.touch();
            session.push_occlusion(before, world.occlusion);
        }
    });
    // Заполняющий свет неба/земли.
    section_ui(
        ui,
        "world_ambient",
        "Заполняющий свет",
        |ui| {
            let (sky_before, ground_before) = (world.ambient_sky, world.ambient_ground);
            let mut sky = srgb_of(world.ambient_sky);
            let mut ground = srgb_of(world.ambient_ground);
            let mut amb_dirty = false;
            ui.horizontal(|ui| {
                ui.label("Небо");
                if ui.color_edit_button_srgb(&mut sky).changed() {
                    amb_dirty = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label("Земля");
                if ui.color_edit_button_srgb(&mut ground).changed() {
                    amb_dirty = true;
                }
            });
            if amb_dirty {
                world.ambient_sky = lin_of(sky);
                world.ambient_ground = lin_of(ground);
                world.touch();
                session.push_ambient(
                    sky_before,
                    world.ambient_sky,
                    ground_before,
                    world.ambient_ground,
                );
            }
        },
    );
    // Локальные туманные объёмы (данные сцены settings.fog_volumes):
    // список сфер с цветным инскаттером — светятся сами, от источников не
    // зависят. Список + выбор + правка полей — в fog_volumes_section_ui.
    section_ui(ui, "world_fog_volumes", "Туманные объёмы", |ui| {
        fog_volumes_section_ui(ui, world, session);
    });
    ui.add_space(4.0);
    // Объём световых проб (APV): сетка + параметры бейка + «Запечь».
    // Переехало из удалённого окна «Пробы света» (код — probe_panel.rs).
    section_ui(ui, "world_probes", "Объём проб", |ui| {
        crate::probe_panel::probe_section_ui(ui, world, session);
    });
    ui.add_space(4.0);
    // Звук сцены (этап 11c): мастер, доплер, реверб, эхо — undo одной
    // командой на кадр правки.
    section_ui(ui, "world_audio", "Звук", |ui| {
        let settings_before = world.audio.clone();
        let mut dirty = false;
        dirty |= drag_f32(ui, "Громкость", &mut world.audio.master_gain, 0.05);
        dirty |= drag_f32(ui, "Доплер", &mut world.audio.doppler_factor, 0.05);
        ui.separator();
        ui.label("Реверб");
        let preset_before = world.audio.reverb_preset;
        egui::ComboBox::from_id_salt("реверб-пресет мира")
            .selected_text(world.audio.reverb_preset.name_ru())
            .show_ui(ui, |ui| {
                for preset in ReverbPreset::ALL {
                    ui.selectable_value(&mut world.audio.reverb_preset, preset, preset.name_ru());
                }
            });
        if world.audio.reverb_preset != preset_before {
            dirty = true;
        }
        ui.horizontal(|ui| {
            ui.label("Мокрость");
            if ui
                .add(egui::Slider::new(&mut world.audio.reverb_wet, 0.0..=1.0))
                .changed()
            {
                dirty = true;
            }
        });
        ui.separator();
        ui.label("Эхо (общий слот)");
        ui.horizontal(|ui| {
            ui.label("Мокрость");
            if ui
                .add(egui::Slider::new(&mut world.audio.echo_wet, 0.0..=1.0))
                .changed()
            {
                dirty = true;
            }
        });
        dirty |= drag_f32(ui, "Задержка, с", &mut world.audio.echo.delay, 0.005);
        dirty |= drag_f32(ui, "Обратная связь", &mut world.audio.echo.feedback, 0.01);
        dirty |= drag_f32(ui, "Демпфирование", &mut world.audio.echo.damping, 0.01);
        if dirty {
            world.touch();
            session.push_audio(settings_before, world.audio.clone());
        }
    });
    ui.add_space(4.0);
    ui.small("Полномочия «Мира» — сцена целиком; отдельные источники —");
    ui.small("свет/эмиттеры в «Иерархии».");
}

/// Тело секции «Туманные объёмы» узла «Мир»: список сфер с цветным
/// инскаттером (данные сцены settings.fog_volumes, кап
/// MAX_FOG_VOLUMES = 16). Как у «Объём проб»: снимок «до» на кадр
/// правки — undo одной командой на цепочку. Имен нет — подписи «Объём N».
pub(crate) fn fog_volumes_section_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
) {
    use graphon_render::snapshot::MAX_FOG_VOLUMES;
    let before = world.fog_volumes.clone();
    let mut dirty = false;

    if world.fog_volumes.is_empty() {
        ui.label("Туманных объёмов нет — действует только глобальный туман.");
        if ui
            .button("Создать туманный объём")
            .on_hover_text("Сфера радиуса 2 м в центре сцены, белое свечение, плотность 0.1")
            .clicked()
        {
            world.fog_volumes.push(default_fog_volume());
            session.fog_volume_selected = world.fog_volumes.len() - 1;
            dirty = true;
        }
    } else {
        if session.fog_volume_selected >= world.fog_volumes.len() {
            session.fog_volume_selected = world.fog_volumes.len() - 1;
        }
        let selected = session.fog_volume_selected.min(world.fog_volumes.len() - 1);
        // Подписи «Объём N» короткие — широкий ComboBox в колонке
        // ScrollArea раздувает окно (ловушка №2a egui-layout-guard).
        ui.horizontal(|ui| {
            ui.label("Объём");
            egui::ComboBox::from_id_salt("fog_volume_pick")
                .width(100.0)
                .selected_text(format!("Объём {}", selected + 1))
                .show_ui(ui, |ui| {
                    for i in 0..world.fog_volumes.len() {
                        ui.selectable_value(
                            &mut session.fog_volume_selected,
                            i,
                            format!("Объём {}", i + 1),
                        );
                    }
                });
            let can_add = world.fog_volumes.len() < MAX_FOG_VOLUMES;
            if ui
                .add_enabled(can_add, egui::Button::new("＋"))
                .on_hover_text("Добавить объём (кап 16 — буфер uniform)")
                .clicked()
            {
                world.fog_volumes.push(default_fog_volume());
                session.fog_volume_selected = world.fog_volumes.len() - 1;
                dirty = true;
            }
            if ui
                .button("✕")
                .on_hover_text("Удалить выбранный объём")
                .clicked()
            {
                world.fog_volumes.remove(selected);
                session.fog_volume_selected = session.fog_volume_selected.min(world.fog_volumes.len());
                dirty = true;
            }
        });

        // Поля выбранного объёма — копия (FogVolumeSnapshot: Copy),
        // пишется обратно по флагу (borrow панели + world.touch()).
        let mut v = world.fog_volumes[selected];
        dirty |= drag_vec3(ui, "Центр", &mut v.center, 0.1);
        ui.horizontal(|ui| {
            ui.label("Радиус, м");
            if ui
                .add(egui::DragValue::new(&mut v.radius).speed(0.05).range(0.1..=100.0))
                .changed()
            {
                dirty = true;
            }
        });
        let mut tint = srgb_of(v.tint);
        ui.horizontal(|ui| {
            ui.label("Цвет");
            if ui.color_edit_button_srgb(&mut tint).changed() {
                v.tint = lin_of(tint);
                dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Плотность");
            if ui
                .add(egui::DragValue::new(&mut v.density).speed(0.005).range(0.0..=1.0))
                .changed()
            {
                dirty = true;
            }
        });
        world.fog_volumes[selected] = v;
    }
    if dirty {
        world.touch();
        session.push_fog_volumes(before, world.fog_volumes.clone());
    }
}

/// Новый туманный объём списка: сфера в центре сцены, белое свечение.
fn default_fog_volume() -> graphon_render::snapshot::FogVolumeSnapshot {
    graphon_render::snapshot::FogVolumeSnapshot {
        center: glam::Vec3::new(0.0, 1.0, 0.0),
        radius: 2.0,
        tint: glam::Vec3::ONE,
        density: 0.1,
    }
}

/// Правка гравитации Play (этап 22): секция «Мир» «Параметров», без undo
/// (как огни).
pub(crate) fn dirty_gravity_ui(ui: &mut egui::Ui, world: &mut World) {
    let mut g = world.physics_gravity;
    if drag_vec3(ui, "Гравитация", &mut g, 0.1) {
        world.physics_gravity = g;
        world.touch();
    }
}

/// Инспектор камеры (этап 21a): имя, трансформ, проекция, поведение Play.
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
    let mut behavior = before.behavior_graph;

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
    // Родитель (35c): объект/пустышка или «Без родителя». Смена —
    // set_parent_camera (мировая поза сохраняется, как attach у объектов).
    let parent_combo = egui::ComboBox::from_id_salt("cam_parent")
        .width(ui.available_width() - 74.0)
        .selected_text(match before.parent {
            None => "Без родителя".to_string(),
            Some(p) => world
                .instances
                .iter()
                .find(|o| o.id == p)
                .map(|o| o.name.clone())
                .or_else(|| {
                    world
                        .groups
                        .iter()
                        .find(|g| g.id == p)
                        .map(|g| g.name.clone())
                })
                .unwrap_or_else(|| format!("id {p}")),
        });
    let mut new_parent = before.parent;
    parent_combo.show_ui(ui, |ui| {
        if ui
            .selectable_label(before.parent.is_none(), "Без родителя")
            .clicked()
        {
            new_parent = None;
        }
        for o in world.instances.iter() {
            if o.id == before.id {
                continue;
            }
            if ui
                .selectable_label(before.parent == Some(o.id), &o.name)
                .clicked()
            {
                new_parent = Some(o.id);
            }
        }
        for g in world.groups.iter() {
            if ui
                .selectable_label(before.parent == Some(g.id), &g.name)
                .clicked()
            {
                new_parent = Some(g.id);
            }
        }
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
                    (
                        "Ортографическая",
                        crate::scene::CamProjection::Orthographic,
                    ),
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
        match behavior {
            None => {
                ui.label("нет (DnD .geb из браузера)");
            }
            Some(uid) => {
                let path = world
                    .assets
                    .path_of(uid)
                    .unwrap_or("<не в реестре>")
                    .to_string();
                ui.label(path);
                if ui.small_button("Снять").clicked() {
                    behavior = None;
                    dirty_script = true;
                }
                if ui.small_button("Граф…").clicked() {
                    if let Some(rel) = world.behavior_graph_paths.get(&uid).cloned() {
                        session.behavior_editing = Some(rel);
                        session.behavior_editor_open = true;
                    }
                }
                // Оверрайды переменных графа (34d-паттерн): пишутся только
                // отличия от стартовых значений .geb.
                if let Some(g) = world.behavior_graphs.get(&uid) {
                    for v in &g.vars {
                        let current = params.get(&v.name).copied().unwrap_or(v.value);
                        let mut value = current;
                        ui.horizontal(|ui| {
                            ui.label(&v.name);
                            match &mut value {
                                crate::behavior_graph::BgValue::F32(x) => {
                                    ui.add(egui::DragValue::new(x).speed(0.05));
                                }
                                crate::behavior_graph::BgValue::Vec3(arr) => {
                                    for c in arr {
                                        ui.add_sized(
                                            [64.0, 18.0],
                                            egui::DragValue::new(c).speed(0.05),
                                        );
                                    }
                                }
                                crate::behavior_graph::BgValue::Bool(b) => {
                                    ui.checkbox(b, "");
                                }
                                crate::behavior_graph::BgValue::Entity(_) => {
                                    ui.label("(сущность)");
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
            }
        }
    });

    if !dirty_name && !dirty_transform && !dirty_proj && !dirty_fly && !dirty_script {
        return;
    }
    let mut after = before.clone();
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
        // Мировую пересобираем сразу (extract/гизмо читают transform до
        // ближайшего update): мир = мир_родителя × local.
        after.local = local;
        after.transform = world
            .camera_parent_world_of(ci)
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
    world.set_entity(slot, EntityValue::Camera(after.clone()));
    world.touch();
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

    // Родитель (лист иерархии): объект/пустышка или «Без родителя» —
    // как у камеры, мировая поза сохраняется.
    let parent_combo = egui::ComboBox::from_id_salt("postvol_parent")
        .width(ui.available_width() - 74.0)
        .selected_text(match before.parent {
            None => "Без родителя".to_string(),
            Some(p) => world
                .instances
                .iter()
                .find(|o| o.id == p)
                .map(|o| o.name.clone())
                .or_else(|| {
                    world
                        .groups
                        .iter()
                        .find(|g| g.id == p)
                        .map(|g| g.name.clone())
                })
                .unwrap_or_else(|| format!("id {p}")),
        });
    let mut new_parent = before.parent;
    parent_combo.show_ui(ui, |ui| {
        if ui
            .selectable_label(before.parent.is_none(), "Без родителя")
            .clicked()
        {
            new_parent = None;
        }
        for o in world.instances.iter() {
            if o.id == before.id {
                continue;
            }
            if ui
                .selectable_label(before.parent == Some(o.id), &o.name)
                .clicked()
            {
                new_parent = Some(o.id);
            }
        }
        for g in world.groups.iter() {
            if ui
                .selectable_label(before.parent == Some(g.id), &g.name)
                .clicked()
            {
                new_parent = Some(g.id);
            }
        }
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

    if !dirty_name && !dirty_transform && !dirty_zone && !dirty_overrides {
        return;
    }
    let mut after = before.clone();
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
            .leaf_parent_world_of(after.parent, after.id)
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
    world.set_entity(slot, EntityValue::PostVolume(after.clone()));
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::PostVolume(after));
}

/// Линейный канал → sRGB (для color picker egui, который оперирует
/// гамма-кодированными байтами).
pub(crate) fn lin2srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// sRGB → линейный канал (обратно).
pub(crate) fn srgb2lin(c: f32) -> f32 {
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

// ─── Мультиселект: общие поля (PM5, образец — Unigine Parameters) ───────────

/// Общая правка трансформа выделенных (PM5): позиция — дельтой
/// (взаимное расположение не ломается), поворот и масштаб — абсолютом
/// (поворот в градусах — авторская единица панели). Флаги говорят,
/// какое поле тронуто за кадр.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MultiTransform {
    pub delta: Vec3,
    pub rot_deg: Vec3,
    pub scale: Vec3,
    pub move_pos: bool,
    pub rot: bool,
    pub rescale: bool,
}

/// Правка трансформа одного слота общей правкой: (было, стало) для
/// undo-пачки. None — сущность не участвует (attach-эмиттер при правке
/// позиции, поворот/масштаб у векторных сущностей).
pub(crate) fn multi_edit_of(
    world: &World,
    slot: EntitySlot,
    t: &MultiTransform,
) -> Option<(EntityValue, EntityValue)> {
    /// Матричная сущность: новый мир из текущего TRS + общая правка.
    fn matrix(world_pos: Vec3, rot: Vec3, scale: Vec3, t: &MultiTransform) -> Mat4 {
        let rot_rad = vec3(
            t.rot_deg.x.to_radians(),
            t.rot_deg.y.to_radians(),
            t.rot_deg.z.to_radians(),
        );
        trs(
            if t.move_pos {
                world_pos + t.delta
            } else {
                world_pos
            },
            if t.rot { rot_rad } else { rot },
            if t.rescale { t.scale } else { scale },
        )
    }
    match slot {
        EntitySlot::Object(i) => {
            let obj = world.instances.get(i)?;
            let (p, r, s) = decompose_trs(obj.instance.transform);
            let m = matrix(p, r, s, t);
            let mut after = obj.clone();
            // Мировой → локаль родителя (дети едут вместе). Композит пишем
            // сразу — снимки undo должны быть в свежих координатах (как
            // после set_world_transform + recompute_hierarchy).
            after.local = match world_transform_of_parent(world, obj.parent) {
                Some(pw) => pw.inverse() * m,
                None => m,
            };
            after.instance.transform = m;
            Some((EntityValue::Object(obj.clone()), EntityValue::Object(after)))
        }
        EntitySlot::Group(i) => {
            let g = world.groups.get(i)?;
            let (p, r, s) = decompose_trs(g.transform);
            let m = matrix(p, r, s, t);
            let mut after = g.clone();
            after.local = match world_transform_of_parent(world, g.parent) {
                Some(pw) => pw.inverse() * m,
                None => m,
            };
            after.transform = m;
            Some((EntityValue::Group(g.clone()), EntityValue::Group(after)))
        }
        EntitySlot::Camera(i) => {
            let c = world.cameras.get(i)?;
            let (p, r, _) = decompose_trs(c.transform);
            // У камеры нет масштаба.
            let mut after = c.clone();
            after.transform = matrix(
                p,
                r,
                Vec3::ONE,
                &MultiTransform {
                    rescale: false,
                    ..*t
                },
            );
            Some((EntityValue::Camera(c.clone()), EntityValue::Camera(after)))
        }
        EntitySlot::Decal(i) => {
            let d = world.decals.get(i)?;
            let (p, r, s) = decompose_trs(d.local);
            let mut after = d.clone();
            after.local = matrix(p, r, s, t);
            Some((EntityValue::Decal(d.clone()), EntityValue::Decal(after)))
        }
        EntitySlot::PostVolume(i) => {
            let v = world.post_volumes.get(i)?;
            let (p, r, s) = decompose_trs(v.local);
            let mut after = v.clone();
            after.local = matrix(p, r, s, t);
            Some((
                EntityValue::PostVolume(v.clone()),
                EntityValue::PostVolume(after),
            ))
        }
        // Листья (39): перенос — ЛОКАЛЬНЫЙ (родители во время мульти-драга
        // статичны — то же допущение, что в set_world_transform_batch).
        // Композит докомпонирует recompute у применяющего.
        EntitySlot::Light(i) => {
            let l = world.lights.get(i)?;
            if !t.move_pos {
                return None;
            }
            let mut after = l.clone();
            after.local = Mat4::from_translation(l.local.w_axis.truncate() + t.delta);
            Some((EntityValue::Light(l.clone()), EntityValue::Light(after)))
        }
        EntitySlot::Emitter(i) => {
            let e = world.emitters.get(i)?;
            if !t.move_pos {
                return None;
            }
            let mut after = e.clone();
            after.local = Mat4::from_translation(e.local.w_axis.truncate() + t.delta);
            Some((EntityValue::Emitter(e.clone()), EntityValue::Emitter(after)))
        }
        EntitySlot::Particles(i) => {
            let n = world.particles.get(i)?;
            if !t.move_pos {
                return None;
            }
            let mut after = n.clone();
            after.local = Mat4::from_translation(n.local.w_axis.truncate() + t.delta);
            Some((
                EntityValue::Particles(n.clone()),
                EntityValue::Particles(after),
            ))
        }
    }
}

/// Общие поля однотипного мультиселекта (PM5): Some — поле тронуто за кадр
/// и пишется во все сущности типа (как у Unigine: только общие параметры).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MultiCommon {
    /// Материал целиком (меш-выделение).
    pub material: Option<graphon_render::snapshot::MaterialSnapshot>,
    pub transparent: Option<bool>,
    /// Физика: Some(значение) — тело/коллайдер/масса; Some(None) — снять.
    pub physics: Option<Option<graphon_physics::BodyParams>>,
    /// Свет: (цвет, интенсивность, радиус) — огни.
    pub light: Option<(Vec3, f32, f32)>,
}

/// Сбор правок мультиселекта за кадр: трансформ ([`multi_edit_of`]) плюс
/// общие поля однотипного выделения, подмешанные в «стало» тех же правок.
pub(crate) fn multi_edits_of(
    world: &World,
    slots: &[EntitySlot],
    t: &MultiTransform,
    common: &MultiCommon,
) -> Vec<(EntitySlot, EntityValue, EntityValue)> {
    let mut edits = Vec::new();
    for slot in slots {
        let Some((before, mut after)) = multi_edit_of(world, *slot, t) else {
            // Трансформ-правки нет (векторная сущность без переноса) —
            // но общие поля типа могут быть: свет без переноса.
            if let (EntitySlot::Light(i), Some((color, intensity, radius))) = (slot, common.light) {
                let Some(l) = world.lights.get(*i) else {
                    continue;
                };
                let mut after = l.clone();
                after.color = color;
                after.intensity = intensity;
                after.radius = radius;
                edits.push((
                    *slot,
                    EntityValue::Light(l.clone()),
                    EntityValue::Light(after),
                ));
            }
            continue;
        };
        match (&mut after, common) {
            (EntityValue::Object(a), c) if matches!(slot, EntitySlot::Object(_)) => {
                if let Some(m) = c.material {
                    a.instance.material = m;
                }
                if let Some(tr) = c.transparent {
                    a.instance.transparent = tr;
                }
                if let Some(p) = c.physics {
                    a.physics = p;
                }
            }
            (EntityValue::Light(a), c) if matches!(slot, EntitySlot::Light(_)) => {
                if let Some((color, intensity, radius)) = c.light {
                    a.color = color;
                    a.intensity = intensity;
                    a.radius = radius;
                }
            }
            _ => {}
        }
        edits.push((*slot, before, after));
    }
    edits
}

/// Мультиселект (PM5, образец — Unigine): общие поля пишутся во все
/// выделенные. Позиция дельтой (все сдвигаются вместе), поворот/масштаб
/// только матричным сущностям; у однотипного выделения — ещё материал/
/// физика (меши) или свет (огни). Undo — один Batch за кадр
/// (push_multi_edit).
pub(crate) fn inspect_multi(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let slots = session.selected_entity_slots(world);
    ui.label(format!("Выбрано: {}", slots.len()));
    ui.add_space(4.0);

    let mut t = MultiTransform::default();
    let mut rot_deg = Vec3::ZERO;
    let mut dirty = false;
    section_ui(ui, "multi_transform", "Трансформ", |ui| {
        t.move_pos |= drag_vec3(ui, "Позиция Δ", &mut t.delta, 0.05);
        t.rot |= drag_vec3(ui, "Поворот°", &mut rot_deg, 1.0);
        t.rescale |= drag_vec3(ui, "Масштаб", &mut t.scale, 0.05);
        dirty = t.move_pos || t.rot || t.rescale;
    });
    t.rot_deg = rot_deg;

    // Однотипные секции (контекстные, как у Unigine): общий донор — якорь.
    let all_objects = slots.iter().all(|s| matches!(s, EntitySlot::Object(_)));
    let all_lights = slots.iter().all(|s| matches!(s, EntitySlot::Light(_)));
    let mut common = MultiCommon::default();
    if all_objects {
        let anchor = world.instances.get(match slots[0] {
            EntitySlot::Object(i) => i,
            _ => 0,
        });
        if let Some(obj) = anchor {
            let mut mat = obj.instance.material;
            let mut transparent = obj.instance.transparent;
            let mut physics = obj.physics;
            section_ui(ui, "multi_material", "Материал", |ui| {
                if material_pbr_rows_ui(ui, &mut mat, &mut transparent) {
                    common.material = Some(mat);
                    common.transparent = Some(transparent);
                    dirty = true;
                }
            });
            section_ui(ui, "multi_physics", "Физика", |ui| {
                let (_, _, scale) = decompose_trs(obj.instance.transform);
                if physics_rows_ui(ui, world, &mut physics, scale) {
                    common.physics = Some(physics);
                    dirty = true;
                }
            });
        }
    } else if all_lights {
        let anchor = world.lights.get(match slots[0] {
            EntitySlot::Light(i) => i,
            _ => 0,
        });
        if let Some(l) = anchor {
            let mut color = srgb_of(l.color);
            let mut intensity = l.intensity;
            let mut radius = l.radius;
            section_ui(ui, "multi_light", "Свет", |ui| {
                let mut d = false;
                ui.horizontal(|ui| {
                    ui.label("Цвет");
                    d |= ui.color_edit_button_srgb(&mut color).changed();
                });
                d |= drag_f32(ui, "Интенсивность", &mut intensity, 0.1);
                d |= drag_f32(ui, "Радиус", &mut radius, 0.1);
                if d {
                    common.light = Some((lin_of(color), intensity, radius));
                    dirty = true;
                }
            });
        }
    }

    if !dirty {
        return;
    }
    let edits = multi_edits_of(world, &slots, &t, &common);
    for (slot, _, after) in &edits {
        world.set_entity(*slot, after.clone());
    }
    world.recompute_hierarchy();
    world.touch();
    session.push_multi_edit(world, &edits);
}

// ─── Общая секция ноды и секции-панели (PM1, образец — Unigine Parameters) ──

/// Название типа сущности по слоту — для общей секции «Параметров».
pub(crate) fn type_label_of(slot: EntitySlot) -> &'static str {
    match slot {
        EntitySlot::Object(_) => "Меш",
        EntitySlot::Group(_) => "Пустышка",
        EntitySlot::Light(_) => "Свет",
        EntitySlot::Emitter(_) => "Звук",
        EntitySlot::Particles(_) => "Частицы",
        EntitySlot::Decal(_) => "Декаль",
        EntitySlot::Camera(_) => "Камера",
        EntitySlot::PostVolume(_) => "Пост-вольюм",
    }
}

/// Строки «Тип» и «ID» (read-only) — общее описание ноды как у Unigine.
pub(crate) fn type_id_rows_ui(ui: &mut egui::Ui, type_label: &str, id: u64) {
    ui.horizontal(|ui| {
        ui.label("Тип");
        ui.label(type_label);
    });
    ui.horizontal(|ui| {
        ui.label("ID");
        ui.monospace(format!("{id}"));
    });
}

/// Сворачиваемая секция в стиле Unigine: заголовок со стрелкой слева,
/// развёрнута по умолчанию. Свёрнутая секция не рисует поля — правок нет.
pub(crate) fn section_ui(
    ui: &mut egui::Ui,
    id_salt: &str,
    title: &str,
    body: impl FnOnce(&mut egui::Ui),
) {
    egui::CollapsingHeader::new(egui::RichText::new(title).strong())
        .id_salt(id_salt)
        .default_open(true)
        .show(ui, body);
}

/// drag_vec3 с кнопкой сброса ⟳ к значению по умолчанию (PM2, как у
/// Unigine reset-to-default у полей трансформа). true — изменено.
pub(crate) fn drag_vec3_reset(
    ui: &mut egui::Ui,
    label: &str,
    v: &mut Vec3,
    speed: f32,
    default: Vec3,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        changed |= ui
            .add(egui::DragValue::new(&mut v.x).speed(speed))
            .changed();
        changed |= ui
            .add(egui::DragValue::new(&mut v.y).speed(speed))
            .changed();
        changed |= ui
            .add(egui::DragValue::new(&mut v.z).speed(speed))
            .changed();
        if ui.small_button("⟳").on_hover_text("Сбросить").clicked() {
            *v = default;
            changed = true;
        }
    });
    changed
}

/// Меню копипаста трансформа (PM2, образец — Unigine copy/paste
/// transformation): «Копировать ⋯» (всё / по полям, с донором — текущий
/// клип) + «Вставить всё». scale None — источник без масштаба (камера).
/// true — пользователь запросил вставку.
fn transform_clip_menu_ui(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    pos: Vec3,
    rot_deg: Vec3,
    scale: Option<Vec3>,
) -> bool {
    let mut paste = false;
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
        if ui
            .add_enabled(
                session.transform_clipboard.is_some(),
                egui::Button::new("Вставить").small(),
            )
            .clicked()
        {
            paste = true;
        }
        ui.menu_button("Копировать ⋯", |ui| {
            if ui.button("Всё").clicked() {
                session.transform_clipboard = Some(TransformClipboard {
                    pos,
                    rot_deg,
                    scale,
                });
                ui.close();
            }
            if ui.button("Позицию").clicked() {
                let old = session.transform_clipboard.unwrap_or_default();
                session.transform_clipboard = Some(TransformClipboard { pos, ..old });
                ui.close();
            }
            if ui.button("Поворот").clicked() {
                let old = session.transform_clipboard.unwrap_or_default();
                session.transform_clipboard = Some(TransformClipboard { rot_deg, ..old });
                ui.close();
            }
            if scale.is_some() && ui.button("Масштаб").clicked() {
                let old = session.transform_clipboard.unwrap_or_default();
                session.transform_clipboard = Some(TransformClipboard { scale, ..old });
                ui.close();
            }
        });
    });
    paste
}

/// Три DragValue в строке (поля Vec3). Возвращает true, если что-то менялось.
pub(crate) fn drag_vec3(ui: &mut egui::Ui, label: &str, v: &mut Vec3, speed: f32) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        changed |= ui
            .add(egui::DragValue::new(&mut v.x).speed(speed))
            .changed();
        changed |= ui
            .add(egui::DragValue::new(&mut v.y).speed(speed))
            .changed();
        changed |= ui
            .add(egui::DragValue::new(&mut v.z).speed(speed))
            .changed();
    });
    changed
}

/// Строки правки точечного огня — общие для инспектора и панели
/// «Освещение»: позиция, цвет (sRGB-пикер), интенсивность, радиус.
/// true — что-то менялось.
pub(crate) fn light_rows(ui: &mut egui::Ui, light: &mut PointLight) -> bool {
    // 39: правится ЛОКАЛЬНАЯ поза (полный родитель; у корней = мировой).
    let mut pos = light.local.w_axis.truncate();
    let mut dirty = drag_vec3(ui, "Позиция", &mut pos, 0.05);
    if dirty {
        light.local = Mat4::from_translation(pos);
    }
    let mut color = srgb_of(light.color);
    ui.horizontal(|ui| {
        ui.label("Цвет");
        if ui.color_edit_button_srgb(&mut color).changed() {
            light.color = lin_of(color);
            dirty = true;
        }
    });
    dirty |= drag_f32(ui, "Интенсивность", &mut light.intensity, 0.1);
    dirty |= drag_f32(ui, "Радиус", &mut light.radius, 0.1);
    // Тени (38a): рендер отбирает отмеченные огни в атлас точечных теней.
    dirty |= ui.checkbox(&mut light.cast_shadows, "Тени").changed();
    // Прожектор (36c): переключение даёт дефолтный конус вниз, углы оси —
    // в конвенции солнца (как панель «Освещение»).
    let mut spot_on = light.spot.is_some();
    if ui.checkbox(&mut spot_on, "Прожектор").changed() {
        light.spot = if spot_on {
            Some(SpotParams::default())
        } else {
            None
        };
        dirty = true;
    }
    if let Some(spot) = light.spot.as_mut() {
        dirty |= drag_f32(ui, "Азимут°", &mut spot.yaw, 0.5);
        dirty |= drag_f32(ui, "Высота°", &mut spot.pitch, 0.5);
        dirty |= drag_f32(ui, "Угол°", &mut spot.angle_deg, 0.5);
        dirty |= ui
            .add(egui::Slider::new(&mut spot.softness, 0.0..=0.95).text("Мягкость"))
            .changed();
    }
    dirty
}

/// Правки объекта за кадр: секции инспектора пишут в поля, [`Self::apply`]
/// применяет всё одним &mut-заёмом мира (иначе borrow-конфликт с touch())
/// и уходит в историю undo (этап 5, со слиянием цепочек ползунков).
struct ObjectEdits {
    /// Снимок «до» — данные для полей и заготовка undo-команды.
    before: WorldObject,
    name_edit: String,
    dirty_name: bool,
    /// Трансформ в авторских единицах: позиция, поворот в градусах
    /// (модель хранит радианы, порядок YXZ), масштаб.
    pos: Vec3,
    rot_deg: Vec3,
    scale: Vec3,
    dirty_transform: bool,
    /// Выделенная поверхность (41d): индекс + рабочая копия материала.
    /// Оверрайда нет — копия сидируется материалом объекта (секция рендерит
    /// его), первая правка материализует оверрайд; None — у меша нет
    /// поверхностей (не бывает, защита).
    surface: Option<(u32, crate::world::SurfaceMat)>,
    dirty_surface: bool,
    /// Кастомные параметры выделенной поверхности (42c): индекс + рабочая
    /// копия оверрайдов значений (пустая карта = сброс на дефолты).
    surface_params: Option<(u32, BTreeMap<String, f32>)>,
    dirty_surface_params: bool,
    physics: Option<graphon_physics::BodyParams>,
    dirty_physics: bool,
    /// Рабочая копия оверрайда переменных скрипта (34d).
    script_params: BTreeMap<String, crate::behavior_graph::BgValue>,
    dirty_script_params: bool,
    /// Теги и стартовое здоровье (этап 45).
    tags: Vec<String>,
    dirty_tags: bool,
    health: Option<f32>,
    dirty_health: bool,
    /// Принудительный LOD-уровень (49c): None — авто.
    lod_override: Option<u8>,
    dirty_lod: bool,
    /// Слой объекта (ПР2): индекс в слоях проекта (0 — «default»).
    layer: u8,
    dirty_layer: bool,
}

impl ObjectEdits {
    /// Снимок объекта в набор правок кадра (секции пишут в поля).
    fn snapshot(obj: &WorldObject, surface: Option<u32>) -> Self {
        let (pos, rot, scale) = decompose_trs(obj.instance.transform);
        Self {
            before: obj.clone(),
            name_edit: obj.name.clone(),
            dirty_name: false,
            pos,
            rot_deg: vec3(rot.x.to_degrees(), rot.y.to_degrees(), rot.z.to_degrees()),
            scale,
            dirty_transform: false,
            // Поверхность без оверрайда — рабочая копия из материала объекта:
            // рендер секции совпадает байт-в-байт, правка материализует
            // оверрайд (surface_mats[si]) одним apply.
            surface: surface.map(|i| {
                let sm = obj
                    .instance
                    .surface_mats
                    .get(&i)
                    .cloned()
                    .unwrap_or_else(|| crate::world::SurfaceMat {
                        material: obj.instance.material,
                        sg_params: obj.instance.sg_params.clone(),
                        material_asset: obj.instance.material_asset,
                        material_params: obj.instance.material_params.clone(),
                        transparent: obj.instance.transparent,
                    });
                (i, sm)
            }),
            dirty_surface: false,
            surface_params: surface
                .and_then(|i| obj.instance.surface_params.get(&i).cloned().map(|m| (i, m))),
            dirty_surface_params: false,
            physics: obj.physics,
            dirty_physics: false,
            script_params: obj.script_params.clone(),
            dirty_script_params: false,
            tags: obj.tags.clone(),
            dirty_tags: false,
            health: obj.health,
            dirty_health: false,
            lod_override: obj.instance.lod_override,
            dirty_lod: false,
            layer: obj.layer,
            dirty_layer: false,
        }
    }

    /// Применение: один &mut-заём, transform пересобирается целиком;
    /// итог уходит в историю (непрерывные ползунки сливаются в один шаг).
    fn apply(self, world: &mut World, idx: usize, session: &mut EditorSession) {
        if !(self.dirty_name
            || self.dirty_transform
            || self.dirty_physics
            || self.dirty_script_params
            || self.dirty_tags
            || self.dirty_health
            || self.dirty_surface
            || self.dirty_surface_params
            || self.dirty_lod
            || self.dirty_layer)
        {
            return;
        }
        // Переименование больше ничего не ребиндит: дети ссылаются на
        // родителя по стабильному id (этап 14a).
        if self.dirty_name && !self.name_edit.trim().is_empty() {
            world.instances[idx].name = self.name_edit.clone();
        }
        if self.dirty_script_params && world.instances[idx].script_params != self.script_params {
            world.instances[idx].script_params = self.script_params.clone();
        }
        if self.dirty_tags && world.instances[idx].tags != self.tags {
            world.instances[idx].tags = self.tags.clone();
        }
        if self.dirty_health && world.instances[idx].health != self.health {
            world.instances[idx].health = self.health;
        }
        if self.dirty_layer && world.instances[idx].layer != self.layer {
            world.instances[idx].layer = self.layer;
        }
        {
            let obj = &mut world.instances[idx];
            if self.dirty_surface {
                if let Some((si, sm)) = &self.surface {
                    obj.instance.surface_mats.insert(*si, sm.clone());
                }
            }
            if self.dirty_surface_params {
                if let Some((si, map)) = &self.surface_params {
                    // Пустая карта — сброс оверрайдов значений (дефолты).
                    if map.is_empty() {
                        obj.instance.surface_params.remove(si);
                    } else {
                        obj.instance.surface_params.insert(*si, map.clone());
                    }
                }
            }
            if self.dirty_lod {
                obj.instance.lod_override = self.lod_override;
            }
            if self.dirty_physics {
                obj.physics = self.physics;
            }
        }
        if self.dirty_transform {
            // Через мировой трансформ: у объекта с родителем он конвертируется
            // в локальную систему, дети перекопозируются.
            let rot_rad = vec3(
                self.rot_deg.x.to_radians(),
                self.rot_deg.y.to_radians(),
                self.rot_deg.z.to_radians(),
            );
            let transform = trs(self.pos, rot_rad, self.scale);
            world.set_world_transform(idx, transform);
        }
        let after = world.instances[idx].clone();
        session.push_entity_edit(
            world,
            EntitySlot::Object(idx),
            EntityValue::Object(self.before),
            EntityValue::Object(after),
        );
        world.touch();
    }
}

/// Инспектор объекта: правки собираются на локальных копиях секциями,
/// применяются одним &mut-заёмом мира ([`ObjectEdits::apply`]).
pub(crate) fn inspect_object(
    ui: &mut egui::Ui,
    world: &mut World,
    idx: usize,
    session: &mut EditorSession,
) {
    let Some(obj) = world.instances.get(idx) else {
        return;
    };
    // Выделенная поверхность (41d): выбор не пуст — вне диапазона меша или
    // None нормализуются в первую поверхность («Материал» правит только её).
    let surface_count = world.meshes.asset(obj.instance.mesh).surface_count();
    if session
        .selected_surface
        .is_none_or(|s| s as usize >= surface_count)
    {
        session.selected_surface = Some(0);
    }
    let mut edits = ObjectEdits::snapshot(obj, session.selected_surface);
    // Предупреждение об объекте с поведением: в Play transform ему пишет
    // скрипт (как прыгуну демо-сцены через behaviors/hopper.geb).
    let animated = world.playing && obj.behavior_graph.is_some();

    if !prefab_section(ui, world, session, idx) {
        return;
    }
    // Общая секция ноды (как у Unigine): имя + видимость, тип, id.
    common_object_section(ui, world, session, idx, &mut edits);
    let mut paste = false;
    section_ui(ui, "obj_transform", "Трансформ", |ui| {
        paste |= transform_clip_menu_ui(ui, session, edits.pos, edits.rot_deg, Some(edits.scale));
        transform_rows(ui, &mut edits);
    });
    if paste {
        if let Some(cb) = session.transform_clipboard {
            cb.paste_into(&mut edits.pos, &mut edits.rot_deg, Some(&mut edits.scale));
            edits.dirty_transform = true;
        }
    }
    // LOD (49c): принудительный уровень детализации (Авто/0..3).
    section_ui(ui, "obj_lod", "LOD", |ui| {
        lod_rows_ui(ui, world, idx, &mut edits);
    });
    // Поверхности (41d): слоты меша — выбор всегда активен, «Материал»
    // ниже правит выбранную поверхность.
    surfaces_section(ui, world, session, idx);
    let surface_title = session
        .selected_surface
        .map(|s| {
            let name = world
                .meshes
                .asset(world.instances[idx].instance.mesh)
                .surfaces
                .get(s as usize)
                .map(|surf| surf.name.clone())
                .unwrap_or_else(|| format!("surface_{s}"));
            format!("Материал — поверхность «{name}»")
        })
        .unwrap_or_else(|| "Материал".to_string());
    section_ui(ui, "obj_material", &surface_title, |ui| {
        material_section(ui, world, session, idx, &mut edits);
    });
    // Активный шейдер: назначенный материал-ассет (43) определяет его,
    // иначе — inline-шейдер поверхности (оверрайд или сидировка объектом).
    let active_asset = edits
        .surface
        .as_ref()
        .map(|(_, sm)| sm.material_asset)
        .filter(|u| *u != 0);
    let active_shader = active_asset
        .and_then(|u| world.resolve_material_asset(u))
        .map(|r| r.shader)
        .filter(|s| *s != 0)
        .unwrap_or_else(|| {
            edits
                .surface
                .as_ref()
                .map(|(_, sm)| sm.material.shader)
                .unwrap_or(0)
        });
    // Параметры графа: заголовок показываем только при назначенном графе
    // с параметрами (контекстная секция, как вкладки Unigine по выбору).
    if !object_graph_params_live(world, session, active_shader).is_empty() {
        section_ui(ui, "obj_sg_params", "Параметры графа", |ui| {
            sg_params_section(ui, world, session, &mut edits, active_shader);
        });
    }
    // Параметры инстанса (SG17c): назначен .gsm — правки пишутся в ассет.
    if world.material_instances.contains_key(&active_shader)
        && !object_graph_params_live(world, session, active_shader).is_empty()
    {
        section_ui(
            ui,
            "obj_gsm_params",
            "Параметры инстанса",
            |ui| {
                instance_params_section(ui, world, session, active_shader);
            },
        );
    }
    section_ui(
        ui,
        "obj_script",
        "Скрипт и поведения",
        |ui| {
            script_behaviors_section(ui, world, session, idx, &mut edits);
        },
    );
    // Боевой слой (этап 45): теги скриптов/AI и стартовое здоровье.
    section_ui(ui, "obj_tags", "Теги и здоровье", |ui| {
        ui.horizontal(|ui| {
            ui.label("теги");
            let mut joined = edits.tags.join(", ");
            let r = ui.add(
                egui::TextEdit::singleline(&mut joined)
                    .hint_text("player, enemy…")
                    .desired_width(140.0),
            );
            if r.changed() {
                edits.tags = joined
                    .split(',')
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(String::from)
                    .collect();
                edits.dirty_tags = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("HP");
            let mut on = edits.health.is_some();
            let mut hp = edits.health.unwrap_or(100.0);
            if ui
                .add(egui::DragValue::new(&mut hp).range(1.0..=1.0e6).speed(1.0))
                .changed()
                && edits.health.is_some()
            {
                edits.health = Some(hp);
                edits.dirty_health = true;
            }
            if ui.checkbox(&mut on, "").changed() {
                edits.health = if on { Some(hp.max(1.0)) } else { None };
                edits.dirty_health = true;
            }
            if on {
                ui.small("стартовое, урон — нодой «Урон»");
            }
        });
    });
    // Физика с PM3 живёт на отдельной вкладке «Физика»
    // (inspect_object_physics) — как вкладка Physics у Unigine.

    if animated {
        ui.separator();
        ui.small("⚠ объект анимируется — transform перезаписывается каждый кадр");
    }
    edits.apply(world, idx, session);
}

/// Вкладка «Физика» (PM3): тело/коллайдер/масса выделенного меша — те же
/// ObjectEdits/undo, что у прочих секций.
pub(crate) fn inspect_object_physics(
    ui: &mut egui::Ui,
    world: &mut World,
    idx: usize,
    session: &mut EditorSession,
) {
    let Some(obj) = world.instances.get(idx) else {
        return;
    };
    let mut edits = ObjectEdits::snapshot(obj, None);
    if !prefab_section(ui, world, session, idx) {
        return;
    }
    section_ui(ui, "obj_physics", "Физика", |ui| {
        physics_section(ui, world, &mut edits);
    });
    joints_section(ui, world, idx);
    edits.apply(world, idx, session);
}

/// Бейдж префаб-инстанса (14b) с кнопкой возврата ноды. false — нода
/// возвращена, кадр инспектора завершён.
fn prefab_section(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    idx: usize,
) -> bool {
    let Some(link) = world.link_of(world.instances[idx].id) else {
        return true;
    };
    // Обычные поля ниже правятся как у свободных объектов — история сама
    // уводит их в патчи (push_entity_edit).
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
    if ui.button("Вернуть ноду из префаба").clicked() {
        session.revert_entity(world, EntitySlot::Object(idx));
        return false;
    }
    ui.separator();
    true
}

/// Общая секция ноды у объекта: имя (переименование прыгуна не страшно:
/// анимация живёт по индексу), видимость (этап 24c: дубль глаза из
/// «Иерархии», та же undo), тип и id.
fn common_object_section(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    idx: usize,
    edits: &mut ObjectEdits,
) {
    ui.horizontal(|ui| {
        ui.label("Имя");
        edits.dirty_name |= ui
            .add(egui::TextEdit::singleline(&mut edits.name_edit).desired_width(150.0))
            .changed();
        let mut vis = world.instances[idx].enabled;
        if ui.checkbox(&mut vis, "Видимость").changed() {
            let slot = EntitySlot::Object(idx);
            let before_v = world.get_entity(slot);
            world.instances[idx].enabled = vis;
            world.touch();
            if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
                session.push_entity_edit(world, slot, b, a);
            }
        }
    });
    // Тени (38a): та же undo-механика, что у «Видимость».
    let mut shadows = world.instances[idx].instance.cast_shadows;
    if ui.checkbox(&mut shadows, "Отбрасывает тени").changed() {
        let slot = EntitySlot::Object(idx);
        let before_v = world.get_entity(slot);
        world.instances[idx].instance.cast_shadows = shadows;
        world.touch();
        if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
            session.push_entity_edit(world, slot, b, a);
        }
    }
    // Слой (ПР2): индекс в слоях проекта — в Play переводится в
    // collision_layer тела. Имена — из project.gproj, пустое — «Слой N».
    ui.horizontal(|ui| {
        ui.label("Слой");
        let before = edits.layer;
        egui::ComboBox::from_id_salt("obj_layer")
            .selected_text(world.project.layer_label(edits.layer as usize))
            .show_ui(ui, |ui| {
                for i in 0..crate::project::LAYER_COUNT {
                    ui.selectable_value(&mut edits.layer, i as u8, world.project.layer_label(i));
                }
            });
        if edits.layer != before {
            edits.dirty_layer = true;
        }
    });
    type_id_rows_ui(
        ui,
        type_label_of(EntitySlot::Object(idx)),
        world.instances[idx].id,
    );
    ui.add_space(4.0);
}

/// Трансформ: позиция, поворот X/Y/Z (в градусах — авторская единица
/// сцены), масштаб — со сбросами ⟳. Заголовок-секция рисует вызывающий.
fn transform_rows(ui: &mut egui::Ui, edits: &mut ObjectEdits) {
    edits.dirty_transform |= drag_vec3_reset(ui, "Позиция", &mut edits.pos, 0.05, Vec3::ZERO);
    edits.dirty_transform |= drag_vec3_reset(ui, "Поворот°", &mut edits.rot_deg, 1.0, Vec3::ZERO);
    edits.dirty_transform |= drag_vec3_reset(ui, "Масштаб", &mut edits.scale, 0.05, Vec3::ONE);
}

/// LOD-уровень (49c): «Авто» — выбор по экранному размеру; фиксация — для
/// проверки переходов и «вечных» объектов. Пин ссылки `#base_LODk` ставит
/// то же поле при спавне/загрузке; комбо его показывает.
fn lod_rows_ui(ui: &mut egui::Ui, world: &World, idx: usize, edits: &mut ObjectEdits) {
    let count = world
        .meshes
        .asset(world.instances[idx].instance.mesh)
        .lod_count();
    ui.horizontal(|ui| {
        ui.label("Уровень");
        let labels = ["Авто", "0 (детально)", "1", "2", "3 (грубо)"];
        let current = edits.lod_override.map_or(0, |k| (k as usize + 1).min(4));
        egui::ComboBox::from_id_salt("obj_lod_override")
            .selected_text(labels[current])
            .show_ui(ui, |ui| {
                let mut chosen = current;
                for (i, l) in labels.iter().enumerate().take(1 + count.min(4)) {
                    ui.selectable_value(&mut chosen, i, *l);
                }
                if chosen != current {
                    edits.lod_override = if chosen == 0 {
                        None
                    } else {
                        Some((chosen - 1) as u8)
                    };
                    edits.dirty_lod = true;
                }
            });
    });
    if count <= 1 {
        ui.label(egui::RichText::new("у ассета нет уровней детализации").weak());
    }
}

/// DragValue одного кастомного параметра по типу слова (42a): f32 —
/// дробная скорость, i32/u32 — целые. true — значение изменено.
fn custom_value_widget_ui(
    ui: &mut egui::Ui,
    kind: crate::world::ParamKind,
    value: &mut f32,
) -> bool {
    match kind {
        crate::world::ParamKind::F32 => ui.add(egui::DragValue::new(value).speed(0.01)).changed(),
        crate::world::ParamKind::I32 => {
            let mut as_i32 = *value as i32;
            let hit = ui
                .add(egui::DragValue::new(&mut as_i32).speed(0.2))
                .changed();
            *value = as_i32 as f32;
            hit
        }
        crate::world::ParamKind::U32 => {
            let mut as_u32 = *value as u32;
            let hit = ui
                .add(egui::DragValue::new(&mut as_u32).speed(0.2))
                .changed();
            *value = as_u32 as f32;
            hit
        }
    }
}

/// Строки значений набора кастомных параметров (42c поверхностного, 42d
/// материального): имя + DragValue, фолбэк — значения назначенного
/// материала-ассета (43), затем дефолты layout'а. true — что-то изменено
/// (вызывающий пишет dirty/undo).
fn custom_value_rows_ui(
    ui: &mut egui::Ui,
    params: &[crate::world::CustomParam],
    values: &mut BTreeMap<String, f32>,
    fallback: &BTreeMap<String, f32>,
) -> bool {
    let mut dirty = false;
    for p in params {
        let mut value = values
            .get(&p.name)
            .copied()
            .or_else(|| fallback.get(&p.name).copied())
            .unwrap_or(p.default);
        let changed = ui
            .horizontal(|ui| {
                ui.label(&p.name);
                custom_value_widget_ui(ui, p.kind, &mut value)
            })
            .inner;
        if changed {
            values.insert(p.name.clone(), value);
            dirty = true;
        }
    }
    dirty
}

/// PBR-строки материала-ассета .gmat (43): те же поля, что у inline-
/// материала; правки едет в ассет (все пользователи обновляются).
pub(crate) fn gmat_rows_ui(
    ui: &mut egui::Ui,
    m: &mut crate::graphon_material::GraphonMaterial,
) -> bool {
    let mut dirty = false;
    let mut albedo_srgb = srgb_of(glam::Vec3::new(m.albedo[0], m.albedo[1], m.albedo[2]));
    ui.horizontal(|ui| {
        ui.label("Albedo");
        if ui.color_edit_button_srgb(&mut albedo_srgb).changed() {
            let lin = lin_of(albedo_srgb);
            m.albedo = [lin.x, lin.y, lin.z];
            dirty = true;
        }
    });
    dirty |= drag_f32(ui, "Шероховатость", &mut m.roughness, 0.01);
    dirty |= drag_f32(ui, "Металличность", &mut m.metalness, 0.01);
    dirty |= drag_f32(ui, "Emissive", &mut m.emissive, 0.1);
    dirty |= drag_f32(ui, "Пропускание", &mut m.transmission, 0.01);
    dirty |= drag_f32(ui, "Сила просвета", &mut m.sss_gain, 0.01);
    dirty |= drag_f32(ui, "IOR", &mut m.ior, 0.01);
    dirty |= drag_f32(ui, "Срез альфы", &mut m.alpha_cutoff, 0.01);
    dirty |= ui.checkbox(&mut m.checker, "Шахматка").changed();
    dirty |= ui
        .checkbox(&mut m.transparent, "Прозрачный (стекло)")
        .changed();
    dirty
}

/// Строки слотов текстур материала-ассета (44d): правка пишет .gmat (тот
/// же цикл, что у PBR-строк — путь в ассете; слой доливается при
/// сохранении в load_material_asset). true — что-то изменено.
pub(crate) fn gmat_texture_rows_ui(
    ui: &mut egui::Ui,
    world: &World,
    m: &mut crate::graphon_material::GraphonMaterial,
) -> bool {
    let mut dirty = false;
    let slots: [(&str, usize); 4] = [
        ("Альбедо:", 0),
        ("Нормали:", 1),
        ("Металл-шерох.:", 2),
        ("Emissive:", 3),
    ];
    for (label, slot) in slots {
        let current = match slot {
            0 => m.texture.as_ref(),
            1 => m.texture_normal.as_ref(),
            2 => m.texture_mr.as_ref(),
            _ => m.texture_emissive.as_ref(),
        };
        let mut pick: Option<Option<String>> = None;
        ui.horizontal(|ui| {
            ui.label(label);
            let names = texture_slot_items(world);
            let selected = current
                .map(|t| t.path.clone())
                .unwrap_or_else(|| "нет".to_string());
            egui::ComboBox::from_id_salt(egui::Id::new(("gmat_tex_slot", slot)))
                .selected_text(selected)
                .show_ui(ui, |ui| {
                    if ui.selectable_label(current.is_none(), "(нет)").clicked() {
                        pick = Some(None);
                    }
                    for name in &names {
                        // В ассете путь хранится относительно корня ассетов.
                        let rel = name
                            .strip_prefix("assets/")
                            .map(str::to_string)
                            .unwrap_or_else(|| name.clone());
                        let is_current = current.is_some_and(|t| t.path == rel);
                        if ui.selectable_label(is_current, name).clicked() {
                            pick = Some(Some(rel));
                        }
                    }
                });
        });
        if let Some(change) = pick {
            let gesref = change.map(|rel| crate::scene::GesRef {
                uid: world.assets.uid_of(&rel).unwrap_or(0),
                path: rel,
            });
            match slot {
                0 => m.texture = gesref,
                1 => m.texture_normal = gesref,
                2 => m.texture_mr = gesref,
                _ => m.texture_emissive = gesref,
            }
            dirty = true;
        }
    }
    dirty
}

/// Цикл правки материала-ассета (43): снапшот с диска → сериализация →
/// запись → перезагрузка в мир → undo (сливается, как у .gsm).
pub(crate) fn save_material_asset(
    world: &mut World,
    session: &mut EditorSession,
    rel: &str,
    working: crate::graphon_material::GraphonMaterial,
) {
    let path = crate::gltf::resolve_asset_path(rel);
    let before = std::fs::read_to_string(&path).unwrap_or_default();
    let after = match working.to_gmat_string() {
        Ok(t) => t,
        Err(e) => {
            log::warn!("{rel}: {e}");
            return;
        }
    };
    if after == before {
        return;
    }
    if let Err(e) = std::fs::write(&path, &after) {
        log::warn!("запись {rel}: {e}");
        return;
    }
    if let Err(e) = world.load_material_asset(rel) {
        log::warn!("{e}");
    }
    session.push_material_asset(rel.to_string(), before, after);
}

/// Секция «Кастомные параметры» (42a): таблицы surface/material — имя,
/// тип, дефолт; правки пишутся в мир одной undo-командой (сливаются).
/// Смена layout перестраивает варианты шейдеров (extract хэширует layout).
fn custom_params_section(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let before = world.custom_params.clone();
    let mut working = before.clone();
    let mut add_to: Option<bool> = None; // Some(true)=surface, Some(false)=material
    let mut remove: Option<(bool, usize)> = None;
    for (surface, list) in [(true, &mut working.surface), (false, &mut working.material)] {
        let title = if surface {
            "Поверхности (Surface ID)"
        } else {
            "Материалы (Material ID)"
        };
        ui.small(title);
        let mut remove_local: Option<usize> = None;
        for (i, p) in list.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut p.name)
                        .desired_width(110.0)
                        .hint_text("имя"),
                );
                egui::ComboBox::from_id_salt((surface, i))
                    .selected_text(p.kind.as_str())
                    .width(52.0)
                    .show_ui(ui, |ui| {
                        for k in [
                            crate::world::ParamKind::F32,
                            crate::world::ParamKind::I32,
                            crate::world::ParamKind::U32,
                        ] {
                            ui.selectable_value(&mut p.kind, k, k.as_str());
                        }
                    });
                ui.add(egui::DragValue::new(&mut p.default).speed(0.1));
                if ui
                    .small_button("✕")
                    .on_hover_text("Удалить параметр")
                    .clicked()
                {
                    remove_local = Some(i);
                }
            });
        }
        if let Some(i) = remove_local {
            remove = Some((surface, i));
        }
        if ui.small_button("+ параметр").clicked() {
            add_to = Some(surface);
        }
        ui.add_space(2.0);
    }
    if let Some(surface) = add_to {
        let list = if surface {
            &mut working.surface
        } else {
            &mut working.material
        };
        let n = list.len();
        list.push(crate::world::CustomParam {
            name: format!("param_{}", n + 1),
            kind: crate::world::ParamKind::F32,
            default: 0.0,
        });
    }
    if let Some((surface, i)) = remove {
        let list = if surface {
            &mut working.surface
        } else {
            &mut working.material
        };
        list.remove(i);
    }
    // Применение: отличие от мира — undo (ползунки/добавления сливаются).
    if working != before {
        let mut errs = working.validate();
        if errs.is_empty() {
            world.custom_params = working.clone();
            world.touch();
            session.push_custom_params(before, working);
        } else {
            errs.truncate(3);
            ui.small(egui::RichText::new(errs.join("; ")).color(egui::Color32::LIGHT_RED));
        }
    }
}

/// Секция «Поверхности» (41d): слоты меша из SURF, статус оверрайда,
/// выбор поверхности (секции «Материал» ниже правят её), «Снять».
fn surfaces_section(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession, idx: usize) {
    section_ui(ui, "obj_surfaces", "Поверхности", |ui| {
        // Данные поверхностей собираются под заёмом мира (статусы могут
        // звать path_of), рисование и «Снять» — после (мутабельный мир).
        let rows: Vec<(String, String, bool)> = {
            let obj = &world.instances[idx];
            let asset = world.meshes.asset(obj.instance.mesh);
            (0..asset.surface_count())
                .map(|si| {
                    let name = asset
                        .surfaces
                        .get(si)
                        .map(|surf| surf.name.clone())
                        .unwrap_or_else(|| format!("surface_{si}"));
                    let desc = match obj.instance.surface_mats.get(&(si as u32)) {
                        Some(sm) if sm.material.shader != 0 => world
                            .assets
                            .path_of(sm.material.shader)
                            .map(|p| format!("инстанс/граф {p}"))
                            .unwrap_or_else(|| "граф".to_string()),
                        Some(_) => "PBR-оверрайд".to_string(),
                        None => "материал объекта".to_string(),
                    };
                    let overridden = obj.instance.surface_mats.contains_key(&(si as u32));
                    let desc = if obj.instance.surface_params.contains_key(&(si as u32)) {
                        format!("{desc} · параметры")
                    } else {
                        desc
                    };
                    (name, desc, overridden)
                })
                .collect()
        };
        for (si, (name, override_desc, overridden)) in rows.iter().enumerate() {
            let selected = session.selected_surface == Some(si as u32);
            ui.horizontal(|ui| {
                // Клик по строке — выбор поверхности (правки ниже идут ей);
                // выбор не снимается — «Материал» правит только поверхность.
                let label = if selected {
                    egui::RichText::new(format!("▶ {name}")).strong()
                } else {
                    egui::RichText::new(format!("   {name}"))
                };
                if ui.selectable_label(selected, label).clicked() {
                    session.selected_surface = Some(si as u32);
                    // Вспышка полигонов поверхности во вьюпорте: 5 с,
                    // гаснет последние 2 с (кривая — в снапшот-инъекции).
                    let obj = &world.instances[idx];
                    let asset = world.meshes.asset(obj.instance.mesh);
                    if let Some(verts) = super::session::surface_flash_verts(asset, si as u32) {
                        session.surface_flash = Some(super::session::SurfaceFlash {
                            object: obj.id,
                            verts,
                            started: std::time::Instant::now(),
                        });
                    }
                }
                ui.small(override_desc);
                if *overridden
                    && ui
                        .small_button("Снять")
                        .on_hover_text("Вернуть материал объекта")
                        .clicked()
                {
                    session.assign_surface_shader(world, idx, si as u32, 0);
                }
            });
        }
        ui.small("DnD .gsm/.gsg на вьюпорт — назначить выбранной поверхности");
    });
}

/// Результат пикера ассета: ничего / снять / выбран файл (rel от корня).
pub(crate) enum PickChange {
    None,
    Clear,
    Assign(String),
}

/// Файлы проекта заданных типов (rel от корня, по алфавиту) — перечень
/// для пикеров инспектора. Обход дерева выполняется, только пока список
/// открыт (закрытый ComboBox не сканирует диск).
fn project_asset_rels(kinds: &[crate::content_browser::AssetKind]) -> Vec<String> {
    use crate::content_browser::walk_files;
    let mut out = Vec::new();
    walk_files(
        std::path::Path::new(crate::content_browser::ROOT),
        "",
        &mut out,
    );
    let mut rels: Vec<String> = out
        .into_iter()
        .filter(|e| kinds.contains(&e.kind))
        .map(|e| e.rel)
        .collect();
    rels.sort();
    rels
}

/// Пикер ассета (44a): ComboBox «(нет)» + файлы проекта заданных типов.
/// Раньше назначение материала/графа было возможно только DnD на вьюпорт.
/// pub(crate): переиспользуется пикерами кривых панели «Частицы» (.gecv).
pub(crate) fn asset_pick_ui(
    ui: &mut egui::Ui,
    id_salt: egui::Id,
    kinds: &[crate::content_browser::AssetKind],
    current: Option<&str>,
) -> PickChange {
    asset_pick_ui_labeled(ui, id_salt, kinds, current, current)
}

/// Пикер с короткой подписью выбранного (полный rel — в hover и списке):
/// длинные пути раздували строку пикеров кривых шире узкой панели частиц
/// (ловушка egui-layout-guard 2a — эллипсис середины, как у sg_blackboard).
pub(crate) fn asset_pick_ui_labeled(
    ui: &mut egui::Ui,
    id_salt: egui::Id,
    kinds: &[crate::content_browser::AssetKind],
    current: Option<&str>,
    label: Option<&str>,
) -> PickChange {
    let mut change = PickChange::None;
    let combo = egui::ComboBox::from_id_salt(id_salt)
        .selected_text(label.unwrap_or("(нет)"))
        .show_ui(ui, |ui| {
            if ui.selectable_label(current.is_none(), "(нет)").clicked() {
                change = PickChange::Clear;
            }
            for rel in project_asset_rels(kinds) {
                if ui
                    .selectable_label(current == Some(rel.as_str()), &rel)
                    .clicked()
                {
                    change = PickChange::Assign(rel);
                }
            }
        });
    if let Some(rel) = current {
        combo.response.on_hover_text(rel);
    }
    change
}

/// PBR-строки материала (общие для секции «Материал» и мультиселекта
/// PM5): albedo-пикер, шероховатость, металличность, emissive,
/// пропускание, IOR, шахматка. true — что-то изменено.
/// Ключ библиотеки по rel от корня ассетов («textures/x.png» →
/// «assets/textures/x.png»).
fn texture_key_of(rel: &str) -> String {
    format!("{}/{}", crate::content_browser::ROOT, rel)
}

/// Слой текстуры по ключу: уже загружена — индекс, иначе PNG читается и
/// доливается в свою библиотеку (data — линейная, 44b). 0 — не получилось.
fn ensure_texture_layer(world: &mut World, key: &str, data: bool) -> u32 {
    let loaded = if data {
        world.textures_data.id_of(key)
    } else {
        world.textures.id_of(key)
    };
    if let Some(layer) = loaded {
        return layer;
    }
    let Ok((rgba, w, h, mips)) = crate::texture_import::load_texture_for_library(key) else {
        log::warn!("текстура {key}: файл не читается — слой не назначен");
        return 0;
    };
    let len = if data {
        std::sync::Arc::make_mut(&mut world.textures_data).push_mips(
            key.to_string(),
            &rgba,
            w,
            h,
            &mips,
        )
    } else {
        std::sync::Arc::make_mut(&mut world.textures).push_mips(key.to_string(), &rgba, w, h, &mips)
    };
    log::info!("текстура {key} добавлена в библиотеку (инспектор)");
    len
}

/// Список имён для слотового пикера: файлы PNG проекта + уже загруженные
/// слои, которых в проекте нет (процедурные).
fn texture_slot_items(world: &World) -> Vec<String> {
    let mut items = project_asset_rels(&[crate::content_browser::AssetKind::Texture]);
    let keys: Vec<String> = items.iter().map(|r| texture_key_of(r)).collect();
    for l in 1..world.textures.len() as u32 {
        let name = world.textures.name_of(l).to_string();
        if !keys.contains(&name) && !items.contains(&name) {
            items.push(name);
        }
    }
    for l in 1..world.textures_data.len() as u32 {
        let name = world.textures_data.name_of(l).to_string();
        if !keys.contains(&name) && !items.contains(&name) {
            items.push(name);
        }
    }
    items.sort();
    items
}

/// Слотовый пикер inline-материала (44d): ComboBox «(нет)» + текстуры
/// проекта; выбор лениво грузит слой. true — слой изменён.
fn inline_texture_slot_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    id_salt: egui::Id,
    label: &str,
    layer: &mut u32,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        let names = texture_slot_items(world);
        let selected = if *layer == 0 {
            "нет".to_string()
        } else if (*layer as usize) < world.textures.len() {
            world.textures.name_of(*layer).to_string()
        } else {
            world
                .textures_data
                .name_of(*layer - world.textures.len() as u32)
                .to_string()
        };
        egui::ComboBox::from_id_salt(id_salt)
            .selected_text(selected)
            .show_ui(ui, |ui| {
                if ui.selectable_label(*layer == 0, "(нет)").clicked() {
                    *layer = 0;
                    changed = true;
                }
                for name in &names {
                    // Выбранным помечается файловый ключ или слой с тем же именем.
                    let is_current = *layer != 0
                        && (world.textures.id_of(name) == Some(*layer)
                            || world.textures_data.id_of(name) == Some(*layer));
                    if ui.selectable_label(is_current, name).clicked() {
                        // data-библиотека — если имя известно только там.
                        let is_data = world.textures.id_of(name).is_none()
                            && world.textures_data.id_of(name).is_some();
                        let key = if name.starts_with("assets/") || name.starts_with("procedural:")
                        {
                            name.clone()
                        } else {
                            texture_key_of(name)
                        };
                        let new_layer = ensure_texture_layer(world, &key, is_data);
                        if new_layer != 0 {
                            *layer = new_layer;
                            changed = true;
                        }
                    }
                }
            });
    });
    changed
}

fn material_pbr_rows_ui(
    ui: &mut egui::Ui,
    mat: &mut graphon_render::snapshot::MaterialSnapshot,
    transparent: &mut bool,
) -> bool {
    let mut dirty = false;
    let mut albedo_srgb = srgb_of(mat.albedo);
    ui.horizontal(|ui| {
        ui.label("Albedo");
        if ui.color_edit_button_srgb(&mut albedo_srgb).changed() {
            dirty = true;
            mat.albedo = lin_of(albedo_srgb);
        }
    });
    dirty |= drag_f32(ui, "Шероховатость", &mut mat.roughness, 0.01);
    dirty |= drag_f32(ui, "Металличность", &mut mat.metalness, 0.01);
    dirty |= drag_f32(ui, "Emissive", &mut mat.emissive_intensity, 0.1);
    dirty |= drag_f32(ui, "Пропускание", &mut mat.transmission, 0.01);
    dirty |= drag_f32(ui, "Сила просвета", &mut mat.sss_gain, 0.01);
    dirty |= drag_f32(ui, "IOR", &mut mat.ior, 0.01);
    dirty |= drag_f32(ui, "Срез альфы", &mut mat.alpha_cutoff, 0.01);
    dirty |= ui.checkbox(&mut mat.checker, "Шахматка").changed();
    dirty |= ui.checkbox(transparent, "Прозрачный (стекло)").changed();
    dirty
}

/// Материал выделенной поверхности (41d): albedo через sRGB-пикер (в мире —
/// линейный), остальное — числовые поля; пикер и статус шейдер-графа (SG5).
/// Без оверрайда правится сидировка материалом объекта — первая правка
/// материализует оверрайд. Заголовок-секция рисует вызывающий.
fn material_section(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    idx: usize,
    edits: &mut ObjectEdits,
) {
    // Поверхность всегда выбрана (41d): PBR-строки и «Граф» правят её
    // оверрайд (или сидировку, пока оверрайда нет).
    if let Some((si, mut sm)) = edits.surface.clone() {
        // Материал-ассет (43): назначен — секция правит ассет (обновляются
        // все пользователи материала); строки PBR/«Граф» скрыты.
        let asset_fallback = if sm.material_asset != 0 {
            world
                .resolve_material_asset(sm.material_asset)
                .map(|a| a.material_params)
                .unwrap_or_default()
        } else {
            Default::default()
        };
        let mut removed = false;
        if sm.material_asset != 0 {
            if let Some(rel) = world.material_paths.get(&sm.material_asset).cloned() {
                ui.horizontal(|ui| {
                    ui.label("Материал:");
                    let materials = [crate::content_browser::AssetKind::Material];
                    match asset_pick_ui(
                        ui,
                        egui::Id::new(("surf_mat_pick", si)),
                        &materials,
                        Some(&rel),
                    ) {
                        PickChange::Assign(p) => match world.load_material_asset(&p) {
                            Ok(uid) => {
                                session.assign_surface_material(world, idx, si, uid);
                                removed = true;
                            }
                            Err(e) => log::warn!("материал «{p}»: {e}"),
                        },
                        PickChange::Clear => {
                            session.assign_surface_material(world, idx, si, 0);
                            removed = true;
                        }
                        PickChange::None => {}
                    }
                    if ui
                        .small_button("Снять")
                        .on_hover_text("Вернуть материал объекта")
                        .clicked()
                    {
                        session.assign_surface_material(world, idx, si, 0);
                        removed = true;
                    }
                });
                if let Some(mut working) = world.materials.get(&sm.material_asset).cloned() {
                    let mut dirty = gmat_texture_rows_ui(ui, world, &mut working);
                    dirty |= gmat_rows_ui(ui, &mut working);
                    if dirty {
                        save_material_asset(world, session, &rel, working);
                    }
                }
            }
        } else {
            // Пикер материала (44a): назначить .gmat поверхности прямо из
            // инспектора; ассетная ветка отрисуется со следующего кадра.
            let mut assigned = false;
            ui.horizontal(|ui| {
                ui.label("Материал:");
                let materials = [crate::content_browser::AssetKind::Material];
                if let PickChange::Assign(p) =
                    asset_pick_ui(ui, egui::Id::new(("surf_mat_pick", si)), &materials, None)
                {
                    match world.load_material_asset(&p) {
                        Ok(uid) => {
                            session.assign_surface_material(world, idx, si, uid);
                            assigned = true;
                        }
                        Err(e) => log::warn!("материал «{p}»: {e}"),
                    }
                }
            });
            if assigned {
                if let Some(slot) = world.instances.get(idx) {
                    match slot.instance.surface_mats.get(&si) {
                        Some(updated) => sm = updated.clone(),
                        None => edits.surface = None,
                    }
                }
                edits.dirty_surface = false;
                if let Some((_, sm_slot)) = edits.surface.as_mut() {
                    *sm_slot = sm;
                }
                return;
            }
            let mut transparent = sm.transparent;
            if material_pbr_rows_ui(ui, &mut sm.material, &mut transparent) {
                sm.transparent = transparent;
                edits.dirty_surface = true;
            }
            // Слоты текстур (44d): альбедо/emissive — цветная библиотека,
            // normal/MR — линейная data; слой 0 — «нет».
            if inline_texture_slot_ui(
                ui,
                world,
                egui::Id::new(("surf_inline_albedo", si)),
                "Текстура:",
                &mut sm.material.texture,
            ) {
                edits.dirty_surface = true;
            }
            if inline_texture_slot_ui(
                ui,
                world,
                egui::Id::new(("surf_inline_normal", si)),
                "Нормали:",
                &mut sm.material.texture_normal,
            ) {
                edits.dirty_surface = true;
            }
            if inline_texture_slot_ui(
                ui,
                world,
                egui::Id::new(("surf_inline_mr", si)),
                "Металл-шерох.:",
                &mut sm.material.texture_mr,
            ) {
                edits.dirty_surface = true;
            }
            if inline_texture_slot_ui(
                ui,
                world,
                egui::Id::new(("surf_inline_emissive", si)),
                "Emissive:",
                &mut sm.material.texture_emissive,
            ) {
                edits.dirty_surface = true;
            }
            // Пикер графа (44a): выбор шейдера (.gsg/.gsm/.wgsl) поверхности
            // из проекта — как у объекта было; статус назначенного ниже.
            let mut graph_assigned = false;
            ui.horizontal(|ui| {
                ui.label("Граф:");
                let shaders = [
                    crate::content_browser::AssetKind::ShaderGraph,
                    crate::content_browser::AssetKind::MaterialInstance,
                    crate::content_browser::AssetKind::ShaderCode,
                ];
                if sm.material.shader == 0 {
                    match asset_pick_ui(ui, egui::Id::new(("surf_shader_pick", si)), &shaders, None)
                    {
                        PickChange::Assign(rel) => match world.load_shader_any(&rel) {
                            Ok(uid) => {
                                session.assign_surface_shader(world, idx, si, uid);
                                graph_assigned = true;
                            }
                            Err(e) => log::warn!("шейдер «{rel}»: {e}"),
                        },
                        PickChange::Clear => {}
                        PickChange::None => {}
                    }
                    ui.label("нет");
                } else {
                    let path = world
                        .assets
                        .path_of(sm.material.shader)
                        .unwrap_or("<не в реестре>")
                        .to_string();
                    ui.label(path);
                    if ui
                        .small_button("Снять")
                        .on_hover_text("Вернуть материал объекта")
                        .clicked()
                    {
                        session.assign_surface_shader(world, idx, si, 0);
                        removed = true;
                    }
                }
            });
            if graph_assigned {
                // Шейдер перечитан из мира — обновим копию кадра.
                if let Some(slot) = world.instances.get(idx) {
                    match slot.instance.surface_mats.get(&si) {
                        Some(updated) => sm = updated.clone(),
                        None => edits.surface = None,
                    }
                }
                edits.dirty_surface = false;
                if let Some((_, sm_slot)) = edits.surface.as_mut() {
                    *sm_slot = sm;
                }
                return;
            }
        }
        // Кастомные параметры поверхности (42c): значения per-surface,
        // без оверрайда — дефолты layout'а «Мир → Кастомные параметры».
        if !world.custom_params.surface.is_empty() {
            ui.separator();
            ui.small("Кастомные параметры поверхности");
            let mut values = edits
                .surface_params
                .clone()
                .map(|(_, m)| m)
                .unwrap_or_default();
            let dirty = custom_value_rows_ui(
                ui,
                &world.custom_params.surface,
                &mut values,
                &BTreeMap::new(),
            );
            if dirty || ui.small_button("Сбросить параметры").clicked() {
                edits.surface_params = Some((si, values));
                edits.dirty_surface_params = true;
            }
        }
        // Значения материального набора (42d): оверрайд поверхности поверх
        // назначенного материала-ассета (43) или цепочки .gsm её шейдера.
        if !world.custom_params.material.is_empty() {
            ui.separator();
            ui.small("Кастомные параметры материала");
            if custom_value_rows_ui(
                ui,
                &world.custom_params.material,
                &mut sm.material_params,
                &asset_fallback,
            ) {
                edits.dirty_surface = true;
            }
            if ui.small_button("Сбросить параметры материала").clicked() {
                sm.material_params.clear();
                edits.dirty_surface = true;
            }
        }
        // Снимок кадра обновляется из мира: «Снять» мог убрать оверрайд.
        if removed {
            if let Some(slot) = world.instances.get(idx) {
                if slot.instance.surface_mats.get(&si).is_none() {
                    edits.surface = None;
                }
            }
            edits.dirty_surface = false;
        } else if let Some((_, sm_slot)) = edits.surface.as_mut() {
            *sm_slot = sm;
        }
        return;
    }
}

/// Список параметров назначенного шейдера (нет шейдера или uid вне
/// реестра — пусто). Материал-инстанс (SG17b) — параметры его корневого
/// графа. Общий для гейта заголовка и самих секций.
/// Параметры графа объекта с живой правкой (SG22h): если в панели
/// шейдер-графа открыт ТОТ ЖЕ ассет — список берётся из рабочей копии
/// (Blackboard), а не из сохранённого реестра мира — новые параметры
/// видны в свойствах объекта до Ctrl+S (как свойства материала в Unity
/// после правки графа). Инстанс-режим панели (.gsm) не считается: снarl
/// там держит родительский граф, таблицу оверрайдов правит сам .gsm.
fn object_graph_params_live(
    world: &World,
    session: &EditorSession,
    shader: u64,
) -> Vec<graphon_render::shader_graph::SgParam> {
    let panel = &session.shader_panel;
    if panel.instance_loaded.is_none() {
        if let Some(rel) = panel.loaded.as_deref() {
            if !rel.is_empty() && world.shader_uid_of(rel) == Some(shader) {
                // Рабочая копия панели поверх реестра (SG22h): правки
                // существующих параметров видны до Ctrl+S, новые —
                // дописываются в конец списка реестра.
                let mut merged = object_graph_params(world, shader);
                for p in &panel.params {
                    match merged.iter_mut().find(|m| m.name == p.name) {
                        Some(m) => *m = p.clone(),
                        None => merged.push(p.clone()),
                    }
                }
                return merged;
            }
        }
    }
    object_graph_params(world, shader)
}

fn object_graph_params(world: &World, shader: u64) -> Vec<graphon_render::shader_graph::SgParam> {
    if shader == 0 {
        return Vec::new();
    }
    // «Внутренние» параметры (exposed = false) в оверрайды не пробрасываются.
    let filter = |g: &graphon_render::shader_graph::ShaderGraph| {
        g.params.iter().filter(|p| p.exposed).cloned().collect()
    };
    if let Some(r) = world.resolve_material(shader) {
        return world
            .shader_graphs
            .get(&r.root_uid)
            .map(filter)
            .unwrap_or_default();
    }
    world
        .shader_graphs
        .get(&shader)
        .map(filter)
        .unwrap_or_default()
}

/// Параметры назначенного графа (SG9): виджеты поверх дефолтов ассета.
/// Переопределённое помечено «•», кнопка сброса убирает оверрайд.
/// Заголовок-секция рисует вызывающий (с гейтом по object_graph_params).
/// Шейдер передаёт вызывающий — разрешённый из назначенного .gmat или
/// inline (44a): гейт заголовка и тело должны видеть один и тот же uid,
/// иначе при .gmat заголовок есть, а строк нет.
fn sg_params_section(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &EditorSession,
    edits: &mut ObjectEdits,
    shader: u64,
) {
    use graphon_render::shader_graph::SgParamValue;
    let graph_params = object_graph_params_live(world, session, shader);
    if graph_params.is_empty() {
        return;
    }
    // Оверрайды пишутся поверхности (41d): без оверрайда — сидировка,
    // apply материализует её вместе со значениями.
    let Some((_si, sm)) = edits.surface.as_mut() else {
        return;
    };
    // Фолбэк строки: у инстанса — мердж цепочки (SG17b), у обычного графа —
    // дефолты (пустая карта).
    let fallbacks = world
        .effective_material(shader, &std::collections::BTreeMap::new())
        .1;
    let tex_names: Vec<String> = world.texture_names();
    for p in &graph_params {
        let overridden = sm.sg_params.contains_key(&p.name);
        let mut value = sm
            .sg_params
            .get(&p.name)
            .cloned()
            .or_else(|| fallbacks.get(&p.name).cloned())
            .unwrap_or_else(|| p.default.clone());
        let mut edit: Option<SgParamValue> = None;
        let mut reset = false;
        ui.horizontal(|ui| {
            ui.monospace(egui::RichText::new(if overridden { "•" } else { " " }).small());
            ui.label(&p.name);
            // SG22b: общий редактор значений (все типы + слайдер).
            if crate::sg_blackboard::param_value_ui(
                ui,
                egui::Id::new("sg_param").with(&p.name),
                &mut value,
                &tex_names,
                p.range,
                false,
                p.options.as_deref(),
            ) {
                edit = Some(value.clone());
            }
            if overridden && ui.small_button("сброс").clicked() {
                reset = true;
            }
        });
        if let Some(v) = edit {
            sm.sg_params.insert(p.name.clone(), v);
            edits.dirty_surface = true;
        }
        if reset {
            sm.sg_params.remove(&p.name);
            edits.dirty_surface = true;
        }
    }
}

/// Параметры материала-инстанса (SG17c): правки пишутся прямо в .gsm
/// (файл + мир + undo Command::MaterialInstance). • — оверрайд данного
/// .gsm; фолбэк строки — мердж цепочки выше.
fn instance_params_section(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    shader: u64,
) {
    use graphon_render::shader_graph::SgParamValue;
    let Some(mut inst) = world.material_instances.get(&shader).cloned() else {
        return;
    };
    let Some(rel) = world.material_instance_paths.get(&shader).cloned() else {
        return;
    };
    let resolved = world.resolve_material(shader);
    // Живая правка родительского графа (SG22h): открыт в панели — новые
    // параметры видны в таблице инстанса до сохранения.
    let graph_params = resolved
        .as_ref()
        .map(|r| r.root_uid)
        .map(|root| object_graph_params_live(world, session, root))
        .unwrap_or_default();
    let chain = resolved.map(|r| r.merged).unwrap_or_default();
    let tex_names: Vec<String> = world.texture_names();
    ui.horizontal(|ui| {
        if ui
            .small_button("Открыть инстанс")
            .on_hover_text("Таблица оверрайдов в панели графа")
            .clicked()
        {
            session.shader_editing = Some(rel.clone());
            session.shader_editor_open = true;
        }
        if ui.small_button("Открыть граф").clicked() {
            session.shader_editing = Some(inst.parent.path.clone());
            session.shader_editor_open = true;
        }
    });
    for p in &graph_params {
        let overridden = inst.params.contains_key(&p.name);
        let mut value = inst
            .params
            .get(&p.name)
            .cloned()
            .or_else(|| chain.get(&p.name).cloned())
            .unwrap_or_else(|| p.default.clone());
        let mut edit: Option<SgParamValue> = None;
        let mut reset = false;
        ui.horizontal(|ui| {
            ui.monospace(egui::RichText::new(if overridden { "•" } else { " " }).small());
            ui.label(&p.name);
            // SG22b: общий редактор значений (все типы + слайдер).
            if crate::sg_blackboard::param_value_ui(
                ui,
                egui::Id::new("gsm_param_ins").with(&p.name),
                &mut value,
                &tex_names,
                p.range,
                false,
                p.options.as_deref(),
            ) {
                edit = Some(value.clone());
            }
            if overridden && ui.small_button("сброс").clicked() {
                reset = true;
            }
        });
        if edit.is_some() || reset {
            // Снапшот «до» — с диска (мир мог отстать от ручной правки).
            let path = crate::gltf::resolve_asset_path(&rel);
            let before = std::fs::read_to_string(&path).unwrap_or_default();
            if reset {
                inst.params.remove(&p.name);
            } else if let Some(v) = edit {
                inst.params.insert(p.name.clone(), v);
            }
            let after = match inst.to_gsm_string() {
                Ok(t) => t,
                Err(e) => {
                    log::warn!("{rel}: {e}");
                    continue;
                }
            };
            if after != before {
                if let Err(e) = std::fs::write(&path, &after) {
                    log::warn!("запись {rel}: {e}");
                    continue;
                }
                if let Err(e) = world.load_material_instance(&rel) {
                    log::warn!("{e}");
                }
                session.push_material_instance(rel.clone(), before, after);
            }
        }
    }
    // Чужие параметры (SG22j): оверрайды вне корневого графа — рантайм
    // их не читает; предупреждение + чистка одной кнопкой.
    let unknown = world.unknown_instance_params(&inst);
    if !unknown.is_empty() {
        ui.colored_label(
            egui::Color32::from_rgb(0xe0, 0xa0, 0x40),
            format!(
                "Чужие параметры ({}): {} — рантайм не читает",
                unknown.len(),
                unknown.join(", ")
            ),
        );
        if ui
            .small_button("Убрать чужие")
            .on_hover_text("Удалить из .gsm и сохранить")
            .clicked()
        {
            for n in &unknown {
                inst.params.remove(n);
            }
            let path = crate::gltf::resolve_asset_path(&rel);
            let before = std::fs::read_to_string(&path).unwrap_or_default();
            if let Ok(after) = inst.to_gsm_string() {
                if after != before && std::fs::write(&path, &after).is_ok() {
                    if let Err(e) = world.load_material_instance(&rel) {
                        log::warn!("{e}");
                    }
                    session.push_material_instance(rel.clone(), before, after);
                }
            }
        }
    }
    // Значения материального набора (42d): тот же цикл записи в .gsm —
    // общие для всех пользователей материала, сильнее дефолтов layout'а,
    // слабее оверрайдов объектов/поверхностей.
    let mat_layout = world.custom_params.material.clone();
    if !mat_layout.is_empty() {
        ui.add_space(4.0);
        ui.label(egui::RichText::new("Кастомные параметры").weak());
        for p in &mat_layout {
            let overridden = inst.material_params.contains_key(&p.name);
            let mut value = inst
                .material_params
                .get(&p.name)
                .copied()
                .unwrap_or(p.default);
            let mut edit: Option<f32> = None;
            let mut reset = false;
            ui.horizontal(|ui| {
                ui.monospace(egui::RichText::new(if overridden { "•" } else { " " }).small());
                ui.label(&p.name);
                if custom_value_widget_ui(ui, p.kind, &mut value) {
                    edit = Some(value);
                }
                if overridden && ui.small_button("сброс").clicked() {
                    reset = true;
                }
            });
            if edit.is_some() || reset {
                // Снапшот «до» — с диска (мир мог отстать от ручной правки).
                let path = crate::gltf::resolve_asset_path(&rel);
                let before = std::fs::read_to_string(&path).unwrap_or_default();
                if reset {
                    inst.material_params.remove(&p.name);
                } else if let Some(v) = edit {
                    inst.material_params.insert(p.name.clone(), v);
                }
                let after = match inst.to_gsm_string() {
                    Ok(t) => t,
                    Err(e) => {
                        log::warn!("{rel}: {e}");
                        continue;
                    }
                };
                if after != before {
                    if let Err(e) = std::fs::write(&path, &after) {
                        log::warn!("запись {rel}: {e}");
                        continue;
                    }
                    if let Err(e) = world.load_material_instance(&rel) {
                        log::warn!("{e}");
                    }
                    session.push_material_instance(rel.clone(), before, after);
                }
            }
        }
    }
}

/// Визуальный скрипт (23b) и поведения (этап 23) в одной секции:
/// статус/снятие/открытие графа + список поведений с добавлением/удалением.
fn script_behaviors_section(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    idx: usize,
    edits: &mut ObjectEdits,
) {
    ui.horizontal(|ui| {
        ui.label("Скрипт:");
        match world.instances.get(idx).and_then(|o| o.behavior_graph) {
            None => {
                ui.label("нет (DnD .geb из браузера)");
            }
            Some(uid) => {
                let path = world
                    .assets
                    .path_of(uid)
                    .unwrap_or("<не в реестре>")
                    .to_string();
                ui.label(path);
                if ui.small_button("Снять").clicked() {
                    session.assign_behavior(world, idx, None);
                }
                if ui.small_button("Граф…").clicked() {
                    if let Some(rel) = world.behavior_graph_paths.get(&uid).cloned() {
                        session.behavior_editing = Some(rel);
                        session.behavior_editor_open = true;
                    }
                }
            }
        }
    });
    // Параметры скрипта (34d): переменные назначенного графа; оверрайд —
    // только отличия от стартовых значений .geb, как sg_params у материалов.
    if let Some(uid) = world.instances.get(idx).and_then(|o| o.behavior_graph) {
        if let Some(g) = world.behavior_graphs.get(&uid) {
            if !g.vars.is_empty() {
                ui.add_space(4.0);
                ui.label(egui::RichText::new("Параметры скрипта").weak());
                let mut dirty = false;
                for v in &g.vars {
                    let current = edits.script_params.get(&v.name).copied().unwrap_or(v.value);
                    let mut value = current;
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
                        }
                    });
                    if value != current {
                        if value == v.value {
                            edits.script_params.remove(&v.name);
                        } else {
                            edits.script_params.insert(v.name.clone(), value);
                        }
                        dirty = true;
                    }
                }
                if dirty {
                    edits.dirty_script_params = true;
                }
            }
        }
    }
    ui.add_space(4.0);
}

/// Строки физики (общие для вкладки «Физика» и мультиселекта PM5):
/// вид тела, коллайдер, размер, масса; добавление/снятие. true — изменено.
/// `scale` — мировой масштаб объекта (якоря): размер коллайдера без
/// оверрайда выводится из него, первая правка материализует `size`.
fn physics_rows_ui(
    ui: &mut egui::Ui,
    world: &World,
    physics: &mut Option<graphon_physics::BodyParams>,
    scale: Vec3,
) -> bool {
    let mut dirty = false;
    match physics.as_mut() {
        Some(params) => {
            use graphon_physics::{BodyKind, ColliderKind};
            ui.horizontal(|ui| {
                ui.label("Тело");
                let kinds = [
                    (BodyKind::Static, "static"),
                    (BodyKind::Dynamic, "dynamic"),
                    (BodyKind::Kinematic, "kinematic"),
                ];
                // changed() кнопки комбобокса при выборе пункта НЕ выставляется
                // (регресс: вид тела/коллайдера не менялся) — ловим на самих
                // selectable_value внутри попапа.
                let mut picked = false;
                egui::ComboBox::from_id_salt("phys_body")
                    .selected_text(
                        kinds
                            .iter()
                            .find(|(k, _)| *k == params.kind)
                            .map(|(_, t)| *t)
                            .unwrap_or("?"),
                    )
                    .show_ui(ui, |ui| {
                        for (k, t) in kinds {
                            picked |= ui.selectable_value(&mut params.kind, k, t).changed();
                        }
                    });
                dirty |= picked;
            });
            ui.horizontal(|ui| {
                ui.label("Коллайдер");
                let shapes = [
                    (ColliderKind::Box, "box"),
                    (ColliderKind::Sphere, "sphere"),
                    (ColliderKind::Capsule, "capsule"),
                    (ColliderKind::Cylinder, "cylinder"),
                    (ColliderKind::Cone, "cone"),
                    (ColliderKind::Hull, "hull"),
                    (ColliderKind::Mesh, "mesh"),
                ];
                let mut picked = false;
                egui::ComboBox::from_id_salt("phys_collider")
                    .selected_text(
                        shapes
                            .iter()
                            .find(|(k, _)| *k == params.collider)
                            .map(|(_, t)| *t)
                            .unwrap_or("?"),
                    )
                    .show_ui(ui, |ui| {
                        for (k, t) in shapes {
                            picked |= ui.selectable_value(&mut params.collider, k, t).changed();
                        }
                    });
                dirty |= picked;
            });
            dirty |= collider_size_ui(ui, params.collider, &mut params.size, scale);
            dirty |= drag_f32(ui, "Масса", &mut params.mass, 0.1);
            // 52b: авторские трение/упругость; «↺» — назад к дефолту
            // (None: трение 0.2 движка, упругость 0).
            dirty |= drag_opt_f32(
                ui,
                "Трение",
                &mut params.friction,
                graphon_physics::FRICTION,
                0.01,
            );
            dirty |= drag_opt_f32(ui, "Упругость", &mut params.restitution, 0.0, 0.01);
            // Сенсор/триггер: события столкновений fire, сопротивления нет.
            ui.horizontal(|ui| {
                ui.label("Сенсор");
                if ui
                    .checkbox(&mut params.sensor, "триггер (пропускает насквозь)")
                    .changed()
                {
                    dirty = true;
                }
            });
            if ui.button("Убрать физику").clicked() {
                *physics = None;
                dirty = true;
            }
            ui.small(if world.playing {
                "симуляция идёт (Play) — тела в play_physics"
            } else {
                "симуляция — только в Play"
            });
        }
        None => {
            ui.small("сущность вне симуляции");
            if ui.button("＋ Физика (static box)").clicked() {
                *physics = Some(graphon_physics::BodyParams::default());
                dirty = true;
            }
        }
    }
    dirty
}

/// Физика (этап 22): вид тела, коллайдер, размер, масса; добавление/снятие —
/// те же undo-команды, что у прочих полей (push_entity_edit).
/// Заголовок-секция рисует вызывающий.
fn physics_section(ui: &mut egui::Ui, world: &mut World, edits: &mut ObjectEdits) {
    let mut physics = edits.physics;
    if physics_rows_ui(ui, world, &mut physics, edits.scale) {
        edits.dirty_physics = true;
    }
    edits.physics = physics;
}

/// Блок авторского размера коллайдера (визуальное редактирование физики):
/// None — размер выводится из масштаба ноды (числа показаны, но серые
/// по смыслу «выведенные»), Some — оверрайд; то же поле тянут ручки во
/// вьюпорте. `derived` — размер из масштаба
/// ([`graphon_physics::derived_size`]). У mesh нет блока — размер из
/// запечённой геометрии. true — изменено.
fn collider_size_ui(
    ui: &mut egui::Ui,
    collider: graphon_physics::ColliderKind,
    size: &mut Option<[f32; 3]>,
    scale: Vec3,
) -> bool {
    use graphon_physics::ColliderKind;
    if collider == ColliderKind::Mesh || collider == ColliderKind::Hull {
        ui.horizontal(|ui| {
            ui.weak("Размер");
            ui.weak(if collider == ColliderKind::Mesh {
                "из меша"
            } else {
                "оболочка из меша"
            });
        });
        return false;
    }
    let derived = graphon_physics::derived_size(collider, scale);
    let mut changed = false;
    // Подписи строк: box — три оси, sphere — радиус, capsule/cylinder/cone —
    // радиус и полувысота (компоненты size: x — радиус, y — полувысота).
    let rows: &[(&str, usize)] = match collider {
        ColliderKind::Box => &[("X", 0), ("Y", 1), ("Z", 2)],
        ColliderKind::Sphere => &[("Радиус", 0)],
        ColliderKind::Capsule | ColliderKind::Cylinder | ColliderKind::Cone => {
            &[("Радиус", 0), ("Полувысота", 1)]
        }
        ColliderKind::Mesh | ColliderKind::Hull => unreachable!("mesh/hull отсечены выше"),
    };
    for (label, i) in rows {
        ui.horizontal(|ui| {
            ui.label(*label);
            let mut v = size.unwrap_or(derived)[*i];
            if ui
                .add(egui::DragValue::new(&mut v).speed(0.02).min_decimals(2))
                .changed()
            {
                let mut s = size.unwrap_or(derived);
                s[*i] = v.max(1e-3);
                *size = Some(s);
                changed = true;
            }
        });
    }
    if size.is_some() {
        if ui
            .small_button("↺ из масштаба")
            .on_hover_text("снять авторский размер — коллайдер снова из масштаба ноды")
            .clicked()
        {
            *size = None;
            changed = true;
        }
    } else {
        ui.weak("размер из масштаба — тянутся ручками во вьюпорте");
    }
    changed
}

/// ─── Джойнты (52e) ──────────────────────────────────────────────────────────

/// Вид связи по тегу комбобокса; Revolute сохраняет ось/лимиты прежнего
/// значения, при переходе из другого вида — ось Z без лимитов. Теги —
/// подписи на языке пользователя (не внутренние имена Rust-вариантов).
fn joint_kind_from_tag(tag: &str, prev: graphon_physics::JointKind) -> graphon_physics::JointKind {
    use graphon_physics::JointKind;
    match tag {
        "Жёсткая" => JointKind::Fixed,
        "Шаровая" => JointKind::Spherical,
        "Шарнирная" => match prev {
            JointKind::Revolute { axis, limits } => JointKind::Revolute { axis, limits },
            _ => JointKind::Revolute {
                axis: Vec3::Z,
                limits: None,
            },
        },
        _ => prev,
    }
}

fn joint_kind_tag(kind: graphon_physics::JointKind) -> &'static str {
    use graphon_physics::JointKind;
    match kind {
        JointKind::Fixed => "Жёсткая",
        JointKind::Revolute { .. } => "Шарнирная",
        JointKind::Spherical => "Шаровая",
    }
}

/// Секция «Связи» выделенного тела: связи касаются сцены целиком
/// (world.physics_joints), правка без undo — как гравитация (настройки
/// сцены). Связи живут в .ges (`physics.joints:`), в Play заводятся
/// в start_play.
fn joints_section(ui: &mut egui::Ui, world: &mut World, idx: usize) {
    use graphon_physics::JointKind;
    let Some(obj) = world.instances.get(idx) else {
        return;
    };
    let self_id = obj.id;
    let names: std::collections::HashMap<u64, String> = world
        .instances
        .iter()
        .map(|o| (o.id, o.name.clone()))
        .collect();
    let candidates: Vec<(u64, String)> = world
        .instances
        .iter()
        .filter(|o| o.physics.is_some() && o.id != self_id)
        .map(|o| (o.id, o.name.clone()))
        .collect();
    // Копии касающихся связей (PhysicsJoint — Copy): имена и правки без
    // конфликта заёмов, запись — по индексу.
    let touched: Vec<(usize, crate::world::PhysicsJoint)> = world
        .physics_joints
        .iter()
        .enumerate()
        .filter(|(_, j)| j.a == self_id || j.b == self_id)
        .map(|(i, j)| (i, *j))
        .collect();

    section_ui(ui, "obj_joints", "Связи", |ui| {
        let mut dirty = false;
        let mut delete: Option<usize> = None;
        let mut add_other: Option<u64> = None;
        if touched.is_empty() {
            ui.small(if candidates.is_empty() {
                "нет других тел с физикой"
            } else {
                "связей нет"
            });
        }
        for (ji, j0) in &touched {
            let other = if j0.a == self_id { j0.b } else { j0.a };
            let self_name = names.get(&self_id).cloned().unwrap_or_default();
            let other_name = names
                .get(&other)
                .cloned()
                .unwrap_or_else(|| format!("#{other}"));
            ui.horizontal(|ui| {
                ui.label(format!("→ «{other_name}»"));
                let mut tag_picked = false;
                let mut tag = joint_kind_tag(j0.kind).to_string();
                egui::ComboBox::from_id_salt(format!("joint_kind_{ji}"))
                    .selected_text(&tag)
                    .show_ui(ui, |ui| {
                        for t in ["Жёсткая", "Шарнирная", "Шаровая"] {
                            tag_picked |= ui
                                .selectable_value(&mut tag, t.to_string(), t)
                                .changed();
                        }
                    });
                if tag_picked {
                    if let Some(j) = world.physics_joints.get_mut(*ji) {
                        j.kind = joint_kind_from_tag(&tag, j0.kind);
                    }
                    dirty = true;
                }
                if ui
                    .small_button("✕")
                    .on_hover_text("Удалить связь")
                    .clicked()
                {
                    delete = Some(*ji);
                }
            });
            let Some(j) = world.physics_joints.get_mut(*ji) else {
                continue;
            };
            // Якоря: свой и чужой — подписаны именами тел (порядок зависит
            // от того, с какой стороны выделено).
            let (a_self, a_other) = if j0.a == self_id {
                (&mut j.anchor_a, &mut j.anchor_b)
            } else {
                (&mut j.anchor_b, &mut j.anchor_a)
            };
            dirty |= drag_vec3(ui, &format!("Якорь «{self_name}»"), a_self, 0.05);
            dirty |= drag_vec3(ui, &format!("Якорь «{other_name}»"), a_other, 0.05);
            if let JointKind::Revolute { axis, limits } = &mut j.kind {
                dirty |= drag_vec3(ui, "Ось", axis, 0.05);
                let mut has = limits.is_some();
                if ui.checkbox(&mut has, "Лимиты").changed() {
                    *limits = if has { Some((-1.0, 1.0)) } else { None };
                    dirty = true;
                }
                if let Some((min, max)) = limits {
                    dirty |= drag_f32(ui, "Мин, рад", min, 0.02);
                    dirty |= drag_f32(ui, "Макс, рад", max, 0.02);
                }
            }
            ui.add_space(2.0);
        }
        // Новая связь: выбор второй стороны из тел с физикой.
        if !candidates.is_empty() {
            ui.horizontal(|ui| {
                ui.label("＋ Джойнт с…");
                egui::ComboBox::from_id_salt("joint_add")
                    .selected_text("выбрать тело")
                    .show_ui(ui, |ui| {
                        for (id, name) in &candidates {
                            if ui.selectable_label(false, name).clicked() {
                                add_other = Some(*id);
                            }
                        }
                    });
            });
        }
        if let Some(other) = add_other {
            world.physics_joints.push(crate::world::PhysicsJoint {
                a: self_id,
                b: other,
                kind: JointKind::Fixed,
                anchor_a: Vec3::ZERO,
                anchor_b: Vec3::ZERO,
            });
            dirty = true;
        }
        if let Some(d) = delete {
            world.physics_joints.remove(d);
            dirty = true;
        }
        if dirty {
            world.touch();
        }
    });
}

/// sRGB-байты пикера → линейный цвет мира.
pub(crate) fn lin_of(c: [u8; 3]) -> Vec3 {
    Vec3::new(
        srgb2lin(c[0] as f32 / 255.0),
        srgb2lin(c[1] as f32 / 255.0),
        srgb2lin(c[2] as f32 / 255.0),
    )
}

/// Линейный цвет мира → sRGB-байты пикера.
pub(crate) fn srgb_of(c: Vec3) -> [u8; 3] {
    [
        (lin2srgb(c.x).clamp(0.0, 1.0) * 255.0).round() as u8,
        (lin2srgb(c.y).clamp(0.0, 1.0) * 255.0).round() as u8,
        (lin2srgb(c.z).clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

/// Один DragValue для f32. Возвращает true при изменении.
pub(crate) fn drag_f32(ui: &mut egui::Ui, label: &str, v: &mut f32, speed: f32) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        changed |= ui.add(egui::DragValue::new(v).speed(speed)).changed();
    });
    changed
}

/// DragValue для Option<f32> (52b): None показывается как дефолт, drag
/// задаёт Some, «↺» возвращает None. true — изменено.
fn drag_opt_f32(
    ui: &mut egui::Ui,
    label: &str,
    v: &mut Option<f32>,
    default: f32,
    speed: f32,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        let mut tmp = v.unwrap_or(default);
        if ui
            .add(egui::DragValue::new(&mut tmp).speed(speed))
            .changed()
        {
            *v = Some(tmp);
            changed = true;
        }
        if ui.small_button("↺").clicked() && v.is_some() {
            *v = None;
            changed = true;
        }
    });
    changed
}

// ─── Иконки плавающих окон (этап 12) ────────────────────────────────────────

#[cfg(test)]
mod sg22h_live_params {
    use super::*;

    /// SG22h: панель с открытым графом объекта — параметры берутся из
    /// рабочей копии (новый параметр виден до Ctrl+S); чужой граф/инстанс-
    /// режим — из реестра мира.
    #[test]
    fn live_params_prefer_open_panel_copy() {
        let rel = "shader_graphs/live_t.gsg";
        let mut world = crate::world::World::new();
        let mut g = graphon_render::ShaderGraph::new_surface("живой");
        g.params.push(graphon_render::shader_graph::SgParam {
            name: "сохранённый".into(),
            default: graphon_render::shader_graph::SgParamValue::Scalar(1.0),
            is_static: false,
            range: None,
            exposed: true,
            options: None,
        });
        let uid: u64 = 0xF22_0000_0000_0001;
        world.shader_graphs.insert(uid, g);
        world.shader_graph_paths.insert(uid, rel.to_string());

        let mut session = crate::editor::test_session();
        session.shader_panel.loaded = Some(rel.to_string());
        // Рабочая копия: +1 параметр, ещё не сохранён.
        session
            .shader_panel
            .params
            .push(graphon_render::shader_graph::SgParam {
                name: "живой".into(),
                default: graphon_render::shader_graph::SgParamValue::Scalar(0.5),
                is_static: false,
                range: None,
                exposed: true,
                options: None,
            });

        // Тот же граф: живой список (2 параметра).
        let live = object_graph_params_live(&world, &session, uid);
        assert_eq!(live.len(), 2, "{live:?}");
        assert_eq!(live[1].name, "живой");
        // Реестр без панели — 1 параметр (регресс старого пути).
        let mut other = crate::editor::test_session();
        other.shader_panel.loaded = None;
        assert_eq!(object_graph_params_live(&world, &other, uid).len(), 1);
        // Инстанс-режим панели не подменяет список.
        let mut inst = crate::editor::test_session();
        inst.shader_panel.loaded = Some(rel.to_string());
        inst.shader_panel.instance_loaded = Some("shader_graphs/x.gsm".into());
        assert_eq!(object_graph_params_live(&world, &inst, uid).len(), 1);
        // Чужой uid — из реестра.
        assert_eq!(object_graph_params_live(&world, &session, 12345).len(), 0);
    }
}

#[cfg(test)]
mod joints_section_logic {
    use super::*;

    /// 52e: тег комбобокса → вид связи. Revolute сохраняет ось/лимиты
    /// прежнего revolute; переход от fixed/spherical — ось Z без лимитов.
    #[test]
    fn joint_kind_tag_mapping() {
        use graphon_physics::JointKind;
        assert_eq!(
            joint_kind_from_tag("Жёсткая", JointKind::Spherical),
            JointKind::Fixed
        );
        let rev = JointKind::Revolute {
            axis: Vec3::X,
            limits: Some((-2.0, 2.0)),
        };
        assert_eq!(
            joint_kind_from_tag("Шарнирная", rev),
            rev,
            "ось/лимиты сохранены"
        );
        assert_eq!(
            joint_kind_from_tag("Шарнирная", JointKind::Fixed),
            JointKind::Revolute {
                axis: Vec3::Z,
                limits: None
            },
            "новый revolute — ось Z без лимитов"
        );
        assert_eq!(joint_kind_tag(rev), "Шарнирная");
        assert_eq!(joint_kind_tag(JointKind::Spherical), "Шаровая");
    }
}

#[cfg(test)]
mod negative_scale {
    use super::*;

    /// Репорт: отрицательный масштаб в «Параметрах» — объект исчезает,
    /// поля уходят в мусор (-inf/NaN), сброс не работает. Механика: ввод
    /// «-0.5» egui парсит ПО промежуточное «-0» — нулевая ось делает
    /// матрицу вырожденной, декомпозиция даёт NaN-поворот, и он навсегда
    /// едет в каждый следующий apply. trs зажимает модуль масштаба, поэтому
    /// весь цикл (ввод через 0 → зеркало −0.5 → сброс ⟳) остаётся конечным.
    #[test]
    fn inspector_cycle_keeps_negative_scale_finite() {
        let mut session = crate::editor::test_session();
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        world.update(1.0 / 60.0);
        assert!(world.instances.len() > 1);
        let idx = 1;
        session.selected = Some(idx);

        // Кадр 1: промежуточный парс «-0» — нулевой масштаб по X.
        {
            let obj = world.instances[idx].clone();
            let mut edits = ObjectEdits::snapshot(&obj, None);
            edits.scale = vec3(0.0, 1.0, 1.0);
            edits.dirty_transform = true;
            edits.apply(&mut world, idx, &mut session);
        }
        world.update(1.0 / 60.0);

        // Кадр 2: поля, снятые с объекта, конечны (без зажима здесь был бы
        // NaN-поворот, который дальше ехал бы в каждый apply).
        let (p1, r1, s1) = decompose_trs(world.instances[idx].instance.transform);
        assert!(
            p1.is_finite() && r1.is_finite() && s1.is_finite(),
            "после нулевого масштаба поля не конечны: pos={p1:?} rot={r1:?} scale={s1:?}"
        );

        // Кадр 2 (продолжение): пользователь дописал «.5» — зеркало −0.5.
        {
            let obj = world.instances[idx].clone();
            let mut edits = ObjectEdits::snapshot(&obj, None);
            edits.scale = vec3(-0.5, 1.0, 1.0);
            edits.dirty_transform = true;
            edits.apply(&mut world, idx, &mut session);
        }
        world.update(1.0 / 60.0);
        let (_, _, s2) = decompose_trs(world.instances[idx].instance.transform);
        assert!(
            (s2.x + 0.5).abs() < 1e-6,
            "зеркало потерялось: scale={s2:?}"
        );

        // Кадр 3: сброс ⟳ «Масштаб» — объект обязан вернуться к единичному.
        {
            let obj = world.instances[idx].clone();
            let mut edits = ObjectEdits::snapshot(&obj, None);
            edits.scale = Vec3::ONE;
            edits.dirty_transform = true;
            edits.apply(&mut world, idx, &mut session);
        }
        world.update(1.0 / 60.0);
        let (_, r3, s3) = decompose_trs(world.instances[idx].instance.transform);
        assert!(
            r3.is_finite() && s3.abs_diff_eq(Vec3::ONE, 1e-6),
            "после сброса мусор: rot={r3:?} scale={s3:?}"
        );
    }

    /// decompose_trs на вырожденной матрице (чужой путь мог записать ноль)
    /// обязан дать конечные поля, а не NaN.
    #[test]
    fn decompose_singular_matrix_is_finite() {
        let m = trs(vec3(1.0, 2.0, 3.0), Vec3::ZERO, vec3(0.0, 1.0, 1.0));
        let (p, r, s) = decompose_trs(m);
        assert!(
            p.is_finite() && r.is_finite() && s.is_finite(),
            "{p:?} {r:?} {s:?}"
        );
    }
}

#[cfg(test)]
mod fog_section_guard {
    use super::*;

    /// Страж видимости секции «Туманные объёмы» (egui-layout-guard): тело
    /// рисует оба состояния списка (пусто — кнопка создания; с объёмом —
    /// выбор + поля). Опорные подписи — снизу сгиба («Создать…»/«Плотность»).
    #[test]
    fn fog_volumes_section_visible_headless() {
        let mut session = crate::editor::test_session();
        let mut world = World::from_scene(&crate::scene::SceneData::empty());
        let ctx = egui::Context::default();
        let run = |world: &mut World, session: &mut EditorSession| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    fog_volumes_section_ui(ui, world, session);
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        // Пустой список: подсказка + кнопка создания (низ секции).
        for needle in ["Туманных объёмов нет", "Создать туманный объём"] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "пустой список: «{needle}» пропал: {texts:?}"
            );
        }
        // С объёмом: выбор, геометрия, цвет, плотность (низ секции).
        world.fog_volumes.push(default_fog_volume());
        session.fog_volume_selected = 0;
        for needle in ["Центр", "Радиус", "Цвет", "Плотность"] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "с объёмом: «{needle}» пропал: {texts:?}"
            );
        }
    }
}
