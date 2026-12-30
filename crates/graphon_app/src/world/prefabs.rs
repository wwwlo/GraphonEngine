//! Префабы (этап 14b): спавн из шаблона, диффы патчей,
//! apply/revert, create_prefab_from, перестройка связей.
//!
//! (этап R4: механический вынос из world.rs без изменения логики)

use super::*;

/// Ось конуса прожектора шаблона в пространстве инстанса: направление
/// поворачивается линейной частью TRS (масштаб уходит нормализацией),
/// углы/мягкость переносятся как есть (этап 36).
fn compose_template_spot(
    spot: Option<crate::scene::SceneSpot>,
    instance_trs: Mat4,
) -> Option<SpotParams> {
    let s = spot?;
    let template_dir = SpotParams {
        yaw: s.yaw,
        pitch: s.pitch,
        angle_deg: s.angle,
        softness: s.soft,
    }
    .dir();
    let mut params = SpotParams::from_dir(instance_trs.transform_vector3(template_dir));
    params.angle_deg = s.angle;
    params.softness = s.soft;
    Some(params)
}

impl World {
    /// Применить настройки скелетного объекта из содержимого префаба.
    /// Используется для editor-spawn, gameplay-spawn и восстановления
    /// после построения аниматоров при загрузке сцены.
    pub(crate) fn apply_prefab_animation(&mut self, instance_id: u64, content: &SceneData) {
        for object in &content.objects {
            let derived = crate::scene::derived_id(instance_id, object.id);
            let Some(index) = self.instances.iter().position(|o| o.id == derived) else {
                continue;
            };
            self.ensure_animator(index);
            self.apply_object_start_animation(index, object);
            if let Some(reference) = &object.animation_nla {
                if let Err(error) = self.play_nla(index, &reference.path) {
                    log::warn!("prefab NLA: {error}");
                }
            }
            if let Some(reference) = &object.animation_machine {
                if let Err(error) = self.set_machine(index, &reference.path) {
                    log::warn!("prefab machine: {error}");
                }
            }
            if let Some(reference) = &object.skeleton {
                if let Err(error) = self.assign_skeleton(index, &reference.path) {
                    log::warn!("prefab skeleton: {error}");
                }
            }
        }
    }

    /// During scene loading the initial animator array is rebuilt after
    /// prefab instantiation. Reapply patched prefab authoring to avoid
    /// dropping its layers / machine / NLA / skeleton binding.
    pub(crate) fn restore_prefab_animations(&mut self) {
        let plans: Vec<_> = self
            .prefab_instances
            .iter()
            .map(|instance| {
                let mut content = instance.template.clone();
                content.apply_patches(&instance.patches, &self.assets);
                (instance.instance_id, content)
            })
            .collect();
        for (instance_id, content) in plans {
            self.apply_prefab_animation(instance_id, &content);
        }
    }

    /// Спавн инстанса по ссылке из файла сцены: резолв пути через реестр,
    /// загрузка .gesp, спавн шаблона с патчами. instance_id = 0 — свежий
    /// id (спавн из редактора); из файла сцены приходит id ноды — так id
    /// инстанса и деривированных сущностей стабильны между сессиями.
    pub fn spawn_prefab_ref(
        &mut self,
        instance_id: u64,
        source: &GesRef,
        name: &str,
        instance_trs: Mat4,
        patches: &[GesPatch],
    ) -> Result<u64, String> {
        let rel = crate::scene::resolve_ref(&self.assets, source);
        let disk = crate::asset_mounts::resolve_rel(&rel)
            .unwrap_or_else(|| std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join(&rel));
        let template = SceneData::load(disk.to_str().unwrap_or(&rel), &self.assets)?;
        let uid = if source.uid != 0 {
            source.uid
        } else {
            self.assets.uid_of(&rel).unwrap_or(0)
        };
        Ok(self.spawn_prefab_from_template(
            if instance_id == 0 {
                new_scene_id()
            } else {
                instance_id
            },
            name,
            uid,
            rel,
            &template,
            patches,
            instance_trs,
        ))
    }

    /// Игровой спавн актёра. Возвращает id корневого меша, не id инстанса.
    pub fn spawn_gameplay_prefab(&mut self, rel: &str, position: Vec3) -> Result<u64, String> {
        if !self.playing || !position.is_finite() {
            return Err("спавн доступен только в Play с конечной позицией".into());
        }
        let path = std::path::Path::new(rel);
        if path.is_absolute()
            || path.components().any(|c| {
                matches!(
                    c,
                    std::path::Component::ParentDir | std::path::Component::Prefix(_)
                )
            })
            || path.extension().and_then(|e| e.to_str()) != Some("gesp")
        {
            return Err("ожидается относительный путь .gesp".into());
        }
        let source = GesRef {
            uid: 0,
            path: rel.to_string(),
        };
        let rel = crate::scene::resolve_ref(&self.assets, &source);
        let disk = crate::asset_mounts::resolve_rel(&rel)
            .unwrap_or_else(|| std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join(&rel));
        let template = SceneData::load(disk.to_str().unwrap_or(&rel), &self.assets)?;
        self.spawn_gameplay_template(&rel, &template, position)
    }

    pub(crate) fn spawn_gameplay_template(
        &mut self,
        rel: &str,
        template: &SceneData,
        position: Vec3,
    ) -> Result<u64, String> {
        if !self.playing || !position.is_finite() {
            return Err("невалидный игровой спавн".into());
        }
        // Текущий prefab pipeline не поддерживает камеры и вложенные
        // префабы; не создаём частично загруженного актёра.
        if !template.cameras.is_empty()
            || !template.post_volumes.is_empty()
            || !template.instances.is_empty()
            || !template.objects.iter().any(|o| o.parent.is_none())
        {
            return Err(
                "нужен корневой меш; камеры, пост-вольюмы и вложенные префабы не поддерживаются"
                    .into(),
            );
        }
        let first = self.instances.len();
        let uid = self.assets.uid_of(rel).unwrap_or(0);
        let instance_id = self.spawn_prefab_from_template(
            new_scene_id(),
            rel,
            uid,
            rel.to_string(),
            template,
            &[],
            Mat4::from_translation(position),
        );
        let instance = self
            .prefab_instances
            .iter()
            .find(|instance| instance.instance_id == instance_id)
            .expect("только что созданный инстанс");
        let root = instance.root_entity;
        let ids = instance.entity_ids.clone();

        let mut valid = true;
        for index in first..self.instances.len() {
            let object = &self.instances[index];
            if let Some(physics) = self.play_physics.as_mut() {
                if object.enabled
                    && !object.nav_source
                    && object.physics.is_some()
                    && !Self::add_play_object_body(&self.meshes, physics, object)
                {
                    valid = false;
                }
            }
            self.ensure_animator(index);
        }
        if !valid {
            self.alife_remove_entities(&ids);
            return Err("не удалось создать физические тела префаба".into());
        }
        self.apply_prefab_animation(instance_id, template);
        for index in first..self.instances.len() {
            if !self.build_play_ragdoll(index) {
                self.alife_remove_entities(&ids);
                return Err("не удалось создать ragdoll игрового префаба".into());
            }
        }
        if let Err(e) = self.alife_register_spawn(&ids, position) {
            self.alife_remove_entities(&ids);
            return Err(e);
        }
        for id in ids {
            let assignment = self
                .instances
                .iter()
                .find(|o| o.id == id)
                .map(|o| (o.behavior_graph.clone(), o.script_params.clone()))
                .or_else(|| {
                    self.groups
                        .iter()
                        .find(|o| o.id == id)
                        .map(|o| (o.behavior_graph.clone(), o.script_params.clone()))
                })
                .or_else(|| {
                    self.lights
                        .iter()
                        .find(|o| o.id == id)
                        .map(|o| (o.behavior_graph.clone(), o.script_params.clone()))
                });
            if let Some((uids, params)) = assignment {
                self.start_assigned_graphs(id, uids, &params);
            }
        }
        self.tag_version = self.tag_version.wrapping_add(1);
        self.bg_spatial_stamp = f32::NEG_INFINITY;
        Ok(root)
    }

