//! Fixed-capacity per-pixel fragment identities and mutually exclusive GPU draw schedules.
//! All decisions that affect an image are in one graphics queue submission. Optional
//! mapped statistics are for tools only, never for deciding which image to publish.
use std::{
    fmt,
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    task::{Context, Poll, Waker},
};
use wgpu::*;

pub(crate) const K: u32 = 4;
pub(crate) const MAX_K: u32 = 8;
const _: () = assert!(K > 0 && K <= MAX_K && MAX_K <= 8);
pub(crate) const DEFAULT_BUDGET: u64 = 256 << 20;
const HEADER: u64 = 16;
// Full depth is never quantized. Four u8 or two u16 identities share a word only
// when the complete authored draw ranges fit; one writer owns each (pixel, slot).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum IdWidth {
    Byte,
    Half,
    Word,
}

impl IdWidth {
    pub(crate) fn for_max(maximum: u32) -> Self {
        match maximum {
            0..=255 => Self::Byte,
            256..=65_535 => Self::Half,
            _ => Self::Word,
        }
    }
    fn max_id(self) -> u32 {
        match self {
            Self::Byte => u8::MAX.into(),
            Self::Half => u16::MAX.into(),
            Self::Word => u32::MAX,
        }
    }
    pub(crate) fn bits(self) -> u32 {
        match self {
            Self::Byte => 8,
            Self::Half => 16,
            Self::Word => 32,
        }
    }
    fn lanes(self) -> u32 {
        32 / self.bits()
    }
}
const INDEXED_ARGS: u64 = 20;
const FULLSCREEN_ARGS: u64 = 16;
/// Compact read-only uniform alias for GPU-selected fullscreen draws.
pub(super) const GATE_BYTES: u64 = (MAX_K as u64 + 1) * FULLSCREEN_ARGS;
const VEC4: u64 = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HybridDraw {
    pub primitive_base: u32,
    pub index_count: u32,
    pub first_index: u32,
    pub instance_count: u32,
    /// Real GPU culling command in two-phase mode. Byte offset, not a word index.
    pub source_args_offset: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HybridStats {
    pub frame: u64,
    pub overflow: bool,
    pub max_count: u32,
    pub overflow_pixels: u32,
}

#[derive(Clone, Debug)]
pub(crate) enum HybridError {
    Unsupported(&'static str),
    Limits(&'static str),
    Budget { required: u64, budget: u64 },
    Allocation(String),
    Pipeline(String),
    UnconfirmedAllocation,
}

impl fmt::Display for HybridError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(s) | Self::Limits(s) => out.write_str(s),
            Self::Budget { required, budget } => {
                write!(out, "K-buffer needs {required} bytes; budget is {budget}")
            }
            Self::Allocation(s) => write!(out, "K-buffer allocation failed: {s}"),
            Self::Pipeline(s) => write!(out, "K-buffer pipeline unavailable: {s}"),
            Self::UnconfirmedAllocation => {
                out.write_str("backend did not confirm K-buffer allocation")
            }
        }
    }
}

#[derive(Debug)]
struct Plan {
    ids: IdWidth,
    layers: u32,
    slots_bytes: u64,
    counters_bytes: u64,
    source_bytes: u64,
    indirect_bytes: u64,
    uniforms_bytes: u64,
    stride: u32,
    resident_bytes: u64,
}

impl Plan {
    /// Counts all retained buffer payloads; not a claim about driver/process VRAM.
    #[cfg(test)]
    fn new(
        size: (u32, u32),
        capacity: usize,
        limits: &Limits,
        budget: u64,
    ) -> Result<Self, HybridError> {
        Self::for_layers(size, capacity, limits, budget, K)
    }
    #[cfg(test)]
    fn for_layers(
        size: (u32, u32),
        capacity: usize,
        limits: &Limits,
        budget: u64,
        layers: u32,
    ) -> Result<Self, HybridError> {
        Self::with_ids(size, capacity, limits, budget, layers, IdWidth::Word)
    }
    fn with_ids(
        (width, height): (u32, u32),
        capacity: usize,
        limits: &Limits,
        budget: u64,
        layers: u32,
        ids: IdWidth,
    ) -> Result<Self, HybridError> {
        use HybridError::Limits as Limit;
        if layers != K && layers != MAX_K {
            return Err(Limit("unsupported layer capacity"));
        }
        let capacity = u64::try_from(capacity).map_err(|_| Limit("draw capacity out of range"))?;
        if width == 0
            || height == 0
            || capacity == 0
            || width > limits.max_texture_dimension_2d
            || height > limits.max_texture_dimension_2d
        {
            return Err(Limit("invalid K-buffer extent or draw capacity"));
        }
        let max_groups = limits.max_compute_workgroups_per_dimension;
        if width.div_ceil(8) > max_groups
            || height.div_ceil(8) > max_groups
            || capacity.div_ceil(64) > u64::from(max_groups)
            || limits.max_compute_invocations_per_workgroup < 64
            || limits.max_compute_workgroup_size_x < 64
            || limits.max_compute_workgroup_size_y < 8
            || limits.max_compute_workgroup_storage_size < 8
        {
            return Err(Limit("insufficient compute workgroup limits"));
        }
        if limits.max_bind_groups < 3
            || limits.max_bindings_per_bind_group < 5
            || limits.max_storage_buffers_per_shader_stage < 4
            || limits.max_dynamic_uniform_buffers_per_pipeline_layout < 2
            || limits.max_uniform_buffer_binding_size < GATE_BYTES as _
        {
            return Err(Limit("insufficient K-buffer bind group or stage limits"));
        }
        let pixels = u64::from(width) * u64::from(height);
        let slots = pixels
            .checked_mul(u64::from(layers))
            .filter(|n| *n <= u64::from(u32::MAX))
            .ok_or(Limit("fragment slot index out of range"))?;
        // K4/K8 are multiples of all supported pack factors. No pixel shares a
        // physical word with another, including the last pixel of an odd viewport.
        let words = slots + slots / u64::from(ids.lanes());
        if words > u64::from(u32::MAX) {
            return Err(Limit("fragment word index out of range"));
        }
        let slots_bytes = words * 4;
        let counters_bytes = HEADER + pixels * 4;
        let stride = limits.min_uniform_buffer_offset_alignment.max(16);
        let stride64 = u64::from(stride);
        if capacity
            .checked_add(u64::from(layers) - 1)
            .is_none_or(|last| last > u64::from(u32::MAX) / stride64)
        {
            return Err(Limit("dynamic uniform offset out of range"));
        }
        // Fallback uses the unchanged Sorted pipelines and has no rank uniform.
        let uniforms_bytes = (capacity + u64::from(layers)) * stride64;
        let source_bytes = INDEXED_ARGS * capacity;
        let indirect_bytes = (FULLSCREEN_ARGS + source_bytes) * (u64::from(layers) + 1);
        // Even K4/capacity=1 has 180 bytes: more than the fixed 144-byte gate alias.
        debug_assert!(indirect_bytes >= GATE_BYTES);
        let binding = u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size);
        if [slots_bytes, counters_bytes, source_bytes, indirect_bytes]
            .into_iter()
            .any(|bytes| bytes > binding)
            || uniforms_bytes > limits.max_buffer_size
            || indirect_bytes / 4 > u64::from(u32::MAX)
        {
            return Err(Limit("K-buffer exceeds device buffer/binding limits"));
        }
        let resident_bytes = slots_bytes
            + counters_bytes
            + uniforms_bytes
            + source_bytes
            + indirect_bytes
            + VEC4
            + HEADER;
        if resident_bytes > budget {
            return Err(HybridError::Budget {
                required: resident_bytes,
                budget,
            });
        }
        Ok(Self {
            ids,
            layers,
            slots_bytes,
            counters_bytes,
            source_bytes,
            indirect_bytes,
            uniforms_bytes,
            stride,
            resident_bytes,
        })
    }
}

