//! Explicit Simulation mesh quality uses the existing render LOD pin.
//! Authored instance/material values remain untouched.
use super::*;
use graphon_render::simulation_mesh_lod::{select_simulation_mesh_lod, SimulationMeshQuality};

type CacheKey = (u64, Option<u8>, AiLod);
pub(super) type MeshQualityCache = std::cell::RefCell<BTreeMap<CacheKey, Option<u8>>>;

fn quality_mode(lod: AiLod) -> Result<SimulationMeshQuality, String> {
    match lod {
        AiLod::Reduced => Ok(SimulationMeshQuality::Reduced),
        AiLod::Abstract => Ok(SimulationMeshQuality::Abstract),
        _ => Err("only Reduced/Abstract use a mesh quality pin".into()),
    }
}

fn quality_node(world: &World, node: u64) -> Result<&WorldObject, String> {
    let o = world
        .instances
        .iter()
        .find(|o| o.id == node)
        .ok_or("missing mesh quality node")?;
    if o.nav_source
        || o.grass.is_some()
        || o.scatter.is_some()
        || world.requires_deformable_pose(node)
    {
        return Err("unsupported Simulation mesh quality representation".into());
    }
    Ok(o)
}

fn validated_lod(world: &World, node: u64, lod: AiLod) -> Result<u8, String> {
    let o = quality_node(world, node)?;
    let asset = world.meshes.asset(o.instance.mesh);
    select_simulation_mesh_lod(asset, o.instance.lod_override, quality_mode(lod)?)
        .ok_or_else(|| "mesh has no compatible lower authored LOD".into())
}

impl SimulationSession {
    fn set_mesh_quality(&mut self, world: &World, id: AgentId, lod: AiLod) -> Result<(), String> {
        let r = self
            .living
            .system
            .entities()
            .object(id)
            .ok_or("unknown mesh quality owner")?;
        if r.lifecycle().representation() != graphon_simulation::RepresentationPhase::Attached
            || self.living.system.residency.owner(r.payload().node_uid) != Some(r.payload().region)
        {
            return Err("mesh quality owner is not resident".into());
        }
        let node = r.payload().node_uid;
        if lod == AiLod::Full {
            self.render_quality.remove(&id);
            return Ok(());
        }
        if lod == AiLod::Abstract && self.billboard_definition(world, id).is_ok() {
            self.render_quality.insert(id, lod);
            return Ok(());
        }
        let selected = validated_lod(world, node, lod)?;
        let o = quality_node(world, node)?;
        let asset = world.meshes.asset(o.instance.mesh);
        let mut cache = self.render_quality_cache.borrow_mut();
        if cache.len() >= 4096 {
            cache.clear()
        }
        cache.insert(
            (asset.generation, o.instance.lod_override, lod),
            Some(selected),
        );
        self.render_quality.insert(id, lod);
        Ok(())
    }
    pub(super) fn validate_render_quality_node(
        &self,
        world: &World,
        id: AgentId,
    ) -> Result<(), String> {
        if let Some(lod) = self.render_quality.get(&id) {
            let owner = self
                .living
                .system
                .entities()
                .object(id)
                .ok_or("missing mesh quality owner")?;
            if *lod != AiLod::Abstract || self.billboard_definition(world, id).is_err() {
                validated_lod(world, owner.payload().node_uid, *lod)?;
            }
        }
        Ok(())
    }
    pub(super) fn validate_render_quality(&self, world: &World) -> Result<(), String> {
        for (id, lod) in &self.render_quality {
            quality_mode(*lod)?;
            let record = self
                .living
                .system
                .entities()
                .object(*id)
                .ok_or("missing mesh quality owner")?;
            if !record.lifecycle().existence().is_alive() {
                return Err("invalid mesh quality owner".into());
            }
            if self.living.system.residency.loaded(record.payload().region) {
                self.validate_render_quality_node(world, *id)?;
            } else {
                let dormant = self
                    .dormant
                    .get(&record.payload().region)
                    .ok_or("missing dormant mesh quality region")?;
                let scene = crate::scene::SceneData::from_ges_str(&dormant.ges, &world.assets)?;
                if !scene.objects.iter().any(|o| {
                    o.id == record.payload().node_uid
                        && !o.nav_source
                        && o.grass.is_none()
                        && o.scatter.is_none()
                }) {
                    return Err("invalid dormant mesh quality node".into());
                }
                // Validate actual imported geometry during staged region load.
            }
        }
        Ok(())
    }
}

