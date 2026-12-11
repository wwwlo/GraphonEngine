//! Persistent Stage 11 cloth runtime owned by the render thread.
//!
//! The main thread sends immutable Play inputs. The render thread owns every
//! wgpu object, advances tinyNeDO on the renderer device/queue, reconstructs the
//! visual cage on GPU and publishes the resulting stream directly to
//! graphon_render::DeformableGpuBridge. No simulation vertex readback occurs.

use std::{collections::{BTreeMap, BTreeSet}, path::Path, sync::Arc};

use glam::{Mat4, Vec3};
use graphon_deform::{
    animation::{AnimationCursor, AnimationFrame, AnimationSample},
    cloth::ClothComponent,
    collision::{CollisionFilter, CollisionScene, ContactMaterial, PackedCollisionScene},
    damage::{DynamicClothTopology, TearingComponent},
    gpu::{
        allocator::BufferPool,
        compute::{ComputePipelines, ShaderTier},
        simulation_buffers::{BufferConfig, SimulationBuffers},
        weights::GpuWeights,
    },
    preprocess::PreparedMesh,
    render_mesh::{fracture::FractureAwareCage, PreparedRenderMesh, RenderMeshAsset, SimulationCageComponent},
    rods::{HairSimulationComponent, PreparedRod, RodChain, RodComponent},
    soft_body::{SoftBodyComponent, TetrahedralMeshAsset},
    topology::DeformableTopology,
    solver::{
        gpu_schedule::{GpuSolverBindingCache, GpuSolverScheduler},
        schedule::{FrameClock, FrameReport, DEFAULT_MAX_STEPS_PER_FRAME},
        step_params::StepOptions,
        uniforms::CapsuleSet,
        weights::WeightPrecision,
    },
    mesh::DeformableMesh,
    DeformableAsset, DeformableBackend, DeformableSolverConfig,
};
use graphon_physics::ColliderSnapshot;
use graphon_render::{
    deformable_gpu::{DeformableAttributeSource, GpuDeformableStream, GpuDeformableTopology},
    mesh::{MeshAsset, MeshId},
    RenderSnapshot, Renderer,
};

use crate::deformable_interobject::{make_peer_hooks, InterObjectGpuContacts, PeerMesh};
use crate::world::World;

// GPU fallback enumerates every eligible VT/EE pair during an overflowing
// substep. Probe the sticky bits periodically and grow only for future frames;
// do not stall the render queue on every frame.
fn pending_contact_growth(
    scheduler: &GpuSolverScheduler<'_>,
    report: FrameReport,
) -> Result<u32, String> {
    const PROBE_TICKS: u64 = 16;
    if report.steps == 0
        || report.total_ticks / PROBE_TICKS
            == report.total_ticks.saturating_sub(u64::from(report.steps)) / PROBE_TICKS
    {
        return Ok(0);
    }
    Ok(scheduler.collect_contact_diagnostics()?.sticky_overflow & 3)
}

fn apply_contact_growth(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    buffers: &mut SimulationBuffers,
    object_id: u64,
    overflow: u32,
) {
    if overflow == 0 { return; }
    match buffers.grow_contact_capacity(device, queue, overflow) {
        Ok(true) => log::info!(
            "deformable {object_id} contact capacity grew: VT={}, EE={}",
            buffers.config.max_vt_pairs, buffers.config.max_ee_pairs
        ),
        Ok(false) => {}
        // The lossless GPU fallback remains valid if a device limit prevents
        // allocating larger streams. Do not interrupt the physics frame.
        Err(error) => log::warn!("deformable {object_id} contact growth: {error}"),
    }
}

/// Snapshot the last published GPU render positions before this frame's
/// reconstruction overwrites them. No vertex data leaves the GPU queue.
fn snapshot_previous_render_positions(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    source: &wgpu::Buffer,
    previous: &mut Option<wgpu::Buffer>,
    reset_history: bool,
) -> wgpu::Buffer {
    if reset_history {
        *previous = None;
        return source.clone();
    }
    let bytes = source.size();
    if previous.as_ref().is_none_or(|buffer| buffer.size() != bytes) {
        *previous = Some(device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("deformable previous render positions"),
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::VERTEX
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
    }
    let previous_buffer = previous.as_ref().expect("previous buffer allocated");
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("snapshot deformable render positions"),
    });
    encoder.copy_buffer_to_buffer(source, 0, previous_buffer, 0, bytes);
    queue.submit([encoder.finish()]);
    previous_buffer.clone()
}

/// CPU-side inputs for one cloth object. All referenced simulation/animation
/// data is immutable after the frame is sent to the render thread.
#[derive(Clone)]
pub struct ClothPlayFrame {
    pub object_id: u64,
    pub mesh: MeshId,
    pub asset: Arc<DeformableAsset>,
    pub component: ClothComponent,
    pub simulation_cage: SimulationCageComponent,
    pub tearing: Option<TearingComponent>,
    pub painted_pins: Vec<u32>,
    /// World transform at the latest main-thread simulation point. The GPU
    /// cloth itself runs in world space; this transform is used for rebuilds
    /// and local WindVolume directions.
    pub model: Mat4,
    pub wind: [f64; 3],
    pub animation: Option<AnimationFrame>,
    pub reset_epoch: u64,
    /// Fixed-tick rigid collider snapshots; the physics world never crosses threads.
    pub rigid_colliders: Arc<Vec<ColliderSnapshot>>,
}

/// Snapshot live Stage 11 inputs after animation/Behavior Graph updates.
/// Material overrides were already resolved by DeformablePlayState.
pub fn collect_cloth_frames(world: &World) -> Vec<ClothPlayFrame> {
    collect_cloth_frames_with_colliders(world, Arc::new(world.deformable_collider_snapshots()))
}

fn collect_cloth_frames_with_colliders(
    world: &World, rigid_colliders: Arc<Vec<ColliderSnapshot>>
) -> Vec<ClothPlayFrame> {
    if !world.playing {
        return Vec::new();
    }
    let Some(state) = world.deformable_play.as_ref() else {
        return Vec::new();
    };
    let mut frames = Vec::new();
    for (&object_id, active) in &state.entities {
        let (Some(component), Some(asset)) = (active.components.cloth, active.asset.as_ref()) else {
            continue;
        };
        let Some(object) = world.instances.iter().find(|object| object.id == object_id) else {
            continue;
        };
        let component = component.with_material(*asset.material());
        let wind = effective_wind(object.instance.transform, &active.components.wind_volumes);
        frames.push(ClothPlayFrame {
            object_id,
            mesh: object.instance.mesh,
            asset: Arc::clone(asset),
            component,
            simulation_cage: active.components.simulation_cage,
            tearing: active.components.tearing,
            painted_pins: active.components.pin_vertices.clone(),
            model: object.instance.transform,
            wind,
            animation: state.animation_frames.get(&object_id).cloned(),
            reset_epoch: state.animation_epochs.get(&object_id).copied().unwrap_or(0),
            rigid_colliders: Arc::clone(&rigid_colliders),
        });
    }
    frames
}


#[derive(Clone)]
pub struct SoftBodyPlayFrame {
    pub object_id: u64,
    pub mesh: MeshId,
    pub asset: Arc<DeformableAsset>,
    pub component: SoftBodyComponent,
    /// World transform at the latest main-thread simulation point.
    pub model: Mat4,
    pub animation: Option<AnimationFrame>,
    pub reset_epoch: u64,
    /// Fixed-tick rigid collider snapshots; the physics world never crosses threads.
    pub rigid_colliders: Arc<Vec<ColliderSnapshot>>,
}

/// Snapshot live Stage 12 inputs after animation/Behavior Graph updates.
pub fn collect_soft_body_frames(world: &World) -> Vec<SoftBodyPlayFrame> {
    collect_soft_body_frames_with_colliders(world, Arc::new(world.deformable_collider_snapshots()))
}