fn storage(
    binding: u32,
    visibility: ShaderStages,
    read_only: bool,
    bytes: u64,
) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: BufferSize::new(bytes),
        },
        count: None,
    }
}
fn uniform(binding: u32, visibility: ShaderStages, dynamic: bool) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: dynamic,
            min_binding_size: BufferSize::new(VEC4),
        },
        count: None,
    }
}
/// Explicit layouts (not inferred pipeline layouts) allow identical group 2 in
/// all gather and material replay variants. Dynamic offsets are draw, rank.
pub(crate) fn material_layout(device: &Device) -> BindGroupLayout {
    let f = ShaderStages::FRAGMENT;
    device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("hybrid fragments and rank"),
        entries: &[
            storage(0, f, false, 4),
            storage(1, f, false, 4),
            uniform(2, f, true),
            uniform(3, f, true),
        ],
    })
}
/// Optional no-indirect mesh route: vertex reads only immutable controls, a
/// bounded prefix of the GPU-selected commands and the source draw counts.
/// Base fragment storage remains fragment-only; no vertex writable storage.
pub(crate) fn direct_material_layout(device: &Device) -> BindGroupLayout {
    let v = ShaderStages::VERTEX;
    let f = ShaderStages::FRAGMENT;
    let gate = BindGroupLayoutEntry {
        ty: BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: BufferSize::new(GATE_BYTES),
        },
        ..uniform(4, v, false)
    };
    device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("hybrid optional direct mesh controls"),
        entries: &[
            storage(0, f, false, 4),
            storage(1, f, false, 4),
            uniform(2, v | f, true),
            uniform(3, v | f, true),
            gate,
            storage(5, v, true, INDEXED_ARGS),
        ],
    })
}

fn buf(device: &Device, label: &str, size: u64, usage: BufferUsages) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some(label),
        size,
        usage,
        mapped_at_creation: false,
    })
}
fn region(b: &Buffer, offset: u64) -> BindingResource<'_> {
    BindingResource::Buffer(BufferBinding {
        buffer: b,
        offset,
        size: BufferSize::new(VEC4),
    })
}
fn bind<'a>(binding: u32, resource: BindingResource<'a>) -> BindGroupEntry<'a> {
    BindGroupEntry { binding, resource }
}

#[derive(Default)]
struct ReadbackState {
    busy: AtomicBool,
    last: Mutex<Option<HybridStats>>,
}

pub(crate) struct HybridKBuffer {
    pub ids: IdWidth,
    pub layers: u32,
    pub size: (u32, u32),
    pub draw_capacity: usize,
    pub resident_bytes: u64,
    pub counters: Buffer,
    pub indirect: Buffer,
    pub group: BindGroup,
    pub direct_group: Option<BindGroup>,
    #[allow(dead_code)]
    // bind groups own this buffer in production; tests also inspect exact records
    slots: Buffer,
    uniforms: Buffer,
    params: Buffer,
    source_args: Buffer,
    stride: u32,
    compute_group: BindGroup,
    rank_pipe: ComputePipeline,
    args_pipe: ComputePipeline,
    stats_buf: Buffer,
    stats: Arc<ReadbackState>,
    device: Device,
    last_upload: Mutex<Option<Vec<HybridDraw>>>,
}

