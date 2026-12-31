//! Materialization shared by initial placement and per-node Revert.
use super::*;
use crate::scene::{SceneMaterial, SceneObject};

pub(super) fn instance_script_params(
    source: &std::collections::BTreeMap<String, crate::behavior_graph::BgValue>,
    ids: &HashMap<u64, u64>,
) -> std::collections::BTreeMap<String, crate::behavior_graph::BgValue> {
    let mut params = source.clone();
    crate::scene::remap_script_params(&mut params, ids);
    params
}

pub(super) fn prefab_light_local(
    light: &crate::scene::SceneLight,
    placement: Mat4,
) -> (Mat4, Option<SpotParams>) {
    let placement = if light.parent.is_none() {
        placement
    } else {
        Mat4::IDENTITY
    };
    (
        Mat4::from_translation(placement.transform_point3(light.pos.into())),
        compose_template_spot(light.spot, placement),
    )
}

pub(super) fn prefab_decal(
    authored: &crate::scene::SceneDecal,
    placement: Mat4,
    id: u64,
    parent: Option<u64>,
) -> DecalNode {
    let local = trs(
        authored.center.into(),
        authored.rot.into(),
        vec3(authored.diameter, 0.08, authored.diameter),
    );
    let local = if parent.is_none() {
        placement * local
    } else {
        local
    };
    let mut snapshot = stain(
        local.w_axis.truncate(),
        authored.diameter,
        authored.color.into(),
        authored.alpha,
        authored.roughness,
    );
    snapshot.model = local;
    snapshot.inv_model = local.inverse();
    DecalNode {
        id,
        tags: authored.tags.clone(),
        parent,
        local,
        snapshot,
        material: authored.material.clone(),
    }
}

impl World {
    fn prefab_material_bindings(&mut self, authored: &SceneMaterial) -> (u64, u64) {
        let shader = authored.shader.as_ref().map_or(0, |path| {
            self.load_shader_any(path).unwrap_or_else(|error| {
                log::warn!("prefab shader {path}: {error}");
                MISSING_SHADER_UID
            })
        });
        let material = authored.material.as_ref().map_or(0, |path| {
            self.load_material_asset(path).unwrap_or_else(|error| {
                log::warn!("prefab material {path}: {error}");
                MISSING_MATERIAL_UID
            })
        });
        (shader, material)
    }

    pub(super) fn materialize_prefab_object(
        &mut self,
        object: &SceneObject,
        instance_transform: Mat4,
        ids: &HashMap<u64, u64>,
    ) -> WorldObject {
        let template_local = trs(
            object.pos.into(),
            vec3(object.rot_x, object.rot_y, object.rot_z),
            object.scale.into(),
        );
        let local = if object.parent.is_some() {
            template_local
        } else {
            instance_transform * template_local
        };
        let mut mesh =
            object.runtime_mesh(&self.meshes, &self.textures, &self.textures_data, local);
        if let Some(mapped) = ids.get(&mesh.reflection_probe_anchor) {
            mesh.reflection_probe_anchor = *mapped;
        }
        (mesh.material.shader, mesh.material_asset) =
            self.prefab_material_bindings(&object.material);
        for surface in &object.surfaces {
            if let Some(slot) = mesh.surface_mats.get_mut(&surface.index) {
                (slot.material.shader, slot.material_asset) =
                    self.prefab_material_bindings(&surface.material);
            }
        }
        mesh.fill_inherited_surfaces(self.meshes.asset(mesh.mesh).surface_count());
        let mut scatter = object.runtime_scatter(&self.meshes, &self.textures, &self.textures_data);
        if let (Some(host), Some(authored)) = (&mut scatter, &object.scatter) {
            for (runtime_type, source_type) in host.types.iter_mut().zip(&authored.types) {
                for (variant, source) in runtime_type.variants.iter_mut().zip(&source_type.variants)
                {
                    if let (Some(material), Some(authored)) =
                        (&mut variant.material, &source.material)
                    {
                        (material.shader, variant.material_asset) =
                            self.prefab_material_bindings(authored);
                    }
                }
            }
        }
        let behavior_graph = object
            .behavior_graph
            .iter()
            .filter_map(|path| {
                self.load_behavior_graph(path)
                    .inspect_err(|e| log::warn!("{e}"))
                    .ok()
            })
            .collect();

        WorldObject {
            gameplay: crate::scene::remap_gameplay_entities(&object.gameplay, ids),
            id: ids[&object.id],
            name: object.name.clone(),
            parent: object.parent.and_then(|id| ids.get(&id).copied()),
            local,
            instance: mesh,
            tags: object.tags.clone(),
            layer: object.layer,
            enabled: object.enabled,
            nav_source: object.nav_source,
            physics: object.physics.map(crate::scene::physics_to_body),
            ragdoll: object.ragdoll,
            grass: object.grass.clone(),
            scatter,
            sound_surfaces: object.sound_surfaces.clone(),
            footsteps: object.footsteps.clone(),
            interactable: object.interactable.clone(),
            behavior_graph,
            script_params: instance_script_params(&object.script_params, ids),
            canvas: object.canvas.clone(),
        }
    }

    pub(super) fn prefab_deformable_in_instance(
        authored: &crate::deformable_assets::SceneDeformableComponents,
        ids: &HashMap<u64, u64>,
    ) -> crate::deformable_assets::SceneDeformableComponents {
        let mut components = authored.clone();
        for attachment in &mut components.attachments {
            if let Some(&target) = ids.get(&attachment.target_entity) {
                attachment.target_entity = target;
            }
        }
        components
    }

