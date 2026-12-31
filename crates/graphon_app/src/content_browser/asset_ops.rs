//! Операции с ассетами: OS-drop, импорт, назначение текстур, фабрики (материалы/сцены/кривые/шейдеры), контекстное меню (этап R7: механический вынос без изменения логики).
use super::*;

/// Файлы, перетащенные из проводника ОС (DB2): копия в текущую папку
/// браузера. Виртуальные папки («Встроенные», «Избранное») — по типу
/// ассета, как кнопка «Импорт». Вызывается из EditorUi::build каждый кадр
/// (панель может быть закрыта — очередь копится с window_event).
pub fn drain_os_drops(world: &mut World, session: &mut EditorSession) {
    let paths = std::mem::take(&mut session.browser.os_drops);
    if paths.is_empty() {
        return;
    }
    // Дроп означает конец жеста: снять рамку-подсказку.
    session.browser.os_hover = false;
    let cwd = match session.browser.cwd.as_str() {
        rel if rel.is_empty() || navigation::virtual_location(rel) => None,
        other => Some(other.to_string()),
    };
    let mut imported = 0usize;
    for p in &paths {
        if import_one(world, p, cwd.as_deref()) {
            imported += 1;
        }
    }
    session.browser.invalidate();
    if imported > 0 {
        // Реестр uid: у новых ассетов .meta завёл import_copy.
        world.rescan_assets();
        // Индекс ссылок устарел: сцены могли получить новые ассеты.
        session.refs_dirty = true;
    }
    log::info!("импорт из проводника: {imported}/{} файл(ов)", paths.len());
}

/// Рамка-подсказка, пока над окном висят файлы из проводника (DB2).
pub fn os_drop_overlay(ctx: &egui::Context, browser: &Browser) {
    let screen = ctx.viewport_rect();
    let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::new("cb_os_drop")));
    painter.rect_stroke(screen, 0.0, Stroke::new(3.0, ACCENT), StrokeKind::Inside);
    let label = match browser.cwd.as_str() {
        rel if rel.is_empty() || navigation::virtual_location(rel) => {
            "Отпустите для импорта (по типу ассета)".to_string()
        }
        other => format!("Отпустите для импорта в {ROOT}/{other}"),
    };
    let _ = painter.text(
        screen.center(),
        egui::Align2::CENTER_CENTER,
        label,
        FontId::proportional(18.0),
        ACCENT,
    );
}

/// Плашка перетаскиваемого ассета у курсора. Painter без Area: оверлей не
/// участвует в раскладке и не перехватывает ввод у цели дропа.
pub fn asset_drag_overlay(ctx: &egui::Context, world: &World, session: &EditorSession) {
    if !ctx.input(|i| i.pointer.primary_down()) {
        return;
    }
    let (Some(drag), Some(pointer)) = (
        egui::DragAndDrop::payload::<DragAsset>(ctx),
        ctx.pointer_latest_pos(),
    ) else {
        return;
    };
    let preview = asset_drop_preview(ctx)
        .or_else(|| viewport_asset_drop_preview(ctx, world, session, &drag, pointer));
    let count = preview.as_ref().map_or(1, |preview| preview.count);
    let accent = preview.as_ref().map_or(ACCENT, |preview| {
        if preview.valid {
            ACCENT
        } else {
            crate::theme::STATUS_ERROR
        }
    });
    if let Some(preview) = preview.as_ref() {
        if preview.target == AssetDropTarget::Viewport {
            let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::new("cb_dnd_zone")));
            painter.rect_stroke(
                preview.rect,
                0.0,
                Stroke::new(3.0, accent),
                StrokeKind::Inside,
            );
        }
    }
    let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::new("cb_drag_asset")));
    let label_font = FontId::proportional(12.5);
    let label_width = painter
        .layout_no_wrap(
            drag.label.clone(),
            label_font.clone(),
            crate::theme::TEXT_STRONG,
        )
        .size()
        .x;
    let count_text = (count > 1).then(|| format!("×{count}"));
    let count_width = count_text.as_ref().map_or(0.0, |text| {
        painter
            .layout_no_wrap(text.clone(), FontId::proportional(11.0), accent)
            .size()
            .x
            + 8.0
    });
    let action_width = preview.as_ref().map_or(0.0, |preview| {
        painter
            .layout_no_wrap(preview.action.clone(), FontId::proportional(11.0), accent)
            .size()
            .x
    });
    let desired = vec2(
        (56.0 + label_width.max(action_width) + count_width).clamp(112.0, 360.0),
        if preview.is_some() { 46.0 } else { 32.0 },
    );
    let rect = drag_overlay_rect(pointer, desired, ctx.viewport_rect());
    painter.rect_filled(
        rect.translate(vec2(0.0, 2.0)),
        5.0,
        Color32::from_rgba_unmultiplied(0, 0, 0, 80),
    );
    painter.rect_filled(
        rect,
        5.0,
        Color32::from_rgba_unmultiplied(0x24, 0x26, 0x2b, 0xf5),
    );
    painter.rect_stroke(rect, 5.0, Stroke::new(1.0, accent), StrokeKind::Inside);
    paint_kind_small(
        &painter,
        Rect::from_center_size(
            Pos2::new(rect.left() + 20.0, rect.center().y),
            vec2(18.0, 18.0),
        ),
        drag.kind,
    );
    let text_left = rect.left() + 36.0;
    let text_right = (rect.right() - 10.0 - count_width).max(text_left);
    let label_y = if preview.is_some() {
        rect.top() + 14.0
    } else {
        rect.center().y
    };
    painter
        .with_clip_rect(Rect::from_min_max(
            Pos2::new(text_left, rect.top()),
            Pos2::new(text_right, rect.bottom()),
        ))
        .text(
            Pos2::new(text_left, label_y),
            egui::Align2::LEFT_CENTER,
            &drag.label,
            label_font,
            crate::theme::TEXT_STRONG,
        );
    if let Some(text) = count_text {
        painter.text(
            Pos2::new(rect.right() - 10.0, label_y),
            egui::Align2::RIGHT_CENTER,
            text,
            FontId::proportional(11.0),
            accent,
        );
    }
    if let Some(preview) = preview {
        painter
            .with_clip_rect(Rect::from_min_max(
                Pos2::new(text_left, rect.top()),
                Pos2::new(rect.right() - 10.0, rect.bottom()),
            ))
            .text(
                Pos2::new(text_left, rect.bottom() - 12.0),
                egui::Align2::LEFT_CENTER,
                preview.action,
                FontId::proportional(11.0),
                accent,
            );
    }
}

/// The browser can dock at any edge or share a tab with the scene. The
/// preview and release must consult the *same* visible scene rectangle.
fn scene_drop_rect(ctx: &egui::Context, session: &EditorSession) -> Rect {
    if let Some([x, y, w, h]) = session.ui_hole_px {
        if w <= 0.0 || h <= 0.0 {
            return Rect::NOTHING;
        }
        let ppp = ctx.pixels_per_point();
        return Rect::from_min_size(Pos2::new(x / ppp, y / ppp), egui::vec2(w / ppp, h / ppp));
    }
    // Before the first workspace frame (and in isolated panel hosts) use
    // the old free-area rule. A hidden scene is explicitly zero, not None.
    let mut rect = ctx.viewport_rect();
    if let Some(y) = session.browser.panel_top {
        rect.max.y = rect.max.y.min(y);
    }
    rect
}

/// Preview свободного viewport: вычисляется только над рабочей областью,
/// не накрытой доками или плавающими окнами.
fn viewport_asset_drop_preview(
    ctx: &egui::Context,
    world: &World,
    session: &EditorSession,
    drag: &DragAsset,
    pointer: Pos2,
) -> Option<AssetDropPreview> {
    let rect = scene_drop_rect(ctx, session);
    if !rect.contains(pointer)
        || session.ui_rects.iter().any(|ui| ui.contains(pointer))
        || crate::editor::pointer_over_egui_area_for_dnd(ctx, pointer)
    {
        return None;
    }
    let count = drag_asset_count(world, session, drag);
    let (valid, action) = match drag.kind {
        AssetKind::Mesh => (true, format!("Создать объектов: {count}")),
        AssetKind::Texture if session.selected_fog_volume.is_some() => {
            (true, "Назначить 3D density atlas объёму".to_string())
        }
        AssetKind::Texture if texture_drag_decal_target(world, session).is_some() => {
            (true, "Назначить текстуру декали".to_string())
        }
        AssetKind::Texture => (true, format!("Создать объектов: {count}")),
        AssetKind::Sound => (true, format!("Создать эмиттеров: {count}")),
        AssetKind::Prefab => (true, format!("Создать префабов: {count}")),
        AssetKind::Material | AssetKind::ShaderCode => {
            if session.selected.is_some() {
                (true, format!("Назначить «{}» объекту", drag.label))
            } else {
                (false, "Сначала выделите объект".to_string())
            }
        }
        AssetKind::ShaderGraph => {
            if session.selected_fog_volume.is_some() {
                (true, format!("Назначить Volume-граф «{}»", drag.label))
            } else if session.selected.is_some() {
                (true, format!("Назначить «{}» объекту", drag.label))
            } else {
                (false, "Выделите объект или туманный объём".to_string())
            }
        }
        AssetKind::BehaviorGraph => {
            if session.selected.is_some()
                || session.selected_camera.is_some()
                || session.selected_light.is_some()
                || session.selected_group.is_some()
            {
                (true, format!("Назначить скрипт «{}»", drag.label))
            } else {
                (
                    false,
                    "Выделите объект, камеру, свет или группу".to_string(),
                )
            }
        }
        AssetKind::UiDocument => {
            if session.selected.is_some()
                || session.selected_group.is_some()
                || session.selected_camera.is_some()
            {
                (true, format!("Назначить интерфейс «{}»", drag.label))
            } else {
                (false, "Выделите объект, группу или камеру".to_string())
            }
        }
        AssetKind::DeformableAsset | AssetKind::DeformableMaterial | AssetKind::SdfCollider => {
            if session.selected.is_some() || session.selected_group.is_some() {
                (
                    true,
                    format!("Назначить «{}» компоненту деформации", drag.label),
                )
            } else {
                (false, "Сначала выделите объект или группу".to_string())
            }
        }
        AssetKind::DecalMaterial => {
            if texture_drag_decal_target(world, session).is_some() {
                (true, format!("Назначить «{}» декали", drag.label))
            } else {
                (false, "Сначала выделите декаль".to_string())
            }
        }
        AssetKind::Skeleton
        | AssetKind::AnimationClip
        | AssetKind::ShaderFunction
        | AssetKind::NlaComposition
        | AssetKind::AnimMachine
        | AssetKind::Sequence
        | AssetKind::ColorLut
        | AssetKind::DeformableMaterial
        | AssetKind::SdfCollider
        | AssetKind::GameplaySchema | AssetKind::GameplayProfile | AssetKind::Curve => (
            false,
            format!("{} не размещается во viewport", kind_name(drag.kind)),
        ),
        _ => (true, format!("Создать объектов: {count}")),
    };
    Some(AssetDropPreview {
        target: AssetDropTarget::Viewport,
        rect,
        action,
        valid,
        count,
    })
}

/// Размещение справа-снизу от курсора; у краёв окна плашка переносится на
/// противоположную сторону, а затем целиком зажимается в viewport.
pub(crate) fn drag_overlay_rect(pointer: Pos2, desired_size: Vec2, screen: Rect) -> Rect {
    const MARGIN: f32 = 6.0;
    const OFFSET: Vec2 = vec2(14.0, 18.0);
    let available = (screen.size() - vec2(MARGIN * 2.0, MARGIN * 2.0)).max(Vec2::ZERO);
    let size = vec2(
        desired_size.x.min(available.x),
        desired_size.y.min(available.y),
    );
    let mut origin = pointer + OFFSET;
    if origin.x + size.x > screen.right() - MARGIN {
        origin.x = pointer.x - size.x - OFFSET.x;
    }
    if origin.y + size.y > screen.bottom() - MARGIN {
        origin.y = pointer.y - size.y - OFFSET.y;
    }
    let min = screen.min + vec2(MARGIN, MARGIN);
    let max = screen.max - size - vec2(MARGIN, MARGIN);
    origin.x = origin.x.clamp(min.x, max.x);
    origin.y = origin.y.clamp(min.y, max.y);
    Rect::from_min_size(origin, size)
}

