//! Префабы (этап 14b): спавн из шаблона, диффы патчей,
//! apply/revert, create_prefab_from, перестройка связей.
//!
//! (этап R4: механический вынос из world.rs без изменения логики)

use super::*;

pub(crate) mod graph;
#[cfg(test)]
mod graph_tests;
mod materialize;
mod create;
mod packed;
pub(super) use packed::PackedSlots;
#[cfg(test)]
mod packed_tests;
pub(crate) mod propagate;
#[cfg(test)]
mod propagate_tests;

#[cfg(test)]
mod revert_tests;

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

fn retain_unloaded_scripts(live: &mut Vec<String>, authored: &[String], world: &World) {
    for (index,path) in authored.iter().enumerate() {
        if !world.behavior_graph_paths.values().any(|p| p==path) && !live.contains(path) {
            live.insert(index.min(live.len()), path.clone());
        }
    }
}

fn retain_missing_material_refs(world: &World, live: &mut crate::scene::SceneMaterial, old: &crate::scene::SceneMaterial) {
    macro_rules! keep_missing { ($field:ident,$loaded:expr) => {
        if live.$field.is_none() && old.$field.as_deref().is_some_and(|p| !($loaded)(p)) {
            live.$field.clone_from(&old.$field);
        }
    }; }
    keep_missing!(material, |p:&str| world.material_paths.values().any(|v| v==p));
    keep_missing!(shader, |p:&str| world.assets.uid_of(p).is_some() && crate::asset_mounts::resolve_rel(p).is_some_and(|path| path.is_file()));
    keep_missing!(texture, |p:&str| world.textures.id_of(p).is_some());
    keep_missing!(texture_emissive, |p:&str| world.textures.id_of(p).is_some());
    keep_missing!(texture_normal, |p:&str| world.textures_data.id_of(p).is_some());
    keep_missing!(texture_mr, |p:&str| world.textures_data.id_of(p).is_some());
    keep_missing!(texture_height, |p:&str| world.textures_data.id_of(p).is_some());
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
        self.spawn_prefab_ref_reserved(instance_id, source, name, instance_trs, patches, None)
    }

    pub(super) fn spawn_prefab_ref_reserved(
        &mut self,
        instance_id: u64,
        source: &GesRef,
        name: &str,
        instance_trs: Mat4,
        patches: &[GesPatch],
        reserved_holders: Option<&std::collections::HashSet<u64>>,
    ) -> Result<u64, String> {
        let rel = crate::scene::resolve_ref(&self.assets, source);
        let resolved = graph::resolve(&self.assets, source)?;
        let template = resolved.template;
        let uid = if source.uid != 0 {
            source.uid
        } else {
            self.assets.uid_of(&rel).unwrap_or(0)
        };
        let id = self.try_spawn_prefab_from_template_reserved(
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
            reserved_holders,
        )?;
        let index = self.instance_index(id).expect("successful prefab spawn installs its record");
        self.prefab_instances[index].source_bytes = Some(resolved.source_bytes);
        self.prefab_instances[index].source_dependencies = resolved.dependencies;
        self.prefab_reload.invalidate_index();
        Ok(id)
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
        let resolved = graph::resolve(&self.assets, &source)?;
        self.spawn_gameplay_template(&rel, &resolved.template, position)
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
        let instance_id = self.try_spawn_prefab_from_template(
            new_scene_id(),
            rel,
            uid,
            rel.to_string(),
            template,
            &[],
            Mat4::from_translation(position),
        )?;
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
                    && !Self::add_play_object_body(&self.meshes, physics, object, Some(&self.project))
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
    #[cfg(test)]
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
        self.try_spawn_prefab_from_template(instance_id, name, source_uid, source_path, template, patches, instance_trs)
            .expect("valid prefab test fixture")
    }

    pub(crate) fn try_spawn_prefab_from_template(
        &mut self,
        instance_id: u64,
        name: &str,
        source_uid: u64,
        source_path: String,
        template: &SceneData,
        patches: &[GesPatch],
        instance_trs: Mat4,
    ) -> Result<u64, String> {
        self.try_spawn_prefab_from_template_reserved(
            instance_id, name, source_uid, source_path, template, patches, instance_trs, None,
        )
    }

    fn try_spawn_prefab_from_template_reserved(
        &mut self,
        instance_id: u64,
        name: &str,
        source_uid: u64,
        source_path: String,
        template: &SceneData,
        patches: &[GesPatch],
        instance_trs: Mat4,
        reserved_holders: Option<&std::collections::HashSet<u64>>,
    ) -> Result<u64, String> {
        let mut content = template.clone();
        content.apply_spawn_patches(patches, &self.assets)?;

        // Validate every ID before loading assets or mutating any live pool.
        let derived: Vec<_> = content.prefab_template_ids()
            .map(|tid| (crate::scene::derived_id(instance_id, tid), tid))
            .collect();
        if let Some(reserved) = reserved_holders {
            if let Some(&(id, tid)) = derived.iter().find(|(id, _)| reserved.contains(id)) {
                return Err(format!("префаб: ID {id} ноды {tid} экземпляра {instance_id} зарезервирован для экземпляра сцены"));
            }
        }
        self.validate_prefab_spawn_ids(instance_id, &derived)?;
        let id_map: std::collections::HashMap<_, _> =
            derived.iter().map(|&(sid, tid)| (tid, sid)).collect();
        self.ensure_template_assets(&content);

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
        self.materialize_prefab_subset(&content, instance_trs, &id_map, false);
        let root_entity = content.objects.iter().find(|n| n.parent.is_none()).map(|n| id_map[&n.id])
            .or_else(|| content.groups.iter().find(|n| n.parent.is_none()).map(|n| id_map[&n.id])).unwrap_or(0);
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
        self.prefab_reload.invalidate_index();
        self.prefab_instances.push(PrefabInstance {
            instance_id,
            name: name.to_string(),
            source_uid,
            source_path,
            patches: patches.to_vec(),
            source_bytes: None,
            source_dependencies: Default::default(),
            spawn_transform: instance_trs,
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
        Ok(instance_id)
    }

    fn validate_prefab_spawn_ids(&self, instance_id: u64, derived: &[(u64, u64)]) -> Result<(), String> {
        let mut incoming = std::collections::HashSet::with_capacity(derived.len() + 1);
        if instance_id == 0 {
            return Err("префаб: нулевой ID экземпляра".into());
        }
        incoming.insert(instance_id);
        for &(id, template_id) in derived {
            if template_id == 0 {
                return Err(format!("префаб: нулевой ID ноды шаблона экземпляра {instance_id}"));
            }
            if id == 0 || !incoming.insert(id) {
                return Err(format!("префаб: конфликт ID {id} внутри экземпляра {instance_id}"));
            }
        }
        let occupied = self.instances.iter().map(|n| n.id)
            .chain(self.groups.iter().map(|n| n.id))
            .chain(self.cameras.iter().map(|n| n.id))
            .chain(self.lights.iter().map(|n| n.id))
            .chain(self.emitters.iter().map(|n| n.id))
            .chain(self.particles.iter().map(|n| n.id))
            .chain(self.decals.iter().map(|n| n.id))
            .chain(self.post_volumes.iter().map(|n| n.id))
            .chain(self.fog_volume_nodes.iter().map(|n| n.id))
            .chain(self.reflection_probe_nodes.iter().map(|n| n.id))
            .chain(self.scene_scatter.iter().map(|field| field.owner.id))
            .chain(self.prefab_instances.iter().map(|n| n.instance_id))
            .chain(self.unresolved_prefab_ids());
        if let Some(id) = occupied.into_iter().find(|id| incoming.contains(id)) {
            return Err(format!("префаб: ID {id} экземпляра {instance_id} уже занят в сцене"));
        }
        Ok(())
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

    /// Asset identity for a serialized slot; read-only, including missing assets.
    pub(crate) fn authored_component_graph_uid(path: &str) -> u64 {
        super::object_components::missing_component_graph_uid(path)
    }

    /// Пересобрать карту связей из списка инстансов (после структурного
    /// undo/redo — связи деривируются, снапшотить их не нужно).
    pub fn rebuild_prefab_links(&mut self) {
        self.prefab_reload.invalidate_index();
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
        let Some(root_world) = root_world else { return inst.spawn_transform; };
        let template_id = self.prefab_links.get(&inst.root_entity).map(|link| link.template_id);
        let is_root = |id| template_id.map_or_else(
            || crate::scene::derived_id(instance_id, id) == inst.root_entity,
            |template| template == id,
        );
        // An explicit root-transform patch belongs to the source, not the placement.
        let mut effective;
        let src = if inst.patches.iter().any(|p| matches!(p, GesPatch::Set { node, prop, .. } if is_root(*node) && prop.starts_with("transform."))) {
            effective = inst.template.clone();
            effective.apply_patches(&inst.patches, &self.assets);
            &effective
        } else { &inst.template };
        let root_trs = src.objects.iter().find(|n| is_root(n.id))
            .map(|n| (n.pos, [n.rot_x,n.rot_y,n.rot_z], n.scale))
            .or_else(|| src.groups.iter().find(|n| is_root(n.id))
                .map(|n| (n.pos, [n.rot_x,n.rot_y,n.rot_z], n.scale)));
        let local = root_trs.map_or(Mat4::IDENTITY, |(p,r,s)| trs(p.into(),r.into(),s.into()));
        if local.determinant().abs() < 1e-12 { return inst.spawn_transform; }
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
                let ids = self.prefab_template_ids(inst);
                a.gameplay = crate::scene::remap_gameplay_entities(&a.gameplay, &ids);
                crate::scene::remap_script_params(&mut a.script_params, &ids);
                a.refl_probe_anchor = a.refl_probe_anchor.map(|id| ids.get(&id).copied().unwrap_or(id));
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
                crate::scene::remap_script_params(&mut a.script_params, &self.prefab_template_ids(inst));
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
                let a = self.prefab_author_light(l, self.instance_trs(link.instance_id).inverse(), &self.prefab_template_ids(inst));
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
                let a = self.prefab_author_decal(d, self.instance_trs(link.instance_id).inverse(), &self.prefab_template_ids(inst));
                crate::scene::diff_decal(t, &a)
            }
            EntityValue::Emitter(e) => {
                // Added audio is authored by a structural Add, not by the base source.
                // Diff its later edits against that leaf, never against its current Set overrides.
                let mut structure;
                let t = if let Some(t) = inst.template.audio.iter().find(|x| x.id == link.template_id) {
                    t
                } else {
                    structure = inst.template.clone();
                    let ops: Vec<_> = inst.patches.iter()
                        .filter(|p| !matches!(p, crate::scene::GesPatch::Set { .. })).cloned().collect();
                    if structure.apply_spawn_patches(&ops, &self.assets).is_err() { return Vec::new(); }
                    let Some(t) = structure.audio.iter().find(|x| x.id == link.template_id) else {return Vec::new()};
                    t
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
    pub(crate) fn template_entity_value(&mut self, link: PrefabLink) -> Option<EntityValue> {
        self.prefab_entity_from_revision(link, None)
    }

    /// Materialize a single node from the base or an effective override revision.
    pub(crate) fn prefab_entity_from_revision(&mut self, link: PrefabLink, revision: Option<&SceneData>) -> Option<EntityValue> {
        let inst = self
            .prefab_instances
            .iter()
            .find(|i| i.instance_id == link.instance_id)?;
        let tmpl = revision.unwrap_or(&inst.template);
        let itr = self.instance_trs(link.instance_id);
        let sid = crate::scene::derived_id(inst.instance_id, link.template_id);
        if let Some(t) = tmpl
            .objects
            .iter()
            .find(|o| o.id == link.template_id)
        {
            let object = t.clone();
            let id_map = inst.template_id_map();
            let mut value = self.materialize_prefab_object(&object, itr, &id_map);
            // Morph weights come from the live animation, not SceneObject/.gesp.
            if let Some(current) = self.index_of_id(sid).map(|i| &self.instances[i]) {
                if current.instance.mesh == value.instance.mesh {
                    value.instance.morph_weights.clone_from(&current.instance.morph_weights);
                }
            }
            return Some(EntityValue::Object(value));
        }
        if let Some(t) = tmpl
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
                script_params: materialize::instance_script_params(&t.script_params, &inst.template_id_map()),
                canvas: t.canvas.clone(),
                spline: t.spline.clone(),
                reflection_plane: t.reflection_plane.clone(),
            }));
        }
        if let Some(t) = tmpl
            .lights
            .iter()
            .find(|l| l.id == link.template_id)
        {
            let (local, spot) = materialize::prefab_light_local(t, itr);
            return Some(EntityValue::Light(PointLight {
                id: sid,
                name: t.name.clone(),
                tags: t.tags.clone(),
                parent: t.parent.map(|id| crate::scene::derived_id(inst.instance_id, id)),
                local,
                transform: local,
                color: vec3(t.color[0], t.color[1], t.color[2]),
                intensity: t.intensity,
                radius: t.radius,
                pulse: 1.0,
                spot,
                cast_shadows: t.cast_shadows,
                behavior_graph: t
                    .behavior_graph
                    .iter()
                    .filter_map(|p| self.behavior_uid_of(p))
                    .collect(),
                script_params: materialize::instance_script_params(&t.script_params, &inst.template_id_map()),
            }));
        }
        if let Some(t) = tmpl
            .decals
            .iter()
            .find(|d| d.id == link.template_id)
        {
            let parent = t.parent.map(|id| crate::scene::derived_id(inst.instance_id, id));
            return Some(EntityValue::Decal(materialize::prefab_decal(t, itr, sid, parent)));
        }
        if let Some(t) = tmpl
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
                source: t.source,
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
        if let Some(t) = tmpl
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
    fn prefab_template_ids(&self, inst: &PrefabInstance) -> std::collections::HashMap<u64, u64> {
        inst.entity_ids.iter().filter_map(|&id| {
            let link = self.prefab_links.get(&id)?;
            (link.instance_id == inst.instance_id).then_some((id, link.template_id))
        }).collect()
    }

    fn prefab_author_light(&self, light: &PointLight, inv: Mat4, ids: &HashMap<u64,u64>) -> crate::scene::SceneLight {
        let mut a = crate::scene::author_light(self, light);
        if light.parent.is_none() {
            a.pos = inv.transform_point3(light.local.w_axis.truncate()).to_array().map(crate::scene::trim_zero);
            a.spot = a.spot.and_then(|spot| compose_template_spot(Some(spot), inv))
                .map(|s| crate::scene::SceneSpot { yaw:s.yaw,pitch:s.pitch,angle:s.angle_deg,soft:s.softness });
        }
        a.parent = light.parent.and_then(|p| ids.get(&p).copied());
        crate::scene::remap_script_params(&mut a.script_params, ids);
        a
    }

    fn prefab_author_decal(&self, d:&DecalNode, inv:Mat4, ids:&HashMap<u64,u64>) -> crate::scene::SceneDecal {
        let local = if d.parent.is_none() {inv*d.local} else {d.local};
        let (p,r,s) = crate::scene::decompose_trs(local);
        crate::scene::SceneDecal { id:d.id,tags:d.tags.clone(),parent:d.parent.and_then(|p| ids.get(&p).copied()),
            center:p.to_array().map(crate::scene::trim_zero),rot:r.to_array().map(crate::scene::trim_zero),
            diameter:crate::scene::trim_zero(s.x),color:d.snapshot.color.to_array(),alpha:d.snapshot.alpha,
            roughness:d.snapshot.roughness,material:d.material.clone() }
    }

    pub(crate) fn instance_content_scene(&self, inst: &PrefabInstance) -> SceneData {
        let itr_inv = self.instance_trs(inst.instance_id).inverse();
        let map = self.prefab_template_ids(inst);
        let remap_parents = |p: Option<u64>, ids: &std::collections::HashMap<u64, u64>| {
            p.and_then(|x| ids.get(&x).copied())
        };
        let mut content = inst.template.clone();
        content.apply_patches(&inst.patches, &self.assets);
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
                    o.gameplay = crate::scene::remap_gameplay_entities(&o.gameplay, &map);
                    crate::scene::remap_script_params(&mut o.script_params, &map);
                    if let Some(anchor) = o.refl_probe_anchor.as_mut() {
                        if let Some(tid) = map.get(anchor) { *anchor = *tid; }
                    }
                    // If the runtime cannot instantiate an authored resource, do not erase it on Apply.
                    if let Some(t) = content.objects.iter().find(|t| t.id == o.id) {
                        retain_unloaded_scripts(&mut o.behavior_graph, &t.behavior_graph, self);
                        // Preserve original asset refs when the dependency is missing in this session.
                        if self.meshes.id_of(&t.mesh).is_none() { o.mesh.clone_from(&t.mesh); }
                        retain_missing_material_refs(self, &mut o.material, &t.material);
                        for authored in &t.surfaces {
                            match o.surfaces.iter_mut().find(|s| s.index == authored.index) {
                                Some(live) => retain_missing_material_refs(self, &mut live.material,&authored.material),
                                None => o.surfaces.push(authored.clone()),
                            }
                        }
                        o.grass = o.grass.or_else(|| t.grass.clone());
                        o.scatter = o.scatter.or_else(|| t.scatter.clone());
                        if self.animators.iter().all(|a| a.instance != idx) {
                            o.animation.clone_from(&t.animation);
                        }
                        // A skinned mesh can have a valid Animator even when just one
                        // authored dependency failed to load; preserve each failure independently.
                        macro_rules! keep_failed_ref {
                            ($field:ident, $paths:ident, $assets:ident) => {
                                if o.$field.is_none() && t.$field.as_ref().is_some_and(|r|
                                    !self.$assets.contains_key(&r.uid)
                                    && !self.$paths.iter().any(|(id,p)| p == &r.path && self.$assets.contains_key(id))) {
                                    o.$field.clone_from(&t.$field);
                                }
                            };
                        }
                        keep_failed_ref!(animation_nla,nla_paths,nla_assets);
                        keep_failed_ref!(animation_machine,machine_paths,machines);
                        keep_failed_ref!(skeleton,skeleton_paths,skeleton_assets);
                    }
                    o.parent = remap_parents(o.parent, &map);
                    // Корень: в шаблон идёт его ШАБЛОННАЯ локаль (itr⁻¹ ∘
                    // root.world), не мировой трансформ — пивот/масштаб
                    // корня не размазываются по инстансам при apply.
                    if o.parent.is_none() {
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
                    if let Some(t) = content.groups.iter().find(|g| g.id == a.id) {
                        retain_unloaded_scripts(&mut a.behavior_graph, &t.behavior_graph, self);
                    }
                    crate::scene::remap_script_params(&mut a.script_params, &map);
                    groups.push(a);
                }
                continue;
            }
            // Свет: позиция — обратно в локаль шаблона.
            if let Some(l) = self.lights.iter().find(|l| l.id == *sid) {
                let mut a = self.prefab_author_light(l, itr_inv, &map);
                a.id = map[sid];
                if let Some(t) = content.lights.iter().find(|t| t.id == a.id) {
                    retain_unloaded_scripts(&mut a.behavior_graph, &t.behavior_graph, self);
                }
                lights.push(a);
                continue;
            }
            // Декали.
            if let Some(d) = self.decals.iter().find(|d| d.id == *sid) {
                let mut authored = self.prefab_author_decal(d, itr_inv, &map);
                authored.id = map[sid];
                decals.push(authored);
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
        // Keep scene-level data and unsupported node types from the authored template.
        // Overwrite only the collections materialized by spawn.
        content.objects = objects;
        content.groups = groups;
        content.lights = lights;
        content.decals = decals;
        content.audio = audio;
        content.particles = particles;
        for (&sid, &tid) in &map {
            match self.deformable_scene.get(&sid) {
                Some(component) => {
                    let mut authored = component.clone();
                    for attachment in &mut authored.attachments {
                        if let Some(&target) = map.get(&attachment.target_entity) {
                            attachment.target_entity = target;
                        }
                    }
                    content.deformables.insert(tid, authored);
                }
                None => { content.deformables.remove(&tid); }
            }
        }
        content
    }

    /// Применить инстанс к префабу без записи файла: патчи снимаются,
    /// кэш шаблона := живой контент. Тестируемое ядро apply.
    #[cfg(test)]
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

    /// Создать префаб из поддерева объекта: авторский снимок живых сущностей
    /// (id нод = текущие scene-id), запись assets/prefabs/<имя>.gesp с
    /// meta-uid. Возвращает путь относительно assets/.
    pub fn create_prefab_from(&mut self, root_idx: usize, name: &str) -> Result<String, String> {
        let root_id = self.instances.get(root_idx).ok_or("индекс вне сцены")?.id;
        self.create_node_prefab(root_id, name)
    }

    pub(crate) fn create_node_prefab(&mut self, root_id: u64, name: &str) -> Result<String, String> {
        self.create_hierarchy_prefab_in(&[root_id], name, std::path::Path::new(crate::asset_ids::ASSETS_ROOT))
    }
}

#[cfg(test)]
mod apply_tests;

mod apply_transaction;
mod property;
mod apply_document;
pub(crate) use apply_transaction::PrefabApplyTransaction;

#[cfg(test)]
mod create_tests;
