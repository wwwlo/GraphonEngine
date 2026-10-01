//! Инспектор «Сведения»: inspect_* по типам сущностей, виджеты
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
    let Some(g) = world.groups.get(gi) else { return };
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
    ui.horizontal(|ui| {
        ui.label("Имя");
        dirty_name |= ui
            .add(egui::TextEdit::singleline(&mut name_edit).desired_width(150.0))
            .changed();
    });

    ui.separator();
    ui.label("Трансформ");
    dirty_transform |= drag_vec3(ui, "Позиция", &mut pos, 0.05);
    dirty_transform |= drag_vec3(ui, "Поворот°", &mut rot_deg, 1.0);
    dirty_transform |= drag_vec3(ui, "Масштаб", &mut scale, 0.05);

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
    let Some(before_v) = world.get_entity(slot) else { return };
    world.set_entity(slot, EntityValue::Group(after.clone()));
    world.recompute_hierarchy();
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::Group(after));
}


/// Инспектор точечного света (этап 26): имя/позиция/цвет/интенсивность/
/// радиус через слот; полный список правок — панель «Освещение».
pub(crate) fn inspect_light(
    ui: &mut egui::Ui,
    world: &mut World,
    li: usize,
    session: &mut EditorSession,
) {
    let Some(light) = world.lights.get(li) else { return };
    if prefab_badge_ui(ui, world, session, light.id, EntitySlot::Light(li)) {
        return;
    }
    let before = world.lights[li].clone();
    let mut name_edit = before.name.clone();
    let mut pos = before.position;
    let mut color = srgb_of(before.color);
    let mut intensity = before.intensity;
    let mut radius = before.radius;

    let mut dirty = name_edit_ui(ui, &mut name_edit);
    ui.separator();
    ui.label("Свет");
    dirty |= drag_vec3(ui, "Позиция", &mut pos, 0.05);
    ui.horizontal(|ui| {
        ui.label("Цвет");
        dirty |= ui.color_edit_button_srgb(&mut color).changed();
    });
    dirty |= drag_f32(ui, "Интенсивность", &mut intensity, 0.1);
    dirty |= drag_f32(ui, "Радиус", &mut radius, 0.1);
    ui.add_space(4.0);
    ui.small("тонкая настройка — панель «Освещение»");

    if !dirty {
        return;
    }
    let mut after = before.clone();
    after.name = name_edit;
    after.position = pos;
    after.color = lin_of(color);
    after.intensity = intensity;
    after.radius = radius;
    let slot = EntitySlot::Light(li);
    let Some(before_v) = world.get_entity(slot) else { return };
    world.set_entity(slot, EntityValue::Light(after.clone()));
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::Light(after));
}

/// Инспектор эмиттера звука (этап 26): имя/позиция/гейн/питч/луп;
/// привязанный эмиттер позицию наследует. Полная настройка — панель «Звук».
pub(crate) fn inspect_emitter(
    ui: &mut egui::Ui,
    world: &mut World,
    ei: usize,
    session: &mut EditorSession,
) {
    let Some(em) = world.emitters.get(ei) else { return };
    if prefab_badge_ui(ui, world, session, em.id, EntitySlot::Emitter(ei)) {
        return;
    }
    let before = world.emitters[ei].clone();
    let mut name_edit = before.name.clone();
    let mut pos = before.pos;
    let mut gain = before.gain;
    let mut pitch = before.pitch;
    let mut looping = before.looping;

    let mut dirty = name_edit_ui(ui, &mut name_edit);
    ui.separator();
    ui.label("Буфер");
    ui.small(&before.buffer);
    ui.separator();
    ui.label("Позиция");
    if let Some(host) = attach_host_name(world, before.attach) {
        ui.small(format!("привязан к «{host}» — едет с хозяином"));
    } else {
        dirty |= drag_vec3(ui, "Позиция", &mut pos, 0.05);
    }
    ui.label("Голос");
    dirty |= drag_f32(ui, "Громкость", &mut gain, 0.02);
    dirty |= drag_f32(ui, "Питч", &mut pitch, 0.02);
    dirty |= ui.checkbox(&mut looping, "Зациклен").changed();
    ui.add_space(4.0);
    ui.small("тонкая настройка — панель «Звук»");

    if !dirty {
        return;
    }
    let mut after = before.clone();
    after.name = name_edit;
    after.pos = pos;
    after.gain = gain;
    after.pitch = pitch;
    after.looping = looping;
    let slot = EntitySlot::Emitter(ei);
    let Some(before_v) = world.get_entity(slot) else { return };
    world.set_entity(slot, EntityValue::Emitter(after.clone()));
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::Emitter(after));
}