/// Счётчик группы для визора: только те ключи, которые обработает спавн;
/// назначаемые ассеты и текстура на выделенную декаль остаются одиночными.
pub(crate) fn drag_asset_count(world: &World, session: &EditorSession, drag: &DragAsset) -> usize {
    if session.browser.drop_folder.is_some() {
        return session.browser.file_drag_rels(drag).len();
    }
    if !matches!(
        drag.kind,
        AssetKind::Mesh | AssetKind::Texture | AssetKind::Sound | AssetKind::Prefab
    ) {
        return 1;
    }
    if drag.kind == AssetKind::Texture && texture_drag_decal_target(world, session).is_some() {
        return 1;
    }
    session
        .browser
        .spawn_drag_keys(&drag.key)
        .iter()
        .filter(|key| spawn_drag_accepts(drag, key.as_str()))
        .count()
}

/// Выделенная декаль, способная принять текстуру. Общая цель визора и дропа.
fn texture_drag_decal_target(world: &World, session: &EditorSession) -> Option<usize> {
    session
        .selected_decal
        .filter(|&index| world.decals.get(index).is_some())
}

/// Общий фильтр мультиспавна и счётчика визора: гружёный ключ участвует
/// всегда, остальные — по прежним правилам соответствующей ветки дропа.
pub(crate) fn spawn_drag_accepts(drag: &DragAsset, key: &str) -> bool {
    if key == drag.key {
        return true;
    }
    match drag.kind {
        AssetKind::Sound | AssetKind::Prefab => kind_of_key(key) == Some(drag.kind),
        _ => matches!(
            kind_of_key(key),
            Some(AssetKind::Mesh) | Some(AssetKind::Texture)
        ),
    }
}

/// Совместимость ассета со строкой Hierarchy. Спавнящиеся типы здесь
/// намеренно не принимаются: у drop на строку нет точки размещения в мире.
pub(crate) fn slot_accepts(kind: AssetKind, slot: crate::world::EntitySlot) -> bool {
    use crate::world::EntitySlot;
    match kind {
        AssetKind::Material | AssetKind::ShaderCode => matches!(slot, EntitySlot::Object(_)),
        AssetKind::ShaderGraph => {
            matches!(slot, EntitySlot::Object(_) | EntitySlot::FogVolume(_))
        }
        AssetKind::BehaviorGraph => matches!(
            slot,
            EntitySlot::Object(_)
                | EntitySlot::Camera(_)
                | EntitySlot::Light(_)
                | EntitySlot::Group(_)
        ),
        AssetKind::UiDocument => matches!(
            slot,
            EntitySlot::Object(_) | EntitySlot::Group(_) | EntitySlot::Camera(_)
        ),
        AssetKind::Texture => matches!(slot, EntitySlot::Decal(_) | EntitySlot::FogVolume(_)),
        AssetKind::DecalMaterial => matches!(slot, EntitySlot::Decal(_)),
        AssetKind::DeformableAsset | AssetKind::DeformableMaterial | AssetKind::SdfCollider => {
            matches!(slot, EntitySlot::Object(_) | EntitySlot::Group(_))
        }
        _ => false,
    }
}

/// Общее назначение для viewport и Hierarchy. `surface` задан только у
/// viewport-выделения; строка Hierarchy всегда назначает сущность целиком.
pub(crate) fn assign_drag_to_slot(
    world: &mut World,
    session: &mut EditorSession,
    drag: &DragAsset,
    slot: crate::world::EntitySlot,
    surface: Option<u32>,
) -> Result<String, String> {
    use crate::world::EntitySlot;
    if world.get_entity(slot).is_none() {
        return Err("Цель исчезла из сцены".to_string());
    }
    if !slot_accepts(drag.kind, slot) {
        return Err(format!(
            "{} нельзя назначить цели «{}»",
            kind_name(drag.kind),
            world.entity_name(slot)
        ));
    }
    let target = world.entity_name(slot);
    match drag.kind {
        AssetKind::DeformableAsset | AssetKind::DeformableMaterial | AssetKind::SdfCollider => {
            let entity = match slot {
                EntitySlot::Object(index) => world.instances[index].id,
                EntitySlot::Group(index) => world.groups[index].id,
                _ => return Err("недопустимый носитель деформируемого компонента".into()),
            };
            let reference = crate::scene::GesRef {
                uid: world.assets.uid_of(&drag.key).unwrap_or(0),
                path: drag.key.clone(),
            };
            let mut bundle = world
                .deformable_scene
                .get(&entity)
                .cloned()
                .unwrap_or_default();
            let disk = std::path::Path::new(ROOT).join(&drag.key);
            match drag.kind {
                AssetKind::DeformableAsset => {
                    let source = graphon_deform::asset_formats::DeformableAssetFile::load(&disk)?;
                    bundle.asset = Some(reference);
                    bundle.cloth = None;
                    bundle.soft_body = None;
                    bundle.rod = None;
                    bundle.hair = None;
                    match source.kind() {
                        "cloth" => bundle.cloth = Some(Default::default()),
                        "soft_body" => bundle.soft_body = Some(Default::default()),
                        _ => bundle.rod = Some(Default::default()),
                    }
                }
                AssetKind::DeformableMaterial => {
                    graphon_deform::asset_formats::DeformableMaterialFile::load(&disk)?;
                    bundle.material_asset = Some(reference);
                    bundle.physical_material = None;
                }
                AssetKind::SdfCollider => {
                    graphon_deform::asset_formats::BakedSdfFile::load(&disk)?;
                    if !bundle.colliders.iter().any(|c| {
                        c.sdf.uid != 0 && c.sdf.uid == reference.uid || c.sdf.path == reference.path
                    }) {
                        bundle
                            .colliders
                            .push(crate::deformable_assets::DeformableCollider {
                                sdf: reference,
                                enabled: true,
                                friction: 0.5,
                            });
                    }
                }
                _ => unreachable!(),
            }
            bundle.validate()?;
            world.deformable_scene.insert(entity, bundle);
            world.touch();
            Ok(format!("{} → {target}", kind_name(drag.kind)))
        }
        AssetKind::ShaderGraph => {
            if let EntitySlot::FogVolume(index) = slot {
                let uid = world
                    .load_shader_graph(&drag.key)
                    .map_err(|e| e.to_string())?;
                if world.shader_kind_of(uid) != Some(graphon_render::SgKind::Volume) {
                    return Err("Для туманного объёма нужен Shader Graph класса Volume".to_string());
                }
                let before = world
                    .get_entity(slot)
                    .ok_or_else(|| "Объём исчез из сцены".to_string())?;
                let mut after = world.fog_volume_nodes[index].clone();
                after.shader = uid;
                after.shader_rel = Some(drag.key.clone());
                after.medium.mode = crate::scene::FogMediumMode::ShaderGraph;
                world.set_entity(slot, crate::world::EntityValue::FogVolume(after.clone()));
                world.touch();
                session.push_entity_edit(
                    world,
                    slot,
                    before,
                    crate::world::EntityValue::FogVolume(after),
                );
                return Ok(format!("Volume-граф «{}» → {target}", drag.label));
            }
            let rel = new_material_asset(world, session, &drag.key);
            if rel.is_empty() {
                return Err(format!("Не удалось создать материал из «{}»", drag.label));
            }
            let uid = world.load_material_asset(&rel).map_err(|e| e.to_string())?;
            if let Some(surface) = surface {
                session.assign_surface_material(world, slot_index(slot), surface, uid);
            } else {
                session.assign_material(world, slot_index(slot), uid);
            }
            Ok(format!("Материал «{rel}» → {target}"))
        }
        AssetKind::Material => {
            let uid = world
                .load_material_asset(&drag.key)
                .map_err(|e| e.to_string())?;
            if let Some(surface) = surface {
                session.assign_surface_material(world, slot_index(slot), surface, uid);
            } else {
                session.assign_material(world, slot_index(slot), uid);
            }
            Ok(format!("Материал «{}» → {target}", drag.label))
        }
        AssetKind::ShaderCode => {
            assign_shader_code_to_instance(world, session, &drag.key, slot_index(slot))?;
            Ok(format!("Шейдер «{}» → {target}", drag.label))
        }
        AssetKind::BehaviorGraph => {
            let uid = world
                .load_behavior_graph(&drag.key)
                .map_err(|e| e.to_string())?;
            if let EntitySlot::Object(instance) = slot {
                session.assign_behavior(world, instance, Some(uid));
            } else {
                let before = world.get_entity(slot);
                match slot {
                    EntitySlot::Camera(index) => {
                        if let Some(node) = world.cameras.get_mut(index) {
                            if !node.behavior_graph.contains(&uid) {
                                node.behavior_graph.push(uid);
                            }
                        }
                    }
                    EntitySlot::Light(index) => {
                        if let Some(node) = world.lights.get_mut(index) {
                            if !node.behavior_graph.contains(&uid) {
                                node.behavior_graph.push(uid);
                            }
                        }
                    }
                    EntitySlot::Group(index) => {
                        if let Some(node) = world.groups.get_mut(index) {
                            if !node.behavior_graph.contains(&uid) {
                                node.behavior_graph.push(uid);
                            }
                        }
                    }
                    _ => unreachable!("slot_accepts проверил тип"),
                }
                world.touch();
                if let (Some(before), Some(after)) = (before, world.get_entity(slot)) {
                    session.push_entity_edit(world, slot, before, after);
                }
            }
            Ok(format!("Скрипт «{}» → {target}", drag.label))
        }
        AssetKind::UiDocument => {
            let before = world.get_entity(slot);
            let canvas = crate::scene::SceneCanvas {
                view_model: String::new(),
                item_templates: Vec::new(),
                doc: drag.key.clone(),
                order: 0,
                bindings: Vec::new(),
            };
            match slot {
                EntitySlot::Object(index) => world.instances[index].canvas = Some(canvas),
                EntitySlot::Group(index) => world.groups[index].canvas = Some(canvas),
                EntitySlot::Camera(index) => world.cameras[index].canvas = Some(canvas),
                _ => unreachable!("slot_accepts проверил тип"),
            }
            world.touch();
            world.rebuild_ui();
            if let (Some(before), Some(after)) = (before, world.get_entity(slot)) {
                session.push_entity_edit(world, slot, before, after);
            }
            Ok(format!("Интерфейс «{}» → {target}", drag.label))
        }
        AssetKind::Texture => match slot {
            EntitySlot::Decal(index) => assign_texture_to_decal(world, session, index, &drag.key),
            EntitySlot::FogVolume(index) => {
                let key = format!("{ROOT}/{}", drag.key);
                if world.textures.id_of(&key).is_none() {
                    let asset = crate::texture_import::load_material_asset(&key)
                        .map_err(|e| e.to_string())?;
                    Arc::make_mut(&mut world.textures).push_asset(asset);
                }
                let before = world
                    .get_entity(slot)
                    .ok_or_else(|| "Объём исчез из сцены".to_string())?;
                let mut after = world.fog_volume_nodes[index].clone();
                after.texture = Some(key);
                world.set_entity(slot, crate::world::EntityValue::FogVolume(after.clone()));
                world.touch();
                session.push_entity_edit(
                    world,
                    slot,
                    before,
                    crate::world::EntityValue::FogVolume(after),
                );
                Ok(format!("Density atlas «{}» → {target}", drag.label))
            }
            _ => unreachable!("slot_accepts проверил тип"),
        },
        AssetKind::DecalMaterial => {
            let EntitySlot::Decal(index) = slot else {
                unreachable!("slot_accepts проверил тип");
            };
            let gesref = crate::scene::GesRef {
                uid: world.assets.uid_of(&drag.key).unwrap_or(0),
                path: drag.key.clone(),
            };
            let before = world.get_entity(slot);
            let mut after = world.decals[index].clone();
            after.material = Some(gesref.clone());
            world
                .resolve_decal_material(&mut after.snapshot, &gesref)
                .map_err(|e| e.to_string())?;
            world.decals[index] = after;
            world.touch();
            if let (Some(before), Some(after)) = (before, world.get_entity(slot)) {
                session.push_entity_edit(world, slot, before, after);
            }
            Ok(format!("Материал декали «{}» → {target}", drag.label))
        }
        _ => Err(format!("{} не назначается сущности", kind_name(drag.kind))),
    }
}

