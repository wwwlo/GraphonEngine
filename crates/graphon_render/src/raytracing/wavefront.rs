//! Bounded wavefront path tracing. Per-pixel RNG and transport state survive
//! bucket sorting; GPU indirect dispatches only visit compacted active rays.
use crate::resources::FrameResources;
use crate::stage::FrameContext;
use graphon_runtime_config::Key as RuntimeKey;
use wgpu::util::DeviceExt;

const MAX_TILE: u32 = 131_072;
const SHADOWS_PER_PATH: u64 = 33;
const QUEUE_BYTES_PER_PATH: u64 = (SHADOWS_PER_PATH + 1) * 4;
const PATH_BYTES: u64 = 80;
const HIT_BYTES: u64 = 96;
const CONTROL_PREFIX_BYTES: u64 = 330 * 4;
const VALIDATION_OFFSET: u64 = CONTROL_PREFIX_BYTES;
const CONTROL_FIXED_BYTES: u64 = 334 * 4;
const ARGS_OFFSET: u64 = 256 * 4;
const SHADOW_ARGS_OFFSET: u64 = 326 * 4;
const LAST_BOUNCE: u32 = 4;
const ENTRY_POINTS: [&str; 11] = [
    "wf_generate",
    "wf_histogram",
    "wf_prefix",
    "wf_scatter",
    "wf_intersect",
    "wf_shadow_histogram",
    "wf_shadow_prefix",
    "wf_shadow_scatter",
    "wf_shadow_trace",
    "wf_shade",
    "wf_validate",
];

pub(crate) fn enabled() -> bool {
    RuntimeKey::RtWavefront.enabled()
}

fn validation_enabled() -> bool {
    RuntimeKey::RtWavefrontValidate.enabled()
}

pub(crate) struct WavefrontRuntime {
    device: wgpu::Device,
    state: std::sync::Mutex<Option<Result<Wavefront, String>>>,
}

impl WavefrontRuntime {
    pub fn new(device: &wgpu::Device) -> Self {
        Self {
            device: device.clone(),
            state: Default::default(),
        }
    }

    pub fn validation_buffer(&self) -> Option<(wgpu::Buffer, u64)> {
        if !validation_enabled() {
            return None;
        }
        let state = self.state.lock().ok()?;
        let wavefront = state.as_ref()?.as_ref().ok()?;
        Some((wavefront.control.clone(), VALIDATION_OFFSET))
    }

    pub fn encode(&self, ctx: &mut FrameContext) -> bool {
        if !enabled() || !ctx.snapshot.ray_backend.uses_triangles() {
            return false;
        }
        let mut state = self.state.lock().expect("wavefront state");
        let compiled = state.get_or_insert_with(|| {
            let result = Wavefront::new(&self.device, ctx.resources);
            if let Err(error) = &result {
                log::warn!("Wavefront PT unavailable: {error}; using megakernel");
            }
            result
        });
        let Ok(wavefront) = compiled else {
            return false;
        };
        let (w, h) = ctx.target_size;
        let Some(pixels) = w.checked_mul(h) else {
            return false;
        };
        if pixels == 0 || u64::from(pixels) * 16 > ctx.resources.pt_sample.size() {
            return false;
        }
        ctx.note_pass("pathtrace wavefront");
        wavefront.encode(&self.device, ctx.encoder, ctx.resources, w, h, pixels);
        true
    }
}

struct Wavefront {
    layout: wgpu::BindGroupLayout,
    pipelines: Vec<wgpu::ComputePipeline>,
    paths: wgpu::Buffer,
    hits: wgpu::Buffer,
    queue: wgpu::Buffer,
    control: wgpu::Buffer,
    indirect: wgpu::Buffer,
    capacity: u32,
}

fn tile_capacity(limits: &wgpu::Limits) -> u32 {
    let limit = u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size);
    u64::from(MAX_TILE)
        .min(limit / QUEUE_BYTES_PER_PATH)
        .min(limit.saturating_sub(CONTROL_FIXED_BYTES) / 8)
        .min(u64::from(limits.max_compute_workgroups_per_dimension) * 64 / SHADOWS_PER_PATH)
        as u32
}