fn collect_soft_body_frames_with_colliders(
    world: &World, rigid_colliders: Arc<Vec<ColliderSnapshot>>
) -> Vec<SoftBodyPlayFrame> {
    if !world.playing {
        return Vec::new();
    }
    let Some(state) = world.deformable_play.as_ref() else {
        return Vec::new();
    };
    let mut frames = Vec::new();
    for (&object_id, active) in &state.entities {
        let (Some(component), Some(asset)) =
            (active.components.soft_body.clone(), active.asset.as_ref())
        else {
            continue;
        };
        let Some(object) = world.instances.iter().find(|object| object.id == object_id) else {
            continue;
        };
        frames.push(SoftBodyPlayFrame {
            object_id,
            mesh: object.instance.mesh,
            asset: Arc::clone(asset),
            component,
            model: object.instance.transform,
            animation: state.animation_frames.get(&object_id).cloned(),
            reset_epoch: state.animation_epochs.get(&object_id).copied().unwrap_or(0),
            rigid_colliders: Arc::clone(&rigid_colliders),
        });
    }
    frames
}


#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RodPlayComponent {
    Rod(RodComponent),
    Hair(HairSimulationComponent),
}
impl RodPlayComponent {
    fn validate(self) -> Result<(), &'static str> {
        match self { Self::Rod(v) => v.validate(), Self::Hair(v) => v.validate() }
    }
    fn prepare(self, chains: &[RodChain]) -> Result<PreparedRod, String> {
        match self { Self::Rod(v) => v.prepare(chains), Self::Hair(v) => v.prepare(chains) }
    }
    fn configure_step(self, options: &mut StepOptions, wind: [f64; 3]) {
        match self {
            Self::Rod(v) => v.configure_step(options, wind),
            Self::Hair(v) => v.configure_step(options, wind),
        }
    }
    fn ribbon_half_width(self) -> f32 {
        match self { Self::Rod(v) => v.radius, Self::Hair(v) => v.rod.radius }.max(1.0e-5)
    }
    fn prepare_animation(
        self,
        frame: &AnimationFrame,
        source_to_prepared: &[u32],
        source_segment_to_prepared: &[u32],
    ) -> Result<AnimationFrame, String> {
        let mut frame = remap_rod_animation(frame, source_to_prepared, source_segment_to_prepared)?;
        if let Self::Hair(hair) = self {
            for sample in [&mut frame.previous, &mut frame.current] {
                let inflated = hair.character_capsules(&sample.capsules)?;
                for (capsule, replacement) in sample.capsules.iter_mut().zip(inflated.caps.iter()) {
                    *capsule = *replacement;
                }
            }
        }
        Ok(frame)
    }
}

#[derive(Clone)]
pub struct RodPlayFrame {
    pub object_id: u64,
    pub mesh: MeshId,
    pub asset: Arc<DeformableAsset>,
    pub component: RodPlayComponent,
    pub model: Mat4,
    pub wind: [f64; 3],
    pub animation: Option<AnimationFrame>,
    pub reset_epoch: u64,
    /// Fixed-tick rigid collider snapshots; the physics world never crosses threads.
    pub rigid_colliders: Arc<Vec<ColliderSnapshot>>,
}

pub fn collect_rod_frames(world: &World) -> Vec<RodPlayFrame> {
    collect_rod_frames_with_colliders(world, Arc::new(world.deformable_collider_snapshots()))
}

fn collect_rod_frames_with_colliders(
    world: &World, rigid_colliders: Arc<Vec<ColliderSnapshot>>
) -> Vec<RodPlayFrame> {
    if !world.playing { return Vec::new(); }
    let Some(state) = world.deformable_play.as_ref() else { return Vec::new(); };
    let mut frames = Vec::new();
    for (&object_id, active) in &state.entities {
        let Some(asset) = active.asset.as_ref() else { continue; };
        let component = if let Some(rod) = active.components.rod {
            RodPlayComponent::Rod(rod)
        } else if let Some(hair) = active.components.hair {
            RodPlayComponent::Hair(hair)
        } else {
            continue;
        };
        let Some(object) = world.instances.iter().find(|object| object.id == object_id) else {
            continue;
        };
        frames.push(RodPlayFrame {
            object_id,
            mesh: object.instance.mesh,
            asset: Arc::clone(asset),
            component,
            model: object.instance.transform,
            wind: effective_wind(object.instance.transform, &active.components.wind_volumes),
            animation: state.animation_frames.get(&object_id).cloned(),
            reset_epoch: state.animation_epochs.get(&object_id).copied().unwrap_or(0),
            rigid_colliders: Arc::clone(&rigid_colliders),
        });
    }
    frames
}

/// Extract a single immutable fixed-tick physics snapshot for all deformable
/// types; large mesh collider geometry is not cloned three times per frame.
pub fn collect_play_frames(world: &World) -> (
    Vec<ClothPlayFrame>,
    Vec<SoftBodyPlayFrame>,
    Vec<RodPlayFrame>,
) {
    let rigid_colliders = Arc::new(world.deformable_collider_snapshots());
    (
        collect_cloth_frames_with_colliders(world, Arc::clone(&rigid_colliders)),
        collect_soft_body_frames_with_colliders(world, Arc::clone(&rigid_colliders)),
        collect_rod_frames_with_colliders(world, rigid_colliders),
    )
}

/// Convert a single authoritative Play snapshot to per-object collision proxies.
fn packed_play_colliders(snapshots: &[ColliderSnapshot], owner: u64) -> Result<PackedCollisionScene, String> {
    let filter = CollisionFilter {
        owner_entity: Some(owner),
        ..CollisionFilter::default()
    };
    CollisionScene::from_snapshots(snapshots, filter, ContactMaterial::default())?.pack()
}

/// Jolt Previous/Current poses are taken from the last authoritative fixed
/// step, not extrapolated from velocities. The returned scene is uploaded
/// immediately before its matching GPU substep and submitted separately.
fn packed_play_colliders_at_alpha(
    snapshots:&[ColliderSnapshot],owner:u64,alpha:f32,
) -> Result<PackedCollisionScene,String> {
    let filter=CollisionFilter {
        owner_entity:Some(owner),..CollisionFilter::default()
    };
    CollisionScene::from_snapshots_at_alpha(
        snapshots,filter,ContactMaterial::default(),alpha,
    )?.pack()
}

/// Reserve enough collision storage for the actual Play scene at construction,
/// rather than silently truncating a changing collider stream.
fn play_buffer_config(
    mesh: &PreparedMesh,
    snapshots: &[ColliderSnapshot],
    owner: u64,
) -> Result<BufferConfig, String> {
    let packed = packed_play_colliders(snapshots, owner)?;
    let mut config = BufferConfig::for_mesh(mesh).map_err(str::to_owned)?;
    config.max_colliders = config.max_colliders.max(
        u32::try_from(packed.colliders.len()).map_err(|_| "Play collider count exceeds u32")?
    );
    config.max_collision_triangles = config.max_collision_triangles.max(
        u32::try_from(packed.triangles.len()).map_err(|_| "Play collider triangles exceed u32")?
    );
    Ok(config)
}

fn effective_wind(model: Mat4, volumes: &[crate::deformable_assets::WindVolume]) -> [f64; 3] {
    if volumes.is_empty() {
        return [0.0; 3];
    }
    let sum = volumes.iter().fold(Vec3::ZERO, |sum, volume| {
        sum + model.transform_vector3(Vec3::from_array(volume.velocity))
    });
    let average = sum / volumes.len() as f32;
    [f64::from(average.x), f64::from(average.y), f64::from(average.z)]
}

struct ClothGpuContext {
    pipelines: ComputePipelines,
    weights: Arc<GpuWeights>,
    fp16: bool,
}