fn slot_index(slot: crate::world::EntitySlot) -> usize {
    match slot {
        crate::world::EntitySlot::Object(index) => index,
        _ => unreachable!("object slot гарантирован slot_accepts"),
    }
}

/// Цель назначения во viewport — прежний приоритет редакторского выделения.
fn assign_drag_to_viewport(
    world: &mut World,
    session: &mut EditorSession,
    drag: &DragAsset,
) -> Result<String, String> {
    use crate::world::EntitySlot;
    let (slot, surface) = match drag.kind {
        AssetKind::DeformableAsset | AssetKind::DeformableMaterial | AssetKind::SdfCollider => (
            session
                .selected
                .map(EntitySlot::Object)
                .or_else(|| session.selected_group.map(EntitySlot::Group))
                .ok_or_else(|| "Выделите объект или группу".to_string())?,
            None,
        ),
        AssetKind::Material => (
            session
                .selected
                .map(EntitySlot::Object)
                .ok_or_else(|| "Сначала выделите объект".to_string())?,
            session.selected_surface,
        ),
        AssetKind::ShaderGraph => {
            if let Some(index) = session.selected_fog_volume {
                (EntitySlot::FogVolume(index), None)
            } else {
                (
                    session
                        .selected
                        .map(EntitySlot::Object)
                        .ok_or_else(|| "Выделите объект или туманный объём".to_string())?,
                    session.selected_surface,
                )
            }
        }
        AssetKind::ShaderCode => (
            session
                .selected
                .map(EntitySlot::Object)
                .ok_or_else(|| "Сначала выделите объект".to_string())?,
            None,
        ),
        AssetKind::BehaviorGraph => {
            let slot = session
                .selected
                .map(EntitySlot::Object)
                .or_else(|| session.selected_camera.map(EntitySlot::Camera))
                .or_else(|| session.selected_light.map(EntitySlot::Light))
                .or_else(|| session.selected_group.map(EntitySlot::Group))
                .ok_or_else(|| "Выделите объект, камеру, свет или группу".to_string())?;
            (slot, None)
        }
        AssetKind::UiDocument => {
            let slot = session
                .selected
                .map(EntitySlot::Object)
                .or_else(|| session.selected_group.map(EntitySlot::Group))
                .or_else(|| session.selected_camera.map(EntitySlot::Camera))
                .ok_or_else(|| "Выделите объект, группу или камеру".to_string())?;
            (slot, None)
        }
        AssetKind::Texture | AssetKind::DecalMaterial => (
            texture_drag_decal_target(world, session)
                .map(EntitySlot::Decal)
                .ok_or_else(|| "Сначала выделите декаль".to_string())?,
            None,
        ),
        _ => return Err(format!("{} не назначается сущности", kind_name(drag.kind))),
    };
    assign_drag_to_slot(world, session, drag, slot, surface)
}

fn report_assignment(session: &mut EditorSession, result: Result<String, String>) {
    match result {
        Ok(message) => {
            log::info!("{message}");
            session.add_toast(crate::toast::Kind::Success, message);
        }
        Err(error) => {
            log::warn!("{error}");
            session.add_toast(crate::toast::Kind::Error, error);
        }
    }
}

fn unsupported_drop(session: &mut EditorSession, message: impl Into<String>) {
    let message = message.into();
    log::info!("{message}");
    session.add_toast(crate::toast::Kind::Warn, message);
}

/// Дроп груза: над вьюпортом — спавн в точке курсора (луч в землю);
/// над панелью — отмена перетаскивания. Меш спавнит объект, звук —
/// эмиттер (этап 11d). Дроп на строку дерева — перенос файла (DB1).
pub(crate) fn drop_payload(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    pos: Option<Pos2>,
) {
    let drag = egui::DragAndDrop::payload::<DragAsset>(ui.ctx());
    let (Some(drag), Some(pos)) = (drag, pos) else {
        // Гасить нечего/нечем: вызов только на кадре релиза (drag_stopped),
        // а плагин DragAndDrop egui сам сожрёт груз в on_end_pass этого кадра.
        return;
    };
    // Дроп на строку дерева — перенос файла (DB1): цель запомнила tree_ui
    // этого же кадра (дерево рисуется раньше сетки).
    if let Some(dest) = session.browser.drop_folder.take() {
        egui::DragAndDrop::clear_payload(ui.ctx());
        if let Some(rejected) =
            asset_drop_preview(ui.ctx()).filter(|p| p.target == AssetDropTarget::Folder && !p.valid)
        {
            session.add_toast(crate::toast::Kind::Warn, rejected.action);
            return;
        }
        let rels = session.browser.file_drag_rels(&drag);
        if rels.is_empty() {
            session.add_toast(
                crate::toast::Kind::Warn,
                "Нет файлов или папок для переноса",
            );
            return;
        }
        let copy = ui.input(|input| input.modifiers.ctrl || input.modifiers.command);
        transfer_assets(world, session, &rels, &dest, copy);
        return;
    }
    if drag.kind == AssetKind::Folder {
        egui::DragAndDrop::clear_payload(ui.ctx());
        session.add_toast(
            crate::toast::Kind::Warn,
            "Папку можно переносить только в папку".to_string(),
        );
        return;
    }
    // Hierarchy и Inspector регистрируют цель в текущем кадре. Даже
    // несовместимая строка/поле блокирует fallback во viewport.
    let preview = asset_drop_preview(ui.ctx())
        .or_else(|| viewport_asset_drop_preview(ui.ctx(), world, session, &drag, pos));
    if let Some(preview) = preview.as_ref() {
        if preview.rect.contains(pos) {
            match preview.target {
                AssetDropTarget::Entity(id) => {
                    egui::DragAndDrop::clear_payload(ui.ctx());
                    if !preview.valid {
                        session.add_toast(crate::toast::Kind::Warn, preview.action.clone());
                        return;
                    }
                    let result = crate::editor::EditorSession::entity_slot_of_id(world, id)
                        .ok_or_else(|| "Цель исчезла из сцены".to_string())
                        .and_then(|slot| assign_drag_to_slot(world, session, &drag, slot, None));
                    report_assignment(session, result);
                    return;
                }
                AssetDropTarget::InspectorField => {
                    if !preview.valid {
                        session.add_toast(crate::toast::Kind::Warn, preview.action.clone());
                    }
                    egui::DragAndDrop::clear_payload(ui.ctx());
                    return;
                }
                _ => {}
            }
        }
    }
    // Текстура или шейдер-функция, отпущенная над холстом шейдер-графа:
    // snarl_ui этого же кадра (панель рисуется НИЖЕ браузера в док-блоке
    // и плавающей секции) и ставит ноду ConstantTexture. Груз НЕ гасим:
    // он ещё нужен панели — входной безусловный clear_payload убивал его
    // ДО этой проверки, и нода не появлялась никогда (регрессия SG26-DnD).
    if matches!(drag.kind, AssetKind::Texture | AssetKind::ShaderFunction) {
        if let Some(rect) = sg_canvas_surface(session) {
            if rect.contains(pos) {
                return;
            }
        }
    }
    // Кривые назначаются только полям инспектора частиц. Такое поле само
    // забирает груз на кадре релиза; сюда доходят промахи и другие панели.
    if drag.kind == AssetKind::Curve {
        unsupported_drop(
            session,
            format!(
                "Кривая «{}» не назначена — бросьте её на поле кривой в «Параметрах»",
                drag.label
            ),
        );
        egui::DragAndDrop::clear_payload(ui.ctx());
        return;
    }
    let over_viewport = scene_drop_rect(ui.ctx(), session).contains(pos)
        && !session.ui_rects.iter().any(|rect| rect.contains(pos))
        && !crate::editor::pointer_over_egui_area_for_dnd(ui.ctx(), pos);
    if !over_viewport {
        // Мимо вьюпорта и мимо панелей-потребителей: груз доживёт до
        // on_end_pass — релиз в этом кадре плагин сожрёт сам.
        return;
    }
    if let Some(preview) = preview.as_ref() {
        if preview.target == AssetDropTarget::Viewport && !preview.valid {
            session.add_toast(crate::toast::Kind::Warn, preview.action.clone());
            egui::DragAndDrop::clear_payload(ui.ctx());
            return;
        }
    }
    // Ниже — пути-потребители (спавн/назначение): груз больше никому не
    // нужен, гасим сами (защита от вызова вне кадра релиза).
    egui::DragAndDrop::clear_payload(ui.ctx());
    // Мультивыделение: груз из тайла выделения несёт ВСЁ выделение.
    // Спавнится пачкой только то, что спавнится типом гружёного ключа
    // (меши — мешами, звуки — эмиттерами); назначаемые типы (графы,
    // материалы) — по одному гружённому ключу, как раньше.
    let keys = session.browser.spawn_drag_keys(&drag.key);
    let ppp = ui.ctx().pixels_per_point();
    let (w, h) = session.browser.win_px;
    let screen = (pos.x * ppp, pos.y * ppp);
    let viewport = (w.max(1.0) as u32, h.max(1.0) as u32);
    match drag.kind {
        AssetKind::Sound => {
            for k in keys
                .iter()
                .filter(|k| spawn_drag_accepts(&drag, k.as_str()))
            {
                let label = if k.as_str() == drag.key {
                    drag.label.clone()
                } else {
                    last_seg(k).to_string()
                };
                session.spawn_emitter_at(world, screen, viewport, k, &label)
            }
        }
        // Префаб: спавн инстанса в точку дропа (этап 14b).
        AssetKind::Prefab => {
            for k in keys
                .iter()
                .filter(|k| spawn_drag_accepts(&drag, k.as_str()))
            {
                session.spawn_prefab_at(world, screen, viewport, k);
            }
        }
        // Скелет — данные скиновых мешей, сам по себе не спавнится.
        AssetKind::Skeleton => unsupported_drop(
            session,
            "Скелет не размещается во viewport — назначьте его в поле «Скелет» объекта",
        ),
        // Клипы анимации (.gean, AN1): вливаются в скин меша с тем же
        // именем скелета при его загрузке — файл должен лежать рядом
        // с источником меша.
        AssetKind::AnimationClip => unsupported_drop(
            session,
            "Клип вливается в скин меша — положите его рядом с источником меша",
        ),
        // ShaderGraph сначала создаёт .gmat, затем оба типа используют общее
        // назначение с undo и сохранением selected_surface.
        AssetKind::ShaderGraph | AssetKind::Material => {
            let result = assign_drag_to_viewport(world, session, &drag);
            report_assignment(session, result);
        }
        // Рукописный шейдер (SG16): класс surface/glass проверяется общим
        // назначением; ошибка договора остаётся в shader report.
        AssetKind::ShaderCode => {
            let result = assign_drag_to_viewport(world, session, &drag);
            report_assignment(session, result);
        }
        // Визуальный скрипт (23b): общий путь для объекта/камеры/света/группы.
        AssetKind::BehaviorGraph => {
            let result = assign_drag_to_viewport(world, session, &drag);
            report_assignment(session, result);
        }
        // Функция (SG19): на объект не назначается — она подключается нодой
        // «Вызов функции» в редакторе графа.
        AssetKind::ShaderFunction => unsupported_drop(
            session,
            format!(
                "Функция «{}» подключается нодой «Вызов функции» в редакторе графа",
                drag.label
            ),
        ),
        // Игровой UI: общий поставщик canvas для Object/Group/Camera.
        AssetKind::UiDocument => {
            let result = assign_drag_to_viewport(world, session, &drag);
            report_assignment(session, result);
        }
        // Текстура на выделенную декаль (50c): слот её .gdm (свободный:
        // albedo → normal → mr), без материала — новый .gdm в assets/decals/.
        // Без выделенной декали — прежний спавн меша с текстурой.
        AssetKind::Texture => {
            if let Some(index) = session.selected_fog_volume {
                let result = assign_drag_to_slot(
                    world,
                    session,
                    &drag,
                    crate::world::EntitySlot::FogVolume(index),
                    None,
                );
                report_assignment(session, result);
                return;
            }
            // Назначение декали — по гружённому ключу, как раньше.
            if texture_drag_decal_target(world, session).is_some() {
                let result = assign_drag_to_viewport(world, session, &drag);
                report_assignment(session, result);
                return;
            }
            // Мимо декали — спавн мешей с текстурой: всё выделение.
            for k in keys
                .iter()
                .filter(|k| spawn_drag_accepts(&drag, k.as_str()))
            {
                session.spawn_mesh_at(world, screen, viewport, k);
            }
        }
        // Материал декали: общая ссылка + resolve + entity undo.
        AssetKind::DecalMaterial => {
            let result = assign_drag_to_viewport(world, session, &drag);
            report_assignment(session, result);
        }
        // NLA-композиция (.genla): во вьюпорт не спавнится — назначается
        // аниматору объекта через окно «НЛА» / панель «Анимация».
        AssetKind::NlaComposition => unsupported_drop(
            session,
            format!(
                "NLA «{}» назначается в поле «NLA» инспектора объекта",
                drag.label
            ),
        ),
        // Анимационная машина (.geam): во вьюпорт не спавнится — назначается
        // аниматору объекта через поле сцены «Машина» или ноду «Машина:
        // назначить» (путь .geam).
        AssetKind::GameplaySchema | AssetKind::GameplayProfile => unsupported_drop(session, "Компоненты назначаются в инспекторе объекта"),
        AssetKind::AnimMachine => unsupported_drop(
            session,
            format!(
                "Анимационная машина «{}» назначается в поле «Машина» инспектора объекта",
                drag.label
            ),
        ),
        // Последовательность (.geseq): назначается сцене кнопкой в её окне.
        AssetKind::DeformableAsset | AssetKind::DeformableMaterial | AssetKind::SdfCollider => {
            let result = assign_drag_to_viewport(world, session, &drag);
            report_assignment(session, result);
        }
        AssetKind::ColorLut => unsupported_drop(
            session,
            "Выберите LUT в Пост-обработка → Эффекты камеры и цвет → 3D Color LUT",
        ),
        AssetKind::Sequence => unsupported_drop(
            session,
            format!(
                "Последовательность «{}» назначается сцене кнопкой в окне «Последовательность»",
                drag.label
            ),
        ),
        // Спавнящееся по умолчанию (меш, в т.ч. встроенные примитивы):
        // пачка выделения спавнится пачкой в точку дропа.
        _ => {
            for k in keys
                .iter()
                .filter(|k| spawn_drag_accepts(&drag, k.as_str()))
            {
                session.spawn_mesh_at(world, screen, viewport, k);
            }
        }
    }
}

