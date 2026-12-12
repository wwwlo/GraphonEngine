//! Persistent Stage 11 cloth runtime owned by the render thread.
//!
//! The main thread sends immutable Play inputs. The render thread owns every
//! wgpu object, advances tinyNeDO on the renderer device/queue, reconstructs the
//! visual cage on GPU and publishes the resulting stream directly to
//! graphon_render::DeformableGpuBridge. No simulation vertex readback occurs.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
    time::Instant,
};

use glam::{Mat4, Vec3};
use graphon_deform::{
    animation::{AnimationCursor, AnimationFrame, AnimationSample},
    cloth::ClothComponent,
    collision::{
        CollisionFilter, CollisionScene, ContactMaterial, PackedCollisionFrame,
        PackedCollisionScene,
    },
    damage::{DynamicClothTopology, TearingComponent},
    gpu::{
        allocator::BufferPool,
        compute::{ComputePipelines, ShaderTier},
        simulation_buffers::{BufferConfig, SimulationBuffers},
        weights::GpuWeights,
    },
    mesh::DeformableMesh,
    preprocess::PreparedMesh,
    render_mesh::{
        fracture::FractureAwareCage, PreparedRenderMesh, RenderMeshAsset, SimulationCageComponent,
    },
    rods::{HairSimulationComponent, PreparedRod, RodChain, RodComponent},
    soft_body::{SoftBodyComponent, TetrahedralMeshAsset},
    solver::{
        gpu_schedule::{
            AsyncSolverReadback, ContactDiagnostics, GpuSolverBindingCache, GpuSolverScheduler,
            SolverSubmissionBatch,
        },
        schedule::{realtime_owner_slots, FrameClock, FrameReport, DEFAULT_MAX_STEPS_PER_FRAME},
        step_params::StepOptions,
        uniforms::CapsuleSet,
        weights::WeightPrecision,
    },
    topology::DeformableTopology,
    DeformableAsset, DeformableBackend, DeformableSolverConfig,
};
use graphon_physics::ColliderSnapshot;
use graphon_render::{
    deformable_gpu::{DeformableAttributeSource, GpuDeformableStream, GpuDeformableTopology},
    gpu_timer::{GpuTimer, GpuTimerFrame},
    mesh::{MeshAsset, MeshId},
    render_graph::{ClothProfile, PassKey},
    RenderSnapshot, Renderer,
};

fn profile_ms(start: Instant) -> f32 {
    start.elapsed().as_secs_f32() * 1000.0
}