    /// Спавн из загруженного шаблона: патчи применяются к КОПИИ (кэш
    /// шаблона остаётся чистым), id сущностей деривируются из
    /// (instance_id, template_id), трансформ инстанса композируется с
    /// корнем и мировыми позициями света/декалей/эмиттеров без хозяина.
    pub(crate) fn spawn_prefab_from_template(
        &mut self,
        instance_id: u64,
        name: &str,
        source_uid: u64,
        source_path: String,
        template: &SceneData,
        patches: &[GesPatch],
        instance_trs: Mat4,
    ) -> u64 {
        // Файловые ассеты шаблона — в библиотеки мира (если их ещё нет).
        self.ensure_template_assets(template);

        let mut content = template.clone();
        content.apply_patches(patches, &self.assets);

        // Деривация id: (instance_id, template_id) → scene-id; карта нужна
        // и для ремапа parent/attach.
        let mut id_map: std::collections::HashMap<u64, u64> = std::collections::HashMap::new();
        let mut derived: Vec<(u64, u64)> = Vec::new(); // (scene_id, template_id)
        for e in content
            .objects
            .iter()
            .map(|o| o.id)
            .chain(content.groups.iter().map(|g| g.id))
            .chain(content.lights.iter().map(|l| l.id))
            .chain(content.decals.iter().map(|d| d.id))
            .chain(content.audio.iter().map(|a| a.id))
            .chain(content.particles.iter().map(|p| p.id))
        {
            let sid = crate::scene::derived_id(instance_id, e);
            id_map.insert(e, sid);
            derived.push((sid, e));
        }

        // Камеры шаблона (этап 21) спавном пока не поднимаются — warn,
        // чтобы автор видел, что камера осталась в файле.
        if !content.cameras.is_empty() {
            log::warn!(
                "префаб «{source_path}»: {} камер шаблона не спавнятся (камеры — сущности сцены)",
                content.cameras.len()
            );
        }
        // Пост-вольюмы шаблона — как камеры (сущности сцены, не префаба).
        if !content.post_volumes.is_empty() {
            log::warn!(
                "префаб «{source_path}»: {} пост-вольюмов шаблона не спавнятся",
                content.post_volumes.len()
            );
        }

        // Объекты: корень получает композицию инстанса с шаблонной локалью
        // (instance_trs — ПОВЕРХ корневой ноды шаблона: масштаб/пивот корня
        // — часть контента шаблона), остальные — шаблонно-локальные
        // (композицию иерархии сделает recompute_hierarchy).
        let mut root_entity = None;
        for o in content.objects.iter() {
            let id = id_map[&o.id];
            let local = trs(
                vec3(o.pos[0], o.pos[1], o.pos[2]),
                vec3(o.rot_x, o.rot_y, o.rot_z),
                vec3(o.scale[0], o.scale[1], o.scale[2]),
            );
            let world_local = if o.parent.is_none() {
                if root_entity.is_none() {
                    root_entity = Some(id);
                }
                instance_trs * local
            } else {
                local
            };
            // Шейдер материала (SG5): прогрузка до push (заём self на
            // мутацию). SG16: .wgsl — рукописный шейдер, SG17: .gsm —
            // материал-инстанс (каждый своим загрузчиком; uid — тот же
            // механизм .meta).
            let mut material = o.material.to_material(&self.textures, &self.textures_data);
            if let Some(path) = &o.material.shader {
                match self.load_shader_any(path) {
                    Ok(uid) => material.shader = uid,
                    Err(e) => {
                        log::warn!("шейдер «{path}»: {e}");
                        // Файл потерян: сентинел — розовый дефолт в кадре.
                        material.shader = crate::world::MISSING_SHADER_UID;
                    }
                }
            }
            // Материал-ассет (43): прогрузка до push — как шейдер выше.
            let material_asset = match &o.material.material {
                Some(path) => match self.load_material_asset(path) {
                    Ok(uid) => uid,
                    Err(e) => {
                        log::warn!("материал «{path}»: {e}");
                        // Файл потерян: сентинел — маджента в кадре.
                        crate::world::MISSING_MATERIAL_UID
                    }
                },
                None => 0,
            };
            // Поверхности (41b): PBR-снимки + резолв шейдеров — шаблон
            // несёт полный слот каждой поверхности.
            let mut surface_mats = std::collections::BTreeMap::new();
            for s in &o.surfaces {
                let mut sm_material = s.material.to_material(&self.textures, &self.textures_data);
                if let Some(path) = &s.material.shader {
                    match self.load_shader_any(path) {
                        Ok(uid) => sm_material.shader = uid,
                        Err(e) => {
                            log::warn!("поверхность {} «{}»: {e}", s.index, o.name);
                            // Файл потерян: сентинел — розовый дефолт секции.
                            sm_material.shader = crate::world::MISSING_SHADER_UID;
                        }
                    }
                }
                let sm_asset = match &s.material.material {
                    Some(path) => self.load_material_asset(path).unwrap_or_else(|e| {
                        log::warn!("поверхность {} «{}»: {e}", s.index, o.name);
                        // Файл потерян: сентинел — секция рисуется маджентой.
                        crate::world::MISSING_MATERIAL_UID
                    }),
                    None => 0,
                };
                surface_mats.insert(
                    s.index,
                    crate::world::SurfaceMat {
                        material: sm_material,
                        sg_params: s.material.sg_params.clone(),
                        material_asset: sm_asset,
                        material_params: s.material.params.clone(),
                        transparent: false,
                    },
                );
            }
            // Визуальные скрипты (23b): прогрузка до push, список uid'ов.
            let mut behavior_graph = Vec::new();
            for path in &o.behavior_graph {
                match self.load_behavior_graph(path) {
                    Ok(uid) => behavior_graph.push(uid),
                    Err(e) => log::warn!("{e}"),
                }
            }
            let new_index = self.instances.len();
            self.instances.push(WorldObject {
                gameplay: crate::scene::remap_gameplay_entities(&o.gameplay, &id_map),
                grass: None,
                scatter: None,
                sound_surfaces: o.sound_surfaces.clone(),
                footsteps: o.footsteps.clone(),
                interactable: o.interactable.clone(),
                id,
                name: o.name.clone(),
                parent: o.parent.map(|p| id_map[&p]),
                ragdoll: o.ragdoll,
                local: world_local,
                layer: o.layer,
                instance: MeshInstance {
                    lod_override: None,
                    sg_params: o.material.sg_params.clone(),
                    material_params: o.material.params.clone(),
                    material_asset,
                    mesh: crate::scene::resolve_mesh(&self.meshes, &o.mesh),
                    transform: world_local,
                    prev_transform: world_local,
                    material,
                    transparent: o.transparent,
                    cast_shadows: o.cast_shadows,
                    surface_mats,
                    surface_params: o
                        .surfaces
                        .iter()
                        .filter(|s| !s.params.is_empty())
                        .map(|s| (s.index, s.params.clone()))
                        .collect(),
                    morph_weights: Vec::new(),
                    reflection_probes: Default::default(),
                    reflection_probe_anchor: 0,
                },
                physics: o.physics.map(crate::scene::physics_to_body),
                nav_source: o.nav_source,
                behavior_graph,
                script_params: o.script_params.clone(),
                enabled: o.enabled,
                tags: o.tags.clone(),
                canvas: o.canvas.clone(),
            });
            self.note_instance_inserted(new_index);
        }
        // Пустышки шаблона (этап 20): безродительские получают instance_trs
        // (как корни-объекты), остальные — шаблонно-локальные.
        for g in content.groups.iter() {
            let id = id_map[&g.id];
            let local = trs(
                vec3(g.pos[0], g.pos[1], g.pos[2]),
                vec3(g.rot_x, g.rot_y, g.rot_z),
                vec3(g.scale[0], g.scale[1], g.scale[2]),
            );
            let world_local = if g.parent.is_none() {
                instance_trs * local
            } else {
                local
            };
            // Скрипты шаблона: uid'ы по rel-путям (шаблоны хранят пути).
            let uids: Vec<u64> = g
                .behavior_graph
                .iter()
                .filter_map(|p| self.load_behavior_graph(p).ok())
                .collect();
            self.groups.push(GroupNode {
                id,
                name: g.name.clone(),
                tags: g.tags.clone(),
                parent: g.parent.map(|p| id_map[&p]),
                local: world_local,
                transform: world_local,
                prev_transform: world_local,
                behavior_graph: uids,
                script_params: g.script_params.clone(),
                canvas: g.canvas.clone(),
                spline: g.spline.clone(),
                reflection_plane: g.reflection_plane.clone(),
            });
        }
        // A standalone mirror is a valid prefab even when it contains no mesh at all.
        let root_entity = root_entity.or_else(|| content.groups.iter()
            .find(|g| g.parent.is_none()).map(|g| id_map[&g.id]));
        let root_entity = match root_entity {
            Some(r) => r,
            None => {
                log::warn!(
                    "префаб «{source_path}»: меш-нод нет — инстанс пуст (остались свет/декали/эмиттеры)"
                );
                0
            }
        };
        // Свет: позиция композируется с инстансом (шаблонная — уже с
        // предками шаблона, см. from_ges); ось конуса прожектора
        // поворачивается линейной частью инстанса (этап 36). 39: инстанс
        // запекается в local (свет-лист вне иерархии шаблона).
        for l in &content.lights {
            let local = Mat4::from_translation(
                instance_trs.transform_point3(vec3(l.pos[0], l.pos[1], l.pos[2])),
            );
            // Скрипты шаблона: uid'ы по rel-путям (шаблоны хранят пути).
            let uids: Vec<u64> = l
                .behavior_graph
                .iter()
                .filter_map(|p| self.load_behavior_graph(p).ok())
                .collect();
            self.lights.push(PointLight {
                id: id_map[&l.id],
                name: l.name.clone(),
                tags: l.tags.clone(),
                parent: None,
                local,
                transform: local,
                color: vec3(l.color[0], l.color[1], l.color[2]),
                intensity: l.intensity,
                radius: l.radius,
                pulse: 1.0,
                spot: compose_template_spot(l.spot, instance_trs),
                cast_shadows: l.cast_shadows,
                behavior_graph: uids,
                script_params: l.script_params.clone(),
            });
        }
        for d in &content.decals {
            let c = instance_trs.transform_point3(vec3(d.center[0], d.center[1], d.center[2]));
            let snapshot = stain(
                c,
                d.diameter,
                vec3(d.color[0], d.color[1], d.color[2]),
                d.alpha,
                d.roughness,
            );
            self.decals.push(crate::world::DecalNode {
                id: id_map[&d.id],
                tags: d.tags.clone(),
                parent: None,
                local: snapshot.model,
                snapshot,
                material: d.material.clone(),
            });
        }
        for a in &content.audio {
            // Attach-эмиттер хранит ЛОКАЛЬНЫЙ offset — не композируется;
            // бездомный — мировая позиция с трансформом инстанса.
            let pos = if a.parent.is_some() {
                vec3(a.pos[0], a.pos[1], a.pos[2])
            } else {
                instance_trs.transform_point3(vec3(a.pos[0], a.pos[1], a.pos[2]))
            };
            let local = Mat4::from_translation(pos);
            self.emitters.push(AudioEmitter {
                id: id_map[&a.id],
                name: a.name.clone(),
                tags: a.tags.clone(),
                buffer: a.buffer.clone(),
                bus: a.bus.clone(),
                parent: a.parent.map(|p| id_map[&p]),
                local,
                transform: local,
                gain: a.gain,
                pitch: a.pitch,
                looping: a.looping,
                reference_distance: a.reference_distance,
                max_distance: a.max_distance,
                send_reverb: a.send_reverb,
                send_echo: a.send_echo,
                occlusion: a.occlusion,
            });
        }
        // Частицы (этап 17): та же семантика attach, что у эмиттеров.
        for pn in &content.particles {
            if let Some(path) = pn.params.material.as_ref().filter(|p| !p.is_empty()) {
                if let Err(e) = self.load_material_asset(path) {
                    log::warn!("материал частиц префаба «{}»: {e}", pn.name);
                }
            }
            let pos = if pn.parent.is_some() {
                vec3(pn.pos[0], pn.pos[1], pn.pos[2])
            } else {
                instance_trs.transform_point3(vec3(pn.pos[0], pn.pos[1], pn.pos[2]))
            };
            let local = Mat4::from_translation(pos);
            self.particles.push(ParticlesNode {
                id: id_map[&pn.id],
                name: pn.name.clone(),
                tags: pn.tags.clone(),
                parent: pn.parent.map(|p| id_map[&p]),
                local,
                transform: local,
                params: pn.params.clone(),
            });
        }
        // Stage 21: instantiate authored components with the same derived
        // IDs as scene objects/groups. Attachment targets within the prefab
        // must resolve to this instance, never another copy of the template.
        for (&template_id, components) in &content.deformables {
            if let Some(&id) = id_map.get(&template_id) {
                let mut components = components.clone();
                for attachment in &mut components.attachments {
                    if let Some(&new_target) = id_map.get(&attachment.target_entity) {
                        attachment.target_entity = new_target;
                    }
                }
                self.deformable_scene.insert(id, components);
            }
        }
        // Связи + запись инстанса.
        let entity_ids: Vec<u64> = derived.iter().map(|(s, _)| *s).collect();
        for (sid, tid) in &derived {
            self.prefab_links.insert(
                *sid,
                PrefabLink {
                    instance_id,
                    template_id: *tid,
                },
            );
        }
        self.prefab_instances.push(PrefabInstance {
            instance_id,
            name: name.to_string(),
            source_uid,
            source_path,
            patches: patches.to_vec(),
            template: template.clone(),
            root_entity,
            entity_ids,
        });
        self.recompute_hierarchy();
        // Материализация поверхностей (41b): у объектов шаблонов старых
        // .gesp слотов SurfaceMat нет — добираются из материала объекта.
        self.materialize_surface_materials();
        self.apply_prefab_animation(instance_id, &content);
        self.touch();
        log::info!(
            "инстанс «{name}» (id {instance_id}): {} объектов, {} огней, {} декалей, {} эмиттеров, {} частиц",
            content.objects.len(),
            content.lights.len(),
            content.decals.len(),
            content.audio.len(),
            content.particles.len()
        );
        instance_id
    }

