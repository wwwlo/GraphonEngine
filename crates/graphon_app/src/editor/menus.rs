//! Контекст-меню вьюпорта (этап 30d) и подписи: имя хоста
//! attach, бейдж префаба, правка имени, метка поведения.
//!
//! (этап R2a: механический вынос из editor.rs без изменения логики)

use super::*;

/// Меню по ПКМ-клику во вьюпорте (как в Unity 6+): над сущностью —
/// операции выделенного (фокус, копипаст, дублирование, удаление,
/// прикрепление, префаб), над пустотой — вставка и создание примитивов
/// в точке клика. Запрос ставит App (release ПКМ без движения,
/// open_context_menu), меню рисуется в кадре build поверх всего.
pub(crate) fn context_menu_ui(ctx: &egui::Context, world: &mut World, session: &mut EditorSession) {
    let Some(((px, py), target)) = session.pending_context_menu else {
        return;
    };
    let ppp = ctx.pixels_per_point();
    let mut chosen = false;
    let resp = egui::Area::new(egui::Id::new("editor_context_menu"))
        .order(egui::Order::Foreground)
        .fixed_pos(egui::pos2(px / ppp, py / ppp))
        .constrain(true)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_min_width(210.0);
                match target {
                    Some(slot) => entity_menu(ui, world, session, slot, &mut chosen),
                    None => empty_menu(ui, world, session, (px, py), &mut chosen),
                }
            });
        });
    // Клик ЛКМ мимо меню закрывает. ПКМ мимо не закрывает: App переоткроет
    // меню в новой точке (перенос, как в Unity).
    let miss = ctx.input(|i| {
        let in_rect = i
            .pointer
            .interact_pos()
            .is_some_and(|p| resp.response.rect.contains(p));
        i.pointer.button_clicked(egui::PointerButton::Primary) && !in_rect
    });
    if chosen || miss {
        session.pending_context_menu = None;
    }
}

/// Раздел сущности. Пункты сначала якорят цель (select_entity_slot) —
/// команды копипаста/дублирования/удаления работают с якорем; каждая
/// операция пишет свою undo-запись как из аутлайнера.
pub(crate) fn entity_menu(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    slot: EntitySlot,
    chosen: &mut bool,
) {
    ui.label(egui::RichText::new(world.entity_name(slot)).weak());
    ui.separator();
    // Фокус — для любого типа сущности (у точечных — на позицию).
    if world.slot_focus_bounds(slot).is_some() {
        if ui.button("Фокус (F)").clicked() {
            if let Some((center, radius)) = world.slot_focus_bounds(slot) {
                world.view_camera = None;
                world.focus_camera_on(center, radius);
            }
            *chosen = true;
        }
    }
    if ui.button("Копировать (Ctrl+C)").clicked() {
        session.select_entity_slot(world, slot);
        session.copy_selected(world);
        *chosen = true;
    }
    if ui.button("Вставить (Ctrl+V)").clicked() {
        session.paste_clipboard(world);
        *chosen = true;
    }
    if ui.button("Дублировать (Ctrl+D)").clicked() {
        session.select_entity_slot(world, slot);
        session.duplicate_selected(world);
        *chosen = true;
    }
    if ui.button("Удалить (Del)").clicked() {
        session.select_entity_slot(world, slot);
        session.delete_selected(world);
        *chosen = true;
    }
    ui.separator();
    // Прикрепление — как в аутлайнере: v2 — сущности ЛЮБОГО типа,
    // цель под текущий якорь (или в корень).
    let node = match slot {
        EntitySlot::Object(i) => world.instances.get(i).map(|o| (o.id, o.parent)),
        EntitySlot::Group(i) => world.groups.get(i).map(|g| (g.id, g.parent)),
        EntitySlot::Camera(i) => world.cameras.get(i).map(|c| (c.id, c.parent)),
        EntitySlot::Light(i) => world.lights.get(i).map(|l| (l.id, l.parent)),
        EntitySlot::Emitter(i) => world.emitters.get(i).map(|e| (e.id, e.parent)),
        EntitySlot::Particles(i) => world.particles.get(i).map(|p| (p.id, p.parent)),
        EntitySlot::Decal(i) => world.decals.get(i).map(|d| (d.id, d.parent)),
        EntitySlot::PostVolume(i) => world.post_volumes.get(i).map(|v| (v.id, v.parent)),
        EntitySlot::FogVolume(i) => world.fog_volume_nodes.get(i).map(|v| (v.id, v.parent)),
        EntitySlot::ReflectionProbe(i) => world
            .reflection_probe_nodes
            .get(i)
            .map(|v| (v.id, v.parent)),
    };
    if let Some((id, parent)) = node {
        let anchor = session.anchor_id(world).filter(|a| *a != id);
        if ui
            .add_enabled(
                anchor.is_some(),
                egui::Button::new("Прикрепить к выделенному"),
            )
            .clicked()
        {
            let res = match slot {
                EntitySlot::Object(i) => world.set_parent(i, anchor),
                EntitySlot::Group(i) => world.set_parent_group(i, anchor),
                EntitySlot::Camera(i) => world.set_parent_camera(i, anchor),
                EntitySlot::Light(i) => world.set_parent_light(i, anchor),
                EntitySlot::Emitter(i) => world.set_parent_emitter(i, anchor),
                EntitySlot::Particles(i) => world.set_parent_particles(i, anchor),
                EntitySlot::Decal(i) => world.set_parent_decal(i, anchor),
                EntitySlot::PostVolume(i) => world.set_parent_post_volume(i, anchor),
                EntitySlot::FogVolume(i) => world.set_parent_fog_volume(i, anchor),
                EntitySlot::ReflectionProbe(i) => world.set_parent_reflection_probe(i, anchor),
            };
            if let Err(e) = &res {
                log::warn!("{e}");
            } else {
                // В историю не пишется — но сцена изменилась: страж
                // мультисценности должен спросить «Сохранить?».
                session.mark_dirty();
            }
            *chosen |= res.is_ok();
        }
        if ui
            .add_enabled(parent.is_some(), egui::Button::new("Открепить в корень"))
            .clicked()
        {
            let res = match slot {
                EntitySlot::Object(i) => world.set_parent(i, None),
                EntitySlot::Group(i) => world.set_parent_group(i, None),
                EntitySlot::Camera(i) => world.set_parent_camera(i, None),
                EntitySlot::Light(i) => world.set_parent_light(i, None),
                EntitySlot::Emitter(i) => world.set_parent_emitter(i, None),
                EntitySlot::Particles(i) => world.set_parent_particles(i, None),
                EntitySlot::Decal(i) => world.set_parent_decal(i, None),
                EntitySlot::PostVolume(i) => world.set_parent_post_volume(i, None),
                EntitySlot::FogVolume(i) => world.set_parent_fog_volume(i, None),
                EntitySlot::ReflectionProbe(i) => world.set_parent_reflection_probe(i, None),
            };
            if let Err(e) = &res {
                log::warn!("{e}");
            } else {
                session.mark_dirty();
            }
            *chosen |= res.is_ok();
        }
    }
    // Инстанс префаба (14b): вернуть ноду к шаблону.
    let prefab = match slot {
        EntitySlot::Object(i) => world.instances.get(i).map(|o| o.id),
        EntitySlot::Group(i) => world.groups.get(i).map(|g| g.id),
        _ => None,
    }
    .is_some_and(|id| world.link_of(id).is_some());
    if prefab {
        ui.separator();
        if ui.button("Вернуть из префаба").clicked() {
            session.revert_entity(world, slot);
            *chosen = true;
        }
    }
}

