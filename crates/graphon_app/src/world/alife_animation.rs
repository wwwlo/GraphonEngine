//! Standalone visual clip adapter: dormant phase and frozen skin palette.
use super::*;
use graphon_render::anim::{BlendCurve, ChannelTarget, LayeredAnimator};
use graphon_simulation::{SubsystemCompletion, SubsystemKey, SubsystemOperation, SubsystemToken};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuspendedAnimation {
    pub node_uid: u64,
    pub mesh: String,
    pub clip: String,
    pub time: f32,
    pub speed: f32,
    pub looping: bool,
    pub root_motion: bool,
    #[serde(
        default,
        skip_serializing_if = "graphon_render::anim::SkeletonLod::is_empty"
    )]
    pub skeleton_lod: graphon_render::anim::SkeletonLod,
    pub joints: Vec<String>,
    pub palette: Vec<[f32; 16]>,
}
impl SuspendedAnimation {
    fn valid(&self) -> bool {
        self.node_uid != 0
            && !self.mesh.is_empty()
            && !self.clip.is_empty()
            && self.time.is_finite()
            && self.time >= 0.
            && self.speed.is_finite()
            && !self.joints.is_empty()
            && self.palette.len() == self.joints.len()
            && self.palette.iter().flatten().all(|v| v.is_finite())
    }
    fn clip_index(&self, world: &World, index: usize) -> Result<usize, String> {
        let object = &world.instances[index];
        let mesh = object.instance.mesh;
        let skin = world.meshes.skin_of(mesh).ok_or("missing suspended skin")?;
        if !self.valid()
            || object.id != self.node_uid
            || world.meshes.name_of(mesh) != self.mesh
            || skin.skeleton.names != self.joints
            || skin.skeleton.inverse_binds.len() != self.palette.len()
            || !skin.modifiers.is_empty()
        {
            return Err("suspended animation asset mismatch".into());
        }
        let mut clips = skin
            .clips
            .iter()
            .enumerate()
            .filter(|(_, c)| c.name == self.clip);
        let (index, clip) = clips.next().ok_or("missing suspended clip")?;
        if clips.next().is_some()
            || !clip.duration.is_finite()
            || clip.duration <= 0.
            || self.time > clip.duration
            || clip.root_motion
            || clip.sync_group.is_some()
            || !clip.events.is_empty()
            || !clip.curves.is_empty()
            || clip
                .channels
                .iter()
                .any(|c| c.target == ChannelTarget::MorphWeights)
        {
            return Err("incompatible suspended clip".into());
        }
        Ok(index)
    }
    fn authoring(&self) -> crate::scene::GesAnim {
        crate::scene::GesAnim {
            skeleton_lod: self.skeleton_lod.clone(),
            layers: vec![crate::scene::GesAnimLayer {
                clip: self.clip.clone(),
                weight: 1.,
                additive: false,
                inertialize: false,
                speed: self.speed,
                looping: self.looping,
                fade: 0.,
                bone: None,
            }],
            ..Default::default()
        }
    }
}
pub(super) fn animation_key(id: AgentId) -> SubsystemKey {
    SubsystemKey {
        entity: id,
        channel: SimulationChannel::Animation,
    }
}
fn animation_node(world: &World, node: u64) -> Result<usize, String> {
    let index = world
        .instances
        .iter()
        .position(|o| o.id == node)
        .ok_or("missing animation node")?;
    let o = &world.instances[index];
    if !o.enabled
        || o.ragdoll
        || o.nav_source
        || !o.behavior_graph.is_empty()
        || o.footsteps.is_some()
        || world.requires_deformable_pose(node)
        || world.ragdolls.contains_key(&index)
        || world
            .prefab_instances
            .iter()
            .any(|p| p.entity_ids.contains(&node))
    {
        return Err(
            "animation LOD requires standalone visual skin without graph/rig dependencies".into(),
        );
    }
    Ok(index)
}
fn capture(world: &World, index: usize) -> Result<SuspendedAnimation, String> {
    let o = &world.instances[index];
    let mut animators = world.animators.iter().filter(|a| a.instance == index);
    let a = animators.next().ok_or("missing active animator")?;
    if animators.next().is_some()
        || a.mesh != o.instance.mesh
        || a.nla.is_some()
        || a.machine.is_some()
        || a.skeleton_asset.is_some()
    {
        return Err("unsupported animation controller".into());
    }
    let skin = world
        .meshes
        .skin_of(a.mesh)
        .ok_or("missing animation skin")?;
    let clip = a
        .controller
        .simple_lod_clip(&skin.clips)
        .ok_or("animation is not a stable standalone clip")?;
    let mut palette = Vec::new();
    let pose = a
        .controller
        .local_pose(&skin.clips, &skin.blend_spaces, &skin.skeleton);
    skin.skeleton.skin_matrices_append(&pose, &mut palette);
    let state = SuspendedAnimation {
        node_uid: o.id,
        mesh: world.meshes.name_of(a.mesh).to_string(),
        clip: skin.clips[clip.clip].name.clone(),
        time: clip.time,
        speed: clip.speed,
        looping: clip.looping,
        root_motion: a.controller.root_motion,
        skeleton_lod: a.controller.skeleton_lod().clone(),
        joints: skin.skeleton.names.clone(),
        palette: palette.into_iter().map(|m| m.to_cols_array()).collect(),
    };
    state.clip_index(world, index)?;
    Ok(state)
}
fn recreate(world: &mut World, index: usize, state: &SuspendedAnimation) -> Result<(), String> {
    let clip = state.clip_index(world, index)?;
    if world.animators.iter().any(|a| a.instance == index) {
        return Err("animator already exists".into());
    }
    let mesh = world.instances[index].instance.mesh;
    let skin = world.meshes.skin_of(mesh).ok_or("missing skin")?;
    let mut controller = LayeredAnimator::new(skin.skeleton.rest_local.clone());
    controller.root_motion = state.root_motion;
    controller.set_skeleton_lod(state.skeleton_lod.clone());
    let layer = controller.layer_mut(0).expect("base animation layer");
    layer
        .controller
        .play_full(clip, 0., BlendCurve::Smoothstep, state.looping);
    layer.controller.set_time(clip, state.time);
    layer.controller.set_speed(clip, state.speed);
    controller.update(&skin.clips, &skin.blend_spaces, 0., &world.sync_groups);
    world.animators.push(Animator {
        instance: index,
        mesh,
        controller,
        nla: None,
        machine: None,
        skeleton_asset: None,
    });
    world.footsteps.reset_entity(state.node_uid);
    Ok(())
}

