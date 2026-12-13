//! GPU execution of the fixed-step Tiny-NeDO schedule.
use std::{
    cell::{Cell, RefCell},
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
    time::Instant,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct SolverCpuProfile {
    pub collider_ms: f32,
    pub encode_ms: f32,
    pub submit_ms: f32,
    pub hooks_ms: f32,
}

pub const PROFILE_KERNEL_COUNT: usize = 20;

#[derive(Clone, Copy, Debug, Default)]
pub struct SolverWorkload {
    pub direct_dispatches: u64,
    pub indirect_dispatches: u64,
    pub direct_workgroups: u64,
    pub iterations: u64,
    pub hook_calls: u64,
    pub submissions: u64,
    pub kernel_dispatches: [u64; PROFILE_KERNEL_COUNT],
    pub kernel_workgroups: [u64; PROFILE_KERNEL_COUNT],
}

impl SolverWorkload {
    fn direct(&mut self, stage: Stage, groups: u32) {
        self.direct_dispatches += 1;
        self.direct_workgroups += u64::from(groups);
        if let Some((index, _)) = profile_kernel(stage) {
            self.kernel_dispatches[index] += 1;
            self.kernel_workgroups[index] += u64::from(groups);
        }
    }
}

fn profile_kernel(stage: Stage) -> Option<(usize, &'static str)> {
    Some(match stage {
        Stage::NedoReduce => (0, "NedoReduce"),
        Stage::NedoEncode => (1, "NedoEncode"),
        Stage::NedoRestrict => (2, "NedoRestrict"),
        Stage::NedoCoarse1 => (3, "NedoCoarse1"),
        Stage::SuperClear => (4, "SuperClear"),
        Stage::SuperRestrict => (5, "SuperRestrict"),
        Stage::SuperHop1 => (6, "SuperHop1"),
        Stage::SuperHop2 => (7, "SuperHop2"),
        Stage::SuperProlong => (8, "SuperProlong"),
        Stage::NedoCoarse2 => (9, "NedoCoarse2"),
        Stage::NedoProlong => (10, "NedoProlong"),
        Stage::NedoUpdate => (11, "NedoUpdate"),
        Stage::NedoFinish => (12, "NedoFinish"),
        Stage::HashClear => (13, "HashClear"),
        Stage::HashInsert => (14, "HashInsert"),
        Stage::HashQuery => (15, "HashQuery"),
        Stage::HashClearEE => (16, "HashClearEE"),
        Stage::HashInsertEE => (17, "HashInsertEE"),
        Stage::HashQueryEE => (18, "HashQueryEE"),
        Stage::BuildIndirect => (19, "BuildIndirect"),
        _ => return None,
    })
}

fn elapsed_ms(start: Instant) -> f32 {
    start.elapsed().as_secs_f32() * 1000.0
}

use super::{
    multigrid::{GridCounts, MultigridCycle, MultigridCycleBindings},
    schedule::{
        FixedTick, FrameClock, FrameReport, HookPoint, SolverCommand, StepPlan, SubstepContext,
    },
    step_params::{StepMeshCounts, StepOptions},
    uniforms::{CapsuleSet, LEGACY_CAPSULE_SET_CAPACITY},
};
use crate::{
    collision::{
        CollisionFilter, CollisionScene, ContactMaterial, GpuCollider, PackedCollisionFrame,
        PackedCollisionScene,
    },
    damage::{DamageEventBatch, DamageReadback, DamageRuntimeSnapshot},
    gpu::{
        compute::ComputePipelines,
        pipelines::{stage_groups, Stage},
        simulation_buffers::SimulationBuffers,
        weights::GpuWeights,
    },
    DeformableBackend, DeformableSolverConfig,
};

/// Latest broadphase counts and sticky overflow bits since explicit reset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContactDiagnostics {
    pub vt_pairs: u32,
    pub ee_pairs: u32,
    pub current_overflow: u32,
    pub sticky_overflow: u32,
    pub max_motion_bits: u32,
}
/// A cheap, non-destructive observation of the persistent damage stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DamageHeader {
    pub count: u32,
    pub overflowed: bool,
    pub generation: u32,
}

/// Reusable staging buffer with one in-flight map. No device wait occurs
/// in the realtime polling path. The buffer may be replaced only while idle.
#[derive(Default)]
pub struct AsyncSolverReadback {
    buffer: Option<wgpu::Buffer>,
    pending: Option<std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>>,
}

impl AsyncSolverReadback {
    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    fn begin(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: u64,
        label: &'static str,
        encode: impl FnOnce(&mut wgpu::CommandEncoder, &wgpu::Buffer),
    ) -> Result<(), String> {
        if self.is_pending() {
            return Err("readback already pending".into());
        }
        if self.buffer.as_ref().is_none_or(|b| b.size() != size) {
            self.buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }));
        }
        let buffer = self.buffer.as_ref().expect("staging allocated");
        let mut encoder = device.create_command_encoder(&Default::default());
        encode(&mut encoder, buffer);
        queue.submit([encoder.finish()]);
        let (sender, receiver) = std::sync::mpsc::channel();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result);
            });
        self.pending = Some(receiver);
        Ok(())
    }

    /// Encode a readback into the shared command batch. Mapping is scheduled
    /// only after that encoder has been submitted, even on an early return.
    fn begin_batched(
        &mut self,
        batch: &mut SolverSubmissionBatch<'_>,
        size: u64,
        label: &'static str,
        encode: impl FnOnce(&mut wgpu::CommandEncoder, &wgpu::Buffer),
    ) -> Result<(), String> {
        if self.is_pending() {
            return Err("readback already pending".into());
        }
        if self.buffer.as_ref().is_none_or(|b| b.size() != size) {
            self.buffer = Some(batch.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }));
        }
        let buffer = self.buffer.as_ref().expect("staging allocated");
        let (sender, receiver) = std::sync::mpsc::channel();
        encode(batch.encoder(), buffer);
        batch.maps.push((buffer.clone(), sender));
        self.pending = Some(receiver);
        Ok(())
    }

    pub fn try_damage_header(&mut self) -> Result<Option<DamageHeader>, String> {
        self.try_decode(|bytes| {
            let words = bytemuck::cast_slice::<u8, u32>(bytes);
            if words.len() != 4 {
                return Err("invalid damage header size".into());
            }
            Ok(DamageHeader {
                count: words[0],
                overflowed: words[1] != 0,
                generation: words[2],
            })
        })
    }

    fn try_decode<T>(
        &mut self,
        decode: impl FnOnce(&[u8]) -> Result<T, String>,
    ) -> Result<Option<T>, String> {
        let Some(receiver) = self.pending.as_ref() else {
            return Ok(None);
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.pending = None;
                result.map_err(|e| e.to_string())?;
                let buffer = self.buffer.as_ref().expect("mapped staging");
                let result = {
                    let mapped = buffer
                        .slice(..)
                        .get_mapped_range()
                        .map_err(|e| e.to_string())?;
                    decode(&mapped)
                };
                buffer.unmap();
                result.map(Some)
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => Ok(None),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                Err("readback callback disconnected".into())
            }
        }
    }

    pub fn try_contact(&mut self) -> Result<Option<ContactDiagnostics>, String> {
        self.try_decode(|bytes| {
            let words = bytemuck::cast_slice::<u8, u32>(bytes);
            if words.len() != 5 {
                return Err("invalid contact readback size".into());
            }
            Ok(ContactDiagnostics {
                vt_pairs: words[0],
                ee_pairs: words[1],
                current_overflow: words[2],
                sticky_overflow: words[3],
                max_motion_bits: words[4],
            })
        })
    }

    pub fn try_damage(
        &mut self,
        buffers: &SimulationBuffers,
    ) -> Result<Option<DamageReadback>, String> {
        let layout = DamageReadbackLayout::new(buffers)?;
        self.try_decode(|bytes| layout.decode(bytes))
    }
}

struct DamageReadbackLayout {
    sizes: [usize; 7],
    offsets: [usize; 7],
    size: usize,
    capacity: u32,
}

impl DamageReadbackLayout {
    const SOURCES: [&'static str; 7] = [
        "damage_events",
        "pos_curr",
        "vel_curr",
        "face_dm_area",
        "face_area",
        "hinge_weight",
        "damage_edge_data",
    ];

    fn new(buffers: &SimulationBuffers) -> Result<Self, String> {
        let component = buffers
            .damage_component()
            .ok_or("solver instance has no tearing component")?;
        let counts = buffers.topology_counts();
        let sizes = [
            buffers.damage_event_words() as usize * 4,
            counts.vertices as usize * 16,
            counts.vertices as usize * 16,
            counts.faces as usize * 16,
            counts.faces as usize * 4,
            counts.hinges as usize * 4,
            counts.edges as usize * 16,
        ];
        let mut offsets = [0; 7];
        let mut size = 0usize;
        for (i, bytes) in sizes.iter().enumerate() {
            offsets[i] = size;
            size = size
                .checked_add(bytes.checked_add(15).ok_or("damage size overflow")? & !15)
                .ok_or("damage size overflow")?;
        }
        if size == 0 {
            return Err("empty damage readback".into());
        }
        Ok(Self {
            sizes,
            offsets,
            size,
            capacity: component.event_capacity,
        })
    }
    fn decode(&self, bytes: &[u8]) -> Result<DamageReadback, String> {
        if bytes.len() != self.size {
            return Err("damage layout changed during readback".into());
        }
        let part = |i: usize| &bytes[self.offsets[i]..self.offsets[i] + self.sizes[i]];
        let vec4s = |i| {
            bytemuck::cast_slice::<u8, f32>(part(i))
                .chunks_exact(4)
                .map(|v| [v[0], v[1], v[2], v[3]])
                .collect()
        };
        let events =
            DamageEventBatch::decode(bytemuck::cast_slice::<u8, u32>(part(0)), self.capacity)
                .map_err(str::to_owned)?;
        Ok(DamageReadback {
            events,
            runtime: DamageRuntimeSnapshot {
                positions: vec4s(1),
                velocities: vec4s(2),
                face_dm_inv: vec4s(3),
                face_area: bytemuck::cast_slice::<u8, f32>(part(4)).to_vec(),
                hinge_weight: bytemuck::cast_slice::<u8, f32>(part(5)).to_vec(),
                edge_data: vec4s(6),
            },
        })
    }
}

impl ContactDiagnostics {
    pub fn max_motion(self) -> f32 {
        f32::from_bits(self.max_motion_bits)
    }
    pub fn overflowed(self) -> bool {
        self.sticky_overflow != 0
    }
}

#[derive(Clone)]
struct BoundStage {
    stage: Stage,
    prediction: bool,
    groups: Vec<wgpu::BindGroup>,
}

/// The current and previous render-frame positions are GPU-resident vec4<f32> arrays.
pub struct PublishedGeometry<'a> {
    pub current: &'a wgpu::Buffer,
    pub previous: &'a wgpu::Buffer,
    pub vertices: u32,
    /// Material directors for rod segments. None for cloth/tet-only meshes.
    pub rod_directors: Option<&'a wgpu::Buffer>,
    pub rod_segments: u32,
}

/// GPU topology used by element-deactivation rendering. Faces with w != 0
/// or zero face_area are physically disabled and must be culled by the draw path.
pub struct PublishedDamageTopology<'a> {
    pub faces: &'a wgpu::Buffer,
    pub face_area: &'a wgpu::Buffer,
    pub face_count: u32,
}

