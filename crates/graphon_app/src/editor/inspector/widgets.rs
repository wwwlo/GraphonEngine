//! Общие виджеты: конверсии sRGB, мультиредактирование, section_ui/drag_*/light_rows, lin_of/srgb_of/drag_f32 (этап R10: механический вынос без изменения логики).
use super::*;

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
    pub(crate) fn matrix(world_pos: Vec3, rot: Vec3, scale: Vec3, t: &MultiTransform) -> Mat4 {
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
            let m = matrix(
                p,
                r,
                Vec3::ONE,
                &MultiTransform {
                    rescale: false,
                    ..*t
                },
            );
            // Мировой → локаль родителя (v2: родитель любой сущности) —
            // иначе следующий recompute вернул бы камеру по старому local.
            after.local = match world.entity_parent_world_of(c.parent, c.id) {
                Some(pw) => pw.inverse() * m,
                None => m,
            };
            after.transform = m;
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
        EntitySlot::FogVolume(i) => {
            let v = world.fog_volume_nodes.get(i)?;
            if !t.move_pos {
                return None;
            }
            let mut after = v.clone();
            after.local = Mat4::from_translation(v.local.w_axis.truncate() + t.delta);
            Some((
                EntityValue::FogVolume(v.clone()),
                EntityValue::FogVolume(after),
            ))
        }
        EntitySlot::ReflectionProbe(i) => {
            let v = world.reflection_probe_nodes.get(i)?;
            if !t.move_pos {
                return None;
            }
            let mut after = v.clone();
            after.local = Mat4::from_translation(v.local.w_axis.truncate() + t.delta);
            Some((
                EntityValue::ReflectionProbe(v.clone()),
                EntityValue::ReflectionProbe(after),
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
                if let Some(mut m) = c.material {
                    // Legacy multiselect edits the root material, not actual slots.
                    // Never propagate face-culling state from the anchor implicitly.
                    m.cull = a.instance.material.cull;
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
    let all_objects = !slots.is_empty() && slots.iter().all(|s| matches!(s, EntitySlot::Object(_)));
    let all_lights = slots.iter().all(|s| matches!(s, EntitySlot::Light(_)));
    let mut common = MultiCommon::default();
    if all_objects {
        super::components::multi_add_ui(ui, world, session, &slots);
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
        EntitySlot::FogVolume(_) => "Туманный объём",
        EntitySlot::ReflectionProbe(_) => "Проба отражений",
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
    let _timing = crate::inspector_cpu::section_ui(id_salt);
    egui::CollapsingHeader::new(egui::RichText::new(title).strong())
        .id_salt(id_salt)
        .default_open(true)
        .show(ui, body);
}

/// Секция «Теги» — общая для ВСЕХ типов сущностей (теги несут объекты,
/// огни, камеры, пустышки, эмиттеры, частицы, декали, пост-вольюмы):
/// чипы из словаря проекта + комбо добавления (закрытый реестр); чужой
/// тег (вне словаря) — золотым с «?». true — список изменён (вызывающий
/// сам пишет в сущность и бампит world.tag_version — кэш find_by_tag).
pub(crate) fn tags_edit_section(ui: &mut egui::Ui, world: &World, tags: &mut Vec<String>) -> bool {
    let mut changed = false;
    section_ui(ui, "entity_tags", "Теги", |ui| {
        ui.horizontal_wrapped(|ui| {
            let mut remove_i: Option<usize> = None;
            for (i, t) in tags.iter().enumerate() {
                let known = world.project.tags.iter().any(|r| r == t);
                let label = if known {
                    format!("{t} ✕")
                } else {
                    format!("{t}? ✕")
                };
                let text = if known {
                    egui::RichText::new(label)
                } else {
                    egui::RichText::new(label).color(egui::Color32::GOLD)
                };
                let resp = ui
                    .add(egui::Button::new(text).small())
                    .on_hover_text(if known {
                        "Снять тег"
                    } else {
                        "Тега нет в словаре проекта — сцена предупредит при загрузке"
                    });
                if resp.clicked() {
                    remove_i = Some(i);
                }
            }
            if let Some(i) = remove_i {
                tags.remove(i);
                changed = true;
            }
        });
        // Добавление — отдельной строкой: в хвосте обёрнутого ряда чипов
        // комбобоксу не хватает ширины и его подпись срезается клипом.
        ui.horizontal(|ui| {
            ui.label("добавить");
            let mut add = String::new();
            egui::ComboBox::from_id_salt("entity_tag_add")
                .selected_text("из словаря…")
                .show_ui(ui, |ui| {
                    for t in &world.project.tags {
                        if !tags.contains(t) {
                            ui.selectable_value(&mut add, t.clone(), t.as_str());
                        }
                    }
                });
            if !add.is_empty() {
                tags.push(add);
                changed = true;
            }
        });
    });
    changed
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
pub(crate) fn transform_clip_menu_ui(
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
pub(crate) fn drag_opt_f32(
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

// ─── Asset DnD в поля инспектора ────────────────────────────────────────────

/// Поле инспектора как цель переноса ассета из Content Browser. `kinds` —
/// допустимые типы, `accept` — дополнительный фильтр rel (например, только
/// существующий файл или формат поля), `action` — подпись действия в визоре.
///
/// Цель читает общий payload `DragAsset`, проверяет указатель через
/// containment (не `hovered` — во время drag hovered ложен), всегда
/// регистрирует preview под курсором (валидный — зелёный, причина отказа —
/// красная) и на кадре релиза при валидном грузе очищает payload и отдаёт
/// owned-клон вызывающему — общий viewport-финализатор его уже не увидит.
pub(crate) fn asset_drop_target(
    ui: &egui::Ui,
    rect: egui::Rect,
    kinds: &[crate::content_browser::AssetKind],
    accept: impl Fn(&str) -> bool,
    action: &str,
) -> Option<crate::content_browser::DragAsset> {
    use crate::content_browser::{
        register_asset_drop_preview, AssetDropPreview, AssetDropTarget, DragAsset,
    };
    if !egui::DragAndDrop::has_payload_of_type::<DragAsset>(ui.ctx()) {
        return None;
    }
    let over = ui.ctx().rect_contains_pointer(ui.layer_id(), rect);
    let drag = egui::DragAndDrop::payload::<DragAsset>(ui.ctx())?;
    let kind_ok = kinds.contains(&drag.kind);
    let accept_ok = accept(&drag.rel);
    let valid = kind_ok && accept_ok;
    let preview_action = if !kind_ok {
        "Нельзя: другой тип ассета".to_string()
    } else if !accept_ok {
        "Нельзя: файл не подходит этому полю".to_string()
    } else {
        format!("{action}: {}", drag.label)
    };
    register_asset_drop_preview(
        ui,
        AssetDropPreview {
            target: AssetDropTarget::InspectorField,
            rect,
            action: preview_action,
            valid,
            count: 1,
        },
    );
    if !valid || !over {
        return None;
    }
    if !ui.input(|i| i.pointer.primary_released()) {
        return None;
    }
    // Валидный drop забрал груз — общий путь вьюпорта/панели не должен
    // сработать вторым.
    egui::DragAndDrop::clear_payload(ui.ctx());
    Some((*drag).clone())
}

// ─── Иконки плавающих окон (этап 12) ────────────────────────────────────────
