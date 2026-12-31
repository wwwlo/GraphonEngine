//! Создание сущностей: спавн объектов/огней/камер/декалей/
//! эмиттеров/частиц, префабы (spawn/apply/revert).
//!
//! (этап R2a: механический вынос из editor.rs без изменения логики)

use super::*;
use crate::toast::Kind;

impl EditorSession {
    /// Спавн объекта в центр экрана (панель, старая точка входа).
    /// Создать пустышку (этап 20) в точке под прицелом (центр вьюпорта,
    /// луч в землю).
    /// Создать пустышку в точке прицела `at_px` (физ. px экрана; луч в
    /// землю через `browser.win_px`). Кнопка «пустышка» в ленте и
    /// контекст-меню.
    /// Одна undo-команда ([`Command::GroupAdd`]), сущность выделяется.
    pub fn add_group(&mut self, world: &mut World, at_px: (f32, f32)) {
        let win = self.browser.win_px;
        let pos = Self::ground_target(world, at_px, win);
        self.spawned += 1;
        let node = GroupNode {
            tags: Vec::new(),
            id: crate::scene::new_scene_id(),
            name: format!("Пустышка {}", self.spawned),
            parent: None,
            local: trs(pos, Vec3::ZERO, Vec3::ONE),
            transform: trs(pos, Vec3::ZERO, Vec3::ONE),
            prev_transform: trs(pos, Vec3::ZERO, Vec3::ONE),
            behavior_graph: Vec::new(),
            script_params: Default::default(),
            canvas: None,
            spline: None,
            reflection_plane: None,
        };
        let idx = world.groups.len();
        world.groups.push(node.clone());
        world.recompute_hierarchy();
        world.touch();
        self.push(Command::GroupAdd { idx, node });
        self.select_entity_slot(world, EntitySlot::Group(idx));
        log::info!("пустышка «{}» создана", world.groups[idx].name);
        self.add_toast(
            crate::toast::Kind::Success,
            format!("Пустышка «{}» создана", world.groups[idx].name),
        );
    }

    /// Author a component and its matching preview object as one undo step.
    pub fn add_deformable_preset(
        &mut self,
        world: &mut World,
        at_px: (f32, f32),
        preset: crate::deformable_assets::DeformablePreset,
    ) -> Result<(), String> {
        use crate::deformable_assets::{
            load_source_asset, next_attachment_vertex, DeformableAttachment, DeformablePreset,
        };
        if world.playing {
            return Err("Create Deformable is disabled during Play".into());
        }
        if preset == DeformablePreset::Attachment {
            let owner = self
                .anchor_id(world)
                .ok_or("Select a deformable simulator first")?;
            let before = world
                .deformable_scene
                .get(&owner)
                .filter(|c| c.has_simulator())
                .cloned()
                .ok_or("Select a deformable simulator first")?;
            let source =
                load_source_asset(before.asset.as_ref().ok_or("Missing .gdf")?, &world.assets)?;
            let vertex = next_attachment_vertex(&before, source.mesh.rest_positions.len())
                .ok_or("No free attachment vertices")?;
            let model = world
                .instances
                .iter()
                .find(|o| o.id == owner)
                .map(|o| o.instance.transform)
                .or_else(|| {
                    world
                        .groups
                        .iter()
                        .find(|g| g.id == owner)
                        .map(|g| g.transform)
                })
                .ok_or("Attachment owner missing")?;
            let position = model.transform_point3(Vec3::from_array(
                source.mesh.rest_positions[vertex as usize],
            ));
            if !position.is_finite() {
                return Err("Invalid attachment position".into());
            }
            self.add_group(world, at_px);
            let idx = world.groups.len() - 1;
            let anchor = &mut world.groups[idx];
            anchor.name = format!("Deformable Attachment {}", self.spawned);
            anchor.local = Mat4::from_translation(position);
            anchor.transform = anchor.local;
            anchor.prev_transform = anchor.local;
            let target = anchor.id;
            if let Some(Command::GroupAdd { node, .. }) = self.undo.last_mut() {
                *node = anchor.clone();
            }
            let mut after = before.clone();
            after.attachments.push(DeformableAttachment {
                vertex,
                target_entity: target,
                local_offset: [0.; 3],
                stiffness: 1.0,
            });
            world.deformable_scene.insert(owner, after.clone());
            let add = self.undo.pop().expect("group creation pushes undo");
            self.push(Command::Batch {
                cmds: vec![
                    add,
                    Command::DeformableEdit {
                        entity: owner,
                        before: Some(before),
                        after: Some(after),
                    },
                ],
            });
            world.recompute_hierarchy();
            world.touch();
            return Ok(());
        }
        let components = preset.components().ok_or("Unknown deformable preset")?;
        components.validate()?;
        if let Some(asset) = &components.asset {
            load_source_asset(asset, &world.assets)?;
        }
        let entity = if let Some(mesh) = preset.visual_ref() {
            crate::world::ensure_file_mesh(std::sync::Arc::make_mut(&mut world.meshes), &mesh);
            if world.meshes.id_of(&mesh).is_none() {
                return Err(format!("Cannot load preset mesh {mesh}"));
            }
            let idx = world.instances.len();
            self.add_object(world, at_px, &mesh);
            if world.instances.len() != idx + 1 {
                return Err("Preset mesh was not created".into());
            }
            self.spawned += 1;
            let name = format!("{} {}", preset.label(), self.spawned);
            self.patch_spawned_object(world, idx, |o| {
                o.name = name;
                let lift = if preset == DeformablePreset::SoftBody {
                    0.5
                } else {
                    1.5
                };
                let t = Mat4::from_translation(Vec3::Y * lift);
                o.local = t * o.local;
                o.instance.transform = t * o.instance.transform;
                o.instance.prev_transform = o.instance.transform;
            });
            world.instances[idx].id
        } else {
            self.add_group(world, at_px);
            let idx = world.groups.len() - 1;
            world.groups[idx].name = format!("{} {}", preset.label(), self.spawned);
            if let Some(Command::GroupAdd { node, .. }) = self.undo.last_mut() {
                *node = world.groups[idx].clone();
            }
            world.groups[idx].id
        };
        world.deformable_scene.insert(entity, components.clone());
        let add = self.undo.pop().expect("preset spawn pushes undo");
        self.push(Command::Batch {
            cmds: vec![
                add,
                Command::DeformableEdit {
                    entity,
                    before: None,
                    after: Some(components),
                },
            ],
        });
        world.touch();
        Ok(())
    }

    /// Пустая gameplay-сущность для назначения .geb. Использует тот же
    /// GroupNode, что обычная пустышка, но имеет явное имя в Hierarchy.
    /// Переименование складывается в исходный GroupAdd — один шаг undo.
    pub fn add_behavior_entity(&mut self, world: &mut World, at_px: (f32, f32)) {
        self.add_group(world, at_px);
        let Some(idx) = world.groups.len().checked_sub(1) else {
            return;
        };
        let name = format!("Behavior Entity {}", self.spawned);
        world.groups[idx].name = name;
        if let Some(Command::GroupAdd { idx: add_idx, node }) = self.undo.last_mut() {
            if *add_idx == idx {
                *node = world.groups[idx].clone();
            }
        }
        world.touch();
    }

    /// Маркер цели для cinematic-камер/Sequence look-at. Это обычный
    /// GroupNode, поэтому его можно привязывать в существующие camera tracks.
    pub fn add_camera_target(&mut self, world: &mut World, at_px: (f32, f32)) {
        self.add_group(world, at_px);
        let Some(idx) = world.groups.len().checked_sub(1) else {
            return;
        };
        world.groups[idx].name = format!("Camera Target {}", self.spawned);
        if let Some(Command::GroupAdd { idx: add_idx, node }) = self.undo.last_mut() {
            if *add_idx == idx {
                *node = world.groups[idx].clone();
            }
        }
        world.touch();
    }

    /// A mirror gets the same persistent identity, parent transform and undo entry as any group.
    pub fn add_reflection_plane(&mut self, world: &mut World, at_px: (f32, f32)) {
        self.add_group(world, at_px);
        let idx = world.groups.len() - 1;
        let group = &mut world.groups[idx];
        group.name = format!("Reflection Plane {}", self.spawned);
        group.reflection_plane = Some(crate::scene::SceneReflectionPlane {
            bounded: true,
            ..Default::default()
        });
        if let Some(Command::GroupAdd { idx: add_idx, node }) = self.undo.last_mut() {
            if *add_idx == idx { *node = group.clone(); }
        }
        world.touch();
    }

    /// Универсальный scene-level spline. Компонент живёт на GroupNode:
    /// hierarchy/transform/tags/Behavior работают тем же путём, что у
    /// обычной пустышки, а points хранятся локально.
    pub fn add_spline(&mut self, world: &mut World, at_px: (f32, f32)) {
        self.add_group(world, at_px);
        let Some(idx) = world.groups.len().checked_sub(1) else {
            return;
        };
        world.groups[idx].name = format!("Spline {}", self.spawned);
        world.groups[idx].spline = Some(crate::scene::SceneSpline::default());
        if let Some(Command::GroupAdd { idx: add_idx, node }) = self.undo.last_mut() {
            if *add_idx == idx {
                *node = world.groups[idx].clone();
            }
        }
        world.touch();
    }

    /// Создать сущность Canvas (игровой UI, «как в Unity»): пустышка-носитель
    /// с компонентом SceneCanvas (space=screen, док не назначен). .gui
    /// выбирается в инспекторе выделенного. Кнопка «canvas» в ленте
    /// и контекст-меню. Одна undo-команда ([`Command::GroupAdd`]), сущность
    /// выделяется.
    pub fn add_canvas(&mut self, world: &mut World, at_px: (f32, f32)) {
        let win = self.browser.win_px;
        let pos = Self::ground_target(world, at_px, win);
        self.spawned += 1;
        let node = GroupNode {
            tags: Vec::new(),
            id: crate::scene::new_scene_id(),
            name: format!("Canvas {}", self.spawned),
            parent: None,
            local: trs(pos, Vec3::ZERO, Vec3::ONE),
            transform: trs(pos, Vec3::ZERO, Vec3::ONE),
            prev_transform: trs(pos, Vec3::ZERO, Vec3::ONE),
            behavior_graph: Vec::new(),
            script_params: Default::default(),
            canvas: Some(crate::scene::SceneCanvas::default()),
            spline: None,
            reflection_plane: None,
        };
        let idx = world.groups.len();
        world.groups.push(node.clone());
        world.recompute_hierarchy();
        world.touch();
        self.push(Command::GroupAdd { idx, node });
        self.select_entity_slot(world, EntitySlot::Group(idx));
        log::info!("canvas «{}» создан", world.groups[idx].name);
        self.add_toast(
            crate::toast::Kind::Success,
            format!("Canvas «{}» создан", world.groups[idx].name),
        );
    }