pub(crate) fn error_in(scope: ErrorScopeGuard) -> Result<Option<String>, HybridError> {
    // Native wgpu-core pop_error_scope returns a ready future. Never wait for a
    // prior GPU frame/queue idle. A backend with an async response is fail-closed.
    let mut cx = Context::from_waker(Waker::noop());
    match std::pin::pin!(scope.pop()).as_mut().poll(&mut cx) {
        Poll::Ready(r) => Ok(r.map(|e| e.to_string())),
        Poll::Pending => Err(HybridError::UnconfirmedAllocation),
    }
}

impl HybridKBuffer {
    #[cfg(test)]
    pub fn new(
        device: &Device,
        size: (u32, u32),
        draw_capacity: usize,
        budget_bytes: u64,
    ) -> Result<Self, HybridError> {
        Self::new_with_k(device, size, draw_capacity, budget_bytes, K)
    }
    #[cfg(test)]
    pub fn new_with_k(
        device: &Device,
        size: (u32, u32),
        draw_capacity: usize,
        budget_bytes: u64,
        layers: u32,
    ) -> Result<Self, HybridError> {
        Self::with_ids(
            device,
            size,
            draw_capacity,
            budget_bytes,
            layers,
            IdWidth::Word,
        )
    }
    pub fn with_ids(
        device: &Device,
        size: (u32, u32),
        draw_capacity: usize,
        budget_bytes: u64,
        layers: u32,
        ids: IdWidth,
    ) -> Result<Self, HybridError> {
        if !device.features().contains(Features::PRIMITIVE_INDEX) {
            return Err(HybridError::Unsupported(
                "primitive-index feature unavailable",
            ));
        }
        let p = Plan::with_ids(
            size,
            draw_capacity,
            &device.limits(),
            budget_bytes,
            layers,
            ids,
        )?;
        // Scope every allocation and all pipelines/groups; never publish partial resources.
        let internal = device.push_error_scope(ErrorFilter::Internal);
        let oom = device.push_error_scope(ErrorFilter::OutOfMemory);
        let invalid = device.push_error_scope(ErrorFilter::Validation);
        let candidate = Self::allocate(device, size, draw_capacity, &p);
        let invalid = error_in(invalid);
        let oom = error_in(oom);
        let internal = error_in(internal);
        if let Some(reason) = internal? {
            return Err(HybridError::Pipeline(reason));
        }
        if let Some(reason) = oom? {
            return Err(HybridError::Allocation(reason));
        }
        if let Some(reason) = invalid? {
            return Err(HybridError::Pipeline(reason));
        }
        Ok(candidate)
    }