    /// Дозагрузка файловых ассетов шаблона в библиотеки мира (то, чего
    /// нет в сцене: меши/текстуры/WAV). Существующие ключи пропускаются.
    pub(crate) fn ensure_template_assets(&mut self, scene: &SceneData) {
        if !scene.file_mesh_refs().is_empty() {
            let meshes = Arc::make_mut(&mut self.meshes);
            for mesh_ref in scene.file_mesh_refs() {
                if meshes.id_of(mesh_ref).is_some() {
                    continue;
                }
                match load_file_mesh_full(mesh_ref) {
                    Ok((name, loaded)) => {
                        if meshes.id_of(&name).is_none() {
                            meshes.push_full(name.clone(), loaded);
                        }
                        if name != mesh_ref {
                            if let Some(id) = meshes.id_of(&name) {
                                meshes.add_alias(mesh_ref.to_string(), id);
                            }
                        }
                    }
                    Err(e) => log::warn!("{e} — куб-заглушка"),
                }
            }
        }
        if !scene.texture_refs().is_empty() {
            let textures = Arc::make_mut(&mut self.textures);
            for tex_ref in scene.texture_refs() {
                if textures.id_of(tex_ref).is_some() {
                    continue;
                }
                match crate::texture_import::load_material_asset(tex_ref) {
                    Ok(asset) => {
                        log::info!("текстура «{tex_ref}» → слой {}", textures.len());
                        textures.push_asset(asset);
                    }
                    Err(e) => log::warn!("{e} — материал останется без текстуры"),
                }
            }
        }
        if !scene.data_texture_refs().is_empty() {
            let textures = Arc::make_mut(&mut self.textures_data);
            for tex_ref in scene.data_texture_refs() {
                if textures.id_of(tex_ref).is_some() {
                    continue;
                }
                match crate::texture_import::load_material_asset(tex_ref) {
                    Ok(asset) => {
                        log::info!("карта «{tex_ref}» → data-слой {}", textures.len());
                        textures.push_asset(asset);
                    }
                    Err(e) => log::warn!("{e} — материал останется без data-карты"),
                }
            }
        }
        if !scene.audio_buffer_refs().is_empty() {
            let buffers = Arc::make_mut(&mut self.audio_buffers);
            for wav in scene.audio_buffer_refs() {
                if buffers.id_of(wav).is_some() {
                    continue;
                }
                match graphon_audio::buffer::load_audio(wav) {
                    Ok(asset) => {
                        log::info!(
                            "звук «{}»: {:.2} сек, {} кан. (из префаба)",
                            asset.name,
                            asset.duration_secs(),
                            asset.channels
                        );
                        buffers.push(asset.name, asset.samples, asset.freq, asset.channels);
                    }
                    Err(e) => log::warn!("{e} — эмиттер останется беззвучным"),
                }
            }
        }
    }