impl World {
    /// Full clears the Simulation pin and restores authored/automatic LOD.
    /// Strategic uses independent rendering detachment, not a fake mesh LOD4.
    pub fn simulation_set_mesh_quality(&mut self, id: AgentId, lod: AiLod) -> Result<(), String> {
        let mut s = self
            .simulation_session
            .take()
            .ok_or("no Simulation LOD session")?;
        let result = s.set_mesh_quality(self, id, lod);
        if result.is_ok() {
            s.disable_auto_rendering(id);
        }
        self.simulation_session = Some(s);
        result
    }
    pub fn simulation_mesh_quality(&self, id: AgentId) -> Option<AiLod> {
        let s = self.simulation_session.as_ref()?;
        s.living.system.entities().object(id)?;
        Some(s.render_quality.get(&id).copied().unwrap_or(AiLod::Full))
    }
    pub(crate) fn simulation_render_quality_override(&self, o: &WorldObject) -> Option<u8> {
        let authored = o.instance.lod_override;
        let Some(s) = self.simulation_session.as_ref() else {
            return authored;
        };
        if s.render_quality.is_empty() {
            return authored;
        }
        let Some(id) = s.living.system.entities().object_for_node(o.id) else {
            return authored;
        };
        let Some(lod) = s.render_quality.get(&id).copied() else {
            return authored;
        };
        if o.nav_source
            || o.grass.is_some()
            || o.scatter.is_some()
            || self.requires_deformable_pose(o.id)
        {
            return authored;
        }
        let Ok(mode) = quality_mode(lod) else {
            return authored;
        };
        let asset = self.meshes.asset(o.instance.mesh);
        let key = (asset.generation, authored, lod);
        let mut cache = s.render_quality_cache.borrow_mut();
        if let Some(selected) = cache.get(&key) {
            return selected.or(authored);
        }
        let selected = select_simulation_mesh_lod(asset, authored, mode);
        if cache.len() >= 4096 {
            cache.clear()
        }
        cache.insert(key, selected);
        selected.or(authored)
    }
}

struct AutoRenderCandidate {
    index: usize,
    node: u64,
    region: RegionId,
    generation: u64,
    reduced: Option<u8>,
    abstract_supported: bool,
}
fn cached_quality(
    cache: &MeshQualityCache,
    asset: &graphon_render::mesh::MeshAsset,
    authored: Option<u8>,
    lod: AiLod,
) -> Option<u8> {
    let mode = quality_mode(lod).ok()?;
    let key = (asset.generation, authored, lod);
    let mut cache = cache.borrow_mut();
    if let Some(selected) = cache.get(&key) {
        return *selected;
    }
    let selected = select_simulation_mesh_lod(asset, authored, mode);
    if cache.len() >= 4096 {
        cache.clear()
    }
    cache.insert(key, selected);
    selected
}

