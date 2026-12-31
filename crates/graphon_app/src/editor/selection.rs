//! Выделение: рамка box-select, копипаст, дублирование,
//! удаление выбранного.
//!
//! (этап R2a: механический вынос из editor.rs без изменения логики)

use super::*;

impl EditorSession {
    /// Завершение рамки box-select (этап 25b): выделить сущности, чья
    /// экранная проекция пересекает прямоугольник. Меши — центр bounding-
    /// сферы и её экранный радиус; пустышки/камеры — точка. add (Shift) —
    /// добавить к текущему выделению, иначе заменить; якорь — сущность,
    /// ближайшая к центру рамки. Пустая рамка без Shift снимает выделение.
    pub fn finish_box_select(
        &mut self,
        world: &mut World,
        w: f32,
        h: f32,
        a: (f32, f32),
        b: (f32, f32),
        add: bool,
    ) {
        let rect = egui::Rect::from_min_max(
            egui::pos2(a.0.min(b.0), a.1.min(b.1)),
            egui::pos2(a.0.max(b.0), a.1.max(b.1)),
        );
        let center = rect.center();
        let (_, view, proj) = world.camera(w / h, FOV_DEG, NEAR, FAR);
        let vp = proj * view;
        // Правый вектор камеры (строка 0 view-матрицы) — точка «центр +
        // радиус вправо» даёт экранный радиус bounding-сферы.
        let right = view.row(0).truncate();
        // Попавшие: id + дистанция центра до центра рамки (для якоря).
        let mut hits: Vec<(u64, f32)> = Vec::new();
        let test = |pos: Vec3, radius: f32, id: u64, hits: &mut Vec<(u64, f32)>| {
            let Some(s) = to_screen(vp, w, h, pos) else {
                return;
            };
            let r_px = if radius > 0.0 {
                to_screen(vp, w, h, pos + right * radius).map_or(0.0, |e| e.distance(s))
            } else {
                0.0
            };
            let closest = egui::pos2(
                s.x.clamp(rect.min.x, rect.max.x),
                s.y.clamp(rect.min.y, rect.max.y),
            );
            if s.distance(closest) <= r_px {
                hits.push((id, s.distance(center)));
            }
        };
        for o in world.instances.iter().filter(|o| !o.nav_source) {
            let asset = world.meshes.asset(o.instance.mesh);
            let r = asset.bounds_radius * crate::probe::max_column_norm(o.instance.transform);
            let p = o
                .instance
                .transform
                .transform_point3(Vec3::from(asset.bounds_center));
            test(p, r, o.id, &mut hits);
        }
        for g in &world.groups {
            test(g.transform.w_axis.truncate(), 0.0, g.id, &mut hits);
        }
        for c in &world.cameras {
            test(c.transform.w_axis.truncate(), 0.0, c.id, &mut hits);
        }
        // Листья иерархии (40e): рамка ловит по проекции композит-центра.
        for l in &world.lights {
            test(l.transform.w_axis.truncate(), 0.0, l.id, &mut hits);
        }
        for e in &world.emitters {
            test(e.transform.w_axis.truncate(), 0.0, e.id, &mut hits);
        }
        for pr in &world.particles {
            test(pr.transform.w_axis.truncate(), 0.0, pr.id, &mut hits);
        }
        for d in &world.decals {
            test(d.snapshot.model.w_axis.truncate(), 0.0, d.id, &mut hits);
        }
        // Видимость (глаз/изоляция) и замок: невидимые и заблокированные
        // рамкой не ловятся (как в Unity).
        hits.retain(|(id, _)| world.visible_in_editor(*id) && !self.locked.contains(id));
        hits.sort_by(|x, y| x.1.partial_cmp(&y.1).unwrap_or(std::cmp::Ordering::Equal));
        if add {
            let anchor = self.anchor_id(world);
            for (id, _) in &hits {
                if Some(*id) != anchor && !self.extra_selected.contains(id) {
                    self.extra_selected.push(*id);
                }
            }
            if !hits.is_empty() && anchor.is_none() {
                self.set_anchor_by_id(world, hits[0].0);
            }
            return;
        }
        self.selected = None;
        self.selected_group = None;
        self.selected_camera = None;
        self.extra_selected.clear();
        let mut it = hits.iter();
        if let Some((first, _)) = it.next() {
            self.set_anchor_by_id(world, *first);
        }
        for (id, _) in it {
            self.extra_selected.push(*id);
        }
        log::info!("рамка: {} сущностей в выделении", hits.len());
    }
}