    /// Создать камеру (этап 21a) в точке прицела `at_px`: на уровне глаз
    /// 1.7 над землёй, взглядом на центр сцены (target редакторской
    /// камеры). Кнопка «＋Камера» и контекст-меню. Одна undo-команда.
    pub fn add_camera(&mut self, world: &mut World, at_px: (f32, f32)) {
        let win = self.browser.win_px;
        // На 1.7 над поверхностью под прицелом (стол/терраин — как пол).
        let pos = Self::ground_target(world, at_px, win) + Vec3::Y * 1.7;
        // Взгляд на цель редакторской камеры — новая камера сразу смотрит
        // «на сцену», а не в горизонт. Базис из yaw/pitch (camera_basis —
        // конвенция atan2(z,x), согласована с decompose Play); trs с этими
        // углами смотрел мимо цели (35b).
        let dir = (world.camera_target - pos).normalize_or_zero();
        let yaw = dir.z.atan2(dir.x);
        let pitch = dir.y.clamp(-1.0, 1.0).asin();
        let pose = camera_basis(pos, yaw, pitch);
        let node = CameraNode {
            tags: Vec::new(),
            id: crate::scene::new_scene_id(),
            name: "Камера".to_string(),
            parent: None,
            local: pose,
            transform: pose,
            fov: crate::scene::DEFAULT_CAM_FOV,
            near: crate::scene::DEFAULT_CAM_NEAR,
            far: crate::scene::DEFAULT_CAM_FAR,
            fly: true,
            speed: crate::scene::DEFAULT_CAM_SPEED,
            sensitivity: crate::scene::DEFAULT_CAM_SENSITIVITY,
            projection: crate::scene::CamProjection::Perspective,
            post_stack: Vec::new(),
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            // Новая камера не претендует на Main (правило «первая fly»
            // работает); явная активность — через аутлайнер/инспектор.
            active: false,
            behavior_graph: Vec::new(),
            script_params: BTreeMap::new(),
            canvas: None,
        };
        let idx = world.cameras.len();
        world.cameras.push(node.clone());
        world.touch();
        self.push(Command::CameraAdd { idx, node });
        self.select_entity_slot(world, EntitySlot::Camera(idx));
        log::info!("камера «{}» создана", world.cameras[idx].name);
        self.add_toast(
            crate::toast::Kind::Success,
            format!("Камера «{}» создана", world.cameras[idx].name),
        );
    }

    /// Камера для Sequence/Cinematics. Базовая camera runtime уже содержит
    /// все необходимые параметры; preset только даёт явное имя и открывает
    /// окно таймлайна, не создавая параллельный тип камеры.
    pub fn add_cinematic_camera(&mut self, world: &mut World, at_px: (f32, f32)) {
        self.add_camera(world, at_px);
        let Some(idx) = world.cameras.len().checked_sub(1) else {
            return;
        };
        self.spawned += 1;
        world.cameras[idx].name = format!("Cinematic Camera {}", self.spawned);
        if let Some(Command::CameraAdd { idx: add_idx, node }) = self.undo.last_mut() {
            if *add_idx == idx {
                *node = world.cameras[idx].clone();
            }
        }
        self.sequence_open = true;
        world.touch();
    }

    /// Создать пост-вольюм (локальный пост, UE PostProcessVolume) в точке
    /// прицела: бокс 8×4×8 на земле с парой говорящих оверрайдов
    /// (виньетка тёплого оттенка). Одна undo-команда.
    pub fn add_post_volume(&mut self, world: &mut World, at_px: (f32, f32)) {
        let pos = Self::ground_target(world, at_px, self.browser.win_px) + Vec3::Y * 2.0;
        self.spawned += 1;
        let local = trs(pos, Vec3::ZERO, vec3(8.0, 4.0, 8.0));
        let mut node = crate::world::PostVolumeNode {
            id: crate::scene::new_scene_id(),
            name: format!("Пост-вольюм {}", self.spawned),
            ..Default::default()
        };
        node.local = local;
        node.transform = local;
        node.overrides.insert(
            crate::world::POST_VOLUME_COLOR_FIELD.to_string(),
            graphon_render::shader_graph::SgParamValue::Vec3([0.35, 0.12, 0.02]),
        );
        let idx = world.post_volumes.len();
        world.post_volumes.push(node.clone());
        world.recompute_hierarchy();
        world.touch();
        self.push(Command::PostVolumeAdd { idx, node });
        self.select_entity_slot(world, EntitySlot::PostVolume(idx));
        log::info!("пост-вольюм «{}» создан", world.post_volumes[idx].name);
        self.add_toast(
            crate::toast::Kind::Success,
            format!("Пост-вольюм «{}» создан", world.post_volumes[idx].name),
        );
    }

    /// Туманный объём (сфера-лист): белое свечение радиуса 2 м в точке
    /// клика (как пост-вольюм выше).
    pub fn add_fog_volume(&mut self, world: &mut World, at_px: (f32, f32)) {
        let pos = Self::ground_target(world, at_px, self.browser.win_px) + Vec3::Y * 1.0;
        self.spawned += 1;
        let local = trs(pos, Vec3::ZERO, Vec3::ONE);
        let mut node = crate::world::FogVolumeNode {
            id: crate::scene::new_scene_id(),
            name: format!("Туманный объём {}", self.spawned),
            ..Default::default()
        };
        node.local = local;
        node.transform = local;
        let idx = world.fog_volume_nodes.len();
        world.fog_volume_nodes.push(node.clone());
        world.recompute_hierarchy();
        world.touch();
        self.push(Command::FogVolumeAdd { idx, node });
        self.select_entity_slot(world, EntitySlot::FogVolume(idx));
        log::info!(
            "туманный объём «{}» создан",
            world.fog_volume_nodes[idx].name
        );
        self.add_toast(
            crate::toast::Kind::Success,
            format!(
                "Туманный объём «{}» создан",
                world.fog_volume_nodes[idx].name
            ),
        );
    }

    /// Reflection-проба (сфера-лист, Unity Reflection Probe): в точке
    /// клика, на метр над землёй (как туманный объём выше). Дефолты —
    /// радиус 10 м, кромка 1 м, интенсивность 1.
    pub fn add_reflection_probe(&mut self, world: &mut World, at_px: (f32, f32)) {
        let pos = Self::ground_target(world, at_px, self.browser.win_px) + Vec3::Y * 1.0;
        self.spawned += 1;
        let local = trs(pos, Vec3::ZERO, Vec3::ONE);
        let mut node = crate::world::ReflectionProbeNode {
            id: crate::scene::new_scene_id(),
            name: format!("Проба отражений {}", self.spawned),
            ..Default::default()
        };
        node.local = local;
        node.transform = local;
        let idx = world.reflection_probe_nodes.len();
        world.reflection_probe_nodes.push(node.clone());
        world.recompute_hierarchy();
        world.touch();
        self.push(Command::ReflectionProbeAdd { idx, node });
        self.select_entity_slot(world, EntitySlot::ReflectionProbe(idx));
        log::info!(
            "проба отражений «{}» создана",
            world.reflection_probe_nodes[idx].name
        );
        self.add_toast(
            crate::toast::Kind::Success,
            format!(
                "Проба отражений «{}» создана",
                world.reflection_probe_nodes[idx].name
            ),
        );
    }

    /// Adaptive Light Probe Volume по габаритам текущей статики. Это запись
    /// World settings, а не EntitySlot: существующий probe inspector/baker
    /// редактирует и запекает тот же runtime-компонент.
    pub fn add_probe_volume(&mut self, world: &mut World) {
        let before = world.probe_volume_entries();
        let volume = crate::probe_panel::new_volume(world);
        world.probe_volumes.push(volume);
        self.probe_selected = world.probe_volumes.len() - 1;
        world.touch();
        self.push_probe_volume(before, world.probe_volume_entries());
        self.select_world();
        self.add_toast(crate::toast::Kind::Success, "Объём световых проб создан");
    }

    /// Точка дропа под прицелом `at_px`: (точка, мировая нормаль
    /// поверхности). Приоритет: ближайший хит луча по геометрии инстансов
    /// (объект садится на то, что под курсором) → пересечение с плоскостью
    /// y=0 (нормаль +Y) → None, когда луч ушёл в небо (вызывающий решает
    /// фолбэк сам).
    pub(crate) fn drop_point(
        world: &World,
        at_px: (f32, f32),
        win_px: (f32, f32),
    ) -> Option<(Vec3, Vec3)> {
        let (ro, rd) = world.screen_ray(
            at_px,
            (win_px.0.max(1.0) as u32, win_px.1.max(1.0) as u32),
            FOV_DEG,
            NEAR,
            FAR,
        );
        Self::drop_point_ray(world, ro, rd)
    }

    /// Точка дропа из готового луча (вызывающие уже строили screen_ray).
    pub(crate) fn drop_point_ray(world: &World, ro: Vec3, rd: Vec3) -> Option<(Vec3, Vec3)> {
        if let Some(hit) = world.pick_surface(ro, rd) {
            return Some(hit);
        }
        plane_xz_delta(ro, rd, Vec3::ZERO).map(|(dx, dz)| (vec3(dx, 0.0, dz), Vec3::Y))
    }

    /// Точка под прицелом `at_px` (общий помощник спавна): геометрия под
    /// курсором, иначе плоскость y=0, иначе цель камеры.
    pub(crate) fn ground_target(world: &World, at_px: (f32, f32), win_px: (f32, f32)) -> Vec3 {
        Self::drop_point(world, at_px, win_px)
            .map(|(p, _)| p)
            .unwrap_or_else(|| world.camera_target)
    }