/// GPU-resident high-resolution visual geometry reconstructed from the
/// low-resolution simulation cage. These counts never enter StepPlan.
pub struct PublishedRenderMesh<'a> {
    pub positions: &'a wgpu::Buffer,
    pub normals: &'a wgpu::Buffer,
    pub tangents: &'a wgpu::Buffer,
    pub uvs: &'a wgpu::Buffer,
    pub indices: &'a wgpu::Buffer,
    pub vertices: u32,
    pub faces: u32,
    pub index_count: u32,
}

/// Camera-facing two-vertex ribbon stream generated from arbitrary rod chains.
pub struct PublishedRodRibbons<'a> {
    pub positions: &'a wgpu::Buffer,
    pub normals: &'a wgpu::Buffer,
    pub tangents: &'a wgpu::Buffer,
    pub vertices: u32,
}

/// Frame-local command batch. Only independent buffer writes may be issued
/// while commands are pending. Flush before overwriting a referenced buffer,
/// mapping a readback, changing topology, or handing the queue to another owner.
pub struct SolverSubmissionBatch<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    encoder: Option<wgpu::CommandEncoder>,
    uploads: wgpu::util::StagingBelt,
    maps: Vec<(
        wgpu::Buffer,
        std::sync::mpsc::Sender<Result<(), wgpu::BufferAsyncError>>,
    )>,
    pub submissions: u64,
    pub maps_started: u64,
    pub map_ms: f32,
    pub encode_ms: f32,
    pub submit_ms: f32,
}

impl<'a> SolverSubmissionBatch<'a> {
    pub fn new(device: &'a wgpu::Device, queue: &'a wgpu::Queue) -> Self {
        Self::with_uploads(device, queue, None)
    }

    /// Reuse mapped staging chunks across render frames.
    pub fn with_uploads(
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
        uploads: Option<wgpu::util::StagingBelt>,
    ) -> Self {
        Self {
            device,
            queue,
            encoder: None,
            uploads: uploads
                .unwrap_or_else(|| wgpu::util::StagingBelt::new(device.clone(), 64 * 1024)),
            maps: Vec::new(),
            submissions: 0,
            maps_started: 0,
            map_ms: 0.0,
            encode_ms: 0.0,
            submit_ms: 0.0,
        }
    }

    pub fn encoder(&mut self) -> &mut wgpu::CommandEncoder {
        self.encoder.get_or_insert_with(|| {
            self.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("deformable frame batch"),
                })
        })
    }

    /// Record a GPU copy at the exact point where the following substep
    /// consumes the new parameters. Multiple ticks can share one submission.
    fn write_buffer(&mut self, target: &wgpu::Buffer, offset: u64, bytes: &[u8]) {
        let Some(size) = wgpu::BufferSize::new(bytes.len() as u64) else {
            return;
        };
        self.encoder();
        self.uploads
            .write_buffer(self.encoder.as_mut().unwrap(), target, offset, size)
            .copy_from_slice(bytes);
    }

    /// The caller retains the upload pool after submitting this frame.
    pub fn take_uploads(&mut self) -> wgpu::util::StagingBelt {
        self.flush();
        std::mem::replace(
            &mut self.uploads,
            wgpu::util::StagingBelt::new(self.device.clone(), 64 * 1024),
        )
    }

    pub fn flush(&mut self) {
        if let Some(encoder) = self.encoder.take() {
            let start = Instant::now();
            self.uploads.finish();
            let command = encoder.finish();
            self.encode_ms += elapsed_ms(start);
            let start = Instant::now();
            self.queue.submit([command]);
            self.uploads.recall();
            self.submit_ms += elapsed_ms(start);
            self.submissions += 1;
            let map_start = Instant::now();
            self.maps_started += self.maps.len() as u64;
            for (buffer, sender) in self.maps.drain(..) {
                buffer
                    .slice(..)
                    .map_async(wgpu::MapMode::Read, move |result| {
                        let _ = sender.send(result);
                    });
            }
            self.map_ms += elapsed_ms(map_start);
        }
    }
}

impl Drop for SolverSubmissionBatch<'_> {
    fn drop(&mut self) {
        // Preserve already recorded/committed ticks if a later object fails.
        self.flush();
    }
}

/// Optional nested GPU timestamps for external solver hooks. Each name is
/// sampled once in the same substep as the core kernel/phase timings.
pub struct HookKernelProfiler<'a> {
    queries: &'a wgpu::QuerySet,
    cursor: &'a AtomicU32,
    capacity: u32,
    seen: &'a Cell<u32>,
    labels: &'a RefCell<Vec<(u32, &'static str)>>,
}
impl HookKernelProfiler<'_> {
    pub fn begin(
        &self,
        pass: &mut wgpu::ComputePass<'_>,
        index: u32,
        name: &'static str,
    ) -> Option<u32> {
        if index >= 32 {
            return None;
        }
        let bit = 1u32 << index;
        if self.seen.get() & bit != 0 {
            return None;
        }
        self.seen.set(self.seen.get() | bit);
        let pair = self
            .cursor
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |i| {
                (i + 2 <= self.capacity).then_some(i + 2)
            })
            .ok()?;
        pass.write_timestamp(self.queries, pair);
        self.labels.borrow_mut().push((pair / 2, name));
        Some(pair)
    }
    pub fn end(&self, pass: &mut wgpu::ComputePass<'_>, pair: Option<u32>) {
        if let Some(pair) = pair {
            pass.write_timestamp(self.queries, pair + 1);
        }
    }
}

/// Extensions may record dispatches at the same synchronization points as tinyNeDO.
/// Topology-changing operations must rebuild buffers/bindings outside the compute pass.
pub trait SolverHooks {
    fn encode(
        &mut self,
        _point: HookPoint,
        _tick: FixedTick,
        _context: SubstepContext,
        _pass: &mut wgpu::ComputePass<'_>,
        _buffers: &SimulationBuffers,
    ) {
    }

    fn encode_profiled(
        &mut self,
        point: HookPoint,
        tick: FixedTick,
        context: SubstepContext,
        pass: &mut wgpu::ComputePass<'_>,
        buffers: &SimulationBuffers,
        _profile: Option<&HookKernelProfiler<'_>>,
    ) {
        self.encode(point, tick, context, pass, buffers);
    }

    /// Upload interpolated rigid transforms before a separately submitted GPU substep.
    fn before_substep(
        &mut self,
        _tick: FixedTick,
        _substep: u32,
        _total_substeps: u32,
        _queue: &wgpu::Queue,
    ) -> Result<(), String> {
        Ok(())
    }