    /// Удалить все сущности инстанса из мира (слоты снимать ДО мутаций:
    /// вызывающий собирает их сам, в порядке убывания индексов по векторам).
    pub fn drop_prefab_entities(&mut self, instance_id: u64) -> Vec<(EntitySlot, EntityValue)> {
        let Some(inst) = self
            .prefab_instances
            .iter()
            .find(|i| i.instance_id == instance_id)
            .cloned()
        else {
            return Vec::new();
        };
        let mut removed = Vec::new();
        // Убывание индексов внутри каждого вектора — чтобы LIFO-удаления
        // не сдвигали ещё не снятые слоты.
        let mut object_slots: Vec<usize> = Vec::new();
        let mut light_slots: Vec<usize> = Vec::new();
        let mut decal_slots: Vec<usize> = Vec::new();
        let mut emitter_slots: Vec<usize> = Vec::new();
        let mut particles_slots: Vec<usize> = Vec::new();
        let mut group_slots: Vec<usize> = Vec::new();
        for id in &inst.entity_ids {
            if let Some(slot) = self.slot_of(EntityId::Object(*id)) {
                if let EntitySlot::Object(i) = slot {
                    object_slots.push(i);
                }
            } else if let Some(slot) = self.slot_of(EntityId::Light(*id)) {
                if let EntitySlot::Light(i) = slot {
                    light_slots.push(i);
                }
            } else if let Some(slot) = self.slot_of(EntityId::Decal(*id)) {
                if let EntitySlot::Decal(i) = slot {
                    decal_slots.push(i);
                }
            } else if let Some(slot) = self.slot_of(EntityId::Emitter(*id)) {
                if let EntitySlot::Emitter(i) = slot {
                    emitter_slots.push(i);
                }
            } else if let Some(slot) = self.slot_of(EntityId::Particles(*id)) {
                if let EntitySlot::Particles(i) = slot {
                    particles_slots.push(i);
                }
            } else if let Some(slot) = self.slot_of(EntityId::Group(*id)) {
                if let EntitySlot::Group(i) = slot {
                    group_slots.push(i);
                }
            }
        }
        for i in object_slots.into_iter().rev() {
            if let Some(v) = self.remove_entity(EntitySlot::Object(i)) {
                removed.push((EntitySlot::Object(i), v));
            }
        }
        for i in light_slots.into_iter().rev() {
            if let Some(v) = self.remove_entity(EntitySlot::Light(i)) {
                removed.push((EntitySlot::Light(i), v));
            }
        }
        for i in decal_slots.into_iter().rev() {
            if let Some(v) = self.remove_entity(EntitySlot::Decal(i)) {
                removed.push((EntitySlot::Decal(i), v));
            }
        }
        for i in emitter_slots.into_iter().rev() {
            if let Some(v) = self.remove_entity(EntitySlot::Emitter(i)) {
                removed.push((EntitySlot::Emitter(i), v));
            }
        }
        for i in particles_slots.into_iter().rev() {
            if let Some(v) = self.remove_entity(EntitySlot::Particles(i)) {
                removed.push((EntitySlot::Particles(i), v));
            }
        }
        for i in group_slots.into_iter().rev() {
            if let Some(v) = self.remove_entity(EntitySlot::Group(i)) {
                removed.push((EntitySlot::Group(i), v));
            }
        }
        for id in &inst.entity_ids {
            self.deformable_scene.remove(id);
        }
        self.prefab_instances
            .retain(|i| i.instance_id != instance_id);
        for id in &inst.entity_ids {
            self.prefab_links.remove(id);
        }
        removed
    }