    /// Создать точечный огонь (этап 24c) в точке прицела, 1.8 м над землёй.
    /// `spot: Some` даёт прожектор (этап 36) — ось по умолчанию вниз.
    /// Одна undo-команда ([`Command::LightAdd`]).
    pub fn add_light(&mut self, world: &mut World, at_px: (f32, f32)) {
        self.add_light_kind(world, at_px, None);
    }

    /// Вариант [`Self::add_light`] с типом источника (прожектор — с
    /// дефолтными углами конуса).
    pub fn add_spot_light(&mut self, world: &mut World, at_px: (f32, f32)) {
        self.add_light_kind(world, at_px, Some(SpotParams::default()));
    }

    fn add_light_kind(&mut self, world: &mut World, at_px: (f32, f32), spot: Option<SpotParams>) {
        let pos = Self::ground_target(world, at_px, self.browser.win_px) + Vec3::Y * 1.8;
        self.spawned += 1;
        let name = if spot.is_some() {
            format!("Прожектор {}", self.spawned)
        } else {
            format!("Свет {}", self.spawned)
        };
        let local = Mat4::from_translation(pos);
        let light = PointLight {
            tags: Vec::new(),
            id: crate::scene::new_scene_id(),
            name,
            parent: None,
            local,
            transform: local,
            color: vec3(1.0, 0.95, 0.85),
            intensity: 3.0,
            radius: 7.0,
            pulse: 1.0,
            spot,
            cast_shadows: true,
            behavior_graph: Vec::new(),
            script_params: Default::default(),
        };
        let idx = world.lights.len();
        world.lights.push(light.clone());
        world.touch();
        self.push(Command::LightAdd { idx, light });
        log::info!(
            "огонь «{}» создан в {:?}",
            world.lights[idx].name,
            [pos.x, pos.y, pos.z]
        );
        self.add_toast(
            crate::toast::Kind::Success,
            format!("Огонь «{}» создан", world.lights[idx].name),
        );
    }

    /// Создать декаль (этап 24c) в точке прицела (пятно 2 м). 50c: спавн
    /// на поверхность — пик по треугольникам даёт нормаль; мимо геометрии —
    /// плоскость земли. Одна undo-команда ([`Command::DecalAdd`]).
    pub fn add_decal(&mut self, world: &mut World, at_px: (f32, f32)) {
        let win = (
            self.browser.win_px.0.max(1.0) as u32,
            self.browser.win_px.1.max(1.0) as u32,
        );
        let (ro, rd) = world.screen_ray(at_px, win, FOV_DEG, NEAR, FAR);
        let (pos, normal) = world
            .pick_surface(ro, rd)
            .or_else(|| {
                plane_xz_delta(ro, rd, Vec3::ZERO).map(|(dx, dz)| (vec3(dx, 0.0, dz), Vec3::Y))
            })
            .unwrap_or((world.camera_target, Vec3::Y));
        let snapshot =
            crate::world::stain_on_surface(pos, normal, 2.0, vec3(0.16, 0.14, 0.12), 0.8, 0.9);
        let node = crate::world::DecalNode {
            tags: Vec::new(),
            id: crate::scene::new_scene_id(),
            parent: None,
            local: snapshot.model,
            snapshot,
            material: None,
        };
        let idx = world.decals.len();
        world.decals.push(node.clone());
        world.touch();
        self.push(Command::DecalAdd { idx, node });
        log::info!("декаль создана в {:?}", [pos.x, pos.y, pos.z]);
        self.add_toast(crate::toast::Kind::Success, "Декаль создана");
    }

    /// Спавн примитива в точке прицела `at_px` (физ. px экрана): куб,
    /// сфера, пол. Кнопки футера «Иерархии» и контекст-меню (30d).
    pub fn add_object(&mut self, world: &mut World, at_px: (f32, f32), mesh: &str) {
        let win = self.browser.win_px;
        self.spawn_mesh_at(
            world,
            at_px,
            (win.0.max(1.0) as u32, win.1.max(1.0) as u32),
            mesh,
        );
    }

    /// Доработать только что созданный mesh-object и сохранить пресет как
    /// часть той же структурной Add-команды. Так Create-пресеты остаются
    /// одним шагом undo вместо цепочки «создать → настроить».
    fn patch_spawned_object(
        &mut self,
        world: &mut World,
        idx: usize,
        patch: impl FnOnce(&mut WorldObject),
    ) {
        let Some(before) = world.instances.get(idx).cloned() else {
            return;
        };
        patch(&mut world.instances[idx]);
        let after = world.instances[idx].clone();

        let mut folded_into_add = false;
        if let Some(Command::Add { idx: add_idx, obj }) = self.undo.last_mut() {
            if *add_idx == idx {
                *obj = after.clone();
                folded_into_add = true;
            }
        }
        if !folded_into_add {
            self.push(Command::Edit { idx, before, after });
        }
        world.touch();
    }

    /// Физический примитив из меню Create. Объект сразу получает настоящий
    /// BodyParams и потому работает с инспектором, collider gizmo,
    /// сериализацией .ges и Play-физикой без промежуточной настройки.
    pub fn add_physics_primitive(
        &mut self,
        world: &mut World,
        at_px: (f32, f32),
        mesh: &str,
        kind: graphon_physics::BodyKind,
        collider: graphon_physics::ColliderKind,
        sensor: bool,
        label: &str,
    ) {
        self.add_object(world, at_px, mesh);
        let Some(idx) = world.instances.len().checked_sub(1) else {
            return;
        };
        let lift = match collider {
            graphon_physics::ColliderKind::Box => 0.5,
            graphon_physics::ColliderKind::Sphere => 1.0,
            graphon_physics::ColliderKind::Capsule => 0.9,
            graphon_physics::ColliderKind::Cylinder | graphon_physics::ColliderKind::Cone => 0.5,
            graphon_physics::ColliderKind::Hull | graphon_physics::ColliderKind::Mesh => 0.0,
        };
        let name = format!("{label} {}", self.spawned);
        self.patch_spawned_object(world, idx, |obj| {
            obj.name = name;
            obj.physics = Some(graphon_physics::BodyParams {
                kind,
                collider,
                sensor,
                ..Default::default()
            });
            if lift > 0.0 {
                let t = Mat4::from_translation(Vec3::Y * lift);
                obj.local = t * obj.local;
                obj.instance.transform = t * obj.instance.transform;
                obj.instance.prev_transform = obj.instance.transform;
            }
        });
    }

    /// Sensor/Trigger volume: статический box-sensor. Геометрия остаётся
    /// видимой в Edit для удобного масштабирования, а Play-физика не
    /// оказывает сопротивления и продолжает генерировать contact events.
    pub fn add_trigger_volume(&mut self, world: &mut World, at_px: (f32, f32)) {
        self.add_physics_primitive(
            world,
            at_px,
            "cube",
            graphon_physics::BodyKind::Static,
            graphon_physics::ColliderKind::Box,
            true,
            "Trigger Volume",
        );
    }

    /// Готовый Character Controller: kinematic capsule + существующий
    /// fps_controller.geb. Это именно рабочая runtime-сущность, а не
    /// редакторский маркер.
    pub fn add_character_controller(&mut self, world: &mut World, at_px: (f32, f32)) {
        self.add_physics_primitive(
            world,
            at_px,
            "cylinder",
            graphon_physics::BodyKind::Kinematic,
            graphon_physics::ColliderKind::Capsule,
            false,
            "Character Controller",
        );
        let Some(idx) = world.instances.len().checked_sub(1) else {
            return;
        };
        match world.load_behavior_graph("behaviors/fps_controller.geb") {
            Ok(uid) => {
                self.patch_spawned_object(world, idx, |obj| {
                    if !obj.behavior_graph.contains(&uid) {
                        obj.behavior_graph.push(uid);
                    }
                });
            }
            Err(e) => {
                log::warn!("Character Controller: fps_controller.geb: {e}");
                self.add_toast(
                    crate::toast::Kind::Warn,
                    format!("Character Controller создан без fps_controller: {e}"),
                );
            }
        }
    }

    /// Геометрия-источник NavMesh. nav_source уже поддерживается bake-
    /// пайплайном и не участвует в render/GI/physics как обычный объект.
    pub fn add_navmesh_source(&mut self, world: &mut World, at_px: (f32, f32), mesh: &str) {
        self.add_object(world, at_px, mesh);
        let Some(idx) = world.instances.len().checked_sub(1) else {
            return;
        };
        let label = if mesh == "plane" {
            "NavMesh Source Plane"
        } else {
            "NavMesh Source Volume"
        };
        let name = format!("{label} {}", self.spawned);
        self.patch_spawned_object(world, idx, |obj| {
            obj.name = name;
            obj.nav_source = true;
            obj.physics = None;
        });
        self.navmesh_window_open = true;
    }

    /// Вход в сценовую палитру. Инструмент не создаёт геометрию, не
    /// меняет выделение и сам по себе не помечает сцену изменённой.
    pub fn open_scene_scatter(&mut self) {
        self.tool = Tool::Scatter;
        self.scatter_window_open = true;
    }