    fn publish(&mut self, _geometry: PublishedGeometry<'_>, _report: FrameReport) {}

    /// Opt in only when all substep callbacks are encode-only and do not
    /// mutate GPU inputs or require submission/readback between substeps.
    fn allows_substep_batching(&self) -> bool {
        false
    }

    /// Hybrid hooks need a command submission after every substep to copy
    /// the reaction accumulator before the next iteration resets it.
    fn requires_substep_submission(&self) -> bool {
        false
    }
    fn available_substep_readbacks(&self) -> usize {
        usize::MAX
    }
    fn before_substep_submission(
        &mut self,
        _queue: &wgpu::Queue,
        _tick: FixedTick,
        _substep: u32,
    ) -> Result<(), String> {
        Ok(())
    }
    fn after_substep_submission(
        &mut self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _tick: FixedTick,
        _substep: u32,
    ) -> Result<(), String> {
        Ok(())
    }
}

impl SolverHooks for () {
    fn allows_substep_batching(&self) -> bool {
        true
    }
}

/// GPU bindings cached for an unchanged SimulationBuffers allocation.
/// Invalidate on any topology, collision-stream, or contact-capacity reallocation.
#[derive(Clone)]
pub struct GpuSolverBindingCache {
    stages: Arc<[BoundStage]>,
    collider_pose: Arc<std::sync::Mutex<Option<wgpu::Buffer>>>,
    cycle: MultigridCycleBindings,
    stage_indices: [[usize; 2]; Stage::ALL.len()],
}

/// One persistent scheduler per GPU instance. Borrows all bound resources.
pub struct GpuSolverScheduler<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    pipelines: &'a ComputePipelines,
    buffers: &'a SimulationBuffers,
    cycle: MultigridCycle<'a>,
    stages: Arc<[BoundStage]>,
    collider_pose: Arc<std::sync::Mutex<Option<wgpu::Buffer>>>,
    stage_indices: [[usize; 2]; Stage::ALL.len()],
    cpu_profile: Cell<SolverCpuProfile>,
    profile_queries: Option<(&'a wgpu::QuerySet, &'a AtomicU32, u32)>,
    detail_enabled: bool,
    detail_sampled: Cell<bool>,
    detail_expected: Cell<u32>,
    detail_labels: RefCell<Vec<(u32, &'static str)>>,
    workload: Cell<SolverWorkload>,
    kernel_seen: Cell<u32>,
    kernel_labels: RefCell<Vec<(u32, &'static str)>>,
    hook_kernel_seen: Cell<u32>,
    hook_kernel_labels: RefCell<Vec<(u32, &'static str)>>,
}

impl<'a> GpuSolverScheduler<'a> {
    pub async fn new(
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
        pipelines: &'a ComputePipelines,
        buffers: &'a SimulationBuffers,
        weights: Arc<GpuWeights>,
    ) -> Result<Self, String> {
        let (vertices, clusters, supers) = buffers.counts();
        let cycle = MultigridCycle::new(
            device,
            pipelines,
            buffers,
            weights,
            GridCounts {
                vertices,
                clusters,
                supers,
            },
        )
        .await?;
        Self::new_with_cycle(device, queue, pipelines, buffers, cycle).await
    }

    pub async fn new_resident(
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
        pipelines: &'a ComputePipelines,
        buffers: &'a SimulationBuffers,
        weights: Arc<GpuWeights>,
        resident: &crate::gpu::resident_cloth::GpuResidentCloth,
    ) -> Result<Self, String> {
        if !resident.matches(buffers) {
            return Err("resident cloth owner/buffer mismatch".into());
        }
        let cycle = MultigridCycle::new_gpu_rebuilt(
            device,
            pipelines,
            buffers,
            weights,
            resident.publication(),
        )
        .await?;
        Self::new_with_cycle(device, queue, pipelines, buffers, cycle).await
    }

    /// Update the visual/material target stream without advancing pending ticks.
    pub fn publish_resident_animation(
        &self,
        resident: &crate::gpu::resident_cloth::GpuResidentCloth,
        animation: Option<(
            &crate::animation::AnimationFrame,
            &mut crate::animation::AnimationCursor,
        )>,
        batch: &mut SolverSubmissionBatch<'_>,
    ) -> Result<(), String> {
        if !resident.matches(self.buffers) {
            return Err("resident cloth owner/buffer mismatch".into());
        }
        if let Some((frame, cursor)) = animation {
            if cursor.epoch.is_some_and(|epoch| epoch != frame.reset_epoch) {
                return Err("resident animation epoch changed: recreate cloth owner".into());
            }
            resident
                .animation
                .upload(&frame.current, |buffer, offset, bytes| {
                    batch.write_buffer(buffer, offset, bytes)
                })?;
            resident.animation.encode(batch.encoder());
            cursor.epoch = Some(frame.reset_epoch);
        } else {
            resident.animation.clear(batch.encoder());
        }
        Ok(())
    }
    pub fn advance_resident_batched(
        &self,
        resident: &crate::gpu::resident_cloth::GpuResidentCloth,
        clock: &mut FrameClock,
        config: &DeformableSolverConfig,
        elapsed: f64,
        broadphase_every: u32,
        options: StepOptions,
        animation: Option<(
            &crate::animation::AnimationFrame,
            &mut crate::animation::AnimationCursor,
        )>,
        hooks: &mut impl SolverHooks,
        frame: &PackedCollisionFrame,
        batch: &mut SolverSubmissionBatch<'_>,
    ) -> Result<FrameReport, String> {
        let s = self;
        if !resident.matches(self.buffers) {
            return Err("resident cloth owner/buffer mismatch".into());
        }
        s.validate_rigid_pose_atlas(config, frame)?;
        if !elapsed.is_finite()
            || elapsed < 0.
            || config.backend != DeformableBackend::Gpu
            || !hooks.allows_substep_batching()
            || hooks.requires_substep_submission()
        {
            return Err("invalid resident cloth batched inputs".into());
        }
        let animation_frame = if let Some((frame, cursor)) = animation.as_ref() {
            if cursor.epoch.is_some_and(|epoch| epoch != frame.reset_epoch) {
                return Err("resident animation epoch changed: recreate cloth owner".into());
            }
            resident.animation.validate(&frame.previous)?;
            resident.animation.validate(&frame.current)?;
            Some((*frame, &[][..]))
        } else {
            None
        };
        let report = s.advance_rigid_batch(
            clock,
            config,
            elapsed,
            broadphase_every,
            |_| Ok((options, CapsuleSet::default())),
            hooks,
            |_, _, _| Err("resident rigid atlas must not request CPU substep snapshots".into()),
            Some(frame),
            animation_frame,
            Some(resident),
            batch,
        )?;
        if let Some((frame, cursor)) = animation {
            // The final sample drives fractional visual skin blend even on
            // zero-tick frames or when fracture occurred during the last step.
            resident
                .animation
                .upload(&frame.current, |buffer, offset, bytes| {
                    batch.write_buffer(buffer, offset, bytes)
                })?;
            resident.animation.encode(batch.encoder());
            cursor.epoch = Some(frame.reset_epoch);
        } else {
            resident.animation.clear(batch.encoder());
        }
        Ok(report)
    }

    async fn new_with_cycle(
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
        pipelines: &'a ComputePipelines,
        buffers: &'a SimulationBuffers,
        cycle: MultigridCycle<'a>,
    ) -> Result<Self, String> {
        use Stage::*;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let stages = (|| {
            let mut result = Vec::new();
            for stage in [
                Prepare,
                HashClear,
                HashInsert,
                HashQuery,
                HashClearEE,
                HashInsertEE,
                HashQueryEE,
                BuildIndirect,
                DatInit,
                DatVtTrunc,
                DatEeTrunc,
                DatApplyPred,
                VertexGrad,
                ElasticGrad,
                TetElastic,
                RodElastic,
                RodTwistGrad,
                RodOrient,
                RodRibbon,
                VtContactGrad,
                EeContactGrad,
                DatApply,
                FinishStep,
            ] {
                result.push(Self::bind(
                    device,
                    pipelines,
                    buffers,
                    stage,
                    stage == DatApplyPred,
                )?);
                if matches!(stage, DatVtTrunc | DatEeTrunc) {
                    result.push(Self::bind(device, pipelines, buffers, stage, true)?);
                }
            }
            if buffers.damage_enabled() {
                for stage in [TearPlastic, TearEdges, TearHinges] {
                    result.push(Self::bind(device, pipelines, buffers, stage, false)?);
                }
            }
            if buffers.render_mesh_enabled() {
                for stage in [UpsampleRender, ClearNormals, AccumNormals, FinalizeNormals] {
                    result.push(Self::bind(device, pipelines, buffers, stage, false)?);
                }
            }
            Ok::<_, String>(result)
        })();
        if let Some(error) = scope.pop().await {
            return Err(error.to_string());
        }
        let stages: Arc<[BoundStage]> = stages?.into();
        let mut stage_indices = [[usize::MAX; 2]; Stage::ALL.len()];
        for (index, bound) in stages.iter().enumerate() {
            stage_indices[bound.stage as usize][usize::from(bound.prediction)] = index;
        }
        Ok(Self {
            device,
            queue,
            pipelines,
            buffers,
            cycle,
            stages,
            collider_pose: Arc::new(std::sync::Mutex::new(None)),
            stage_indices,
            cpu_profile: Cell::new(SolverCpuProfile::default()),
            profile_queries: None,
            detail_enabled: false,
            detail_sampled: Cell::new(false),
            detail_expected: Cell::new(0),
            detail_labels: RefCell::new(Vec::new()),
            workload: Cell::new(SolverWorkload::default()),
            kernel_seen: Cell::new(0),
            kernel_labels: RefCell::new(Vec::new()),
            hook_kernel_seen: Cell::new(0),
            hook_kernel_labels: RefCell::new(Vec::new()),
        })
    }

    /// Keep a snapshot on the owning deformable instance while its buffers stay alive.
    /// A snapshot contains cheap GPU handles, not new bind-group allocations.
    pub fn snapshot_bindings(&self) -> GpuSolverBindingCache {
        GpuSolverBindingCache {
            stages: self.stages.clone(),
            collider_pose: self.collider_pose.clone(),
            cycle: self.cycle.snapshot_bindings(),
            stage_indices: self.stage_indices,
        }
    }

    /// Reuse existing GPU bindings on stable frames without async validation,
    /// pipeline layout walks, or device.create_bind_group calls.
    pub fn from_cached_bindings(
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
        pipelines: &'a ComputePipelines,
        buffers: &'a SimulationBuffers,
        weights: Arc<GpuWeights>,
        cache: &GpuSolverBindingCache,
    ) -> Self {
        let cycle = MultigridCycle::from_cached_bindings(pipelines, buffers, weights, &cache.cycle);
        Self {
            device,
            queue,
            pipelines,
            buffers,
            cycle,
            stages: cache.stages.clone(),
            collider_pose: cache.collider_pose.clone(),
            stage_indices: cache.stage_indices,
            cpu_profile: Cell::new(SolverCpuProfile::default()),
            profile_queries: None,
            detail_enabled: false,
            detail_sampled: Cell::new(false),
            detail_expected: Cell::new(0),
            detail_labels: RefCell::new(Vec::new()),
            workload: Cell::new(SolverWorkload::default()),
            kernel_seen: Cell::new(0),
            kernel_labels: RefCell::new(Vec::new()),
            hook_kernel_seen: Cell::new(0),
            hook_kernel_labels: RefCell::new(Vec::new()),
        }
    }

    pub fn set_profile_queries(
        &mut self,
        queries: &'a wgpu::QuerySet,
        cursor: &'a AtomicU32,
        capacity: u32,
    ) {
        self.profile_queries = Some((queries, cursor, capacity));
    }

    /// Detailed GPU profiling samples one substep, without splitting compute passes.
    pub fn enable_detail_profile(&mut self) {
        self.detail_enabled = self.profile_queries.is_some()
            && self
                .device
                .features()
                .contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES);
    }

    pub fn take_detail_profile(&self) -> (u32, Vec<(u32, &'static str)>) {
        (self.detail_expected.get(), self.detail_labels.take())
    }

    pub fn workload(&self) -> SolverWorkload {
        self.workload.get()
    }

    pub fn take_kernel_profile(&self) -> (u32, Vec<(u32, &'static str)>) {
        (
            self.kernel_seen.get().count_ones(),
            self.kernel_labels.take(),
        )
    }

    pub fn take_hook_kernel_profile(&self) -> (u32, Vec<(u32, &'static str)>) {
        (
            self.hook_kernel_seen.get().count_ones(),
            self.hook_kernel_labels.take(),
        )
    }

    // One first invocation per named kernel in the sampled substep. Nested
    // inside the existing phase timestamps; never add kernel sums to phase sums.
    fn begin_kernel<'q>(
        &'q self,
        pass: &mut wgpu::ComputePass<'_>,
        stage: Stage,
    ) -> Option<(&'q wgpu::QuerySet, u32)> {
        let (index, label) = profile_kernel(stage)?;
        let bit = 1u32 << index;
        let seen = self.kernel_seen.get();
        if seen & bit != 0 {
            return None;
        }
        self.kernel_seen.set(seen | bit);
        let (set, cursor, capacity) = self.profile_queries?;
        let pair = cursor
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |index| {
                (index + 2 <= capacity).then_some(index + 2)
            })
            .ok()?;
        pass.write_timestamp(set, pair);
        self.kernel_labels.borrow_mut().push((pair / 2, label));
        Some((set, pair))
    }

    fn detail_phase(command: SolverCommand) -> &'static str {
        use Stage::*;
        match command {
            SolverCommand::NeuralCycle => "neural",
            SolverCommand::CommitScale => "dat",
            SolverCommand::Hook(..) => "hooks",
            SolverCommand::Direct(stage, _) | SolverCommand::Indirect { stage, .. } => {
                match stage {
                    BuildIndirect | HashClear | HashClearEE | HashInsert | HashQuery
                    | HashInsertEE | HashQueryEE => "broadphase",
                    VertexGrad | ElasticGrad | TetElastic | RodElastic | RodTwistGrad
                    | RodOrient => "elastic",
                    VtContactGrad | EeContactGrad => "contact",
                    DatInit | DatVtTrunc | DatEeTrunc | DatApplyPred | DatApply
                    | DatCommitScale => "dat",
                    TearPlastic | TearEdges | TearHinges => "damage",
                    NedoReduce | NedoEncode | NedoRestrict | NedoCoarse1 | NedoCoarse2
                    | NedoProlong | NedoUpdate | NedoFinish | SuperClear | SuperRestrict
                    | SuperHop1 | SuperHop2 | SuperProlong => "neural",
                    _ => "predict_finish",
                }
            }
        }
    }

    pub fn cpu_profile(&self) -> SolverCpuProfile {
        self.cpu_profile.get()
    }

    fn timestamp_writes(&self) -> Option<wgpu::ComputePassTimestampWrites<'_>> {
        let (query_set, cursor, capacity) = self.profile_queries?;
        let index = cursor
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |index| {
                (index + 2 <= capacity).then_some(index + 2)
            })
            .ok()?;
        Some(wgpu::ComputePassTimestampWrites {
            query_set,
            beginning_of_pass_write_index: Some(index),
            end_of_pass_write_index: Some(index + 1),
        })
    }

    fn bind(
        device: &wgpu::Device,
        pipelines: &ComputePipelines,
        buffers: &SimulationBuffers,
        stage: Stage,
        prediction: bool,
    ) -> Result<BoundStage, String> {
        let pipeline = pipelines.get(stage);
        let specs = stage_groups(stage, pipelines.tier.fp16());
        let mut groups = Vec::new();
        for (layout, spec) in pipeline.groups.iter().zip(specs) {
            let entries = spec
                .iter()
                .map(|entry| {
                    let name = match entry.name {
                        "update_in" if prediction => "pred_disp",
                        "update_in" => "update_out",
                        name => name,
                    };
                    let buffer = buffers
                        .lookup(name)
                        .ok_or_else(|| format!("missing solver buffer {name}"))?;
                    Ok(wgpu::BindGroupEntry {
                        binding: entry.binding,
                        resource: buffer.as_entire_binding(),
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            groups.push(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("persistent solver bindings"),
                layout,
                entries: &entries,
            }));
        }
        Ok(BoundStage {
            stage,
            prediction,
            groups,
        })
    }

    fn bind_stage(&self, pass: &mut wgpu::ComputePass<'_>, stage: Stage, prediction: bool) {
        let bound = &self.stages[self.stage_indices[stage as usize][usize::from(prediction)]];
        pass.set_pipeline(&self.pipelines.get(stage).pipeline);
        for (index, group) in bound.groups.iter().enumerate() {
            pass.set_bind_group(index as u32, group, &[]);
        }
    }

    fn encode_step(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        plan: &StepPlan,
        tick: FixedTick,
        hooks: &mut impl SolverHooks,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("deformable fixed step"),
            ..Default::default()
        });
        plan.visit(|command| match command {
            SolverCommand::Direct(stage, groups) => {
                self.bind_stage(&mut pass, stage, stage == Stage::DatApplyPred);
                pass.dispatch_workgroups(groups, 1, 1);
            }
            SolverCommand::Indirect {
                stage,
                offset,
                prediction,
            } => {
                self.bind_stage(&mut pass, stage, prediction);
                pass.dispatch_workgroups_indirect(self.buffers.get("indirect"), offset);
            }
            SolverCommand::NeuralCycle => self.cycle.encode(&mut pass),
            SolverCommand::CommitScale => self.cycle.commit_log_scale(&mut pass),
            SolverCommand::Hook(point, context) => {
                hooks.encode(point, tick, context, &mut pass, self.buffers)
            }
        });
    }