/// Раздел пустоты: вставка и создание в точке клика (луч через пиксель —
/// те же функции, что у футера «Иерархии», только прицел — курсор).
pub(crate) fn empty_menu(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    at_px: (f32, f32),
    chosen: &mut bool,
) {
    ui.label(egui::RichText::new("Сцена").weak());
    ui.separator();
    if ui.button("Вставить (Ctrl+V)").clicked() {
        session.paste_clipboard(world);
        *chosen = true;
    }
    ui.separator();
    ui.label(egui::RichText::new("Создать").weak());
    if ui.button("Куб").clicked() {
        session.add_object(world, at_px, "cube");
        *chosen = true;
    }
    if ui.button("Сфера").clicked() {
        session.add_object(world, at_px, "sphere");
        *chosen = true;
    }
    if ui.button("Пол").clicked() {
        session.add_object(world, at_px, "plane");
        *chosen = true;
    }
    if ui.button("Цилиндр").clicked() {
        session.add_object(world, at_px, "cylinder");
        *chosen = true;
    }
    if ui.button("Конус").clicked() {
        session.add_object(world, at_px, "cone");
        *chosen = true;
    }
    if ui.button("Тор").clicked() {
        session.add_object(world, at_px, "torus");
        *chosen = true;
    }
    if ui.button("Пустышка").clicked() {
        session.add_group(world, at_px);
        *chosen = true;
    }
    if ui.button("Canvas").clicked() {
        session.add_canvas(world, at_px);
        *chosen = true;
    }
    if ui.button("Камера").clicked() {
        session.add_camera(world, at_px);
        *chosen = true;
    }
    // Свет (36c): два типа, как на ленте ribbon.
    ui.menu_button("Свет", |ui| {
        if ui.button("Точечный").clicked() {
            session.add_light(world, at_px);
            *chosen = true;
        }
        if ui.button("Прожектор").clicked() {
            session.add_spot_light(world, at_px);
            *chosen = true;
        }
    });
    if ui.button("Декаль").clicked() {
        session.add_decal(world, at_px);
        *chosen = true;
    }
    if ui
        .button("Пост-вольюм")
        .on_hover_text("Локальный пост-процесс (зона с оверрайдами пост-параметров)")
        .clicked()
    {
        session.add_post_volume(world, at_px);
        *chosen = true;
    }
    if ui
        .button("Туманный объём")
        .on_hover_text("Сфера локального тумана с цветным свечением")
        .clicked()
    {
        session.add_fog_volume(world, at_px);
        *chosen = true;
    }
    if ui
        .button("Проба отражений")
        .on_hover_text("Reflection Probe (как в Unity): сфера захвата кубмапы окружения")
        .clicked()
    {
        session.add_reflection_probe(world, at_px);
        *chosen = true;
    }
    if ui.button("Плоскость отражения").clicked() {
        session.add_reflection_plane(world, at_px);
        *chosen = true;
    }
    if ui.button("Частицы").clicked() {
        let win = session.browser.win_px;
        session.spawn_particles_at(world, at_px, (win.0.max(1.0) as u32, win.1.max(1.0) as u32));
        *chosen = true;
    }

    ui.separator();
    ui.menu_button("Физика", |ui| {
        use graphon_physics::{BodyKind, ColliderKind};

        ui.weak("Static");
        if ui.button("Box Collider").clicked() {
            session.add_physics_primitive(
                world,
                at_px,
                "cube",
                BodyKind::Static,
                ColliderKind::Box,
                false,
                "Static Box",
            );
            *chosen = true;
        }
        if ui.button("Sphere Collider").clicked() {
            session.add_physics_primitive(
                world,
                at_px,
                "sphere",
                BodyKind::Static,
                ColliderKind::Sphere,
                false,
                "Static Sphere",
            );
            *chosen = true;
        }
        if ui.button("Capsule Collider").clicked() {
            session.add_physics_primitive(
                world,
                at_px,
                "cylinder",
                BodyKind::Static,
                ColliderKind::Capsule,
                false,
                "Static Capsule",
            );
            *chosen = true;
        }

        ui.separator();
        ui.weak("Dynamic");
        if ui.button("Dynamic Box").clicked() {
            session.add_physics_primitive(
                world,
                at_px,
                "cube",
                BodyKind::Dynamic,
                ColliderKind::Box,
                false,
                "Dynamic Box",
            );
            *chosen = true;
        }
        if ui.button("Dynamic Sphere").clicked() {
            session.add_physics_primitive(
                world,
                at_px,
                "sphere",
                BodyKind::Dynamic,
                ColliderKind::Sphere,
                false,
                "Dynamic Sphere",
            );
            *chosen = true;
        }
        if ui.button("Dynamic Capsule").clicked() {
            session.add_physics_primitive(
                world,
                at_px,
                "cylinder",
                BodyKind::Dynamic,
                ColliderKind::Capsule,
                false,
                "Dynamic Capsule",
            );
            *chosen = true;
        }

        ui.separator();
        ui.weak("Kinematic / Sensor");
        if ui.button("Kinematic Box").clicked() {
            session.add_physics_primitive(
                world,
                at_px,
                "cube",
                BodyKind::Kinematic,
                ColliderKind::Box,
                false,
                "Kinematic Box",
            );
            *chosen = true;
        }
        if ui.button("Kinematic Capsule").clicked() {
            session.add_physics_primitive(
                world,
                at_px,
                "cylinder",
                BodyKind::Kinematic,
                ColliderKind::Capsule,
                false,
                "Kinematic Capsule",
            );
            *chosen = true;
        }
        if ui.button("Trigger Volume").clicked() {
            session.add_trigger_volume(world, at_px);
            *chosen = true;
        }
        ui.separator();
        deformable_create_menu(ui, world, session, at_px, chosen);
    });

    ui.menu_button("Игровое", |ui| {
        if ui.button("Character Controller").clicked() {
            session.add_character_controller(world, at_px);
            *chosen = true;
        }
        if ui
            .button("Behavior Entity")
            .on_hover_text("Пустышка-хост для .geb")
            .clicked()
        {
            session.add_behavior_entity(world, at_px);
            *chosen = true;
        }
        if ui.button("Trigger Volume").clicked() {
            session.add_trigger_volume(world, at_px);
            *chosen = true;
        }
    });

    ui.menu_button("Навигация", |ui| {
        if ui.button("NavMesh Source — Plane").clicked() {
            session.add_navmesh_source(world, at_px, "plane");
            *chosen = true;
        }
        if ui.button("NavMesh Source — Volume").clicked() {
            session.add_navmesh_source(world, at_px, "cube");
            *chosen = true;
        }
        ui.separator();
        if ui.button("Открыть окно «Навмеш»").clicked() {
            session.navmesh_window_open = true;
            *chosen = true;
        }
    });

    ui.menu_button("Среда", |ui| {
        if ui.button("Water Surface").clicked() {
            session.add_water_surface(world, at_px);
            *chosen = true;
        }
        if ui.button("Scatter / Foliage").clicked() {
            session.open_scene_scatter();
            *chosen = true;
        }
        ui.separator();
        if ui.button("Post Volume").clicked() {
            session.add_post_volume(world, at_px);
            *chosen = true;
        }
        if ui.button("Fog Volume").clicked() {
            session.add_fog_volume(world, at_px);
            *chosen = true;
        }
        if ui.button("Reflection Plane").clicked() {
            session.add_reflection_plane(world, at_px);
            *chosen = true;
        }
        if ui.button("Reflection Probe").clicked() {
            session.add_reflection_probe(world, at_px);
            *chosen = true;
        }
        if ui.button("Light Probe Volume").clicked() {
            session.add_probe_volume(world);
            *chosen = true;
        }
    });

    ui.menu_button("VFX", |ui| {
        if ui.button("Particle System").clicked() {
            let win = session.browser.win_px;
            session.spawn_particles_at(
                world,
                at_px,
                (win.0.max(1.0) as u32, win.1.max(1.0) as u32),
            );
            *chosen = true;
        }
        if ui.button("Decal").clicked() {
            session.add_decal(world, at_px);
            *chosen = true;
        }
        if ui.button("Fog Volume").clicked() {
            session.add_fog_volume(world, at_px);
            *chosen = true;
        }
        if ui.button("Post Volume").clicked() {
            session.add_post_volume(world, at_px);
            *chosen = true;
        }
    });

    ui.menu_button("Cinematics", |ui| {
        if ui.button("Cinematic Camera").clicked() {
            session.add_cinematic_camera(world, at_px);
            *chosen = true;
        }
        if ui.button("Camera Target").clicked() {
            session.add_camera_target(world, at_px);
            *chosen = true;
        }
        if ui.button("Spline Path").clicked() {
            session.add_spline(world, at_px);
            *chosen = true;
        }
        ui.separator();
        if ui.button("Открыть Sequence Editor").clicked() {
            session.sequence_open = true;
            *chosen = true;
        }
    });
}