    /// Пересобрать карту связей из списка инстансов (после структурного
    /// undo/redo — связи деривируются, снапшотить их не нужно).
    pub fn rebuild_prefab_links(&mut self) {
        self.prefab_links.clear();
        let mut derived: Vec<(u64, u64)> = Vec::new();
        for inst in &self.prefab_instances {
            let mut tids: Vec<u64> = inst
                .template
                .objects
                .iter()
                .map(|o| o.id)
                .chain(inst.template.groups.iter().map(|g| g.id))
                .chain(inst.template.lights.iter().map(|l| l.id))
                .chain(inst.template.decals.iter().map(|d| d.id))
                .chain(inst.template.audio.iter().map(|a| a.id))
                .chain(inst.template.particles.iter().map(|p| p.id))
                .collect();
            // Ноды из add-патчей: их id лежат в самих патчах.
            for p in &inst.patches {
                if let GesPatch::Add { child, .. } = p {
                    collect_node_ids(child, &mut tids);
                }
            }
            for tid in tids {
                derived.push((crate::scene::derived_id(inst.instance_id, tid), tid));
            }
        }
        for inst in &self.prefab_instances {
            // entity_ids у живого инстанса уже корректны — связи по ним
            // точнее деривации (учитывают дедупликацию коллизий).
            for id in &inst.entity_ids {
                if let Some(tid) = derived.iter().find(|(s, _)| s == id).map(|(_, t)| *t) {
                    self.prefab_links.insert(
                        *id,
                        PrefabLink {
                            instance_id: inst.instance_id,
                            template_id: tid,
                        },
                    );
                }
            }
        }
    }

    // ─── Префабы (этап 14b): apply/revert/создание ───────────────────────

    /// Матрица вклада инстанса: instance_trs = root.world ∘ root_local⁻¹
    /// (зеркалит root_transform в scene.rs — композиция спавна вычитает
    /// шаблонную локаль корня).
    pub(crate) fn instance_trs(&self, instance_id: u64) -> Mat4 {
        let Some(inst) = self
            .prefab_instances
            .iter()
            .find(|i| i.instance_id == instance_id)
        else {
            return Mat4::IDENTITY;
        };
        let root_world = self.instances.iter().find(|o| o.id == inst.root_entity)
            .map(|o| o.instance.transform)
            .or_else(|| self.groups.iter().find(|g| g.id == inst.root_entity).map(|g| g.transform));
        let Some(root_world) = root_world else { return Mat4::IDENTITY; };
        let template_id = self.prefab_links.get(&inst.root_entity).map(|link| link.template_id);
        let is_root = |id| template_id.map_or_else(
            || crate::scene::derived_id(instance_id, id) == inst.root_entity,
            |template| template == id,
        );
        let root_trs = inst.template.objects.iter().find(|n| is_root(n.id))
            .map(|n| (n.pos, [n.rot_x,n.rot_y,n.rot_z], n.scale))
            .or_else(|| inst.template.groups.iter().find(|n| is_root(n.id))
                .map(|n| (n.pos, [n.rot_x,n.rot_y,n.rot_z], n.scale)));
        let local = root_trs.map_or(Mat4::IDENTITY, |(p,r,s)| trs(p.into(),r.into(),s.into()));
        root_world * local.inverse()
    }

    /// Слоты и значения живых сущностей по списку scene-id (для undo-
    /// снимков структурных команд). id неизвестного типа пропускается.
    pub fn entity_slots_of(&self, ids: &[u64]) -> Vec<(EntitySlot, EntityValue)> {
        let mut out = Vec::new();
        for &id in ids {
            let slot = self
                .slot_of(EntityId::Object(id))
                .or_else(|| self.slot_of(EntityId::Group(id)))
                .or_else(|| self.slot_of(EntityId::Camera(id)))
                .or_else(|| self.slot_of(EntityId::PostVolume(id)))
                .or_else(|| self.slot_of(EntityId::Light(id)))
                .or_else(|| self.slot_of(EntityId::Decal(id)))
                .or_else(|| self.slot_of(EntityId::Emitter(id)))
                .or_else(|| self.slot_of(EntityId::Particles(id)));
            if let Some(slot) = slot {
                if let Some(v) = self.get_entity(slot) {
                    out.push((slot, v));
                }
            }
        }
        out
    }