    fn encode_substep(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        plan: &StepPlan,
        tick: FixedTick,
        substep: u32,
        hooks: &mut impl SolverHooks,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("deformable fixed step"),
            timestamp_writes: self.timestamp_writes(),
        });
        self.encode_substep_commands(&mut pass, plan, tick, substep, hooks);
    }

    /// The original tinyNeDO loop records multiple substeps into one pass.
    /// Keep the command sequence identical regardless of pass boundaries.
    fn encode_substep_commands(
        &self,
        mut pass: &mut wgpu::ComputePass<'_>,
        plan: &StepPlan,
        tick: FixedTick,
        substep: u32,
        hooks: &mut impl SolverHooks,
    ) {
        let detail = self.detail_enabled && !self.detail_sampled.replace(true);
        let mut active_phase = "";
        let mut active_pair = None;
        let mut workload = self.workload.get();
        plan.visit_substep(substep, |command| {
            if detail {
                let phase = Self::detail_phase(command);
                if phase != active_phase {
                    if let Some((set, index)) = active_pair.take() {
                        pass.write_timestamp(set, index + 1);
                    }
                    active_phase = phase;
                    let count = self.detail_expected.get();
                    self.detail_expected.set(count + 1);
                    // Bound detailed instrumentation to 64 pairs per frame; leave room for the aggregate pass samples.
                    if count < 64 {
                        if let Some((set, cursor, capacity)) = self.profile_queries {
                            if let Ok(index) =
                                cursor.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |index| {
                                    (index + 2 <= capacity).then_some(index + 2)
                                })
                            {
                                pass.write_timestamp(set, index);
                                active_pair = Some((set, index));
                                self.detail_labels.borrow_mut().push((index / 2, phase));
                            }
                        }
                    }
                }
            }
            match command {
                SolverCommand::Direct(stage, groups) => {
                    workload.direct(stage, groups);
                    let kernel = if detail {
                        self.begin_kernel(&mut pass, stage)
                    } else {
                        None
                    };
                    self.bind_stage(&mut pass, stage, stage == Stage::DatApplyPred);
                    pass.dispatch_workgroups(groups, 1, 1);
                    if let Some((set, index)) = kernel {
                        pass.write_timestamp(set, index + 1);
                    }
                }
                SolverCommand::Indirect {
                    stage,
                    offset,
                    prediction,
                } => {
                    workload.indirect_dispatches += 1;
                    self.bind_stage(&mut pass, stage, prediction);
                    pass.dispatch_workgroups_indirect(self.buffers.get("indirect"), offset);
                }
                SolverCommand::NeuralCycle => {
                    workload.iterations += 1;
                    let mut kernel = None;
                    self.cycle
                        .encode_observed(&mut pass, |pass, stage, groups, before| {
                            if before {
                                workload.direct(stage, groups);
                                if detail {
                                    kernel = self.begin_kernel(pass, stage);
                                }
                            } else if let Some((set, index)) = kernel.take() {
                                pass.write_timestamp(set, index + 1);
                            }
                        });
                }
                SolverCommand::CommitScale => {
                    workload.direct(Stage::DatCommitScale, 1);
                    self.cycle.commit_log_scale(&mut pass);
                }
                SolverCommand::Hook(point, context) => {
                    workload.hook_calls += 1;
                    let profile = if detail {
                        self.profile_queries
                            .map(|(queries, cursor, capacity)| HookKernelProfiler {
                                queries,
                                cursor,
                                capacity,
                                seen: &self.hook_kernel_seen,
                                labels: &self.hook_kernel_labels,
                            })
                    } else {
                        None
                    };
                    hooks.encode_profiled(
                        point,
                        tick,
                        context,
                        &mut pass,
                        self.buffers,
                        profile.as_ref(),
                    )
                }
            }
        });
        if let Some((set, index)) = active_pair {
            pass.write_timestamp(set, index + 1);
        }
        self.workload.set(workload);
    }

    pub fn geometry(&self) -> PublishedGeometry<'_> {
        PublishedGeometry {
            current: self.buffers.get("pos_curr"),
            previous: self.buffers.get("pos_prev"),
            vertices: self.buffers.counts().0,
            rod_directors: self.buffers.rod_directors(),
            rod_segments: self.buffers.rod_counts().0,
        }
    }

    /// Reconstructs high-resolution positions, normals and tangents entirely
    /// on the GPU after the latest physics submission.
    pub fn reconstruct_render_mesh(&self) -> Result<PublishedRenderMesh<'_>, String> {
        let mut batch = SolverSubmissionBatch::new(self.device, self.queue);
        let mesh = self.reconstruct_render_mesh_into(batch.encoder())?;
        batch.flush();
        Ok(mesh)
    }

    pub fn reconstruct_render_mesh_into(
        &self,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<PublishedRenderMesh<'_>, String> {
        let (vertices, faces, index_count) = self.buffers.render_mesh_counts();
        if vertices == 0 || faces == 0 || index_count == 0 {
            return Err("solver instance has no prepared render mesh".into());
        }
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("deform render cage reconstruction"),
                timestamp_writes: self.timestamp_writes(),
            });
            self.bind_stage(&mut pass, Stage::UpsampleRender, false);
            pass.dispatch_workgroups(vertices.div_ceil(64), 1, 1);
            self.bind_stage(&mut pass, Stage::ClearNormals, false);
            pass.dispatch_workgroups(vertices.div_ceil(64), 1, 1);
            self.bind_stage(&mut pass, Stage::AccumNormals, false);
            pass.dispatch_workgroups(faces.div_ceil(64), 1, 1);
            self.bind_stage(&mut pass, Stage::FinalizeNormals, false);
            pass.dispatch_workgroups(vertices.div_ceil(64), 1, 1);
        }

        let (positions, normals, tangents, uvs, indices) = self
            .buffers
            .render_mesh_buffers()
            .expect("render counts imply render buffers");
        Ok(PublishedRenderMesh {
            positions,
            normals,
            tangents,
            uvs,
            indices,
            vertices,
            faces,
            index_count,
        })
    }

    pub fn damage_render_topology(&self) -> Option<PublishedDamageTopology<'_>> {
        self.buffers
            .damage_enabled()
            .then(|| PublishedDamageTopology {
                faces: self.buffers.get("faces"),
                face_area: self.buffers.get("face_area"),
                face_count: self.buffers.topology_counts().faces,
            })
    }

    /// Synchronizes damage/topology state back to the CPU in one staging copy.
    /// Call only when damage events need to be consumed; normal simulation has
    /// no readback dependency.
    /// Atomically snapshot and reset the sticky epoch in queue order. New
    /// overflows remain in the live buffer; a failed map must be treated as
    /// an explicit error by the caller, never as an empty report.
    pub fn begin_contact_readback(&self, slot: &mut AsyncSolverReadback) -> Result<(), String> {
        slot.begin(
            self.device,
            self.queue,
            20,
            "async contact diagnostics",
            |encoder, staging| {
                encoder.copy_buffer_to_buffer(self.buffers.get("pair_counts"), 0, staging, 0, 20);
                encoder.clear_buffer(self.buffers.get("pair_counts"), 12, Some(8));
            },
        )
    }

    /// Contact copy and sticky-epoch reset are ordered after this object's
    /// solver work, before its next substep. Mapping follows the batch submit.
    pub fn begin_contact_readback_batched(
        &self,
        slot: &mut AsyncSolverReadback,
        batch: &mut SolverSubmissionBatch<'_>,
    ) -> Result<(), String> {
        slot.begin_batched(
            batch,
            20,
            "async batched contact diagnostics",
            |encoder, staging| {
                encoder.copy_buffer_to_buffer(self.buffers.get("pair_counts"), 0, staging, 0, 20);
                encoder.clear_buffer(self.buffers.get("pair_counts"), 12, Some(8));
            },
        )
    }

    /// Observe 16 bytes without clearing the stream or freezing simulation.
    pub fn begin_damage_probe(
        &self,
        slot: &mut AsyncSolverReadback,
        batch: &mut SolverSubmissionBatch<'_>,
    ) -> Result<(), String> {
        if !self.buffers.streaming_damage() {
            return Err("damage stream is not enabled".into());
        }
        slot.begin_batched(batch, 16, "damage event header", |encoder, staging| {
            encoder.copy_buffer_to_buffer(self.buffers.get("damage_events"), 0, staging, 0, 16);
        })
    }

    /// Snapshot the latest authoritative state, including all structural events
    /// emitted since the earlier header probe. Drain only after the full copy.
    /// The owner must freeze this instance until it applies the snapshot.
    pub fn begin_streaming_damage_snapshot(
        &self,
        slot: &mut AsyncSolverReadback,
        batch: &mut SolverSubmissionBatch<'_>,
    ) -> Result<(), String> {
        if !self.buffers.streaming_damage() {
            return Err("damage stream is not enabled".into());
        }
        let layout = DamageReadbackLayout::new(self.buffers)?;
        slot.begin_batched(
            batch,
            layout.size as u64,
            "conditional damage snapshot",
            |encoder, staging| {
                for i in 0..layout.sizes.len() {
                    if layout.sizes[i] != 0 {
                        encoder.copy_buffer_to_buffer(
                            self.buffers.get(DamageReadbackLayout::SOURCES[i]),
                            0,
                            staging,
                            layout.offsets[i] as u64,
                            layout.sizes[i] as u64,
                        );
                    }
                }
                encoder.clear_buffer(self.buffers.get("damage_events"), 0, Some(16));
            },
        )
    }

    /// The caller must not advance or replace this topology until the snapshot
    /// is consumed; otherwise a fracture rebuild could rewind GPU state.
    pub fn begin_damage_readback(&self, slot: &mut AsyncSolverReadback) -> Result<(), String> {
        let layout = DamageReadbackLayout::new(self.buffers)?;
        slot.begin(
            self.device,
            self.queue,
            layout.size as u64,
            "async damage snapshot",
            |encoder, staging| {
                for i in 0..layout.sizes.len() {
                    if layout.sizes[i] != 0 {
                        encoder.copy_buffer_to_buffer(
                            self.buffers.get(DamageReadbackLayout::SOURCES[i]),
                            0,
                            staging,
                            layout.offsets[i] as u64,
                            layout.sizes[i] as u64,
                        );
                    }
                }
            },
        )
    }

    pub fn collect_contact_diagnostics(&self) -> Result<ContactDiagnostics, String> {
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("deform contact diagnostics"),
            size: 20,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(self.buffers.get("pair_counts"), 0, &staging, 0, 20);
        self.queue.submit([encoder.finish()]);
        let slice = staging.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| e.to_string())?;
        receiver
            .recv()
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let mapped = slice
            .get_mapped_range()
            .map_err(|error| error.to_string())?;
        let words = bytemuck::cast_slice::<u8, u32>(&mapped);
        let result = ContactDiagnostics {
            vt_pairs: words[0],
            ee_pairs: words[1],
            current_overflow: words[2],
            sticky_overflow: words[3],
            max_motion_bits: words[4],
        };
        drop(mapped);
        staging.unmap();
        Ok(result)
    }

    /// Explicitly resume after resolving insufficient contact capacity.
    /// Call between frame submissions only.
    pub fn reset_contact_overflow(&self) {
        self.queue.write_buffer(
            self.buffers.get("pair_counts"),
            8,
            bytemuck::cast_slice(&[0u32; 2]),
        );
    }

    pub fn collect_damage_readback(&self) -> Result<DamageReadback, String> {
        if !self.buffers.damage_enabled() {
            return Err("solver instance has no tearing component".into());
        }
        let counts = self.buffers.topology_counts();
        let event_words = self.buffers.damage_event_words() as usize;
        let event_bytes = event_words
            .checked_mul(4)
            .ok_or("damage readback size overflow")?;
        let pos_bytes = counts.vertices as usize * 16;
        let vel_bytes = pos_bytes;
        let dm_bytes = counts.faces as usize * 16;
        let area_bytes = counts.faces as usize * 4;
        let hinge_bytes = counts.hinges as usize * 4;
        let edge_bytes = counts.edges as usize * 16;

        fn align16(value: usize) -> usize {
            (value + 15) & !15
        }
        let mut cursor = 0usize;
        let mut reserve = |bytes: usize| {
            let offset = cursor;
            cursor = cursor.saturating_add(align16(bytes));
            offset
        };
        let event_off = reserve(event_bytes);
        let pos_off = reserve(pos_bytes);
        let vel_off = reserve(vel_bytes);
        let dm_off = reserve(dm_bytes);
        let area_off = reserve(area_bytes);
        let hinge_off = reserve(hinge_bytes);
        let edge_off = reserve(edge_bytes);
        if cursor == 0 {
            return Err("empty damage readback".into());
        }

        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("deform damage readback"),
            size: cursor as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("deform damage readback"),
            });
        let mut copy = |name: &str, offset: usize, bytes: usize| {
            if bytes > 0 {
                encoder.copy_buffer_to_buffer(
                    self.buffers.get(name),
                    0,
                    &staging,
                    offset as u64,
                    bytes as u64,
                );
            }
        };
        copy("damage_events", event_off, event_bytes);
        copy("pos_curr", pos_off, pos_bytes);
        copy("vel_curr", vel_off, vel_bytes);
        copy("face_dm_area", dm_off, dm_bytes);
        copy("face_area", area_off, area_bytes);
        copy("hinge_weight", hinge_off, hinge_bytes);
        copy("damage_edge_data", edge_off, edge_bytes);
        self.queue.submit([encoder.finish()]);

        let slice = staging.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|error| error.to_string())?;
        receiver
            .recv()
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|error| error.to_string())?;
        let words = bytemuck::cast_slice::<u8, u32>(&mapped[event_off..event_off + event_bytes]);
        let component = self.buffers.damage_component().expect("checked above");
        let events = DamageEventBatch::decode(words, component.event_capacity)
            .map_err(|error| error.to_owned())?;

        fn vec4s(bytes: &[u8]) -> Vec<[f32; 4]> {
            bytemuck::cast_slice::<u8, f32>(bytes)
                .chunks_exact(4)
                .map(|v| [v[0], v[1], v[2], v[3]])
                .collect()
        }
        let runtime = DamageRuntimeSnapshot {
            positions: vec4s(&mapped[pos_off..pos_off + pos_bytes]),
            velocities: vec4s(&mapped[vel_off..vel_off + vel_bytes]),
            face_dm_inv: vec4s(&mapped[dm_off..dm_off + dm_bytes]),
            face_area: bytemuck::cast_slice::<u8, f32>(&mapped[area_off..area_off + area_bytes])
                .to_vec(),
            hinge_weight: bytemuck::cast_slice::<u8, f32>(
                &mapped[hinge_off..hinge_off + hinge_bytes],
            )
            .to_vec(),
            edge_data: vec4s(&mapped[edge_off..edge_off + edge_bytes]),
        };
        drop(mapped);
        staging.unmap();
        Ok(DamageReadback { events, runtime })
    }

    /// Builds the upstream-style tapered camera-facing ribbon stream without
    /// CPU readback. Queue order guarantees that it sees the latest submitted
    /// rod positions/directors and that a renderer using the same queue sees
    /// the completed output buffers.
    pub fn build_rod_ribbons(
        &self,
        camera_position: [f32; 3],
        base_half_width: f32,
    ) -> Result<PublishedRodRibbons<'_>, String> {
        let nodes = self.buffers.rod_ribbon_nodes();
        if nodes == 0 {
            return Err("solver instance has no rod ribbon nodes".into());
        }
        self.buffers
            .update_ribbon_params(self.queue, camera_position, base_half_width)?;

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("rod ribbon extrusion"),
            });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("rod ribbon extrusion"),
                ..Default::default()
            });
            self.bind_stage(&mut pass, Stage::RodRibbon, false);
            pass.dispatch_workgroups(nodes.div_ceil(64), 1, 1);
        }
        self.queue.submit([encoder.finish()]);
        let (positions, normals, tangents) = self.buffers.rod_ribbon_buffers();
        Ok(PublishedRodRibbons {
            positions,
            normals,
            tangents,
            // SimulationBuffers::plan rejects ribbon output counts above u32::MAX.
            vertices: nodes * 2,
        })
    }

    /// Advance the normal fixed-step solver with animation targets sampled at
    /// each physics tick. On a teleport the caller must supply a fresh prepared
    /// pose (world-space positions with mass and static pin flags preserved).
    /// A zero-tick frame still uploads the latest visual skin blend.
    pub fn advance_animated_frame<H: SolverHooks>(
        &self,
        clock: &mut FrameClock,
        config: &DeformableSolverConfig,
        elapsed: f64,
        broadphase_every: u32,
        animation: &crate::animation::AnimationFrame,
        cursor: &mut crate::animation::AnimationCursor,
        reset_pose: Option<&crate::preprocess::PreparedMesh>,
        rest_directors: &[[f32; 4]],
        mut options: impl FnMut(FixedTick) -> StepOptions,
        hooks: &mut H,
    ) -> Result<FrameReport, String> {
        if !elapsed.is_finite() || elapsed < 0.0 {
            return Err("invalid animation frame elapsed time".into());
        }
        if cursor
            .epoch
            .is_some_and(|epoch| epoch != animation.reset_epoch)
        {
            let pose = reset_pose.ok_or("animation epoch changed: reset pose required")?;
            self.reset_animation_pose(pose)?;
        } else if cursor.epoch.is_none() {
            if let Some(pose) = reset_pose {
                self.reset_animation_pose(pose)?;
            }
        }
        // Preflight even if no physics tick is due.
        self.buffers
            .upload_animation_sample(self.queue, &animation.current, rest_directors)?;
        cursor.epoch = Some(animation.reset_epoch);
        let end = clock.elapsed_time() + elapsed;
        let inputs = std::cell::Cell::new(None);
        let report = self.advance_frame_with_tick_sync(
            clock,
            config,
            elapsed,
            broadphase_every,
            |_tick| inputs.take().expect("animation pre-tick supplies inputs"),
            hooks,
            |tick, _hooks| {
                let alpha = animation.alpha_at(tick.start_time() + tick.dt, end);
                inputs.set(Some(self.animation_tick(
                    animation,
                    alpha,
                    options(tick),
                    rest_directors,
                )?));
                Ok(())
            },
        )?;
        self.buffers
            .upload_animation_sample(self.queue, &animation.current, rest_directors)?;
        Ok(report)
    }

    /// Animated fixed-step deformables with exact per-substep rigid collision
    /// poses. Retains the standard animation reset/retargeting semantics while
    /// delegating collision uploads to the explicitly synchronized scheduler.
    pub fn advance_animated_frame_with_rigid<H: SolverHooks>(
        &self,
        clock: &mut FrameClock,
        config: &DeformableSolverConfig,
        elapsed: f64,
        broadphase_every: u32,
        animation: &crate::animation::AnimationFrame,
        cursor: &mut crate::animation::AnimationCursor,
        reset_pose: Option<&crate::preprocess::PreparedMesh>,
        rest_directors: &[[f32; 4]],
        mut options: impl FnMut(FixedTick) -> StepOptions,
        hooks: &mut H,
        sync: impl FnMut(FixedTick, u32, f64) -> Result<PackedCollisionScene, String>,
    ) -> Result<FrameReport, String> {
        if !elapsed.is_finite() || elapsed < 0. {
            return Err("invalid animation frame elapsed time".into());
        }
        if cursor
            .epoch
            .is_some_and(|epoch| epoch != animation.reset_epoch)
        {
            let pose = reset_pose.ok_or("animation epoch changed: reset pose required")?;
            self.reset_animation_pose(pose)?;
        } else if cursor.epoch.is_none() {
            if let Some(pose) = reset_pose {
                self.reset_animation_pose(pose)?;
            }
        }
        self.buffers
            .upload_animation_sample(self.queue, &animation.current, rest_directors)?;
        cursor.epoch = Some(animation.reset_epoch);
        let end = clock.elapsed_time() + elapsed;
        // Legacy animation_tick writes via queue; it must not overwrite data
        // referenced by a pending command buffer. The atlas API uses ordered copies.
        let report = self.advance_frame_with_rigid_immediate(
            clock,
            config,
            elapsed,
            broadphase_every,
            |tick| {
                let alpha = animation.alpha_at(tick.start_time() + tick.dt, end);
                self.animation_tick(animation, alpha, options(tick), rest_directors)
            },
            hooks,
            sync,
        )?;
        self.buffers
            .upload_animation_sample(self.queue, &animation.current, rest_directors)?;
        Ok(report)
    }

    /// Prepare a fixed-tick pose (interpolation alpha supplied by the owning clock).
    /// Use the returned inputs for the corresponding advance_frame tick.
    pub fn animation_tick(
        &self,
        frame: &crate::animation::AnimationFrame,
        alpha: f32,
        options: StepOptions,
        rest_directors: &[[f32; 4]],
    ) -> Result<(StepOptions, CapsuleSet), String> {
        let sample = frame.sample(alpha);
        self.buffers
            .upload_animation_sample(self.queue, &sample, rest_directors)?;
        Ok(sample.step_inputs(options))
    }

    pub fn reset_animation_pose(
        &self,
        mesh: &crate::preprocess::PreparedMesh,
    ) -> Result<(), String> {
        self.buffers.reset_animation_pose(self.queue, mesh)
    }

    /// Uploads animated root positions and material directors before advancing.
    /// The arrays are complete GPU-sized target arrays produced by PreparedRod::root_targets.
    pub fn update_rod_roots(
        &self,
        position_targets: &[[f32; 4]],
        director_targets: &[[f32; 4]],
    ) -> Result<(), &'static str> {
        self.buffers
            .update_pin_targets(self.queue, position_targets)?;
        self.buffers
            .update_rod_root_directors(self.queue, director_targets)
    }

    /// Upload an already packed collision scene.
    pub fn update_collision_scene(&self, scene: &PackedCollisionScene) -> Result<(), String> {
        self.buffers.update_collision_scene(self.queue, scene)
    }

    /// Snapshot all currently collidable graphon_physics bodies and upload them
    /// for the next deformable step. Call after rigid-body poses/velocities are
    /// current; moving surfaces then contribute both linear and angular velocity.
    pub fn sync_physics_colliders(
        &self,
        physics: &graphon_physics::PhysicsWorld,
        filter: &CollisionFilter,
        defaults: ContactMaterial,
    ) -> Result<usize, String> {
        let scene = CollisionScene::from_physics(physics, filter.clone(), defaults)?;
        let packed = scene.pack()?;
        let count = packed.colliders.len();
        self.update_collision_scene(&packed)?;
        Ok(count)
    }

    /// Upload the nearest authoritative collision proxies at an interpolated CPU time.
    pub fn sync_rigid_history(
        &self,
        history: &crate::coupling::RigidHistory,
        time: f64,
        filter: CollisionFilter,
        material: ContactMaterial,
        bounds: crate::coupling::QueryBounds,
    ) -> Result<usize, String> {
        let packed = history.pack_at(time, filter, material, bounds)?;
        let count = packed.colliders.len();
        self.update_collision_scene(&packed)?;
        Ok(count)
    }

    /// Disable Stage 16 scene collisions without reallocating GPU buffers.
    pub fn clear_collision_scene(&self, filter: &CollisionFilter) -> Result<(), String> {
        let empty = PackedCollisionScene::empty(filter)?;
        self.update_collision_scene(&empty)
    }

    /// Samples input once per fixed tick. Each tick is submitted before uploading the next
    /// uniforms, so queue writes cannot overwrite earlier recorded dispatch parameters.
    /// Previous render positions are snapshotted once, including zero-tick frames.
    /// The renderer must consume published buffers on this queue, after these submissions.
    pub fn advance_frame(
        &self,
        clock: &mut FrameClock,
        config: &DeformableSolverConfig,
        elapsed: f64,
        broadphase_every: u32,
        inputs: impl FnMut(FixedTick) -> (StepOptions, CapsuleSet),
        hooks: &mut impl SolverHooks,
    ) -> Result<FrameReport, String> {
        self.advance_frame_with_tick_sync(
            clock,
            config,
            elapsed,
            broadphase_every,
            inputs,
            hooks,
            |_tick, _hooks| Ok(()),
        )
    }

    /// Calls pre_tick once for every fixed physics tick, before any GPU submission.
    /// The callback may advance authoritative CPU physics and refresh rigid buffers.
    pub fn advance_frame_with_tick_sync<H: SolverHooks>(
        &self,
        clock: &mut FrameClock,
        config: &DeformableSolverConfig,
        elapsed: f64,
        broadphase_every: u32,
        mut inputs: impl FnMut(FixedTick) -> (StepOptions, CapsuleSet),
        hooks: &mut H,
        mut pre_tick: impl FnMut(FixedTick, &mut H) -> Result<(), String>,
    ) -> Result<FrameReport, String> {
        if config.backend != DeformableBackend::Gpu {
            return Err("GPU solver requires GPU backend".into());
        }
        // Events accumulate across all fixed ticks/substeps produced by this
        // render-frame call and are consumed explicitly by collect_damage_readback.
        // A zero-tick frame must not erase unread damage from a previous tick.
        let counts = self.buffers.topology_counts();
        let capacity = self.buffers.config;
        let limit = self.device.limits().max_compute_workgroups_per_dimension;
        let mut snapshot = true;
        let mut damage_events_cleared = false;
        let report = clock.advance(config, elapsed, |tick| {
            if hooks.requires_substep_submission()
                && hooks.available_substep_readbacks() < config.substeps as usize
            {
                return Err("hybrid reaction staging ring full; fixed tick not submitted".into());
            }
            pre_tick(tick, hooks)?;
            let (mut options, capsules) = inputs(tick);
            if capsules.count > LEGACY_CAPSULE_SET_CAPACITY as u32 {
                return Err("legacy CapsuleSet exceeds its 32-entry compatibility ABI".into());
            }
            options.dt = tick.dt;
            options.substeps = config.substeps;
            options.num_capsules = capsules.count;
            let plan = StepPlan::new_with_contacts(
                counts,
                *config,
                capacity.hash_size,
                options.enable_vt,
                options.enable_ee,
                broadphase_every,
                limit,
            )?;
            let (mut sim, dat) = options.pack(StepMeshCounts {
                verts: counts.vertices,
                faces: counts.faces,
                hinges: counts.hinges,
                edges: counts.edges,
            })?;
            sim.max_vt_pairs = capacity.max_vt_pairs;
            sim.ee_params[0] = capacity.max_ee_pairs;
            sim.hash_table_mask = capacity.hash_size - 1;
            if hooks.requires_substep_submission()
                && hooks.available_substep_readbacks() < config.substeps as usize
            {
                return Err("hybrid reaction staging ring full; fixed tick not submitted".into());
            }
            self.buffers
                .update_uniforms(self.queue, &sim, &dat, &capsules)?;
            if !damage_events_cleared {
                self.buffers.reset_damage_events_for_frame(self.queue);
                damage_events_cleared = true;
            }
            let mut encoder = self.device.create_command_encoder(&Default::default());
            if snapshot {
                self.buffers.snapshot_previous(&mut encoder);
                snapshot = false;
            }
            if hooks.requires_substep_submission() {
                self.queue.submit([encoder.finish()]);
                for substep in 0..config.substeps {
                    hooks.before_substep_submission(self.queue, tick, substep)?;
                    hooks.before_substep(tick, substep, config.substeps, self.queue)?;
                    let mut encoder = self.device.create_command_encoder(&Default::default());
                    self.encode_substep(&mut encoder, &plan, tick, substep, hooks);
                    self.queue.submit([encoder.finish()]);
                    hooks.after_substep_submission(self.device, self.queue, tick, substep)?;
                }
            } else {
                self.encode_step(&mut encoder, &plan, tick, hooks);
                self.queue.submit([encoder.finish()]);
            }
            Ok(())
        })?;
        if snapshot {
            let mut encoder = self.device.create_command_encoder(&Default::default());
            self.buffers.snapshot_previous(&mut encoder);
            self.queue.submit([encoder.finish()]);
        }
        hooks.publish(self.geometry(), report);
        Ok(report)
    }

    /// Authoritative CPU Jolt step + Hybrid GPU coupling on the same fixed clock.
    /// cpu_step executes physics exactly once per fixed tick; do not step the
    /// same world a second time in the host loop.
    /// The separate Stage 16 rigid proxy buffer is cleared: the same body
    /// must not contribute both the one-way SDF gradient and coupled contact.
    pub fn advance_frame_hybrid(
        &self,
        clock: &mut FrameClock,
        config: &DeformableSolverConfig,
        elapsed: f64,
        broadphase_every: u32,
        inputs: impl FnMut(FixedTick) -> (StepOptions, CapsuleSet),
        world: &mut graphon_physics::PhysicsWorld,
        generations: &std::collections::BTreeMap<u64, u64>,
        coupling: &mut crate::coupling::jolt_bridge::HybridCoupling,
        mut cpu_step: impl FnMut(FixedTick, &mut graphon_physics::PhysicsWorld) -> Result<(), String>,
    ) -> Result<FrameReport, String> {
        config.validate()?;
        coupling.validate_timestep(config)?;
        self.clear_collision_scene(&CollisionFilter::default())?;
        self.advance_frame_with_tick_sync(
            clock,
            config,
            elapsed,
            broadphase_every,
            inputs,
            coupling,
            |tick, coupling| {
                self.device
                    .poll(wgpu::PollType::Poll)
                    .map_err(|error| error.to_string())?;
                coupling.apply_ready(world, tick.index, generations)?;
                cpu_step(tick, world)?;
                coupling.sync_jolt(world, tick, generations)?;
                Ok(())
            },
        )
    }

    /// The callback uploads authoritative rigid proxies before each substep.
    /// Each upload is followed by its own submission, preserving queue ordering.
    pub fn advance_frame_with_rigid(
        &self,
        clock: &mut FrameClock,
        config: &DeformableSolverConfig,
        elapsed: f64,
        broadphase_every: u32,
        inputs: impl FnMut(FixedTick) -> Result<(StepOptions, CapsuleSet), String>,
        hooks: &mut impl SolverHooks,
        sync: impl FnMut(FixedTick, u32, f64) -> Result<PackedCollisionScene, String>,
    ) -> Result<FrameReport, String> {
        if !hooks.allows_substep_batching() || hooks.requires_substep_submission() {
            return self.advance_frame_with_rigid_immediate(
                clock,
                config,
                elapsed,
                broadphase_every,
                inputs,
                hooks,
                sync,
            );
        }
        let mut batch = SolverSubmissionBatch::new(self.device, self.queue);
        let report = self.advance_frame_with_rigid_batched(
            clock,
            config,
            elapsed,
            broadphase_every,
            inputs,
            hooks,
            sync,
            &mut batch,
        )?;
        batch.flush();
        let mut work = self.workload.get();
        work.submissions += batch.submissions;
        self.workload.set(work);
        let mut profile = self.cpu_profile.get();
        profile.encode_ms += batch.encode_ms;
        profile.submit_ms += batch.submit_ms;
        self.cpu_profile.set(profile);
        Ok(report)
    }

    /// Caller may combine independent objects in a single frame batch.
    pub fn advance_frame_with_rigid_batched(
        &self,
        clock: &mut FrameClock,
        config: &DeformableSolverConfig,
        elapsed: f64,
        broadphase_every: u32,
        inputs: impl FnMut(FixedTick) -> Result<(StepOptions, CapsuleSet), String>,
        hooks: &mut impl SolverHooks,
        sync: impl FnMut(FixedTick, u32, f64) -> Result<PackedCollisionScene, String>,
        batch: &mut SolverSubmissionBatch<'_>,
    ) -> Result<FrameReport, String> {
        self.advance_rigid_batch(
            clock,
            config,
            elapsed,
            broadphase_every,
            inputs,
            hooks,
            sync,
            None,
            None,
            None,
            batch,
        )
    }

    /// Upload the exact pose atlas once. GPU copies select a substep's
    /// authoritative records without re-packing geometry or submitting a queue.
    pub fn advance_frame_with_gpu_rigid_poses_batched(
        &self,
        clock: &mut FrameClock,
        config: &DeformableSolverConfig,
        elapsed: f64,
        broadphase_every: u32,
        inputs: impl FnMut(FixedTick) -> Result<(StepOptions, CapsuleSet), String>,
        hooks: &mut impl SolverHooks,
        frame: &PackedCollisionFrame,
        batch: &mut SolverSubmissionBatch<'_>,
    ) -> Result<FrameReport, String> {
        if !hooks.allows_substep_batching() || hooks.requires_substep_submission() {
            return Err("GPU rigid atlas requires encode-only solver hooks".into());
        }
        self.validate_rigid_pose_atlas(config, frame)?;
        self.advance_rigid_batch(
            clock,
            config,
            elapsed,
            broadphase_every,
            inputs,
            hooks,
            |_, _, _| Err("GPU rigid atlas must not request CPU substep snapshots".into()),
            Some(frame),
            None,
            None,
            batch,
        )
    }

    fn validate_rigid_pose_atlas(
        &self,
        config: &DeformableSolverConfig,
        frame: &PackedCollisionFrame,
    ) -> Result<(), String> {
        let current = &frame.current;
        let capacity = self.buffers.config;
        if current.params.count as usize != current.colliders.len()
            || current.colliders.len() > capacity.max_colliders as usize
            || current.triangles.len() > capacity.max_collision_triangles as usize
        {
            return Err("GPU rigid pose capacity exceeded".into());
        }
        if !frame.poses.is_empty() {
            let expected = current
                .colliders
                .len()
                .checked_mul(config.substeps as usize)
                .ok_or("rigid pose count overflow")?;
            if frame.poses.len() != expected
                || bytemuck::cast_slice::<_, u8>(&frame.poses[expected - current.colliders.len()..])
                    != bytemuck::cast_slice::<_, u8>(&current.colliders)
            {
                return Err(
                    "GPU rigid pose atlas has invalid substep count or final snapshot".into(),
                );
            }
            let size = (frame.poses.len() as u64)
                .checked_mul(std::mem::size_of::<GpuCollider>() as u64)
                .ok_or("rigid pose atlas overflow")?;
            if size > self.device.limits().max_buffer_size {
                return Err("rigid pose atlas exceeds device buffer limit".into());
            }
        }
        Ok(())
    }

    /// Animation and rigid inputs are ordered GPU buffer copies in the same
    /// frame batch. Preserve reset, fixed-tick interpolation and zero-tick
    /// visual target publication without a per-object queue submission.
    pub fn advance_animated_frame_with_gpu_rigid_poses_batched<H: SolverHooks>(
        &self,
        clock: &mut FrameClock,
        config: &DeformableSolverConfig,
        elapsed: f64,
        broadphase_every: u32,
        animation: &crate::animation::AnimationFrame,
        cursor: &mut crate::animation::AnimationCursor,
        reset_pose: Option<&crate::preprocess::PreparedMesh>,
        rest_directors: &[[f32; 4]],
        mut options: impl FnMut(FixedTick) -> StepOptions,
        hooks: &mut H,
        frame: &PackedCollisionFrame,
        batch: &mut SolverSubmissionBatch<'_>,
    ) -> Result<FrameReport, String> {
        if !elapsed.is_finite() || elapsed < 0.0 || config.backend != DeformableBackend::Gpu {
            return Err("invalid animated GPU frame".into());
        }
        if !hooks.allows_substep_batching() || hooks.requires_substep_submission() {
            return Err("animated GPU rigid atlas requires encode-only solver hooks".into());
        }
        self.validate_rigid_pose_atlas(config, frame)?;
        if cursor
            .epoch
            .is_some_and(|epoch| epoch != animation.reset_epoch)
        {
            let pose = reset_pose.ok_or("animation epoch changed: reset pose required")?;
            self.buffers
                .write_animation_reset(pose, |buffer, offset, bytes| {
                    batch.write_buffer(buffer, offset, bytes)
                })?;
        } else if cursor.epoch.is_none() {
            if let Some(pose) = reset_pose {
                self.buffers
                    .write_animation_reset(pose, |buffer, offset, bytes| {
                        batch.write_buffer(buffer, offset, bytes)
                    })?;
            }
        }
        self.buffers.write_animation_sample(
            &animation.current,
            rest_directors,
            |buffer, offset, bytes| batch.write_buffer(buffer, offset, bytes),
        )?;
        cursor.epoch = Some(animation.reset_epoch);
        let report = self.advance_rigid_batch(
            clock,
            config,
            elapsed,
            broadphase_every,
            |tick| Ok((options(tick), CapsuleSet::default())),
            hooks,
            |_, _, _| Err("GPU rigid atlas must not request CPU substep snapshots".into()),
            Some(frame),
            Some((animation, rest_directors)),
            None,
            batch,
        )?;
        if report.steps != 0 {
            self.buffers.write_animation_sample(
                &animation.current,
                rest_directors,
                |buffer, offset, bytes| batch.write_buffer(buffer, offset, bytes),
            )?;
        }
        Ok(report)
    }
    fn advance_rigid_batch(
        &self,
        clock: &mut FrameClock,
        config: &DeformableSolverConfig,
        elapsed: f64,
        broadphase_every: u32,
        mut inputs: impl FnMut(FixedTick) -> Result<(StepOptions, CapsuleSet), String>,
        hooks: &mut impl SolverHooks,
        mut sync: impl FnMut(FixedTick, u32, f64) -> Result<PackedCollisionScene, String>,
        gpu_poses: Option<&PackedCollisionFrame>,
        animation: Option<(&crate::animation::AnimationFrame, &[[f32; 4]])>,
        resident: Option<&crate::gpu::resident_cloth::GpuResidentCloth>,
        batch: &mut SolverSubmissionBatch<'_>,
    ) -> Result<FrameReport, String> {
        if !hooks.allows_substep_batching() || hooks.requires_substep_submission() {
            if resident.is_some() {
                return Err("resident cloth requires encode-only solver hooks".into());
            }
            batch.flush();
            return self.advance_frame_with_rigid_immediate(
                clock,
                config,
                elapsed,
                broadphase_every,
                inputs,
                hooks,
                sync,
            );
        }
        if config.backend != DeformableBackend::Gpu {
            return Err("GPU solver requires GPU backend".into());
        }
        let counts = resident.map_or_else(
            || self.buffers.topology_counts(),
            |owner| owner.capacity_counts(),
        );
        let capacity = self.buffers.config;
        let limit = self.device.limits().max_compute_workgroups_per_dimension;
        let pose_atlas = if let Some(frame) = gpu_poses.filter(|f| !f.poses.is_empty()) {
            let size = bytemuck::cast_slice::<_, u8>(&frame.poses).len() as u64;
            let mut cache = self
                .collider_pose
                .lock()
                .map_err(|_| "rigid pose atlas cache poisoned")?;
            if cache.as_ref().is_none_or(|b| b.size() < size) {
                *cache = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("persistent GPU rigid substep pose atlas"),
                    size,
                    usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            cache.clone()
        } else {
            None
        };
        let mut first_tick = true;
        let mut snapshot = true;
        let end = clock.elapsed_time() + elapsed;
        let report = clock.advance(config, elapsed, |tick| {
            let (mut options, mut capsules) = inputs(tick)?;
            let sample = animation
                .map(|(frame, _)| frame.sample(frame.alpha_at(tick.start_time() + tick.dt, end)));
            if let Some(sample) = sample.as_ref() {
                (options, capsules) = sample.step_inputs(options);
            }
            if capsules.count > LEGACY_CAPSULE_SET_CAPACITY as u32 {
                return Err("legacy CapsuleSet exceeds its 32-entry compatibility ABI".into());
            }
            options.dt = tick.dt;
            options.substeps = config.substeps;
            options.num_capsules = capsules.count;
            let plan = StepPlan::new_with_contacts(
                counts,
                *config,
                capacity.hash_size,
                options.enable_vt,
                options.enable_ee,
                broadphase_every,
                limit,
            )?;
            let (mut sim, dat) = options.pack(StepMeshCounts {
                verts: counts.vertices,
                faces: counts.faces,
                hinges: counts.hinges,
                edges: counts.edges,
            })?;
            sim.max_vt_pairs = capacity.max_vt_pairs;
            sim.ee_params[0] = capacity.max_ee_pairs;
            sim.hash_table_mask = capacity.hash_size - 1;
            // Validate every snapshot before committing any portion of this tick.
            let mut scenes = Vec::new();
            if gpu_poses.is_none() {
                scenes.reserve(config.substeps as usize);
                for substep in 0..config.substeps {
                    let time = tick.start_time()
                        + tick.dt * f64::from(substep + 1) / f64::from(config.substeps);
                    let scene = sync(tick, substep, time)?;
                    if scene.params.count as usize != scene.colliders.len()
                        || scene.colliders.len() > capacity.max_colliders as usize
                        || scene.triangles.len() > capacity.max_collision_triangles as usize
                    {
                        return Err(
                            "rigid proxy capacity exceeded; fixed tick not submitted".into()
                        );
                    }
                    scenes.push(scene);
                }
            }
            if let (Some(sample), Some((_, rest_directors))) = (sample.as_ref(), animation) {
                if let Some(owner) = resident {
                    owner.animation.upload(sample, |buffer, offset, bytes| {
                        batch.write_buffer(buffer, offset, bytes)
                    })?;
                    owner.animation.encode(batch.encoder());
                } else {
                    self.buffers.write_animation_sample(
                        sample,
                        rest_directors,
                        |buffer, offset, bytes| batch.write_buffer(buffer, offset, bytes),
                    )?;
                }
            }
            self.buffers
                .write_uniforms(&sim, &dat, &capsules, |buffer, offset, bytes| {
                    batch.write_buffer(buffer, offset, bytes);
                })?;
            if first_tick {
                if let Some(frame) = gpu_poses {
                    self.buffers.write_collision_scene(
                        &frame.current,
                        |buffer, offset, bytes| {
                            batch.write_buffer(buffer, offset, bytes);
                        },
                    )?;
                    if let Some(atlas) = pose_atlas.as_ref() {
                        batch.write_buffer(atlas, 0, bytemuck::cast_slice(&frame.poses));
                    }
                }
                if self.buffers.damage_enabled() && !self.buffers.streaming_damage() {
                    batch.write_buffer(
                        self.buffers.get("damage_events"),
                        0,
                        bytemuck::cast_slice(&[0u32; 4]),
                    );
                }
                first_tick = false;
            }
            if snapshot {
                if let Some(owner) = resident {
                    owner.snapshot_previous(batch.encoder(), self.buffers);
                } else {
                    self.buffers.snapshot_previous(batch.encoder());
                }
                snapshot = false;
            }
            // Stationary atlas: no writes or copies are needed between substeps.
            // Retain original substep timestamp coverage on adapters supporting
            // in-pass queries; otherwise keep separate profiled compute passes.
            if resident.is_none()
                && gpu_poses.is_some()
                && pose_atlas.is_none()
                && config.substeps > 1
                && (self.profile_queries.is_none()
                    || self
                        .device
                        .features()
                        .contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES))
            {
                let mut profile = self.cpu_profile.get();
                let start = Instant::now();
                let mut pass = batch
                    .encoder()
                    .begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("deformable shared fixed-tick compute pass"),
                        ..Default::default()
                    });
                profile.encode_ms += elapsed_ms(start);
                for substep in 0..config.substeps {
                    let start = Instant::now();
                    hooks.before_substep_submission(self.queue, tick, substep)?;
                    hooks.before_substep(tick, substep, config.substeps, self.queue)?;
                    profile.hooks_ms += elapsed_ms(start);
                    let start = Instant::now();
                    let writes = self.timestamp_writes();
                    if let Some(writes) = writes.as_ref() {
                        pass.write_timestamp(
                            writes.query_set,
                            writes.beginning_of_pass_write_index.expect("begin query"),
                        );
                    }
                    self.encode_substep_commands(&mut pass, &plan, tick, substep, hooks);
                    if let Some(writes) = writes.as_ref() {
                        pass.write_timestamp(
                            writes.query_set,
                            writes.end_of_pass_write_index.expect("end query"),
                        );
                    }
                    profile.encode_ms += elapsed_ms(start);
                }
                let start = Instant::now();
                drop(pass);
                profile.encode_ms += elapsed_ms(start);
                self.cpu_profile.set(profile);
                return Ok(());
            }
            for substep in 0..config.substeps as usize {
                let mut profile = self.cpu_profile.get();
                let start = Instant::now();
                if let Some(frame) = gpu_poses {
                    if let Some(atlas) = pose_atlas.as_ref() {
                        let stride = frame.current.colliders.len() as u64
                            * std::mem::size_of::<GpuCollider>() as u64;
                        batch.encoder().copy_buffer_to_buffer(
                            atlas,
                            stride * substep as u64,
                            self.buffers.get("scene_colliders"),
                            0,
                            stride,
                        );
                    }
                } else {
                    let scene = &scenes[substep];
                    let changed = substep == 0 || {
                        let previous = &scenes[substep - 1];
                        previous.params != scene.params
                            || bytemuck::cast_slice::<_, u8>(&previous.colliders)
                                != bytemuck::cast_slice::<_, u8>(&scene.colliders)
                            || bytemuck::cast_slice::<_, u8>(&previous.triangles)
                                != bytemuck::cast_slice::<_, u8>(&scene.triangles)
                    };
                    if changed {
                        self.buffers
                            .write_collision_scene(scene, |buffer, offset, bytes| {
                                batch.write_buffer(buffer, offset, bytes);
                            })?;
                    }
                }
                profile.collider_ms += elapsed_ms(start);
                let start = Instant::now();
                hooks.before_substep_submission(self.queue, tick, substep as u32)?;
                hooks.before_substep(tick, substep as u32, config.substeps, self.queue)?;
                profile.hooks_ms += elapsed_ms(start);
                let start = Instant::now();
                if let Some(owner) = resident {
                    owner.patch_counts(batch.encoder(), self.buffers);
                }
                self.encode_substep(batch.encoder(), &plan, tick, substep as u32, hooks);
                if let Some(owner) = resident {
                    owner.encode_damage(batch.encoder());
                }
                profile.encode_ms += elapsed_ms(start);
                self.cpu_profile.set(profile);
            }
            Ok(())
        });
        if report.is_err() && pose_atlas.is_some() {
            self.buffers.invalidate_collision_upload_cache();
        }
        let report = report?;
        if snapshot {
            if let Some(owner) = resident {
                owner.snapshot_previous(batch.encoder(), self.buffers);
            } else {
                self.buffers.snapshot_previous(batch.encoder());
            }
        }
        // Opt-in hooks are encode-only; publish is a CPU notification.
        if resident.is_none() {
            hooks.publish(self.geometry(), report);
        }
        Ok(report)
    }
    fn advance_frame_with_rigid_immediate(
        &self,
        clock: &mut FrameClock,
        config: &DeformableSolverConfig,
        elapsed: f64,
        broadphase_every: u32,
        mut inputs: impl FnMut(FixedTick) -> Result<(StepOptions, CapsuleSet), String>,
        hooks: &mut impl SolverHooks,
        mut sync: impl FnMut(FixedTick, u32, f64) -> Result<PackedCollisionScene, String>,
    ) -> Result<FrameReport, String> {
        if config.backend != DeformableBackend::Gpu {
            return Err("GPU solver requires GPU backend".into());
        }
        // Events accumulate across all fixed ticks/substeps produced by this
        // render-frame call and are consumed explicitly by collect_damage_readback.
        // A zero-tick frame must not erase unread damage from a previous tick.
        let counts = self.buffers.topology_counts();
        let capacity = self.buffers.config;
        let limit = self.device.limits().max_compute_workgroups_per_dimension;
        let mut snapshot = true;
        let mut damage_events_cleared = false;
        let report = clock.advance(config, elapsed, |tick| {
            let (mut options, capsules) = inputs(tick)?;
            if capsules.count > LEGACY_CAPSULE_SET_CAPACITY as u32 {
                return Err("legacy CapsuleSet exceeds its 32-entry compatibility ABI".into());
            }
            options.dt = tick.dt;
            options.substeps = config.substeps;
            options.num_capsules = capsules.count;
            let plan = StepPlan::new_with_contacts(
                counts,
                *config,
                capacity.hash_size,
                options.enable_vt,
                options.enable_ee,
                broadphase_every,
                limit,
            )?;
            let (mut sim, dat) = options.pack(StepMeshCounts {
                verts: counts.vertices,
                faces: counts.faces,
                hinges: counts.hinges,
                edges: counts.edges,
            })?;
            sim.max_vt_pairs = capacity.max_vt_pairs;
            sim.ee_params[0] = capacity.max_ee_pairs;
            sim.hash_table_mask = capacity.hash_size - 1;
            let mut scenes = Vec::with_capacity(config.substeps as usize);
            for substep in 0..config.substeps {
                let sample_time = tick.start_time()
                    + tick.dt * f64::from(substep + 1) / f64::from(config.substeps);
                let scene = sync(tick, substep, sample_time)?;
                if scene.params.count as usize != scene.colliders.len()
                    || scene.colliders.len() > capacity.max_colliders as usize
                    || scene.triangles.len() > capacity.max_collision_triangles as usize
                {
                    return Err("rigid proxy capacity exceeded; fixed tick not submitted".into());
                }
                scenes.push(scene);
            }
            self.buffers
                .update_uniforms(self.queue, &sim, &dat, &capsules)?;
            if !damage_events_cleared {
                self.buffers.reset_damage_events_for_frame(self.queue);
                damage_events_cleared = true;
            }
            let mut encoder = self.device.create_command_encoder(&Default::default());
            if snapshot {
                self.buffers.snapshot_previous(&mut encoder);
                snapshot = false;
            }
            // Submit the previous-frame snapshot before per-substep proxy uploads.
            self.queue.submit([encoder.finish()]);
            let mut work = self.workload.get();
            work.submissions += 1;
            self.workload.set(work);
            for (substep, scene) in scenes.iter().enumerate() {
                let mut profile = self.cpu_profile.get();
                let start = Instant::now();
                self.update_collision_scene(scene)?;
                profile.collider_ms += elapsed_ms(start);
                let start = Instant::now();
                hooks.before_substep_submission(self.queue, tick, substep as u32)?;
                hooks.before_substep(tick, substep as u32, config.substeps, self.queue)?;
                profile.hooks_ms += elapsed_ms(start);
                let start = Instant::now();
                let mut encoder = self.device.create_command_encoder(&Default::default());
                self.encode_substep(&mut encoder, &plan, tick, substep as u32, hooks);
                let command = encoder.finish();
                profile.encode_ms += elapsed_ms(start);
                let start = Instant::now();
                self.queue.submit([command]);
                let mut work = self.workload.get();
                work.submissions += 1;
                self.workload.set(work);
                profile.submit_ms += elapsed_ms(start);
                let start = Instant::now();
                hooks.after_substep_submission(self.device, self.queue, tick, substep as u32)?;
                profile.hooks_ms += elapsed_ms(start);
                self.cpu_profile.set(profile);
            }
            Ok(())
        })?;
        if snapshot {
            let mut encoder = self.device.create_command_encoder(&Default::default());
            self.buffers.snapshot_previous(&mut encoder);
            self.queue.submit([encoder.finish()]);
            let mut work = self.workload.get();
            work.submissions += 1;
            self.workload.set(work);
        }
        hooks.publish(self.geometry(), report);
        Ok(report)
    }
}