/// Инспектор партикл-системы (этап 26): имя и позиция; поведение системы
/// правится в панели «Частицы» (Ctrl+P).
pub(crate) fn inspect_particles(
    ui: &mut egui::Ui,
    world: &mut World,
    pi: usize,
    session: &mut EditorSession,
) {
    let Some(node) = world.particles.get(pi) else { return };
    if prefab_badge_ui(ui, world, session, node.id, EntitySlot::Particles(pi)) {
        return;
    }
    let before = world.particles[pi].clone();
    let mut name_edit = before.name.clone();
    let mut pos = before.pos;

    let mut dirty = name_edit_ui(ui, &mut name_edit);
    ui.separator();
    ui.label("Позиция");
    if let Some(host) = attach_host_name(world, before.attach) {
        ui.small(format!("привязана к «{host}» — едет с хозяином"));
    } else {
        dirty |= drag_vec3(ui, "Позиция", &mut pos, 0.05);
    }
    ui.add_space(4.0);
    ui.small("редактор системы — панель «Частицы» (Ctrl+P)");

    if !dirty {
        return;
    }
    let mut after = before.clone();
    after.name = name_edit;
    after.pos = pos;
    let slot = EntitySlot::Particles(pi);
    let Some(before_v) = world.get_entity(slot) else { return };
    world.set_entity(slot, EntityValue::Particles(after.clone()));
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::Particles(after));
}

/// Инспектор декали (этап 26): позиция/масштаб пятна/цвет/непрозрачность.
pub(crate) fn inspect_decal(
    ui: &mut egui::Ui,
    world: &mut World,
    di: usize,
    session: &mut EditorSession,
) {
    let Some(_) = world.decals.get(di) else { return };
    if prefab_badge_ui(ui, world, session, *world.decal_ids.get(di).unwrap_or(&0), EntitySlot::Decal(di)) {
        return;
    }
    let before = world.decals[di];
    let (mut pos, rot, mut scale) = decompose_trs(before.model);
    let mut color = srgb_of(before.color);
    let mut alpha = before.alpha;
    let mut roughness = before.roughness;

    ui.separator();
    ui.label("Пятно");
    let mut dirty = false;
    dirty |= drag_vec3(ui, "Позиция", &mut pos, 0.05);
    dirty |= drag_vec3(ui, "Диаметр", &mut scale, 0.05);
    ui.horizontal(|ui| {
        ui.label("Цвет");
        dirty |= ui.color_edit_button_srgb(&mut color).changed();
    });
    dirty |= drag_f32(ui, "Плотность", &mut alpha, 0.02);
    dirty |= drag_f32(ui, "Шероховатость", &mut roughness, 0.02);
    let _ = rot;

    if !dirty {
        return;
    }
    let mut after = before;
    after.model = trs(pos, rot, scale);
    after.inv_model = after.model.inverse();
    after.color = lin_of(color);
    after.alpha = alpha;
    after.roughness = roughness;
    let slot = EntitySlot::Decal(di);
    let Some(before_v) = world.get_entity(slot) else { return };
    world.set_entity(slot, EntityValue::Decal(after, *world.decal_ids.get(di).unwrap_or(&0)));
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::Decal(after, *world.decal_ids.get(di).unwrap_or(&0)));
}