impl EditorSession {
    /// Дублирование выделенного: копия со сдвигом +0.6 по XZ и «(копия)».
    /// Замкнутый якорь не дублируется (как удаление).
    pub fn duplicate_selected(&mut self, world: &mut World) {
        if self.anchor_locked(world) {
            self.add_toast(
                crate::toast::Kind::Warn,
                "Сущность заблокирована — снимите замок в «Иерархии»",
            );
            return;
        }
        // Пустышка: копия узла БЕЗ детей, в корень, со сдвигом (как у
        // объектов); трансформ из мировой матрицы.
        if let Some(gi) = self.selected_group.filter(|i| *i < world.groups.len()) {
            let g = &world.groups[gi];
            let (pos, rot, scale) = decompose_trs(g.transform);
            let local = trs(pos + Vec3::new(0.6, 0.0, 0.6), rot, scale);
            let node = GroupNode {
                tags: Vec::new(),
                id: crate::scene::new_scene_id(),
                name: g.name.clone(),
                parent: None,
                local,
                transform: local,
                prev_transform: local,
                // Копия анимированной пустышки несёт свой скрипт.
                behavior_graph: g.behavior_graph.clone(),
                script_params: g.script_params.clone(),
                canvas: None,
                spline: g.spline.clone(),
                reflection_plane: g.reflection_plane.clone(),
            };
            let new_idx = world.groups.len();
            world.groups.push(node.clone());
            world.recompute_hierarchy();
            world.touch();
            self.push(Command::GroupAdd { idx: new_idx, node });
            self.select_entity_slot(world, EntitySlot::Group(new_idx));
            return;
        }
        // Свет (39): копия — корень, локальная поза со сдвигом.
        if let Some(li) = self.selected_light.filter(|i| *i < world.lights.len()) {
            let l = &world.lights[li];
            let (pos, rot, _) = decompose_trs(l.transform);
            let local = trs(pos + Vec3::new(0.6, 0.0, 0.6), rot, Vec3::ONE);
            let mut node = l.clone();
            node.id = crate::scene::new_scene_id();
            node.name = format!("{} (копия)", l.name);
            node.parent = None;
            node.local = local;
            node.transform = local;
            let new_idx = world.lights.len();
            world.lights.push(node.clone());
            world.recompute_hierarchy();
            world.touch();
            self.push(Command::LightAdd {
                idx: new_idx,
                light: node,
            });
            self.select_entity_slot(world, EntitySlot::Light(new_idx));
            return;
        }
        // Эмиттер звука (39).
        if let Some(ei) = self.selected_emitter.filter(|i| *i < world.emitters.len()) {
            let e = &world.emitters[ei];
            let (pos, rot, _) = decompose_trs(e.transform);
            let local = trs(pos + Vec3::new(0.6, 0.0, 0.6), rot, Vec3::ONE);
            let mut node = e.clone();
            node.id = crate::scene::new_scene_id();
            node.name = format!("{} (копия)", e.name);
            node.parent = None;
            node.local = local;
            node.transform = local;
            let new_idx = world.emitters.len();
            world.emitters.push(node.clone());
            world.recompute_hierarchy();
            world.touch();
            self.push(Command::EmitterAdd {
                idx: new_idx,
                emitter: node,
            });
            self.select_entity_slot(world, EntitySlot::Emitter(new_idx));
            return;
        }
        // Партикл-система (39).
        if let Some(pi) = self
            .selected_particles
            .filter(|i| *i < world.particles.len())
        {
            let p = &world.particles[pi];
            let (pos, rot, _) = decompose_trs(p.transform);
            let local = trs(pos + Vec3::new(0.6, 0.0, 0.6), rot, Vec3::ONE);
            let mut node = p.clone();
            node.id = crate::scene::new_scene_id();
            node.name = format!("{} (копия)", p.name);
            node.parent = None;
            node.local = local;
            node.transform = local;
            let new_idx = world.particles.len();
            world.particles.push(node.clone());
            world.recompute_hierarchy();
            world.touch();
            self.push(Command::ParticlesAdd {
                idx: new_idx,
                node: node.clone(),
            });
            self.select_entity_slot(world, EntitySlot::Particles(new_idx));
            return;
        }
        // Декаль (39).
        if let Some(di) = self.selected_decal.filter(|i| *i < world.decals.len()) {
            let d = &world.decals[di];
            let (pos, rot, sc) = decompose_trs(d.snapshot.model);
            let local = trs(pos + Vec3::new(0.6, 0.0, 0.6), rot, sc);
            let mut node = d.clone();
            node.id = crate::scene::new_scene_id();
            node.parent = None;
            node.local = local;
            node.snapshot.model = local;
            node.snapshot.inv_model = local.inverse();
            let new_idx = world.decals.len();
            world.decals.push(node.clone());
            world.recompute_hierarchy();
            world.touch();
            self.push(Command::DecalAdd { idx: new_idx, node });
            self.select_entity_slot(world, EntitySlot::Decal(new_idx));
            return;
        }
        // Камера (этап 21): копия со сдвигом и своим id.
        if let Some(ci) = self.selected_camera.filter(|i| *i < world.cameras.len()) {
            let c = &world.cameras[ci];
            let (pos, rot, _) = decompose_trs(c.transform);
            let mut node = c.clone();
            node.id = crate::scene::new_scene_id();
            node.name = format!("{} (копия)", c.name);
            // Копия всегда в корень (как у прочих пулов): parent сбрасывается,
            // local запекает сдвинутый мир — иначе следующий recompute
            // вернул бы камеру в исходную позицию.
            node.parent = None;
            node.local = trs(pos + Vec3::new(0.6, 0.0, 0.6), rot, Vec3::ONE);
            node.transform = node.local;
            let new_idx = world.cameras.len();
            world.cameras.push(node.clone());
            world.touch();
            self.push(Command::CameraAdd { idx: new_idx, node });
            self.select_entity_slot(world, EntitySlot::Camera(new_idx));
            return;
        }
        // Пост-вольюм: копия зоны со сдвигом, оверрайды переносятся.
        if let Some(vi) = self
            .selected_post_volume
            .filter(|i| *i < world.post_volumes.len())
        {
            let v = &world.post_volumes[vi];
            let (pos, rot, scale) = decompose_trs(v.transform);
            let local = trs(pos + Vec3::new(0.6, 0.0, 0.6), rot, scale);
            let mut node = v.clone();
            node.id = crate::scene::new_scene_id();
            node.name = format!("{} (копия)", v.name);
            node.parent = None;
            node.local = local;
            node.transform = local;
            let new_idx = world.post_volumes.len();
            world.post_volumes.push(node.clone());
            world.recompute_hierarchy();
            world.touch();
            self.push(Command::PostVolumeAdd { idx: new_idx, node });
            self.select_entity_slot(world, EntitySlot::PostVolume(new_idx));
            return;
        }
        // Туманный объём: копия сферы со сдвигом.
        if let Some(vi) = self
            .selected_fog_volume
            .filter(|i| *i < world.fog_volume_nodes.len())
        {
            let v = &world.fog_volume_nodes[vi];
            let (pos, rot, _) = decompose_trs(v.transform);
            let local = trs(pos + Vec3::new(0.6, 0.0, 0.6), rot, Vec3::ONE);
            let mut node = v.clone();
            node.id = crate::scene::new_scene_id();
            node.name = format!("{} (копия)", v.name);
            node.parent = None;
            node.local = local;
            node.transform = local;
            let new_idx = world.fog_volume_nodes.len();
            world.fog_volume_nodes.push(node.clone());
            world.recompute_hierarchy();
            world.touch();
            self.push(Command::FogVolumeAdd { idx: new_idx, node });
            self.select_entity_slot(world, EntitySlot::FogVolume(new_idx));
            return;
        }
        // Reflection-проба: копия сферы со сдвигом (как туманный объём).
        if let Some(vi) = self
            .selected_reflection_probe
            .filter(|i| *i < world.reflection_probe_nodes.len())
        {
            let v = &world.reflection_probe_nodes[vi];
            let (pos, rot, _) = decompose_trs(v.transform);
            let local = trs(pos + Vec3::new(0.6, 0.0, 0.6), rot, Vec3::ONE);
            let mut node = v.clone();
            node.id = crate::scene::new_scene_id();
            node.name = format!("{} (копия)", v.name);
            node.parent = None;
            node.local = local;
            node.transform = local;
            let new_idx = world.reflection_probe_nodes.len();
            world.reflection_probe_nodes.push(node.clone());
            world.recompute_hierarchy();
            world.touch();
            self.push(Command::ReflectionProbeAdd { idx: new_idx, node });
            self.select_entity_slot(world, EntitySlot::ReflectionProbe(new_idx));
            return;
        }
        let Some(idx) = self.selected.filter(|i| *i < world.instances.len()) else {
            log::info!("дублировать нечего — нет выделения");
            return;
        };
        // Сущность префаб-инстанса не дублируется — копия инстанса это
        // спавн того же префаба (Content Browser).
        if world.link_of(world.instances[idx].id).is_some() {
            log::info!(
                "сущность префаб-инстанса не дублируется — спавньте префаб из Content Browser"
            );
            return;
        }
        let mut obj = world.instances[idx].clone();
        obj.name = format!("{} (копия)", obj.name);
        // Копия получает СВОЙ стабильный id: два объекта с одним id
        // сломали бы иерархию (родитель по id ведёт в первого).
        obj.id = crate::scene::new_scene_id();
        // Копия — корень иерархии: с тем же родителем она бы прыгала в его
        // локальную систему (снимок local относится к старому родителю).
        obj.parent = None;
        let (pos, rot, scale) = decompose_trs(obj.instance.transform);
        let transform = trs(pos + Vec3::new(0.6, 0.0, 0.6), rot, scale);
        obj.local = transform;
        obj.instance.transform = transform;
        obj.instance.prev_transform = transform;
        let new_idx = idx + 1;
        world.instances.insert(new_idx, obj.clone());
        world.note_instance_inserted(new_idx);
        world.duplicate_animator(idx, new_idx);
        self.push(Command::Add { idx: new_idx, obj });
        self.select_entity_slot(world, EntitySlot::Object(new_idx));
        world.touch();
        log::info!(
            "дублирован [{}] → [{}] «{}»",
            idx,
            new_idx,
            world.instances[new_idx].name
        );
    }