/// Native physical solver with GPU-owned cloth topology and neural hierarchy.
/// Unlike the legacy scheduler API, this does not publish CPU vertex counts or
/// expose a CPU damage snapshot. The application must consume GPU counts and
/// indices rather than infer active counts from allocation sizes.
pub struct GpuResidentClothScheduler<'a> {
    solver: GpuSolverScheduler<'a>,
    resident: &'a crate::gpu::resident_cloth::GpuResidentCloth,
}

impl<'a> GpuResidentClothScheduler<'a> {
    pub async fn new(
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
        pipelines: &'a ComputePipelines,
        buffers: &'a SimulationBuffers,
        weights: Arc<GpuWeights>,
        resident: &'a crate::gpu::resident_cloth::GpuResidentCloth,
    ) -> Result<Self, String> {
        if !resident.matches(buffers) {
            return Err("GPU resident cloth owner does not match native buffers".into());
        }
        let cycle = MultigridCycle::new_gpu_rebuilt(
            device,
            pipelines,
            buffers,
            weights,
            resident.publication(),
        )
        .await?;
        let solver =
            GpuSolverScheduler::new_with_cycle(device, queue, pipelines, buffers, cycle).await?;
        Ok(Self { solver, resident })
    }

    /// Primitive collision storage can be refreshed without topology readback.
    /// Inter-object and animated hooks with CPU topology assumptions are not
    /// accepted by this entry point.
    pub fn update_collision_scene(&self, scene: &PackedCollisionScene) -> Result<(), String> {
        self.solver.update_collision_scene(scene)
    }