    fn allocate(device: &Device, size: (u32, u32), capacity: usize, p: &Plan) -> Self {
        let cs = ShaderStages::COMPUTE;
        let rw = BufferUsages::STORAGE;
        let counters = buf(
            device,
            "hybrid pixel counts + GPU path",
            p.counters_bytes,
            rw | BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
        );
        let slots_usage = rw;
        #[cfg(test)]
        let slots_usage = slots_usage | BufferUsages::COPY_DST | BufferUsages::COPY_SRC;
        let slots = buf(
            device,
            "hybrid visible fragment identities",
            p.slots_bytes,
            slots_usage,
        );
        let inspect_controls = if cfg!(test) {
            BufferUsages::COPY_SRC
        } else {
            BufferUsages::empty()
        };
        let uniforms = buf(
            device,
            "hybrid draw and rank constants",
            p.uniforms_bytes,
            BufferUsages::UNIFORM | BufferUsages::COPY_DST | inspect_controls,
        );
        let params = buf(
            device,
            "hybrid compute extent",
            VEC4,
            BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        );
        let source_args = buf(
            device,
            "hybrid source indexed args",
            p.source_bytes,
            rw | BufferUsages::COPY_DST | inspect_controls,
        );
        let indirect = buf(
            device,
            "hybrid mutually exclusive schedules",
            p.indirect_bytes,
            rw | BufferUsages::INDIRECT | BufferUsages::UNIFORM | BufferUsages::COPY_SRC,
        );
        let stats_buf = buf(
            device,
            "hybrid asynchronous stats sample",
            HEADER,
            BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        );
        let material = material_layout(device);
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("hybrid gather/replay data"),
            layout: &material,
            entries: &[
                bind(0, counters.as_entire_binding()),
                bind(1, slots.as_entire_binding()),
                bind(2, region(&uniforms, 0)),
                bind(3, region(&uniforms, capacity as u64 * u64::from(p.stride))),
            ],
        });
        // Optional tier cannot make a valid base K-buffer fail if a device rejects
        // vertex storage, the additional uniform or the extra group entries.
        let direct_group = if device.limits().max_bindings_per_bind_group >= 6
            && device.limits().max_uniform_buffers_per_shader_stage >= 3
        {
            let internal = device.push_error_scope(ErrorFilter::Internal);
            let oom = device.push_error_scope(ErrorFilter::OutOfMemory);
            let invalid = device.push_error_scope(ErrorFilter::Validation);
            let layout = direct_material_layout(device);
            let optional = device.create_bind_group(&BindGroupDescriptor {
                label: Some("hybrid direct mesh GPU gates and source counts"),
                layout: &layout,
                entries: &[
                    bind(0, counters.as_entire_binding()),
                    bind(1, slots.as_entire_binding()),
                    bind(2, region(&uniforms, 0)),
                    bind(3, region(&uniforms, capacity as u64 * u64::from(p.stride))),
                    bind(
                        4,
                        BindingResource::Buffer(BufferBinding {
                            buffer: &indirect,
                            offset: 0,
                            size: BufferSize::new(GATE_BYTES),
                        }),
                    ),
                    bind(5, source_args.as_entire_binding()),
                ],
            });
            let checks = [error_in(invalid), error_in(oom), error_in(internal)];
            checks
                .into_iter()
                .all(|r| matches!(r, Ok(None)))
                .then_some(optional)
        } else {
            None
        };
        let compute_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("hybrid compute layout"),
            entries: &[
                storage(0, cs, false, 4),
                storage(1, cs, false, 4),
                uniform(2, cs, false),
                storage(3, cs, true, 4),
                storage(4, cs, false, 4),
            ],
        });
        let compute_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("hybrid rank + gate data"),
            layout: &compute_layout,
            entries: &[
                bind(0, counters.as_entire_binding()),
                bind(1, slots.as_entire_binding()),
                bind(2, params.as_entire_binding()),
                bind(3, source_args.as_entire_binding()),
                bind(4, indirect.as_entire_binding()),
            ],
        });
        let pl = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("hybrid rank + gate"),
            bind_group_layouts: &[Some(&compute_layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("hybrid rank + gate"),
            source: ShaderSource::Wgsl(
                concat!(
                    include_str!("../../../../shaders/hybrid_kbuffer_compute.wgsl"),
                    "\n",
                    include_str!("../../../../shaders/hybrid_slot_storage.wgsl")
                )
                .into(),
            ),
        });
        let pipe = |entry| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pl),
                module: &module,
                entry_point: Some(entry),
                compilation_options: PipelineCompilationOptions {
                    constants: &[
                        ("K", f64::from(p.layers)),
                        ("ID_LANES", f64::from(p.ids.lanes())),
                    ],
                    ..Default::default()
                },
                cache: None,
            })
        };
        Self {
            ids: p.ids,
            layers: p.layers,
            size,
            draw_capacity: capacity,
            resident_bytes: p.resident_bytes,
            counters,
            indirect,
            group,
            direct_group,
            slots,
            uniforms,
            params,
            source_args,
            stride: p.stride,
            compute_group,
            rank_pipe: pipe("cs_rank"),
            args_pipe: pipe("cs_commands"),
            stats_buf,
            stats: Default::default(),
            device: device.clone(),
            last_upload: Mutex::new(None),
        }
    }

    pub fn upload(&self, queue: &Queue, draws: &[HybridDraw]) -> Result<(), HybridError> {
        if draws.len() > self.draw_capacity {
            return Err(HybridError::Limits("draw schedule exceeds allocation"));
        }
        if draws.iter().any(|d| {
            d.source_args_offset.is_some_and(|o| o % 4 != 0)
                || d.primitive_base
                    .checked_add(d.index_count.saturating_sub(1) / 3)
                    .is_none_or(|last| d.index_count != 0 && last > self.ids.max_id())
        }) {
            return Err(HybridError::Limits(
                "invalid indirect offset or primitive identity range",
            ));
        }
        let mut previous = self.last_upload.lock().unwrap_or_else(|e| e.into_inner());
        if previous.as_deref() == Some(draws) {
            return Ok(());
        }
        // WGPU's native staging factory reports OOM to the device error sink in
        // addition to returning None. Catch it locally so Sorted remains available.
        let oom = self.device.push_error_scope(ErrorFilter::OutOfMemory);
        let write = self.upload_changed(queue, draws, previous.is_none());
        let complete = match error_in(oom) {
            Ok(None) => write,
            Ok(Some(reason)) => Err(HybridError::Allocation(reason)),
            Err(e) => Err(e),
        };
        if let Err(e) = complete {
            // Some queue writes may already be enqueued. A retry of even the old
            // schedule must republish every constant rather than trust stale metadata.
            *previous = None;
            return Err(e);
        }
        let cache = previous.get_or_insert_with(Vec::new);
        cache.clear();
        cache.extend_from_slice(draws);
        Ok(())
    }

    fn upload_changed(
        &self,
        queue: &Queue,
        draws: &[HybridDraw],
        first: bool,
    ) -> Result<(), HybridError> {
        if first {
            let at = self.draw_capacity as u64 * u64::from(self.stride);
            let mut view = stage(
                queue,
                &self.uniforms,
                at,
                u64::from(self.stride) * u64::from(self.layers),
            )?;
            for i in 0..self.layers {
                write_words(
                    &mut view,
                    (i * self.stride) as usize,
                    &[i, i + 1, self.ids.lanes(), 0],
                );
            }
        }
        if !draws.is_empty() {
            let mut u = stage(
                queue,
                &self.uniforms,
                0,
                draws.len() as u64 * u64::from(self.stride),
            )?;
            let mut args = if draws.iter().any(|d| d.source_args_offset.is_none()) {
                Some(stage(
                    queue,
                    &self.source_args,
                    0,
                    draws.len() as u64 * INDEXED_ARGS,
                )?)
            } else {
                None
            };
            for (i, d) in draws.iter().enumerate() {
                write_words(
                    &mut u,
                    i * self.stride as usize,
                    &draw_control(d.primitive_base, self.size.0, i as u32, self.layers),
                );
                if let Some(a) = args.as_mut() {
                    write_words(
                        a,
                        i * INDEXED_ARGS as usize,
                        &[d.index_count, d.instance_count, d.first_index, 0, 0],
                    );
                }
            }
        }
        let mut cfg = stage(queue, &self.params, 0, VEC4)?;
        write_words(
            &mut cfg,
            0,
            &[
                self.size.0,
                self.size.1,
                draws.len() as u32,
                self.draw_capacity as u32,
            ],
        );
        Ok(())
    }

    pub fn draw_uniform_offsets(&self, index: usize, rank: u32) -> [u32; 2] {
        debug_assert!(index < self.draw_capacity && rank < self.layers);
        [index as u32 * self.stride, rank * self.stride]
    }
    fn bank(&self, rank: Option<u32>) -> u64 {
        debug_assert!(rank.is_none_or(|r| r < self.layers));
        rank.map_or(0, |r| u64::from(r) + 1)
    }
    pub fn draw_offset(&self, index: usize, rank: Option<u32>) -> u64 {
        debug_assert!(index < self.draw_capacity);
        (u64::from(self.layers) + 1) * FULLSCREEN_ARGS
            + (self.bank(rank) * self.draw_capacity as u64 + index as u64) * INDEXED_ARGS
    }
    pub fn fullscreen_offset(&self, rank: Option<u32>) -> u64 {
        self.bank(rank) * FULLSCREEN_ARGS
    }

    pub fn clear(&self, encoder: &mut CommandEncoder) {
        // No slot clear: counts delimit valid append data. Empty pixels are rejected by replay.
        encoder.clear_buffer(&self.counters, 0, None);
    }

    pub fn resolve(
        &self,
        encoder: &mut CommandEncoder,
        cull_buffer: &Buffer,
        draws: &[HybridDraw],
    ) {
        self.resolve_timed(encoder, cull_buffer, draws, None, None);
    }

    pub fn resolve_timed(
        &self,
        encoder: &mut CommandEncoder,
        cull_buffer: &Buffer,
        draws: &[HybridDraw],
        rank_stamp: Option<ComputePassTimestampWrites<'_>>,
        command_stamp: Option<ComputePassTimestampWrites<'_>>,
    ) {
        debug_assert!(draws.len() <= self.draw_capacity);
        for (i, d) in draws.iter().enumerate() {
            if let Some(at) = d.source_args_offset {
                debug_assert!(
                    at % 4 == 0
                        && at
                            .checked_add(INDEXED_ARGS)
                            .is_some_and(|end| end <= cull_buffer.size())
                );
                encoder.copy_buffer_to_buffer(
                    cull_buffer,
                    at,
                    &self.source_args,
                    i as u64 * INDEXED_ARGS,
                    INDEXED_ARGS,
                );
            }
        }
        // Separate passes make visibility of the final overflow decision explicit.
        self.dispatch(
            encoder,
            &self.rank_pipe,
            "hybrid rank visible fragments",
            self.size.0.div_ceil(8),
            self.size.1.div_ceil(8),
            rank_stamp,
        );
        self.dispatch(
            encoder,
            &self.args_pipe,
            "hybrid choose same-frame schedule",
            (draws.len() as u32).max(1).div_ceil(64),
            1,
            command_stamp,
        );
    }
    fn dispatch(
        &self,
        encoder: &mut CommandEncoder,
        p: &ComputePipeline,
        label: &str,
        x: u32,
        y: u32,
        timestamp_writes: Option<ComputePassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
            label: Some(label),
            timestamp_writes,
        });
        pass.set_pipeline(p);
        pass.set_bind_group(0, &self.compute_group, &[]);
        pass.dispatch_workgroups(x, y, 1);
    }

    /// Nonblocking diagnostic sample of the last completed submission. A busy
    /// staging buffer skips a sample; the renderer never waits and never uses it for routing.
    pub fn record_stats(&self, e: &mut CommandEncoder, frame: u64) {
        if self
            .stats
            .busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        let buffer = self.stats_buf.clone();
        let state = Arc::clone(&self.stats);
        e.copy_buffer_to_buffer(&self.counters, 0, &buffer, 0, HEADER);
        e.map_buffer_on_submit(&self.stats_buf, MapMode::Read, 0..HEADER, move |r| {
            if r.is_ok() {
                if let Ok(bytes) = buffer.get_mapped_range(0..HEADER) {
                    let word =
                        |i: usize| u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
                    if let Ok(mut last) = state.last.lock() {
                        *last = Some(HybridStats {
                            frame,
                            overflow: word(0) != 0,
                            max_count: word(1),
                            overflow_pixels: word(2),
                        });
                    }
                }
                buffer.unmap();
            }
            state.busy.store(false, Ordering::Release);
        });
    }
    pub fn last_stats(&self) -> Option<HybridStats> {
        *self.stats.last.lock().ok()?
    }
}