fn storage_entry(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

impl Wavefront {
    fn new(device: &wgpu::Device, resources: &FrameResources) -> Result<Self, String> {
        let limits = device.limits();
        let capacity = tile_capacity(&limits);
        let native = resources.native_rt.as_ref();
        if capacity < 64
            || limits.max_storage_buffers_per_shader_stage < 6 + u32::from(native.is_some())
        {
            return Err("adapter storage/dispatch limits".into());
        }
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut entries = vec![storage_entry(6, false), storage_entry(9, true)];
        entries.extend(crate::resources::sky_layout(wgpu::ShaderStages::COMPUTE));
        entries.extend((31..=34).map(|binding| storage_entry(binding, false)));
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 35,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(32),
            },
            count: None,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("wavefront path state and queues"),
            entries: &entries,
        });
        let layouts = crate::raytracing::hardware::trace_layouts(
            &resources.bgl_frame_compute,
            &layout,
            native.map(|n| &n.layout),
        );
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("wavefront path tracer"),
            bind_group_layouts: &layouts,
            immediate_size: 0,
        });
        let mut source = crate::resources::resolve_ray_source(
            include_str!("../../../../shaders/pathtrace.wgsl"),
            true,
        );
        source.push_str(include_str!("../../../../shaders/pathtrace_wavefront.wgsl"));
        if native.is_some() {
            source = crate::resources::native_ray_source(source);
        }
        let source = crate::resources::ray_material_source(device, source);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("wavefront path tracer"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let entries = if validation_enabled() {
            &ENTRY_POINTS[..]
        } else {
            &ENTRY_POINTS[..10]
        };
        let pipelines = entries
            .iter()
            .map(|&entry| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: Some(&pipeline_layout),
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
            })
            .collect();
        if let Some(error) = crate::resources::captured_validation_error(device, guard) {
            return Err(error);
        }
        let buffer = |label, size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let storage = wgpu::BufferUsages::STORAGE;
        Ok(Self {
            layout,
            pipelines,
            capacity,
            paths: buffer("wavefront paths", u64::from(capacity) * PATH_BYTES, storage),
            hits: buffer("wavefront hits", u64::from(capacity) * HIT_BYTES, storage),
            queue: buffer(
                "wavefront compact ray indices",
                u64::from(capacity) * QUEUE_BYTES_PER_PATH,
                storage,
            ),
            control: buffer(
                "wavefront histogram and dispatch",
                CONTROL_FIXED_BYTES + u64::from(capacity) * 8,
                storage | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
            ),
            indirect: buffer(
                "wavefront indirect args",
                24,
                wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST,
            ),
        })
    }

    fn group(
        &self,
        device: &wgpu::Device,
        resources: &FrameResources,
        params: [u32; 8],
    ) -> wgpu::BindGroup {
        let bytes: Vec<_> = params.iter().flat_map(|x| x.to_ne_bytes()).collect();
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("wavefront tile/bounce"),
            contents: &bytes,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let buffers = [
            (6, &resources.pt_sample),
            (9, &resources.gi_proxy_buffer),
            (31, &self.paths),
            (32, &self.hits),
            (33, &self.queue),
            (34, &self.control),
            (35, &uniform),
        ];
        let mut entries: Vec<_> = buffers
            .into_iter()
            .map(|(binding, buffer)| wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            })
            .collect();
        entries.extend(crate::resources::sky_entries(
            resources.sky_env_binding(),
            &resources.linear_sampler,
        ));
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("wavefront tile/bounce resources"),
            layout: &self.layout,
            entries: &entries,
        })
    }

    fn dispatch(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        resources: &FrameResources,
        group: &wgpu::BindGroup,
        entry: usize,
        groups: Option<u32>,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some(ENTRY_POINTS[entry]),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipelines[entry]);
        pass.set_bind_group(0, resources.frame_group_compute(), &[]);
        pass.set_bind_group(1, group, &[]);
        if let Some(native) = &resources.native_rt {
            pass.set_bind_group(2, &native.group, &[]);
        }
        if let Some(groups) = groups {
            pass.dispatch_workgroups(groups, 1, 1);
        } else {
            pass.dispatch_workgroups_indirect(&self.indirect, if entry == 8 { 12 } else { 0 });
        }
    }

    fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        resources: &FrameResources,
        w: u32,
        h: u32,
        pixels: u32,
    ) {
        let sort = u32::from(RuntimeKey::RtRaySort.enabled());
        encoder.clear_buffer(&self.control, VALIDATION_OFFSET, Some(16));
        let mut first = 0;
        while first < pixels {
            let count = (pixels - first).min(self.capacity);
            let groups = count.div_ceil(64);
            for bounce in 0..=LAST_BOUNCE {
                let group = self.group(
                    device,
                    resources,
                    [w, h, first, count, sort, bounce, LAST_BOUNCE, 0],
                );
                if bounce == 0 {
                    self.dispatch(encoder, resources, &group, 0, Some(groups));
                }
                encoder.clear_buffer(&self.control, 0, Some(CONTROL_PREFIX_BYTES));
                self.dispatch(encoder, resources, &group, 1, Some(groups));
                self.dispatch(encoder, resources, &group, 2, Some(1));
                self.dispatch(encoder, resources, &group, 3, Some(groups));
                encoder.copy_buffer_to_buffer(&self.control, ARGS_OFFSET, &self.indirect, 0, 12);
                self.dispatch(encoder, resources, &group, 4, None);
                self.dispatch(encoder, resources, &group, 5, None);
                self.dispatch(encoder, resources, &group, 6, Some(1));
                self.dispatch(encoder, resources, &group, 7, None);
                encoder.copy_buffer_to_buffer(
                    &self.control,
                    SHADOW_ARGS_OFFSET,
                    &self.indirect,
                    12,
                    12,
                );
                self.dispatch(encoder, resources, &group, 8, None);
                self.dispatch(encoder, resources, &group, 9, None);
                if bounce == LAST_BOUNCE && self.pipelines.len() == 11 {
                    self.dispatch(encoder, resources, &group, 10, Some(groups));
                }
            }
            first += count;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wavefront_wgsl_validation() {
        let mut source =
            crate::resources::resolve_imports(include_str!("../../../../shaders/pathtrace.wgsl"));
        source.push_str(include_str!("../../../../shaders/pathtrace_wavefront.wgsl"));
        for native in [false, true] {
            let source = if native {
                crate::resources::native_ray_source(source.clone())
            } else {
                source.clone()
            };
            let module = naga::front::wgsl::parse_str(&source)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap();
        }
    }

    #[test]
    fn wavefront_queue_partition_contract() {
        for count in [0usize, 1, 63, 64, 65, 4097] {
            let keys: Vec<_> = (0..count)
                .filter(|i| i % 7 != 3)
                .map(|i| (i, (i * 73 + i / 3) % 128))
                .collect();
            let mut histogram = [0usize; 128];
            for &(_, key) in &keys {
                histogram[key] += 1;
            }
            let mut cursor = [0usize; 128];
            let mut total = 0;
            for (dst, n) in cursor.iter_mut().zip(histogram) {
                *dst = total;
                total += n;
            }
            let mut compact = vec![usize::MAX; total];
            for &(id, key) in keys.iter().rev() {
                compact[cursor[key]] = id;
                cursor[key] += 1;
            }
            assert!(compact
                .windows(2)
                .all(|p| { (p[0] * 73 + p[0] / 3) % 128 <= (p[1] * 73 + p[1] / 3) % 128 }));
            compact.sort_unstable();
            assert_eq!(compact, keys.iter().map(|p| p.0).collect::<Vec<_>>());
            let mut mask = [0u32; 2];
            for light in 0..33 {
                mask[light / 32] |= 1 << (light % 32);
            }
            assert_eq!(mask, [u32::MAX, 1]);
            assert_eq!(total.div_ceil(64), (keys.len() + 63) / 64);
        }
    }

    #[test]
    fn wavefront_capacity_contract() {
        let mut limits = wgpu::Limits::default();
        limits.max_storage_buffer_binding_size = 136 * 1000;
        assert_eq!(tile_capacity(&limits), 1000);
        limits.max_compute_workgroups_per_dimension = 330;
        assert_eq!(tile_capacity(&limits), 640);
    }
}