/// Правка гравитации Play (этап 22): главный тулбар, без undo (как огни).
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
    let Some(c) = world.cameras.get(ci) else { return };
    let before = c.clone();
    let name = before.name.clone();
    let (mut pos, rot, _) = decompose_trs(before.transform);
    let mut rot_deg = vec3(rot.x.to_degrees(), rot.y.to_degrees(), rot.z.to_degrees());
    let mut fov = before.fov;
    let mut near = before.near;
    let mut far = before.far;
    let mut fly = before.fly;
    let mut speed = before.speed;
    let mut sensitivity = before.sensitivity;

    let mut dirty_name = false;
    let mut dirty_transform = false;
    let mut dirty_proj = false;
    let mut dirty_fly = false;

    let mut name_edit = name.clone();
    ui.horizontal(|ui| {
        ui.label("Имя");
        dirty_name |= ui
            .add(egui::TextEdit::singleline(&mut name_edit).desired_width(150.0))
            .changed();
    });

    ui.separator();
    ui.label("Трансформ");
    dirty_transform |= drag_vec3(ui, "Позиция", &mut pos, 0.05);
    dirty_transform |= drag_vec3(ui, "Поворот°", &mut rot_deg, 1.0);

    ui.separator();
    ui.label("Проекция");
    dirty_proj |= ui
        .add(egui::Slider::new(&mut fov, 20.0..=120.0).text("fov°"))
        .changed();
    dirty_proj |= ui
        .add(egui::Slider::new(&mut near, 0.01..=2.0).text("near"))
        .changed();
    dirty_proj |= ui
        .add(egui::Slider::new(&mut far, 10.0..=500.0).text("far"))
        .changed();

    ui.separator();
    ui.label("Поведение Play");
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

    if !dirty_name && !dirty_transform && !dirty_proj && !dirty_fly {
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
        after.transform = trs(pos, rot_rad, Vec3::ONE);
    }
    if dirty_proj {
        // near/far связаны: near не может съесть far.
        after.near = near;
        after.far = far.max(near + 0.1);
        after.fov = fov;
    }
    if dirty_fly {
        after.fly = fly;
        after.speed = speed;
        after.sensitivity = sensitivity;
    }
    let slot = EntitySlot::Camera(ci);
    let Some(before_v) = world.get_entity(slot) else { return };
    world.set_entity(slot, EntityValue::Camera(after.clone()));
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::Camera(after));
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

/// Линейный канал → байт пикера параметров шейдер-графов: упрощённая
/// гамма 2.2 (осознанно НЕ каноничная piecewise-кривая `lin2srgb` —
/// пикер параметров исторически показывает 2.2, менять конверсию нельзя).
pub(crate) fn gamma22_to_u8(c: f32) -> u8 {
    (c.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8
}

/// Редактор цвета параметра шейдер-графа: пикер с конверсией
/// linear ↔ sRGB(2.2). true — значение изменено.
pub(crate) fn sg_color_edit_ui(ui: &mut egui::Ui, c: &mut [f32; 4]) -> bool {
    let mut col = egui::Color32::from_rgba_unmultiplied(
        gamma22_to_u8(c[0]),
        gamma22_to_u8(c[1]),
        gamma22_to_u8(c[2]),
        gamma22_to_u8(c[3]),
    );
    if ui.color_edit_button_srgba(&mut col).changed() {
        let lin = |b: u8| (b as f32 / 255.0).powf(2.2);
        *c = [lin(col.r()), lin(col.g()), lin(col.b()), lin(col.a())];
        return true;
    }
    false
}

/// Три DragValue в строке (поля Vec3). Возвращает true, если что-то менялось.
pub(crate) fn drag_vec3(ui: &mut egui::Ui, label: &str, v: &mut Vec3, speed: f32) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        changed |= ui.add(egui::DragValue::new(&mut v.x).speed(speed)).changed();
        changed |= ui.add(egui::DragValue::new(&mut v.y).speed(speed)).changed();
        changed |= ui.add(egui::DragValue::new(&mut v.z).speed(speed)).changed();
    });
    changed
}