    /// Run real fixed ticks and native prediction, contact, elastic, neural,
    /// DAT, plasticity and fracture kernels. Topology changes are committed
    /// between substeps in command order, even within the same submission.
    pub fn advance_frame(
        &self,
        clock: &mut FrameClock,
        config: &DeformableSolverConfig,
        elapsed: f64,
        broadphase_every: u32,
        mut inputs: impl FnMut(FixedTick) -> (StepOptions, CapsuleSet),
    ) -> Result<FrameReport, String> {
        if config.backend != DeformableBackend::Gpu {
            return Err("GPU resident cloth requires GPU backend".into());
        }
        let s = &self.solver;
        let counts = self.resident.capacity_counts();
        let capacity = s.buffers.config;
        let limit = s.device.limits().max_compute_workgroups_per_dimension;
        let mut snapshot = true;
        let report = clock.advance(config, elapsed, |tick| {
            let (mut options, capsules) = inputs(tick);
            if capsules.count > LEGACY_CAPSULE_SET_CAPACITY as u32 {
                return Err("legacy CapsuleSet exceeds its 32-entry compatibility ABI".into());
            }
            options.dt = tick.dt;
            options.substeps = config.substeps;
            options.num_capsules = capsules.count;
            let plan = StepPlan::new_with_contacts(
                counts,
                *config,
                capacity.hash_size,
                options.enable_vt,
                options.enable_ee,
                broadphase_every,
                limit,
            )?;
            let (mut sim, dat) = options.pack(StepMeshCounts {
                verts: counts.vertices,
                faces: counts.faces,
                hinges: counts.hinges,
                edges: counts.edges,
            })?;
            sim.max_vt_pairs = capacity.max_vt_pairs;
            sim.ee_params[0] = capacity.max_ee_pairs;
            sim.hash_table_mask = capacity.hash_size - 1;
            s.buffers.update_uniforms(s.queue, &sim, &dat, &capsules)?;
            let mut enc = s.device.create_command_encoder(&Default::default());
            if snapshot {
                self.resident.snapshot_previous(&mut enc, s.buffers);
                snapshot = false;
            }
            for substep in 0..config.substeps {
                self.resident.patch_counts(&mut enc, s.buffers);
                s.encode_substep(&mut enc, &plan, tick, substep, &mut ());
                self.resident.encode_damage(&mut enc);
            }
            s.queue.submit([enc.finish()]);
            let mut work = s.workload.get();
            work.submissions += 1;
            s.workload.set(work);
            Ok(())
        })?;
        if snapshot {
            let mut enc = s.device.create_command_encoder(&Default::default());
            self.resident.snapshot_previous(&mut enc, s.buffers);
            s.queue.submit([enc.finish()]);
        }
        Ok(report)
    }