impl ClothGpuContext {
    fn new(device: &wgpu::Device) -> Result<Self, String> {
        let tier = ShaderTier::preferred(device);
        let precision = if tier.fp16() {
            WeightPrecision::Fp16
        } else {
            WeightPrecision::Fp32
        };
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let weights = GpuWeights::load(device, &root, precision).map_err(|error| error.to_string())?;
        let pipelines = pollster::block_on(ComputePipelines::create(device, tier))?;
        Ok(Self {
            pipelines,
            weights,
            fp16: tier.fp16(),
        })
    }
}

struct ClothGpuInstance {
    mesh: MeshId,
    source_generation: u64,
    component: ClothComponent,
    simulation_cage: SimulationCageComponent,
    tearing: Option<TearingComponent>,
    painted_pins: Vec<u32>,
    reset_epoch: u64,
    prepared: PreparedMesh,
    topology: Option<DynamicClothTopology>,
    fracture_cage: Option<FractureAwareCage>,
    damage_render_indices: Vec<u32>,
    render_topology: Option<GpuDeformableTopology>,
    buffers: SimulationBuffers,
    // Reused until collision/contact capacity or tearing topology changes.
    solver_bindings: Option<GpuSolverBindingCache>,
    previous_render: Option<wgpu::Buffer>,
    clock: FrameClock,
    config: graphon_deform::DeformableSolverConfig,
    animation_cursor: AnimationCursor,
    topology_generation: u64,
}

#[derive(Default)]
pub struct ClothGpuRuntime {
    context: Option<ClothGpuContext>,
    instances: BTreeMap<u64, ClothGpuInstance>,
    last_time_s: Option<f32>,
}

fn expand_cloth_animation(
    frame: &AnimationFrame,
    topology: &DynamicClothTopology,
) -> Result<AnimationFrame, String> {
    let expand = |sample: &AnimationSample| -> Result<AnimationSample, String> {
        if !sample.directors.is_empty() {
            return Err("cloth animation cannot contain hair root directors".into());
        }
        Ok(AnimationSample {
            targets: topology.expand_pin_targets(&sample.targets).map_err(str::to_owned)?,
            capsules: sample.capsules.clone(),
            directors: Default::default(),
        })
    };
    Ok(AnimationFrame {
        previous: expand(&frame.previous)?,
        current: expand(&frame.current)?,
        seconds: frame.seconds,
        reset_epoch: frame.reset_epoch,
    })
}

fn validate_tearing_render_contract(source: &MeshAsset) -> Result<(), String> {
    if !source.lods.is_empty() {
        return Err("topology-changing cloth requires an un-LODed render mesh".into());
    }
    Ok(())
}

fn build_tearing_render_mesh(
    cage: &FractureAwareCage,
    topology: &DynamicClothTopology,
) -> Result<(PreparedRenderMesh, GpuDeformableTopology), String> {
    // Stable rest-space assignments: rebind only indices for the split
    // physical face corners; authored high-poly vertex count is arbitrary.
    let update = cage.rebuild(topology.mesh(), topology.vertex_lineage())?;
    let gpu = GpuDeformableTopology {
        indices: Arc::from(update.mesh.indices.clone().into_boxed_slice()),
        vertex_lineage: Arc::from(update.vertex_lineage.into_boxed_slice()),
        vertex_sources: Some(Arc::from(update.vertex_sources.into_iter().map(|source| {
            DeformableAttributeSource {
                vertices: source.vertices,
                weights: source.weights,
            }
        }).collect::<Vec<_>>().into_boxed_slice())),
        surface_ranges: Arc::from(update.surface_ranges.into_boxed_slice()),
    };
    Ok((update.mesh, gpu))
}

impl ClothGpuRuntime {
    /// Debug/acceptance observation of the *live* Play solver topology.
    /// No GPU position readback: counts come from the topology which was
    /// actually published to the render bridge after the damage readback.
    /// Generation alone may also change on a rebuild, so callers should
    /// assert increases in both generation and vertex/lineage counts.
    pub fn live_topology(&self, object_id: u64) -> Option<(u64, usize, usize)> {
        let instance = self.instances.get(&object_id)?;
        Some((
            instance.topology_generation,
            instance.prepared.positions.len(),
            instance.render_topology.as_ref()?.vertex_lineage.len(),
        ))
    }

    pub fn peer_meshes(&self) -> Vec<PeerMesh> {
        self.instances.iter().filter(|(_, instance)| {
            !instance.prepared.faces.is_empty() || !instance.prepared.edges.is_empty()
        })
            .map(|(&object_id, instance)| PeerMesh {
                object_id,
                positions: instance.buffers.get("pos_curr").clone(),
                faces: instance.buffers.get("faces").clone(),
                face_count: instance.prepared.faces.len() as u32,
                edges: instance.buffers.get("edges").clone(),
                edge_count: instance.prepared.edges.len() as u32,
            }).collect()
    }

    pub fn update_and_publish(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut Renderer,
        snapshot: &mut RenderSnapshot,
        frames: &[ClothPlayFrame],
    ) -> Result<(), String> {
        self.update_and_publish_with_peers(device, queue, renderer, snapshot, frames, None)
    }