/// Инспектор объекта: правки собираются на локальных копиях, применяются
/// одним &mut-заёмом мира (иначе borrow-конфликт с touch()) и уходят в
/// историю undo (этап 5, со слиянием непрерывных цепочек ползунков).
pub(crate) fn inspect_object(
    ui: &mut egui::Ui,
    world: &mut World,
    idx: usize,
    session: &mut EditorSession,
) {
    let Some(obj) = world.instances.get(idx) else { return };
    // Снимок «до» — и данные для полей, и заготовка undo-команды.
    let before = obj.clone();
    let name = before.name.clone();
    let (mut pos, rot, mut scale) = decompose_trs(before.instance.transform);
    let mut rot_deg = vec3(rot.x.to_degrees(), rot.y.to_degrees(), rot.z.to_degrees());
    let mut mat = before.instance.material;
    let mut transparent = before.instance.transparent;
    let animated = world.hopper_index == Some(idx);


    let mut dirty_name = false;
    let mut dirty_transform = false;
    let mut dirty_material = false;
    // Оверрайды параметров графа (SG9): локальная копия + снимок «до».
    use graphon_render::shader_graph::SgParamValue;
    let mut sg_params = world.instances[idx].instance.sg_params.clone();
    let before_sg_params = sg_params.clone();
    let mut dirty_sg_params = false;
    // Поведения: Some(новый список) — применить (этап 23).
    let mut before_behaviors_override: Option<Vec<crate::scene::GesBehavior>> = None;

    // Сущность префаб-инстанса (14b): бейдж с источником + revert ноды.
    // Обычные поля ниже правятся как у свободных объектов — история сама
    // уводит их в патчи (push_entity_edit).
    if let Some(link) = world.link_of(world.instances[idx].id) {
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
            return;
        }
        ui.separator();
    }

    // Имя (переименование прыгуна не страшно: анимация живёт по индексу).
    let mut name_edit = name.clone();
    ui.horizontal(|ui| {
        ui.label("Имя");
        dirty_name |= ui
            .add(egui::TextEdit::singleline(&mut name_edit).desired_width(150.0))
            .changed();
        // Видимость (этап 24c): дубль глаза из «Иерархии», та же undo.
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

    // Трансформ: позиция, поворот X/Y/Z (в градусах — авторская единица
    // сцены; в модели радианы, порядок YXZ), масштаб.
    ui.separator();
    ui.label("Трансформ");
    dirty_transform |= drag_vec3(ui, "Позиция", &mut pos, 0.05);
    dirty_transform |= drag_vec3(ui, "Поворот°", &mut rot_deg, 1.0);
    dirty_transform |= drag_vec3(ui, "Масштаб", &mut scale, 0.05);

    // Материал: albedo через sRGB-пикер (в мире — линейный), остальное —
    // числовые поля.
    ui.separator();
    ui.label("Материал");
    let mut albedo_srgb = srgb_of(mat.albedo);
    ui.horizontal(|ui| {
        ui.label("Albedo");
        if ui.color_edit_button_srgb(&mut albedo_srgb).changed() {
            dirty_material = true;
            mat.albedo = lin_of(albedo_srgb);
        }
    });
    dirty_material |= drag_f32(ui, "Шероховатость", &mut mat.roughness, 0.01);
    dirty_material |= drag_f32(ui, "Металличность", &mut mat.metalness, 0.01);
    dirty_material |= drag_f32(ui, "Emissive", &mut mat.emissive_intensity, 0.1);
    dirty_material |= drag_f32(ui, "Пропускание", &mut mat.transmission, 0.01);
    dirty_material |= drag_f32(ui, "IOR", &mut mat.ior, 0.01);
    if ui.checkbox(&mut mat.checker, "Шахматка").changed() {
        dirty_material = true;
    }
    if ui.checkbox(&mut transparent, "Прозрачный (стекло)").changed() {
        dirty_material = true;
    }
    // Текстура пока только для чтения (путь задаётся в файле сцены).
    ui.label(format!(
        "Текстура: {}",
        if mat.texture == 0 {
            "нет".to_string()
        } else {
            world.textures.name_of(mat.texture).to_string()
        }
    ));
    // Шейдер-граф (SG5): назначение драгом .gsg из браузера на выделенный
    // объект; здесь — статус и снятие. Открытие редактора — SG6.
    ui.horizontal(|ui| {
        ui.label("Граф:");
        if mat.shader == 0 {
            ui.label("нет (DnD .gsg из браузера)");
        } else {
            let path = world
                .assets
                .path_of(mat.shader)
                .unwrap_or("<не в реестре>")
                .to_string();
            ui.label(path);
            if ui.small_button("Снять").clicked() {
                session.assign_shader(world, idx, 0);
                // Материал перечитан из мира — обновим копию кадра.
                if let Some(slot) = world.instances.get(idx) {
                    mat = slot.instance.material;
                }
                dirty_material = false;
            }
        }
    });
    // Параметры назначенного графа (SG9): виджеты поверх дефолтов ассета.
    // Переопределённое помечено «•», кнопка сброса убирает оверрайд.
    if mat.shader != 0 {
        let graph_params: Vec<graphon_render::shader_graph::SgParam> = world
            .shader_graphs
            .get(&mat.shader)
            .map(|g| g.params.clone())
            .unwrap_or_default();
        if !graph_params.is_empty() {
            ui.separator();
            ui.small("Параметры графа");
            let tex_names: Vec<String> = (0..world.textures.len() as u32)
                .map(|l| world.textures.name_of(l).to_string())
                .collect();
            for p in &graph_params {
                let overridden = sg_params.contains_key(&p.name);
                let mut value = sg_params
                    .get(&p.name)
                    .cloned()
                    .unwrap_or_else(|| p.default.clone());
                let mut edit: Option<graphon_render::shader_graph::SgParamValue> = None;
                let mut reset = false;
                ui.horizontal(|ui| {
                    ui.monospace(egui::RichText::new(if overridden { "•" } else { " " }).small());
                    ui.label(&p.name);
                    match &mut value {
                        SgParamValue::Scalar(v) => {
                            if ui
                                .add(egui::DragValue::new(v).speed(0.05))
                                .changed()
                            {
                                edit = Some(graphon_render::shader_graph::SgParamValue::Scalar(*v));
                            }
                        }
                        SgParamValue::Color(c) => {
                            if sg_color_edit_ui(ui, c) {
                                edit = Some(graphon_render::shader_graph::SgParamValue::Color(*c));
                            }
                        }
                        SgParamValue::Texture(path) => {
                            let shown = if path.is_empty() { "(белый)" } else { path.as_str() };
                            egui::ComboBox::from_id_salt(("sg_param", &p.name))
                                .selected_text(shown)
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_label(!path.is_empty(), "(белый)")
                                        .clicked()
                                    {
                                        edit = Some(graphon_render::shader_graph::SgParamValue::Texture(String::new()));
                                    }
                                    for t in &tex_names {
                                        if ui.selectable_label(t == path, t).clicked() {
                                            edit = Some(graphon_render::shader_graph::SgParamValue::Texture(t.clone()));
                                        }
                                    }
                                });
                        }
                    }
                    if overridden && ui.small_button("сброс").clicked() {
                        reset = true;
                    }
                });
                if let Some(v) = edit {
                    sg_params.insert(p.name.clone(), v);
                    dirty_sg_params = true;
                }
                if reset {
                    sg_params.remove(&p.name);
                    dirty_sg_params = true;
                }
            }
        }
    }
    // Визуальный скрипт (23b): назначение — DnD .geb из браузера на
    // выделенный; здесь — статус и снятие. Редактор графа — 23b-d.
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
    // Поведения (этап 23): список + добавление/удаление; undo как у прочих.
    ui.separator();
    ui.label("Поведения");
    let mut behaviors = before.behaviors.clone();
    let mut dirty_behaviors = false;
    let mut remove: Option<usize> = None;
    for (bi, b) in behaviors.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.small(behavior_label(b));
            if ui.small_button("✕").on_hover_text("Убрать поведение").clicked() {
                remove = Some(bi);
            }
        });
    }
    if let Some(bi) = remove.take() {
        behaviors.remove(bi);
        dirty_behaviors = true;
    }
    egui::ComboBox::from_id_salt("add_behavior")
        .selected_text("＋ Добавить…")
        .show_ui(ui, |ui| {
            use crate::scene::GesBehavior as G;
            for (label, b) in [
                ("Вращение (rotate)", G::Rotate { speed: [0.0, 45.0, 0.0] }),
                ("Маятник (pingpong)", G::PingPong { axis: [0.0, 1.0, 0.0], distance: 1.0, speed: 1.0 }),
                ("Персонаж (fps_controller)", G::FpsController { speed: 4.0, jump_speed: 4.5 }),
                ("Здоровье (health)", G::Health { hp: 100.0 }),
            ] {
                if ui.selectable_label(true, label).clicked() {
                    behaviors.push(b);
                    dirty_behaviors = true;
                }
            }
        });
    if dirty_behaviors {
        // Параметры существующих не мутились — добавление/удаление точечно.
        before_behaviors_override = Some(behaviors);
    }

    // Физика (этап 22): вид тела, коллайдер, масса; добавление/снятие —
    // те же undo-команды, что у прочих полей (push_entity_edit).
    ui.separator();
    ui.label("Физика");
    let mut physics = before.physics;
    let mut dirty_physics = false;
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
                let body_combo = egui::ComboBox::from_id_salt("phys_body")
                    .selected_text(kinds
                        .iter()
                        .find(|(k, _)| *k == params.kind)
                        .map(|(_, t)| *t)
                        .unwrap_or("?"))
                    .show_ui(ui, |ui| {
                        for (k, t) in kinds {
                            ui.selectable_value(&mut params.kind, k, t);
                        }
                    });
                dirty_physics |= body_combo.response.changed();
            });
            ui.horizontal(|ui| {
                ui.label("Коллайдер");
                let shapes = [
                    (ColliderKind::Box, "box"),
                    (ColliderKind::Sphere, "sphere"),
                    (ColliderKind::Capsule, "capsule"),
                ];
                let shape_combo = egui::ComboBox::from_id_salt("phys_collider")
                    .selected_text(shapes
                        .iter()
                        .find(|(k, _)| *k == params.collider)
                        .map(|(_, t)| *t)
                        .unwrap_or("?"))
                    .show_ui(ui, |ui| {
                        for (k, t) in shapes {
                            ui.selectable_value(&mut params.collider, k, t);
                        }
                    });
                dirty_physics |= shape_combo.response.changed();
            });
            dirty_physics |= drag_f32(ui, "Масса", &mut params.mass, 0.1);
            if ui.button("Убрать физику").clicked() {
                physics = None;
                dirty_physics = true;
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
                physics = Some(graphon_physics::BodyParams::default());
                dirty_physics = true;
            }
        }
    }
    if animated {
        ui.separator();
        ui.small("⚠ объект анимируется — transform перезаписывается каждый кадр");
    }

    // Применение: один &mut-заём, transform пересобирается целиком;
    // итог уходит в историю (непрерывные ползунки сливаются в один шаг).
    let behaviors_override = before_behaviors_override.take();
    if dirty_name
        || dirty_transform
        || dirty_material
        || dirty_sg_params
        || dirty_physics
        || behaviors_override.is_some()
    {
        // Переименование больше ничего не ребиндит: дети ссылаются на
        // родителя по стабильному id (этап 14a).
        if dirty_name && !name_edit.trim().is_empty() {
            world.instances[idx].name = name_edit.clone();
        }
        if dirty_sg_params && world.instances[idx].instance.sg_params != sg_params {
            world.instances[idx].instance.sg_params = sg_params.clone();
        }
        {
            let obj = &mut world.instances[idx];
            if dirty_material {
                obj.instance.material = mat;
                obj.instance.transparent = transparent;
            }
            if dirty_physics {
                obj.physics = physics;
            }
            if let Some(b) = behaviors_override {
                obj.behaviors = b;
            }
        }
        if dirty_transform {
            // Через мировой трансформ: у объекта с родителем он конвертируется
            // в локальную систему, дети перекопозируются.
            let rot_rad = vec3(
                rot_deg.x.to_radians(),
                rot_deg.y.to_radians(),
                rot_deg.z.to_radians(),
            );
            let transform = trs(pos, rot_rad, scale);
            world.set_world_transform(idx, transform);
        }
        let after = world.instances[idx].clone();
        session.push_entity_edit(
            world,
            EntitySlot::Object(idx),
            EntityValue::Object(before),
            EntityValue::Object(after),
        );
        world.touch();
    }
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

// ─── Иконки плавающих окон (этап 12) ────────────────────────────────────────

