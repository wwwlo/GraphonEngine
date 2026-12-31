//! Аддитивная загрузка сцен (мультисцена, МС-2): слияние временного мира
//! аддитивной сцены в живой мир базовой.
//!
//! Контент аддитивной сцены строится обычным `from_scene_in` (префабы,
//! шейдеры, материалы, аниматоры — вся логика спавна переиспользуется),
//! затем переносится сюда: библиотеки сливаются по именам с ремапом
//! слоёв/мешей, сущности дописываются в коллекции, uid-ключевые реестры
//! ассетов — insert-if-absent. Мир-настройки (солнце/небо/туман/пост/
//! физика/глобальное аудио/туманные объёмы) НЕ переносятся — они активной
//! сцены (решение 2 плана мультисцены); исходные настройки неактивной
//! сцены хранит реестр сессии и пишет их обратно при сохранении.

use super::*;
use graphon_render::mesh::MeshId;

impl World {
    /// Принять аддитивную сцену (временный мир) в живой мир. Возвращает
    /// id принятых сущностей — реестр сцены сессии (`LoadedScene`).
    pub fn adopt_scene_additive(&mut self, additive: World) -> Vec<u64> {
        self.adopt_scene_content(additive, false)
    }

    pub(super) fn adopt_scene_content(&mut self, mut additive: World, streaming: bool) -> Vec<u64> {
        // Библиотеки: слияние по именам + таблицы ремапа. Процедурные
        // слоты/белый слой совпадают по имени — ремап даёт тождество.
        let mesh_remap = std::sync::Arc::make_mut(&mut self.meshes).merge_from(&additive.meshes);
        let tex_remap = std::sync::Arc::make_mut(&mut self.textures).merge_from(&additive.textures);
        let data_remap =
            std::sync::Arc::make_mut(&mut self.textures_data).merge_from(&additive.textures_data);
        std::sync::Arc::make_mut(&mut self.audio_buffers).merge_from(&additive.audio_buffers);
        self.sg_envs
            .borrow_mut()
            .merge_from(&additive.sg_envs.borrow());

        // Реестры ассетов по uid: один файл — один uid — одно содержимое,
        // insert-if-absent достаточно.
        for (uid, g) in additive.behavior_graphs {
            self.behavior_graphs.entry(uid).or_insert(g);
        }
        for (uid, p) in additive.behavior_graph_paths {
            self.behavior_graph_paths.entry(uid).or_insert(p);
        }
        // Кривые/градиенты .gecv: та же семантика — один файл, один uid.
        for (uid, c) in additive.curves {
            self.curves.entry(uid).or_insert(c);
        }
        for (uid, p) in additive.curve_paths {
            self.curve_paths.entry(uid).or_insert(p);
        }
        for (uid, g) in additive.shader_graphs {
            self.shader_graphs.entry(uid).or_insert(g);
        }
        for (uid, p) in additive.shader_graph_paths {
            self.shader_graph_paths.entry(uid).or_insert(p);
        }
        for (uid, c) in additive.shader_codes {
            self.shader_codes.entry(uid).or_insert(c);
        }
        for (uid, m) in additive.materials {
            self.materials.entry(uid).or_insert(m);
        }
        for (uid, p) in additive.material_paths {
            self.material_paths.entry(uid).or_insert(p);
        }
        for (uid, m) in additive.decal_materials {
            self.decal_materials.entry(uid).or_insert(m);
        }
        for (uid, p) in additive.decal_material_paths {
            self.decal_material_paths.entry(uid).or_insert(p);
        }
        for (uid, f) in additive.shader_functions {
            self.shader_functions.entry(uid).or_insert(f);
        }
        for (uid, p) in additive.shader_function_paths {
            self.shader_function_paths.entry(uid).or_insert(p);
        }
        // Animation resources are addressed by stable asset UID, not by
        // the additive world's local mesh indices.
        for (uid, v) in additive.nla_assets {
            self.nla_assets.entry(uid).or_insert(v);
        }
        for (uid, v) in additive.nla_paths {
            self.nla_paths.entry(uid).or_insert(v);
        }
        for (uid, v) in additive.machines {
            self.machines.entry(uid).or_insert(v);
        }
        for (uid, v) in additive.machine_paths {
            self.machine_paths.entry(uid).or_insert(v);
        }
        for (uid, v) in additive.skeleton_assets {
            self.skeleton_assets.entry(uid).or_insert(v);
        }
        for (uid, v) in additive.skeleton_paths {
            self.skeleton_paths.entry(uid).or_insert(v);
        }
        // Кэши резолва материалов/параметров описывают прежний состав мира.
        self.material_asset_cache.borrow_mut().clear();
        self.sg_param_cache.borrow_mut().clear();
        self.invalidate_sg_identity_cache();

        // Сущности: дописываем с ремапом ссылок на библиотеки.
        let base_instances = self.instances.len();
        let mut ids = Vec::with_capacity(
            additive.instances.len()
                + additive.groups.len()
                + additive.lights.len()
                + additive.cameras.len()
                + additive.emitters.len()
                + additive.particles.len()
                + additive.decals.len()
                + additive.post_volumes.len(),
        );
        for mut o in additive.instances {
            remap_instance(&mut o, &mesh_remap, &tex_remap, &data_remap);
            ids.push(o.id);
            self.instances.push(o);
        }
        let mut seeds: std::collections::HashSet<_> =
            self.scene_scatter.iter().map(|f| f.seed_id).collect();
        for mut field in additive.scene_scatter {
            remap_instance(&mut field.owner, &mesh_remap, &tex_remap, &data_remap);
            if !seeds.insert(field.seed_id) {
                field.seed_id = field.owner.id;
                while !seeds.insert(field.seed_id) {
                    field.seed_id = crate::scene::new_scene_id();
                }
            }
            ids.push(field.owner.id);
            self.scene_scatter.push(field);
        }
        for g in additive.groups {
            ids.push(g.id);
            self.groups.push(g);
        }
        for l in additive.lights {
            ids.push(l.id);
            self.lights.push(l);
        }
        for c in additive.cameras {
            ids.push(c.id);
            self.cameras.push(c);
        }
        for e in additive.emitters {
            ids.push(e.id);
            self.emitters.push(e);
        }
        for p in additive.particles {
            ids.push(p.id);
            self.particles.push(p);
        }
        for mut d in additive.decals {
            d.snapshot.albedo_layer = tex_remap[d.snapshot.albedo_layer as usize];
            d.snapshot.normal_layer = data_remap[d.snapshot.normal_layer as usize];
            d.snapshot.mr_layer = data_remap[d.snapshot.mr_layer as usize];
            ids.push(d.id);
            self.decals.push(d);
        }
        for v in additive.post_volumes {
            ids.push(v.id);
            self.preload_camera_post_stack(&v.profile.resources.post_stack);
            self.post_volumes.push(v);
        }
        self.sync_local_post_inputs();
        // Аниматоры: индекс инстанса — в индексацию принимающего мира.
        for mut a in additive.animators {
            a.instance += base_instances;
            a.mesh = mesh_remap[a.mesh.0 as usize];
            self.animators.push(a);
        }
        // Джойнты — контент (ссылки на id тел), не мир-настройки:
        // id уже уникальны (мировой used-сет парсера).
        self.physics_joints.extend(additive.physics_joints);
        // Префабы: инстансы и связи (id уникальны мировым used-сетом).
        // Editor scene ownership includes the authored holder, not just expanded children.
        // Streaming ownership tracks real simulation entities instead.
        if !streaming {
            ids.extend(additive.prefab_instances.iter().map(|p| p.instance_id));
            ids.extend(additive.unresolved_prefabs.iter().map(|p| p.record.id));
        }
        self.unresolved_prefabs.extend(additive.unresolved_prefabs);
        self.prefab_reload.invalidate_index();
        self.prefab_instances.extend(additive.prefab_instances);
        self.prefab_links.extend(additive.prefab_links);

        // Капы рендера: предупреждаем, не режем молча (сам рендер берёт
        // первые N — порядок коллекций = порядок загрузки сцен).
        if self.lights.len() > graphon_render::snapshot::MAX_POINT_LIGHTS {
            log::warn!(
                "аддитив: точечных огней {} — рендер вмещает {}",
                self.lights.len(),
                graphon_render::snapshot::MAX_POINT_LIGHTS
            );
        }
        if self.decals.len() > graphon_render::snapshot::MAX_DECALS {
            log::warn!(
                "аддитив: декалей {} — рендер вмещает {}",
                self.decals.len(),
                graphon_render::snapshot::MAX_DECALS
            );
        }

        // Fog volumes are scene-owned entities, for both editor additive loads
        // and streaming. Keep validated density payloads (Arc) and stable IDs.
        ids.extend(additive.fog_volume_nodes.iter().map(|v| v.id));
        self.fog_volume_nodes.append(&mut additive.fog_volume_nodes);
        if streaming {
            ids.extend(additive.reflection_probe_nodes.iter().map(|v| v.id));
            self.reflection_probe_nodes
                .append(&mut additive.reflection_probe_nodes);
            self.probe_volumes.append(&mut additive.probe_volumes);
            for (rel, doc) in additive.ui_src {
                self.ui_src.entry(rel).or_insert(doc);
            }
        }

        // Явный порядок детей (v2): аддитивные корни и дети дописываются
        // (id уникальны мировым used-сетом — ремапа сущностей нет).
        self.child_order.roots.extend(additive.child_order.roots);
        for (p, kids) in additive.child_order.by_parent {
            self.child_order
                .by_parent
                .entry(p)
                .or_default()
                .extend(kids);
        }

        self.store_inactive_planar_bindings(&ids, &additive.planar_material_bindings);
        self.recompute_hierarchy();
        self.touch();
        ids
    }
}