/// Новый .gdm для текстуры, дропнутой на декаль без материала (50c):
/// assets/decals/<stem текстуры>.gdm, альбедо-слот заполнен. rel ассета.
pub(crate) fn create_decal_material_asset(texture_rel: &str) -> Result<String, String> {
    let stem = std::path::Path::new(texture_rel)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("decal")
        .to_string();
    std::fs::create_dir_all(std::path::Path::new(ROOT).join("decals"))
        .map_err(|e| format!("assets/decals: {e}"))?;
    let mut rel = format!("decals/{stem}.gdm");
    let mut i = 1;
    while std::path::Path::new(ROOT).join(&rel).exists() {
        rel = format!("decals/{stem}_{i}.gdm");
        i += 1;
    }
    let mut mat = crate::graphon_material::DecalMaterial::new(&stem);
    mat.albedo = Some(crate::scene::GesRef {
        uid: 0,
        path: texture_rel.to_string(),
    });
    let text = mat
        .to_gdm_string()
        .map_err(|e| format!("{rel}: согласование: {e}"))?;
    std::fs::write(std::path::Path::new(ROOT).join(&rel), text)
        .map_err(|e| format!("{rel}: запись: {e}"))?;
    log::info!("материал декали создан: {rel}");
    Ok(rel)
}

/// Текстура, дропнутая на декаль (50c): свободный слот .gdm ассета
/// (правка на диске, как у .gmat — 43), декали без материала — новый ассет.
/// Undo — entity-правка декали (ссылка+снапшот).
pub(crate) fn assign_texture_to_decal(
    world: &mut World,
    session: &mut EditorSession,
    di: usize,
    tex_key: &str,
) -> Result<String, String> {
    if world.decals.get(di).is_none() {
        return Err("Декаль исчезла из сцены".to_string());
    }
    let tex_rel = crate::world::graph_rel_key(tex_key);
    let mat_rel = match world.decals[di].material.clone() {
        Some(g) => g.path,
        None => create_decal_material_asset(&tex_rel)?,
    };
    let path = std::path::Path::new(ROOT).join(&mat_rel);
    let text =
        std::fs::read_to_string(&path).map_err(|e| format!("Материал декали «{mat_rel}»: {e}"))?;
    let mut mat = crate::graphon_material::DecalMaterial::from_gdm_str(&text)
        .map_err(|_| format!("Материал декали «{mat_rel}» не разбирается"))?;
    let gdm_slot = if mat.albedo.is_none() {
        "albedo"
    } else if mat.normal.is_none() {
        "normal"
    } else if mat.mr.is_none() {
        "mr"
    } else {
        return Err(format!(
            "Материал «{mat_rel}»: все слоты заняты — освободите слот вручную"
        ));
    };
    let tex_ref = crate::scene::GesRef {
        uid: 0,
        path: tex_rel.clone(),
    };
    match gdm_slot {
        "albedo" => mat.albedo = Some(tex_ref),
        "normal" => mat.normal = Some(tex_ref),
        _ => mat.mr = Some(tex_ref),
    }
    let text = mat
        .to_gdm_string()
        .map_err(|e| format!("Материал декали «{mat_rel}»: {e}"))?;
    std::fs::write(&path, text).map_err(|e| format!("Материал декали «{mat_rel}»: запись: {e}"))?;
    let gesref = crate::scene::GesRef {
        uid: world.assets.uid_of(&mat_rel).unwrap_or(0),
        path: mat_rel.clone(),
    };
    let slot = crate::world::EntitySlot::Decal(di);
    let before = world.get_entity(slot);
    let mut after = world.decals[di].clone();
    after.material = Some(gesref.clone());
    world
        .load_decal_material(&mat_rel)
        .map_err(|e| format!("Материал декали «{mat_rel}»: {e}"))?;
    world
        .resolve_decal_material(&mut after.snapshot, &gesref)
        .map_err(|e| format!("Материал декали «{mat_rel}»: {e}"))?;
    world.decals[di] = after;
    world.touch();
    if let (Some(before), Some(after)) = (before, world.get_entity(slot)) {
        session.push_entity_edit(world, slot, before, after);
    }
    Ok(format!(
        "Текстура «{tex_rel}» → слот {gdm_slot} материала «{mat_rel}»"
    ))
}

/// Миниатюра PNG (read-only decode в фоне + GPU-текстура на главном).
pub(crate) fn texture_thumb(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    rel: &str,
) -> Option<egui::TextureHandle> {
    if let Some(handle) = session.browser.thumbs.get(rel) {
        return Some(handle.clone());
    }
    if session.browser.thumb_pending.contains(rel) {
        return None;
    }
    let image = match session.browser.thumb_images.get(rel) {
        Some(cached) => cached.clone(),
        None => {
            let resolved = crate::gltf::resolve_asset_path(&format!("{ROOT}/{rel}"));
            if resolved.is_file() && !crate::texture_import::texture_runtime_ready(&resolved) {
                // Конверсия и `.meta` остаются на главном потоке. В steady-state
                // сюда не попадаем: worker читает только готовый runtime.
                let decoded = crate::texture_import::load_texture_at(&resolved).ok().map(
                    |(rgba, w, h, _)| {
                        let (bytes, tw, th) = downsample_rgba(&rgba, w, h, 128);
                        egui::ColorImage::from_rgba_unmultiplied([tw as usize, th as usize], &bytes)
                    },
                );
                session
                    .browser
                    .thumb_images
                    .insert(rel.to_string(), decoded.clone());
                decoded
            } else {
                session.browser.request_thumb(rel, resolved);
                None
            }
        }
    }?;
    let handle =
        ui.ctx()
            .load_texture(format!("thumb:{rel}"), image, egui::TextureOptions::NEAREST);
    session
        .browser
        .thumbs
        .insert(rel.to_string(), handle.clone());
    Some(handle)
}

/// Двойной клик по PNG: слой в материал выделенному. Неимпортированную
/// текстуру импортируем в библиотеку на месте.
pub(crate) fn assign_texture_to_selected(
    world: &mut World,
    session: &mut EditorSession,
    rel: &str,
) {
    let name = format!("{ROOT}/{rel}");
    let layer = match world.textures.id_of(&name) {
        Some(layer) => layer,
        None => {
            let asset = match crate::texture_import::load_material_asset(&name) {
                Ok(data) => data,
                Err(e) => {
                    log::warn!("текстура {rel}: {e}");
                    return;
                }
            };
            let id = Arc::make_mut(&mut world.textures).push_asset(asset);
            world.touch();
            log::info!("текстура {rel} добавлена в библиотеку");
            id
        }
    };
    session.assign_texture(world, layer);
}

/// Тайлы процедурных мешей (виртуальная папка «Встроенные»).
/// Тайлы текущего листинга: «Встроенные» (процедурные меши) либо записи
/// папки/поиска. Раскладку (сетка/колонка) выбирает вызывающий.
#[cfg(test)]
pub(crate) fn listing_tiles(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
    entries: &[AssetEntry],
    search_active: bool,
    cwd: &str,
) {
    if !search_active && cwd == BUILTIN_REL {
        builtin_tiles(ui, world, session, previews);
    } else {
        for e in entries {
            entry_tiles(ui, world, session, previews, e);
        }
    }
}

#[cfg(test)]
pub(crate) fn builtin_tiles(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
) {
    for (name, label) in [("plane", "Плоскость"), ("cube", "Куб"), ("sphere", "Сфера")]
    {
        mesh_tile(ui, world, session, previews, name, label, "", (0, None));
    }
}

/// Копия файла ассета в соответствующий подкаталог assets/ с загрузкой в
/// библиотеки мира (меш — все меши файла, текстура — слой, сцена — файл).
/// Файловый диалог; публичная — кнопка есть и в футере «Иерархии».
pub fn import_dialog(world: &mut World, session: &mut EditorSession) {
    let Some(files) = rfd::FileDialog::new()
        .add_filter(
            "Ассеты (glTF, blend, GEM, SpeedTree XML, PNG, JPG, TGA, GES, GENAV, WAV)",
            &[
                "gltf", "glb", "blend", "gem", "xml", "gesk", "gskel", "gean", "png", "jpg",
                "jpeg", "tga", "exr", "hdr", "ges", "gesp", "genav", "wav", "ogg", "mp3", "flac",
                "gsg", "geb", "gcs", "gcp", "wgsl", "gdf", "gdfm", "gsdf", "cube",
            ],
        )
        .set_title("Импорт ассетов")
        .pick_files()
    else {
        return;
    };
    let mut last_kind = None;
    let mut imported = 0usize;
    for f in &files {
        if import_one(world, f, None) {
            imported += 1;
            last_kind = classify(&f.file_name().unwrap_or_default().to_string_lossy());
        }
    }
    session.browser.invalidate();
    if imported > 0 {
        // Реестр uid свежий: у новых ассетов уже есть .meta (их заводит
        // import_one), скан подхватывает их в карту.
        world.rescan_assets();
        // Индекс ссылок устарел: сцены могли получить новые ассеты.
        session.refs_dirty = true;
    }
    if let Some(kind) = last_kind {
        // Импорт переоткрывает папку назначения — новый ассет сразу виден.
        session.browser.navigate(subdir_of(kind));
    }
    log::info!("импорт завершён: {imported} файл(ов)");
    let chosen = files.len();
    if chosen == imported && imported > 0 {
        session.add_toast(
            crate::toast::Kind::Success,
            format!("Импортировано файлов: {imported}"),
        );
    } else if imported == 0 {
        session.add_toast(
            crate::toast::Kind::Error,
            format!("Импорт не удался: выбранных файлов {chosen}"),
        );
    } else {
        session.add_toast(
            crate::toast::Kind::Warn,
            format!("Импортировано {imported} из {chosen}"),
        );
    }
}

