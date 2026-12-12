//! Addressable, bounded spatial candidates. Only the render owner touches GPU objects.

use graphon_simulation::{PersistentEntityId, SimulationEpoch, SimulationTick};
use std::collections::BTreeSet;
use std::sync::mpsc::{self, Receiver, TryRecvError};

const HEADER_WORDS: usize = 24;
const ENTITY_WORDS: usize = 12;
const ROW_WORDS: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CandidateStamp {
    pub epoch: SimulationEpoch,
    pub tick: SimulationTick,
    pub revision: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CandidateEntity {
    pub id: PersistentEntityId,
    pub generation: u64,
    pub position: [f32; 3],
    /// Bounding sphere radius; must not exceed half the grid cell size.
    pub radius: f32,
}

#[derive(Clone, Debug)]
pub struct CandidateBatch {
    pub stamp: CandidateStamp,
    pub eye: [f32; 3],
    pub distances: [f32; 3],
    pub cell_size: f32,
    /// Maximum search distance, inclusive; must not exceed cell_size.
    pub neighbor_radius: f32,
    pub entities: Vec<CandidateEntity>,
}

#[derive(Clone, Copy, Debug)]
pub struct CandidateLimits {
    pub max_entities: u32,
    pub neighbors_per_entity: u32,
    pub hash_buckets: u32,
    /// Logical tick deadline. A missed deadline returns reference output and retires the map.
    pub deadline_ticks: u64,
}

impl Default for CandidateLimits {
    fn default() -> Self {
        Self {
            max_entities: 4096,
            neighbors_per_entity: 64,
            hash_buckets: 4096,
            deadline_ticks: 2,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CandidateError {
    InvalidLimits,
    InvalidInput,
    Capacity,
    Busy,
    Stale,
    InvalidReadback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CandidateExecution {
    CpuReference,
    /// Ordinary compute dispatch on the supplied queue, not a dedicated async queue.
    GpuCompute,
    CpuDeadline,
    CpuMapFailure,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CandidateRow {
    pub id: PersistentEntityId,
    pub generation: u64,
    pub band: u32,
    pub cell: [i32; 3],
    pub hash: u32,
    /// Batch-local indices, sorted ascending. Resolve through the matching result rows.
    pub neighbors: Vec<u32>,
    pub broadphase: Vec<u32>,
    /// Neither list is authoritative when true. Recheck with complete_neighbors().
    pub overflow: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CandidateResult {
    pub stamp: CandidateStamp,
    pub execution: CandidateExecution,
    pub rows: Vec<CandidateRow>,
}

impl CandidateResult {
    /// The owner must supply its current revision and identities before using indices.
    /// Moving an entity or changing query settings must advance the batch revision.
    pub fn is_current(&self, stamp: CandidateStamp, entities: &[CandidateEntity]) -> bool {
        self.stamp == stamp
            && self.rows.len() == entities.len()
            && self
                .rows
                .iter()
                .zip(entities)
                .all(|(r, e)| r.id == e.id && r.generation == e.generation)
    }
}

fn distance_squared(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[0] * d[0] + d[1] * d[1]) + d[2] * d[2]
}

fn cell(position: [f32; 3], size: f32) -> [i32; 3] {
    position.map(|x| (x / size).floor() as i32)
}

fn hash(cell: [i32; 3], buckets: u32) -> u32 {
    ((cell[0] as u32).wrapping_mul(73856093)
        ^ (cell[1] as u32).wrapping_mul(19349663)
        ^ (cell[2] as u32).wrapping_mul(83492791))
        % buckets
}

impl CandidateBatch {
    fn validate(&self, limits: CandidateLimits) -> Result<(), CandidateError> {
        if limits.max_entities == 0 || limits.neighbors_per_entity == 0 || limits.hash_buckets == 0
        {
            return Err(CandidateError::InvalidLimits);
        }
        if self.entities.len() > limits.max_entities as usize {
            return Err(CandidateError::Capacity);
        }
        // Keep all f32 arithmetic finite, and cell conversion away from i32 bounds.
        // Extremely large worlds must rebase before dispatch rather than silently alias cells.
        if !self.cell_size.is_finite()
            || !(1e-10..=1e10).contains(&self.cell_size)
            || !self.neighbor_radius.is_finite()
            || self.neighbor_radius < 0.
            || self.neighbor_radius > self.cell_size
            || self.eye.iter().any(|x| !x.is_finite() || x.abs() > 1e15)
            || self
                .distances
                .iter()
                .any(|x| !x.is_finite() || *x < 0. || *x > 1e15)
            || self.distances.windows(2).any(|p| p[0] > p[1])
        {
            return Err(CandidateError::InvalidInput);
        }
        let mut identities = BTreeSet::new();
        for entity in &self.entities {
            if !identities.insert(entity.id)
                || !entity.radius.is_finite()
                || entity.radius < 0.
                || entity.radius > self.cell_size * 0.5
                || entity.position.iter().any(|x| {
                    !x.is_finite() || x.abs() > 1e15 || (x / self.cell_size).abs() > 1_000_000.
                })
            {
                return Err(CandidateError::InvalidInput);
            }
        }
        Ok(())
    }

    /// Bounded CPU oracle. Overflow is explicit and must trigger a complete per-entity recheck.
    pub fn cpu(&self, limits: CandidateLimits) -> Result<CandidateResult, CandidateError> {
        self.validate(limits)?;
        let thresholds = self.distances.map(|d| d * d);
        let mut rows = Vec::with_capacity(self.entities.len());
        for (i, entity) in self.entities.iter().enumerate() {
            let mut lists = self.neighbors_unchecked(i);
            let overflow = lists.neighbors.len() > limits.neighbors_per_entity as usize
                || lists.broadphase.len() > limits.neighbors_per_entity as usize;
            lists
                .neighbors
                .truncate(limits.neighbors_per_entity as usize);
            lists
                .broadphase
                .truncate(limits.neighbors_per_entity as usize);
            let cell = cell(entity.position, self.cell_size);
            let d = distance_squared(entity.position, self.eye);
            rows.push(CandidateRow {
                id: entity.id,
                generation: entity.generation,
                band: thresholds.iter().position(|t| d <= *t).unwrap_or(3) as u32,
                cell,
                hash: hash(cell, limits.hash_buckets),
                neighbors: lists.neighbors,
                broadphase: lists.broadphase,
                overflow,
            });
        }
        Ok(CandidateResult {
            stamp: self.stamp,
            execution: CandidateExecution::CpuReference,
            rows,
        })
    }

    /// Complete conservative fallback for an overflowing row. At most entities.len()-1 indices.
    /// Call on the same validated snapshot; consumers still perform LOS/nav/physics narrowphase.
    pub fn complete_neighbors(
        &self,
        index: usize,
    ) -> Result<CompleteCandidateNeighbors, CandidateError> {
        self.validate(CandidateLimits {
            max_entities: u32::MAX,
            ..Default::default()
        })?;
        if index >= self.entities.len() {
            return Err(CandidateError::InvalidInput);
        }
        Ok(self.neighbors_unchecked(index))
    }

    fn neighbors_unchecked(&self, index: usize) -> CompleteCandidateNeighbors {
        let entity = &self.entities[index];
        let mut result = CompleteCandidateNeighbors {
            neighbors: Vec::new(),
            broadphase: Vec::new(),
        };
        for (j, other) in self.entities.iter().enumerate() {
            if j == index {
                continue;
            }
            let d = distance_squared(entity.position, other.position);
            if d <= self.neighbor_radius * self.neighbor_radius {
                result.neighbors.push(j as u32);
            }
            let radius = entity.radius + other.radius;
            if d <= radius * radius {
                result.broadphase.push(j as u32);
            }
        }
        result
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompleteCandidateNeighbors {
    pub neighbors: Vec<u32>,
    pub broadphase: Vec<u32>,
}

/// A rejected batch remains owned by the caller for immediate CPU fallback.
#[derive(Debug)]
pub struct RejectedCandidateBatch {
    pub reason: CandidateError,
    pub batch: CandidateBatch,
}

struct PendingCandidates {
    batch: CandidateBatch,
    mapped: Receiver<Result<(), wgpu::BufferAsyncError>>,
    completed: Receiver<()>,
    retired: bool,
}

/// One reusable GPU slot, no hidden backlog. Create/use/drop on the render owner.
/// GPU work uses the ordinary supplied queue. Host ticks must never await this object.
pub struct CandidateGpuExecutor {
    limits: CandidateLimits,
    pipelines: [wgpu::ComputePipeline; 3],
    group: wgpu::BindGroup,
    input: wgpu::Buffer,
    output: wgpu::Buffer,
    readback: wgpu::Buffer,
    upload: Vec<u8>,
    pending: Option<PendingCandidates>,
}

impl CandidateGpuExecutor {
    pub fn new(device: &wgpu::Device, limits: CandidateLimits) -> Result<Self, CandidateError> {
        let sizes = buffer_sizes(limits)?;
        let device_limits = device.limits();
        if sizes.iter().any(|s| {
            *s > device_limits.max_buffer_size || *s > device_limits.max_storage_buffer_binding_size
        }) || limits.max_entities.div_ceil(64)
            > device_limits.max_compute_workgroups_per_dimension
            || limits.hash_buckets.div_ceil(64) > device_limits.max_compute_workgroups_per_dimension
        {
            return Err(CandidateError::Capacity);
        }
        let buffer = |label, size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let input = buffer(
            "Simulation candidates input",
            sizes[0],
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let buckets = buffer(
            "Simulation candidate hash buckets",
            sizes[1],
            wgpu::BufferUsages::STORAGE,
        );
        let links = buffer(
            "Simulation candidate hash links",
            sizes[2],
            wgpu::BufferUsages::STORAGE,
        );
        let output = buffer(
            "Simulation candidate output",
            sizes[3],
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        );
        let readback = buffer(
            "Simulation candidate readback",
            sizes[3],
            wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        );
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Simulation candidates"),
            entries: &std::array::from_fn::<_, 4, _>(|i| wgpu::BindGroupLayoutEntry {
                binding: i as u32,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: i == 0 },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Simulation candidates"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Simulation candidates"),
            source: wgpu::ShaderSource::Wgsl(include_str!("candidates.wgsl").into()),
        });
        let pipelines = ["clear", "build", "query"].map(|entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Simulation candidates"),
            layout: &layout,
            entries: &std::array::from_fn::<_, 4, _>(|i| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: [&input, &buckets, &links, &output][i].as_entire_binding(),
            }),
        });
        Ok(Self {
            limits,
            pipelines,
            group,
            input,
            output,
            readback,
            upload: Vec::with_capacity(sizes[0] as usize),
            pending: None,
        })
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn limits(&self) -> CandidateLimits {
        self.limits
    }

    /// None means queued; Some is the immediate empty CPU result. Busy/capacity returns the batch.
    pub fn try_submit(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        batch: CandidateBatch,
    ) -> Result<Option<CandidateResult>, RejectedCandidateBatch> {
        let error = if self.busy() {
            Some(CandidateError::Busy)
        } else {
            batch.validate(self.limits).err()
        };
        if let Some(reason) = error {
            return Err(RejectedCandidateBatch { reason, batch });
        }
        if batch.entities.is_empty() {
            return Ok(Some(batch.cpu(self.limits).expect("validated")));
        }
        self.pack(&batch);
        queue.write_buffer(&self.input, 0, &self.upload);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Simulation candidates"),
        });
        for (i, pipeline) in self.pipelines.iter().enumerate() {
            let count = if i == 0 {
                self.limits.hash_buckets
            } else {
                batch.entities.len() as u32
            };
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &self.group, &[]);
            pass.dispatch_workgroups(count.div_ceil(64), 1, 1);
        }
        let size = batch.entities.len() as u64 * row_words(self.limits) as u64 * 4;
        encoder.copy_buffer_to_buffer(&self.output, 0, &self.readback, 0, size);
        queue.submit([encoder.finish()]);
        let (sender, mapped) = mpsc::channel();
        self.readback
            .slice(0..size)
            .map_async(wgpu::MapMode::Read, move |r| {
                let _ = sender.send(r);
            });
        let (sender, completed) = mpsc::channel();
        queue.on_submitted_work_done(move || {
            let _ = sender.send(());
        });
        self.pending = Some(PendingCandidates {
            batch,
            mapped,
            completed,
            retired: false,
        });
        Ok(None)
    }

    /// Call after the render owner's device.poll(Poll). Never waits for map completion.
    /// Exact stamp mismatch discards the old result; the owner recomputes from its current snapshot.
    pub fn poll(
        &mut self,
        expected: CandidateStamp,
        now: SimulationTick,
    ) -> Option<Result<CandidateResult, CandidateError>> {
        self.reclaim_retired();
        let pending = self.pending.as_ref()?;
        if pending.retired {
            return None;
        }
        if pending.batch.stamp != expected {
            self.cancel();
            return Some(Err(CandidateError::Stale));
        }
        let deadline =
            now.get().saturating_sub(pending.batch.stamp.tick.get()) >= self.limits.deadline_ticks;
        let mapped = pending.mapped.try_recv();
        if matches!(mapped, Err(TryRecvError::Empty)) && !deadline {
            return None;
        }
        let mut pending = self.pending.take().expect("pending slot");
        let mut result = match mapped {
            Ok(Ok(())) => self.decode(&pending.batch),
            Err(TryRecvError::Empty) => {
                let mut result = pending.batch.cpu(self.limits);
                if let Ok(result) = &mut result {
                    result.execution = CandidateExecution::CpuDeadline;
                }
                result
            }
            _ => Err(CandidateError::InvalidReadback),
        };
        // A failed map is already unmapped. Unmapping it again is a wgpu validation error.
        if matches!(mapped, Ok(Ok(())) | Err(TryRecvError::Empty)) {
            self.readback.unmap();
        }
        if result.is_err() {
            result = pending.batch.cpu(self.limits);
            if let Ok(result) = &mut result {
                result.execution = CandidateExecution::CpuMapFailure;
            }
        }
        // A cancelled/failed map is not a GPU fence. Keep backpressure until the
        // queue confirms completion, otherwise repeated deadlines can grow GPU work unbounded.
        if !matches!(mapped, Ok(Ok(()))) {
            pending.retired = true;
            self.pending = Some(pending);
        }
        Some(result)
    }

    /// Cancels delivery and retires the map. Submitted compute remains ordered on the GPU queue.
    pub fn cancel(&mut self) {
        if let Some(pending) = self.pending.as_mut().filter(|p| !p.retired) {
            if matches!(
                pending.mapped.try_recv(),
                Ok(Ok(())) | Err(TryRecvError::Empty)
            ) {
                self.readback.unmap();
            }
            pending.retired = true;
        }
    }

    fn reclaim_retired(&mut self) {
        if self.pending.as_ref().is_some_and(|p| {
            p.retired && !matches!(p.completed.try_recv(), Err(TryRecvError::Empty))
        }) {
            self.pending = None;
        }
    }

    fn pack(&mut self, batch: &CandidateBatch) {
        self.upload.clear();
        let mut words = [0u32; HEADER_WORDS];
        words[0] = batch.entities.len() as u32;
        words[1] = self.limits.hash_buckets;
        words[2] = batch.cell_size.to_bits();
        words[3] = self.limits.neighbors_per_entity;
        words[4..7].copy_from_slice(&batch.eye.map(f32::to_bits));
        words[7..10].copy_from_slice(&batch.distances.map(|d| (d * d).to_bits()));
        words[10] = (batch.neighbor_radius * batch.neighbor_radius).to_bits();
        // Full envelope is uploaded too. Mapping is tied to this immutable owned batch.
        for (i, value) in [
            batch.stamp.epoch.get(),
            batch.stamp.tick.get(),
            batch.stamp.revision,
        ]
        .into_iter()
        .enumerate()
        {
            words[12 + i * 2] = value as u32;
            words[13 + i * 2] = (value >> 32) as u32;
        }
        for word in words {
            self.upload.extend_from_slice(&word.to_le_bytes());
        }
        for entity in &batch.entities {
            let words = [
                entity.id.get() as u32,
                (entity.id.get() >> 32) as u32,
                entity.generation as u32,
                (entity.generation >> 32) as u32,
                entity.position[0].to_bits(),
                entity.position[1].to_bits(),
                entity.position[2].to_bits(),
                entity.radius.to_bits(),
                0,
                0,
                0,
                0,
            ];
            for word in words {
                self.upload.extend_from_slice(&word.to_le_bytes());
            }
        }
    }

    fn decode(&self, batch: &CandidateBatch) -> Result<CandidateResult, CandidateError> {
        let size = batch.entities.len() * row_words(self.limits) * 4;
        let data = self
            .readback
            .slice(0..size as u64)
            .get_mapped_range()
            .map_err(|_| CandidateError::InvalidReadback)?;
        let word = |i: usize| u32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().expect("word"));
        let mut rows = Vec::with_capacity(batch.entities.len());
        for (i, entity) in batch.entities.iter().enumerate() {
            let b = i * row_words(self.limits);
            let id = u64::from(word(b)) | (u64::from(word(b + 1)) << 32);
            let generation = u64::from(word(b + 2)) | (u64::from(word(b + 3)) << 32);
            let neighbor_count = word(b + 8) as usize;
            let broadphase_count = word(b + 9) as usize;
            if id != entity.id.get()
                || generation != entity.generation
                || word(b + 4) > 3
                || neighbor_count > self.limits.neighbors_per_entity as usize
                || broadphase_count > self.limits.neighbors_per_entity as usize
                || word(b + 10) > 1
            {
                return Err(CandidateError::InvalidReadback);
            }
            let read_list = |start, count| -> Result<Vec<u32>, CandidateError> {
                let mut list: Vec<u32> = (0..count).map(|j| word(start + j)).collect();
                if list
                    .iter()
                    .any(|j| *j as usize >= batch.entities.len() || *j as usize == i)
                {
                    return Err(CandidateError::InvalidReadback);
                }
                list.sort_unstable();
                if list.windows(2).any(|p| p[0] == p[1]) {
                    return Err(CandidateError::InvalidReadback);
                }
                Ok(list)
            };
            rows.push(CandidateRow {
                id: entity.id,
                generation,
                band: word(b + 4),
                cell: [word(b + 5) as i32, word(b + 6) as i32, word(b + 7) as i32],
                hash: word(b + 11),
                neighbors: read_list(b + 12, neighbor_count)?,
                broadphase: read_list(
                    b + 12 + self.limits.neighbors_per_entity as usize,
                    broadphase_count,
                )?,
                overflow: word(b + 10) != 0,
            });
        }
        Ok(CandidateResult {
            stamp: batch.stamp,
            execution: CandidateExecution::GpuCompute,
            rows,
        })
    }
}

fn row_words(limits: CandidateLimits) -> usize {
    ROW_WORDS + limits.neighbors_per_entity as usize * 2
}

fn buffer_sizes(limits: CandidateLimits) -> Result<[u64; 4], CandidateError> {
    if limits.max_entities == 0
        || limits.max_entities > crate::MAX_GPU_BATCH as u32
        || limits.neighbors_per_entity == 0
        || limits.neighbors_per_entity > 4096
        || limits.hash_buckets == 0
        || limits.hash_buckets > crate::MAX_GPU_BATCH as u32
    {
        return Err(CandidateError::InvalidLimits);
    }
    Ok([
        (HEADER_WORDS as u64 + u64::from(limits.max_entities) * ENTITY_WORDS as u64) * 4,
        u64::from(limits.hash_buckets) * 4,
        u64::from(limits.max_entities) * 4,
        u64::from(limits.max_entities) * row_words(limits) as u64 * 4,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use graphon_simulation::{PersistentEntityId, SimulationEpoch, SimulationTick};

    fn batch() -> CandidateBatch {
        CandidateBatch {
            stamp: CandidateStamp {
                epoch: SimulationEpoch::allocate(),
                tick: SimulationTick::new(4),
                revision: 9,
            },
            eye: [0.; 3],
            distances: [1., 2., 3.],
            cell_size: 1.,
            neighbor_radius: 1.,
            entities: [-1., 0., 1., 4.]
                .into_iter()
                .enumerate()
                .map(|(i, x)| CandidateEntity {
                    id: PersistentEntityId::new(i as u64 + 1).unwrap(),
                    generation: u64::MAX - i as u64,
                    position: [x, 0., 0.],
                    radius: 0.5,
                })
                .collect(),
        }
    }

    #[test]
    fn reference_returns_addressable_neighbors_and_negative_cells() {
        let b = batch();
        let r = b.cpu(CandidateLimits::default()).unwrap();
        assert_eq!(r.rows[0].cell, [-1, 0, 0]);
        assert_eq!(r.rows[0].neighbors, vec![1]);
        assert_eq!(r.rows[1].neighbors, vec![0, 2]);
        assert_eq!(r.rows[1].broadphase, vec![0, 2]);
        assert_eq!(r.rows[0].generation, u64::MAX);
        assert_eq!(r.rows[3].band, 3);
        assert!(r.is_current(b.stamp, &b.entities));
        let mut changed = b.entities.clone();
        changed[0].generation = 0;
        assert!(!r.is_current(b.stamp, &changed));
        let mut stamp = b.stamp;
        stamp.revision += 1;
        assert!(!r.is_current(stamp, &b.entities));
        stamp = b.stamp;
        stamp.epoch = SimulationEpoch::allocate();
        assert!(!r.is_current(stamp, &b.entities));
    }

    #[test]
    fn rejects_invalid_coordinates_and_overflow_requires_reference_recheck() {
        let mut b = batch();
        b.entities[0].position[0] = f32::NAN;
        assert!(b.cpu(CandidateLimits::default()).is_err());
        b.entities[0].position[0] = f32::INFINITY;
        assert!(b.cpu(CandidateLimits::default()).is_err());
        b = batch();
        let limits = CandidateLimits {
            neighbors_per_entity: 1,
            hash_buckets: 1,
            ..Default::default()
        };
        let r = b.cpu(limits).unwrap();
        assert!(r.rows[1].overflow);
        assert_eq!(r.rows[1].neighbors.len(), 1);
        assert_eq!(b.complete_neighbors(1).unwrap().neighbors, vec![0, 2]);
        b.entities[1].id = b.entities[0].id;
        assert!(b.cpu(limits).is_err());
    }

    #[test]
    fn limits_and_query_contract_are_checked_before_dispatch() {
        assert_eq!(
            buffer_sizes(CandidateLimits {
                max_entities: 0,
                ..Default::default()
            }),
            Err(CandidateError::InvalidLimits)
        );
        assert_eq!(
            buffer_sizes(CandidateLimits {
                neighbors_per_entity: u32::MAX,
                ..Default::default()
            }),
            Err(CandidateError::InvalidLimits)
        );
        let mut b = batch();
        assert_eq!(
            b.cpu(CandidateLimits {
                max_entities: 1,
                ..Default::default()
            }),
            Err(CandidateError::Capacity)
        );
        b.cell_size = 0.;
        assert_eq!(b.cpu(Default::default()), Err(CandidateError::InvalidInput));
        b = batch();
        b.neighbor_radius = 1.1;
        assert_eq!(b.cpu(Default::default()), Err(CandidateError::InvalidInput));
        b = batch();
        b.entities[0].radius = 0.6;
        assert_eq!(b.cpu(Default::default()), Err(CandidateError::InvalidInput));
        b = batch();
        b.entities[0].position[0] = 2e9;
        assert_eq!(b.cpu(Default::default()), Err(CandidateError::InvalidInput));
        b = batch();
        b.distances.swap(0, 2);
        assert_eq!(b.cpu(Default::default()), Err(CandidateError::InvalidInput));
        b = batch();
        b.entities.clear();
        assert!(b.cpu(Default::default()).unwrap().rows.is_empty());
        assert_eq!(b.complete_neighbors(0), Err(CandidateError::InvalidInput));
    }

    fn collect(
        executor: &mut CandidateGpuExecutor,
        device: &wgpu::Device,
        stamp: CandidateStamp,
    ) -> CandidateResult {
        let started = std::time::Instant::now();
        loop {
            device.poll(wgpu::PollType::Poll).unwrap();
            if let Some(result) = executor.poll(stamp, stamp.tick) {
                return result.unwrap();
            }
            assert!(
                started.elapsed() < std::time::Duration::from_secs(10),
                "GPU timeout"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    fn assert_parity(b: &CandidateBatch, limits: CandidateLimits, result: &CandidateResult) {
        assert_eq!(result.execution, CandidateExecution::GpuCompute);
        let expected = b.cpu(limits).unwrap();
        assert!(result.is_current(b.stamp, &b.entities));
        for (i, (actual, expected)) in result.rows.iter().zip(&expected.rows).enumerate() {
            assert_eq!(
                (
                    actual.id,
                    actual.generation,
                    actual.band,
                    actual.cell,
                    actual.hash,
                    actual.overflow
                ),
                (
                    expected.id,
                    expected.generation,
                    expected.band,
                    expected.cell,
                    expected.hash,
                    expected.overflow
                ),
                "row {i}"
            );
            if !actual.overflow {
                assert_eq!(actual, expected, "row {i}");
            } else {
                let complete = b.complete_neighbors(i).unwrap();
                assert!(actual
                    .neighbors
                    .iter()
                    .all(|j| complete.neighbors.contains(j)));
                assert!(actual
                    .broadphase
                    .iter()
                    .all(|j| complete.broadphase.contains(j)));
                assert!(actual.neighbors.len() <= limits.neighbors_per_entity as usize);
            }
        }
    }

    fn drain_retired(
        executor: &mut CandidateGpuExecutor,
        device: &wgpu::Device,
        stamp: CandidateStamp,
    ) {
        let started = std::time::Instant::now();
        while executor.busy() {
            device.poll(wgpu::PollType::Poll).unwrap();
            assert!(
                executor.poll(stamp, stamp.tick).is_none(),
                "retired result delivered twice"
            );
            assert!(started.elapsed() < std::time::Duration::from_secs(10));
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    #[ignore = "requires physical GPU; run explicitly"]
    fn addressable_gpu_parity_bounded_slot_deadline_and_recovery() {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        match std::env::var("GRAPHON_CANDIDATES_GPU_BACKEND").as_deref() {
            Ok("dx12") => descriptor.backends = wgpu::Backends::DX12,
            Ok("vulkan") => descriptor.backends = wgpu::Backends::VULKAN,
            _ => {}
        }
        let instance = wgpu::Instance::new(descriptor);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .expect("GPU adapter");
        let info = adapter.get_info();
        println!(
            "candidate adapter: {} {:?} {:?}; ordinary compute queue",
            info.name, info.device_type, info.backend
        );
        assert_ne!(info.device_type, wgpu::DeviceType::Cpu);
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        assert!(matches!(
            CandidateGpuExecutor::new(
                &device,
                CandidateLimits {
                    max_entities: crate::MAX_GPU_BATCH as u32,
                    neighbors_per_entity: 4096,
                    ..Default::default()
                }
            ),
            Err(CandidateError::Capacity)
        ));
        for buckets in [1, 31, 256] {
            let limits = CandidateLimits {
                max_entities: 512,
                neighbors_per_entity: 16,
                hash_buckets: buckets,
                deadline_ticks: 2,
            };
            let mut executor = CandidateGpuExecutor::new(&device, limits).unwrap();
            let capacities = [
                executor.input.size(),
                executor.output.size(),
                executor.readback.size(),
            ];
            let mut boundary = batch();
            boundary.entities[0].position = [-1e-8, 0., 0.];
            boundary.entities[1].position = [1., 0., 0.];
            assert!(boundary
                .complete_neighbors(0)
                .unwrap()
                .neighbors
                .contains(&1));
            executor
                .try_submit(&device, &queue, boundary.clone())
                .unwrap();
            assert_parity(
                &boundary,
                limits,
                &collect(&mut executor, &device, boundary.stamp),
            );
            for count in [1, 4, 63, 64, 65, 257, 512] {
                let mut b = batch();
                b.entities = (0..count)
                    .map(|i| CandidateEntity {
                        id: PersistentEntityId::new((1u64 << 40) + i as u64 + 1).unwrap(),
                        generation: u64::MAX - i as u64,
                        position: [
                            ((i % 13) as f32 - 6.) * 0.25,
                            (((i / 13) % 7) as f32 - 3.) * 0.5,
                            (i / 91) as f32 * 0.25,
                        ],
                        radius: if i % 2 == 0 { 0.5 } else { 0.125 },
                    })
                    .collect();
                assert!(executor
                    .try_submit(&device, &queue, b.clone())
                    .unwrap()
                    .is_none());
                let rejected = executor.try_submit(&device, &queue, b.clone()).unwrap_err();
                assert_eq!(rejected.reason, CandidateError::Busy);
                assert_eq!(rejected.batch.stamp, b.stamp);
                let result = collect(&mut executor, &device, b.stamp);
                assert_parity(&b, limits, &result);
                assert!(!executor.busy());
                assert_eq!(
                    [
                        executor.input.size(),
                        executor.output.size(),
                        executor.readback.size()
                    ],
                    capacities
                );
            }
            // Stale epoch/revision retires the single slot, followed by immediate reuse.
            let b = batch();
            executor.try_submit(&device, &queue, b.clone()).unwrap();
            let mut stale = b.stamp;
            stale.epoch = SimulationEpoch::allocate();
            assert_eq!(
                executor.poll(stale, b.stamp.tick),
                Some(Err(CandidateError::Stale))
            );
            assert!(
                executor.busy(),
                "cancellation must retain GPU lifetime/backpressure"
            );
            drain_retired(&mut executor, &device, b.stamp);
            executor.try_submit(&device, &queue, b.clone()).unwrap();
            // No device.poll: callback cannot be required for logical deadline fallback.
            let result = executor
                .poll(b.stamp, SimulationTick::new(b.stamp.tick.get() + 2))
                .unwrap()
                .unwrap();
            assert_eq!(result.execution, CandidateExecution::CpuDeadline);
            assert!(
                executor.busy(),
                "deadline fallback is not a GPU completion fence"
            );
            // Until the render owner polls, repeated submissions cannot grow the GPU queue.
            for _ in 0..100 {
                assert_eq!(
                    executor
                        .try_submit(&device, &queue, b.clone())
                        .unwrap_err()
                        .reason,
                    CandidateError::Busy
                );
            }
            drain_retired(&mut executor, &device, b.stamp);
            executor.try_submit(&device, &queue, b.clone()).unwrap();
            assert_parity(&b, limits, &collect(&mut executor, &device, b.stamp));
            // A cancelled map simulates a failed readback; delivery falls back and recovers.
            executor.try_submit(&device, &queue, b.clone()).unwrap();
            executor.readback.unmap();
            let result = collect(&mut executor, &device, b.stamp);
            assert_eq!(result.execution, CandidateExecution::CpuMapFailure);
            drain_retired(&mut executor, &device, b.stamp);
            executor.try_submit(&device, &queue, b.clone()).unwrap();
            assert_parity(&b, limits, &collect(&mut executor, &device, b.stamp));
            let mut empty = b.clone();
            empty.entities.clear();
            assert!(executor
                .try_submit(&device, &queue, empty)
                .unwrap()
                .unwrap()
                .rows
                .is_empty());
            let mut invalid = b.clone();
            invalid.entities[0].position[0] = f32::NAN;
            assert_eq!(
                executor
                    .try_submit(&device, &queue, invalid)
                    .unwrap_err()
                    .reason,
                CandidateError::InvalidInput
            );
            println!("hash buckets {buckets}: parity, overflow, busy, stale, deadline, cancelled map, reuse passed");
        }
    }
}