    /// Дифф живого значения сущности против шаблона: список (prop, значение)
    /// для set-патчей. Трансформ КОРНЯ — уровень инстанса и не патчится
    /// (он уже в SceneInstance.transform); свет/декаль/бездомный эмиттер
    /// переводятся обратно в локаль шаблона (спавн композировал с инстансом).
    pub(crate) fn entity_template_diff(
        &self,
        link: PrefabLink,
        value: &EntityValue,
    ) -> Vec<(String, serde_yaml_ng::Value)> {
        let Some(inst) = self
            .prefab_instances
            .iter()
            .find(|i| i.instance_id == link.instance_id)
        else {
            return Vec::new();
        };
        match value {
            EntityValue::Object(o) => {
                let Some(t) = inst
                    .template
                    .objects
                    .iter()
                    .find(|x| x.id == link.template_id)
                else {
                    return Vec::new();
                };
                let Some(mut a) = self
                    .instances
                    .iter()
                    .position(|x| x.id == o.id)
                    .and_then(|i| crate::scene::author_object(self, i))
                else {
                    return Vec::new();
                };
                if o.id == inst.root_entity {
                    // Трансформ корня живёт в instance.transform — исключаем
                    // его из диффа, чтобы не плодить фиктивные set-патчи.
                    a.pos = t.pos;
                    a.rot_x = t.rot_x;
                    a.rot_y = t.rot_y;
                    a.rot_z = t.rot_z;
                    a.scale = t.scale;
                }
                crate::scene::diff_object(t, &a)
            }
            EntityValue::Group(g) => {
                let Some(t) = inst
                    .template
                    .groups
                    .iter()
                    .find(|x| x.id == link.template_id)
                else {
                    return Vec::new();
                };
                let Some(mut a) = self
                    .groups
                    .iter()
                    .position(|x| x.id == g.id)
                    .and_then(|i| crate::scene::author_group(self, i))
                else {
                    return Vec::new();
                };
                // Безродительская пустышка — уровень инстанса (как корень-
                // объект): instance_trs уже в её мировом трансформе.
                if g.parent.is_none() {
                    a.pos = t.pos;
                    a.rot_x = t.rot_x;
                    a.rot_y = t.rot_y;
                    a.rot_z = t.rot_z;
                    a.scale = t.scale;
                }
                crate::scene::diff_group(t, &a)
            }
            EntityValue::Light(l) => {
                let Some(t) = inst
                    .template
                    .lights
                    .iter()
                    .find(|x| x.id == link.template_id)
                else {
                    return Vec::new();
                };
                let mut a = crate::scene::author_light(self, l);
                let p = self
                    .instance_trs(link.instance_id)
                    .inverse()
                    .transform_point3(l.position());
                a.pos = [
                    crate::scene::trim_zero(p.x),
                    crate::scene::trim_zero(p.y),
                    crate::scene::trim_zero(p.z),
                ];
                crate::scene::diff_light(t, &a)
            }
            // Декаль: центр/диаметр восстанавливаются из мировой матрицы
            // (stain строит scale = (diameter, 0.08, diameter)).
            EntityValue::Decal(d) => {
                let Some(t) = inst
                    .template
                    .decals
                    .iter()
                    .find(|x| x.id == link.template_id)
                else {
                    return Vec::new();
                };
                let c = self
                    .instance_trs(link.instance_id)
                    .inverse()
                    .transform_point3(d.snapshot.model.w_axis.truncate());
                let a = crate::scene::SceneDecal {
                    id: d.id,
                    tags: d.tags.clone(),
                    parent: d.parent,
                    center: [
                        crate::scene::trim_zero(c.x),
                        crate::scene::trim_zero(c.y),
                        crate::scene::trim_zero(c.z),
                    ],
                    rot: crate::scene::decompose_trs(d.local).1.to_array(),
                    diameter: d.snapshot.model.x_axis.length(),
                    color: [d.snapshot.color.x, d.snapshot.color.y, d.snapshot.color.z],
                    alpha: d.snapshot.alpha,
                    roughness: d.snapshot.roughness,
                    material: d.material.clone(),
                };
                crate::scene::diff_decal(t, &a)
            }
            EntityValue::Emitter(e) => {
                let Some(t) = inst
                    .template
                    .audio
                    .iter()
                    .find(|x| x.id == link.template_id)
                else {
                    return Vec::new();
                };
                let mut a = crate::scene::author_emitter(e);
                if e.parent.is_none() {
                    let p = self
                        .instance_trs(link.instance_id)
                        .inverse()
                        .transform_point3(e.position());
                    a.pos = [
                        crate::scene::trim_zero(p.x),
                        crate::scene::trim_zero(p.y),
                        crate::scene::trim_zero(p.z),
                    ];
                }
                crate::scene::diff_audio(t, &a)
            }
            EntityValue::Particles(pn) => {
                let Some(t) = inst
                    .template
                    .particles
                    .iter()
                    .find(|x| x.id == link.template_id)
                else {
                    return Vec::new();
                };
                let mut a = crate::scene::author_particles(pn);
                if pn.parent.is_none() {
                    let p = self
                        .instance_trs(link.instance_id)
                        .inverse()
                        .transform_point3(pn.position());
                    a.pos = [
                        crate::scene::trim_zero(p.x),
                        crate::scene::trim_zero(p.y),
                        crate::scene::trim_zero(p.z),
                    ];
                }
                crate::scene::diff_particles(t, &a)
            }
            // Камеры (этап 21) в шаблонах не патчатся: спавн их пока не
            // поднимает (spawn_prefab_from_template пишет warn).
            EntityValue::Camera(_) => Vec::new(),
            // Пост-вольюмы — как камеры: спавном не поднимаются.
            EntityValue::PostVolume(_) => Vec::new(),
            EntityValue::FogVolume(_) => Vec::new(),
            // Reflection-пробы — как туманные объёмы: в шаблонах не
            // патчатся.
            EntityValue::ReflectionProbe(_) => Vec::new(),
        }
    }

    /// Значение сущности из ЧИСТОГО шаблона (без патчей) — мишень revert.
    /// Зеркало спавна: те же композиции и деривация id.
    pub(crate) fn template_entity_value(&self, link: PrefabLink) -> Option<EntityValue> {
        let inst = self
            .prefab_instances
            .iter()
            .find(|i| i.instance_id == link.instance_id)?;
        let itr = self.instance_trs(link.instance_id);
        let sid = crate::scene::derived_id(inst.instance_id, link.template_id);
        if let Some(t) = inst
            .template
            .objects
            .iter()
            .find(|o| o.id == link.template_id)
        {
            let local = trs(
                vec3(t.pos[0], t.pos[1], t.pos[2]),
                vec3(t.rot_x, t.rot_y, t.rot_z),
                vec3(t.scale[0], t.scale[1], t.scale[2]),
            );
            let world_local = if t.parent.is_none() {
                itr * local
            } else {
                local
            };
            let id_map: std::collections::HashMap<u64, u64> = inst
                .template
                .objects
                .iter()
                .map(|object| object.id)
                .chain(inst.template.groups.iter().map(|group| group.id))
                .map(|id| (id, crate::scene::derived_id(inst.instance_id, id)))
                .collect();
            return Some(EntityValue::Object(WorldObject {
                gameplay: crate::scene::remap_gameplay_entities(&t.gameplay, &id_map),
                id: sid,
                name: t.name.clone(),
                ragdoll: t.ragdoll,
                parent: t
                    .parent
                    .map(|p| crate::scene::derived_id(inst.instance_id, p)),
                tags: Vec::new(),
                layer: 0,
                local: world_local,
                scatter: None,
                instance: MeshInstance {
                    lod_override: None,
                    sg_params: t.material.sg_params.clone(),
                    material_params: t.material.params.clone(),
                    // 43: без прогрузки — только uid-lookup по пути шаблона.
                    material_asset: t
                        .material
                        .material
                        .as_ref()
                        .and_then(|p| self.material_asset_uid_of(p))
                        .unwrap_or(0),
                    mesh: crate::scene::resolve_mesh(&self.meshes, &t.mesh),
                    transform: world_local,
                    prev_transform: world_local,
                    material: t.material.to_material(&self.textures, &self.textures_data),
                    transparent: t.transparent,
                    cast_shadows: t.cast_shadows,
                    surface_mats: std::collections::BTreeMap::new(),
                    surface_params: std::collections::BTreeMap::new(),
                    morph_weights: Vec::new(),
                    reflection_probes: Default::default(),
                    reflection_probe_anchor: 0,
                },
                physics: t.physics.map(crate::scene::physics_to_body),
                nav_source: t.nav_source,
                behavior_graph: t
                    .behavior_graph
                    .iter()
                    .filter_map(|p| self.behavior_uid_of(p))
                    .collect(),
                script_params: t.script_params.clone(),
                enabled: t.enabled,
                grass: t.grass.clone(),
                sound_surfaces: t.sound_surfaces.clone(),
                footsteps: t.footsteps.clone(),
                interactable: t.interactable.clone(),

                canvas: t.canvas.clone(),
            }));
        }
        if let Some(t) = inst
            .template
            .groups
            .iter()
            .find(|g| g.id == link.template_id)
        {
            let local = trs(
                vec3(t.pos[0], t.pos[1], t.pos[2]),
                vec3(t.rot_x, t.rot_y, t.rot_z),
                vec3(t.scale[0], t.scale[1], t.scale[2]),
            );
            let world_local = if t.parent.is_none() {
                itr * local
            } else {
                local
            };
            return Some(EntityValue::Group(GroupNode {
                id: sid,
                name: t.name.clone(),
                tags: t.tags.clone(),
                parent: t
                    .parent
                    .map(|p| crate::scene::derived_id(inst.instance_id, p)),
                local: world_local,
                transform: world_local,
                prev_transform: world_local,
                behavior_graph: t
                    .behavior_graph
                    .iter()
                    .filter_map(|p| self.behavior_uid_of(p))
                    .collect(),
                script_params: t.script_params.clone(),
                canvas: t.canvas.clone(),
                spline: t.spline.clone(),
                reflection_plane: t.reflection_plane.clone(),
            }));
        }
        if let Some(t) = inst
            .template
            .lights
            .iter()
            .find(|l| l.id == link.template_id)
        {
            let local =
                Mat4::from_translation(itr.transform_point3(vec3(t.pos[0], t.pos[1], t.pos[2])));
            return Some(EntityValue::Light(PointLight {
                id: sid,
                name: t.name.clone(),
                tags: t.tags.clone(),
                parent: None,
                local,
                transform: local,
                color: vec3(t.color[0], t.color[1], t.color[2]),
                intensity: t.intensity,
                radius: t.radius,
                pulse: 1.0,
                spot: compose_template_spot(t.spot, itr),
                cast_shadows: t.cast_shadows,
                behavior_graph: t
                    .behavior_graph
                    .iter()
                    .filter_map(|p| self.behavior_uid_of(p))
                    .collect(),
                script_params: t.script_params.clone(),
            }));
        }
        if let Some(t) = inst
            .template
            .decals
            .iter()
            .find(|d| d.id == link.template_id)
        {
            let c = itr.transform_point3(vec3(t.center[0], t.center[1], t.center[2]));
            let snapshot = stain(
                c,
                t.diameter,
                vec3(t.color[0], t.color[1], t.color[2]),
                t.alpha,
                t.roughness,
            );
            return Some(EntityValue::Decal(crate::world::DecalNode {
                id: sid,
                tags: t.tags.clone(),
                parent: None,
                local: snapshot.model,
                snapshot,
                material: t.material.clone(),
            }));
        }
        if let Some(t) = inst
            .template
            .audio
            .iter()
            .find(|a| a.id == link.template_id)
        {
            let pos = if t.parent.is_some() {
                vec3(t.pos[0], t.pos[1], t.pos[2])
            } else {
                itr.transform_point3(vec3(t.pos[0], t.pos[1], t.pos[2]))
            };
            let local = Mat4::from_translation(pos);
            return Some(EntityValue::Emitter(AudioEmitter {
                id: sid,
                name: t.name.clone(),
                tags: t.tags.clone(),
                buffer: t.buffer.clone(),
                bus: t.bus.clone(),
                parent: t
                    .parent
                    .map(|p| crate::scene::derived_id(inst.instance_id, p)),
                local,
                transform: local,
                gain: t.gain,
                pitch: t.pitch,
                looping: t.looping,
                reference_distance: t.reference_distance,
                max_distance: t.max_distance,
                send_reverb: t.send_reverb,
                send_echo: t.send_echo,
                occlusion: t.occlusion,
            }));
        }
        if let Some(t) = inst
            .template
            .particles
            .iter()
            .find(|p| p.id == link.template_id)
        {
            let pos = if t.parent.is_some() {
                vec3(t.pos[0], t.pos[1], t.pos[2])
            } else {
                itr.transform_point3(vec3(t.pos[0], t.pos[1], t.pos[2]))
            };
            let local = Mat4::from_translation(pos);
            return Some(EntityValue::Particles(ParticlesNode {
                id: sid,
                name: t.name.clone(),
                tags: t.tags.clone(),
                parent: t
                    .parent
                    .map(|p| crate::scene::derived_id(inst.instance_id, p)),
                local,
                transform: local,
                params: t.params.clone(),
            }));
        }
        None
    }