    /// Копировать выделенные сущности (этап 24e, Ctrl+C; 25a — любые
    /// типы): авторские записи в буфер сессии. Префаб-сущности-объекты
    /// пропускаются — копия инстанса это спавн префаба.
    pub fn copy_selected(&mut self, world: &mut World) {
        let mut buf = Vec::new();
        let mut audio_ids = std::collections::BTreeSet::new();
        for slot in self.selected_entity_slots(world) {
            match slot {
                EntitySlot::Object(i) => {
                    if world.link_of(world.instances[i].id).is_some() {
                        continue;
                    }
                    if let Some(obj) = crate::scene::author_object(world, i) {
                        audio_ids.extend(world.emitters.iter().filter(|e| e.parent == Some(obj.id)).map(|e|e.id));
                        buf.push(CopiedEntity::Object(obj));
                    }
                }
                EntitySlot::Emitter(i) => { if let Some(e)=world.emitters.get(i){ audio_ids.insert(e.id); } }
                EntitySlot::Group(i) => {
                    if let Some(g) = crate::scene::author_group(world, i) {
                        buf.push(CopiedEntity::Group(g));
                    }
                }
                EntitySlot::Camera(i) => {
                    if let Some(c) = world.cameras.get(i) {
                        buf.push(CopiedEntity::Camera(crate::scene::author_camera(c)));
                    }
                }
                EntitySlot::PostVolume(i) => {
                    if let Some(v) = crate::scene::author_post_volume(world, i) {
                        buf.push(CopiedEntity::PostVolume(v));
                    }
                }
                EntitySlot::FogVolume(i) => {
                    if let Some(v) = crate::scene::author_fog_volume(world, i) {
                        buf.push(CopiedEntity::FogVolume(v));
                    }
                }
                EntitySlot::ReflectionProbe(i) => {
                    if let Some(v) = crate::scene::author_reflection_probe(world, i) {
                        buf.push(CopiedEntity::ReflectionProbe(v));
                    }
                }
                _ => {}
            }
        }
        buf.extend(world.emitters.iter().filter(|e|audio_ids.contains(&e.id)).cloned().map(CopiedEntity::Audio));
        if buf.is_empty() {
            log::info!("копировать нечего — нет выделенных сущностей");
            return;
        }
        self.copied = buf;
        log::info!("скопировано сущностей: {}", self.copied.len());
    }