impl SimulationSession {
    pub(super) fn disable_auto_rendering(&mut self, id: AgentId) {
        self.auto_rendering.remove(&id);
        self.living
            .rendering_lod_mut()
            .forget_channel(SimulationChannel::Rendering, id);
    }
    fn set_auto_rendering(
        &mut self,
        world: &World,
        id: AgentId,
        enabled: bool,
    ) -> Result<(), String> {
        if self
            .living
            .system
            .subsystems
            .pending(rendering_key(id))
            .is_some()
        {
            return Err("rendering transition pending".into());
        }
        let owner = self
            .living
            .system
            .entities()
            .object(id)
            .ok_or("unknown auto rendering owner")?;
        if !owner.lifecycle().existence().is_alive() {
            return Err("dead auto rendering owner".into());
        }
        if !enabled {
            self.disable_auto_rendering(id);
            return Ok(());
        }
        if !self
            .living
            .channel_lod()
            .config()
            .contains_key(&SimulationChannel::Rendering)
        {
            return Err("Rendering channel policy is not configured".into());
        }
        if owner.lifecycle().representation() != graphon_simulation::RepresentationPhase::Attached
            || self.living.system.residency.owner(owner.payload().node_uid)
                != Some(owner.payload().region)
        {
            return Err("auto rendering owner is not resident".into());
        }
        quality_node(world, owner.payload().node_uid)?;
        self.auto_rendering.insert(id);
        Ok(())
    }
    pub(super) fn validate_auto_rendering(&self, world: &World) -> Result<(), String> {
        if !self.auto_rendering.is_empty()
            && !self
                .living
                .channel_lod()
                .config()
                .contains_key(&SimulationChannel::Rendering)
        {
            return Err("missing automatic Rendering policy".into());
        }
        for id in &self.auto_rendering {
            let owner = self
                .living
                .system
                .entities()
                .object(*id)
                .ok_or("missing automatic Rendering owner")?;
            if !owner.lifecycle().existence().is_alive() {
                return Err("invalid automatic Rendering owner".into());
            }
            if self.living.system.residency.loaded(owner.payload().region) {
                quality_node(world, owner.payload().node_uid)?;
            } else {
                let dormant = self
                    .dormant
                    .get(&owner.payload().region)
                    .ok_or("missing automatic Rendering region")?;
                let scene = crate::scene::SceneData::from_ges_str(&dormant.ges, &world.assets)?;
                if !scene.objects.iter().any(|o| {
                    o.id == owner.payload().node_uid
                        && !o.nav_source
                        && o.grass.is_none()
                        && o.scatter.is_none()
                }) {
                    return Err("invalid dormant automatic Rendering node".into());
                }
            }
        }
        Ok(())
    }
}