/// Копия файла ассета в `root`/папку назначения + sidecar .meta с uid
/// (14a). `dest_dir` — None: подкаталог по типу ассета (кнопка «Импорт»),
/// Some(rel): указанная папка (дроп из проводника). Возвращает (путь,
/// rel, тип); None — тип не распознан или копирование не удалось.
pub(crate) fn import_copy(
    root: &Path,
    src: &Path,
    dest_dir: Option<&str>,
) -> Option<(PathBuf, String, AssetKind)> {
    let raw_name = src.file_name().map(|n| n.to_string_lossy().into_owned())?;
    let kind = classify(&raw_name)?;
    // «#» ломает разбор ссылки «file:путь#имя» — заменяем при копировании.
    let file_name = raw_name.replace('#', "_");
    let dir_rel = dest_dir.unwrap_or(subdir_of(kind));
    let dest_dir_abs = match fs_ops::checked_rel(root, dir_rel, true) {
        Ok(path) => path,
        Err(e) => {
            log::warn!("импорт {raw_name}: {e}");
            return None;
        }
    };
    if let Err(e) = std::fs::create_dir_all(&dest_dir_abs) {
        log::warn!("импорт {raw_name}: не удалось создать каталог: {e}");
        return None;
    }
    let dest = match unique_copy_dest(&dest_dir_abs, &file_name) {
        Ok(dest) => dest,
        Err(e) => {
            log::warn!("импорт {raw_name}: {e}");
            return None;
        }
    };
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or(file_name);
    let rel = if dir_rel.is_empty() {
        name.clone()
    } else {
        format!("{dir_rel}/{name}")
    };
    // Стабильный uid ассета (этап 14a): sidecar .meta рядом с файлом —
    // источник истины для ссылок «uid + путь» в сценах .ges.
    if let Err(error) = fs_ops::publish_file_bundle(&dest, |staged| {
        copy_file_new(src, staged).map_err(|e| e.to_string())?;
        if let Some(meta_kind) = crate::asset_ids::meta_kind_of(&name) {
            crate::asset_ids::ensure_uid(staged, meta_kind).ok_or("не удалось создать .meta")?;
        }
        Ok(())
    }) {
        log::warn!("импорт {rel}: {error}");
        return None;
    }
    Some((dest, rel, kind))
}

/// Импорт одного файла: false — файл пропущен (причина в логе).
/// `dest_dir` — целевая папка (rel от корня; дроп из проводника — текущая
/// папка браузера), None — по типу ассета, как у кнопки «Импорт».
pub(crate) fn import_one(world: &mut World, src: &Path, dest_dir: Option<&str>) -> bool {
    let Some((dest, rel, kind)) = import_copy(&PathBuf::from(ROOT), src, dest_dir) else {
        return false;
    };

    match kind {
        // Шейдер-граф (SG5): компиляция ленивая, при назначении материалу.
        AssetKind::ShaderGraph => {}
        // Материал-ассет (43): данные без загрузки — при назначении.
        AssetKind::Material => {}
        // Материал декали (50b): данные без загрузки — при назначении.
        AssetKind::DecalMaterial => {}
        // Исходник шейдера (SG14b): данные без загрузки — «Импорт как граф».
        AssetKind::ShaderCode => {}
        // Функция (SG19): данные без загрузки — загрузит потребитель.
        AssetKind::ShaderFunction => {}
        // Визуальный скрипт (23b): компиляция ленивая, в start_play.
        AssetKind::BehaviorGraph | AssetKind::GameplaySchema | AssetKind::GameplayProfile => {}
        // Игровой UI (.gui): на сущности не назначается (канвас сцены —
        // настройка ui_doc); активный документ подхватывает правку
        // вотчером (reimport_asset → reload_ui_doc_if_active).
        AssetKind::UiDocument => {}
        // Кривая/градиент (.gecv): данные без загрузки — пикер частиц
        // догружает лениво (load_curve_asset).
        AssetKind::Curve => {}
        // Карта ввода (.geim): данные без загрузки — менеджер ввода
        // догружает лениво (InputBindings::sync).
        AssetKind::InputMap => {}
        // Навмеш (.genav): данные без загрузки — декодится при открытии
        // сцены (world/load.rs) и в окне «Навмеш».
        AssetKind::NavMesh => {}
        // NLA-композиция (.genla): данные без загрузки — окно «НЛА»
        // догружает ассет при открытии (черновик с диска).
        AssetKind::NlaComposition => {}
        // Анимационная машина (.geam): данные без загрузки — назначение
        // аниматору догружает её (load_machine_asset по полю сцены / ноде
        // «Машина: назначить»), как у .genla.
        AssetKind::AnimMachine => {}
        // Последовательность (.geseq): данные без загрузки — окно читает
        // черновик с диска, мир — по ссылке settings.sequence.
        AssetKind::Sequence | AssetKind::ColorLut => {}
        AssetKind::DeformableAsset | AssetKind::DeformableMaterial | AssetKind::SdfCollider => {}
        AssetKind::Mesh => {
            // Нативный .gem (этап 16c): читается напрямую, один меш на файл.
            if is_gem(&dest) {
                match crate::gem_convert::load_gem_full(&dest) {
                    Ok(lm) => {
                        Arc::make_mut(&mut world.meshes).push_full(format!("file:{rel}"), lm);
                    }
                    Err(e) => {
                        log::warn!("импорт {rel}: {e}");
                        return false;
                    }
                }
                return true;
            }
            // .blend сперва конвертируется в GLB (Blender, кэш по mtime) —
            // он нужен для списка имён; сами меши грузит ЕДИНЫЙ диспетчер
            // (этап 18a): runtime-.gem, скины, настройки импорта — как при
            // загрузке сцены.
            // SpeedTree raw XML: конверсия в первоклассный .gem + текстуры
            // + .gmat (speedtree.rs); библиотеку дальше наполняет сам .gem.
            let mut key_rel = rel.clone();
            let mesh_src = if is_blend(&dest) {
                match crate::blend::ensure_glb(&dest) {
                    Ok(glb) => glb,
                    Err(e) => {
                        log::warn!("импорт {rel}: {e}");
                        return false;
                    }
                }
            } else if crate::content_browser::is_speedtree_raw(&dest) {
                match crate::speedtree::import_speedtree_source(&dest) {
                    Ok(st) => key_rel = st.gem_rel,
                    Err(e) => {
                        log::warn!("импорт {rel}: {e}");
                        return false;
                    }
                }
                dest.with_extension("gem")
            } else {
                dest.clone()
            };
            let names = read_visual_mesh_names(&mesh_src);
            if names.is_empty() {
                log::warn!("импорт {rel}: мешей нет или файл не читается");
                return false;
            }
            let meshes = Arc::make_mut(&mut world.meshes);
            for n in &names {
                let key = format!("file:{key_rel}#{n}");
                match crate::world::load_file_mesh_full(&key) {
                    // Группа LOD (49b): диспетчер возвращает base-имя — пуш
                    // один раз, ссылки с суффиксами регистрируются алиасами.
                    Ok((name, lm)) => {
                        if meshes.id_of(&name).is_none() {
                            meshes.push_full(name.clone(), lm);
                        }
                        if name != key {
                            if let Some(id) = meshes.id_of(&name) {
                                meshes.add_alias(key, id);
                            }
                        }
                    }
                    Err(e) => log::warn!("импорт {rel}#{n}: {e}"),
                }
            }
            // Автоэкспорт (BL6): .blend при импорте сразу материализует
            // первоклассные .gem/.gesk рядом с source — без ручного
            // «Экспорт в .gem». Ошибка не роняет импорт: runtime-версии
            // уже в библиотеке. Рескан/инвалидация — у вызывающих
            // (drain_os_drops/import_dialog после import_one).
            if is_blend(&dest) {
                if let Err(e) = export_gem_for_source_in(std::path::Path::new(ROOT), world, &rel) {
                    log::warn!("{e}");
                }
            }
        }
        // Скелет + клипы (.gesk, этап 16c): файл на диске и .meta; в
        // библиотеки не грузится — читается вместе со скиновым .gem.
        AssetKind::Skeleton => {}
        // Клипы анимации (.gean, AN1): файл на диске и .meta; в скины
        // вливается при загрузке меша (merge по имени скелета).
        AssetKind::AnimationClip => {}
        AssetKind::Texture => {
            // Импорт текстур (по образцу Unigine): .gtex собирается сразу
            // (пресет постфикса фиксируется в .meta), слой — в библиотеку.
            match crate::texture_import::load_material_asset(&format!("{ROOT}/{rel}")) {
                Ok(asset) => {
                    Arc::make_mut(&mut world.textures).push_asset(asset);
                }
                Err(e) => {
                    log::warn!("импорт {rel}: {e}");
                    return false;
                }
            }
        }
        // Сцена и префаб — только файл на диске (двойной клик грузит сцену;
        // спавн префабов — этап 14b).
        AssetKind::Scene | AssetKind::Prefab => {}
        // Звук (этап 11d/37a): декод в библиотеку мира (ключ = путь, как
        // у текстур); битый файл — остаётся на диске, в библиотеку не идёт.
        AssetKind::Sound => match graphon_audio::buffer::load_audio(&dest) {
            Ok(asset) => {
                log::info!(
                    "звук «{rel}»: {:.2} сек, {} кан.",
                    asset.duration_secs(),
                    asset.channels
                );
                let key = format!("{ROOT}/{rel}");
                // Импорт снимает пометку «файла не было»: события секвенции
                // должны подхватить звук без перезагрузки сцены.
                world.missing_audio_buffers.remove(&key);
                Arc::make_mut(&mut world.audio_buffers).push(
                    key,
                    asset.samples,
                    asset.freq,
                    asset.channels,
                );
            }
            Err(e) => {
                log::warn!("импорт {rel}: {e}");
                return false;
            }
        },
        AssetKind::Folder => unreachable!("classify не возвращает Folder для файлов"),
    }
    world.touch();
    log::info!("импорт: {rel}");
    true
}

/// Экспорт мешей ассета-источника в первоклассные .gem/.gesk (этап 16c):
/// файлы появляются рядом с source и сразу грузятся в библиотеку под
/// ключами «file:<rel>» — превью, спавн и сцены работают как с .gem.
pub(crate) fn export_to_gem(world: &mut World, session: &mut EditorSession, rel: &str) {
    match export_gem_for_source_in(std::path::Path::new(ROOT), world, rel) {
        Ok(n) => {
            log::info!("экспорт {rel}: {n} меш(ей) → .gem/.gesk");
            world.rescan_assets();
            session.refs_dirty = true;
            session.browser.invalidate();
        }
        Err(e) => log::warn!("{e}"),
    }
}

/// Мировое ядро экспорта (BL6): source (.gltf/.glb/.blend) → первоклассные
/// .gem (+ .gesk при скине) рядом с source, пуш в библиотеку. Без session
/// и без rescan — ресcan/инвалидация у вызывающих (контекстное меню само,
/// дроп/диалог — после import_one, реимпорт — в reimport_mesh). Возвращает
/// число экспортированных мешей.
pub(crate) fn export_gem_for_source_in(
    root: &Path,
    world: &mut World,
    rel: &str,
) -> Result<usize, String> {
    let path = root.join(rel);
    let src = if is_blend(&path) {
        crate::blend::ensure_glb(&path).map_err(|e| format!("экспорт {rel}: {e}"))?
    } else {
        path.clone()
    };
    // Покраска (П5а) живёт у .blend: sidecar `<blend>.paint` — для
    // glTF/GLB это тот же файл.
    let items = crate::gem_convert::export_source_gems(&src, &path)
        .map_err(|e| format!("экспорт {rel}: {e}"))?;
    let parent = Path::new(rel)
        .parent()
        .and_then(|p| p.to_str())
        .unwrap_or("");
    {
        let meshes = Arc::make_mut(&mut world.meshes);
        for it in &items {
            let file = it
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let rel_gem = if parent.is_empty() {
                file
            } else {
                format!("{parent}/{file}")
            };
            meshes.push_full(
                format!("file:{rel_gem}"),
                graphon_render::mesh::LoadedMesh {
                    cpu: it.cpu.clone(),
                    skin: it.skin.clone(),
                    morphs: it.morphs.clone(),
                    bvh: None,
                    surfaces: it.surfaces.clone(),
                    lods: it.lods.clone(),
                    cols: it.cols.clone(),
                },
            );
        }
    }
    Ok(items.len())
}