    /// Быстрый Water Surface: plane + материал из настроек проекта. Материал
    /// назначается прямо в снимок Add, поэтому undo удаляет объект одним
    /// шагом и не оставляет отдельной MaterialAssign-команды.
    pub fn add_water_surface(&mut self, world: &mut World, at_px: (f32, f32)) {
        let Some(path) = world
            .project
            .water_material
            .as_ref()
            .and_then(|r| crate::project::resolve_scene_path(r, &world.assets))
        else {
            self.add_toast(
                crate::toast::Kind::Warn,
                "Выберите материал Water Surface в настройках проекта",
            );
            return;
        };
        let resolved = crate::gltf::resolve_asset_path(&path);
        if !resolved.is_file()
            || !resolved
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("gmat"))
        {
            self.add_toast(
                crate::toast::Kind::Warn,
                format!("Water Surface: {path} — не найден материал .gmat"),
            );
            return;
        }
        let parsed = std::fs::read_to_string(&resolved)
            .map_err(|e| e.to_string())
            .and_then(|text| {
                crate::graphon_material::GraphonMaterial::from_gmat_str(&text)
                    .map_err(|e| e.to_string())
            });
        if let Err(e) = parsed {
            self.add_toast(
                crate::toast::Kind::Warn,
                format!("Water Surface: {path}: {e}"),
            );
            return;
        }
        let material = match world.load_material_asset(&path) {
            Ok(uid) => uid,
            Err(e) => {
                self.add_toast(crate::toast::Kind::Warn, format!("Water Surface: {e}"));
                return;
            }
        };
        let previous_count = world.instances.len();
        self.add_object(world, at_px, "plane");
        if world.instances.len() <= previous_count {
            return;
        }
        let idx = world.instances.len() - 1;
        let name = format!("Water Surface {}", self.spawned);
        self.patch_spawned_object(world, idx, |obj| {
            obj.name = name;
            let scale = Mat4::from_scale(vec3(8.0, 1.0, 8.0));
            obj.local *= scale;
            obj.instance.transform *= scale;
            obj.instance.prev_transform = obj.instance.transform;
            obj.instance.cast_shadows = false;
            obj.instance.material_asset = material;
            obj.instance.surface_mats.clear();
        });
    }

    /// Спавн меша через луч из точки экрана (этап 9: Content Browser —
    /// двойной клик = центр, DnD = точка дропа; координаты физ. пиксели).
    /// Мимо земли (луч в небо) — перед камерой. Пивот — точно в точке
    /// касания, без приподнятия (как Unity/Blender без снапа); ось +Y —
    /// вдоль нормали пологой поверхности (align-to-normal; крутая — Y-up).
    pub fn spawn_mesh_at(
        &mut self,
        world: &mut World,
        screen_px: (f32, f32),
        viewport_px: (u32, u32),
        mesh: &str,
    ) {
        let (ro, rd) = world.screen_ray(screen_px, viewport_px, FOV_DEG, NEAR, FAR);
        // Точка посадки: геометрия под курсором — пивот в точку касания
        // (пологая — ось +Y вдоль нормали, align-to-normal; крутая — Y-up,
        // иначе объект уходит по нормали в воздух); мимо геометрии —
        // плоскость y=0; луч в небо — перед камерой.
        let (point, up) = match Self::drop_point_ray(world, ro, rd) {
            Some((p, n)) => surface_frame(p, n),
            None => {
                // Луч в небо — точка перед камерой на уровне цели взгляда.
                let eye = world.camera_position();
                let dir = (world.camera_target - eye).normalize_or_zero();
                (eye + dir * 3.0, Vec3::Y)
            }
        };
        let mut transform = surface_transform(point, up, Mat4::IDENTITY);
        // Прямая ссылка на файловый меш (BL2): геометрия в библиотеке
        // локальная и без позиции — ориентация и масштаб автора компонуются
        // в трансформ спавна, точка дропа остаётся позицией (объект
        // появляется там, куда его бросили, а не в авторских координатах).
        let mut source_material = None;
        if mesh.starts_with("file:") {
            if let Some(m) = crate::gltf::node_rot_scale_of_ref(mesh) {
                transform *= m;
            }
            // Материал источника (BL3): PBR-факторы + базовая текстура
            // (embedded PNG извлекается при первом спавне) вместо дефолта.
            source_material = source_material_of_ref(mesh);
        }
        // Материалы источника → .gmat (extract): поверхности ссылаются на
        // ассет, правки материала переживают реимпорт меша. Inline-режим —
        // как прежде, только inline-PBR.
        let material_assets = source_material
            .as_ref()
            .and_then(|mi| material_assets_of_mesh_ref(mesh, mi));
        // .gem: sibling-.gmat по имени поверхности (SpeedTree-импортёр
        // кладёт «<имя>.gmat» рядом с мешем) — паритет extract glTF.
        let gem_gmats = gem_sibling_gmats(mesh);
        // Имя из ассета: у файлового меша — имя объекта-источника (у .blend —
        // имя объекта Blender, «Anomaly_tree_01_LOD0»), без него — ствол
        // файла; процедурные примитивы — «Куб N». Счётчик им не нужен:
        // уникальны id, не подписи.
        let name = if mesh.starts_with("file:") {
            match &source_material {
                Some(mi) => mi.mesh.clone(),
                None => std::path::Path::new(mesh.strip_prefix("file:").unwrap_or(mesh))
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Меш")
                    .to_string(),
            }
        } else {
            self.spawned += 1;
            format!("{} {}", mesh_name_ru(mesh), self.spawned)
        };
        // Материал: из источника (BL3/44b, маппинг общий с расселением) либо
        // дефолтный «без материала» (примитив либо файл с нечитаемым
        // материалом): вид «без материала» — серый + процедурная шахматка
        // (метка untextured, UE WorldGridMaterial); inline остаётся
        // фолбэком при потере ассета.
        let material = match &source_material {
            Some(mi) => material_snapshot_of_info(
                std::sync::Arc::make_mut(&mut world.textures),
                std::sync::Arc::make_mut(&mut world.textures_data),
                mi,
            ),
            None => {
                let mut m = MaterialSnapshot::default();
                m.albedo = vec3(
                    DEFAULT_MAT_ALBEDO[0],
                    DEFAULT_MAT_ALBEDO[1],
                    DEFAULT_MAT_ALBEDO[2],
                );
                m.checker = true;
                m.cull = new_primitive_cull(mesh);
                m
            }
        };
        // Ассет дефолтного материала (Unity Default-Material / UE
        // BasicShapeMaterial): лениво создаётся при первом спавне; правки
        // в инспекторе меняют все дефолтные объекты сразу.
        let default_asset = source_material
            .is_none()
            .then(|| default_material_asset(world, material.cull));
        // Поверхности (41b): материал каждой секции — полный слот SurfaceMat,
        // все значения хранятся в нём (и у одиночного примитива тоже —
        // inline-материал объекта остаётся сидировкой/фолбэком).
        // Догрузка ссылки из браузера (DnD/двойной клик): в библиотеке
        // сцены её может не быть — без этого resolve_mesh даёт куб-заглушку.
        crate::world::ensure_file_mesh(std::sync::Arc::make_mut(&mut world.meshes), mesh);
        let mesh_id = crate::scene::resolve_mesh(&world.meshes, mesh);
        let surface_count = world.meshes.asset(mesh_id).surface_count();
        let src_transparent = source_material.as_ref().is_some_and(|mi| mi.transparent);
        let mut surface_mats = std::collections::BTreeMap::new();
        for i in 0..surface_count {
            let info = source_material.as_ref().and_then(|mi| mi.surfaces.get(i));
            let sm = match info {
                Some(s) => {
                    let mut sm_material = MaterialSnapshot::default();
                    sm_material.albedo = vec3(s.albedo[0], s.albedo[1], s.albedo[2]);
                    sm_material.roughness = s.roughness;
                    sm_material.metalness = s.metalness;
                    sm_material.emissive_intensity = s.emissive;
                    sm_material.alpha_cutoff = s.alpha_cutoff;
                    sm_material.forward = s.forward;
                    sm_material.alpha_hashed = s.alpha_hashed;
                    if let Some((key, _)) = &s.texture {
                        sm_material.texture = texture_layer_of(world, key, false);
                    }
                    if let Some((key, _)) = &s.texture_normal {
                        sm_material.texture_normal = texture_layer_of(world, key, true);
                    }
                    if let Some((key, _)) = &s.texture_mr {
                        sm_material.texture_mr = texture_layer_of(world, key, true);
                    }
                    if let Some((key, _)) = &s.texture_emissive {
                        sm_material.texture_emissive = texture_layer_of(world, key, false);
                    }
                    // .gmat ассета (extract): uid + прогрузка в мир; inline-
                    // факторы выше остаются фолбэком при потере ассета.
                    let material_asset = material_assets
                        .as_ref()
                        .and_then(|m| m.get(&s.name))
                        .map(|r| (r.uid, r.path.clone()))
                        .map(|(uid, rel)| match world.material_asset_uid_of(&rel) {
                            Some(_) => uid,
                            None => world.load_material_asset(&rel).unwrap_or(uid),
                        })
                        .unwrap_or(0);
                    crate::world::SurfaceMat {
                        material: sm_material,
                        sg_params: std::collections::BTreeMap::new(),
                        material_asset,
                        material_params: std::collections::BTreeMap::new(),
                        transparent: s.transparent,
                    }
                }
                None => match gem_gmats.get(i as usize).and_then(|g| g.clone()) {
                    // .gem со sibling-.gmat: поверхность ссылается на
                    // ассет; снимок из ассета — inline-фолбэк при его
                    // потере (у .gem своих PBR-факторов нет).
                    Some(gref) => {
                        let uid = match world.material_asset_uid_of(&gref.path) {
                            Some(_) => gref.uid,
                            None => world.load_material_asset(&gref.path).unwrap_or(gref.uid),
                        };
                        let resolved = world.resolve_material_asset(uid);
                        crate::world::SurfaceMat {
                            material: resolved.as_ref().map(|r| r.snapshot()).unwrap_or(material),
                            sg_params: std::collections::BTreeMap::new(),
                            material_asset: uid,
                            material_params: std::collections::BTreeMap::new(),
                            transparent: resolved.map(|r| r.transparent).unwrap_or(src_transparent),
                        }
                    }
                    None => crate::world::SurfaceMat {
                        material,
                        sg_params: std::collections::BTreeMap::new(),
                        material_asset: default_asset.unwrap_or(0),
                        material_params: std::collections::BTreeMap::new(),
                        transparent: src_transparent,
                    },
                },
            };
            surface_mats.insert(i as u32, sm);
        }
        let obj = WorldObject {
            component_metadata: Default::default(),
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
            grass: None,
            scatter: None,
            id: crate::scene::new_scene_id(),
            name,
            // Спавн всегда в корень иерархии (прикрепление — в аутлайнере).
            parent: None,
            ragdoll: false,
            tags: Vec::new(),
            layer: 0,
            local: transform,
            instance: MeshInstance {
                lod_override: crate::world::lod_pin_of_ref(mesh),
                sg_params: BTreeMap::new(),
                material_params: BTreeMap::new(),
                // Ассет первого примитива (extract): объектный слот следует
                // за поверхностью 0, inline-снимок выше — фолбэк.
                material_asset: surface_mats
                    .get(&0)
                    .map(|sm| sm.material_asset)
                    .unwrap_or(0),
                mesh: mesh_id,
                transform,
                prev_transform: transform,
                material,
                transparent: source_material.is_some_and(|mi| mi.transparent),
                cast_shadows: true,
                surface_mats,
                surface_params: std::collections::BTreeMap::new(),
                morph_weights: Vec::new(),
                reflection_probes: Default::default(),
                reflection_probe_anchor: 0,
            },
            // Спавн без физики: включается в «Параметрах».
            physics: None,
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: Vec::new(),
            enabled: true,

            canvas: None,
        };
        let idx = world.instances.len();
        world.instances.push(obj.clone());
        world.note_instance_inserted(idx);
        self.push(Command::Add { idx, obj });
        self.select_entity_slot(world, EntitySlot::Object(idx));
        world.touch();
        log::info!(
            "добавлен [{}] {} в {:?}",
            idx,
            world.instances[idx].name,
            transform.transform_point3(Vec3::ZERO)
        );
        self.add_toast(
            crate::toast::Kind::Success,
            format!("«{}» создан", world.instances[idx].name),
        );
    }

    /// Назначение слоя текстуры материалу выделенного объекта (этап 9:
    /// двойной клик по PNG в Content Browser). Одиночная команда undo.
    pub fn assign_texture(&mut self, world: &mut World, layer: u32) {
        let Some(idx) = self.selected.filter(|i| *i < world.instances.len()) else {
            log::info!("текстура: нет выделения — выберите объект (ЛКМ по вьюпорту)");
            return;
        };
        let before = world.instances[idx].clone();
        let mut after = before.clone();
        after.instance.material.texture = layer;
        world.instances[idx] = after.clone();
        self.push_entity_edit(
            world,
            EntitySlot::Object(idx),
            EntityValue::Object(before),
            EntityValue::Object(after),
        );
        world.touch();
        log::info!("[{}] текстура → {}", idx, world.textures.name_of(layer));
    }

    /// Спавн эмиттера звука в точке дропа (этап 11d): луч в землю, как у
    /// мешей; нейтральные параметры звука, цикл. Одиночная undo-команда.
    pub fn spawn_emitter_at(
        &mut self,
        world: &mut World,
        screen_px: (f32, f32),
        viewport_px: (u32, u32),
        buffer: &str,
        label: &str,
    ) {
        let (ro, rd) = world.screen_ray(screen_px, viewport_px, FOV_DEG, NEAR, FAR);
        // Эмиттер на 0.6 над поверхностью под курсором (геометрия или y=0);
        // луч в небо — перед камерой.
        let on_ground = Self::drop_point_ray(world, ro, rd)
            .map(|(p, _)| p + Vec3::Y * 0.6)
            .unwrap_or_else(|| {
                let eye = world.camera_position();
                let dir = (world.camera_target - eye).normalize_or_zero();
                eye + dir * 3.0
            });
        self.spawned += 1;
        let local = Mat4::from_translation(on_ground);
        let emitter = AudioEmitter {
            source: Default::default(),
            tags: Vec::new(),
            id: crate::scene::new_scene_id(),
            name: format!("Звук {}", self.spawned),
            buffer: buffer.to_string(),
            bus: String::new(),
            parent: None,
            local,
            transform: local,
            gain: 1.0,
            pitch: 1.0,
            looping: true,
            reference_distance: 1.0,
            max_distance: 100.0,
            send_reverb: 0.7,
            send_echo: 0.0,
            occlusion: 0.0,
        };
        let idx = world.emitters.len();
        world.emitters.push(emitter.clone());
        self.push(Command::EmitterAdd {
            idx,
            emitter: emitter.clone(),
        });
        world.touch();
        log::info!(
            "эмиттер «{label}» → [{idx}] {} в {:?}",
            emitter.name,
            on_ground
        );
        self.add_toast(
            crate::toast::Kind::Success,
            format!("Звук «{label}» добавлен"),
        );
    }

    /// Спавн партикл-системы в точку дропа (этап 17): луч в землю, дефолт —
    /// «умный костёр» (живой эффект сразу). Одиночная undo-команда.
    pub fn spawn_particles_at(
        &mut self,
        world: &mut World,
        screen_px: (f32, f32),
        viewport_px: (u32, u32),
    ) {
        if world.particles.len() >= graphon_render::snapshot::MAX_PARTICLE_SYSTEMS {
            self.add_toast(
                crate::toast::Kind::Warn,
                format!(
                    "Достигнут лимит: {} партикл-систем",
                    graphon_render::snapshot::MAX_PARTICLE_SYSTEMS
                ),
            );
            return;
        }
        let (ro, rd) = world.screen_ray(screen_px, viewport_px, FOV_DEG, NEAR, FAR);
        // Система на 0.05 над поверхностью под курсором (геометрия или y=0);
        // луч в небо — перед камерой.
        let pos = Self::drop_point_ray(world, ro, rd)
            .map(|(p, _)| p + Vec3::Y * 0.05)
            .unwrap_or_else(|| {
                let eye = world.camera_position();
                let dir = (world.camera_target - eye).normalize_or_zero();
                eye + dir * 3.0
            });
        self.spawned += 1;
        let local = Mat4::from_translation(pos);
        let node = ParticlesNode {
            tags: Vec::new(),
            id: crate::scene::new_scene_id(),
            name: format!("Частицы {}", self.spawned),
            parent: None,
            local,
            transform: local,
            params: crate::particles::ParticleParams::default(),
        };
        let idx = world.particles.len();
        world.particles.push(node.clone());
        self.push(Command::ParticlesAdd { idx, node });
        self.select_entity_slot(world, EntitySlot::Particles(idx));
        self.details.open = true;
        world.touch();
        log::info!("партикл-система → [{idx}] в {:?}", pos);
        self.add_toast(
            crate::toast::Kind::Success,
            format!("Партикл-система «{}» создана", world.particles[idx].name),
        );
    }
}