impl SimulationSession {
    pub(super) fn process_auto_rendering(&mut self, world: &mut World) {
        use graphon_simulation::{ChannelInput, ChannelPreference};
        if self.auto_rendering.is_empty() {
            return;
        }
        let Some(policy) = self
            .living
            .channel_lod()
            .config()
            .get(&SimulationChannel::Rendering)
            .copied()
        else {
            return;
        };
        let tick = if self.gameplay_enabled() {
            self.living.runtime().clock().tick().get()
        } else {
            self.subsystem_frame
        };
        let eye = world.play_cam.pos;
        let basis = world.view_basis();
        let forward = basis.forward;
        let mut candidates = BTreeMap::new();
        let mut inputs = Vec::new();
        let mut observations = Vec::new();
        for id in self.auto_rendering.iter().copied() {
            if self.living.system.entities().object(id).is_some_and(|o| {
                o.lifecycle().representation() == graphon_simulation::RepresentationPhase::Absent
            }) {
                observations.push((id, AiLod::Strategic));
            }
        }
        for (index, o) in world.instances.iter().enumerate() {
            let Some(id) = self.living.system.entities().object_for_node(o.id) else {
                continue;
            };
            if !self.auto_rendering.contains(&id) {
                continue;
            }
            let Some(owner) = self.living.system.entities().object(id) else {
                continue;
            };
            if owner.lifecycle().representation()
                != graphon_simulation::RepresentationPhase::Attached
                || self.living.system.residency.owner(o.id) != Some(owner.payload().region)
            {
                continue;
            }
            if o.nav_source
                || o.grass.is_some()
                || o.scatter.is_some()
                || world.requires_deformable_pose(o.id)
            {
                continue;
            }
            let asset = world.meshes.asset(o.instance.mesh);
            let reduced = cached_quality(
                &self.render_quality_cache,
                asset,
                o.instance.lod_override,
                AiLod::Reduced,
            );
            let abstract_supported = self
                .billboard_for(world, id, o, o.instance.transform, eye, basis.up)
                .is_some()
                || cached_quality(
                    &self.render_quality_cache,
                    asset,
                    o.instance.lod_override,
                    AiLod::Abstract,
                )
                .is_some();
            let actual = if self.suspended_rendering.contains_key(&id) {
                AiLod::Strategic
            } else {
                match self.render_quality.get(&id) {
                    Some(AiLod::Reduced) if reduced.is_some() => AiLod::Reduced,
                    Some(AiLod::Abstract) if abstract_supported => AiLod::Abstract,
                    _ => {
                        self.render_quality.remove(&id);
                        AiLod::Full
                    }
                }
            };
            observations.push((id, actual));
            if self
                .living
                .system
                .subsystems
                .pending(rendering_key(id))
                .is_some()
            {
                continue;
            }
            let delta = o.instance.transform.w_axis.truncate() - eye;
            let distance = delta.length();
            if !distance.is_finite() {
                continue;
            }
            let visible = distance <= policy.distances.strategic
                && delta.normalize_or_zero().dot(forward) > 0.3;
            inputs.push(ChannelInput {
                entity: id,
                distance,
                resident: true,
                critical: false,
                visible,
                audible: false,
                preference: ChannelPreference::default(),
            });
            candidates.insert(
                id,
                AutoRenderCandidate {
                    index,
                    node: o.id,
                    region: owner.payload().region,
                    generation: owner.generation(),
                    reduced,
                    abstract_supported,
                },
            );
        }
        let manager = &mut self.living.system.channel_lod;
        for (id, actual) in observations {
            manager.observe(SimulationChannel::Rendering, id, actual, tick);
        }
        let Some(plan) = manager.plan(SimulationChannel::Rendering, tick, 0, &inputs) else {
            return;
        };
        for &decision in &plan.decisions {
            if !decision.allowed {
                continue;
            }
            let Some(c) = candidates.get(&decision.entity) else {
                continue;
            };
            let desired = decision.desired;
            if (desired == AiLod::Reduced && c.reduced.is_none())
                || (desired == AiLod::Abstract && !c.abstract_supported)
            {
                continue;
            }
            let id = decision.entity;
            manager.apply_with(&plan, decision, || {
                if super::rendering_lod::apply_rendering_submission(
                    world,
                    &mut self.living.system.subsystems,
                    &mut self.suspended_rendering,
                    id,
                    c.index,
                    c.node,
                    c.region,
                    c.generation,
                    desired != AiLod::Strategic,
                )
                .is_err()
                {
                    return false;
                }
                match desired {
                    AiLod::Full | AiLod::Strategic => {
                        self.render_quality.remove(&id);
                    }
                    AiLod::Reduced | AiLod::Abstract => {
                        self.render_quality.insert(id, desired);
                    }
                }
                true
            });
        }
        self.living.publish_rendering_plan(plan);
    }
}

impl World {
    /// Opt in per registered mesh. Disabling auto retains its last host
    /// representation; explicit manual requests also leave automatic mode.
    pub fn simulation_set_auto_rendering(
        &mut self,
        id: AgentId,
        enabled: bool,
    ) -> Result<(), String> {
        let mut s = self
            .simulation_session
            .take()
            .ok_or("no Simulation LOD session")?;
        let result = s.set_auto_rendering(self, id, enabled);
        self.simulation_session = Some(s);
        result
    }
    pub fn simulation_auto_rendering_level(&self, id: AgentId) -> Option<AiLod> {
        let s = self.simulation_session.as_ref()?;
        if !s.auto_rendering.contains(&id) {
            return None;
        }
        s.living
            .channel_lod()
            .observed(SimulationChannel::Rendering, id)
    }
}