impl World {
    /// Bulk-удаление сущностей по сету id (закрытие сцены, МС-3): все
    /// коллекции чистятся, джойнты/аниматоры/префаб-связи/игровая камера
    /// следуют за выжившими; иерархия пересобирается.
    pub fn remove_entities_by_ids(&mut self, ids: &std::collections::HashSet<u64>) {
        self.inactive_planar_bindings.retain(|id,_| !ids.contains(id));
        self.instances.retain(|o| !ids.contains(&o.id));
        self.scene_scatter.retain(|f| !ids.contains(&f.owner.id));
        self.groups.retain(|g| !ids.contains(&g.id));
        self.lights.retain(|l| !ids.contains(&l.id));
        self.cameras.retain(|c| !ids.contains(&c.id));
        self.emitters.retain(|e| !ids.contains(&e.id));
        self.particles.retain(|p| !ids.contains(&p.id));
        self.decals.retain(|d| !ids.contains(&d.id));
        self.post_volumes.retain(|v| !ids.contains(&v.id));
        self.sync_local_post_inputs();
        self.fog_volume_nodes.retain(|v| !ids.contains(&v.id));
        self.reflection_probe_nodes.retain(|v| !ids.contains(&v.id));
        self.reflection_probe_baked
            .retain(|id, _| !ids.contains(id));
        self.physics_joints
            .retain(|j| !ids.contains(&j.a) && !ids.contains(&j.b));
        self.prefab_instances
            .retain(|p| !ids.contains(&p.instance_id));
        self.unresolved_prefabs.retain(|p| !ids.contains(&p.record.id));
        // Порядок детей (v2): чистим по выжившим (stale-записи и так
        // фильтруются на чтении — тут профилактика роста).
        self.child_order.roots.retain(|id| !ids.contains(id));
        self.child_order.by_parent.retain(|p, kids| {
            let keep = !ids.contains(p);
            if keep {
                kids.retain(|id| !ids.contains(id));
            }
            keep
        });
        self.rebuild_prefab_links();
        if let Some(cam) = self.view_camera {
            if ids.contains(&cam) {
                self.view_camera = None;
            }
        }
        // Аниматоры — индексные: пересбор заново (как в from_scene_in —
        // автоплей клипа 0 с мягким входом).
        self.animators = self
            .instances
            .iter()
            .enumerate()
            .filter_map(|(i, o)| {
                let skin = self.meshes.skin_of(o.instance.mesh)?;
                let mut controller =
                    graphon_render::anim::LayeredAnimator::new(skin.skeleton.rest_local.clone());
                controller.set_modifiers(skin.modifiers.clone());
                if !skin.clips.is_empty() {
                    controller.play_on(0, 0, 0.5);
                }
                Some(Animator {
                    instance: i,
                    mesh: o.instance.mesh,
                    controller,
                    nla: None,
                    machine: None,
                    skeleton_asset: None,
                })
            })
            .collect();
        self.recompute_hierarchy();
        self.touch();
    }
}