impl EditorSession {
    /// Спавн инстанса префаба в точку дропа (луч в землю, как у мешей).
    /// Undo — PrefabStructural: снимок вставленных сущностей + списка
    /// инстансов.
    pub fn spawn_prefab_at(
        &mut self,
        world: &mut World,
        screen_px: (f32, f32),
        viewport_px: (u32, u32),
        rel: &str,
    ) {
        let (ro, rd) = world.screen_ray(screen_px, viewport_px, FOV_DEG, NEAR, FAR);
        // Пивот префаба — в точку касания (геометрия или y=0); луч в небо —
        // в цель камеры, как раньше.
        let pos = Self::drop_point_ray(world, ro, rd)
            .map(|(p, _)| p)
            .unwrap_or_else(|| world.camera_target);
        let name = std::path::Path::new(rel)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("инстанс")
            .to_string();
        let uid = world.assets.uid_of(rel).unwrap_or(0);
        let source = GesRef {
            uid,
            path: rel.to_string(),
        };
        let instances_before = world.prefab_instances.clone();
        let instance_id =
            match world.spawn_prefab_ref(0, &source, &name, trs(pos, Vec3::ZERO, Vec3::ONE), &[]) {
                Ok(id) => id,
                Err(e) => {
                    log::warn!("спавн префаба «{rel}»: {e}");
                    self.add_toast(
                        crate::toast::Kind::Error,
                        format!("Спавн префаба «{rel}» не удался: {e}"),
                    );
                    return;
                }
            };
        let Some(instance) = world.instance_index(instance_id) else {
            return;
        };
        let ids = world.prefab_instances[instance].entity_ids.clone();
        let inserts = world.entity_slots_of(&ids);
        let instances_after = world.prefab_instances.clone();
        self.push(Command::PrefabStructural {
            inserts,
            removes: Vec::new(),
            instances_before,
            instances_after,
        });
        world.touch();
        log::info!("инстанс «{name}» ← {rel} ({instance_id})");
        self.add_toast(Kind::Success, format!("Инстанс «{name}» создан"));
    }

    /// Создать префаб из выделенного объекта (с потомками): файл
    /// assets/prefabs/<имя>.gesp + meta-uid. Мутации мира нет — команда
    /// undo не нужна (как импорт ассета).
    pub fn create_prefab_from_selected(&mut self, world: &mut World, name: &str) {
        let ids = self.selected_entity_slots(world).into_iter().filter_map(|s|world.slot_entity_id(s)).collect::<Vec<_>>();
        self.create_prefab_from_ids(world, &ids, name, "prefabs");
    }

    pub(crate) fn create_prefab_from_ids(&mut self, world: &mut World, ids: &[u64], name: &str, folder: &str) {
        if let Some(first) = ids.first() {
            if ids.iter().any(|id|self.scene_of_entity(*id)!=self.scene_of_entity(*first)) {
                self.add_toast(Kind::Warn,"Выберите ноды одной сцены"); return;
            }
        }
        let result=world.create_hierarchy_prefab_at(ids, name, std::path::Path::new(crate::asset_ids::ASSETS_ROOT), folder);
        self.report_created_prefab(result);
    }

    pub(crate) fn report_created_prefab(&mut self,result:Result<String,String>) {
        match result {
            Ok(rel) => {
                self.refs_dirty=true;
                self.browser.invalidate();
                self.add_toast(Kind::Success, format!("Префаб сохранён: {rel}"));
            }
            Err(error) => self.add_toast(Kind::Error, format!("Префаб не создан: {error}")),
        }
    }

    /// Удалить инстанс целиком: сущности снимаются со слотов (undo вернёт),
    /// запись инстанса и связи убираются.
    pub fn delete_instance(&mut self, world: &mut World, instance: usize) {
        let Some(cmd) = self.take_prefab_delete(world, instance) else {
            return;
        };
        self.push(cmd);
        self.clear_entity_selection();
        self.extra_selected.clear();
        self.gizmo_drag = None;
        world.touch();
    }

    /// One reversible publication, covering both the file and the scene instance.
    pub fn apply_instance(&mut self, world: &mut World, instance: usize) {
        self.finish_prefab_apply(world.apply_instance_to_prefab(instance));
    }

    pub(crate) fn finish_prefab_apply(&mut self, result: Result<crate::world::PrefabApplyTransaction, String>) {
        match result {
            Ok(change) => self.push(Command::PrefabApply(change)),
            Err(e) => {
                log::warn!("apply к префабу: {e}");
                self.add_toast(Kind::Error, format!("Префаб не изменён: {e}"));
            }
        }
    }