/// «Импорт как сцену» (этапы 18b/18c): иерархия source → префаб .gesp
/// рядом с source. Файл-данные, мир не трогается — без undo (как импорт).
pub(crate) fn import_scene_as_prefab(world: &mut World, session: &mut EditorSession, rel: &str) {
    match crate::importer::import_as_prefab(rel, &world.assets) {
        Ok(info) => {
            world.rescan_assets();
            session.refs_dirty = true;
            session.browser.invalidate_asset(&info.rel);
            // Ключ тайла префаба — сам rel (см. entry_tiles).
            session.browser.select_single(&info.rel);
            log::info!(
                "готово: {} (меш-нод {}, пустышек {})",
                info.rel,
                info.mesh_nodes,
                info.groups
            );
        }
        Err(e) => log::warn!("{e}"),
    }
}

/// «Импорт как граф» (SG14b): .wgsl кодогена → соседний .gsg, открытие
/// в панели шейдер-графа. Ошибка разбора — статус с диагностикой строки.
pub(crate) fn import_wgsl_as_graph(world: &mut World, session: &mut EditorSession, rel: &str) {
    match crate::importer::import_wgsl_as_graph(rel) {
        Ok(gsg_rel) => {
            world.rescan_assets();
            session.refs_dirty = true;
            session.browser.invalidate_asset(&gsg_rel);
            session.browser.select_single(&gsg_rel);
            session.shader_editing = Some(gsg_rel);
            session.shader_editor_open = true;
            log::info!("импорт графа: {rel} → готово");
        }
        Err(e) => {
            // SG16: ошибка видима пользователю (модалка отчёта), не только в лог.
            session.load_error = Some(e);
        }
    }
}

/// Назначить рукописный .wgsl выделенному объекту (DnD в вьюпорт и пункт
/// контекст-меню): uid из загрузки, класс обязан совпасть с веткой рендера
/// (surface — непрозрачный, glass — прозрачный); пост/compute назначаются
/// в стеках сцены. Ошибка договора — в окно отчёта шейдера.
pub(crate) fn assign_shader_code_to_selected(
    world: &mut World,
    session: &mut EditorSession,
    rel: &str,
    label: &str,
) {
    let Some(instance) = session.selected else {
        log::info!("шейдер назначается выделенному объекту — выделения нет");
        return;
    };
    match assign_shader_code_to_instance(world, session, rel, instance) {
        Ok(()) => log::info!("шейдер «{label}» назначен инстансу {instance}"),
        Err(e) => log::warn!("шейдер «{label}»: {e}"),
    }
}

/// Назначение рукописного шейдера конкретному объекту для viewport/Hierarchy.
fn assign_shader_code_to_instance(
    world: &mut World,
    session: &mut EditorSession,
    rel: &str,
    instance: usize,
) -> Result<(), String> {
    let transparent = world
        .instances
        .get(instance)
        .map(|o| o.instance.transparent)
        .ok_or_else(|| "Объект исчез из сцены".to_string())?;
    let uid = match world.load_shader_code(rel) {
        Ok(uid) => uid,
        Err(e) => {
            session.shader_report = Some(("Ошибка рукописного шейдера".into(), e.clone()));
            return Err(e);
        }
    };
    if !world.graph_applies(uid, transparent) {
        return Err(
            "Класс шейдера не surface/glass или не совпал с прозрачностью объекта".to_string(),
        );
    }
    session.assign_shader(world, instance, uid);
    Ok(())
}

/// «Проверить» рукописный .wgsl: валидация договором shader_code с отчётом
/// в окне (класс/uid или текст ошибки). Загруженный ассет остаётся в мире —
/// это и есть подготовка к назначению.
pub(crate) fn check_shader_code(world: &mut World, session: &mut EditorSession, rel: &str) {
    match world.load_shader_code(rel) {
        Ok(uid) => {
            let kind = world
                .shader_kind_of(uid)
                .map(|k| format!("{k:?}"))
                .unwrap_or_default();
            session.shader_report = Some((
                "Шейдер валиден".into(),
                format!("{rel}\nкласс: {kind}\nuid: {uid}"),
            ));
        }
        Err(e) => {
            session.shader_report = Some(("Ошибка рукописного шейдера".into(), e));
        }
    }
}

/// Открыть файл в приложении по умолчанию (внешний текстовый редактор).
pub(crate) fn open_in_external_editor(rel: &str) {
    let path = PathBuf::from(ROOT).join(rel);
    let result = std::process::Command::new("cmd")
        .args(["/C", "start", "", &path.display().to_string()])
        .spawn();
    if let Err(e) = result {
        log::warn!("открытие {rel} во внешнем редакторе: {e}");
    }
}

/// Свободное имя «рукописный_<класс>[_N].wgsl» в `dir`, запись стартера
/// (эталон договора — заодно рабочий материал), прогрузка под uid, обновление
/// браузера. Возвращает rel созданного файла.
pub(crate) fn new_shader_code(
    world: &mut World,
    session: &mut EditorSession,
    dir: &str,
    kind: graphon_render::SgKind,
) -> String {
    use graphon_render::SgKind;
    let class = match kind {
        SgKind::Surface => "surface",
        SgKind::MaterialPass => "material_pass",
        SgKind::Glass => "glass",
        SgKind::Post => "post",
        SgKind::Sky => "sky",
        SgKind::Compute => "compute",
        // Функция (SG19) и свободный граф (SG20a) рукописного стартера
        // не имеют.
        SgKind::Function | SgKind::Free => "function",
        SgKind::Particle => "particle",
        SgKind::Volume => "volume",
        SgKind::Decal => "decal",
    };
    let root = PathBuf::from(ROOT);
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("рукописный_{class}.wgsl")
        } else {
            format!("рукописный_{class}_{i}.wgsl")
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if let Err(e) = std::fs::write(root.join(&rel), graphon_render::shader_code::starter(kind)) {
        log::warn!("создание {rel}: {e}");
        return rel;
    }
    match world.load_shader_code(&rel) {
        Ok(_) => log::info!("создан рукописный шейдер {rel}"),
        Err(e) => log::warn!("создан {rel}, но валидация не прошла: {e}"),
    }
    session.browser.invalidate_listing();
    session.browser.select_single(&rel);
    session.refs_dirty = true;
    rel
}

/// Создать материал-ассет (43) рядом с шейдером: <stem>.gmat с шейдером =
/// uid+путь источника (.gsg), прогрузка, обновление браузера.
/// Возвращает rel.
pub(crate) fn new_material_asset(
    world: &mut World,
    session: &mut EditorSession,
    shader_rel: &str,
) -> String {
    let dir = match shader_rel.rfind('/') {
        Some(i) => &shader_rel[..i],
        None => "",
    };
    let stem = last_seg(shader_rel)
        .strip_suffix(".gsg")
        .unwrap_or_else(|| last_seg(shader_rel));
    new_material_asset_at(world, session, dir, stem, Some(shader_rel))
}

/// «Создать материал» (Unity Create > Material): одиночный .gmat в папке
/// со встроенным PBR (shader = None — аналог Lit по умолчанию); шейдер-
/// граф выбирается в инспекторе.
pub(crate) fn new_material_asset_default(
    world: &mut World,
    session: &mut EditorSession,
    dir: &str,
) {
    new_material_asset_at(world, session, dir, "Новый материал", None);
}

/// Создать .gmat с дефолтными значениями: <stem>.gmat в dir, шейдер —
/// ссылка на ассет (None = встроенный PBR). Возвращает rel.
pub(crate) fn new_material_asset_at(
    world: &mut World,
    session: &mut EditorSession,
    dir: &str,
    stem: &str,
    shader_rel: Option<&str>,
) -> String {
    let mut mat = crate::graphon_material::GraphonMaterial::new(stem);
    mat.shader = shader_rel.map(|path| crate::scene::GesRef {
        uid: 0,
        path: path.to_string(),
    });
    write_material_asset(world, session, dir, stem, mat)
}

/// Записать готовый материал в dir/<stem>.gmat (уникальное имя — при
/// коллизии stem_1…stem_999), прогрузка, обновление браузера. Возвращает
/// rel ("" — свободных имён нет/запись не удалась).
pub(crate) fn write_material_asset(
    world: &mut World,
    session: &mut EditorSession,
    dir: &str,
    stem: &str,
    mat: crate::graphon_material::GraphonMaterial,
) -> String {
    let root = PathBuf::from(ROOT);
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}.gmat")
        } else {
            format!("{stem}_{i}.gmat")
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        log::warn!("создание материала: свободных имён нет");
        session.add_toast(
            crate::toast::Kind::Warn,
            "Свободных имён нет — материал не создан",
        );
        return rel;
    }
    let Ok(text) = mat.to_gmat_string() else {
        log::warn!("создание {rel}: не согласуется");
        session.add_toast(crate::toast::Kind::Error, "Материал не согласуется");
        return rel;
    };
    if let Err(e) = std::fs::write(root.join(&rel), text) {
        log::warn!("создание {rel}: {e}");
        session.add_toast(
            crate::toast::Kind::Error,
            format!("Создание {rel} не удалось: {e}"),
        );
        return rel;
    }
    match world.load_material_asset(&rel) {
        Ok(_) => {
            log::info!("создан материал {rel}");
            session.add_toast(
                crate::toast::Kind::Success,
                format!("Материал создан: {rel}"),
            );
        }
        Err(e) => {
            log::warn!("создан {rel}, но загрузка не прошла: {e}");
            session.add_toast(
                crate::toast::Kind::Warn,
                format!("Материал записан, но не загрузился: {e}"),
            );
        }
    }
    session.browser.invalidate_listing();
    session.browser.select_single(&rel);
    session.refs_dirty = true;
    rel
}

/// Дублировать материал (Unity-семантика): копия .gmat ссылается на ТОТ
/// ЖЕ шейдер — правки графа видны всем его материалам; независимы только
/// значения параметров и PBR-поля копии.
pub(crate) fn duplicate_material(
    world: &mut World,
    session: &mut EditorSession,
    rel: &str,
) -> String {
    let root = PathBuf::from(ROOT);
    let text = match std::fs::read_to_string(root.join(rel)) {
        Ok(t) => t,
        Err(e) => {
            log::warn!("дублирование {rel}: {e}");
            return String::new();
        }
    };
    let mut mat = match crate::graphon_material::GraphonMaterial::from_gmat_str(&text) {
        Ok(m) => m,
        Err(e) => {
            log::warn!("дублирование {rel}: .gmat не парсится: {e}");
            return String::new();
        }
    };
    let dir = match rel.rfind('/') {
        Some(i) => &rel[..i],
        None => "",
    };
    let stem = last_seg(rel)
        .strip_suffix(".gmat")
        .unwrap_or_else(|| last_seg(rel));

    // Новый .gmat: <stem>_copy*.gmat, имя «X копия», шейдер общий.
    let mut new_rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}_copy.gmat")
        } else {
            format!("{stem}_copy_{i}.gmat")
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            new_rel = candidate;
            break;
        }
    }
    if new_rel.is_empty() {
        log::warn!("дублирование {rel}: нет свободного имени для .gmat");
        return String::new();
    }
    mat.name = format!("{} копия", mat.name);
    if let Some(g) = &mut mat.shader {
        g.uid = 0; // резолвится загрузчиком по пути
    }
    if let Err(e) = std::fs::write(
        root.join(&new_rel),
        mat.to_gmat_string().unwrap_or_default(),
    ) {
        log::warn!("копия материала {new_rel}: {e}");
        return new_rel;
    }
    match world.load_material_asset(&new_rel) {
        Ok(_) => log::info!("дублирован материал {rel} → {new_rel}"),
        Err(e) => log::warn!("{new_rel} записан, но загрузка не прошла: {e}"),
    }
    session.browser.invalidate_listing();
    session.browser.select_single(&new_rel);
    session.refs_dirty = true;
    new_rel
}

/// Пресет «создать шейдер-граф»: пустая поверхность, Unlit, Custom Lighting
/// (свет нодами графа — как Unity Shader Graph Custom Lighting) или
/// граф-функция .gsf (SG19 — аналог Unity Sub Graph).
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum MaterialPreset {
    Surface,
    Unlit,
    CustomLighting,
    Volume,
    Decal,
    Function,
}