    /// Native resident path sharing the existing rigid atlas and frame batch.
    /// Animation samples retain original material vertex count, while the
    /// active physical target expansion uses the committed device lineage.
    /// A reset epoch must recreate the resident owner (Play already rebuilds
    /// instances on epoch changes); resetting only original vertices would
    /// leave split topology and optimizer state inconsistent.
    pub fn advance_batched(
        &self,
        clock: &mut FrameClock,
        config: &DeformableSolverConfig,
        elapsed: f64,
        broadphase_every: u32,
        options: StepOptions,
        animation: Option<(
            &crate::animation::AnimationFrame,
            &mut crate::animation::AnimationCursor,
        )>,
        hooks: &mut impl SolverHooks,
        frame: &PackedCollisionFrame,
        batch: &mut SolverSubmissionBatch<'_>,
    ) -> Result<FrameReport, String> {
        self.solver.advance_resident_batched(
            self.resident,
            clock,
            config,
            elapsed,
            broadphase_every,
            options,
            animation,
            hooks,
            frame,
            batch,
        )
    }
    pub fn current_positions(&self) -> &wgpu::Buffer {
        self.solver.buffers.get("pos_curr")
    }
    pub fn previous_positions(&self) -> &wgpu::Buffer {
        self.solver.buffers.get("pos_prev")
    }
    pub fn topology(&self) -> &crate::gpu::resident_cloth::GpuResidentCloth {
        self.resident
    }
}

#[cfg(test)]
mod conformance;