    pub fn update_and_publish_with_peers(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut Renderer,
        snapshot: &mut RenderSnapshot,
        frames: &[ClothPlayFrame],
        peers: Option<&InterObjectGpuContacts>,
    ) -> Result<(), String> {
        if frames.is_empty() {
            for object_id in self.instances.keys().copied().collect::<Vec<_>>() {
                renderer.remove_gpu_deformable(object_id);
            }
            self.instances.clear();
            self.last_time_s = None;
            return Ok(());
        }
        if self.context.is_none() {
            self.context = Some(ClothGpuContext::new(device)?);
        }
        let context = self.context.as_ref().expect("cloth context initialized");

        let now = snapshot.time_s;
        let elapsed = match self.last_time_s {
            Some(previous) if now.is_finite() && previous.is_finite() && now >= previous => {
                f64::from((now - previous).min(0.5))
            }
            _ => 0.0,
        };
        self.last_time_s = Some(now);

        let active: BTreeSet<u64> = frames.iter().map(|frame| frame.object_id).collect();
        let removed: Vec<u64> = self.instances.keys()
            .copied().filter(|id| !active.contains(id)).collect();
        for object_id in removed {
            self.instances.remove(&object_id);
            renderer.remove_gpu_deformable(object_id);
        }

        for frame in frames {
            frame.component.validate().map_err(str::to_owned)?;
            if let Some(tearing) = frame.tearing {
                tearing.validate().map_err(str::to_owned)?;
            }
            let source = snapshot.meshes.try_asset(frame.mesh)
                .ok_or_else(|| format!("cloth {} references absent render mesh", frame.object_id))?;
            let source_generation = source.generation;
            let rebuild = self.instances.get(&frame.object_id).is_none_or(|instance| {
                instance.mesh != frame.mesh
                    || instance.source_generation != source_generation
                    || instance.component != frame.component
                    || instance.simulation_cage != frame.simulation_cage
                    || instance.tearing != frame.tearing
                    || instance.painted_pins != frame.painted_pins
                    || instance.reset_epoch != frame.reset_epoch
            });

            if rebuild {
                let topology_generation = self.instances.get(&frame.object_id)
                    .map_or(1, |instance| instance.topology_generation.wrapping_add(1).max(1));
                renderer.remove_gpu_deformable(frame.object_id);
                let instance = build_instance(
                    device, queue, context, source, frame, topology_generation,
                )?;
                self.instances.insert(frame.object_id, instance);
            }

            let instance = self.instances.get_mut(&frame.object_id)
                .expect("cloth instance built above");
            let expanded_animation = match (&instance.topology, frame.animation.as_ref()) {
                (Some(topology), Some(animation)) => {
                    Some(expand_cloth_animation(animation, topology)?)
                }
                _ => None,
            };
            let animation = expanded_animation.as_ref().or(frame.animation.as_ref());

            let (damage_readback, contact_overflow, mut render_buffers) = {
                let collider_scene = packed_play_colliders(&frame.rigid_colliders, frame.object_id)?;
                if instance.buffers.ensure_collision_capacity(device, &collider_scene)? {
                    instance.solver_bindings = None;
                }
                let scheduler = if let Some(cache) = instance.solver_bindings.as_ref() {
                    GpuSolverScheduler::from_cached_bindings(
                        device, queue, &context.pipelines, &instance.buffers,
                        Arc::clone(&context.weights), cache,
                    )
                } else {
                    let solver = pollster::block_on(GpuSolverScheduler::new(
                        device, queue, &context.pipelines, &instance.buffers,
                        Arc::clone(&context.weights),
                    ))?;
                    instance.solver_bindings = Some(solver.snapshot_bindings());
                    solver
                };
                let mut options = StepOptions::default();
                instance.component.configure_step(&mut options, frame.wind);
                options.rest_excl_r2 = instance.prepared.rest_excl_r2;
                let mut peer_hooks = make_peer_hooks(
                    peers, device, queue, frame.object_id, &instance.buffers, options
                )?;
                let substep_count=instance.config.substeps;
                let sync=|_tick:graphon_deform::solver::schedule::FixedTick,substep:u32,_time:f64| {
                    packed_play_colliders_at_alpha(
                        &frame.rigid_colliders,frame.object_id,
                        (substep+1) as f32/substep_count as f32)
                };

                let report = if let Some(animation) = animation {
                    if animation.current.targets.len() != instance.prepared.positions.len() {
                        return Err(format!(
                            "cloth {} animation target count differs from simulation vertices",
                            frame.object_id
                        ));
                    }
                    scheduler.advance_animated_frame_with_rigid(
                        &mut instance.clock,
                        &instance.config,
                        elapsed,
                        4,
                        animation,
                        &mut instance.animation_cursor,
                        Some(&instance.prepared),
                        &[],
                        |_| options,
                        &mut peer_hooks,
                        sync,
                    )?
                } else {
                    scheduler.advance_frame_with_rigid(
                        &mut instance.clock,
                        &instance.config,
                        elapsed,
                        4,
                        |_| Ok((options, CapsuleSet::default())),
                        &mut peer_hooks,
                        sync,
                    )?
                };
                let contact_overflow = pending_contact_growth(&scheduler, report)?;
                // Bind and reconstruct with the scheduler that already advanced
                // the physics frame. Recreating it solely for rendering would
                // rebuild every solver bind group and multigrid binding again.
                // Queue submission order preserves the prior-frame history.
                let previous_positions = snapshot_previous_render_positions(
                    device, queue, instance.buffers.get("render_pos"),
                    &mut instance.previous_render, rebuild,
                );
                let render = scheduler.reconstruct_render_mesh()?;
                let render_buffers = (
                    render.positions.clone(), render.normals.clone(),
                    render.tangents.clone(), render.vertices, previous_positions,
                );
                let damage = if instance.topology.is_some() && report.steps > 0 {
                    Some(scheduler.collect_damage_readback()?)
                } else {
                    None
                };
                (damage, contact_overflow, render_buffers)
            };

            let mut topology_changed = false;
            if let Some(readback) = damage_readback {
                let topology = instance.topology.as_mut()
                    .expect("damage readback requires topology");
                let update = topology.apply_readback(&readback)?;
                // GPU visual lineage indexes the original high-resolution
                // render mesh, not the low-poly solver lineage; comparing them
                // forces an expensive topology rebuild on every fixed tick.
                let render_changed = update.changed
                    || instance.damage_render_indices != update.render_indices
                    || update.new_vertices > 0;
                instance.prepared = topology.mesh().clone();

                if render_changed {
                    let (render, gpu_topology) = build_tearing_render_mesh(
                        instance.fracture_cage.as_ref().expect("tearing cage initialized"),
                        topology,
                    )?;
                    let damage = topology.prepare_damage()?;
                    let capacity = topology.capacity();
                    let mesh = topology.mesh().clone();
                    let buffer_config = play_buffer_config(&mesh, &frame.rigid_colliders, frame.object_id)?;
                    let mut pool = BufferPool::new(device, queue, 1024 * 1024 * 1024);
                    let new_buffers = SimulationBuffers::create_with_damage_and_render_mesh(
                        &mut pool,
                        &mesh,
                        buffer_config,
                        context.fp16,
                        &damage,
                        capacity,
                        Some(&update.velocities),
                        &render,
                    ).map_err(str::to_owned)?;
                    instance.buffers = new_buffers;
                    instance.solver_bindings = None;
                    instance.prepared = mesh;
                    instance.damage_render_indices = update.render_indices;
                    instance.render_topology = Some(gpu_topology);
                    instance.animation_cursor = AnimationCursor::default();
                    if let Some(source_animation) = frame.animation.as_ref() {
                        let rebuilt_animation =
                            expand_cloth_animation(source_animation, topology)?;
                        instance.buffers.upload_animation_sample(
                            queue,
                            &rebuilt_animation.current,
                            &[],
                        )?;
                    }
                    instance.topology_generation =
                        instance.topology_generation.wrapping_add(1).max(1);
                    topology_changed = true;
                }
            }

            if !topology_changed {
                let capacity_before = (
                    instance.buffers.config.max_vt_pairs,
                    instance.buffers.config.max_ee_pairs,
                );
                apply_contact_growth(device, queue, &mut instance.buffers, frame.object_id, contact_overflow);
                let capacity_after = (
                    instance.buffers.config.max_vt_pairs,
                    instance.buffers.config.max_ee_pairs,
                );
                if capacity_before != capacity_after {
                    instance.solver_bindings = None;
                }
            }
            // Only a topology rebuild invalidates the scheduler's old buffer
            // bindings. Stable cloth frames reuse the reconstruction already
            // submitted from the same scheduler as their fixed-step solver.
            if topology_changed {
                let render_scheduler = pollster::block_on(GpuSolverScheduler::new(
                    device,
                    queue,
                    &context.pipelines,
                    &instance.buffers,
                    Arc::clone(&context.weights),
                ))?;
                instance.solver_bindings = Some(render_scheduler.snapshot_bindings());
                let previous_positions = snapshot_previous_render_positions(
                    device, queue, instance.buffers.get("render_pos"),
                    &mut instance.previous_render, true,
                );
                let render = render_scheduler.reconstruct_render_mesh()?;
                render_buffers = (
                    render.positions.clone(), render.normals.clone(),
                    render.tangents.clone(), render.vertices, previous_positions,
                );
            }
            let (render_positions, render_normals, render_tangents,
                render_vertices, previous_positions) = render_buffers;
            let expected_vertices = instance.render_topology.as_ref()
                .map_or(source.cpu.vertices.len(), |topology| topology.vertex_lineage.len());
            if render_vertices as usize != expected_vertices {
                return Err(format!(
                    "cloth {} reconstruction produced {} vertices for {}-vertex active topology",
                    frame.object_id, render_vertices, expected_vertices
                ));
            }

            for draw in snapshot.instances.iter_mut().filter(|draw| {
                draw.object_id == frame.object_id && draw.mesh == frame.mesh
            }) {
                draw.model = Mat4::IDENTITY;
                draw.prev_model = Mat4::IDENTITY;
            }

            renderer.publish_gpu_deformable(GpuDeformableStream {
                object_id: frame.object_id,
                mesh: frame.mesh,
                current: render_positions,
                previous: previous_positions,
                normals: render_normals,
                tangents: render_tangents,
                vertices: render_vertices,
                topology: instance.render_topology.clone(),
                topology_generation: instance.topology_generation,
                reset_history: rebuild || topology_changed,
            })?;
        }
        Ok(())
    }
}