    /// Вставить из буфера (этап 24e, Ctrl+V; 25a — любые типы): новые id,
    /// имя «(копия)», в корень со сдвигом; одна undo-команда Batch.
    /// Выделение — на последней вставленной.
    pub fn paste_clipboard(&mut self, world: &mut World) {
        if self.copied.is_empty() {
            log::info!("буфер копипаста пуст");
            return;
        }
        self.gizmo_drag = None;
        let mut cmds = Vec::new();
        let mut last_slot: Option<EntitySlot> = None;
        // Allocate the complete selection before rewriting references, including forward references.
        let ids: std::collections::HashMap<u64,u64> = self.copied.iter().map(|src| {
            let from=match src { CopiedEntity::Object(n)=>n.id, CopiedEntity::Group(n)=>n.id, CopiedEntity::Audio(n)=>n.id,
                CopiedEntity::Camera(n)=>n.id, CopiedEntity::PostVolume(n)=>n.id, CopiedEntity::FogVolume(n)=>n.id,
                CopiedEntity::ReflectionProbe(n)=>n.id };
            (from,crate::scene::new_scene_id())
        }).collect();
        for src in &self.copied {
            match src {
                CopiedEntity::Object(obj) => {
                    let mut obj = obj.clone();
                    obj.id = ids[&obj.id];
                    crate::scene::remap_script_params(&mut obj.script_params,&ids);
                    obj.gameplay=crate::scene::remap_gameplay_entities(&obj.gameplay,&ids);
                    let graphs = obj.behavior_graph.iter().map(|path|world.resolve_component_graph(path)).collect();
                    obj.name = format!("{} (копия)", obj.name);
                    obj.parent = None;
                    let transform = trs(
                        vec3(obj.pos[0] + 0.6, obj.pos[1], obj.pos[2] + 0.6),
                        vec3(obj.rot_x, obj.rot_y, obj.rot_z),
                        vec3(obj.scale[0], obj.scale[1], obj.scale[2]),
                    );
                    let idx = world.instances.len();
                    world.instances.push(WorldObject {
                        component_metadata: obj.component_metadata.clone(),
                        gameplay: obj.gameplay.clone(),
                        nav_source: obj.nav_source,
                        sound_surfaces: obj.sound_surfaces.clone(),
                        footsteps: obj.footsteps.clone(),
                        interactable: obj.interactable.clone(),
                        grass: None,
                        scatter: None,
                        id: obj.id,
                        name: obj.name.clone(),
                        parent: None,
                        ragdoll: obj.ragdoll,
                        tags: Vec::new(),
                        layer: 0,
                        local: transform,
                        physics: obj.physics.map(crate::scene::physics_to_body),
                        behavior_graph: graphs,
                        script_params: obj.script_params.clone(),
                        enabled: obj.enabled,
                        instance: MeshInstance {
                            lod_override: None,
                            sg_params: BTreeMap::new(),
                            material_params: BTreeMap::new(),
                            material_asset: 0,
                            mesh: crate::scene::resolve_mesh(&world.meshes, &obj.mesh),
                            transform,
                            prev_transform: transform,
                            material: obj
                                .material
                                .to_material(&world.textures, &world.textures_data),
                            transparent: obj.transparent,
                            cast_shadows: obj.cast_shadows,
                            // Поверхности (41b): те же снимки, что даёт
                            // загрузка сцены (to_instances); uid шейдеров 0 —
                            // как у загрузки до прохода резолва.
                            surface_mats: obj
                                .surfaces
                                .iter()
                                .map(|s| {
                                    (
                                        s.index,
                                        crate::world::SurfaceMat {
                                            material: s
                                                .material
                                                .to_material(&world.textures, &world.textures_data),
                                            sg_params: s.material.sg_params.clone(),
                                            material_asset: 0,
                                            material_params: s.material.params.clone(),
                                            transparent: false,
                                        },
                                    )
                                })
                                .collect(),
                            surface_params: obj
                                .surfaces
                                .iter()
                                .filter(|s| !s.params.is_empty())
                                .map(|s| (s.index, s.params.clone()))
                                .collect(),
                            morph_weights: Vec::new(),
                            reflection_probes: Default::default(),
                            reflection_probe_anchor: 0,
                        },

                        canvas: None,
                    });
                    world.note_instance_inserted(idx);
                    world.apply_object_start_animation(idx, &obj);
                    if let Some(reference) = &obj.animation_nla {
                        if let Err(error) = world.play_nla(idx, &reference.path) {
                            log::warn!("pasted NLA: {error}");
                        }
                    }
                    if let Some(reference) = &obj.animation_machine {
                        if let Err(error) = world.set_machine(idx, &reference.path) {
                            log::warn!("pasted machine: {error}");
                        }
                    }
                    if let Some(reference) = &obj.skeleton {
                        if let Err(error) = world.assign_skeleton(idx, &reference.path) {
                            log::warn!("pasted skeleton: {error}");
                        }
                    }
                    cmds.push(Command::Add {
                        idx,
                        obj: world.instances[idx].clone(),
                    });
                    last_slot = Some(EntitySlot::Object(idx));
                }
                CopiedEntity::Audio(source) => {
                    let mut node=source.clone();
                    node.id=ids[&source.id];
                    node.parent=source.parent.and_then(|owner|ids.get(&owner).copied());
                    if node.parent.is_none(){
                        node.local = Mat4::from_translation(vec3(0.6,0.,0.6)) * source.transform;
                        node.transform = node.local;
                    }
                    let idx=world.emitters.len();
                    world.emitters.push(node.clone());
                    cmds.push(Command::EmitterAdd {idx,emitter:node});
                    if last_slot.is_none(){last_slot=Some(EntitySlot::Emitter(idx));}
                }
                CopiedEntity::Group(g) => {
                    let local = trs(
                        vec3(g.pos[0] + 0.6, g.pos[1], g.pos[2] + 0.6),
                        vec3(g.rot_x, g.rot_y, g.rot_z),
                        vec3(g.scale[0], g.scale[1], g.scale[2]),
                    );
                    // Скрипты копии — те же .geb (uid по rel-пути ассета).
                    let uids: Vec<u64> = g
                        .behavior_graph
                        .iter()
                        .filter_map(|p| world.load_behavior_graph(p).ok())
                        .collect();
                    let node = GroupNode {
                        tags: Vec::new(),
                        id: ids[&g.id],
                        name: format!("{} (копия)", g.name),
                        parent: None,
                        local,
                        transform: local,
                        prev_transform: local,
                        behavior_graph: uids,
                        script_params: { let mut p=g.script_params.clone(); crate::scene::remap_script_params(&mut p,&ids);p },
                        canvas: None,
                        spline: g.spline.clone(),
                        reflection_plane: g.reflection_plane.clone(),
                    };
                    let idx = world.groups.len();
                    world.groups.push(node.clone());
                    cmds.push(Command::GroupAdd { idx, node });
                    last_slot = Some(EntitySlot::Group(idx));
                }
                CopiedEntity::Camera(c) => {
                    let pose = trs(
                        vec3(c.pos[0] + 0.6, c.pos[1], c.pos[2] + 0.6),
                        vec3(c.rot_x, c.rot_y, c.rot_z),
                        Vec3::ONE,
                    );
                    let node = CameraNode {
                        tags: Vec::new(),
                        id: ids[&c.id],
                        name: format!("{} (копия)", c.name),
                        // Копия — корневая (как у объектов).
                        parent: None,
                        local: pose,
                        transform: pose,
                        fov: c.fov,
                        near: c.near,
                        far: c.far,
                        fly: c.fly,
                        speed: c.speed,
                        sensitivity: c.sensitivity,
                        projection: c.projection,
                        post_stack: c.post_stack.clone(),
                        ortho_size: c.ortho_size,
                        active: false,
                        behavior_graph: Vec::new(),
                        script_params: BTreeMap::new(),
                        canvas: None,
                    };
                    world.preload_camera_post_stack(&node.post_stack);
                    let idx = world.cameras.len();
                    world.cameras.push(node.clone());
                    cmds.push(Command::CameraAdd { idx, node });
                    last_slot = Some(EntitySlot::Camera(idx));
                }
                CopiedEntity::PostVolume(v) => {
                    let local = trs(
                        vec3(v.pos[0] + 0.6, v.pos[1], v.pos[2] + 0.6),
                        vec3(v.rot_x, v.rot_y, v.rot_z),
                        vec3(v.scale[0], v.scale[1], v.scale[2]),
                    );
                    let mut node = crate::world::PostVolumeNode {
                        id: ids[&v.id],
                        name: format!("{} (копия)", v.name),
                        ..Default::default()
                    };
                    node.local = local;
                    node.transform = local;
                    node.unbound = v.unbound;
                    node.priority = v.priority;
                    node.blend_radius = v.blend_radius;
                    node.blend_weight = v.blend_weight;
                    node.overrides = v.settings.clone();
                    node.shape = v.shape;
                    node.profile = v.profile.clone();
                    let idx = world.post_volumes.len();
                    world.preload_camera_post_stack(&node.profile.resources.post_stack);
                    world.post_volumes.push(node.clone());
                    world.sync_local_post_inputs();
                    cmds.push(Command::PostVolumeAdd { idx, node });
                    last_slot = Some(EntitySlot::PostVolume(idx));
                }
                CopiedEntity::FogVolume(v) => {
                    let local = trs(
                        vec3(v.pos[0] + 0.6, v.pos[1], v.pos[2] + 0.6),
                        vec3(v.rot_x, v.rot_y, v.rot_z),
                        Vec3::from_array(v.scale),
                    );
                    let mut node = crate::world::FogVolumeNode {
                        id: ids[&v.id],
                        name: format!("{} (копия)", v.name),
                        ..Default::default()
                    };
                    node.local = local;
                    node.transform = local;
                    node.radius = v.radius;
                    node.tint = v.tint;
                    node.density = v.density;
                    node.medium = v.medium.clone();
                    node.tags = v.tags.clone();
                    node.shape = if v.shape == "box" {
                        graphon_render::snapshot::VolumeShape::Box
                    } else {
                        graphon_render::snapshot::VolumeShape::Sphere
                    };
                    node.half_extents = Vec3::from_array(v.box_half_extents);
                    node.shader_rel = v.shader.clone();
                    node.shader = v
                        .shader
                        .as_deref()
                        .and_then(|rel| world.load_shader_graph(rel).ok())
                        .filter(|&uid| {
                            world.shader_kind_of(uid) == Some(graphon_render::SgKind::Volume)
                        })
                        .unwrap_or(0);
                    node.texture = v.texture.clone();
                    node.atlas = v.atlas;
                    node.steps = v.steps;
                    node.shadow_steps = v.shadow_steps;
                    node.shadow_distance = v.shadow_distance;
                    // Reuse an already loaded immutable field; its input marker will still
                    // become stale for the shifted copy.
                    if node.medium.bake.baked_uid != 0 {
                        node.field = world
                            .fog_volume_nodes
                            .iter()
                            .filter_map(|v| v.field.as_ref())
                            .find(|f| f.uid == node.medium.bake.baked_uid)
                            .cloned();
                    }
                    let idx = world.fog_volume_nodes.len();
                    world.fog_volume_nodes.push(node.clone());
                    cmds.push(Command::FogVolumeAdd { idx, node });
                    last_slot = Some(EntitySlot::FogVolume(idx));
                }
                CopiedEntity::ReflectionProbe(v) => {
                    let local = trs(
                        vec3(v.pos[0] + 0.6, v.pos[1], v.pos[2] + 0.6),
                        vec3(v.rot_x, v.rot_y, v.rot_z),
                        Vec3::ONE,
                    );
                    let mut node = crate::world::ReflectionProbeNode {
                        id: ids[&v.id],
                        name: format!("{} (копия)", v.name),
                        ..Default::default()
                    };
                    node.local = local;
                    node.transform = local;
                    node.radius = v.radius;
                    node.blend_distance = v.blend_distance;
                    node.intensity = v.intensity;
                    let idx = world.reflection_probe_nodes.len();
                    world.reflection_probe_nodes.push(node.clone());
                    cmds.push(Command::ReflectionProbeAdd { idx, node });
                    last_slot = Some(EntitySlot::ReflectionProbe(idx));
                }
            }
        }
        // Якорь — последняя вставленная сущность (этап 26: любые типы).
        if let Some(slot) = last_slot {
            self.select_entity_slot(world, slot);
        }
        self.extra_selected.clear();
        world.recompute_hierarchy();
        // Материализация поверхностей (41b): вставленные объекты из старых
        // копий без слотов SurfaceMat добирают их из материала объекта.
        world.materialize_surface_materials();
        world.touch();
        self.push(Command::Batch { cmds });
        log::info!("вставлено сущностей: {}", self.copied.len());
    }