    /// Шаблон из живого контента инстанса («что легло бы в файл»):
    /// сущности авторуются, id/parent/attach ремапятся в пространство
    /// шаблона, свет/декали/бездомные эмиттеры переводятся в локаль
    /// шаблона. Чистая функция над миром — тестируется без записи диска.
    pub(crate) fn instance_content_scene(&self, inst: &PrefabInstance) -> SceneData {
        let itr_inv = self.instance_trs(inst.instance_id).inverse();
        let id2tid = |sid: u64| -> u64 {
            self.prefab_links
                .get(&sid)
                .filter(|l| l.instance_id == inst.instance_id)
                .map(|l| l.template_id)
                .unwrap_or(sid)
        };
        let remap_parents = |p: Option<u64>, map: &std::collections::HashMap<u64, u64>| {
            p.and_then(|x| map.get(&x).copied())
        };
        let mut map: std::collections::HashMap<u64, u64> = std::collections::HashMap::new();
        for sid in &inst.entity_ids {
            map.insert(*sid, id2tid(*sid));
        }
        let mut objects = Vec::new();
        let mut groups = Vec::new();
        let mut lights = Vec::new();
        let mut decals = Vec::new();
        let mut audio = Vec::new();
        let mut particles = Vec::new();
        for sid in &inst.entity_ids {
            // Объекты (поддерево целиком, родители ремапятся).
            if let Some(idx) = self.instances.iter().position(|o| o.id == *sid) {
                if let Some(mut o) = crate::scene::author_object(self, idx) {
                    o.id = map[&o.id];
                    o.parent = remap_parents(o.parent, &map);
                    // Корень: в шаблон идёт его ШАБЛОННАЯ локаль (itr⁻¹ ∘
                    // root.world), не мировой трансформ — пивот/масштаб
                    // корня не размазываются по инстансам при apply.
                    if *sid == inst.root_entity {
                        let root_world = self.instances[idx].instance.transform;
                        let (p, rot, s) = crate::scene::decompose_trs(itr_inv * root_world);
                        o.pos = [
                            crate::scene::trim_zero(p.x),
                            crate::scene::trim_zero(p.y),
                            crate::scene::trim_zero(p.z),
                        ];
                        o.rot_x = crate::scene::trim_zero(rot.x);
                        o.rot_y = crate::scene::trim_zero(rot.y);
                        o.rot_z = crate::scene::trim_zero(rot.z);
                        o.scale = [s.x, s.y, s.z];
                    }
                    objects.push(o);
                }
                continue;
            }
            // Пустышки (этап 20): безродительским — шаблонная локаль
            // (itr⁻¹ ∘ мир), с родителем — локаль как есть.
            if let Some(gi) = self.groups.iter().position(|g| g.id == *sid) {
                if let Some(mut a) = crate::scene::author_group(self, gi) {
                    a.id = map[&a.id];
                    a.parent = remap_parents(a.parent, &map);
                    if a.parent.is_none() {
                        let w = self.groups[gi].transform;
                        let (p, rot, sc) = crate::scene::decompose_trs(itr_inv * w);
                        a.pos = [
                            crate::scene::trim_zero(p.x),
                            crate::scene::trim_zero(p.y),
                            crate::scene::trim_zero(p.z),
                        ];
                        a.rot_x = crate::scene::trim_zero(rot.x);
                        a.rot_y = crate::scene::trim_zero(rot.y);
                        a.rot_z = crate::scene::trim_zero(rot.z);
                        a.scale = [sc.x, sc.y, sc.z];
                    }
                    groups.push(a);
                }
                continue;
            }
            // Свет: позиция — обратно в локаль шаблона.
            if let Some(l) = self.lights.iter().find(|l| l.id == *sid) {
                let mut a = crate::scene::author_light(self, l);
                let p = itr_inv.transform_point3(l.position());
                a.pos = [
                    crate::scene::trim_zero(p.x),
                    crate::scene::trim_zero(p.y),
                    crate::scene::trim_zero(p.z),
                ];
                a.id = map[&a.id];
                lights.push(a);
                continue;
            }
            // Декали.
            if let Some(di) = self.decals.iter().position(|d| d.id == *sid) {
                if let Some(mut d) = crate::scene::author_decal(self, di) {
                    let p = itr_inv.transform_point3(vec3(d.center[0], d.center[1], d.center[2]));
                    d.center = [
                        crate::scene::trim_zero(p.x),
                        crate::scene::trim_zero(p.y),
                        crate::scene::trim_zero(p.z),
                    ];
                    d.id = map[&d.id];
                    decals.push(d);
                }
                continue;
            }
            // Эмиттеры: attach хранит локальный offset — не вычитается.
            if let Some(e) = self.emitters.iter().find(|e| e.id == *sid) {
                let mut a = crate::scene::author_emitter(e);
                if e.parent.is_none() {
                    let p = itr_inv.transform_point3(e.position());
                    a.pos = [
                        crate::scene::trim_zero(p.x),
                        crate::scene::trim_zero(p.y),
                        crate::scene::trim_zero(p.z),
                    ];
                }
                a.id = map[&a.id];
                a.parent = remap_parents(a.parent, &map);
                audio.push(a);
                continue;
            }
            // Частицы (этап 17): та же семантика attach, что у эмиттеров.
            if let Some(pn) = self.particles.iter().find(|p| p.id == *sid) {
                let mut a = crate::scene::author_particles(pn);
                if pn.parent.is_none() {
                    let p = itr_inv.transform_point3(pn.position());
                    a.pos = [
                        crate::scene::trim_zero(p.x),
                        crate::scene::trim_zero(p.y),
                        crate::scene::trim_zero(p.z),
                    ];
                }
                a.id = map[&a.id];
                a.parent = remap_parents(a.parent, &map);
                particles.push(a);
            }
        }
        crate::scene::content_scene(
            inst.name.clone(),
            objects,
            lights,
            decals,
            audio,
            particles,
            groups,
            // Камеры в шаблоны префабов не попадают (спавн их не поднимает).
            Vec::new(),
        )
    }