fn build_instance(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    context: &ClothGpuContext,
    source: &MeshAsset,
    frame: &ClothPlayFrame,
    topology_generation: u64,
) -> Result<ClothGpuInstance, String> {
    let simulation = world_simulation_mesh(frame.asset.mesh(), frame.model)?;
    let visual = world_render_mesh(source, frame.model)?;
    let simulation_uvs = (visual.positions.len() == simulation.rest_positions.len())
        .then_some(visual.uvs.as_slice());
    let mut pins=vec![false;simulation.rest_positions.len()];
    for &vertex in &frame.painted_pins {
        let pin=pins.get_mut(vertex as usize)
            .ok_or("painted pin vertex exceeds cloth simulation mesh")?;
        *pin=true;
    }
    if let Some(animation)=frame.animation.as_ref() {
        if animation.current.targets.len()!=pins.len() {
            return Err("animated pin count differs from cloth simulation mesh".into());
        }
        for (pin,target) in pins.iter_mut().zip(&animation.current.targets) {
            *pin|=target[3]==1.0;
        }
    }
    if !pins.is_empty() && pins.len() != simulation.rest_positions.len() {
        return Err("cloth hard-pin mapping differs from simulation vertex count".into());
    }

    let prepared = frame.component.prepare(&simulation, &pins, simulation_uvs)?;
    if let Some(animation) = frame.animation.as_ref() {
        if animation.current.targets.len() != prepared.positions.len() {
            return Err(
                "animated cloth cannot weld simulation vertices without a target remap".into()
            );
        }
    }

    let config = frame.component.solver_config(1.0 / 60.0).map_err(str::to_owned)?;
    let clock = FrameClock::new(&config, DEFAULT_MAX_STEPS_PER_FRAME).map_err(str::to_owned)?;
    let mut pool = BufferPool::new(device, queue, 1024 * 1024 * 1024);

    let (prepared, topology, fracture_cage, damage_render_indices, render_topology, buffers) =
        if let Some(tearing) = frame.tearing {
            validate_tearing_render_contract(source)?;
            let surfaces = (0..visual.triangles.len())
                .map(|face| source.surface_of_triangle(face as u32)
                    .ok_or("source cloth triangle has no material surface"))
                .collect::<Result<Vec<_>, _>>()?;
            let fracture_cage = FractureAwareCage::new(
                &prepared, visual.clone(), surfaces, source.surface_count(),
                frame.simulation_cage,
            )?;
            let topology = DynamicClothTopology::new(prepared, tearing)?;
            let (render, gpu_topology) = build_tearing_render_mesh(&fracture_cage, &topology)?;
            let damage = topology.prepare_damage()?;
            let buffer_config = play_buffer_config(topology.mesh(), &frame.rigid_colliders, frame.object_id)?;
            let buffers = SimulationBuffers::create_with_damage_and_render_mesh(
                &mut pool,
                topology.mesh(),
                buffer_config,
                context.fp16,
                &damage,
                topology.capacity(),
                None,
                &render,
            ).map_err(str::to_owned)?;
            let damage_render_indices = topology.render_indices().to_vec();
            let prepared = topology.mesh().clone();
            (
                prepared,
                Some(topology),
                Some(fracture_cage),
                damage_render_indices,
                Some(gpu_topology),
                buffers,
            )
        } else {
            let render = frame.simulation_cage.bind(&prepared, &visual)?;
            let buffer_config = play_buffer_config(&prepared, &frame.rigid_colliders, frame.object_id)?;
            let buffers = SimulationBuffers::create_with_render_mesh(
                &mut pool,
                &prepared,
                buffer_config,
                context.fp16,
                &render,
            ).map_err(str::to_owned)?;
            (prepared, None, None, Vec::new(), None, buffers)
        };

    Ok(ClothGpuInstance {
        mesh: frame.mesh,
        source_generation: source.generation,
        component: frame.component,
        simulation_cage: frame.simulation_cage,
        tearing: frame.tearing,
        painted_pins: frame.painted_pins.clone(),
        reset_epoch: frame.reset_epoch,
        prepared,
        topology,
        fracture_cage,
        damage_render_indices,
        render_topology,
        buffers,
        solver_bindings: None,
        previous_render: None,
        clock,
        config,
        animation_cursor: AnimationCursor::default(),
        topology_generation,
    })
}



struct SoftBodyGpuContext {
    pipelines: ComputePipelines,
    weights: Arc<GpuWeights>,
    fp16: bool,
}

impl SoftBodyGpuContext {
    fn new(device: &wgpu::Device) -> Result<Self, String> {
        let tier = ShaderTier::preferred(device);
        let precision = if tier.fp16() {
            WeightPrecision::Fp16
        } else {
            WeightPrecision::Fp32
        };
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let weights = GpuWeights::load(device, &root, precision)
            .map_err(|error| error.to_string())?;
        let pipelines = pollster::block_on(ComputePipelines::create(device, tier))?;
        Ok(Self {
            pipelines,
            weights,
            fp16: tier.fp16(),
        })
    }
}

struct SoftBodyGpuInstance {
    mesh: MeshId,
    source_generation: u64,
    component: SoftBodyComponent,
    reset_epoch: u64,
    prepared: PreparedMesh,
    buffers: SimulationBuffers,
    previous_render: Option<wgpu::Buffer>,
    clock: FrameClock,
    config: DeformableSolverConfig,
    animation_cursor: AnimationCursor,
    topology_generation: u64,
}

/// Render-thread owner for all Stage 12 tetrahedral soft-body solvers.
#[derive(Default)]
pub struct SoftBodyGpuRuntime {
    context: Option<SoftBodyGpuContext>,
    instances: BTreeMap<u64, SoftBodyGpuInstance>,
    last_time_s: Option<f32>,
}

impl SoftBodyGpuRuntime {
    pub fn peer_meshes(&self) -> Vec<PeerMesh> {
        self.instances.iter().filter(|(_, instance)| {
            !instance.prepared.faces.is_empty() || !instance.prepared.edges.is_empty()
        })
            .map(|(&object_id, instance)| PeerMesh {
                object_id,
                positions: instance.buffers.get("pos_curr").clone(),
                faces: instance.buffers.get("faces").clone(),
                face_count: instance.prepared.faces.len() as u32,
                edges: instance.buffers.get("edges").clone(),
                edge_count: instance.prepared.edges.len() as u32,
            }).collect()
    }

    pub fn update_and_publish(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut Renderer,
        snapshot: &mut RenderSnapshot,
        frames: &[SoftBodyPlayFrame],
    ) -> Result<(), String> {
        self.update_and_publish_with_peers(device, queue, renderer, snapshot, frames, None)
    }