    pub(crate) fn template_deformable(
        &self,
        link: PrefabLink,
    ) -> Option<crate::deformable_assets::SceneDeformableComponents> {
        let instance = &self.prefab_instances[self.instance_index(link.instance_id)?];
        let authored = instance.template.deformables.get(&link.template_id)?;
        Some(Self::prefab_deformable_in_instance(
            authored,
            &instance.template_id_map(),
        ))
    }
}

impl PrefabInstance {
    pub(super) fn template_id_map(&self) -> HashMap<u64, u64> {
        self.template
            .prefab_template_ids()
            .map(|id| (id, crate::scene::derived_id(self.instance_id, id)))
            .collect()
    }
}

impl World {
    /// Initial placement and live updates share all resource/animation binding rules.
    pub(super) fn materialize_prefab_subset(
        &mut self,
        content: &SceneData,
        instance_trs: Mat4,
        id_map: &HashMap<u64, u64>,
        update: bool,
    ) {
        for o in content.objects.iter() {
            let object = self.materialize_prefab_object(o, instance_trs, &id_map);
            self.upsert_prefab_value(EntityValue::Object(object), update);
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
            self.upsert_prefab_value(
                EntityValue::Group(GroupNode {
                    id,
                    name: g.name.clone(),
                    tags: g.tags.clone(),
                    parent: g.parent.map(|p| id_map[&p]),
                    local: world_local,
                    transform: world_local,
                    prev_transform: world_local,
                    behavior_graph: uids,
                    script_params: materialize::instance_script_params(&g.script_params, &id_map),
                    canvas: g.canvas.clone(),
                    spline: g.spline.clone(),
                    reflection_plane: g.reflection_plane.clone(),
                }),
                update,
            );
        }
        // A standalone mirror is a valid prefab even when it contains no mesh at all.
        // A parent contributes the instance orientation through the hierarchy exactly once.
        for l in &content.lights {
            let (local, spot) = materialize::prefab_light_local(l, instance_trs);
            // Скрипты шаблона: uid'ы по rel-путям (шаблоны хранят пути).
            let uids: Vec<u64> = l
                .behavior_graph
                .iter()
                .filter_map(|p| self.load_behavior_graph(p).ok())
                .collect();
            self.upsert_prefab_value(
                EntityValue::Light(PointLight {
                    id: id_map[&l.id],
                    name: l.name.clone(),
                    tags: l.tags.clone(),
                    parent: l.parent.and_then(|id| id_map.get(&id).copied()),
                    local,
                    transform: local,
                    color: vec3(l.color[0], l.color[1], l.color[2]),
                    intensity: l.intensity,
                    radius: l.radius,
                    pulse: 1.0,
                    spot,
                    cast_shadows: l.cast_shadows,
                    behavior_graph: uids,
                    script_params: materialize::instance_script_params(&l.script_params, &id_map),
                }),
                update,
            );
        }
        for d in &content.decals {
            self.upsert_prefab_value(
                EntityValue::Decal(materialize::prefab_decal(
                    d,
                    instance_trs,
                    id_map[&d.id],
                    d.parent.and_then(|id| id_map.get(&id).copied()),
                )),
                update,
            );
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
            self.upsert_prefab_value(
                EntityValue::Emitter(AudioEmitter {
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
                }),
                update,
            );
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
            self.upsert_prefab_value(
                EntityValue::Particles(ParticlesNode {
                    id: id_map[&pn.id],
                    name: pn.name.clone(),
                    tags: pn.tags.clone(),
                    parent: pn.parent.map(|p| id_map[&p]),
                    local,
                    transform: local,
                    params: pn.params.clone(),
                }),
                update,
            );
        }
        // Stage 21: instantiate authored components with the same derived
        // IDs as scene objects/groups. Attachment targets within the prefab
        // must resolve to this instance, never another copy of the template.
        for (&template_id, components) in &content.deformables {
            if let Some(&id) = id_map.get(&template_id) {
                let components = Self::prefab_deformable_in_instance(components, &id_map);
                self.deformable_scene.insert(id, components);
            }
        }
    }
    fn upsert_prefab_value(&mut self, value: EntityValue, update: bool) {
        macro_rules! put {
            ($variant:ident, $pool:ident, $node:expr) => {{
                let node = $node;
                if update {
                    if let Some(i) = self.$pool.iter().position(|v| v.id == node.id) {
                        self.set_entity(EntitySlot::$variant(i), EntityValue::$variant(node));
                        return;
                    }
                }
                self.insert_entity(
                    EntitySlot::$variant(self.$pool.len()),
                    EntityValue::$variant(node),
                );
            }};
        }
        match value {
            EntityValue::Object(mut v) => {
                if update {
                    if let Some(i) = self.index_of_id(v.id) {
                        let current = &self.instances[i];
                        if current.instance.mesh == v.instance.mesh {
                            v.instance
                                .morph_weights
                                .clone_from(&current.instance.morph_weights);
                        }
                        self.set_entity(EntitySlot::Object(i), EntityValue::Object(v));
                        return;
                    }
                }
                self.insert_entity(
                    EntitySlot::Object(self.instances.len()),
                    EntityValue::Object(v),
                );
            }
            EntityValue::Light(v) => put!(Light, lights, v),
            EntityValue::Emitter(v) => put!(Emitter, emitters, v),
            EntityValue::Decal(v) => put!(Decal, decals, v),
            EntityValue::Particles(v) => put!(Particles, particles, v),
            EntityValue::Group(v) => put!(Group, groups, v),
            _ => unreachable!("not a spawnable prefab kind"),
        }
    }
}