    /// Удаление выделенного. Жест драга гизмо ссылается на индекс — сброс.
    /// Дети удаляемого отвязываются с ЗАПЕКАНИЕМ мирового трансформа
    /// (local = текущий мир) — не прыгают. Нюанс undo: сама отвязка детей
    /// в историю не пишется (чередование Edit+Delete ломало бы LIFO-индексы)
    /// — undo вернёт родителя, дети останутся корнями.
    pub fn delete_selected(&mut self, world: &mut World) {
        // Замкнутый якорь (в одиночном пути) — отказ с подсказкой.
        if self.anchor_locked(world) {
            self.add_toast(
                crate::toast::Kind::Warn,
                "Сущность заблокирована — снимите замок в «Иерархии»",
            );
            return;
        }
        // Мультиселект (этап 24e/25a): есть доп. выделение — удалить ВСЕ
        // выделенные сущности (объекты, пустышки, камеры) одной командой
        // Batch. Внутри каждого пула — по убыванию индексов (удаление
        // старших не двигает младшие, LIFO-undo вставляет по возрастанию);
        // пулы независимы, порядок между ними на undo не влияет.
        if !self.extra_selected.is_empty() {
            self.gizmo_drag = None;
            // Замкнутые сущности выделения пропускаются (могли быть
            // замкнуты уже после выделения).
            let slots: Vec<EntitySlot> = self
                .selected_entity_slots(world)
                .into_iter()
                .filter(|s| !self.is_locked_slot(world, *s))
                .collect();
            if slots.is_empty() {
                self.add_toast(
                    crate::toast::Kind::Warn,
                    "Всё выделение заблокировано — снимите замок в «Иерархии»",
                );
                return;
            }
            // Snapshot owner IDs before any removal can shift the pool slots.
            // A linked selection always means the entire instance, just as
            // Delete on a single linked mesh does. Remove each owner only once.
            let mut owners = std::collections::BTreeSet::new();
            let slots: Vec<_> = slots.into_iter().filter(|slot| {
                let link = world.get_entity(*slot).and_then(|v| world.link_of(v.id()));
                if let Some(link) = link {
                    owners.insert(link.instance_id);
                }
                link.is_none()
            }).collect();
            let mut cmds = Vec::new();
            let pool =
                |slots: &[EntitySlot], kind: fn(&EntitySlot) -> Option<usize>| -> Vec<usize> {
                    let mut v: Vec<usize> = slots.iter().filter_map(kind).collect();
                    v.sort_unstable();
                    v
                };
            fn obj_of(s: &EntitySlot) -> Option<usize> {
                match *s {
                    EntitySlot::Object(i) => Some(i),
                    _ => None,
                }
            }
            fn grp_of(s: &EntitySlot) -> Option<usize> {
                match *s {
                    EntitySlot::Group(i) => Some(i),
                    _ => None,
                }
            }
            fn cam_of(s: &EntitySlot) -> Option<usize> {
                match *s {
                    EntitySlot::Camera(i) => Some(i),
                    _ => None,
                }
            }

            fn light_of(s: &EntitySlot) -> Option<usize> {
                match *s {
                    EntitySlot::Light(i) => Some(i),
                    _ => None,
                }
            }
            fn emitter_of(s: &EntitySlot) -> Option<usize> {
                match *s {
                    EntitySlot::Emitter(i) => Some(i),
                    _ => None,
                }
            }
            fn particles_of(s: &EntitySlot) -> Option<usize> {
                match *s {
                    EntitySlot::Particles(i) => Some(i),
                    _ => None,
                }
            }
            fn decal_of(s: &EntitySlot) -> Option<usize> {
                match *s {
                    EntitySlot::Decal(i) => Some(i),
                    _ => None,
                }
            }
            fn volume_of(s: &EntitySlot) -> Option<usize> {
                match *s {
                    EntitySlot::PostVolume(i) => Some(i),
                    _ => None,
                }
            }
            fn fogvol_of(s: &EntitySlot) -> Option<usize> {
                match *s {
                    EntitySlot::FogVolume(i) => Some(i),
                    _ => None,
                }
            }
            fn reflprobe_of(s: &EntitySlot) -> Option<usize> {
                match *s {
                    EntitySlot::ReflectionProbe(i) => Some(i),
                    _ => None,
                }
            }
            // Объекты: дети (любого типа, v2) отвязываются с запеканием
            // мирового трансформа — не прыгают.
            for i in pool(&slots, obj_of).into_iter().rev() {
                let id = world.instances[i].id;
                // Дети любого типа отвязываются с запеканием мира (v2).
                world.detach_children_of(id);
                let obj = world.instances.remove(i);
                world.note_instance_removed(i, obj.id);
                cmds.push(Command::Delete { idx: i, obj });
            }
            // Пустышки: те же правила отвязки детей.
            for gi in pool(&slots, grp_of).into_iter().rev() {
                let gid = world.groups[gi].id;
                world.detach_children_of(gid);
                let node = world.groups.remove(gi);
                cmds.push(Command::GroupDelete { idx: gi, node });
            }
            // Камеры и листья (39): дети (v2 — могут быть) отвязываются
            // с запеканием мира.
            for ci in pool(&slots, cam_of).into_iter().rev() {
                world.detach_children_of(world.cameras[ci].id);
                let node = world.cameras.remove(ci);
                cmds.push(Command::CameraDelete { idx: ci, node });
            }
            for li in pool(&slots, light_of).into_iter().rev() {
                world.detach_children_of(world.lights[li].id);
                let node = world.lights.remove(li);
                cmds.push(Command::LightDelete {
                    idx: li,
                    light: node,
                });
            }
            for ei in pool(&slots, emitter_of).into_iter().rev() {
                world.detach_children_of(world.emitters[ei].id);
                let node = world.emitters.remove(ei);
                cmds.push(Command::EmitterDelete {
                    idx: ei,
                    emitter: node,
                });
            }
            for pi in pool(&slots, particles_of).into_iter().rev() {
                world.detach_children_of(world.particles[pi].id);
                let node = world.particles.remove(pi);
                cmds.push(Command::ParticlesDelete { idx: pi, node });
            }
            for di in pool(&slots, decal_of).into_iter().rev() {
                world.detach_children_of(world.decals[di].id);
                let node = world.decals.remove(di);
                cmds.push(Command::DecalDelete { idx: di, node });
            }
            for vi in pool(&slots, volume_of).into_iter().rev() {
                world.detach_children_of(world.post_volumes[vi].id);
                let node = world.post_volumes.remove(vi);
                world.sync_local_post_inputs();
                cmds.push(Command::PostVolumeDelete { idx: vi, node });
            }
            for vi in pool(&slots, fogvol_of).into_iter().rev() {
                world.detach_children_of(world.fog_volume_nodes[vi].id);
                let node = world.fog_volume_nodes.remove(vi);
                cmds.push(Command::FogVolumeDelete { idx: vi, node });
            }
            for vi in pool(&slots, reflprobe_of).into_iter().rev() {
                world.detach_children_of(world.reflection_probe_nodes[vi].id);
                let node = world.reflection_probe_nodes.remove(vi);
                cmds.push(Command::ReflectionProbeDelete { idx: vi, node });
            }
            for owner in owners {
                if let Some(index) = world.instance_index(owner) {
                    if let Some(cmd) = self.take_prefab_delete(world, index) {
                        cmds.push(cmd);
                    }
                }
            }
            if cmds.is_empty() {
                return;
            }
            self.clear_entity_selection();
            self.extra_selected.clear();
            let count = cmds.len();
            self.push(Command::Batch { cmds });
            world.recompute_hierarchy();
            world.touch();
            log::info!("удалено сущностей: {count} (мультиселект)");
            return;
        }

        if let Some(link) = self.anchor_id(world).and_then(|id| world.link_of(id)) {
            if let Some(index) = world.instance_index(link.instance_id) {
                self.delete_instance(world, index);
            }
            return;
        }

        // Камера (этап 21): дети (v2 — могут быть) отвязываются с запеканием мира.
        if let Some(ci) = self.selected_camera.filter(|i| *i < world.cameras.len()) {
            let Some(node) = world.cameras.get(ci).cloned() else {
                return;
            };
            let name = node.name.clone();
            world.detach_children_of(node.id);
            world.cameras.remove(ci);
            world.touch();
            self.push(Command::CameraDelete { idx: ci, node });
            self.selected_camera = None;
            self.gizmo_drag = None;
            log::info!("камера «{name}» удалена");
            return;
        }
        // Листья (39): дети (v2 — могут быть) отвязываются с запеканием мира.
        if let Some(li) = self.selected_light.filter(|i| *i < world.lights.len()) {
            let Some(node) = world.lights.get(li).cloned() else {
                return;
            };
            let name = node.name.clone();
            world.detach_children_of(node.id);
            world.lights.remove(li);
            world.touch();
            self.push(Command::LightDelete {
                idx: li,
                light: node,
            });
            self.selected_light = None;
            self.gizmo_drag = None;
            log::info!("огонь «{name}» удалён");
            return;
        }
        if let Some(ei) = self.selected_emitter.filter(|i| *i < world.emitters.len()) {
            let Some(node) = world.emitters.get(ei).cloned() else {
                return;
            };
            let name = node.name.clone();
            world.detach_children_of(node.id);
            world.emitters.remove(ei);
            world.touch();
            self.push(Command::EmitterDelete {
                idx: ei,
                emitter: node,
            });
            self.selected_emitter = None;
            self.gizmo_drag = None;
            log::info!("эмиттер «{name}» удалён");
            return;
        }
        if let Some(pi) = self
            .selected_particles
            .filter(|i| *i < world.particles.len())
        {
            let Some(node) = world.particles.get(pi).cloned() else {
                return;
            };
            let name = node.name.clone();
            world.detach_children_of(node.id);
            world.particles.remove(pi);
            world.touch();
            self.push(Command::ParticlesDelete { idx: pi, node });
            self.selected_particles = None;
            self.gizmo_drag = None;
            log::info!("партикл-система «{name}» удалена");
            return;
        }
        if let Some(di) = self.selected_decal.filter(|i| *i < world.decals.len()) {
            let Some(node) = world.decals.get(di).cloned() else {
                return;
            };
            world.detach_children_of(node.id);
            world.decals.remove(di);
            world.touch();
            self.push(Command::DecalDelete { idx: di, node });
            self.selected_decal = None;
            self.gizmo_drag = None;
            log::info!("декаль удалена");
            return;
        }
        // Пост-вольюм: дети (v2 — могут быть) отвязываются с запеканием мира.
        if let Some(vi) = self
            .selected_post_volume
            .filter(|i| *i < world.post_volumes.len())
        {
            let Some(node) = world.post_volumes.get(vi).cloned() else {
                return;
            };
            let name = node.name.clone();
            world.detach_children_of(node.id);
            world.post_volumes.remove(vi);
            world.sync_local_post_inputs();
            world.touch();
            self.push(Command::PostVolumeDelete { idx: vi, node });
            self.selected_post_volume = None;
            self.gizmo_drag = None;
            log::info!("пост-вольюм «{name}» удалён");
            return;
        }
        // Туманный объём: дети (v2 — могут быть) отвязываются с запеканием мира.
        if let Some(vi) = self
            .selected_fog_volume
            .filter(|i| *i < world.fog_volume_nodes.len())
        {
            let Some(node) = world.fog_volume_nodes.get(vi).cloned() else {
                return;
            };
            let name = node.name.clone();
            world.detach_children_of(node.id);
            world.fog_volume_nodes.remove(vi);
            world.touch();
            self.push(Command::FogVolumeDelete { idx: vi, node });
            self.selected_fog_volume = None;
            self.gizmo_drag = None;
            log::info!("туманный объём «{name}» удалён");
            return;
        }
        // Reflection-проба: дети отвязываются с запеканием мира.
        if let Some(vi) = self
            .selected_reflection_probe
            .filter(|i| *i < world.reflection_probe_nodes.len())
        {
            let Some(node) = world.reflection_probe_nodes.get(vi).cloned() else {
                return;
            };
            let name = node.name.clone();
            world.detach_children_of(node.id);
            world.reflection_probe_nodes.remove(vi);
            world.touch();
            self.push(Command::ReflectionProbeDelete { idx: vi, node });
            self.selected_reflection_probe = None;
            self.gizmo_drag = None;
            log::info!("проба отражений «{name}» удалена");
            return;
        }
        // Пустышка: дети (объекты/пустышки) отвязываются в корень — репарент
        // сохраняет мировые трансформы (нюанс undo тот же, что у объектов:
        // отвязка детей в историю не пишется).
        if let Some(gi) = self.selected_group.filter(|i| *i < world.groups.len()) {
            let gid = world.groups[gi].id;
            let name = world.groups[gi].name.clone();
            let child_objects: Vec<usize> = world
                .instances
                .iter()
                .enumerate()
                .filter(|(_, o)| o.parent == Some(gid))
                .map(|(i, _)| i)
                .collect();
            let child_groups: Vec<usize> = world
                .groups
                .iter()
                .enumerate()
                .filter(|(_, g)| g.parent == Some(gid))
                .map(|(i, _)| i)
                .collect();
            for i in child_objects {
                let _ = world.set_parent(i, None);
            }
            for i in child_groups {
                let _ = world.set_parent_group(i, None);
            }
            world.detach_children_of(gid);
            let Some(node) = world.groups.get(gi).cloned() else {
                return;
            };
            world.groups.remove(gi);
            world.recompute_hierarchy();
            world.touch();
            self.push(Command::GroupDelete { idx: gi, node });
            self.selected_group = None;
            log::info!("пустышка «{name}» удалена (дети отвязаны в корень)");
            return;
        }
        let Some(idx) = self.selected.filter(|i| *i < world.instances.len()) else {
            log::info!("удалить нечего — нет выделения");
            return;
        };
        self.gizmo_drag = None;
        let id = world.instances[idx].id;
        // Дети удаляемого (любого типа, v2) отвязываются от его id —
        // мир запекается в local.
        world.detach_children_of(id);
        let obj = world.instances.remove(idx);
        world.note_instance_removed(idx, obj.id);
        self.push(Command::Delete { idx, obj });
        self.selected = None;
        world.touch();
        log::info!("удалён [{}]", idx);
    }