    /// Вернуть сущность к шаблону (revert): значение из чистого шаблона +
    /// снятые патчи — одна undo-команда PatchEdit.
    pub fn revert_entity(&mut self, world: &mut World, slot: EntitySlot) {
        let Some(before) = world.get_entity(slot) else {
            return;
        };
        let Some(link) = world.link_of(before.id()) else {
            log::info!("revert: сущность не связана с префабом");
            return;
        };
        let Some(instance) = world.instance_index(link.instance_id) else {
            return;
        };
        let Some(after) = world.template_entity_value(link) else {
            log::warn!("revert: нода {} не найдена в шаблоне", link.template_id);
            return;
        };
        let patches_before = world.prefab_instances[instance].patches.clone();
        let mut patches_after = patches_before.clone();
        crate::scene::drop_set_patches_for(&mut patches_after, link.template_id);
        let entity = before.id();
        let deform_before = world.deformable_scene.get(&entity).cloned();
        let deform_after = world.template_deformable(link);
        let patch = Command::PatchEdit {
            slot,
            before,
            after,
            instance,
            patches_before,
            patches_after,
        };
        let command = if deform_before != deform_after {
            Command::Batch {
                cmds: vec![
                    patch,
                    Command::DeformableEdit { entity, before: deform_before, after: deform_after },
                ],
            }
        } else {
            patch
        };
        if let Err(error) = apply_command(world, &command, false) {
            log::warn!("revert: {error}");
            return;
        }
        self.push(command);
        log::info!("сущность возвращена к шаблону (id {})", link.template_id);
    }
}

/// Материал источника прямой ссылки (BL3): PBR-факторы + базовая текстура
/// меша из glTF/GLB (для .blend — после конверсии runtime). Ошибки чтения —
/// None: спавн получает дефолтный материал, как прежде. pub(crate) — тот же
/// резолв пользует расселение (ScatterHost, материал сажаемого меша).
pub(crate) fn source_material_of_ref(mesh: &str) -> Option<crate::gltf::MeshMaterialInfo> {
    let rest = mesh.strip_prefix("file:")?;
    if rest.to_ascii_lowercase().ends_with(".gem") {
        return None;
    }
    let (path_str, name) = match rest.split_once('#') {
        Some((p, n)) => (p, Some(n)),
        None => (rest, None),
    };
    let resolved = crate::gltf::resolve_asset_path(path_str);
    let gltf_path = if resolved
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("blend"))
        .unwrap_or(false)
    {
        crate::blend::ensure_glb(&resolved).ok()?
    } else {
        resolved
    };
    let stem = path_str
        .rsplit(['/', '\\'])
        .next()?
        .rsplit_once('.')
        .map(|(s, _)| s.to_string())
        .unwrap_or_else(|| path_str.to_string());
    // Имя из ссылки (#имя) может отсутствовать — тогда файл обязан быть
    // одномешевым.
    let found = crate::gltf::mesh_materials(&gltf_path, &stem);
    match name {
        // Базовый ключ LOD-группы («#Anomaly_tree_01») в glTF не имя меша:
        // объекты зовутся «<base>_LODk». Точный промах — пробуем LOD0
        // группы (его материал и есть материал группы).
        Some(n) => found.iter().find(|mi| mi.mesh == n).cloned().or_else(|| {
            found
                .iter()
                .find(|mi| mi.mesh == format!("{n}_LOD0"))
                .cloned()
        }),
        None => {
            let mut items = found;
            (items.len() == 1).then(|| items.remove(0))
        }
    }
}

/// .gmat-ассеты материалов источника для спавна (extract-режим): тот же
/// набор файлов, что и «Импорт как сцену», — первый спавн лениво создаёт
/// их, повторные берут существующие (правки переживают). None — inline-
/// режим, .gem-источник или чтение не удалось: спавн как прежде, inline.
fn material_assets_of_mesh_ref(
    mesh: &str,
    mi: &crate::gltf::MeshMaterialInfo,
) -> Option<std::collections::BTreeMap<String, crate::scene::GesRef>> {
    let rest = mesh.strip_prefix("file:")?;
    let path_str = rest.split_once('#').map(|(p, _)| p).unwrap_or(rest);
    let resolved = crate::gltf::resolve_asset_path(path_str);
    if resolved
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("gem"))
        .unwrap_or(true)
    {
        return None; // у .gem материалов источника нет
    }
    if crate::asset_ids::material_mode_of(&resolved) != crate::asset_ids::MaterialMode::Extract {
        return None;
    }
    Some(crate::importer::material_assets_of(
        resolved
            .parent()
            .unwrap_or_else(|| std::path::Path::new(crate::asset_ids::ASSETS_ROOT)),
        std::slice::from_ref(mi),
    ))
}

/// Sibling-.gmat поверхностей .gem-источника (паритет extract glTF):
/// имя поверхности в .gem = имя материала источника (SpeedTree-импортёр
/// кладёт «<имя>.gmat» рядом с мешем), спавн и расселение подхватывают
/// его как ассет материала. Поверхность без файла рядом → None (дефолтный
/// материал, как прежде); новые .gmat не создаются — в .gem нет
/// PBR-факторов для их наполнения.
fn gem_sibling_gmats_in(root: &std::path::Path, mesh: &str) -> Vec<Option<crate::scene::GesRef>> {
    let Some(rest) = mesh.strip_prefix("file:") else {
        return Vec::new();
    };
    if !rest.to_ascii_lowercase().ends_with(".gem") {
        return Vec::new();
    }
    let path_str = rest.split_once('#').map(|(p, _)| p).unwrap_or(rest);
    let resolved = crate::gltf::resolve_asset_path_in(root, path_str);
    let Ok(gem) = graphon_render::gem::read_mesh(&resolved) else {
        return Vec::new();
    };
    let dir = resolved
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."));
    gem.surfaces
        .iter()
        .map(|s| {
            if s.name.is_empty() {
                return None;
            }
            let file_name = crate::gem_convert::sanitize_file_part(&s.name);
            let file = dir.join(format!("{file_name}.gmat"));
            if !file.is_file() {
                return None;
            }
            let uid = crate::asset_ids::ensure_uid(&file, crate::asset_ids::MetaKind::Material)?;
            let rel = file
                .strip_prefix(root)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            Some(crate::scene::GesRef {
                uid,
                path: format!("{}/{rel}", crate::asset_ids::ASSETS_ROOT),
            })
        })
        .collect()
}

pub(crate) fn gem_sibling_gmats(mesh: &str) -> Vec<Option<crate::scene::GesRef>> {
    gem_sibling_gmats_in(std::path::Path::new(crate::content_browser::ROOT), mesh)
}

/// Пара `scatter_material_of_info` для .gem-источника: sibling-.gmat
/// первой поверхности с файлом рядом. None — .gmat нет: слой остаётся
/// на материале хоста (прежний вид, без изменений).
pub(crate) fn gem_scatter_material_of_ref(
    world: &mut World,
    mesh: &str,
) -> Option<(MaterialSnapshot, u64)> {
    let gref = gem_sibling_gmats(mesh).into_iter().flatten().next()?;
    let uid = match world.material_asset_uid_of(&gref.path) {
        Some(_) => gref.uid,
        None => world.load_material_asset(&gref.path).unwrap_or(gref.uid),
    };
    let snapshot = world
        .resolve_material_asset(uid)
        .map(|r| r.snapshot())
        .unwrap_or_default();
    Some((snapshot, uid))
}

/// Слой текстуры по ключу библиотеки («assets/…»): уже загружена — индекс,
/// иначе PNG читается и добавляется слой (как двойной клик в браузере).
/// data = true — карта normal/MR: грузится в ЛИНЕЙНУЮ data-библиотеку (44b).
fn texture_layer_of(world: &mut World, key: &str, data: bool) -> u32 {
    // Кэш-хит не пачкает мир (touch — только за свежую догрузку, как прежде).
    let hit = if data {
        world.textures_data.id_of(key)
    } else {
        world.textures.id_of(key)
    };
    if let Some(layer) = hit {
        return layer;
    }
    let len = texture_layer_of_libs(
        std::sync::Arc::make_mut(&mut world.textures),
        std::sync::Arc::make_mut(&mut world.textures_data),
        key,
        data,
    );
    if len != 0 {
        world.touch();
    }
    len
}

/// Ядро texture_layer_of над парой библиотек (без мира): нужно, чтобы
/// материал источника резолвить и вне мира — на сборке мира из сцены.
fn texture_layer_of_libs(
    textures: &mut graphon_render::textures::TextureLibrary,
    textures_data: &mut graphon_render::textures::TextureLibrary,
    key: &str,
    data: bool,
) -> u32 {
    let loaded = if data {
        textures_data.id_of(key)
    } else {
        textures.id_of(key)
    };
    if let Some(layer) = loaded {
        return layer;
    }
    let Ok(asset) = crate::texture_import::load_material_asset(key) else {
        log::warn!("текстура {key}: файл не читается — слой не назначен");
        return 0;
    };
    let len = if data {
        textures_data.push_asset(asset)
    } else {
        textures.push_asset(asset)
    };
    log::info!("текстура {key} добавлена в библиотеку (спавн)");
    len
}

/// Снимок материала сажаемого меша + uid общего extract-.gmat (паритет
/// спавна). uid ≠ 0 — слой ссылается на ассет рядом с мешем: правка
/// материала видна на всех мешах/слоях-пользователях сразу (Unity/Unreal);
/// снимок остаётся inline-фолбэком при потере ассета. uid = 0 — extract
/// недоступен (.gem, inline-режим): работает только снимок.
pub(crate) fn scatter_material_of_info(
    world: &mut World,
    mesh_key: &str,
    mi: &crate::gltf::MeshMaterialInfo,
) -> (MaterialSnapshot, u64) {
    let snapshot = material_snapshot_of_info(
        std::sync::Arc::make_mut(&mut world.textures),
        std::sync::Arc::make_mut(&mut world.textures_data),
        mi,
    );
    let uid = material_assets_of_mesh_ref(mesh_key, mi)
        .and_then(|assets| assets.into_values().next())
        .and_then(|gref| world.load_material_asset(&gref.path).ok())
        .unwrap_or(0);
    (snapshot, uid)
}