/// «Создать шейдер-граф» / «Создать шейдер-функцию» (Unity Create > Shader
/// Graph / Sub Graph): .gsg по пресету или .gsf-функция — материал
/// создаётся отдельно и выбирает граф пикером в инспекторе (материалы
/// и шейдеры — независимые ассеты).
pub(crate) fn new_shader_graph_asset(
    world: &mut World,
    session: &mut EditorSession,
    dir: &str,
    preset: MaterialPreset,
) {
    let root = PathBuf::from(ROOT);
    let (base_name, ext) = match preset {
        MaterialPreset::Surface => ("Новый шейдер-граф", "gsg"),
        MaterialPreset::Unlit => ("Новый unlit шейдер-граф", "gsg"),
        MaterialPreset::CustomLighting => ("Новый custom lighting шейдер-граф", "gsg"),
        MaterialPreset::Volume => ("Новый объёмный шейдер-граф", "gsg"),
        MaterialPreset::Decal => ("Новый Decal Shader Graph", "gsg"),
        MaterialPreset::Function => ("Новая шейдер-функция", "gsf"),
    };
    let mut gsg_rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{base_name}.{ext}")
        } else {
            format!("{base_name} ({}).{ext}", i + 1)
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            gsg_rel = candidate;
            break;
        }
    }
    if gsg_rel.is_empty() {
        return;
    }
    let stem = last_seg(&gsg_rel)
        .strip_suffix(&format!(".{ext}"))
        .unwrap_or(base_name)
        .to_string();
    let g = match preset {
        MaterialPreset::Surface => graphon_render::ShaderGraph::new_surface(&stem),
        MaterialPreset::Unlit => graphon_render::ShaderGraph::new_unlit(&stem),
        MaterialPreset::CustomLighting => graphon_render::ShaderGraph::new_custom_lighting(&stem),
        MaterialPreset::Volume => graphon_render::ShaderGraph::new_volume(&stem),
        MaterialPreset::Decal => graphon_render::ShaderGraph::new_decal(&stem),
        MaterialPreset::Function => graphon_render::ShaderGraph::new_function(&stem),
    };
    if let Err(e) = std::fs::write(root.join(&gsg_rel), g.to_gsg_string().unwrap_or_default()) {
        log::warn!("создание {gsg_rel}: {e}");
        return;
    }
    // Функция грузится своей дорожкой (SG19): тот же YAML, другой реестр.
    let load = if preset == MaterialPreset::Function {
        world.load_shader_function(&gsg_rel).map(|_| ())
    } else {
        world.load_shader_graph(&gsg_rel).map(|_| ())
    };
    match load {
        Ok(()) => {
            log::info!("создан шейдер-граф {gsg_rel}");
            session.browser.invalidate_listing();
            session.browser.select_single(&gsg_rel);
            session.refs_dirty = true;
        }
        Err(e) => log::warn!("{gsg_rel}: загрузка: {e}"),
    }
}

/// «Добавить сцену» (ПКМ по пустому месту браузера): пустая .ges-сцена
/// в показанной папке — тот же [`crate::scene::SceneData::empty`], что у
/// «Новой сцены» редактора, плюс sidecar .meta с uid (реестр ссылок).
/// Двойной клик по тайлу открывает её.
pub(crate) fn new_scene_file(session: &mut EditorSession, dir: &str) {
    let root = PathBuf::from(ROOT);
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            "Новая сцена.ges".to_string()
        } else {
            format!("Новая сцена ({}).ges", i + 1)
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        return;
    }
    let path = root.join(&rel);
    if let Err(e) = crate::scene::SceneData::empty().save_ges(&path.to_string_lossy(), None) {
        log::warn!("создание {rel}: {e}");
        return;
    }
    crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::Scene);
    session.browser.invalidate_listing();
    log::info!("создана сцена: {rel}");
}

/// Creates a native deformable source or material with a stable UID.
pub(crate) fn new_deformable_file(
    session: &mut EditorSession,
    dir: &str,
    kind: &str,
) -> Result<String, String> {
    use graphon_deform::{
        asset_formats::{DeformableAssetFile, DeformableMaterialFile, ASSET_VERSION},
        material::DeformableMaterial,
        mesh::DeformableMesh,
        topology::DeformableTopology,
    };
    let (stem, extension, meta) = match kind {
        "cloth" => (
            "Новая ткань",
            "gdf",
            crate::asset_ids::MetaKind::DeformableAsset,
        ),
        "soft_body" => (
            "Новое мягкое тело",
            "gdf",
            crate::asset_ids::MetaKind::DeformableAsset,
        ),
        "rods" => (
            "Новые стержни",
            "gdf",
            crate::asset_ids::MetaKind::DeformableAsset,
        ),
        "material" => (
            "Новый физический материал",
            "gdfm",
            crate::asset_ids::MetaKind::DeformableMaterial,
        ),
        _ => return Err(format!("unknown deformable asset type: {kind}")),
    };
    let root = PathBuf::from(ROOT);
    let rel = (0..1000)
        .map(|i| {
            let name = if i == 0 {
                format!("{stem}.{extension}")
            } else {
                format!("{stem}_{}.{}", i + 1, extension)
            };
            if dir.is_empty() {
                name
            } else {
                format!("{dir}/{name}")
            }
        })
        .find(|rel| !root.join(rel).exists())
        .ok_or("no available deformable asset filename")?;
    let path = root.join(&rel);
    if kind == "material" {
        DeformableMaterialFile {
            version: ASSET_VERSION,
            material: DeformableMaterial::default(),
        }
        .save(&path)?;
    } else {
        let mesh = match kind {
            "cloth" => DeformableMesh {
                rest_positions: vec![
                    [-0.5, 0.0, -0.5],
                    [0.5, 0.0, -0.5],
                    [-0.5, 0.0, 0.5],
                    [0.5, 0.0, 0.5],
                ],
                topology: DeformableTopology::Triangles(vec![[0, 1, 2], [1, 3, 2]]),
            },
            "soft_body" => DeformableMesh {
                rest_positions: vec![
                    [0., 0.5, 0.],
                    [-0.5, -0.5, -0.5],
                    [0.5, -0.5, -0.5],
                    [0., -0.5, 0.5],
                ],
                topology: DeformableTopology::Tetrahedra(vec![[0, 1, 2, 3]]),
            },
            _ => DeformableMesh {
                rest_positions: vec![[0., 0., 0.], [0., -0.5, 0.], [0., -1., 0.]],
                topology: DeformableTopology::Segments(vec![[0, 1], [1, 2]]),
            },
        };
        DeformableAssetFile {
            version: ASSET_VERSION,
            mesh,
            material: None,
        }
        .save(&path)?;
    }
    crate::asset_ids::ensure_uid(&path, meta);
    session.browser.invalidate_listing();
    log::info!("создан деформируемый ассет: {rel}");
    Ok(rel)
}

/// «Создать кривую/градиент» (ПКМ по пустому месту браузера): .gecv-ассет
/// дефолтного содержимого (затухание 1→0.2 / белый→прозрачный) в показанной
/// папке + sidecar .meta с uid. Двойной клик открывает редактор кривой.
pub(crate) fn new_curve_file(
    session: &mut EditorSession,
    dir: &str,
    asset: crate::curve::CurveAsset,
) {
    let root = PathBuf::from(ROOT);
    let stem = if asset.is_curve() {
        "Новая кривая"
    } else {
        "Новый градиент"
    };
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}.gecv")
        } else {
            format!("{stem} ({}).gecv", i + 1)
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        return;
    }
    let path = root.join(&rel);
    let text = match asset.to_gecv_string() {
        Ok(t) => t,
        Err(e) => {
            log::warn!("создание {rel}: сериализация: {e}");
            return;
        }
    };
    if let Err(e) = std::fs::write(&path, text) {
        log::warn!("создание {rel}: {e}");
        return;
    }
    crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::Curve);
    session.browser.invalidate_listing();
    log::info!("создана кривая: {rel}");
}

/// «Создать NLA-композицию» (ПКМ по пустому месту браузера): пустой
/// .genla-ассет (дорожек нет — добавляются в окне «НЛА») в показанной
/// папке + sidecar .meta с uid. Двойной клик открывает окно «НЛА».
pub(crate) fn new_nla_file(session: &mut EditorSession, dir: &str) {
    let root = PathBuf::from(ROOT);
    let stem = "Новая NLA-композиция";
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}.genla")
        } else {
            format!("{stem} ({}).genla", i + 1)
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        return;
    }
    let path = root.join(&rel);
    let text = match graphon_render::nla::NlaAsset::new_empty().to_genla_string() {
        Ok(t) => t,
        Err(e) => {
            log::warn!("создание {rel}: сериализация: {e}");
            return;
        }
    };
    if let Err(e) = std::fs::write(&path, text) {
        log::warn!("создание {rel}: {e}");
        return;
    }
    crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::NlaComposition);
    session.browser.invalidate_listing();
    log::info!("создана NLA-композиция: {rel}");
}

/// «Создать последовательность» (ПКМ по пустому месту браузера): пустой
/// .geseq-ассет (дорожек нет — добавляются в окне «Последовательность»)
/// в показанной папке + sidecar .meta с uid.
pub(crate) fn new_sequence_file(session: &mut EditorSession, dir: &str) {
    let root = PathBuf::from(ROOT);
    let stem = "Новая последовательность";
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}.geseq")
        } else {
            format!("{stem} ({}).geseq", i + 1)
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        return;
    }
    let path = root.join(&rel);
    let text = match crate::sequence::SequenceAsset::new_empty("Последовательность")
        .to_geseq_string()
    {
        Ok(t) => t,
        Err(e) => {
            log::warn!("создание {rel}: сериализация: {e}");
            return;
        }
    };
    if let Err(e) = std::fs::write(&path, text) {
        log::warn!("создание {rel}: {e}");
        return;
    }
    crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::Sequence);
    session.browser.invalidate_listing();
    log::info!("создана последовательность: {rel}");
}

/// «Создать анимационную машину» (ПКМ по пустому месту браузера): пустой
/// .geam-ассет (записей нет — добавляются в окне «Анимационная машина»)
/// в показанной папке + sidecar .meta с uid. Двойной клик открывает окно.
pub(crate) fn new_machine_file(session: &mut EditorSession, dir: &str) {
    let root = PathBuf::from(ROOT);
    let stem = "Новая анимационная машина";
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}.geam")
        } else {
            format!("{stem} ({}).geam", i + 1)
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        return;
    }
    let path = root.join(&rel);
    let text = match crate::anim_machine::MachineAsset::new_empty().to_geam_string() {
        Ok(t) => t,
        Err(e) => {
            log::warn!("создание {rel}: сериализация: {e}");
            return;
        }
    };
    if let Err(e) = std::fs::write(&path, text) {
        log::warn!("создание {rel}: {e}");
        return;
    }
    crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::AnimMachine);
    session.browser.invalidate_listing();
    log::info!("создана анимационная машина: {rel}");
}

/// «Создать карту ввода» (ПКМ по пустому месту браузера): .geim-ассет/// дефолтного содержимого (бывший хардкод действий/осей) в показанной
/// папке + sidecar .meta с uid. Двойной клик открывает окно «Ввод».
pub(crate) fn new_input_map_file(session: &mut EditorSession, dir: &str) {
    let root = PathBuf::from(ROOT);
    let stem = "Новая карта ввода";
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}.geim")
        } else {
            format!("{stem} ({}).geim", i + 1)
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        return;
    }
    let path = root.join(&rel);
    let text = match crate::input_map::InputMapAsset::default_map().to_geim_string() {
        Ok(t) => t,
        Err(e) => {
            log::warn!("создание {rel}: сериализация: {e}");
            return;
        }
    };
    if let Err(e) = std::fs::write(&path, text) {
        log::warn!("создание {rel}: {e}");
        return;
    }
    crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::InputMap);
    session.browser.invalidate_listing();
    log::info!("создана карта ввода: {rel}");
}

fn launch_blender(session: &mut EditorSession, rel: &str, mesh: Option<&str>) {
    let result = fs_ops::checked_rel(Path::new(ROOT), rel, false)
        .and_then(|path| crate::blend::open_in_blender(&path, mesh));
    match result {
        Ok(()) => session.add_toast(
            crate::toast::Kind::Success,
            format!("Запуск Blender — {rel}"),
        ),
        Err(error) => session.add_toast(crate::toast::Kind::Error, error),
    }
}