#[test]
fn skeleton_lod_survives_suspension_save_and_resume() {
    use graphon_render::anim::{BranchLod, SkeletonLod};
    let (mut world, index) = crate::world::anim::tests::mannequin_world();
    let rules: SkeletonLod = [("кончик".into(), BranchLod::Lod1)].into();
    let controller = &mut world.animators[0].controller;
    controller.play_on(0, 0, 0.0);
    controller.set_skeleton_lod(rules.clone());
    let state = capture(&world, index).unwrap();
    let yaml = serde_yaml_ng::to_string(&state).unwrap();
    let state: SuspendedAnimation = serde_yaml_ng::from_str(&yaml).unwrap();
    assert_eq!(state.authoring().skeleton_lod, rules);
    world.animators.clear();
    recreate(&mut world, index, &state).unwrap();
    assert_eq!(world.animators[0].controller.skeleton_lod(), &rules);
}

impl SimulationSession {
    fn animation_owner(&self, id: AgentId) -> Result<(u64, RegionId, u64), String> {
        self.living
            .system
            .resident_object(id)
            .map_err(|e| format!("invalid animation owner: {e:?}"))
    }
    fn request_animation(
        &mut self,
        world: &World,
        id: AgentId,
        enabled: bool,
        priority: i32,
    ) -> Result<(), String> {
        let (node, region, generation) = self.animation_owner(id)?;
        let index = animation_node(world, node)?;
        let key = animation_key(id);
        if self.living.system.subsystems.pending(key).is_some() {
            return Err("animation transition pending".into());
        }
        let active = world.animators.iter().any(|a| a.instance == index);
        let suspended = self.suspended_animation.get(&id);
        if enabled {
            if active && suspended.is_none() {
                return Ok(());
            }
            if active {
                return Err("suspended animation has active controller".into());
            }
            suspended
                .ok_or("no suspended animation")?
                .clip_index(world, index)?;
        } else {
            if !active && suspended.is_some() {
                return Ok(());
            }
            if suspended.is_some() {
                return Err("suspended animation has active controller".into());
            }
            capture(world, index)?;
            if self.living.system.subsystems.active(key).is_none() {
                self.living
                    .system
                    .subsystems
                    .adopt(
                        key,
                        EntityBinding {
                            root: node,
                            entities: vec![node],
                        },
                        region,
                    )
                    .map_err(|e| format!("{e:?}"))?;
            }
        }
        let op = if enabled {
            SubsystemOperation::Attach
        } else {
            SubsystemOperation::Detach
        };
        self.living
            .system
            .request_representation(key, op, generation, priority)
            .map_err(|e| format!("{e:?}"))?;
        Ok(())
    }
    pub(super) fn execute_animation(
        &mut self,
        world: &mut World,
        token: SubsystemToken,
    ) -> Result<SubsystemCompletion<RegionId>, String> {
        let id = token.key.entity;
        let (node, region, generation) = self.animation_owner(id)?;
        if generation != token.owner_generation {
            return Err("stale animation owner".into());
        }
        let index = animation_node(world, node)?;
        match token.operation {
            SubsystemOperation::Detach => {
                if self.suspended_animation.contains_key(&id) {
                    return Err("already suspended".into());
                }
                let state = capture(world, index)?;
                world.animators.retain(|a| a.instance != index);
                self.suspended_animation.insert(id, state);
                Ok(SubsystemCompletion::Detached)
            }
            SubsystemOperation::Attach => {
                let state = self
                    .suspended_animation
                    .get(&id)
                    .ok_or("missing suspended animation")?;
                recreate(world, index, state)?;
                self.suspended_animation.remove(&id);
                Ok(SubsystemCompletion::Attached {
                    binding: EntityBinding {
                        root: node,
                        entities: vec![node],
                    },
                    region,
                })
            }
        }
    }
    pub(super) fn validate_animation_node(
        &self,
        world: &World,
        id: AgentId,
        require_detached: bool,
    ) -> Result<(), String> {
        if let Some(state) = self.suspended_animation.get(&id) {
            let index = animation_node(world, state.node_uid)?;
            state.clip_index(world, index)?;
            if require_detached && world.animators.iter().any(|a| a.instance == index) {
                return Err("unexpected live animator for suspended record".into());
            }
        }
        Ok(())
    }
    pub(super) fn validate_suspended_animation(
        &self,
        world: &World,
        require_detached: bool,
    ) -> Result<(), String> {
        for (id, state) in &self.suspended_animation {
            let record = self
                .living
                .system
                .entities()
                .object(*id)
                .ok_or("missing suspended animation owner")?;
            if !record.lifecycle().existence().is_alive()
                || state.node_uid != record.payload().node_uid
                || !state.valid()
            {
                return Err("invalid suspended animation owner".into());
            }
            if self.living.system.residency.loaded(record.payload().region) {
                self.validate_animation_node(world, *id, require_detached)?;
            } else {
                let dormant = self
                    .dormant
                    .get(&record.payload().region)
                    .ok_or("missing suspended animation region")?;
                let scene = crate::scene::SceneData::from_ges_str(&dormant.ges, &world.assets)?;
                if !scene.objects.iter().any(|o| {
                    o.id == state.node_uid
                        && o.mesh == state.mesh
                        && !o.ragdoll
                        && o.behavior_graph.is_empty()
                }) {
                    return Err("invalid dormant animation node".into());
                }
            }
        }
        Ok(())
    }
    pub(super) fn strip_suspended_animators(&self, world: &mut World, region: Option<RegionId>) {
        let nodes: BTreeSet<_> = self
            .suspended_animation
            .iter()
            .filter_map(|(id, state)| {
                let r = self.living.system.entities().object(*id)?;
                (region.is_none_or(|v| v == r.payload().region)).then_some(state.node_uid)
            })
            .collect();
        let objects = &world.instances;
        world.animators.retain(|a| {
            objects
                .get(a.instance)
                .is_none_or(|o| !nodes.contains(&o.id))
        });
    }
}
impl World {
    pub fn simulation_request_animation(
        &mut self,
        id: AgentId,
        enabled: bool,
        priority: i32,
    ) -> Result<(), String> {
        let mut s = self
            .simulation_session
            .take()
            .ok_or("no Simulation LOD session")?;
        let result = s.request_animation(self, id, enabled, priority);
        self.simulation_session = Some(s);
        result
    }
    pub fn simulation_animation_pending(&self, id: AgentId) -> bool {
        self.simulation_session.as_ref().is_some_and(|s| {
            s.living
                .system
                .subsystems
                .pending(animation_key(id))
                .is_some()
        })
    }
    pub fn simulation_animation_suspended(&self, id: AgentId) -> bool {
        self.simulation_session
            .as_ref()
            .is_some_and(|s| s.suspended_animation.contains_key(&id))
    }
    pub(crate) fn simulation_frozen_animation(&self, node: u64) -> Option<&SuspendedAnimation> {
        let s = self.simulation_session.as_ref()?;
        s.suspended_animation
            .get(&s.living.system.entities().object_for_node(node)?)
    }
    pub(crate) fn simulation_frozen_animation_authoring(
        &self,
        node: u64,
    ) -> Option<crate::scene::GesAnim> {
        self.simulation_frozen_animation(node)
            .map(SuspendedAnimation::authoring)
    }
}