/// Ремап ссылок на библиотеки у объекта: меш + слои текстур материала
/// (объектного и поверхностей). Альбедо/emissive — цветной массив,
/// normal/MR — линейный data-массив.
fn remap_instance(
    o: &mut WorldObject,
    mesh_remap: &[MeshId],
    tex_remap: &[u32],
    data_remap: &[u32],
) {
    o.instance.mesh = mesh_remap[o.instance.mesh.0 as usize];
    remap_material(&mut o.instance.material, tex_remap, data_remap);
    for sm in o.instance.surface_mats.values_mut() {
        remap_material(&mut sm.material, tex_remap, data_remap);
    }
    if let Some(scatter) = &mut o.scatter {
        for ty in &mut scatter.types {
            for variant in &mut ty.variants {
                variant.mesh = mesh_remap[variant.mesh.0 as usize];
                if let Some(mat) = &mut variant.material {
                    remap_material(mat, tex_remap, data_remap);
                }
            }
        }
    }
}

fn remap_material(
    m: &mut graphon_render::snapshot::MaterialSnapshot,
    tex_remap: &[u32],
    data_remap: &[u32],
) {
    m.texture = tex_remap[m.texture as usize];
    m.texture_emissive = tex_remap[m.texture_emissive as usize];
    m.texture_normal = data_remap[m.texture_normal as usize];
    m.texture_mr = data_remap[m.texture_mr as usize];
    m.texture_height = data_remap[m.texture_height as usize];
}