    pub fn update_and_publish_with_peers(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut Renderer,
        snapshot: &mut RenderSnapshot,
        frames: &[SoftBodyPlayFrame],
        peers: Option<&InterObjectGpuContacts>,
    ) -> Result<(), String> {
        if frames.is_empty() {
            for object_id in self.instances.keys().copied().collect::<Vec<_>>() {
                renderer.remove_gpu_deformable(object_id);
            }
            self.instances.clear();
            self.last_time_s = None;
            return Ok(());
        }

        if self.context.is_none() {
            self.context = Some(SoftBodyGpuContext::new(device)?);
        }
        let context = self.context.as_ref().expect("soft body context initialized");

        let now = snapshot.time_s;
        let elapsed = match self.last_time_s {
            Some(previous) if now.is_finite() && previous.is_finite() && now >= previous => {
                f64::from((now - previous).min(0.5))
            }
            _ => 0.0,
        };
        self.last_time_s = Some(now);

        let active: BTreeSet<u64> = frames.iter().map(|frame| frame.object_id).collect();
        let removed: Vec<u64> = self.instances.keys()
            .copied().filter(|id| !active.contains(id)).collect();
        for object_id in removed {
            self.instances.remove(&object_id);
            renderer.remove_gpu_deformable(object_id);
        }

        for frame in frames {
            frame.component.validate().map_err(str::to_owned)?;
            let source = snapshot.meshes.try_asset(frame.mesh)
                .ok_or_else(|| format!("soft body {} references absent render mesh", frame.object_id))?;
            let source_generation = source.generation;
            let rebuild = self.instances.get(&frame.object_id).is_none_or(|instance| {
                instance.mesh != frame.mesh
                    || instance.source_generation != source_generation
                    || instance.component != frame.component
                    || instance.reset_epoch != frame.reset_epoch
            });

            if rebuild {
                let topology_generation = self.instances.get(&frame.object_id)
                    .map_or(1, |instance| instance.topology_generation.wrapping_add(1).max(1));
                renderer.remove_gpu_deformable(frame.object_id);
                let instance = build_soft_body_instance(
                    device,
                    queue,
                    context,
                    source,
                    frame,
                    topology_generation,
                )?;
                self.instances.insert(frame.object_id, instance);
            }

            let instance = self.instances.get_mut(&frame.object_id)
                .expect("soft body instance built above");
            let collider_scene = packed_play_colliders(&frame.rigid_colliders, frame.object_id)?;
            instance.buffers.ensure_collision_capacity(device, &collider_scene)?;
            let scheduler = pollster::block_on(GpuSolverScheduler::new(
                device,
                queue,
                &context.pipelines,
                &instance.buffers,
                Arc::clone(&context.weights),
            ))?;

            let mut options = StepOptions::default();
            options.rest_excl_r2 = instance.prepared.rest_excl_r2;
            let mut peer_hooks = make_peer_hooks(
                peers, device, queue, frame.object_id, &instance.buffers, options
            )?;
            let substep_count=instance.config.substeps;
            let sync=|_tick:graphon_deform::solver::schedule::FixedTick,substep:u32,_time:f64| {
                packed_play_colliders_at_alpha(
                    &frame.rigid_colliders,frame.object_id,
                    (substep+1) as f32/substep_count as f32)
            };

            let report = if let Some(animation) = frame.animation.as_ref() {
                if animation.current.targets.len() != instance.prepared.positions.len() {
                    return Err(format!(
                        "soft body {} animation target count differs from simulation vertices",
                        frame.object_id
                    ));
                }
                scheduler.advance_animated_frame_with_rigid(
                    &mut instance.clock,
                    &instance.config,
                    elapsed,
                    4,
                    animation,
                    &mut instance.animation_cursor,
                    Some(&instance.prepared),
                    &[],
                    |_| options,
                    &mut peer_hooks,
                    sync,
                )?
            } else {
                scheduler.advance_frame_with_rigid(
                    &mut instance.clock,
                    &instance.config,
                    elapsed,
                    4,
                    |_| Ok((options, CapsuleSet::default())),
                    &mut peer_hooks,
                    sync,
                )?
            };
            let contact_overflow = pending_contact_growth(&scheduler, report)?;
            let previous_positions = snapshot_previous_render_positions(
                device, queue, instance.buffers.get("render_pos"),
                &mut instance.previous_render, rebuild,
            );
            let render = scheduler.reconstruct_render_mesh()?;
            if render.vertices as usize != source.cpu.vertices.len() {
                return Err(format!(
                    "soft body {} reconstruction produced {} vertices for {}-vertex render mesh",
                    frame.object_id,
                    render.vertices,
                    source.cpu.vertices.len()
                ));
            }

            // Simulation and visual binding are world-space. The renderer must
            // not apply the scene transform a second time.
            for draw in snapshot.instances.iter_mut().filter(|draw| {
                draw.object_id == frame.object_id && draw.mesh == frame.mesh
            }) {
                draw.model = Mat4::IDENTITY;
                draw.prev_model = Mat4::IDENTITY;
            }

            renderer.publish_gpu_deformable(GpuDeformableStream {
                object_id: frame.object_id,
                mesh: frame.mesh,
                current: render.positions.clone(),
                previous: previous_positions,
                normals: render.normals.clone(),
                tangents: render.tangents.clone(),
                vertices: render.vertices,
                topology: None,
                topology_generation: instance.topology_generation,
                reset_history: rebuild,
            })?;
            drop(peer_hooks);
            drop(scheduler);
            apply_contact_growth(device, queue, &mut instance.buffers, frame.object_id, contact_overflow);
        }

        Ok(())
    }
}

fn build_soft_body_instance(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    context: &SoftBodyGpuContext,
    source: &MeshAsset,
    frame: &SoftBodyPlayFrame,
    topology_generation: u64,
) -> Result<SoftBodyGpuInstance, String> {
    let simulation = world_simulation_mesh(frame.asset.mesh(), frame.model)?;
    let DeformableTopology::Tetrahedra(tetrahedra) = &simulation.topology else {
        return Err("soft body requires tetrahedral simulation topology".into());
    };
    let tet_asset = TetrahedralMeshAsset::new(
        simulation.rest_positions.clone(),
        tetrahedra.clone(),
    )?;
    let visual = world_render_mesh(source, frame.model)?;

    let pins = frame.animation.as_ref().map_or_else(Vec::new, |animation| {
        animation.current.targets.iter().map(|target| target[3] == 1.0).collect()
    });
    if !pins.is_empty() && pins.len() != simulation.rest_positions.len() {
        return Err("soft body hard-pin mapping differs from simulation vertex count".into());
    }

    let prepared_soft = frame.component.prepare(
        &tet_asset,
        &pins,
        Some(&visual.positions),
    )?;
    if let Some(animation) = frame.animation.as_ref() {
        if animation.current.targets.len() != prepared_soft.mesh.positions.len() {
            return Err(
                "animated soft body cannot weld simulation vertices without a target remap".into()
            );
        }
    }

    let render = prepared_soft.bind_render_mesh(&visual)?;
    let config = DeformableSolverConfig {
        fixed_dt: 1.0 / 60.0,
        substeps: 2,
        iterations: 8,
        backend: DeformableBackend::Gpu,
    };
    config.validate().map_err(str::to_owned)?;
    let buffer_config = play_buffer_config(&prepared_soft.mesh, &frame.rigid_colliders, frame.object_id)?;
    let mut pool = BufferPool::new(device, queue, 1024 * 1024 * 1024);
    let buffers = SimulationBuffers::create_with_render_mesh(
        &mut pool,
        &prepared_soft.mesh,
        buffer_config,
        context.fp16,
        &render,
    ).map_err(str::to_owned)?;
    let clock = FrameClock::new(&config, DEFAULT_MAX_STEPS_PER_FRAME)
        .map_err(str::to_owned)?;

    Ok(SoftBodyGpuInstance {
        mesh: frame.mesh,
        source_generation: source.generation,
        component: frame.component.clone(),
        reset_epoch: frame.reset_epoch,
        prepared: prepared_soft.mesh,
        buffers,
        previous_render: None,
        clock,
        config,
        animation_cursor: AnimationCursor::default(),
        topology_generation,
    })
}



struct RodGpuContext {
    pipelines: ComputePipelines,
    weights: Arc<GpuWeights>,
    fp16: bool,
}
impl RodGpuContext {
    fn new(device: &wgpu::Device) -> Result<Self, String> {
        let tier = ShaderTier::preferred(device);
        let precision = if tier.fp16() { WeightPrecision::Fp16 } else { WeightPrecision::Fp32 };
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let weights = GpuWeights::load(device, &root, precision).map_err(|error| error.to_string())?;
        let pipelines = pollster::block_on(ComputePipelines::create(device, tier))?;
        Ok(Self { pipelines, weights, fp16: tier.fp16() })
    }
}

struct RodTopologyMap {
    chains: Vec<RodChain>,
    prepared_to_source: Vec<u32>,
    source_to_prepared: Vec<u32>,
    source_segment_to_prepared: Vec<u32>,
}