/// Снимок материала из MeshMaterialInfo источника: PBR-факторы + слоты
/// текстур (альбедо/emissive — в цветную библиотеку, normal/MR — в линейную
/// data; недостающие файлы догружаются, как при спавне). Общий для спавна
/// и расселения (ScatterHost, Э7): сажаемый меш рисуется своим материалом
/// источника, а не материалом объекта-хоста.
pub(crate) fn material_snapshot_of_info(
    textures: &mut graphon_render::textures::TextureLibrary,
    textures_data: &mut graphon_render::textures::TextureLibrary,
    mi: &crate::gltf::MeshMaterialInfo,
) -> MaterialSnapshot {
    let mut material = MaterialSnapshot::default();
    material.albedo = vec3(mi.albedo[0], mi.albedo[1], mi.albedo[2]);
    material.roughness = mi.roughness;
    material.metalness = mi.metalness;
    material.emissive_intensity = mi.emissive;
    // Порог среза альфы (листва) из glTF/blend-источника.
    material.alpha_cutoff = mi.alpha_cutoff;
    material.forward = mi.forward;
    material.alpha_hashed = mi.alpha_hashed;
    material.texture = mi.texture.as_ref().map_or(0, |(key, _)| {
        texture_layer_of_libs(textures, textures_data, key, false)
    });
    // Карты (44b): normal/MR — data-библиотека, emissive — цветная.
    material.texture_normal = mi.texture_normal.as_ref().map_or(0, |(key, _)| {
        texture_layer_of_libs(textures, textures_data, key, true)
    });
    material.texture_mr = mi.texture_mr.as_ref().map_or(0, |(key, _)| {
        texture_layer_of_libs(textures, textures_data, key, true)
    });
    material.texture_emissive = mi.texture_emissive.as_ref().map_or(0, |(key, _)| {
        texture_layer_of_libs(textures, textures_data, key, false)
    });
    material
}

fn new_primitive_cull(mesh: &str) -> graphon_render::shader_graph::SgCull {
    use graphon_render::shader_graph::SgCull;
    // Explicit allow-list of solid primitives with tested outward triangle winding.
    // Unknown files, cloth, planes and legacy primitives must remain two-sided.
    match mesh {
        "cube" | "sphere" => SgCull::Back,
        _ => SgCull::Off,
    }
}

/// Альбедо дефолтного материала (серый, как demo-пол и примитив Blender).
const DEFAULT_MAT_ALBEDO: [f32; 3] = [0.7, 0.7, 0.7];

/// Ассет дефолтного материала примитивов: лениво создаёт
/// Default.gmat для двусторонних и DefaultClosed.gmat для проверенных закрытых
/// примитивов. Старый общий ассет не перезаписывается. 0 — записать не удалось: спавн
/// остаётся на inline-фолбэке (тот же вид).
fn default_material_asset(world: &mut World, cull: graphon_render::shader_graph::SgCull) -> u64 {
    // A project or mounted author may customize its shared default (.gsg, textures,
    // tint, passes, etc.). Preserve that exact asset/UID, even on a closed mesh.
    let shared = "materials/Default.gmat";
    if let Some(uid) = world.material_asset_uid_of(shared) {
        return uid;
    }
    if crate::gltf::resolve_asset_path(shared).is_file() {
        return world.load_material_asset(shared).unwrap_or_else(|e| {
            log::warn!("Default.gmat: загрузка: {e}");
            0
        });
    }
    let (filename, name) = if cull == graphon_render::shader_graph::SgCull::Back {
        ("DefaultClosed.gmat", "Дефолт (закрытая поверхность)")
    } else {
        ("Default.gmat", "Дефолт")
    };
    let file = std::path::Path::new(crate::asset_ids::ASSETS_ROOT)
        .join("materials")
        .join(filename);
    if !file.is_file() {
        let gm = crate::graphon_material::GraphonMaterial {
            albedo: DEFAULT_MAT_ALBEDO,
            checker: true,
            cull,
            ..crate::graphon_material::GraphonMaterial::new(name)
        };
        let body = match gm.to_gmat_string() {
            Ok(body) => body,
            Err(e) => {
                log::warn!("{filename}: сериализация: {e}");
                return 0;
            }
        };
        if std::fs::create_dir_all(file.parent().unwrap_or(std::path::Path::new(".")))
            .and_then(|_| std::fs::write(&file, body))
            .is_err()
        {
            log::warn!("{filename}: файл не записан");
            return 0;
        }
    }
    if crate::asset_ids::ensure_uid(&file, crate::asset_ids::MetaKind::Material).is_none() {
        log::warn!("{filename}: .meta не записан");
        return 0;
    }
    let rel = file
        .strip_prefix(crate::asset_ids::ASSETS_ROOT)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    // Монтирование модов может перенаправить rel на другой физический ассет
    // с другим uid. Объект обязан ссылаться на uid, зарегистрированный в World.
    if let Some(loaded_uid) = world.material_asset_uid_of(&rel) {
        return loaded_uid;
    }
    match world.load_material_asset(&rel) {
        Ok(loaded_uid) => loaded_uid,
        Err(e) => {
            log::warn!("{filename}: загрузка: {e}");
            0
        }
    }
}

/// Трансформ спавна с посадкой на поверхность: пивот ТОЧНО в точке касания
/// (без приподнятия — иначе объект «парит» над геометрией), ось +Y объекта
/// вдоль `up` (align-to-normal; горизонталь вырождается в Y-up).
/// `node` — ориентация/масштаб ноды источника (файловые меши), без позиции.
fn surface_transform(point: Vec3, up: Vec3, node: Mat4) -> Mat4 {
    Mat4::from_rotation_translation(glam::Quat::from_rotation_arc(Vec3::Y, up), point) * node
}

/// Порог «пологой» поверхности для посадки: нормаль ниже — это стена/кромка
/// (≈45°+ к горизонтали), туда align-to-normal не применяется.
const SURFACE_UP_MIN_Y: f32 = 0.7;

/// Выбор посадки по нормали попадания: пологая (n.y ≥ порога) — ось +Y
/// вдоль нормали (объект ложится на склон); крутая — Y-up: поворот к
/// нормали крутой грани ставил бы объект «картинкой» и уводил бы его
/// боком от геометрии.
fn surface_frame(point: Vec3, normal: Vec3) -> (Vec3, Vec3) {
    if normal.y >= SURFACE_UP_MIN_Y {
        (point, normal.normalize_or(Vec3::Y))
    } else {
        (point, Vec3::Y)
    }
}

#[cfg(test)]
mod tests {
    use super::surface_frame;
    use super::surface_transform;
    use crate::editor::EditorSession;
    use crate::world::World;
    use glam::vec3;

    const WIN: (f32, f32) = (1280.0, 720.0);
    const CENTER: (f32, f32) = (640.0, 360.0);

    /// Демо-мир в покое: прыгун уведён установкой времени (фикстура
    /// probe.rs). Без его снятия — только лучи мимо него.
    fn demo() -> World {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.time_s = 1.15;
        world.update(1.0 / 60.0);
        world
    }

    /// Дроп по геометрии: точка и развёрнутая к лучу нормаль с ближайшей
    /// поверхности (глиняный куб в центре кадра).
    #[test]
    fn drop_point_hits_cube_face() {
        let mut world = demo();
        // Прыгун статичен в (0, 0.85, 1.6) — стоит на линии этого луча.
        if let Some(i) = world.index_of_name(crate::scene::HOPPER_NAME) {
            world.instances.remove(i);
        }
        // Горизонтальный луч в центр куба (камера как в probe.rs).
        world.set_free_camera(vec3(0.0, 0.85, 5.0), vec3(0.0, 0.85, 0.0));
        let (p, n) = EditorSession::drop_point(&world, CENTER, WIN).expect("куб под центром кадра");
        // Куб в демо масштаба 1.6, повёрнут на 0.6 рад: луч по x=0 бьёт
        // в повёрнутую грань local +Z в мировой z ≈ 0.9693.
        assert!((p.z - 0.9693).abs() < 1e-3, "повёрнутая грань куба: {p:?}");
        assert!((p.y - 0.85).abs() < 1e-3);
        assert!(n.z > 0.8, "нормаль развёрнута к камере: {n:?}");
    }

    /// Мимо объектов — плоскость y=0 с нормалью +Y (старое поведение).
    #[test]
    fn drop_point_falls_to_ground_plane() {
        let mut world = demo();
        world.set_free_camera(vec3(4.0, 5.0, 8.0), vec3(4.0, 0.0, 2.0));
        let (p, n) = EditorSession::drop_point(&world, CENTER, WIN).expect("земля под центром");
        assert!(p.y.abs() < 1e-4, "плоскость y=0: {p:?}");
        assert!(n.y > 0.9);
    }

    /// Луч в небо: ни геометрии, ни плоскости — None (вызывающий решает
    /// фолбэк перед камерой). Камера почти вертикально вверх (строго
    /// вверх look_at'у нельзя — вырожденная матрица).
    #[test]
    fn drop_point_sky_returns_none() {
        let mut world = demo();
        world.set_free_camera(vec3(0.0, 2.5, 0.0), vec3(0.1, 30.0, 0.0));
        assert!(EditorSession::drop_point(&world, CENTER, WIN).is_none());
    }

    /// Маппинг материала источника в снимок (общий для спавна и расселения,
    /// ScatterHost сажает меш с его материалом): факторы копируются,
    /// forward/hashed-альфа сохраняются; текстур нет — слои 0, библиотеки
    /// не растут.
    #[test]
    fn pbr_cull_preserves_custom_shared_default_material_uid_and_properties() {
        use graphon_render::shader_graph::SgCull;
        let mut world = demo();
        let uid = 0xC011_ED;
        let mut shared = crate::graphon_material::GraphonMaterial::new("Custom default");
        shared.shader = Some(crate::scene::GesRef {
            uid: 901,
            path: "materials/custom.gsg".into(),
        });
        shared.texture_normal = Some(crate::scene::GesRef {
            uid: 902,
            path: "textures/custom.png".into(),
        });
        world
            .material_paths
            .retain(|_, p| p != "materials/Default.gmat");
        world
            .material_paths
            .insert(uid, "materials/Default.gmat".into());
        world.materials.insert(uid, shared.clone());
        assert_eq!(super::default_material_asset(&mut world, SgCull::Back), uid);
        assert_eq!(world.materials.get(&uid), Some(&shared));
    }