    /// Mutates the instance once and returns a command suitable for either
    /// a single delete or an outer multi-selection batch.
    pub(super) fn take_prefab_delete(&mut self, world: &mut World, index: usize) -> Option<Command> {
        let inst = world.prefab_instances.get(index)?;
        if inst.entity_ids.iter().any(|id| self.locked.contains(id)) {
            self.add_toast(crate::toast::Kind::Warn,
                "Удаление префаба отменено: в экземпляре есть заблокированные ноды");
            return None;
        }
        let instance_id = inst.instance_id;
        let mut cmds: Vec<_> = inst.entity_ids.iter().filter_map(|&entity| {
            world.deformable_scene.get(&entity).map(|before| Command::DeformableEdit {
                entity,
                before: Some(before.clone()),
                after: None,
            })
        }).collect();
        let instances_before = world.prefab_instances.clone();
        let removes = world.drop_prefab_entities(instance_id);
        let structural = Command::PrefabStructural {
            inserts: Vec::new(),
            removes,
            instances_before,
            instances_after: world.prefab_instances.clone(),
        };
        if cmds.is_empty() {
            return Some(structural);
        }
        cmds.push(structural);
        Some(Command::Batch { cmds })
    }
}

#[cfg(test)]
#[path = "prefab_structure_tests.rs"]
mod prefab_structure_tests;