fn stage(
    queue: &Queue,
    buffer: &Buffer,
    offset: u64,
    size: u64,
) -> Result<QueueWriteBufferView, HybridError> {
    queue
        .write_buffer_with(
            buffer,
            offset,
            BufferSize::new(size).expect("nonempty upload"),
        )
        .ok_or_else(|| HybridError::Allocation("GPU upload staging unavailable".into()))
}
fn write_words<const N: usize>(dst: &mut QueueWriteBufferView, offset: usize, src: &[u32; N]) {
    let bytes = src.map(u32::to_le_bytes);
    dst.slice(offset..offset + 4 * N)
        .copy_from_slice(bytes.as_flattened());
}

fn draw_control(primitive_base: u32, width: u32, draw: u32, k: u32) -> [u32; 4] {
    [primitive_base, width, draw, k]
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_budget_covers_all_owned_buffers_and_never_uses_an_illegal_binding() {
        let limits = Limits::default();
        let p = Plan::new((2560, 1440), 32, &limits, DEFAULT_BUDGET).unwrap();
        assert_eq!(p.slots_bytes, 117_964_800);
        assert_eq!(p.counters_bytes, 14_745_616);
        assert!(p.resident_bytes > p.slots_bytes + p.counters_bytes);
        assert!(matches!(
            Plan::new((2560, 1440), 32, &limits, p.resident_bytes - 1),
            Err(HybridError::Budget { .. })
        ));
        let smaller = Limits {
            max_storage_buffer_binding_size: 64 << 20,
            ..limits
        };
        assert!(matches!(
            Plan::new((2560, 1440), 32, &smaller, u64::MAX),
            Err(HybridError::Limits(_))
        ));
        for size in [(u32::MAX, u32::MAX), (0, 100), (1, 0)] {
            assert!(Plan::new(size, 2, &smaller, u64::MAX).is_err());
        }
        assert!(Plan::new((8, 8), usize::MAX, &smaller, u64::MAX).is_err());
    }

    #[test]
    fn eight_layer_budget_distinguishes_1440p_adapters_and_bounds() {
        let limits = Limits {
            max_buffer_size: 1 << 30,
            max_storage_buffer_binding_size: 1 << 30,
            ..Limits::default()
        };
        let high = Plan::for_layers((2560, 1440), 32, &limits, DEFAULT_BUDGET, MAX_K).unwrap();
        let lower = Plan::for_layers((2560, 1440), 32, &limits, DEFAULT_BUDGET, K).unwrap();
        let choose = |limits: &Limits, budget| {
            [MAX_K, K]
                .into_iter()
                .find(|&k| Plan::for_layers((2560, 1440), 32, limits, budget, k).is_ok())
        };
        assert_eq!(choose(&limits, high.resident_bytes), Some(8));
        assert_eq!(choose(&limits, high.resident_bytes - 1), Some(4));
        assert_eq!(choose(&Limits::default(), DEFAULT_BUDGET), Some(4));
        assert_eq!(choose(&limits, lower.resident_bytes - 1), None);
        assert!(Plan::for_layers((1, 1), 2, &limits, DEFAULT_BUDGET, 9).is_err());
        assert_eq!(
            high.slots_bytes, 235_929_600,
            "must store 8 depth/stable-ID pairs per pixel for the terrain closeup"
        );
    }
    #[test]
    fn exact_id_width_accounts_for_all_owned_slot_words_and_real_token_range() {
        let limits = Limits {
            max_buffer_size: 1 << 30,
            max_storage_buffer_binding_size: 1 << 30,
            ..Limits::default()
        };
        for (maximum, ids, want) in [
            (0, IdWidth::Byte, 147_456_000),
            (255, IdWidth::Byte, 147_456_000),
            (256, IdWidth::Half, 176_947_200),
            (65_535, IdWidth::Half, 176_947_200),
            (65_536, IdWidth::Word, 235_929_600),
            (u32::MAX, IdWidth::Word, 235_929_600),
        ] {
            assert_eq!(IdWidth::for_max(maximum), ids);
            let plan =
                Plan::with_ids((2560, 1440), 32, &limits, DEFAULT_BUDGET, MAX_K, ids).unwrap();
            assert_eq!(plan.slots_bytes, want);
            assert!(maximum <= ids.max_id());
        }
    }

    #[test]
    fn final_rank_offset_cannot_cross_the_u32_address_domain() {
        let artificial = Limits {
            min_uniform_buffer_offset_alignment: 1 << 28,
            max_buffer_size: u64::MAX,
            ..Limits::default()
        };
        // Last rank starts at 15 * stride for capacity=12; at 16 * stride for 13.
        let boundary = Plan::for_layers((8, 8), 12, &artificial, u64::MAX, K).unwrap();
        assert_eq!(boundary.uniforms_bytes, 1_u64 << 32);
        assert!(matches!(
            Plan::for_layers((8, 8), 13, &artificial, u64::MAX, K),
            Err(HybridError::Limits("dynamic uniform offset out of range"))
        ));
    }
    fn read_words(d: &Device, q: &Queue, source: &Buffer, offset: u64, count: u64) -> Vec<u32> {
        let dest = d.create_buffer(&BufferDescriptor {
            label: None,
            size: count * 4,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut e = d.create_command_encoder(&Default::default());
        e.copy_buffer_to_buffer(source, offset, &dest, 0, count * 4);
        q.submit([e.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        dest.slice(..).map_async(MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        d.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let slice = dest.slice(..).get_mapped_range().unwrap();
        slice
            .chunks_exact(4)
            .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
            .collect()
    }
    fn words(v: &[u32]) -> Vec<u8> {
        v.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    // Distinct shader invocations write neighboring packed lanes with pre-filled
    // hostile storage, then production rank sorts equal-depth ties across the
    // 255/256 and 65,535/65,536 boundaries. The CPU oracle knows no packing code.
    fn verify_packed_ids_on_device(d: &Device, q: &Queue) {
        let cs = ShaderStages::COMPUTE;
        let layout = d.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("parallel compact gather oracle"),
            entries: &[storage(0, cs, false, 4), storage(1, cs, true, 8)],
        });
        let pl = d.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let module = d.create_shader_module(ShaderModuleDescriptor {
            label: Some("parallel gather: same slot writer as raster"),
            source: ShaderSource::Wgsl(concat!(
                "@group(0) @binding(0) var<storage, read_write> graphon_hybrid_slots: array<atomic<u32>>;\n",
                "@group(0) @binding(1) var<storage, read> input_keys: array<vec2u>;\n",
                "override ID_LANES: u32=1;\n",
                "@compute @workgroup_size(8) fn cs_parallel(@builtin(global_invocation_id) id: vec3u) {",
                "graphon_slot_write(id.x / 8u, id.x % 8u, 8u, ID_LANES, input_keys[id.x]);}\n",
                include_str!("../../../../shaders/hybrid_slot_storage.wgsl"),
            ).into()),
        });
        const PIXELS: u32 = 65;
        for (ids, ceiling) in [
            (IdWidth::Byte, 255),
            (IdWidth::Half, 65_535),
            (IdWidth::Word, 65_536),
        ] {
            let k = HybridKBuffer::with_ids(d, (PIXELS, 1), 1, DEFAULT_BUDGET, 8, ids).unwrap();
            let input = buf(
                d,
                "known depth/token",
                u64::from(PIXELS) * 8 * 8,
                BufferUsages::STORAGE | BufferUsages::COPY_DST,
            );
            let bindings = d.create_bind_group(&BindGroupDescriptor {
                label: None,
                layout: &layout,
                entries: &[
                    bind(0, k.slots.as_entire_binding()),
                    bind(1, input.as_entire_binding()),
                ],
            });
            let pipe = d.create_compute_pipeline(&ComputePipelineDescriptor {
                label: None,
                layout: Some(&pl),
                module: &module,
                entry_point: Some("cs_parallel"),
                compilation_options: PipelineCompilationOptions {
                    constants: &[("ID_LANES", f64::from(ids.lanes()))],
                    ..Default::default()
                },
                cache: None,
            });
            let draw = HybridDraw {
                primitive_base: ceiling,
                index_count: 3,
                instance_count: 1,
                ..Default::default()
            };
            k.upload(q, &[draw]).unwrap();
            if ids != IdWidth::Word {
                assert!(k
                    .upload(
                        q,
                        &[HybridDraw {
                            primitive_base: ceiling + 1,
                            ..draw
                        }]
                    )
                    .is_err());
            }
            q.write_buffer(&k.slots, 0, &vec![0xff; k.slots.size() as usize]);
            let stride = (8 + 8 / ids.lanes()) as usize;
            for invert in [false, true] {
                let mut keys = Vec::new();
                let mut expected = Vec::new();
                for pixel in 0..PIXELS {
                    let mut row = Vec::new();
                    for lane in 0..8 {
                        let top = match lane {
                            0 => ceiling,
                            1 => ceiling - 1,
                            2 => 255,
                            3 => 0,
                            _ => (pixel * 17 + lane) % ceiling,
                        };
                        let id = if invert { ceiling - top } else { top };
                        let depth = match lane % 3 {
                            0 => 0.75f32.to_bits(),
                            1 => 0.25f32.to_bits(),
                            _ => 0.75f32.to_bits() + 1,
                        };
                        keys.extend([depth, id]);
                        row.push((depth, id));
                    }
                    row.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
                    expected.extend(row);
                }
                q.write_buffer(&input, 0, &words(&keys));
                q.write_buffer(&k.counters, 16, &words(&vec![8; PIXELS as usize]));
                let mut e = d.create_command_encoder(&Default::default());
                {
                    let mut pass = e.begin_compute_pass(&Default::default());
                    pass.set_pipeline(&pipe);
                    pass.set_bind_group(0, &bindings, &[]);
                    pass.dispatch_workgroups(PIXELS, 1, 1);
                }
                k.resolve(&mut e, &input, &[draw]);
                q.submit([e.finish()]);
                let raw = read_words(d, q, &k.slots, 0, k.slots.size() / 4);
                for (i, &key) in expected.iter().enumerate() {
                    let base = (i / 8) * stride;
                    let slot = i % 8;
                    let actual = if ids == IdWidth::Word {
                        (raw[base + 2 * slot], raw[base + 2 * slot + 1])
                    } else {
                        let lanes = ids.lanes() as usize;
                        (
                            raw[base + slot],
                            (raw[base + 8 + slot / lanes]
                                >> ((slot % lanes) * ids.bits() as usize))
                                & ids.max_id(),
                        )
                    };
                    assert_eq!(
                        actual,
                        key,
                        "{ids:?} pixel={} slot={slot} invert={invert}",
                        i / 8
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "requires a hardware Vulkan adapter"]
    fn kbuffer_gpu_ranks_depth_and_stable_ties_and_selects_only_one_frame_path() {
        let instance = Instance::new(InstanceDescriptor {
            backends: Backends::VULKAN,
            ..InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .unwrap();
        assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
        let (d, q) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
            required_limits: graphon_gfx::desktop_limits(&adapter),
            required_features: Features::PRIMITIVE_INDEX,
            ..Default::default()
        }))
        .unwrap();
        let k = HybridKBuffer::new(&d, (9, 1), 2, DEFAULT_BUDGET).unwrap();
        let draws = [
            HybridDraw {
                primitive_base: 0,
                index_count: 9,
                first_index: 0,
                instance_count: 1,
                source_args_offset: None,
            },
            HybridDraw {
                primitive_base: 3,
                index_count: 12,
                first_index: 19,
                instance_count: 7,
                source_args_offset: Some(4),
            },
        ];
        let cull = d.create_buffer(&BufferDescriptor {
            label: None,
            size: 24,
            usage: BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // GPU-generated cull record deliberately differs from the static mesh record.
        q.write_buffer(&cull, 4, &words(&[6, 1, 7, 0, 0]));
        assert!(matches!(
            HybridKBuffer::new(&d, (9, 1), 2, 1),
            Err(HybridError::Budget { .. })
        ));
        let no_feature =
            pollster::block_on(adapter.request_device(&DeviceDescriptor::default())).unwrap();
        assert!(matches!(
            HybridKBuffer::new(&no_feature.0, (9, 1), 2, DEFAULT_BUDGET),
            Err(HybridError::Unsupported(_))
        ));
        drop(no_feature);
        // Vertex storage is an optional faster tier, not a minimum for base Hybrid.
        let mut low_limits = graphon_gfx::desktop_limits(&adapter);
        low_limits.max_bindings_per_bind_group = 5;
        let (limited, _) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
            required_limits: low_limits,
            required_features: Features::PRIMITIVE_INDEX,
            ..Default::default()
        }))
        .unwrap();
        let base_only = HybridKBuffer::new(&limited, (9, 1), 2, DEFAULT_BUDGET).unwrap();
        assert!(base_only.direct_group.is_none());
        drop((base_only, limited));
        assert!(
            k.direct_group.is_some(),
            "direct group expected on physical desktop test device"
        );
        k.upload(&q, &draws).unwrap();
        let constants_base = k.draw_capacity as u64 * u64::from(k.stride);
        let offsets = k.draw_uniform_offsets(1, K - 1);
        assert_eq!(
            read_words(&d, &q, &k.uniforms, u64::from(offsets[0]), 4),
            [3, 9, 1, K]
        );
        assert_eq!(
            read_words(
                &d,
                &q,
                &k.uniforms,
                constants_base + u64::from(offsets[1]),
                4
            ),
            [K - 1, K, 1, 0]
        );
        // Reusing the CPU metadata must not bypass real GPU culling input in resolve.
        k.upload(&q, &draws).unwrap();
        for (frame, over) in [false, true, false].into_iter().enumerate() {
            let mut clear = d.create_command_encoder(&Default::default());
            k.clear(&mut clear);
            q.submit([clear.finish()]);
            q.write_buffer(
                &k.counters,
                16,
                &words(&[3, 1, 0, 0, 0, 0, 0, 0, if over { K + 1 } else { 0 }]),
            );
            let a = 0.1f32.to_bits();
            let b = 0.8f32.to_bits();
            let c = 0.5f32.to_bits();
            q.write_buffer(&k.slots, 0, &words(&[a, 3, b, 7, b, 1, 0, 0, c, 0]));
            let mut encoder = d.create_command_encoder(&Default::default());
            k.resolve(&mut encoder, &cull, &draws);
            k.record_stats(&mut encoder, frame as u64);
            q.submit([encoder.finish()]);
            let header = read_words(&d, &q, &k.counters, 0, 4);
            assert_eq!(
                header,
                [
                    u32::from(over),
                    if over { K + 1 } else { 3 },
                    u32::from(over),
                    0
                ]
            );
            let stats = k.last_stats().unwrap();
            assert_eq!(stats.frame, frame as u64);
            assert_eq!(
                (stats.overflow, stats.max_count, stats.overflow_pixels),
                (over, header[1], header[2])
            );
            if !over {
                let ranked = read_words(&d, &q, &k.slots, 0, 16);
                assert_eq!(&ranked[..6], &[b, 1, b, 7, a, 3]);
                assert_eq!(&ranked[8..10], &[c, 0]);
            }
            for rank in [None, Some(0), Some(1), Some(2), Some(3)] {
                let active = match rank {
                    None => over,
                    Some(r) => !over && r >= 1,
                };
                let got = read_words(&d, &q, &k.indirect, k.draw_offset(1, rank), 5);
                assert_eq!(got[1], u32::from(active), "rank {rank:?} overflow {over}");
                if active {
                    assert_eq!(got, [6, 1, 7, 0, 0]);
                }
                let full = read_words(&d, &q, &k.indirect, k.fullscreen_offset(rank), 4);
                assert_eq!(full[0] * full[1], if active { 3 } else { 0 });
            }
        }
        // Preserve the actual zero instance count from the GPU culler even in an enabled bank.
        q.write_buffer(&cull, 8, &words(&[0]));
        let mut enc = d.create_command_encoder(&Default::default());
        k.resolve(&mut enc, &cull, &draws);
        q.submit([enc.finish()]);
        assert_eq!(
            read_words(&d, &q, &k.source_args, INDEXED_ARGS, 5),
            [6, 0, 7, 0, 0]
        );
        assert_eq!(
            read_words(&d, &q, &k.indirect, k.fullscreen_offset(Some(K - 1)), 4),
            [3, 1, 0, 0]
        );
        assert_eq!(
            read_words(&d, &q, &k.indirect, k.draw_offset(1, Some(K - 1)), 5),
            [6, 0, 7, 0, 0]
        );
        q.write_buffer(&cull, 8, &words(&[1]));
        let k8 = HybridKBuffer::new_with_k(&d, (9, 1), 2, DEFAULT_BUDGET, MAX_K).unwrap();
        assert_eq!(k8.layers, 8);
        k8.upload(&q, &draws).unwrap();
        let depths: Vec<_> = (0..8u32)
            .flat_map(|i| [((i + 1) as f32 / 10.).to_bits(), 100 + i])
            .collect();
        for n in [5, 8, 9, 1u32] {
            let mut clear = d.create_command_encoder(&Default::default());
            k8.clear(&mut clear);
            q.submit([clear.finish()]);
            q.write_buffer(&k8.counters, 16, &words(&[n]));
            q.write_buffer(&k8.slots, 0, &words(&depths));
            let mut e = d.create_command_encoder(&Default::default());
            k8.resolve(&mut e, &cull, &draws);
            q.submit([e.finish()]);
            let over = n > MAX_K;
            assert_eq!(
                read_words(&d, &q, &k8.counters, 0, 4),
                [u32::from(over), n, u32::from(over), 0]
            );
            for bank in std::iter::once(None).chain((0..MAX_K).map(Some)) {
                let active = bank.map_or(over, |r| !over && r + n >= MAX_K);
                let out = read_words(&d, &q, &k8.indirect, k8.draw_offset(1, bank), 5);
                assert_eq!(out[1], u32::from(active), "K8 n={n} bank={bank:?}");
                assert_eq!(
                    read_words(&d, &q, &k8.indirect, k8.fullscreen_offset(bank), 4)[1],
                    u32::from(active)
                );
            }
            if !over {
                let ranked = read_words(&d, &q, &k8.slots, 0, 16);
                for i in 0..n as usize {
                    let j = n as usize - 1 - i;
                    assert_eq!(&ranked[2 * i..2 * i + 2], &depths[2 * j..2 * j + 2]);
                }
            }
        }
        verify_packed_ids_on_device(&d, &q);
        println!(
            "adapter={} K4/K8 hardware, ties, actual cull args and 5/8/9 overflow/recovery verified",
            adapter.get_info().name
        );
    }
}