/// Мир родителя пустышки (объект или пустышка) для локализации правки.
pub(crate) fn world_transform_of_parent(world: &World, parent: Option<u64>) -> Option<glam::Mat4> {
    world.world_transform_of(parent?)
}

/// Бейдж префаб-сущности + кнопка revert (общий для инспекторов, этап 26):
/// возвращает true, если сущность привязана к шаблону и кадр отрисован.
pub(crate) fn prefab_badge_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    id: u64,
    slot: EntitySlot,
) -> bool {
    let Some(link) = world.link_of(id) else {
        return false;
    };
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
        session.revert_entity(world, slot);
        return true;
    }
    ui.separator();
    false
}

/// Редактирование имени (общая строка инспекторов).
pub(crate) fn name_edit_ui(ui: &mut egui::Ui, name_edit: &mut String) -> bool {
    let mut dirty = false;
    ui.horizontal(|ui| {
        ui.label("Имя");
        dirty |= ui
            .add(egui::TextEdit::singleline(name_edit).desired_width(150.0))
            .changed();
    });
    dirty
}

/// Имя хозяина attach-сущности (подпись «привязан к…»).
pub(crate) fn attach_host_name(world: &World, attach: Option<u64>) -> Option<String> {
    let id = attach?;
    world
        .instances
        .iter()
        .find(|o| o.id == id)
        .map(|o| o.name.clone())
        .or_else(|| {
            world
                .groups
                .iter()
                .find(|g| g.id == id)
                .map(|g| g.name.clone())
        })
}

/// One menu implementation for both Create entry points.
pub(crate) fn deformable_create_menu(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    at: (f32, f32),
    chosen: &mut bool,
) {
    use crate::deformable_assets::DeformablePreset;
    ui.menu_button("Deformable", |ui| {
        let can_attach = session
            .anchor_id(world)
            .and_then(|id| world.deformable_scene.get(&id))
            .is_some_and(|c| c.has_simulator());
        for preset in DeformablePreset::ALL {
            let enabled = !world.playing && (preset != DeformablePreset::Attachment || can_attach);
            let mut button = ui.add_enabled(enabled, egui::Button::new(preset.label()));
            if preset == DeformablePreset::Attachment {
                button = button.on_disabled_hover_text("Select a deformable simulator first");
            }
            if button.clicked() {
                match session.add_deformable_preset(world, at, preset) {
                    Ok(()) => {
                        *chosen = true;
                    }
                    Err(error) => session.add_toast(crate::toast::Kind::Warn, error),
                }
            }
        }
    });
}
