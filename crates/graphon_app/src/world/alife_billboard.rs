//! Opt-in single-view authored billboard at the Abstract rendering level.
//! Proxy material UID is persistent; mesh IDs and texture layers are resolved
//! in the owning World and never written into the logical checkpoint.
use super::*;
use graphon_render::{
    mesh::{self, MeshId},
    simulation_billboard::billboard_for_bounds,
    snapshot::MaterialSnapshot,
};

const QUAD_NAME: &str = "@simulation/billboard";

pub(super) fn preload_billboards(
    world: &mut World,
    profiles: &BTreeMap<AgentId, u64>,
) -> Result<(), String> {
    if profiles.is_empty() {
        return Ok(());
    }
    for uid in profiles.values().copied().collect::<BTreeSet<_>>() {
        let path = world
            .assets
            .path_of(uid)
            .ok_or("missing billboard material UID")?
            .to_owned();
        if !path.to_ascii_lowercase().ends_with(".gmat") {
            return Err("billboard requires a .gmat asset".into());
        }
        if world.load_material_asset(&path)? != uid {
            return Err("billboard material UID changed".into());
        }
        billboard_material(world, uid)?;
    }
    if world.meshes.id_of(QUAD_NAME).is_none() {
        Arc::make_mut(&mut world.meshes).push(QUAD_NAME.into(), mesh::plane());
    }
    quad(world)?;
    Ok(())
}
fn quad(world: &World) -> Result<MeshId, String> {
    let id = world
        .meshes
        .id_of(QUAD_NAME)
        .ok_or("missing shared billboard quad")?;
    let asset = world.meshes.asset(id);
    if asset.cpu.vertices.len() != 4
        || asset.cpu.indices.len() != 6
        || asset.skin.is_some()
        || asset.morphs.is_some()
        || !asset.lods.is_empty()
        || !asset.surfaces.is_empty()
    {
        return Err("invalid shared billboard quad".into());
    }
    Ok(id)
}
fn billboard_material(world: &World, uid: u64) -> Result<MaterialSnapshot, String> {
    let authored = world
        .materials
        .get(&uid)
        .ok_or("billboard material not loaded")?;
    if authored.shader.is_some()
        || !authored.passes.is_empty()
        || authored.transparent
        || authored.forward
        || authored.tess.is_some()
        || authored.alpha_hashed
        || authored.fade_distance != 0.
        || authored.transmission != 0.
        || !authored.base_pass
    {
        return Err("billboard requires ordinary alpha-tested deferred PBR".into());
    }
    let material = world
        .resolve_material_asset(uid)
        .ok_or("unresolved billboard material")?
        .snapshot();
    if material.texture <= graphon_render::textures::MISSING_TEXTURE_LAYER
        || !(material.alpha_cutoff > 0. && material.alpha_cutoff <= 1.)
        || !material.albedo.is_finite()
        || !material.roughness.is_finite()
        || !material.metalness.is_finite()
        || !material.emissive_intensity.is_finite()
    {
        return Err("billboard requires a loaded alpha texture and finite PBR factors".into());
    }
    Ok(material)
}
fn source(world: &World, node: u64) -> Result<&WorldObject, String> {
    let o = world
        .instances
        .iter()
        .find(|o| o.id == node)
        .ok_or("missing billboard owner mesh")?;
    validate_source(world, o)?;
    Ok(o)
}
fn validate_source(world: &World, o: &WorldObject) -> Result<(), String> {
    let node = o.id;
    let asset = world.meshes.asset(o.instance.mesh);
    if o.nav_source
        || o.grass.is_some()
        || o.scatter.is_some()
        || world.requires_deformable_pose(node)
        || asset.skin.is_some()
        || asset.morphs.is_some()
        || asset.cpu.indices.len() <= 6
        || o.instance.transparent
        || o.instance.surface_mats.values().any(|slot| {
            // World::materialize_surface_materials fills ordinary slots with
            // the owner's uniform material. Only genuine per-surface overrides
            // prevent a faithful single-material billboard.
            slot.material != o.instance.material
                || slot.sg_params != o.instance.sg_params
                || slot.material_asset != o.instance.material_asset
                || slot.material_params != o.instance.material_params
                || slot.transparent != o.instance.transparent
        })
    {
        return Err(
            "billboard requires a static ordinary mesh with more than two triangles".into(),
        );
    }
    let material = if o.instance.material_asset == 0 {
        o.instance.material
    } else {
        world
            .resolve_material_asset(o.instance.material_asset)
            .ok_or("missing source material")?
            .snapshot()
    };
    if material.shader != 0 || material.tess.is_some() {
        return Err("source displacement bounds are not certified".into());
    }
    let min = Vec3::from_array(asset.aabb_min);
    let max = Vec3::from_array(asset.aabb_max);
    if !min.is_finite() || !max.is_finite() || !min.cmple(max).all() || min == max {
        return Err("invalid source billboard bounds".into());
    }
    Ok(())
}
impl SimulationSession {
    pub(super) fn billboard_definition(
        &self,
        world: &World,
        id: AgentId,
    ) -> Result<(MeshId, MaterialSnapshot), String> {
        let uid = *self
            .billboard_materials
            .get(&id)
            .ok_or("no authored billboard profile")?;
        let owner = self
            .living
            .system
            .entities()
            .object(id)
            .ok_or("missing billboard owner")?;
        source(world, owner.payload().node_uid)?;
        Ok((quad(world)?, billboard_material(world, uid)?))
    }
    pub(super) fn validate_billboard_node(&self, world: &World, id: AgentId) -> Result<(), String> {
        if self.billboard_materials.contains_key(&id) {
            self.billboard_definition(world, id)?;
        }
        Ok(())
    }
    pub(super) fn validate_billboards(&self, world: &World) -> Result<(), String> {
        if !self.billboard_materials.is_empty() {
            quad(world)?;
        }
        for (id, uid) in &self.billboard_materials {
            billboard_material(world, *uid)?;
            let owner = self
                .living
                .system
                .entities()
                .object(*id)
                .ok_or("missing billboard owner")?;
            if !owner.lifecycle().existence().is_alive() {
                return Err("dead billboard owner".into());
            }
            if self.living.system.residency.loaded(owner.payload().region) {
                self.validate_billboard_node(world, *id)?;
            } else {
                let dormant = self
                    .dormant
                    .get(&owner.payload().region)
                    .ok_or("missing dormant billboard region")?;
                if !dormant.entities.contains(&owner.payload().node_uid) {
                    return Err("invalid dormant billboard owner".into());
                }
            }
        }
        Ok(())
    }
    pub(super) fn billboard_for(
        &self,
        world: &World,
        id: AgentId,
        o: &WorldObject,
        model: Mat4,
        eye: Vec3,
        up: Vec3,
    ) -> Option<(MeshId, Mat4, MaterialSnapshot)> {
        let uid = *self.billboard_materials.get(&id)?;
        validate_source(world, o).ok()?;
        let quad = quad(world).ok()?;
        let material = billboard_material(world, uid).ok()?;
        let asset = world.meshes.asset(o.instance.mesh);
        let model = billboard_for_bounds(
            model,
            Vec3::from_array(asset.aabb_min),
            Vec3::from_array(asset.aabb_max),
            eye,
            up,
        )?;
        Some((quad, model, material))
    }
    pub(super) fn retain_billboard_mesh(&self, world: &World, meshes: &mut BTreeSet<u32>) {
        if !self.billboard_materials.is_empty() {
            if let Some(id) = world.meshes.id_of(QUAD_NAME) {
                meshes.insert(id.0);
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn materialized_uniform_slots_allow_billboard_but_custom_surface_does_not() {
        let mut world = World::new();
        let node = world.spawn_gameplay_object("billboard probe", "cube", Mat4::IDENTITY, None);
        assert_ne!(node, 0);
        let index = world.instances.iter().position(|o| o.id == node).unwrap();
        assert!(!world.instances[index].instance.surface_mats.is_empty());
        assert!(validate_source(&world, &world.instances[index]).is_ok());
        world.instances[index]
            .instance
            .surface_mats
            .get_mut(&0)
            .unwrap()
            .material
            .roughness = 0.25;
        assert!(validate_source(&world, &world.instances[index]).is_err());
    }
}

impl World {
    pub(crate) fn simulation_preload_billboard_assets(
        &mut self,
        profiles: &BTreeMap<AgentId, u64>,
    ) -> Result<(), String> {
        preload_billboards(self, profiles)
    }
    /// Assign a stable authored material to a registered owner. None removes
    /// the opt-in profile; no authored mesh/material property is changed.
    pub fn simulation_set_billboard_material(
        &mut self,
        id: AgentId,
        uid: Option<u64>,
    ) -> Result<(), String> {
        let mut s = self
            .simulation_session
            .take()
            .ok_or("no Simulation LOD session")?;
        let result = (|| {
            let owner = s
                .living
                .system
                .entities()
                .object(id)
                .ok_or("unknown billboard owner")?;
            if !owner.lifecycle().existence().is_alive()
                || s.living
                    .system
                    .subsystems
                    .pending(rendering_key(id))
                    .is_some()
            {
                return Err("billboard owner dead or transitioning".into());
            }
            if let Some(uid) = uid {
                if owner.lifecycle().representation()
                    != graphon_simulation::RepresentationPhase::Attached
                    || s.living.system.residency.owner(owner.payload().node_uid)
                        != Some(owner.payload().region)
                {
                    return Err("billboard owner not resident".into());
                }
                source(self, owner.payload().node_uid)?;
                preload_billboards(self, &BTreeMap::from([(id, uid)]))?;
                s.billboard_materials.insert(id, uid);
            } else {
                s.billboard_materials.remove(&id);
            }
            if s.render_quality.get(&id) == Some(&AiLod::Abstract) {
                s.render_quality.remove(&id);
            }
            Ok(())
        })();
        self.simulation_session = Some(s);
        result
    }
    pub fn simulation_billboard_material(&self, id: AgentId) -> Option<u64> {
        self.simulation_session
            .as_ref()?
            .billboard_materials
            .get(&id)
            .copied()
    }
    pub(crate) fn simulation_billboard_snapshot(
        &self,
        o: &WorldObject,
        model: Mat4,
        eye: Vec3,
        up: Vec3,
    ) -> Option<(MeshId, Mat4, MaterialSnapshot)> {
        let s = self.simulation_session.as_ref()?;
        if s.billboard_materials.is_empty() {
            return None;
        }
        let id = s.living.system.entities().object_for_node(o.id)?;
        if s.render_quality.get(&id) != Some(&AiLod::Abstract) {
            return None;
        }
        s.billboard_for(self, id, o, model, eye, up)
    }
}