    #[test]
    fn only_audited_new_primitives_get_a_one_sided_default() {
        use graphon_render::{mesh, shader_graph::SgCull};
        for (name, mesh) in [("cube", mesh::cube()), ("sphere", mesh::sphere(32, 16))] {
            assert_eq!(super::new_primitive_cull(name), SgCull::Back);
            let mut faces = 0;
            for tri in mesh.indices.chunks_exact(3) {
                let position = |i: u32| {
                    let v = mesh.vertices[i as usize];
                    glam::Vec3::new(v[0], v[1], v[2])
                };
                let (a, b, c) = (position(tri[0]), position(tri[1]), position(tri[2]));
                let n = (b - a).cross(c - a);
                if n.length_squared() <= 1e-12 {
                    continue;
                } // sphere poles
                assert!(n.dot(a + b + c) > 0.0, "{name}: inward face {tri:?}");
                faces += 1;
            }
            assert!(faces >= 12);
        }
        for name in [
            "plane",
            "cylinder",
            "cone",
            "torus",
            "file:test.gem",
            "unknown",
        ] {
            assert_eq!(super::new_primitive_cull(name), SgCull::Off);
        }
    }

    #[test]
    fn material_snapshot_of_info_maps_source_factors() {
        let mut world = demo();
        let base_layers = world.textures.len() + world.textures_data.len();
        let mi = crate::gltf::MeshMaterialInfo {
            mesh: "t".into(),
            mesh_index: 0,
            albedo: [0.1, 0.2, 0.3],
            roughness: 0.4,
            metalness: 0.5,
            emissive: 0.6,
            transparent: false,
            alpha_cutoff: 0.35,
            has_material: true,
            texture: None,
            texture_normal: None,
            texture_mr: None,
            texture_emissive: None,
            forward: true,
            alpha_hashed: true,
            surfaces: Vec::new(),
        };
        let s = super::material_snapshot_of_info(
            std::sync::Arc::make_mut(&mut world.textures),
            std::sync::Arc::make_mut(&mut world.textures_data),
            &mi,
        );
        assert_eq!(s.albedo, vec3(0.1, 0.2, 0.3));
        assert!((s.roughness - 0.4).abs() < 1e-6);
        assert!((s.metalness - 0.5).abs() < 1e-6);
        assert!((s.emissive_intensity - 0.6).abs() < 1e-6);
        assert!((s.alpha_cutoff - 0.35).abs() < 1e-6);
        assert!(s.forward, "forward-путь сохраняется");
        assert!(s.alpha_hashed, "hashed-альфа сохраняется");
        assert_eq!(s.texture, 0, "текстур нет — слой 0");
        assert_eq!(
            world.textures.len() + world.textures_data.len(),
            base_layers,
            "библиотеки не растут без текстур"
        );
    }

    /// .gem подхватывает sibling-.gmat по имени поверхности (SpeedTree-
    /// импортёр кладёт «<имя>.gmat» рядом с мешем): поверхность с файлом
    /// получает ассет материала, без файла — None (дефолтный материал,
    /// как прежде). Новые .gmat не создаются.
    #[test]
    fn gem_sibling_gmats_picks_surface_material() {
        // Песочница с подменой CWD (ASSETS_ROOT относительный; лок общий
        // с content_browser — CWD у процесса один).
        let _guard = crate::content_browser::sg22i_material_files::CWD_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        struct Restore(std::path::PathBuf);
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = std::env::set_current_dir(&self.0);
            }
        }
        let root = std::env::temp_dir().join(format!("ge_gem_mat_{}", std::process::id()));
        let _restore = Restore(std::env::current_dir().unwrap());
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::env::set_current_dir(&root).unwrap();

        let cpu = graphon_render::mesh::CpuMesh {
            vertices: vec![[0.0; 16]; 3],
            indices: vec![0, 1, 2, 0, 2, 1],
        };
        let surfaces = vec![
            graphon_render::mesh::MeshSurface {
                name: "Grass_export_Mat".into(),
                first_index: 0,
                index_count: 3,
            },
            graphon_render::mesh::MeshSurface {
                name: "No_File_Mat".into(),
                first_index: 3,
                index_count: 3,
            },
        ];
        graphon_render::gem::write_mesh_full(
            std::path::Path::new("assets/Grass_export.gem"),
            "Grass_export",
            &cpu,
            &surfaces,
            &[],
            None,
            None,
            &[],
        )
        .unwrap();
        let gm = crate::graphon_material::GraphonMaterial::new("Grass_export_Mat");
        std::fs::write("assets/Grass_export_Mat.gmat", gm.to_gmat_string().unwrap()).unwrap();

        let grefs =
            super::gem_sibling_gmats_in(std::path::Path::new("assets"), "file:Grass_export.gem");
        assert_eq!(grefs.len(), 2, "по слоту на поверхность");
        let hit = grefs[0].as_ref().expect("sibling-.gmat подхвачен");
        assert_ne!(hit.uid, 0, ".meta выписан, uid на месте");
        assert!(
            hit.path.ends_with("Grass_export_Mat.gmat"),
            "путь ассета: {}",
            hit.path
        );
        assert!(grefs[1].is_none(), "файла рядом нет — дефолт");

        // Не-.gem и отсутствующий файл — пусто, без паники.
        assert!(
            super::gem_sibling_gmats_in(std::path::Path::new("assets"), "file:a.gltf").is_empty()
        );
        assert!(
            super::gem_sibling_gmats_in(std::path::Path::new("assets"), "file:missing.gem")
                .is_empty()
        );

        drop(_restore);
        drop(_guard);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Выключенный объект не принимает дроп: луч проходит сквозь прыгуна
    /// в куб за ним.
    #[test]
    fn drop_point_skips_disabled_instance() {
        let mut world = demo();
        let hopper = world
            .index_of_name(crate::scene::HOPPER_NAME)
            .expect("прыгун в демо-сцене");
        world.instances[hopper].enabled = false;
        // Тот же луч, что и в drop_point_hits_cube_face: первым на пути
        // был прыгун — теперь ближайший хит это повёрнутая грань куба
        // (мировой z ≈ 0.9693).
        world.set_free_camera(vec3(0.0, 0.85, 5.0), vec3(0.0, 0.85, 0.0));
        let (p, _) =
            EditorSession::drop_point(&world, CENTER, WIN).expect("куб за выключенным прыгуном");
        assert!((p.z - 0.9693).abs() < 1e-3, "грань куба, не прыгун: {p:?}");
    }

    /// Посадка на поверхность: пивот ТОЧНО в точке касания (без «парения»);
    /// на склоне — ось +Y объекта вдоль нормали; нода источника (масштаб/
    /// поворот) не искажается. Крутая грань (n.y < 0.7) — Y-up.
    #[test]
    fn surface_transform_aligns_up_to_normal() {
        use glam::{Mat4, Vec3};
        // Горизонталь: тождественный поворот, позиция = точка касания.
        let t = surface_transform(vec3(1.0, 0.0, 2.0), Vec3::Y, Mat4::IDENTITY);
        assert!(
            t.transform_point3(Vec3::ZERO)
                .abs_diff_eq(vec3(1.0, 0.0, 2.0), 1e-5),
            "пивот ровно в точке касания"
        );
        assert!(t.transform_vector3(Vec3::Y).abs_diff_eq(Vec3::Y, 1e-5));
        // Склон ~30°: up объекта = нормали, позиция не отрывается от точки.
        let n = vec3(0.0, 0.866_025_4, 0.5);
        let t = surface_transform(Vec3::ZERO, n, Mat4::IDENTITY);
        assert!(
            t.transform_vector3(Vec3::Y).abs_diff_eq(n, 1e-5),
            "up объекта вдоль нормали"
        );
        assert!(
            t.transform_point3(Vec3::ZERO).abs_diff_eq(Vec3::ZERO, 1e-5),
            "центр в точке касания — без приподнятия"
        );
        // Нода источника — правая часть произведения, масштаб не гнётся.
        let node = Mat4::from_rotation_z(0.7) * Mat4::from_scale(vec3(2.0, 3.0, 4.0));
        let t = surface_transform(Vec3::ZERO, n, node);
        assert!(
            (t.transform_vector3(Vec3::X).length() - 2.0).abs() < 1e-5,
            "масштаб ноды сохранён"
        );
        // Выбор посадки: крутая грань (нормаль ≈ 40° к вертикали) — Y-up;
        // пологая — нормаль.
        let steep = vec3(0.0, 0.6, 0.8);
        let (p, up) = surface_frame(vec3(3.0, 1.0, 0.0), steep);
        assert!(p.abs_diff_eq(vec3(3.0, 1.0, 0.0), 1e-6) && up == Vec3::Y);
        let (p, up) = surface_frame(Vec3::ZERO, n);
        assert!(p == Vec3::ZERO && up.abs_diff_eq(n, 1e-6));
    }
}

#[cfg(test)]
mod deformable_create_tests {
    use super::*;
    use crate::deformable_assets::DeformablePreset;
    #[test]
    fn create_presets_and_attachment_are_one_undo_redo_step() {
        let mut world = World::new();
        let mut session = crate::editor::test_session();
        for preset in DeformablePreset::ALL
            .into_iter()
            .filter(|p| *p != DeformablePreset::Attachment)
        {
            let undo_len = session.undo.len();
            session
                .add_deformable_preset(&mut world, (100., 100.), preset)
                .unwrap();
            let id = session.anchor_id(&world).unwrap();
            let components = world.deformable_scene[&id].clone();
            assert_eq!(session.undo.len(), undo_len + 1);
            components.validate().unwrap();
            session.undo(&mut world);
            assert!(!world.deformable_scene.contains_key(&id));
            session.redo(&mut world);
            assert_eq!(world.deformable_scene.get(&id), Some(&components));
        }
        session
            .add_deformable_preset(&mut world, (100., 100.), DeformablePreset::Cloth)
            .unwrap();
        let owner = session.anchor_id(&world).unwrap();
        let undo_len = session.undo.len();
        session
            .add_deformable_preset(&mut world, (100., 100.), DeformablePreset::Attachment)
            .unwrap();
        let attachment = world.deformable_scene[&owner].attachments[0].clone();
        assert_eq!(session.undo.len(), undo_len + 1);
        assert!(world
            .groups
            .iter()
            .any(|g| g.id == attachment.target_entity));
        session.undo(&mut world);
        assert!(world.deformable_scene[&owner].attachments.is_empty());
        assert!(!world
            .groups
            .iter()
            .any(|g| g.id == attachment.target_entity));
        session.redo(&mut world);
        assert_eq!(world.deformable_scene[&owner].attachments, [attachment]);
    }
}