    /// Применить инстанс к префабу без записи файла: патчи снимаются,
    /// кэш шаблона := живой контент. Тестируемое ядро apply.
    pub fn prepare_instance_apply(
        &mut self,
        i: usize,
    ) -> Result<(Vec<PrefabInstance>, Vec<PrefabInstance>), String> {
        let inst = self
            .prefab_instances
            .get(i)
            .ok_or("инстанс не найден")?
            .clone();
        let before = self.prefab_instances.clone();
        let template = self.instance_content_scene(&inst);

        // Инстанс теперь совпадает с файлом — патчи сняты, кэш обновлён.
        if let Some(slot) = self.prefab_instances.get_mut(i) {
            slot.patches = Vec::new();
            slot.template = template;
        }
        self.rebuild_prefab_links();
        self.touch();
        let after = self.prefab_instances.clone();
        Ok((before, after))
    }

    /// Применить инстанс к префабу («Apply all», Flax): живой контент
    /// вписывается в шаблон (id нод — шаблонные, патчи впечатываются),
    /// файл .gesp перезаписывается, патчи инстанса снимаются — он теперь
    /// совпадает с файлом. Правка списка инстансов возвращается для
    /// undo-команды; запись файла в историю не попадает (как Ctrl+S).
    pub fn apply_instance_to_prefab(
        &mut self,
        i: usize,
    ) -> Result<(Vec<PrefabInstance>, Vec<PrefabInstance>), String> {
        let source_path = self
            .prefab_instances
            .get(i)
            .ok_or("инстанс не найден")?
            .source_path
            .clone();
        let (before, after) = self.prepare_instance_apply(i)?;
        // Шаблон перезаписывается живым контентом (патчи уже впечатаны).
        let template = &after.get(i).ok_or("инстанс не найден")?.template;
        let disk = std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join(&source_path);
        template
            .save_ges(disk.to_str().unwrap_or(&source_path), Some(&self.assets))
            .map_err(|e| format!("запись «{source_path}»: {e}"))?;
        log::info!("инстанс применён к префабу «{source_path}»");
        Ok((before, after))
    }

    /// Создать префаб из поддерева объекта: авторский снимок живых сущностей
    /// (id нод = текущие scene-id), запись assets/prefabs/<имя>.gesp с
    /// meta-uid. Возвращает путь относительно assets/.
    pub fn create_prefab_from(&mut self, root_idx: usize, name: &str) -> Result<String, String> {
        let root_id = self.instances.get(root_idx).ok_or("индекс вне сцены")?.id;
        self.create_node_prefab(root_id, name)
    }

    pub(crate) fn create_node_prefab(&mut self, root_id: u64, name: &str) -> Result<String, String> {
        // Поддерево: корень + потомки в порядке дерева (родители раньше
        // детей — файл читается рекурсивно, порядок важен).
        let mut ids = vec![root_id];
        loop {
            let mut grew = false;
            for o in &self.instances {
                if !ids.contains(&o.id) && o.parent.is_some_and(|p| ids.contains(&p)) {
                    ids.push(o.id);
                    grew = true;
                }
            }
            for g in &self.groups {
                if !ids.contains(&g.id) && g.parent.is_some_and(|p| ids.contains(&p)) {
                    ids.push(g.id);
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        let objects: Vec<_> = ids
            .iter()
            .filter_map(|id| self.index_of_id(*id))
            .filter_map(|i| crate::scene::author_object(self, i))
            .collect();
        let groups: Vec<_> = ids
            .iter()
            .filter_map(|id| self.groups.iter().position(|g| g.id == *id))
            .filter_map(|i| crate::scene::author_group(self, i))
            .collect();
        if objects.is_empty() && groups.is_empty() {
            return Err("поддерево не авторовалось".into());
        }
        let scene = crate::scene::content_scene(
            name.to_string(),
            objects,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            groups,
            // Камеры в префаб-шаблоны не попадают (спавн их не поднимает).
            Vec::new(),
        );
        // Имя файла: пробелы и разделители → '_'.
        let safe: String = name
            .trim()
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let rel = format!("prefabs/{safe}.gesp");
        let dir = std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join("prefabs");
        std::fs::create_dir_all(&dir).map_err(|e| format!("prefabs/: {e}"))?;
        let disk = dir.join(format!("{safe}.gesp"));
        scene
            .save_ges(disk.to_str().unwrap_or(&rel), Some(&self.assets))
            .map_err(|e| format!("запись «{rel}»: {e}"))?;
        // uid-паспорт нового ассета + рескан реестра.
        if let Some(kind) = crate::asset_ids::meta_kind_of(&format!("{safe}.gesp")) {
            crate::asset_ids::ensure_uid(&disk, kind);
            self.assets
                .rescan(std::path::Path::new(crate::asset_ids::ASSETS_ROOT));
        }
        log::info!(
            "префаб «{name}» записан в {rel} ({} нод)",
            scene.objects.len()
        );
        Ok(rel)
    }
}