fn blender_menu(
    ui: &mut egui::Ui,
    world: &World,
    session: &mut EditorSession,
    rel: &str,
    mesh: Option<&str>,
) {
    if ui
        .button("Открыть в Blender")
        .on_hover_text(format!(
            "Открыть {rel} целиком. В Blender выберите GraphonEngine → Экспорт в исходный файл."
        ))
        .clicked()
    {
        launch_blender(session, rel, mesh);
        ui.close();
    }
    // BL6 hides authoring files. Offer matching siblings by their actual
    // names, never redirect a direct GEM edit to a guessed source.
    if is_gem(Path::new(rel)) {
        let stem = &rel[..rel.len() - 4];
        let file = last_seg(stem);
        for end in std::iter::once(file.len()).chain(file.rmatch_indices('_').map(|(i, _)| i)) {
            let candidate = format!("{}.blend", &stem[..stem.len() - file.len() + end]);
            if world.assets.uid_of(&candidate).is_some()
                && ui
                    .button(format!("Открыть {}", last_seg(&candidate)))
                    .on_hover_text("Открыть проект Blender. Сохранение пересоберёт его меши.")
                    .clicked()
            {
                launch_blender(session, &candidate, None);
                ui.close();
            }
        }
    }
}

/// Контекст-меню тайла ассета: избранное, реимпорт, «используется в».
pub(crate) fn asset_context_menu(
    resp: &egui::Response,
    world: &mut World,
    session: &mut EditorSession,
    rel: &str,
    kind: AssetKind,
    mesh: Option<&str>,
) {
    resp.context_menu(|ui| {
        if kind == AssetKind::Mesh && !is_speedtree_raw(Path::new(rel)) {
            blender_menu(ui, world, session, rel, mesh);
            ui.separator();
        }
        let favorite = session.browser.settings.is_asset_favorite(rel);
        if ui.button(if favorite { "Убрать из избранного" } else { "★ В избранное" }).clicked() {
            session.browser.settings.toggle_asset(rel);
            session.browser.settings.save();
            session.browser.invalidate_listing();
            ui.close();
        }
        let collections = session.browser.settings.asset_collection_names();
        if !collections.is_empty() {
            let selected = session.browser.selected_source_rels();
            let selected_rels = if selected.iter().any(|path| path == rel) {
                selected
            } else {
                vec![rel.to_string()]
            };
            let selected_uids: Vec<u64> = selected_rels
                .iter()
                .filter_map(|path| world.asset_db.entry_of_rel(path).map(|entry| entry.uid))
                .collect();
            ui.menu_button("Коллекции", |ui| {
                for name in collections {
                    let members = session.browser.settings.collection_uids(&name);
                    let all_included = !selected_uids.is_empty()
                        && selected_uids.iter().all(|uid| members.contains(uid));
                    let text = if all_included {
                        format!("✓ {name}")
                    } else {
                        name.clone()
                    };
                    if ui.button(text).clicked() {
                        if all_included {
                            session
                                .browser
                                .settings
                                .remove_asset_uids_from_collection(&name, &selected_uids);
                        } else {
                            session
                                .browser
                                .settings
                                .add_asset_uids_to_collection(&name, &selected_uids);
                        }
                        session.browser.settings.save();
                        session.browser.invalidate_listing();
                        ui.close();
                    }
                }
            });
        }
        if kind == AssetKind::Prefab && !world.playing {
            ui.menu_button("Создать вариант префаба…", |ui| {
                let key=ui.id().with(("create_prefab_variant",rel));
                let stem=Path::new(rel).file_stem().and_then(|v|v.to_str()).unwrap_or("Prefab");
                if let Some(name)=crate::outliner::prefab_create::asset_name_form(ui,key,&format!("{stem} Variant"),"Наследует базовый префаб. Изменения хранятся отдельно.","Создать вариант") {
                    let result=world.create_prefab_variant_in(rel,&name,Path::new(ROOT));
                    session.report_created_prefab(result);
                    ui.close();
                }
            });
        }
        selection_context_entries(ui, session, rel);
        if matches!(
            kind,
            AssetKind::Mesh
                | AssetKind::Texture
                | AssetKind::Sound
                | AssetKind::Skeleton
                | AssetKind::Curve
                | AssetKind::NlaComposition
                | AssetKind::AnimMachine
                | AssetKind::Sequence
                | AssetKind::ColorLut
        ) && ui.button("⟳ Реимпорт").on_hover_text("Перечитать ассет с диска на месте").clicked()
        {
            match world.reimport_asset(rel) {
                Ok(()) => {
                    session.browser.invalidate_asset(rel);
                    ui.close();
                }
                Err(e) => log::warn!("{e}"),
            }
        }
        // Экспорт в нативный формат (этап 16c, воркфлоу Unigine): рядом с
        // source появляются <stem>.gem (+ .gesk при скине) и грузятся в
        // библиотеку. У самого .gem источника — не предлагается.
        if kind == AssetKind::Mesh && !is_gem(&PathBuf::from(ROOT).join(rel))
            && ui
                .button("Экспорт в .gem")
                .on_hover_text("Конвертировать меши файла в нативный формат (.gem/.gesk)")
                .clicked()
        {
            export_to_gem(world, session, rel);
            ui.close();
        }
        // Создать материал (43): .gmat с этим шейдером — полный материал
        // (текстура/PBR/параметры), назначаемый объектам и поверхностям.
        if kind == AssetKind::ShaderGraph
            && ui
                .button("Создать материал (.gmat)")
                .on_hover_text("Материал-ассет: шейдер + текстура + PBR, назначается объектам")
                .clicked()
        {
            new_material_asset(world, session, rel);
            ui.close();
        }
        // Дублировать материал (Unity-семантика): копия .gmat делит шейдер
        // с оригиналом — правки графа видны обоим; независимы значения.
        if kind == AssetKind::Material
            && ui
                .button("Дублировать")
                .on_hover_text("Копия .gmat с тем же шейдером (правки графа общие)")
                .clicked()
        {
            duplicate_material(world, session, rel);
            ui.close();
        }
        // Импорт как сцену (этапы 18b/18c): иерархия glTF → префаб .gesp
        // рядом с source, PBR-факторы материалов — в материалы нод.
        if kind == AssetKind::Mesh && !is_gem(&PathBuf::from(ROOT).join(rel))
            && ui
                .button("Импорт как сцену (.gesp)")
                .on_hover_text("Иерархия файла → префаб: ноды с мешами, материалы, спавн из браузера")
                .clicked()
        {
            import_scene_as_prefab(world, session, rel);
            ui.close();
        }
        // Импорт как граф (SG14b): .wgsl из кодогена → соседний .gsg и
        // сразу в редактор графа.
        if kind == AssetKind::ShaderCode
            && ui
                .button("Импорт как граф (.gsg)")
                .on_hover_text("Обратный разбор WGSL кодогена в узловой граф (SG14)")
                .clicked()
        {
            import_wgsl_as_graph(world, session, rel);
            ui.close();
        }
        // Рукописный шейдер (SG16): проверка договора, назначение, внешний
        // редактор. Двойной клик — импорт как граф (экспорты графа).
        if kind == AssetKind::ShaderCode
            && ui
                .button("Проверить")
                .on_hover_text("Валидация рукописного шейдера: класс, бинды, I/O")
                .clicked()
        {
            check_shader_code(world, session, rel);
            ui.close();
        }
        if kind == AssetKind::ShaderCode
            && ui
                .button("Назначить выделенному")
                .on_hover_text("Назначить материалом выделенного объекта (surface/glass)")
                .clicked()
        {
            assign_shader_code_to_selected(world, session, rel, rel);
            ui.close();
        }
        if kind == AssetKind::ShaderCode
            && ui
                .button("Открыть во внешнем редакторе")
                .on_hover_text("Редактировать файл приложением по умолчанию (.wgsl)")
                .clicked()
        {
            open_in_external_editor(rel);
            ui.close();
        }
        if ui.button("🔗 Используется в…").clicked() {
            session.browser.params_open = true;
            ui.close();
        }
        // Стек compute-графов (SG15): .gsg класса Compute заменяет
        // built-in GTAO (порядок стека — правкой .ges).
        if kind == AssetKind::ShaderGraph
            && ui
                .button("В стек compute (AO)")
                .on_hover_text("Добавить .gsg в стек compute-графов сцены (замена built-in GTAO; undo — Ctrl+Z)")
                .clicked()
        {
            session.add_compute_graph(world, rel);
            ui.close();
        }
        // Пост-цепочка (SG7c): .gsg класса Post — в fullscreen-стек сцены.
        if matches!(kind, AssetKind::ShaderGraph | AssetKind::ShaderCode)
            && ui
                .add_enabled(
                    !world.playing && !session.sequence_editor.preview && world.post_graph_uids.len() < graphon_render::resources::MAX_POST_STACK_ENTRIES,
                    egui::Button::new("В цепочку пост-эффектов"),
                )
                .on_disabled_hover_text("Недоступно в Play, в предпросмотре или при заполненной цепочке.")
                .on_hover_text("Добавить Post-материал в глобальный стек сцены; отмена — Ctrl+Z")
                .clicked()
        {
            session.add_post_graph(world, rel);
            ui.close();
        }
        if ui.button("Показать в проводнике").clicked() {
            reveal_in_explorer(session, rel);
            ui.close();
        }
    });
}

#[cfg(test)]
mod tiled_viewport_tests {
    use super::*;

    #[test]
    fn side_docked_browser_uses_actual_scene_for_preview_and_drop_at_both_scales() {
        for ppp in [1.0, 2.0] {
            let ctx = egui::Context::default();
            let mut session = crate::editor::test_session();
            let mut world = World::new();
            let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000.0, 720.0));
            let scene = Rect::from_min_size(egui::pos2(280.0, 100.0), egui::vec2(700.0, 550.0));
            let drag = DragAsset {
                key: "assets/audio/drop.ogg".into(),
                rel: "audio/drop.ogg".into(),
                label: "drop".into(),
                kind: AssetKind::Sound,
            };
            let mut raw = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            raw.viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(ppp);
            let mut frame = ctx.run_ui(raw, |ui| {
                session.browser.panel_top = Some(72.0); // browser moved to left, above scene center
                session.browser.win_px = (screen.width() * ppp, screen.height() * ppp);
                session.ui_hole_px = Some([
                    scene.left() * ppp,
                    scene.top() * ppp,
                    scene.width() * ppp,
                    scene.height() * ppp,
                ]);
                let viewport =
                    viewport_asset_drop_preview(ui.ctx(), &world, &session, &drag, scene.center())
                        .unwrap();
                assert_eq!(viewport.rect, scene);
                assert!(viewport.valid);

                for pointer in [
                    egui::pos2(140.0, 340.0),
                    egui::pos2(scene.center().x, scene.top() - 5.0),
                ] {
                    assert!(viewport_asset_drop_preview(
                        ui.ctx(),
                        &world,
                        &session,
                        &drag,
                        pointer
                    )
                    .is_none());
                    egui::DragAndDrop::set_payload(ui.ctx(), drag.clone());
                    let count = world.emitters.len();
                    drop_payload(ui, &mut world, &mut session, Some(pointer));
                    assert_eq!(
                        world.emitters.len(),
                        count,
                        "panel/tab header is not a scene target"
                    );
                }
                egui::DragAndDrop::set_payload(ui.ctx(), drag.clone());
                let count = world.emitters.len();
                drop_payload(ui, &mut world, &mut session, Some(scene.center()));
                assert_eq!(world.emitters.len(), count + 1);
                session.ui_hole_px = Some([0.0; 4]);
                egui::DragAndDrop::set_payload(ui.ctx(), drag.clone());
                assert!(viewport_asset_drop_preview(
                    ui.ctx(),
                    &world,
                    &session,
                    &drag,
                    scene.center()
                )
                .is_none());
                drop_payload(ui, &mut world, &mut session, Some(scene.center()));
                assert_eq!(
                    world.emitters.len(),
                    count + 1,
                    "hidden scene must never consume a drop"
                );
            });
            frame.textures_delta.clear();
        }
    }
}