fn rod_topology_map(mesh: &DeformableMesh, model: Mat4) -> Result<RodTopologyMap, String> {
    let world = world_simulation_mesh(mesh, model)?;
    let DeformableTopology::Segments(segments) = &world.topology else {
        return Err("rod/hair runtime requires segment topology".into());
    };
    let vertex_count = world.rest_positions.len();
    let mut incoming = vec![0u32; vertex_count];
    let mut outgoing = vec![None::<(u32, usize)>; vertex_count];
    let mut referenced = vec![false; vertex_count];

    for (segment_index, &[from, to]) in segments.iter().enumerate() {
        let from = from as usize;
        let to = to as usize;
        if outgoing[from].replace((to as u32, segment_index)).is_some() {
            return Err("rod topology branches: multiple outgoing segments".into());
        }
        incoming[to] = incoming[to].checked_add(1).ok_or("rod incoming degree overflow")?;
        if incoming[to] > 1 {
            return Err("rod topology branches: multiple incoming segments".into());
        }
        referenced[from] = true;
        referenced[to] = true;
    }
    if referenced.iter().any(|used| !*used) {
        return Err("rod topology contains vertices outside all chains".into());
    }

    let roots: Vec<usize> = (0..vertex_count)
        .filter(|&v| incoming[v] == 0 && outgoing[v].is_some())
        .collect();
    if roots.is_empty() {
        return Err("rod topology has no directed root; closed loops are unsupported".into());
    }
    for v in 0..vertex_count {
        if !matches!((incoming[v], outgoing[v].is_some()), (0,true)|(1,true)|(1,false)) {
            return Err("rod topology is not a set of directed open chains".into());
        }
    }

    let mut visited_segments = vec![false; segments.len()];
    let mut source_to_prepared = vec![u32::MAX; vertex_count];
    let mut source_segment_to_prepared = vec![u32::MAX; segments.len()];
    let mut prepared_to_source = Vec::with_capacity(vertex_count);
    let mut chains = Vec::with_capacity(roots.len());
    let mut prepared_vertex = 0u32;
    let mut prepared_segment = 0u32;

    for root in roots {
        let mut source_vertices = vec![root as u32];
        let mut current = root;
        loop {
            let Some((next, source_segment)) = outgoing[current] else { break; };
            if std::mem::replace(&mut visited_segments[source_segment], true) {
                return Err("rod topology contains a directed cycle".into());
            }
            source_segment_to_prepared[source_segment] = prepared_segment;
            prepared_segment = prepared_segment.checked_add(1).ok_or("rod segment index overflow")?;
            source_vertices.push(next);
            current = next as usize;
        }
        let points = source_vertices.iter()
            .map(|&source| world.rest_positions[source as usize]).collect();
        chains.push(RodChain::new(points));
        for source in source_vertices {
            let slot = &mut source_to_prepared[source as usize];
            if *slot != u32::MAX { return Err("rod topology chains overlap".into()); }
            *slot = prepared_vertex;
            prepared_to_source.push(source);
            prepared_vertex = prepared_vertex.checked_add(1).ok_or("rod vertex index overflow")?;
        }
    }
    if visited_segments.iter().any(|v| !*v)
        || source_to_prepared.iter().any(|&v| v == u32::MAX)
        || source_segment_to_prepared.iter().any(|&v| v == u32::MAX)
    {
        return Err("rod topology contains a cycle or disconnected directed fragment".into());
    }
    Ok(RodTopologyMap { chains, prepared_to_source, source_to_prepared, source_segment_to_prepared })
}

fn remap_rod_sample(
    source: &AnimationSample,
    source_to_prepared: &[u32],
    source_segment_to_prepared: &[u32],
) -> Result<AnimationSample, String> {
    if source.targets.len() != source_to_prepared.len() {
        return Err("rod animation vertex mapping mismatch".into());
    }
    let mut out = AnimationSample::empty(source.targets.len());
    for (source_vertex, target) in source.targets.iter().copied().enumerate() {
        let prepared = source_to_prepared[source_vertex] as usize;
        if prepared >= out.targets.len() { return Err("rod prepared vertex mapping is out of range".into()); }
        out.targets[prepared] = target;
    }
    out.capsules = source.capsules.clone();
    for (&source_segment, &director) in &source.directors {
        let prepared = *source_segment_to_prepared.get(source_segment as usize)
            .ok_or("rod animation segment mapping mismatch")?;
        if out.directors.insert(prepared, director).is_some() {
            return Err("rod animation maps duplicate director segments".into());
        }
    }
    Ok(out)
}

fn remap_rod_animation(
    source: &AnimationFrame,
    source_to_prepared: &[u32],
    source_segment_to_prepared: &[u32],
) -> Result<AnimationFrame, String> {
    Ok(AnimationFrame {
        previous: remap_rod_sample(&source.previous, source_to_prepared, source_segment_to_prepared)?,
        current: remap_rod_sample(&source.current, source_to_prepared, source_segment_to_prepared)?,
        seconds: source.seconds,
        reset_epoch: source.reset_epoch,
    })
}

struct RodGpuInstance {
    mesh: MeshId,
    source_generation: u64,
    component: RodPlayComponent,
    reset_epoch: u64,
    prepared: PreparedRod,
    source_to_prepared: Vec<u32>,
    source_segment_to_prepared: Vec<u32>,
    buffers: SimulationBuffers,
    previous_render: Option<wgpu::Buffer>,
    clock: FrameClock,
    config: DeformableSolverConfig,
    animation_cursor: AnimationCursor,
    topology_generation: u64,
}

#[derive(Default)]
pub struct RodGpuRuntime {
    context: Option<RodGpuContext>,
    instances: BTreeMap<u64, RodGpuInstance>,
    last_time_s: Option<f32>,
}
impl RodGpuRuntime {
    pub fn peer_meshes(&self) -> Vec<PeerMesh> {
        self.instances.iter().filter(|(_, instance)| {
            !instance.prepared.mesh.faces.is_empty() || !instance.prepared.mesh.edges.is_empty()
        })
            .map(|(&object_id, instance)| PeerMesh {
                object_id,
                positions: instance.buffers.get("pos_curr").clone(),
                faces: instance.buffers.get("faces").clone(),
                face_count: instance.prepared.mesh.faces.len() as u32,
                edges: instance.buffers.get("edges").clone(),
                edge_count: instance.prepared.mesh.edges.len() as u32,
            }).collect()
    }

    pub fn update_and_publish(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut Renderer,
        snapshot: &mut RenderSnapshot,
        frames: &[RodPlayFrame],
    ) -> Result<(), String> {
        self.update_and_publish_with_peers(device, queue, renderer, snapshot, frames, None)
    }

