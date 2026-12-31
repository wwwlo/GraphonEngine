//! Source revision transactions. Stage is read-only. Only a validated delta enters live pools.
use super::*;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct ReloadQueue {
    reverse: Option<BTreeMap<String, BTreeSet<u64>>>,
    pending: BTreeSet<u64>,
    // Shared by all copies of a revision across the budgeted frame boundary.
    cache: HashMap<(u64, String), Result<Arc<graph::ResolvedPrefab>, String>>,
}
fn path_key(path: &str) -> String {
    path.replace('\\', "/").to_ascii_lowercase()
}
impl ReloadQueue {
    pub(crate) fn invalidate_index(&mut self) {
        self.reverse = None;
    }
}

pub(super) struct ReloadPlan {
    index: usize,
    holder: u64,
    placement: Mat4,
    ids: HashMap<u64, u64>,
    ordered: Vec<u64>,
    root: u64,
    subset: SceneData,
    animation: BTreeSet<u64>,
    write: BTreeSet<u64>,
    erase: BTreeSet<u64>,
}
impl ReloadPlan {
    pub(super) fn changed(&self) -> usize {
        self.write.union(&self.erase).count()
    }
    pub(super) fn stage(w: &World, index: usize, template: &SceneData) -> Result<Self, String> {
        if w.playing {
            return Err("Prefab reload deferred during Play".into());
        }
        let p = w
            .prefab_instances
            .get(index)
            .ok_or("Missing prefab instance")?;
        let holder = p.instance_id;
        let mut old = p.template.clone();
        let mut next = template.clone();
        graph::apply_checked_patches(&mut old, &p.patches, &w.assets)?;
        graph::apply_checked_patches(&mut next, &p.patches, &w.assets)?;
        next.apply_spawn_patches(&[], &w.assets)?;
        let mut ids = HashMap::new();
        let mut unique = HashSet::from([0, holder]);
        let mut ordered = Vec::new();
        let owned: HashSet<_> = p.entity_ids.iter().copied().collect();
        let mut occupied = HashSet::with_capacity(w.total_entities());
        macro_rules! occupy {($($p:ident),*)=>{$(occupied.extend(w.$p.iter().map(|n|n.id));)*}}
        occupy!(
            instances,
            groups,
            lights,
            cameras,
            emitters,
            particles,
            decals,
            post_volumes,
            fog_volume_nodes,
            reflection_probe_nodes
        );
        let reserved: HashSet<_> = w
            .prefab_instances
            .iter()
            .map(|p| p.instance_id)
            .chain(w.unresolved_prefab_ids())
            .chain(w.scene_scatter.iter().map(|f| f.owner.id))
            .collect();
        for tid in next.prefab_template_ids() {
            let sid = crate::scene::derived_id(holder, tid);
            if tid == 0
                || !unique.insert(sid)
                || ids.insert(tid, sid).is_some()
                || reserved.contains(&sid)
                || (!owned.contains(&sid) && occupied.contains(&sid))
            {
                return Err(format!(
                    "Prefab {holder}: conflicting node ID {tid} / {sid}"
                ));
            }
            ordered.push(sid);
        }
        // Refuse to overwrite an entity claimed/deleted by someone else.
        for tid in old.prefab_template_ids() {
            let sid = crate::scene::derived_id(holder, tid);
            if !owned.contains(&sid)
                || !occupied.contains(&sid)
                || !w
                    .link_of(sid)
                    .is_some_and(|link| link.instance_id == holder && link.template_id == tid)
            {
                return Err(format!("Prefab {holder}: live ownership conflict at {sid}"));
            }
        }
        let old_objects: HashMap<_, _> = old.objects.iter().map(|n| (n.id, n)).collect();
        let animation = next
            .objects
            .iter()
            .filter(|n| {
                !old_objects.get(&n.id).is_some_and(|o| {
                    o.mesh == n.mesh
                        && o.animation == n.animation
                        && o.skeleton == n.skeleton
                        && o.animation_machine == n.animation_machine
                        && o.animation_nla == n.animation_nla
                })
            })
            .map(|n| n.id)
            .collect();
        let mut write = BTreeSet::new();
        let mut erase = BTreeSet::new();
        macro_rules! diff {
            ($pool:ident) => {{
                let mut previous: HashMap<_, _> = old.$pool.iter().map(|n| (n.id, n)).collect();
                for node in &next.$pool {
                    if previous.remove(&node.id) != Some(node)
                        || old.deformables.get(&node.id) != next.deformables.get(&node.id)
                    {
                        write.insert(node.id);
                    }
                }
                erase.extend(previous.keys().copied());
            }};
        }
        diff!(objects);
        diff!(groups);
        diff!(lights);
        diff!(audio);
        diff!(decals);
        diff!(particles);
        // A reused integer cannot silently turn external light/mesh bindings into a different kind.
        if let Some(id) = erase.intersection(&write).next() {
            return Err(format!(
                "Prefab {holder}: node {id} changed kind; assign the replacement a new ID"
            ));
        }
        let changed_existing: HashSet<_> = write
            .union(&erase)
            .copied()
            .filter(|tid| owned.contains(&crate::scene::derived_id(holder, *tid)))
            .collect();
        guard_live_authoring(w, holder, &old, &changed_existing)?;
        let lost: HashSet<_> = erase
            .iter()
            .filter(|tid| !ids.contains_key(tid))
            .map(|&tid| crate::scene::derived_id(holder, tid))
            .collect();
        if !lost.is_empty() {
            macro_rules! attached {
                ($pool:ident) => {
                    w.$pool.iter().any(|n| {
                        !owned.contains(&n.id) && n.parent.is_some_and(|id| lost.contains(&id))
                    })
                };
            }
            if attached!(instances)
                || attached!(groups)
                || attached!(lights)
                || attached!(emitters)
                || attached!(particles)
                || attached!(decals)
                || attached!(cameras)
                || attached!(fog_volume_nodes)
                || attached!(post_volumes)
                || attached!(reflection_probe_nodes)
                || external_reference_to(w, &owned, &lost)
                || w.physics_joints
                    .iter()
                    .any(|j| lost.contains(&j.a) || lost.contains(&j.b))
            {
                return Err(format!(
                    "Prefab {holder}: removed parent/joint target is still referenced by the scene"
                ));
            }
        }
        let root = next
            .objects
            .iter()
            .find(|n| n.parent.is_none())
            .map(|n| ids[&n.id])
            .or_else(|| {
                next.groups
                    .iter()
                    .find(|n| n.parent.is_none())
                    .map(|n| ids[&n.id])
            })
            .unwrap_or(0);
        macro_rules! keep {
            ($p:ident) => {
                next.$p.retain(|n| write.contains(&n.id))
            };
        }
        keep!(objects);
        keep!(groups);
        keep!(lights);
        keep!(audio);
        keep!(decals);
        keep!(particles);
        next.deformables.retain(|id, _| write.contains(id));
        Ok(Self {
            index,
            holder,
            placement: w.instance_trs(holder),
            ids,
            ordered,
            root,
            subset: next,
            animation,
            write,
            erase,
        })
    }
}
/// Recreate the authoring view from the loaded libraries, without performing I/O or touching the scene.
fn mesh_authoring_matches(
    w: &World,
    t: &crate::scene::SceneObject,
    live: &MeshInstance,
    ids: &HashMap<u64, u64>,
) -> bool {
    let mut m = t.runtime_mesh(&w.meshes, &w.textures, &w.textures_data, Mat4::IDENTITY);
    let bind = |a: &crate::scene::SceneMaterial| {
        let shader = a.shader.as_ref().map_or(0, |p| {
            w.shader_uid_of(p)
                .or_else(|| w.shader_code_uid_of(p))
                .unwrap_or(MISSING_SHADER_UID)
        });
        let mat = a.material.as_ref().map_or(0, |p| {
            w.material_paths
                .iter()
                .find(|(_, v)| *v == p)
                .map(|(k, _)| *k)
                .unwrap_or(MISSING_MATERIAL_UID)
        });
        (shader, mat)
    };
    (m.material.shader, m.material_asset) = bind(&t.material);
    for a in &t.surfaces {
        if let Some(s) = m.surface_mats.get_mut(&a.index) {
            (s.material.shader, s.material_asset) = bind(&a.material);
        }
    }
    m.fill_inherited_surfaces(w.meshes.asset(m.mesh).surface_count());
    let anchor = *ids
        .get(&m.reflection_probe_anchor)
        .unwrap_or(&m.reflection_probe_anchor);
    anchor == live.reflection_probe_anchor
        && m.mesh == live.mesh
        && m.reflection_probes == live.reflection_probes
        && m.cast_shadows == live.cast_shadows
        && m.transparent == live.transparent
        && m.lod_override == live.lod_override
        && m.material == live.material
        && m.sg_params == live.sg_params
        && m.material_asset == live.material_asset
        && m.material_params == live.material_params
        && m.surface_params == live.surface_params
        && m.surface_mats.len() == live.surface_mats.len()
        && m.surface_mats.iter().all(|(idx, a)| {
            live.surface_mats.get(idx).is_some_and(|b| {
                a.material == b.material
                    && a.material_asset == b.material_asset
                    && a.sg_params == b.sg_params
                    && a.material_params == b.material_params
                    && a.transparent == b.transparent
            })
        })
}
/// Refuse to replace an edited live node if its local authoring never made it
/// into the recorded patch list (including data from older editor versions).
fn guard_live_authoring(
    w: &World,
    holder: u64,
    old: &SceneData,
    changed: &HashSet<u64>,
) -> Result<(), String> {
    let derived = |tid: u64| crate::scene::derived_id(holder, tid);
    let fail = |tid: u64| {
        Err(format!(
            "Prefab {holder}: unpublished local edits on node {tid}; old instance retained"
        ))
    };
    let ids: HashMap<_, _> = old
        .prefab_template_ids()
        .map(|tid| (tid, derived(tid)))
        .collect();
    macro_rules! fields {($a:ident, $b:ident; $($f:ident),*)=>{true $(&& $a.$f==$b.$f)*}}
    macro_rules! inspect {
        ($nodes:ident,$pool:ident,$src:ident,$live:ident,$check:expr) => {{
            for $src in old.$nodes.iter().filter(|n| changed.contains(&n.id)) {
                let Some($live) = w.$pool.iter().find(|x| x.id == derived($src.id)) else {
                    return fail($src.id);
                };
                if $src.parent.map(derived) != $live.parent || $src.tags != $live.tags || !($check)
                {
                    return fail($src.id);
                }
            }
        }};
    }
    inspect!(
        objects,
        instances,
        t,
        l,
        fields!(t,l;name,layer,enabled,nav_source,ragdoll,grass,canvas,footsteps,interactable,sound_surfaces)
            && t.component_metadata.prefab_runtime_equal(&l.component_metadata,&l.behavior_graph)
            && t.behavior_graph.len() == l.behavior_graph.len()
            && t.behavior_graph.iter().zip(&l.behavior_graph).all(|(path, uid)| w.behavior_uid_of(path) == Some(*uid))
            && t.physics.map(crate::scene::physics_to_body) == l.physics
            && mesh_authoring_matches(w, t, &l.instance, &ids)
            && crate::scene::remap_gameplay_entities(&t.gameplay, &ids) == l.gameplay
            && materialize::instance_script_params(&t.script_params, &ids) == l.script_params
    );
    inspect!(
        groups,
        groups,
        t,
        l,
        fields!(t,l;name,canvas,spline,reflection_plane)
            && materialize::instance_script_params(&t.script_params, &ids) == l.script_params
    );
    inspect!(
        lights,
        lights,
        t,
        l,
        fields!(t,l;name,intensity,radius,cast_shadows)
            && Vec3::from(t.color) == l.color
            && materialize::instance_script_params(&t.script_params, &ids) == l.script_params
    );
    inspect!(
        audio,
        emitters,
        t,
        l,
        fields!(t,l;name,buffer,bus,gain,pitch,looping,reference_distance,max_distance,send_reverb,send_echo,occlusion,source)
    );
    inspect!(particles, particles, t, l, fields!(t,l;name,params));
    inspect!(
        decals,
        decals,
        t,
        l,
        t.material == l.material
            && Vec3::from(t.color) == l.snapshot.color
            && t.alpha == l.snapshot.alpha
            && t.roughness == l.snapshot.roughness
    );
    for &tid in changed {
        let authored = old
            .deformables
            .get(&tid)
            .map(|d| World::prefab_deformable_in_instance(d, &ids));
        if authored.as_ref() != w.deformable_scene.get(&derived(tid)) {
            return fail(tid);
        }
    }
    Ok(())
}
/// A live external authored reference is not equivalent to a disposable editor selection.
fn external_reference_to(w: &World, owned: &HashSet<u64>, lost: &HashSet<u64>) -> bool {
    use crate::behavior_graph::BgValue;
    let script = |params: &BTreeMap<String, BgValue>| {
        params
            .values()
            .any(|v| matches!(v,BgValue::Entity(id) if lost.contains(id)))
    };
    let game = |components: &crate::scene::GameplayComponents| {
        let mut hit = false;
        for v in components.values().flat_map(|fields| fields.values()) {
            v.visit_references(&mut |v| {
                if matches!(v,crate::scene::GameplayValue::Entity(id) if lost.contains(id)) {
                    hit = true
                }
            });
        }
        hit
    };
    if w.instances
        .iter()
        .filter(|o| !owned.contains(&o.id))
        .any(|o| {
            lost.contains(&o.instance.reflection_probe_anchor)
                || script(&o.script_params)
                || game(&o.gameplay)
        })
        || w.groups
            .iter()
            .filter(|n| !owned.contains(&n.id))
            .any(|n| script(&n.script_params))
        || w.lights
            .iter()
            .filter(|n| !owned.contains(&n.id))
            .any(|n| script(&n.script_params))
        || w.cameras.iter().any(|n| script(&n.script_params))
        || w.deformable_scene
            .iter()
            .filter(|(id, _)| !owned.contains(id))
            .any(|(_, v)| {
                v.attachments
                    .iter()
                    .any(|a| lost.contains(&a.target_entity))
            })
        || w.planar_material_bindings
            .values()
            .any(|id| lost.contains(id))
        || w.inactive_planar_bindings
            .values()
            .any(|scope| scope.values().any(|id| lost.contains(id)))
    {
        return true;
    }
    use crate::sequence::SeqTrack::*;
    w.sequence_asset
        .iter()
        .chain(w.sequence_layers.iter().map(|l| &l.asset))
        .any(|a| {
            let target = |id: u64| lost.contains(&w.resolve_sequence_entity(a, id));
            a.tracks
                .iter()
                .chain(a.takes.iter().flat_map(|t| t.tracks.iter()))
                .any(|track| match track {
                    Camera { entity, .. }
                    | CameraShake { entity, .. }
                    | Transform { entity, .. }
                    | Anim { entity, .. }
                    | Property { entity, .. } => target(*entity),
                    CameraCut { keys } => keys.iter().any(|k| target(k.camera)),
                    Event { events } => events.iter().any(|e| target(e.at)),
                })
        })
}
#[derive(Default)]
pub(crate) struct ReloadReport {
    pub(crate) holder: u64,
    pub(crate) added: Vec<u64>,
    pub(crate) removed: Vec<u64>,
    pub(crate) touched: bool,
    pub(crate) rebound_animators: Vec<u64>,
}
impl World {
    pub(crate) fn authored_ref_to_prefab_audio(&self, sid:u64)->bool {
        let leaf=HashSet::from([sid]);
        external_reference_to(self,&leaf,&leaf)
    }
    pub(super) fn publish_prefab_reload(
        &mut self,
        mut plan: ReloadPlan,
        template: &SceneData,
    ) -> ReloadReport {
        let changed = plan.changed() != 0;
        let prior = &self.prefab_instances[plan.index];
        let packed_changed = prior.template.prefab_packed != template.prefab_packed;
        let mut report = ReloadReport {
            holder: plan.holder,
            touched: changed || packed_changed,
            ..Default::default()
        };
        if changed {
            let previous: HashSet<_> = prior.entity_ids.iter().copied().collect();
            let current: HashSet<_> = plan.ordered.iter().copied().collect();
            report.added.extend(current.difference(&previous).copied());
            report
                .removed
                .extend(previous.difference(&current).copied());
            let bindings = self.inactive_planar_bindings.get(&plan.holder).cloned();
            for &id in &report.added {
                if let Some(b) = &bindings {
                    self.inactive_planar_bindings.insert(id, b.clone());
                }
            }
            for &id in &report.removed {
                self.inactive_planar_bindings.remove(&id);
                self.child_order.roots.retain(|kid| *kid != id);
                self.child_order.by_parent.remove(&id);
            }
            if !report.removed.is_empty() {
                for kids in self.child_order.by_parent.values_mut() {
                    kids.retain(|kid| !previous.contains(kid) || current.contains(kid));
                }
            }
            for &tid in &plan.erase {
                let sid = crate::scene::derived_id(plan.holder, tid);
                if let Some(slot) = crate::editor::EditorSession::entity_slot_of_id(self, sid) {
                    self.remove_entity(slot);
                }
                self.animator_undo_cache.remove(&sid);
                self.prefab_links.remove(&sid);
                self.deformable_scene.remove(&sid);
            }
            for &tid in &plan.write {
                let id = plan.ids[&tid];
                self.prefab_links.insert(
                    id,
                    PrefabLink {
                        instance_id: plan.holder,
                        template_id: tid,
                    },
                );
                if !plan.subset.deformables.contains_key(&tid) {
                    self.deformable_scene.remove(&id);
                }
            }
            self.ensure_template_assets(&plan.subset);
            self.materialize_prefab_subset(&plan.subset, plan.placement, &plan.ids, true);
            plan.subset
                .objects
                .retain(|n| plan.animation.contains(&n.id));
            // Clear previous NLA/machine/skeleton bindings including when the new revision removes them.
            for o in &plan.subset.objects {
                report.rebound_animators.push(plan.ids[&o.id]);
                if let Some(idx) = self.index_of_id(plan.ids[&o.id]) {
                    self.animators.retain(|a| a.instance != idx);
                }
            }
            self.apply_prefab_animation(plan.holder, &plan.subset);
            self.recompute_hierarchy();
        }
        let p = &mut self.prefab_instances[plan.index];
        p.template.clone_from(template);
        p.entity_ids = plan.ordered;
        p.root_entity = plan.root;
        p.spawn_transform = plan.placement;
        if report.touched {
            self.touch();
        }
        report
    }
    fn ensure_reload_index(&mut self) {
        if self.prefab_reload.reverse.is_some() {
            return;
        }
        let mut index = BTreeMap::<String, BTreeSet<u64>>::new();
        for p in &self.prefab_instances {
            for path in std::iter::once(&p.source_path).chain(p.source_dependencies.keys()) {
                index
                    .entry(path_key(path))
                    .or_default()
                    .insert(p.instance_id);
            }
        }
        self.prefab_reload.reverse = Some(index);
    }
    pub(crate) fn queue_prefab_reload(&mut self, path: &str) {
        if !std::path::Path::new(path)
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("gesp"))
        {
            return;
        }
        self.ensure_reload_index();
        if let Some(ids) = self
            .prefab_reload
            .reverse
            .as_ref()
            .and_then(|index| index.get(&path_key(path)))
        {
            self.prefab_reload.pending.extend(ids);
        }
        self.prefab_reload.cache.clear();
    }
    pub(crate) fn queue_all_prefab_reloads(&mut self) {
        self.prefab_reload.invalidate_index();
        self.prefab_reload.cache.clear();
        self.prefab_reload
            .pending
            .extend(self.prefab_instances.iter().map(|p| p.instance_id));
    }
    pub(crate) fn has_pending_prefab_reloads(&self) -> bool {
        !self.playing && !self.prefab_reload.pending.is_empty()
    }
    pub(crate) fn next_prefab_reload(&mut self) -> Option<Result<ReloadReport, String>> {
        self.next_prefab_reload_resolving(graph::resolve)
    }
    pub(super) fn next_prefab_reload_resolving(
        &mut self,
        resolve: impl FnOnce(
            &crate::asset_ids::AssetRegistry,
            &GesRef,
        ) -> Result<graph::ResolvedPrefab, String>,
    ) -> Option<Result<ReloadReport, String>> {
        if self.playing {
            return None;
        }
        let id = self.prefab_reload.pending.pop_first()?;
        let result = self.reload_one_instance(id, resolve);
        if self.prefab_reload.pending.is_empty() {
            self.prefab_reload.cache.clear();
        }
        Some(result)
    }
    fn reload_one_instance(
        &mut self,
        holder: u64,
        resolve: impl FnOnce(
            &crate::asset_ids::AssetRegistry,
            &GesRef,
        ) -> Result<graph::ResolvedPrefab, String>,
    ) -> Result<ReloadReport, String> {
        let Some(i) = self.instance_index(holder) else {
            return Ok(ReloadReport::default());
        };
        let p = &self.prefab_instances[i];
        let source = GesRef {
            uid: p.source_uid,
            path: p.source_path.clone(),
        };
        let rel = crate::scene::resolve_ref(&self.assets, &source);
        if self.prefab_reload.cache.len() >= 8
            && !self
                .prefab_reload
                .cache
                .contains_key(&(source.uid, rel.clone()))
        {
            self.prefab_reload.cache.clear();
        }
        let result = self
            .prefab_reload
            .cache
            .entry((source.uid, rel.clone()))
            .or_insert_with(|| resolve(&self.assets, &source).map(Arc::new))
            .clone()?;
        if p.source_path == rel
            && p.source_bytes.as_deref() == Some(result.source_bytes.as_ref())
            && p.source_dependencies == result.dependencies
        {
            return Ok(ReloadReport::default());
        }
        let plan = ReloadPlan::stage(self, i, &result.template)?;
        let report = self.publish_prefab_reload(plan, &result.template);
        let p = &mut self.prefab_instances[i];
        p.source_path = rel;
        p.source_bytes = Some(result.source_bytes.clone());
        p.source_dependencies = result.dependencies.clone();
        self.prefab_reload.invalidate_index();
        Ok(report)
    }
}