fn record_cloth_pairs(
    timer: Option<GpuTimerFrame<'_>>,
    keys: &mut Vec<PassKey>,
    label: &str,
    sequence: u64,
) {
    if let Some(timer) = timer {
        let pairs = timer.cursor.load(std::sync::atomic::Ordering::Relaxed) / 2;
        while keys.len() < pairs as usize {
            keys.push(PassKey {
                stage: sequence as usize,
                label: label.to_owned(),
                occurrence: 0,
            });
        }
    }
}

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
    if overflow == 0 {
        return;
    }
    match buffers.grow_contact_capacity(device, queue, overflow) {
        Ok(true) => log::info!(
            "deformable {object_id} contact capacity grew: VT={}, EE={}",
            buffers.config.max_vt_pairs,
            buffers.config.max_ee_pairs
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
    if previous
        .as_ref()
        .is_none_or(|buffer| buffer.size() != bytes)
    {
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

fn snapshot_previous_render_positions_into(
    device: &wgpu::Device,
    batch: &mut SolverSubmissionBatch<'_>,
    source: &wgpu::Buffer,
    previous: &mut Option<wgpu::Buffer>,
    reset_history: bool,
) -> wgpu::Buffer {
    if reset_history {
        *previous = None;
        return source.clone();
    }
    let bytes = source.size();
    if previous
        .as_ref()
        .is_none_or(|buffer| buffer.size() != bytes)
    {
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
    batch
        .encoder()
        .copy_buffer_to_buffer(source, 0, previous_buffer, 0, bytes);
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
    world: &World,
    rigid_colliders: Arc<Vec<ColliderSnapshot>>,
) -> Vec<ClothPlayFrame> {
    if !world.playing {
        return Vec::new();
    }
    let Some(state) = world.deformable_play.as_ref() else {
        return Vec::new();
    };
    let mut frames = Vec::new();
    for (&object_id, active) in &state.entities {
        let (Some(component), Some(asset)) = (active.components.cloth, active.asset.as_ref())
        else {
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
    world: &World,
    rigid_colliders: Arc<Vec<ColliderSnapshot>>,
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
        match self {
            Self::Rod(v) => v.validate(),
            Self::Hair(v) => v.validate(),
        }
    }
    fn prepare(self, chains: &[RodChain]) -> Result<PreparedRod, String> {
        match self {
            Self::Rod(v) => v.prepare(chains),
            Self::Hair(v) => v.prepare(chains),
        }
    }
    fn configure_step(self, options: &mut StepOptions, wind: [f64; 3]) {
        match self {
            Self::Rod(v) => v.configure_step(options, wind),
            Self::Hair(v) => v.configure_step(options, wind),
        }
    }
    fn ribbon_half_width(self) -> f32 {
        match self {
            Self::Rod(v) => v.radius,
            Self::Hair(v) => v.rod.radius,
        }
        .max(1.0e-5)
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
    world: &World,
    rigid_colliders: Arc<Vec<ColliderSnapshot>>,
) -> Vec<RodPlayFrame> {
    if !world.playing {
        return Vec::new();
    }
    let Some(state) = world.deformable_play.as_ref() else {
        return Vec::new();
    };
    let mut frames = Vec::new();
    for (&object_id, active) in &state.entities {
        let Some(asset) = active.asset.as_ref() else {
            continue;
        };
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
pub fn collect_play_frames(
    world: &World,
) -> (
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
fn packed_play_colliders(
    snapshots: &[ColliderSnapshot],
    owner: u64,
) -> Result<PackedCollisionScene, String> {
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
    snapshots: &[ColliderSnapshot],
    owner: u64,
    alpha: f32,
) -> Result<PackedCollisionScene, String> {
    let filter = CollisionFilter {
        owner_entity: Some(owner),
        ..CollisionFilter::default()
    };
    CollisionScene::from_snapshots_at_alpha(snapshots, filter, ContactMaterial::default(), alpha)?
        .pack()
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
    config.max_colliders = config
        .max_colliders
        .max(u32::try_from(packed.colliders.len()).map_err(|_| "Play collider count exceeds u32")?);
    config.max_collision_triangles = config.max_collision_triangles.max(
        u32::try_from(packed.triangles.len()).map_err(|_| "Play collider triangles exceed u32")?,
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
    [
        f64::from(average.x),
        f64::from(average.y),
        f64::from(average.z),
    ]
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
        let weights =
            GpuWeights::load(device, &root, precision).map_err(|error| error.to_string())?;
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
    resident: Option<(
        graphon_deform::gpu::resident_cloth::GpuResidentCloth,
        graphon_deform::gpu::resident_render_cage::GpuResidentRenderCage,
    )>,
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
    damage_slot: AsyncSolverReadback,
    damage_probe: AsyncSolverReadback,
    damage_probe_tick: u64,
    contact_slot: AsyncSolverReadback,
    readback_failed: Option<String>,
    last_contacts: ContactDiagnostics,
    contact_probe_tick: u64,
    broadphase_cooldown: u32,
}

#[derive(Default)]
pub struct ClothGpuRuntime {
    context: Option<ClothGpuContext>,
    instances: BTreeMap<u64, ClothGpuInstance>,
    last_time_s: Option<f32>,
    profile: ClothProfile,
    profile_timer: Option<GpuTimer>,
    tick_cost_ms: Option<f32>,
    step_budget: u32,
    uploads: Option<wgpu::util::StagingBelt>,
    // Bound outstanding physics work; completion callbacks measure queue latency.
    in_flight: std::collections::VecDeque<std::sync::mpsc::Receiver<f32>>,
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
            targets: topology
                .expand_pin_targets(&sample.targets)
                .map_err(str::to_owned)?,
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
        vertex_sources: Some(Arc::from(
            update
                .vertex_sources
                .into_iter()
                .map(|source| DeformableAttributeSource {
                    vertices: source.vertices,
                    weights: source.weights,
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        )),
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
        if instance.resident.is_some() {
            return None;
        }
        Some((
            instance.topology_generation,
            instance.prepared.positions.len(),
            instance.render_topology.as_ref()?.vertex_lineage.len(),
        ))
    }

    /// Explicit diagnostic handle. Normal Play never maps this buffer.
    pub fn live_gpu_topology(&self, object_id: u64) -> Option<(&wgpu::Buffer, u32)> {
        let (owner, cage) = self.instances.get(&object_id)?.resident.as_ref()?;
        Some((owner.state(), cage.vertices()))
    }

    pub fn live_clock(&self, object_id: u64) -> Option<FrameReport> {
        self.instances
            .get(&object_id)
            .map(|instance| instance.clock.report())
    }

    pub fn peer_meshes(&self) -> Vec<PeerMesh> {
        self.instances
            .iter()
            .filter(|(_, instance)| {
                !instance.prepared.faces.is_empty() || !instance.prepared.edges.is_empty()
            })
            .map(|(&object_id, instance)| PeerMesh {
                object_id,
                positions: instance.buffers.get("pos_curr").clone(),
                faces: instance.buffers.get("faces").clone(),
                face_count: instance
                    .resident
                    .as_ref()
                    .map_or(instance.prepared.faces.len() as u32, |(owner, _)| {
                        owner.layout().faces
                    }),
                edges: instance.buffers.get("edges").clone(),
                edge_count: instance
                    .resident
                    .as_ref()
                    .map_or(instance.prepared.edges.len() as u32, |(owner, _)| {
                        owner.layout().edges
                    }),
            })
            .collect()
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
        let previous_worst = self.profile.worst_object;
        // Poll callbacks without waiting on the render thread.
        device
            .poll(wgpu::PollType::Poll)
            .map_err(|e| e.to_string())?;
        let mut completed_cost = None;
        while let Some(receiver) = self.in_flight.front() {
            match receiver.try_recv() {
                Ok(cost) => {
                    completed_cost = Some(cost);
                    self.in_flight.pop_front();
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.in_flight.pop_front();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
            }
        }
        let gpu_backpressure = self.in_flight.len() >= 4;
        // Completion latency includes earlier render work and CPU polling delay,
        // so it is a pressure signal, not a per-tick GPU execution timestamp.
        // Never throttle fixed ticks merely because the render rate exceeds 60 Hz.
        if frames.is_empty() || self.profile.objects != frames.len() as u32 {
            self.tick_cost_ms = None;
            self.step_budget = 2;
        } else {
            if let Some(cost) = completed_cost.filter(|cost| cost.is_finite() && *cost > 0.0) {
                self.tick_cost_ms =
                    Some(self.tick_cost_ms.map_or(cost, |old| old * 0.8 + cost * 0.2));
            }
            // Recover debt when the queue drains; keep one tick available under
            // pressure and permit at least two when there is queue headroom.
            let desired = match self.in_flight.len() {
                0 => {
                    if self.tick_cost_ms.is_some_and(|cost| cost < 8.0) {
                        4
                    } else {
                        3
                    }
                }
                1 => 2,
                2 if self
                    .instances
                    .values()
                    .any(|instance| instance.clock.overdue_ticks() >= 2) =>
                {
                    2
                }
                _ => 1,
            };
            self.step_budget = desired.min(self.step_budget.max(1) + 1);
        }
        let sequence = self.profile.sequence.wrapping_add(1).max(1);
        self.profile = ClothProfile {
            sequence,
            objects: frames.len() as u32,
            fixed_step_budget: self.step_budget.max(1),
            gpu_backpressure_frames: u32::from(gpu_backpressure),
            ..Default::default()
        };
        let start = Instant::now();
        let gpu_enabled = graphon_render::gpu_timer::gpu_timing_enabled()
            && device.features().contains(wgpu::Features::TIMESTAMP_QUERY);
        self.profile.gpu_detail_supported = device
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES);
        let detail_target = if gpu_enabled
            && self.profile.gpu_detail_supported
            && crate::profiler_panel::cloth_gpu_detail_enabled()
        {
            frames
                .iter()
                .find(|frame| frame.object_id == previous_worst)
                .or_else(|| frames.first())
                .map(|frame| frame.object_id)
        } else {
            None
        };
        let mut timer = self.profile_timer.take();
        if gpu_enabled && !frames.is_empty() && timer.is_none() {
            timer = Some(GpuTimer::new(device));
        }
        let mut keys = Vec::new();
        if let Some(timer) = timer.as_mut() {
            timer.ensure_period(queue);
            timer.poll_ready();
            let times = std::mem::take(&mut timer.last_pass_ms);
            let labels = std::mem::take(&mut timer.last_pass_keys);
            if gpu_enabled && !frames.is_empty() && times.len() == labels.len() && !times.is_empty()
            {
                self.profile.gpu_sequence = labels[0].stage as u64;
                self.profile.gpu_expected_pairs = labels[0].occurrence;
                for (ms, key) in times.into_iter().zip(labels) {
                    let slot = match key.label.as_str() {
                        "solver" => {
                            self.profile.gpu_pairs += 1;
                            &mut self.profile.gpu_solver_ms
                        }
                        "reconstruction" => {
                            self.profile.gpu_pairs += 1;
                            &mut self.profile.gpu_reconstruction_ms
                        }
                        label => {
                            let mut parts = label.split('|');
                            let (Some(kind), Some(object), Some(expected), Some(phase)) =
                                (parts.next(), parts.next(), parts.next(), parts.next())
                            else {
                                continue;
                            };
                            if kind == "peer_kernel" {
                                if let Some(index) =
                                    graphon_render::render_graph::CLOTH_GPU_PEER_KERNELS
                                        .iter()
                                        .position(|name| *name == phase)
                                {
                                    self.profile.gpu_detail_object = object.parse().unwrap_or(0);
                                    self.profile.gpu_peer_expected = expected.parse().unwrap_or(0);
                                    self.profile.gpu_peer_pairs += 1;
                                    let slot = &mut self.profile.gpu_peer_ms[index];
                                    *slot = Some(slot.unwrap_or(0.0) + ms);
                                }
                                continue;
                            }
                            if kind == "kernel" {
                                if let Some(index) = graphon_render::render_graph::CLOTH_GPU_KERNELS
                                    .iter()
                                    .position(|name| *name == phase)
                                {
                                    self.profile.gpu_detail_object = object.parse().unwrap_or(0);
                                    self.profile.gpu_kernel_expected =
                                        expected.parse().unwrap_or(0);
                                    self.profile.gpu_kernel_pairs += 1;
                                    let slot = &mut self.profile.gpu_kernel_ms[index];
                                    *slot = Some(slot.unwrap_or(0.0) + ms);
                                }
                                continue;
                            }
                            if kind != "detail" {
                                continue;
                            }
                            let Some(index) = graphon_render::render_graph::CLOTH_GPU_PHASES
                                .iter()
                                .position(|name| *name == phase)
                            else {
                                continue;
                            };
                            self.profile.gpu_detail_object = object.parse().unwrap_or(0);
                            self.profile.gpu_detail_expected = expected.parse().unwrap_or(0);
                            self.profile.gpu_detail_pairs += 1;
                            &mut self.profile.gpu_detail_ms[index]
                        }
                    };
                    *slot = Some(slot.unwrap_or(0.0) + ms);
                }
            }
        }
        let view = timer
            .as_ref()
            .filter(|_| gpu_enabled)
            .map(GpuTimer::frame_view);
        let mut expected = 0;
        let result = self.update_profiled(
            device,
            queue,
            renderer,
            snapshot,
            frames,
            peers,
            view,
            detail_target,
            &mut keys,
            &mut expected,
        );
        if let Some(timer) = timer.as_mut() {
            if result.is_ok() && timer.used_slots() > 0 {
                for key in &mut keys {
                    key.occurrence = expected;
                }
                let mut encoder = device.create_command_encoder(&Default::default());
                timer.finish_frame(&mut encoder, keys);
                queue.submit([encoder.finish()]);
                timer.begin_map();
            } else if result.is_err() {
                timer.abort_frame();
            }
        }
        self.profile.total_ms = profile_ms(start);
        self.profile.failed = result.is_err();
        if result.is_ok() && self.profile.fixed_steps > 0 {
            let scale = self.profile.objects as f32 / self.profile.fixed_steps as f32;
            let (sender, receiver) = std::sync::mpsc::channel();
            queue.on_submitted_work_done(move || {
                let _ = sender.send(profile_ms(start) * scale);
            });
            self.in_flight.push_back(receiver);
        }
        self.profile_timer = timer;
        result
    }

    pub fn profile(&self) -> ClothProfile {
        self.profile
    }

    #[allow(clippy::too_many_arguments)]
    fn update_profiled(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        renderer: &mut Renderer,
        snapshot: &mut RenderSnapshot,
        frames: &[ClothPlayFrame],
        peers: Option<&InterObjectGpuContacts>,
        timer: Option<GpuTimerFrame<'_>>,
        detail_target: Option<u64>,
        keys: &mut Vec<PassKey>,
        expected: &mut u32,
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
                f64::from(now) - f64::from(previous)
            }
            _ => 0.0,
        };
        self.last_time_s = Some(now);

        let active: BTreeSet<u64> = frames.iter().map(|frame| frame.object_id).collect();
        if active.len() != frames.len() {
            return Err("duplicate cloth object in frame batch".into());
        }
        let mut batch = SolverSubmissionBatch::with_uploads(device, queue, self.uploads.take());
        let removed: Vec<u64> = self
            .instances
            .keys()
            .copied()
            .filter(|id| !active.contains(id))
            .collect();
        for object_id in removed {
            self.instances.remove(&object_id);
            renderer.remove_gpu_deformable(object_id);
        }

        // Stable ordering for on-time objects; overdue objects get first
        // access to the shared queue without starving the others.
        let mut ordered: Vec<_> = frames.iter().collect();
        ordered.sort_by_key(|frame| {
            std::cmp::Reverse(
                self.instances
                    .get(&frame.object_id)
                    .map_or(0, |instance| instance.clock.overdue_ticks()),
            )
        });
        let queue_depth = self.in_flight.len();
        let mut remaining_extra = self.step_budget.saturating_sub(1);
        let mut owner_slots = realtime_owner_slots(elapsed, f64::from(1.0f32 / 60.0), frames.len());
        self.profile.fixed_step_budget = 0;
        for frame in ordered {
            let object_start = Instant::now();
            frame.component.validate().map_err(str::to_owned)?;
            if let Some(tearing) = frame.tearing {
                tearing.validate().map_err(str::to_owned)?;
            }
            let source = snapshot.meshes.try_asset(frame.mesh).ok_or_else(|| {
                format!("cloth {} references absent render mesh", frame.object_id)
            })?;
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
                batch.flush();
                self.profile.rebuilds += 1;
                let topology_generation =
                    self.instances.get(&frame.object_id).map_or(1, |instance| {
                        instance.topology_generation.wrapping_add(1).max(1)
                    });
                renderer.remove_gpu_deformable(frame.object_id);
                let instance =
                    build_instance(device, queue, context, source, frame, topology_generation)?;
                self.instances.insert(frame.object_id, instance);
            }

            let instance = self
                .instances
                .get_mut(&frame.object_id)
                .expect("cloth instance built above");
            if let Some(error) = &instance.readback_failed {
                return Err(format!(
                    "cloth {} async readback failed; reset required: {error}",
                    frame.object_id
                ));
            }
            self.profile.setup_ms += profile_ms(object_start);
            let start = Instant::now();
            let damage_readback = if instance.damage_slot.is_pending() {
                match instance.damage_slot.try_damage(&instance.buffers) {
                    Ok(value) => value,
                    Err(error) => {
                        instance.readback_failed = Some(error.clone());
                        return Err(error);
                    }
                }
            } else {
                None
            };
            let needs_damage_snapshot = match instance.damage_probe.try_damage_header() {
                Ok(Some(header)) => {
                    self.profile.damage_probes += 1;
                    let capacity = instance
                        .buffers
                        .damage_component()
                        .map_or(0, |c| c.event_capacity);
                    if header.overflowed || header.count > capacity {
                        let error = "persistent structural damage stream overflowed".to_owned();
                        instance.readback_failed = Some(error.clone());
                        return Err(error);
                    }
                    header.count != 0
                }
                Ok(None) => false,
                Err(error) => {
                    instance.readback_failed = Some(error.clone());
                    return Err(error);
                }
            };
            if let Some(readback) = damage_readback.as_ref() {
                if readback.events.events.is_empty() || readback.events.overflowed {
                    let error =
                        "invalid conditional damage snapshot (empty or overflowed)".to_owned();
                    instance.readback_failed = Some(error.clone());
                    return Err(error);
                }
                self.profile.damage_structural_events += readback.events.events.len() as u64;
            }
            if damage_readback.is_some() {
                self.profile.damage_readbacks += 1;
            }
            self.profile.damage_readback_ms += profile_ms(start);

            let start = Instant::now();
            let contact = match instance.contact_slot.try_contact() {
                Ok(value) => value,
                Err(error) => {
                    // The captured sticky bits may have been cleared. Fail
                    // closed instead of silently losing an overflow report.
                    instance.readback_failed = Some(error.clone());
                    return Err(error);
                }
            };
            if let Some(diag) = contact {
                instance.last_contacts = diag;
                self.profile.max_sampled_motion =
                    self.profile.max_sampled_motion.max(diag.max_motion());
                self.profile.contact_probes += 1;
                self.profile.sampled_vt_pairs += u64::from(diag.vt_pairs);
                self.profile.sampled_ee_pairs += u64::from(diag.ee_pairs);
                let overflow = diag.sticky_overflow & 3;
                self.profile.contact_overflow_bits |= overflow;
                if overflow != 0 {
                    batch.flush();
                    instance.broadphase_cooldown = 4;
                    match instance
                        .buffers
                        .grow_contact_capacity_preserving_overflow(device, queue, overflow)
                    {
                        Ok(true) => {
                            instance.solver_bindings = None;
                            self.profile.contact_growths += 1;
                        }
                        Ok(false) => {}
                        Err(error) => log::warn!(
                            "cloth {} contact growth: {error}; GPU fallback remains active",
                            frame.object_id
                        ),
                    }
                }
            }
            self.profile.contact_readback_ms += profile_ms(start);

            let start = Instant::now();
            let mut topology_changed = false;
            if let Some(readback) = damage_readback {
                let topology = instance
                    .topology
                    .as_mut()
                    .expect("damage readback requires topology");
                let update = match topology.apply_readback(&readback) {
                    Ok(update) => update,
                    Err(error) => {
                        instance.readback_failed = Some(error.clone());
                        return Err(error);
                    }
                };
                // GPU visual lineage indexes the original high-resolution
                // render mesh, not the low-poly solver lineage; comparing them
                // forces an expensive topology rebuild on every fixed tick.
                let render_changed = update.changed
                    || instance.damage_render_indices != update.render_indices
                    || update.new_vertices > 0;
                instance.prepared = topology.mesh().clone();

                if render_changed {
                    batch.flush();
                    let (render, gpu_topology) = build_tearing_render_mesh(
                        instance
                            .fracture_cage
                            .as_ref()
                            .expect("tearing cage initialized"),
                        topology,
                    )?;
                    let damage = topology.prepare_streaming_damage()?;
                    let capacity = topology.capacity();
                    let mesh = topology.mesh().clone();
                    let mut buffer_config =
                        play_buffer_config(&mesh, &frame.rigid_colliders, frame.object_id)?;
                    buffer_config.max_vt_pairs = buffer_config
                        .max_vt_pairs
                        .max(instance.buffers.config.max_vt_pairs);
                    buffer_config.max_ee_pairs = buffer_config
                        .max_ee_pairs
                        .max(instance.buffers.config.max_ee_pairs);
                    let mut pool = BufferPool::new(device, queue, 1024 * 1024 * 1024);
                    let mut new_buffers = SimulationBuffers::create_with_damage_and_render_mesh(
                        &mut pool,
                        &mesh,
                        buffer_config,
                        context.fp16,
                        &damage,
                        capacity,
                        Some(&update.velocities),
                        &render,
                    )
                    .map_err(str::to_owned)?;
                    new_buffers.enable_streaming_damage()?;
                    instance.buffers = new_buffers;
                    instance.solver_bindings = None;
                    instance.prepared = mesh;
                    instance.damage_render_indices = update.render_indices;
                    instance.render_topology = Some(gpu_topology);
                    instance.animation_cursor = AnimationCursor::default();
                    if let Some(source_animation) = frame.animation.as_ref() {
                        let rebuilt_animation = expand_cloth_animation(source_animation, topology)?;
                        instance.buffers.upload_animation_sample(
                            queue,
                            &rebuilt_animation.current,
                            &[],
                        )?;
                    }
                    instance.topology_generation =
                        instance.topology_generation.wrapping_add(1).max(1);
                    topology_changed = true;
                    instance.broadphase_cooldown = 4;
                    self.profile.topology_changes += 1;
                }
            }

            self.profile.topology_ms += profile_ms(start);
            let mut setup_start = Instant::now();
            let budget = instance
                .clock
                .realtime_step_budget(elapsed, queue_depth, remaining_extra);
            self.profile.fixed_step_budget = self.profile.fixed_step_budget.max(budget);
            let discarded = instance.clock.queue_realtime_elapsed(elapsed, budget)?;
            self.profile.dropped_simulation_ms = self
                .profile
                .dropped_simulation_ms
                .max((discarded * 1000.0) as f32);
            let paused_for_damage = instance.damage_slot.is_pending() || needs_damage_snapshot;
            let paused = paused_for_damage || self.profile.gpu_backpressure_frames != 0;
            if paused_for_damage {
                self.profile.damage_pending_objects += 1;
            }
            if paused && instance.clock.ready_steps() != 0 {
                self.profile.simulation_deferred_objects += 1;
            }
            let due = instance.clock.ready_steps() != 0;
            let deadline = instance.clock.overdue_ticks() >= 2;
            let spread_deferred = !paused && due && owner_slots == 0 && !deadline;
            if spread_deferred {
                self.profile.spread_deferred_objects += 1;
            }
            let can_advance = !paused && due && !spread_deferred;
            if can_advance {
                owner_slots = owner_slots.saturating_sub(1);
            }
            let elapsed = 0.0;
            let needs_probe = instance.resident.is_none()
                && frame.tearing.is_some_and(|tearing| tearing.enable_tearing)
                && !paused_for_damage
                && instance.clock.report().total_ticks > instance.damage_probe_tick
                && !instance.damage_probe.is_pending();
            let render_buffers = if let Some((owner, cage)) = instance.resident.as_ref() {
                let mut options = StepOptions::default();
                instance.component.configure_step(&mut options, frame.wind);
                options.rest_excl_r2 = instance.prepared.rest_excl_r2;
                let collider_frame = if can_advance {
                    Some(PackedCollisionFrame::from_snapshots(
                        &frame.rigid_colliders,
                        CollisionFilter {
                            owner_entity: Some(frame.object_id),
                            ..Default::default()
                        },
                        ContactMaterial::default(),
                        instance.config.substeps,
                    )?)
                } else {
                    None
                };
                if let Some(colliders) = collider_frame.as_ref() {
                    if instance
                        .buffers
                        .ensure_collision_capacity(device, &colliders.current)?
                    {
                        instance.solver_bindings = None;
                    }
                }
                let mut scheduler = if let Some(cache) = instance.solver_bindings.as_ref() {
                    GpuSolverScheduler::from_cached_bindings(
                        device,
                        queue,
                        &context.pipelines,
                        &instance.buffers,
                        Arc::clone(&context.weights),
                        cache,
                    )
                } else {
                    let solver = pollster::block_on(GpuSolverScheduler::new_resident(
                        device,
                        queue,
                        &context.pipelines,
                        &instance.buffers,
                        Arc::clone(&context.weights),
                        owner,
                    ))?;
                    instance.solver_bindings = Some(solver.snapshot_bindings());
                    solver
                };
                if let Some(timer) = timer {
                    scheduler.set_profile_queries(timer.query_set, timer.cursor, timer.capacity);
                    if detail_target == Some(frame.object_id) {
                        scheduler.enable_detail_profile();
                    }
                }
                let mut hooks = match peers.filter(|_| can_advance) {
                    Some(scene) => scene.hooks_for_resident(
                        device,
                        queue,
                        frame.object_id,
                        &instance.buffers,
                        options,
                        owner,
                    )?,
                    None => crate::deformable_interobject::PeerContactHooks::disabled(),
                };
                // Keep the existing adaptive broadphase policy. The native
                // StepPlan always refreshes on the first pass of every substep,
                // so a fracture cannot reuse the previous topology's pairs.
                let shell = (options.query_radius - options.contact_radius).max(0.) as f32;
                let motion_limit = shell * 0.25;
                let moving_pins = frame.animation.as_ref().is_some_and(|a| {
                    a.current
                        .targets
                        .iter()
                        .zip(&a.previous.targets)
                        .any(|(x, y)| {
                            x[3] == 1.
                                && Vec3::new(x[0] - y[0], x[1] - y[1], x[2] - y[2]).length()
                                    > motion_limit
                        })
                });
                let moving_colliders = frame.rigid_colliders.iter().any(|c| {
                    c.entity_id != frame.object_id
                        && !c.sensor
                        && ((c.position - c.previous_position).length() > motion_limit
                            || c.rotation.dot(c.previous_rotation).abs() < 0.999)
                });
                let crowded = u64::from(instance.last_contacts.vt_pairs)
                    + u64::from(instance.last_contacts.ee_pairs)
                    > (instance.prepared.positions.len() as u64).saturating_mul(8);
                let motion = instance.last_contacts.max_motion();
                if moving_pins
                    || moving_colliders
                    || crowded
                    || !motion.is_finite()
                    || motion > motion_limit
                    || shell <= 0.
                {
                    instance.broadphase_cooldown = 4;
                }
                let broadphase_every = if instance.broadphase_cooldown > 0 {
                    4
                } else {
                    0
                };
                self.profile.setup_ms += profile_ms(setup_start);
                let start = Instant::now();
                let animation = frame
                    .animation
                    .as_ref()
                    .map(|a| (a, &mut instance.animation_cursor));
                let report = if let Some(colliders) = collider_frame.as_ref() {
                    scheduler.advance_resident_batched(
                        owner,
                        &mut instance.clock,
                        &instance.config,
                        0.,
                        broadphase_every,
                        options,
                        animation,
                        &mut hooks,
                        colliders,
                        &mut batch,
                    )?
                } else {
                    scheduler.publish_resident_animation(owner, animation, &mut batch)?;
                    instance.clock.report()
                };
                self.profile.solver_ms += profile_ms(start);
                let cpu = scheduler.cpu_profile();
                self.profile.collider_ms += cpu.collider_ms;
                self.profile.encode_ms += cpu.encode_ms;
                self.profile.submit_ms += cpu.submit_ms;
                self.profile.hooks_ms += cpu.hooks_ms;
                let (batched, legacy) = hooks.expansion_workload();
                self.profile.peer_batch_dispatches += batched;
                self.profile.peer_legacy_dispatches += legacy;
                let (refits, reused, queries) = hooks.contact_workload();
                self.profile.peer_refits += refits;
                self.profile.peer_reused_substeps += reused;
                self.profile.peer_query_dispatches += queries;
                let work = scheduler.workload();
                self.profile.direct_dispatches += work.direct_dispatches;
                self.profile.indirect_dispatches += work.indirect_dispatches;
                self.profile.direct_workgroups += work.direct_workgroups;
                self.profile.iterations += work.iterations;
                self.profile.hook_calls += work.hook_calls;
                self.profile.solver_submissions += work.submissions;
                for i in 0..work.kernel_dispatches.len() {
                    self.profile.kernel_dispatches[i] += work.kernel_dispatches[i];
                    self.profile.kernel_workgroups[i] += work.kernel_workgroups[i];
                }
                remaining_extra = remaining_extra.saturating_sub(report.steps.saturating_sub(1));
                self.profile.fixed_steps += report.steps;
                if report.steps > 0 {
                    instance.broadphase_cooldown =
                        instance.broadphase_cooldown.saturating_sub(report.steps);
                    if broadphase_every == 0 {
                        self.profile.broadphase_reuse_objects += 1;
                    } else {
                        self.profile.broadphase_refresh_objects += 1;
                    }
                }
                let substeps = report.steps.saturating_mul(instance.config.substeps);
                self.profile.substeps += substeps;
                let debt_ms = (report.pending_seconds * 1000.) as f32;
                self.profile.total_backlog_ms += debt_ms;
                if debt_ms > self.profile.backlog_ms {
                    self.profile.backlog_ms = debt_ms;
                    self.profile.backlog_object = frame.object_id;
                }
                *expected += substeps;
                record_cloth_pairs(timer, keys, "solver", self.profile.sequence);
                for (kind, (count, labels)) in [
                    ("detail", scheduler.take_detail_profile()),
                    ("kernel", scheduler.take_kernel_profile()),
                    ("peer_kernel", scheduler.take_hook_kernel_profile()),
                ] {
                    for (pair, label) in labels {
                        if let Some(key) = keys.get_mut(pair as usize) {
                            key.label = format!("{kind}|{}|{count}|{label}", frame.object_id);
                        }
                    }
                }
                if report.steps > 0
                    && !instance.contact_slot.is_pending()
                    && (instance.contact_probe_tick == 0
                        || report
                            .total_ticks
                            .saturating_sub(instance.contact_probe_tick)
                            >= 4)
                {
                    let start = Instant::now();
                    scheduler
                        .begin_contact_readback_batched(&mut instance.contact_slot, &mut batch)?;
                    instance.contact_probe_tick = report.total_ticks;
                    self.profile.contact_readback_ms += profile_ms(start);
                    self.profile.contact_readback_requests += 1;
                }
                if instance.contact_slot.is_pending() {
                    self.profile.contact_pending_objects += 1;
                }
                let start = Instant::now();
                let pair = timer.and_then(|t| {
                    graphon_render::gpu_timer::alloc_pair(t.cursor, t.capacity).map(|p| (t, p))
                });
                if let Some((t, p)) = pair {
                    let _pass = batch
                        .encoder()
                        .begin_compute_pass(&wgpu::ComputePassDescriptor {
                            label: Some("resident cage start"),
                            timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                                query_set: t.query_set,
                                beginning_of_pass_write_index: Some(p * 2),
                                end_of_pass_write_index: None,
                            }),
                        });
                }
                cage.encode(batch.encoder(), rebuild);
                if let Some((t, p)) = pair {
                    let _pass = batch
                        .encoder()
                        .begin_compute_pass(&wgpu::ComputePassDescriptor {
                            label: Some("resident cage end"),
                            timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                                query_set: t.query_set,
                                beginning_of_pass_write_index: None,
                                end_of_pass_write_index: Some(p * 2 + 1),
                            }),
                        });
                    *expected += 1;
                    record_cloth_pairs(timer, keys, "reconstruction", self.profile.sequence);
                }
                self.profile.reconstruction_ms += profile_ms(start);
                (
                    cage.current().clone(),
                    cage.normals().clone(),
                    cage.tangents().clone(),
                    cage.vertices(),
                    cage.previous().clone(),
                )
            } else if !can_advance
                && !needs_damage_snapshot
                && !needs_probe
                && !rebuild
                && !topology_changed
            {
                // No GPU commands, solver binding construction, or animation
                // expansion for this render-only object. Account the clock and
                // publish zero motion from the already reconstructed streams.
                let debt_ms = (instance.clock.report().pending_seconds * 1000.0) as f32;
                self.profile.total_backlog_ms += debt_ms;
                if debt_ms > self.profile.backlog_ms {
                    self.profile.backlog_ms = debt_ms;
                    self.profile.backlog_object = frame.object_id;
                }
                if instance.damage_probe.is_pending() {
                    self.profile.damage_probe_pending_objects += 1;
                }
                if instance.contact_slot.is_pending() {
                    self.profile.contact_pending_objects += 1;
                }
                self.profile.quiet_objects += 1;
                self.profile.setup_ms += profile_ms(setup_start);
                let start = Instant::now();
                let (positions, normals, tangents, _, _) = instance
                    .buffers
                    .render_mesh_buffers()
                    .ok_or("missing cloth render buffers")?;
                let result = (
                    positions.clone(),
                    normals.clone(),
                    tangents.clone(),
                    instance.buffers.render_mesh_counts().0,
                    positions.clone(),
                );
                self.profile.reconstruction_ms += profile_ms(start);
                result
            } else {
                let expanded_animation = match (&instance.topology, frame.animation.as_ref()) {
                    (Some(topology), Some(animation)) => {
                        Some(expand_cloth_animation(animation, topology)?)
                    }
                    _ => None,
                };
                let animation = expanded_animation.as_ref().or(frame.animation.as_ref());

                let collider_frame = if can_advance {
                    Some(PackedCollisionFrame::from_snapshots(
                        &frame.rigid_colliders,
                        CollisionFilter {
                            owner_entity: Some(frame.object_id),
                            ..Default::default()
                        },
                        ContactMaterial::default(),
                        instance.config.substeps,
                    )?)
                } else {
                    None
                };
                if let Some(collider_frame) = collider_frame.as_ref() {
                    if instance
                        .buffers
                        .ensure_collision_capacity(device, &collider_frame.current)?
                    {
                        instance.solver_bindings = None;
                    }
                }
                let mut scheduler = if let Some(cache) = instance.solver_bindings.as_ref() {
                    GpuSolverScheduler::from_cached_bindings(
                        device,
                        queue,
                        &context.pipelines,
                        &instance.buffers,
                        Arc::clone(&context.weights),
                        cache,
                    )
                } else {
                    let solver = pollster::block_on(GpuSolverScheduler::new(
                        device,
                        queue,
                        &context.pipelines,
                        &instance.buffers,
                        Arc::clone(&context.weights),
                    ))?;
                    instance.solver_bindings = Some(solver.snapshot_bindings());
                    solver
                };
                if let Some(timer) = timer {
                    scheduler.set_profile_queries(timer.query_set, timer.cursor, timer.capacity);
                    if detail_target == Some(frame.object_id) {
                        scheduler.enable_detail_profile();
                    }
                }
                if needs_damage_snapshot {
                    self.profile.setup_ms += profile_ms(setup_start);
                    let start = Instant::now();
                    scheduler
                        .begin_streaming_damage_snapshot(&mut instance.damage_slot, &mut batch)?;
                    instance.damage_probe_tick = instance.clock.report().total_ticks;
                    self.profile.damage_readback_requests += 1;
                    self.profile.damage_readback_ms += profile_ms(start);
                    setup_start = Instant::now();
                }
                let mut options = StepOptions::default();
                instance.component.configure_step(&mut options, frame.wind);
                options.rest_excl_r2 = instance.prepared.rest_excl_r2;
                let mut peer_hooks = make_peer_hooks(
                    if can_advance { peers } else { None },
                    device,
                    queue,
                    frame.object_id,
                    &instance.buffers,
                    options,
                )?;
                // Reuse the initial broadphase like tinyNeDO's demo when the
                // query shell has headroom and no recent high-risk input.
                let shell = (options.query_radius - options.contact_radius).max(0.0) as f32;
                let motion_limit = shell * 0.25;
                let moving_pins = animation.is_some_and(|a| {
                    a.current
                        .targets
                        .iter()
                        .zip(&a.previous.targets)
                        .any(|(x, y)| {
                            x[3] == 1.0
                                && Vec3::new(x[0] - y[0], x[1] - y[1], x[2] - y[2]).length()
                                    > motion_limit
                        })
                });
                let moving_colliders = frame.rigid_colliders.iter().any(|c| {
                    c.entity_id != frame.object_id
                        && !c.sensor
                        && ((c.position - c.previous_position).length() > motion_limit
                            || c.rotation.dot(c.previous_rotation).abs() < 0.999)
                });
                let crowded = u64::from(instance.last_contacts.vt_pairs)
                    + u64::from(instance.last_contacts.ee_pairs)
                    > (instance.prepared.positions.len() as u64).saturating_mul(8);
                let measured_motion = instance.last_contacts.max_motion();
                let fast_cloth = !measured_motion.is_finite() || measured_motion > motion_limit;
                if moving_pins || moving_colliders || crowded || fast_cloth || shell <= 0.0 {
                    instance.broadphase_cooldown = 4;
                }
                let broadphase_every = if instance.broadphase_cooldown > 0 {
                    4
                } else {
                    0
                };
                self.profile.setup_ms += profile_ms(setup_start);
                let start = Instant::now();
                let report = if !can_advance {
                    instance.clock.report()
                } else if let Some(animation) = animation {
                    if animation.current.targets.len() != instance.prepared.positions.len() {
                        return Err(format!(
                            "cloth {} animation target count differs from simulation vertices",
                            frame.object_id
                        ));
                    }
                    scheduler.advance_animated_frame_with_gpu_rigid_poses_batched(
                        &mut instance.clock,
                        &instance.config,
                        elapsed,
                        broadphase_every,
                        animation,
                        &mut instance.animation_cursor,
                        Some(&instance.prepared),
                        &[],
                        |_| options,
                        &mut peer_hooks,
                        collider_frame
                            .as_ref()
                            .expect("advancing cloth has rigid pose atlas"),
                        &mut batch,
                    )?
                } else {
                    scheduler.advance_frame_with_gpu_rigid_poses_batched(
                        &mut instance.clock,
                        &instance.config,
                        elapsed,
                        broadphase_every,
                        |_| Ok((options, CapsuleSet::default())),
                        &mut peer_hooks,
                        collider_frame
                            .as_ref()
                            .expect("advancing cloth has rigid pose atlas"),
                        &mut batch,
                    )?
                };
                self.profile.solver_ms += profile_ms(start);
                let cpu = scheduler.cpu_profile();
                self.profile.collider_ms += cpu.collider_ms;
                self.profile.encode_ms += cpu.encode_ms;
                self.profile.submit_ms += cpu.submit_ms;
                self.profile.hooks_ms += cpu.hooks_ms;
                let (batched_peer, legacy_peer) = peer_hooks.expansion_workload();
                self.profile.peer_batch_dispatches += batched_peer;
                self.profile.peer_legacy_dispatches += legacy_peer;
                let (refits, reused, queries) = peer_hooks.contact_workload();
                self.profile.peer_refits += refits;
                self.profile.peer_reused_substeps += reused;
                self.profile.peer_query_dispatches += queries;
                let work = scheduler.workload();
                self.profile.direct_dispatches += work.direct_dispatches;
                self.profile.indirect_dispatches += work.indirect_dispatches;
                self.profile.direct_workgroups += work.direct_workgroups;
                self.profile.iterations += work.iterations;
                self.profile.hook_calls += work.hook_calls;
                self.profile.solver_submissions += work.submissions;
                for i in 0..work.kernel_dispatches.len() {
                    self.profile.kernel_dispatches[i] += work.kernel_dispatches[i];
                    self.profile.kernel_workgroups[i] += work.kernel_workgroups[i];
                }
                remaining_extra = remaining_extra.saturating_sub(report.steps.saturating_sub(1));
                self.profile.fixed_steps += report.steps;
                if report.steps > 0 {
                    instance.broadphase_cooldown =
                        instance.broadphase_cooldown.saturating_sub(report.steps);
                    if broadphase_every == 0 {
                        self.profile.broadphase_reuse_objects += 1;
                    } else {
                        self.profile.broadphase_refresh_objects += 1;
                    }
                }
                let substeps = report.steps.saturating_mul(instance.config.substeps);
                self.profile.substeps += substeps;
                let debt_ms = (report.pending_seconds * 1000.0) as f32;
                self.profile.total_backlog_ms += debt_ms;
                if debt_ms > self.profile.backlog_ms {
                    self.profile.backlog_ms = debt_ms;
                    self.profile.backlog_object = frame.object_id;
                }
                *expected += substeps;
                record_cloth_pairs(timer, keys, "solver", self.profile.sequence);
                let (detail_expected, detail_labels) = scheduler.take_detail_profile();
                for (pair, phase) in detail_labels {
                    if let Some(key) = keys.get_mut(pair as usize) {
                        key.label =
                            format!("detail|{}|{}|{}", frame.object_id, detail_expected, phase);
                    }
                }
                let (kernel_expected, kernel_labels) = scheduler.take_kernel_profile();
                for (pair, kernel) in kernel_labels {
                    if let Some(key) = keys.get_mut(pair as usize) {
                        key.label =
                            format!("kernel|{}|{}|{}", frame.object_id, kernel_expected, kernel);
                    }
                }
                let (peer_expected, peer_labels) = scheduler.take_hook_kernel_profile();
                for (pair, kernel) in peer_labels {
                    if let Some(key) = keys.get_mut(pair as usize) {
                        key.label = format!(
                            "peer_kernel|{}|{}|{}",
                            frame.object_id, peer_expected, kernel
                        );
                    }
                }
                if report.steps > 0
                    && !instance.contact_slot.is_pending()
                    && (instance.contact_probe_tick == 0
                        || report
                            .total_ticks
                            .saturating_sub(instance.contact_probe_tick)
                            >= 4)
                {
                    let start = Instant::now();
                    scheduler
                        .begin_contact_readback_batched(&mut instance.contact_slot, &mut batch)?;
                    instance.contact_probe_tick = report.total_ticks;
                    self.profile.contact_readback_ms += profile_ms(start);
                    self.profile.contact_readback_requests += 1;
                }
                if instance.contact_slot.is_pending() {
                    self.profile.contact_pending_objects += 1;
                }
                let start = Instant::now();
                // Bind and reconstruct with the scheduler that already advanced
                // the physics frame. Recreating it solely for rendering would
                // rebuild every solver bind group and multigrid binding again.
                // Queue submission order preserves the prior-frame history.
                let render_buffers = if report.steps == 0 && !rebuild && !topology_changed {
                    // Nothing advanced: reuse the already published geometry, and
                    // use current as previous so deferred frames emit zero cloth motion.
                    let (positions, normals, tangents, _, _) = instance
                        .buffers
                        .render_mesh_buffers()
                        .ok_or("missing cloth render buffers")?;
                    let vertices = instance.buffers.render_mesh_counts().0;
                    (
                        positions.clone(),
                        normals.clone(),
                        tangents.clone(),
                        vertices,
                        positions.clone(),
                    )
                } else {
                    let previous_positions = snapshot_previous_render_positions_into(
                        device,
                        &mut batch,
                        instance.buffers.get("render_pos"),
                        &mut instance.previous_render,
                        rebuild || topology_changed,
                    );
                    let render = scheduler.reconstruct_render_mesh_into(batch.encoder())?;
                    *expected += 1;
                    record_cloth_pairs(timer, keys, "reconstruction", self.profile.sequence);
                    (
                        render.positions.clone(),
                        render.normals.clone(),
                        render.tangents.clone(),
                        render.vertices,
                        previous_positions,
                    )
                };
                self.profile.reconstruction_ms += profile_ms(start);
                // A pending header is not a simulation dependency. Only a
                // positive header requires a full, frozen authoritative snapshot.
                if frame.tearing.is_some_and(|tearing| tearing.enable_tearing)
                    && !paused_for_damage
                    && report.total_ticks > instance.damage_probe_tick
                    && !instance.damage_probe.is_pending()
                {
                    let start = Instant::now();
                    scheduler.begin_damage_probe(&mut instance.damage_probe, &mut batch)?;
                    instance.damage_probe_tick = report.total_ticks;
                    self.profile.damage_probe_requests += 1;
                    self.profile.damage_readback_ms += profile_ms(start);
                }
                if instance.damage_probe.is_pending() {
                    self.profile.damage_probe_pending_objects += 1;
                }
                render_buffers
            };
            let start = Instant::now();
            let (
                render_positions,
                render_normals,
                render_tangents,
                render_vertices,
                previous_positions,
            ) = render_buffers;
            let expected_vertices = instance
                .render_topology
                .as_ref()
                .map_or(source.cpu.vertices.len(), |topology| {
                    topology.vertex_lineage.len()
                });
            if render_vertices as usize != expected_vertices {
                return Err(format!(
                    "cloth {} reconstruction produced {} vertices for {}-vertex active topology",
                    frame.object_id, render_vertices, expected_vertices
                ));
            }

            for draw in snapshot
                .instances
                .iter_mut()
                .filter(|draw| draw.object_id == frame.object_id && draw.mesh == frame.mesh)
            {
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
            self.profile.publish_ms += profile_ms(start);
            self.profile.sim_vertices += instance.prepared.positions.len() as u64;
            self.profile.render_vertices += u64::from(render_vertices);
            self.profile.vt_capacity += u64::from(instance.buffers.config.max_vt_pairs);
            self.profile.ee_capacity += u64::from(instance.buffers.config.max_ee_pairs);
            self.profile.completed_objects += 1;
            let ms = profile_ms(object_start);
            if ms > self.profile.worst_object_ms {
                self.profile.worst_object_ms = ms;
                self.profile.worst_object = frame.object_id;
            }
        }
        let final_flush_start = Instant::now();
        batch.flush();
        self.profile.batch_finalize_ms = profile_ms(final_flush_start);
        self.profile.batch_encode_ms = batch.encode_ms;
        self.profile.batch_submit_ms = batch.submit_ms;
        self.profile.batch_map_ms = batch.map_ms;
        self.profile.batch_maps = batch.maps_started;
        self.profile.solver_submissions += batch.submissions;
        self.profile.encode_ms += batch.encode_ms;
        self.profile.submit_ms += batch.submit_ms;
        self.uploads = Some(batch.take_uploads());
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
    let mut pins = vec![false; simulation.rest_positions.len()];
    for &vertex in &frame.painted_pins {
        let pin = pins
            .get_mut(vertex as usize)
            .ok_or("painted pin vertex exceeds cloth simulation mesh")?;
        *pin = true;
    }
    if let Some(animation) = frame.animation.as_ref() {
        if animation.current.targets.len() != pins.len() {
            return Err("animated pin count differs from cloth simulation mesh".into());
        }
        for (pin, target) in pins.iter_mut().zip(&animation.current.targets) {
            *pin |= target[3] == 1.0;
        }
    }
    if !pins.is_empty() && pins.len() != simulation.rest_positions.len() {
        return Err("cloth hard-pin mapping differs from simulation vertex count".into());
    }

    let prepared = frame
        .component
        .prepare(&simulation, &pins, simulation_uvs)?;
    if let Some(animation) = frame.animation.as_ref() {
        if animation.current.targets.len() != prepared.positions.len() {
            return Err(
                "animated cloth cannot weld simulation vertices without a target remap".into(),
            );
        }
    }

    let config = frame
        .component
        .solver_config(1.0 / 60.0)
        .map_err(str::to_owned)?;
    let clock = FrameClock::new(&config, DEFAULT_MAX_STEPS_PER_FRAME).map_err(str::to_owned)?;
    let mut pool = BufferPool::new(device, queue, 1024 * 1024 * 1024);

    let mut resident = None;
    let (prepared, topology, fracture_cage, damage_render_indices, render_topology, buffers) =
        if let Some(tearing) = frame.tearing {
            validate_tearing_render_contract(source)?;
            let surfaces = (0..visual.triangles.len())
                .map(|face| {
                    source
                        .surface_of_triangle(face as u32)
                        .ok_or("source cloth triangle has no material surface")
                })
                .collect::<Result<Vec<_>, _>>()?;
            let fracture_cage = FractureAwareCage::new(
                &prepared,
                visual.clone(),
                surfaces,
                source.surface_count(),
                frame.simulation_cage,
            )?;
            if tearing.enable_tearing
                && tearing.mode == graphon_deform::damage::TearingMode::DynamicVertexSplit
            {
                let plan = fracture_cage.prepare_gpu(&prepared)?;
                let gpu_topology = GpuDeformableTopology {
                    indices: Arc::from(plan.indices().into_boxed_slice()),
                    vertex_lineage: Arc::from(plan.vertex_lineage.clone().into_boxed_slice()),
                    vertex_sources: Some(Arc::from(
                        plan.vertex_sources
                            .iter()
                            .map(|s| DeformableAttributeSource {
                                vertices: s.vertices,
                                weights: s.weights,
                            })
                            .collect::<Vec<_>>()
                            .into_boxed_slice(),
                    )),
                    surface_ranges: Arc::from(plan.surface_ranges.clone().into_boxed_slice()),
                };
                let buffer_config =
                    play_buffer_config(&prepared, &frame.rigid_colliders, frame.object_id)?;
                let (buffers, owner) = pollster::block_on(
                    graphon_deform::gpu::resident_cloth::GpuResidentCloth::allocate(
                        device,
                        queue,
                        &mut pool,
                        &prepared,
                        buffer_config,
                        &context.pipelines,
                        tearing,
                        None,
                    ),
                )?;
                let cage = pollster::block_on(
                    graphon_deform::gpu::resident_render_cage::GpuResidentRenderCage::new(
                        device, &owner, &buffers, &plan,
                    ),
                )?;
                resident = Some((owner, cage));
                (
                    prepared,
                    None,
                    None,
                    Vec::new(),
                    Some(gpu_topology),
                    buffers,
                )
            } else {
                let topology = DynamicClothTopology::new(prepared, tearing)?;
                let (render, gpu_topology) = build_tearing_render_mesh(&fracture_cage, &topology)?;
                let damage = topology.prepare_streaming_damage()?;
                let buffer_config =
                    play_buffer_config(topology.mesh(), &frame.rigid_colliders, frame.object_id)?;
                let mut buffers = SimulationBuffers::create_with_damage_and_render_mesh(
                    &mut pool,
                    topology.mesh(),
                    buffer_config,
                    context.fp16,
                    &damage,
                    topology.capacity(),
                    None,
                    &render,
                )
                .map_err(str::to_owned)?;
                buffers.enable_streaming_damage()?;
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
            }
        } else {
            let render = frame.simulation_cage.bind(&prepared, &visual)?;
            let buffer_config =
                play_buffer_config(&prepared, &frame.rigid_colliders, frame.object_id)?;
            let buffers = SimulationBuffers::create_with_render_mesh(
                &mut pool,
                &prepared,
                buffer_config,
                context.fp16,
                &render,
            )
            .map_err(str::to_owned)?;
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
        resident,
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
        damage_slot: AsyncSolverReadback::default(),
        damage_probe: AsyncSolverReadback::default(),
        damage_probe_tick: 0,
        contact_slot: AsyncSolverReadback::default(),
        readback_failed: None,
        last_contacts: ContactDiagnostics::default(),
        contact_probe_tick: 0,
        broadphase_cooldown: 0,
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
        let weights =
            GpuWeights::load(device, &root, precision).map_err(|error| error.to_string())?;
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
        self.instances
            .iter()
            .filter(|(_, instance)| {
                !instance.prepared.faces.is_empty() || !instance.prepared.edges.is_empty()
            })
            .map(|(&object_id, instance)| PeerMesh {
                object_id,
                positions: instance.buffers.get("pos_curr").clone(),
                faces: instance.buffers.get("faces").clone(),
                face_count: instance.prepared.faces.len() as u32,
                edges: instance.buffers.get("edges").clone(),
                edge_count: instance.prepared.edges.len() as u32,
            })
            .collect()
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
        let context = self
            .context
            .as_ref()
            .expect("soft body context initialized");

        let now = snapshot.time_s;
        let elapsed = match self.last_time_s {
            Some(previous) if now.is_finite() && previous.is_finite() && now >= previous => {
                f64::from((now - previous).min(0.5))
            }
            _ => 0.0,
        };
        self.last_time_s = Some(now);

        let active: BTreeSet<u64> = frames.iter().map(|frame| frame.object_id).collect();
        let removed: Vec<u64> = self
            .instances
            .keys()
            .copied()
            .filter(|id| !active.contains(id))
            .collect();
        for object_id in removed {
            self.instances.remove(&object_id);
            renderer.remove_gpu_deformable(object_id);
        }

        for frame in frames {
            frame.component.validate().map_err(str::to_owned)?;
            let source = snapshot.meshes.try_asset(frame.mesh).ok_or_else(|| {
                format!(
                    "soft body {} references absent render mesh",
                    frame.object_id
                )
            })?;
            let source_generation = source.generation;
            let rebuild = self.instances.get(&frame.object_id).is_none_or(|instance| {
                instance.mesh != frame.mesh
                    || instance.source_generation != source_generation
                    || instance.component != frame.component
                    || instance.reset_epoch != frame.reset_epoch
            });

            if rebuild {
                let topology_generation =
                    self.instances.get(&frame.object_id).map_or(1, |instance| {
                        instance.topology_generation.wrapping_add(1).max(1)
                    });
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

            let instance = self
                .instances
                .get_mut(&frame.object_id)
                .expect("soft body instance built above");
            let collider_scene = packed_play_colliders(&frame.rigid_colliders, frame.object_id)?;
            instance
                .buffers
                .ensure_collision_capacity(device, &collider_scene)?;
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
                peers,
                device,
                queue,
                frame.object_id,
                &instance.buffers,
                options,
            )?;
            let substep_count = instance.config.substeps;
            let sync =
                |_tick: graphon_deform::solver::schedule::FixedTick, substep: u32, _time: f64| {
                    packed_play_colliders_at_alpha(
                        &frame.rigid_colliders,
                        frame.object_id,
                        (substep + 1) as f32 / substep_count as f32,
                    )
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
                device,
                queue,
                instance.buffers.get("render_pos"),
                &mut instance.previous_render,
                rebuild,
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
            for draw in snapshot
                .instances
                .iter_mut()
                .filter(|draw| draw.object_id == frame.object_id && draw.mesh == frame.mesh)
            {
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
            apply_contact_growth(
                device,
                queue,
                &mut instance.buffers,
                frame.object_id,
                contact_overflow,
            );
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
    let tet_asset =
        TetrahedralMeshAsset::new(simulation.rest_positions.clone(), tetrahedra.clone())?;
    let visual = world_render_mesh(source, frame.model)?;

    let pins = frame.animation.as_ref().map_or_else(Vec::new, |animation| {
        animation
            .current
            .targets
            .iter()
            .map(|target| target[3] == 1.0)
            .collect()
    });
    if !pins.is_empty() && pins.len() != simulation.rest_positions.len() {
        return Err("soft body hard-pin mapping differs from simulation vertex count".into());
    }

    let prepared_soft = frame
        .component
        .prepare(&tet_asset, &pins, Some(&visual.positions))?;
    if let Some(animation) = frame.animation.as_ref() {
        if animation.current.targets.len() != prepared_soft.mesh.positions.len() {
            return Err(
                "animated soft body cannot weld simulation vertices without a target remap".into(),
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
    let buffer_config =
        play_buffer_config(&prepared_soft.mesh, &frame.rigid_colliders, frame.object_id)?;
    let mut pool = BufferPool::new(device, queue, 1024 * 1024 * 1024);
    let buffers = SimulationBuffers::create_with_render_mesh(
        &mut pool,
        &prepared_soft.mesh,
        buffer_config,
        context.fp16,
        &render,
    )
    .map_err(str::to_owned)?;
    let clock = FrameClock::new(&config, DEFAULT_MAX_STEPS_PER_FRAME).map_err(str::to_owned)?;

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
        let precision = if tier.fp16() {
            WeightPrecision::Fp16
        } else {
            WeightPrecision::Fp32
        };
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let weights =
            GpuWeights::load(device, &root, precision).map_err(|error| error.to_string())?;
        let pipelines = pollster::block_on(ComputePipelines::create(device, tier))?;
        Ok(Self {
            pipelines,
            weights,
            fp16: tier.fp16(),
        })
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
        incoming[to] = incoming[to]
            .checked_add(1)
            .ok_or("rod incoming degree overflow")?;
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
        if !matches!(
            (incoming[v], outgoing[v].is_some()),
            (0, true) | (1, true) | (1, false)
        ) {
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
            let Some((next, source_segment)) = outgoing[current] else {
                break;
            };
            if std::mem::replace(&mut visited_segments[source_segment], true) {
                return Err("rod topology contains a directed cycle".into());
            }
            source_segment_to_prepared[source_segment] = prepared_segment;
            prepared_segment = prepared_segment
                .checked_add(1)
                .ok_or("rod segment index overflow")?;
            source_vertices.push(next);
            current = next as usize;
        }
        let points = source_vertices
            .iter()
            .map(|&source| world.rest_positions[source as usize])
            .collect();
        chains.push(RodChain::new(points));
        for source in source_vertices {
            let slot = &mut source_to_prepared[source as usize];
            if *slot != u32::MAX {
                return Err("rod topology chains overlap".into());
            }
            *slot = prepared_vertex;
            prepared_to_source.push(source);
            prepared_vertex = prepared_vertex
                .checked_add(1)
                .ok_or("rod vertex index overflow")?;
        }
    }
    if visited_segments.iter().any(|v| !*v)
        || source_to_prepared.iter().any(|&v| v == u32::MAX)
        || source_segment_to_prepared.iter().any(|&v| v == u32::MAX)
    {
        return Err("rod topology contains a cycle or disconnected directed fragment".into());
    }
    Ok(RodTopologyMap {
        chains,
        prepared_to_source,
        source_to_prepared,
        source_segment_to_prepared,
    })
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
        if prepared >= out.targets.len() {
            return Err("rod prepared vertex mapping is out of range".into());
        }
        out.targets[prepared] = target;
    }
    out.capsules = source.capsules.clone();
    for (&source_segment, &director) in &source.directors {
        let prepared = *source_segment_to_prepared
            .get(source_segment as usize)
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
        previous: remap_rod_sample(
            &source.previous,
            source_to_prepared,
            source_segment_to_prepared,
        )?,
        current: remap_rod_sample(
            &source.current,
            source_to_prepared,
            source_segment_to_prepared,
        )?,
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
        self.instances
            .iter()
            .filter(|(_, instance)| {
                !instance.prepared.mesh.faces.is_empty() || !instance.prepared.mesh.edges.is_empty()
            })
            .map(|(&object_id, instance)| PeerMesh {
                object_id,
                positions: instance.buffers.get("pos_curr").clone(),
                faces: instance.buffers.get("faces").clone(),
                face_count: instance.prepared.mesh.faces.len() as u32,
                edges: instance.buffers.get("edges").clone(),
                edge_count: instance.prepared.mesh.edges.len() as u32,
            })
            .collect()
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
        if self.context.is_none() {
            self.context = Some(RodGpuContext::new(device)?);
        }
        let context = self.context.as_ref().expect("rod context initialized");
        let now = snapshot.time_s;
        let elapsed = match self.last_time_s {
            Some(previous) if now.is_finite() && previous.is_finite() && now >= previous => {
                f64::from((now - previous).min(0.5))
            }
            _ => 0.0,
        };
        self.last_time_s = Some(now);

        let active: BTreeSet<u64> = frames.iter().map(|frame| frame.object_id).collect();
        let removed: Vec<u64> = self
            .instances
            .keys()
            .copied()
            .filter(|id| !active.contains(id))
            .collect();
        for object_id in removed {
            self.instances.remove(&object_id);
            renderer.remove_gpu_deformable(object_id);
        }

        for frame in frames {
            frame.component.validate().map_err(str::to_owned)?;
            let source = snapshot.meshes.try_asset(frame.mesh).ok_or_else(|| {
                format!("rod/hair {} references absent render mesh", frame.object_id)
            })?;
            let rebuild = self.instances.get(&frame.object_id).is_none_or(|instance| {
                instance.mesh != frame.mesh
                    || instance.source_generation != source.generation
                    || instance.component != frame.component
                    || instance.reset_epoch != frame.reset_epoch
            });
            if rebuild {
                let generation = self.instances.get(&frame.object_id).map_or(1, |instance| {
                    instance.topology_generation.wrapping_add(1).max(1)
                });
                renderer.remove_gpu_deformable(frame.object_id);
                self.instances.insert(
                    frame.object_id,
                    build_rod_instance(device, queue, context, source, frame, generation)?,
                );
            }

            let instance = self
                .instances
                .get_mut(&frame.object_id)
                .expect("rod instance built");
            let collider_scene = packed_play_colliders(&frame.rigid_colliders, frame.object_id)?;
            instance
                .buffers
                .ensure_collision_capacity(device, &collider_scene)?;
            let scheduler = pollster::block_on(GpuSolverScheduler::new(
                device,
                queue,
                &context.pipelines,
                &instance.buffers,
                Arc::clone(&context.weights),
            ))?;
            let mut options = StepOptions::default();
            instance.component.configure_step(&mut options, frame.wind);
            options.rest_excl_r2 = instance.prepared.mesh.rest_excl_r2;
            let mut peer_hooks = make_peer_hooks(
                peers,
                device,
                queue,
                frame.object_id,
                &instance.buffers,
                options,
            )?;
            let substep_count = instance.config.substeps;
            let sync =
                |_tick: graphon_deform::solver::schedule::FixedTick, substep: u32, _time: f64| {
                    packed_play_colliders_at_alpha(
                        &frame.rigid_colliders,
                        frame.object_id,
                        (substep + 1) as f32 / substep_count as f32,
                    )
                };

            let report = if let Some(animation) = frame.animation.as_ref() {
                let animation = instance.component.prepare_animation(
                    animation,
                    &instance.source_to_prepared,
                    &instance.source_segment_to_prepared,
                )?;
                scheduler.advance_animated_frame_with_rigid(
                    &mut instance.clock,
                    &instance.config,
                    elapsed,
                    4,
                    &animation,
                    &mut instance.animation_cursor,
                    Some(&instance.prepared.mesh),
                    &instance.prepared.mesh.rod_rest_director,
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
                device,
                queue,
                instance.buffers.get("ribbon_pos"),
                &mut instance.previous_render,
                rebuild,
            );
            let ribbons = scheduler.build_rod_ribbons(
                snapshot.camera.position.to_array(),
                instance.component.ribbon_half_width(),
            )?;
            if ribbons.vertices as usize != source.cpu.vertices.len() {
                return Err(format!(
                    "rod/hair {} ribbon output has {} vertices for {}-vertex render mesh",
                    frame.object_id,
                    ribbons.vertices,
                    source.cpu.vertices.len()
                ));
            }
            for draw in snapshot
                .instances
                .iter_mut()
                .filter(|draw| draw.object_id == frame.object_id && draw.mesh == frame.mesh)
            {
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
            apply_contact_growth(
                device,
                queue,
                &mut instance.buffers,
                frame.object_id,
                contact_overflow,
            );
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
    let expected = topology
        .source_to_prepared
        .len()
        .checked_mul(2)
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
    prepared
        .mesh
        .rod_ribbon_output
        .clone_from(&topology.prepared_to_source);
    if let Some(animation) = frame.animation.as_ref() {
        let animation = frame.component.prepare_animation(
            animation,
            &topology.source_to_prepared,
            &topology.source_segment_to_prepared,
        )?;
        animation.current.mark_hard_pins(&mut prepared.mesh)?;
    }

    let config = DeformableSolverConfig {
        fixed_dt: 1.0 / 60.0,
        substeps: 2,
        iterations: 8,
        backend: DeformableBackend::Gpu,
    };
    config.validate().map_err(str::to_owned)?;
    let buffer_config =
        play_buffer_config(&prepared.mesh, &frame.rigid_colliders, frame.object_id)?;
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
        *position = model
            .transform_point3(Vec3::from_array(*position))
            .to_array();
    }
    mesh.validate().map_err(str::to_owned)?;
    Ok(mesh)
}

fn world_render_mesh(source: &MeshAsset, model: Mat4) -> Result<RenderMeshAsset, String> {
    if source.cpu.indices.len() % 3 != 0 {
        return Err("deformable render mesh is not a triangle list".into());
    }
    let positions = source
        .cpu
        .vertices
        .iter()
        .map(|vertex| {
            model
                .transform_point3(Vec3::new(vertex[0], vertex[1], vertex[2]))
                .to_array()
        })
        .collect();
    let uvs = source
        .cpu
        .vertices
        .iter()
        .map(|vertex| [vertex[6], vertex[7]])
        .collect();
    let triangles = source
        .cpu
        .indices
        .chunks_exact(3)
        .map(|tri| [tri[0], tri[1], tri[2]])
        .collect();
    let render = RenderMeshAsset {
        positions,
        triangles,
        uvs,
    };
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
        let wind = effective_wind(
            model,
            &[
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
            ],
        );
        assert!(wind[0].abs() < 1e-5);
        assert!((wind[2] + 2.0).abs() < 1e-5);
    }
}