    pub fn update_and_publish_with_peers(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut Renderer,
        snapshot: &mut RenderSnapshot,
        frames: &[RodPlayFrame],
        peers: Option<&InterObjectGpuContacts>,
    ) -> Result<(), String> {
        if frames.is_empty() {
            for object_id in self.instances.keys().copied().collect::<Vec<_>>() {
                renderer.remove_gpu_deformable(object_id);
            }
            self.instances.clear();
            self.last_time_s = None;
            return Ok(());
        }
        if self.context.is_none() { self.context = Some(RodGpuContext::new(device)?); }
        let context = self.context.as_ref().expect("rod context initialized");
        let now = snapshot.time_s;
        let elapsed = match self.last_time_s {
            Some(previous) if now.is_finite() && previous.is_finite() && now >= previous =>
                f64::from((now - previous).min(0.5)),
            _ => 0.0,
        };
        self.last_time_s = Some(now);

        let active: BTreeSet<u64> = frames.iter().map(|frame| frame.object_id).collect();
        let removed: Vec<u64> = self.instances.keys().copied().filter(|id| !active.contains(id)).collect();
        for object_id in removed {
            self.instances.remove(&object_id);
            renderer.remove_gpu_deformable(object_id);
        }

        for frame in frames {
            frame.component.validate().map_err(str::to_owned)?;
            let source = snapshot.meshes.try_asset(frame.mesh)
                .ok_or_else(|| format!("rod/hair {} references absent render mesh", frame.object_id))?;
            let rebuild = self.instances.get(&frame.object_id).is_none_or(|instance| {
                instance.mesh != frame.mesh
                    || instance.source_generation != source.generation
                    || instance.component != frame.component
                    || instance.reset_epoch != frame.reset_epoch
            });
            if rebuild {
                let generation = self.instances.get(&frame.object_id)
                    .map_or(1, |instance| instance.topology_generation.wrapping_add(1).max(1));
                renderer.remove_gpu_deformable(frame.object_id);
                self.instances.insert(
                    frame.object_id,
                    build_rod_instance(device, queue, context, source, frame, generation)?,
                );
            }

            let instance = self.instances.get_mut(&frame.object_id).expect("rod instance built");
            let collider_scene = packed_play_colliders(&frame.rigid_colliders, frame.object_id)?;
            instance.buffers.ensure_collision_capacity(device, &collider_scene)?;
            let scheduler = pollster::block_on(GpuSolverScheduler::new(
                device, queue, &context.pipelines, &instance.buffers, Arc::clone(&context.weights)
            ))?;
            let mut options = StepOptions::default();
            instance.component.configure_step(&mut options, frame.wind);
            options.rest_excl_r2 = instance.prepared.mesh.rest_excl_r2;
            let mut peer_hooks = make_peer_hooks(
                peers, device, queue, frame.object_id, &instance.buffers, options
            )?;
            let substep_count=instance.config.substeps;
            let sync=|_tick:graphon_deform::solver::schedule::FixedTick,substep:u32,_time:f64| {
                packed_play_colliders_at_alpha(
                    &frame.rigid_colliders,frame.object_id,
                    (substep+1) as f32/substep_count as f32)
            };

            let report = if let Some(animation) = frame.animation.as_ref() {
                let animation = instance.component.prepare_animation(
                    animation, &instance.source_to_prepared, &instance.source_segment_to_prepared
                )?;
                scheduler.advance_animated_frame_with_rigid(
                    &mut instance.clock, &instance.config, elapsed, 4, &animation,
                    &mut instance.animation_cursor, Some(&instance.prepared.mesh),
                    &instance.prepared.mesh.rod_rest_director, |_| options, &mut peer_hooks,
                    sync,
                )?
            } else {
                scheduler.advance_frame_with_rigid(
                    &mut instance.clock, &instance.config, elapsed, 4,
                    |_| Ok((options, CapsuleSet::default())), &mut peer_hooks,
                    sync,
                )?
            };
            let contact_overflow = pending_contact_growth(&scheduler, report)?;

            let previous_positions = snapshot_previous_render_positions(
                device, queue, instance.buffers.get("ribbon_pos"),
                &mut instance.previous_render, rebuild,
            );
            let ribbons = scheduler.build_rod_ribbons(
                snapshot.camera.position.to_array(), instance.component.ribbon_half_width()
            )?;
            if ribbons.vertices as usize != source.cpu.vertices.len() {
                return Err(format!(
                    "rod/hair {} ribbon output has {} vertices for {}-vertex render mesh",
                    frame.object_id, ribbons.vertices, source.cpu.vertices.len()
                ));
            }
            for draw in snapshot.instances.iter_mut().filter(|draw|
                draw.object_id == frame.object_id && draw.mesh == frame.mesh
            ) {
                draw.model = Mat4::IDENTITY;
                draw.prev_model = Mat4::IDENTITY;
            }
            renderer.publish_gpu_deformable(GpuDeformableStream {
                object_id: frame.object_id,
                mesh: frame.mesh,
                current: ribbons.positions.clone(),
                previous: previous_positions,
                normals: ribbons.normals.clone(),
                tangents: ribbons.tangents.clone(),
                vertices: ribbons.vertices,
                topology: None,
                topology_generation: instance.topology_generation,
                reset_history: rebuild,
            })?;
            drop(peer_hooks);
            drop(scheduler);
            apply_contact_growth(device, queue, &mut instance.buffers, frame.object_id, contact_overflow);
        }
        Ok(())
    }
}

fn build_rod_instance(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    context: &RodGpuContext,
    source: &MeshAsset,
    frame: &RodPlayFrame,
    topology_generation: u64,
) -> Result<RodGpuInstance, String> {
    let topology = rod_topology_map(frame.asset.mesh(), frame.model)?;
    let expected = topology.source_to_prepared.len().checked_mul(2)
        .ok_or("rod ribbon render vertex count overflow")?;
    if source.cpu.vertices.len() != expected {
        return Err(format!(
            "rod/hair render mesh must contain two ribbon vertices per source node: expected {}, found {}",
            expected, source.cpu.vertices.len()
        ));
    }
    let mut prepared = frame.component.prepare(&topology.chains)?;
    if prepared.mesh.rod_ribbon_output.len() != topology.prepared_to_source.len() {
        return Err("rod ribbon/source mapping count mismatch".into());
    }
    prepared.mesh.rod_ribbon_output.clone_from(&topology.prepared_to_source);
    if let Some(animation) = frame.animation.as_ref() {
        let animation = frame.component.prepare_animation(
            animation, &topology.source_to_prepared, &topology.source_segment_to_prepared
        )?;
        animation.current.mark_hard_pins(&mut prepared.mesh)?;
    }

    let config = DeformableSolverConfig {
        fixed_dt: 1.0 / 60.0, substeps: 2, iterations: 8, backend: DeformableBackend::Gpu,
    };
    config.validate().map_err(str::to_owned)?;
    let buffer_config = play_buffer_config(&prepared.mesh, &frame.rigid_colliders, frame.object_id)?;
    let mut pool = BufferPool::new(device, queue, 1024 * 1024 * 1024);
    let buffers = SimulationBuffers::create(&mut pool, &prepared.mesh, buffer_config, context.fp16)
        .map_err(str::to_owned)?;
    let clock = FrameClock::new(&config, DEFAULT_MAX_STEPS_PER_FRAME).map_err(str::to_owned)?;
    Ok(RodGpuInstance {
        mesh: frame.mesh,
        source_generation: source.generation,
        component: frame.component,
        reset_epoch: frame.reset_epoch,
        prepared,
        source_to_prepared: topology.source_to_prepared,
        source_segment_to_prepared: topology.source_segment_to_prepared,
        buffers,
        previous_render: None,
        clock,
        config,
        animation_cursor: AnimationCursor::default(),
        topology_generation,
    })
}

fn world_simulation_mesh(source: &DeformableMesh, model: Mat4) -> Result<DeformableMesh, String> {
    if !model.is_finite() {
        return Err("deformable world transform is non-finite".into());
    }
    let mut mesh = source.clone();
    for position in &mut mesh.rest_positions {
        *position = model.transform_point3(Vec3::from_array(*position)).to_array();
    }
    mesh.validate().map_err(str::to_owned)?;
    Ok(mesh)
}

fn world_render_mesh(source: &MeshAsset, model: Mat4) -> Result<RenderMeshAsset, String> {
    if source.cpu.indices.len() % 3 != 0 {
        return Err("deformable render mesh is not a triangle list".into());
    }
    let positions = source.cpu.vertices.iter()
        .map(|vertex| model.transform_point3(Vec3::new(vertex[0], vertex[1], vertex[2])).to_array())
        .collect();
    let uvs = source.cpu.vertices.iter().map(|vertex| [vertex[6], vertex[7]]).collect();
    let triangles = source.cpu.indices.chunks_exact(3)
        .map(|tri| [tri[0], tri[1], tri[2]])
        .collect();
    let render = RenderMeshAsset { positions, triangles, uvs };
    render.validate().map_err(str::to_owned)?;
    Ok(render)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deformable_assets::WindVolume;

    #[test]
    fn wind_volumes_are_transformed_and_averaged() {
        let model = Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let wind = effective_wind(model, &[
            WindVolume {
                half_extents: [1.0; 3],
                velocity: [1.0, 0.0, 0.0],
                turbulence: 0.0,
            },
            WindVolume {
                half_extents: [1.0; 3],
                velocity: [3.0, 0.0, 0.0],
                turbulence: 0.0,
            },
        ]);
        assert!(wind[0].abs() < 1e-5);
        assert!((wind[2] + 2.0).abs() < 1e-5);
    }
}
