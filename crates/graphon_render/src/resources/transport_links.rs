//! Optional diffuse-GI link history. The first W*H float4s remain raw PT samples.
//! A bounded suffix uses the same storage binding (no extra per-stage slots).
use super::pt_accum_size;
use graphon_runtime_config::Key as RuntimeKey;
use std::sync::atomic::{AtomicBool, Ordering};
use wgpu::util::DeviceExt;
use wgpu::{Buffer, BufferDescriptor, BufferUsages, Device};

/// Host bookkeeping for invalidation only: accumulation and lookup remain on GPU.
pub(crate) struct History {
    pub lighting: u64,
    pub geometry: u64,
    pub frame: u64,
    pub forward: glam::Vec3,
}

const TILE: u32 = 8;
const OWNERS: u64 = 4;
const RECORD: u64 = 7 * 16;
const MAX_TAIL: u64 = 32 * 1024 * 1024;

fn source_count(size: (u32, u32)) -> u64 {
    u64::from(size.0.div_ceil(TILE)) * u64::from(size.1.div_ceil(TILE)) * OWNERS
}

fn tail_bytes(size: (u32, u32)) -> u64 {
    // Two banks of records and two hash buckets (4 bytes per one) per record.
    16 + source_count(size) * 2 * (RECORD + 8)
}

fn capacity(size: (u32, u32), limit: u64, enable: bool) -> u64 {
    let base = pt_accum_size(size);
    let tail = tail_bytes(size);
    if enable && tail <= MAX_TAIL && base.saturating_add(tail) <= limit {
        base + tail
    } else {
        base
    }
}

pub(crate) fn adaptive_enabled() -> bool {
    RuntimeKey::GiAdaptive.enabled()
}

// Two banks, three vec4s per pixel. Never create an oversized storage binding.
// Keep this path mutually exclusive with the independent hashed endpoint cache.
fn adaptive_capacity(size: (u32, u32), limit: u64) -> u64 {
    let base = pt_accum_size(size);
    let tail = base.saturating_mul(6).saturating_add(16);
    if tail <= 192 * 1024 * 1024 && base.saturating_add(tail) <= limit {
        base + tail
    } else {
        base
    }
}

pub(crate) fn new_sample(device: &Device, size: (u32, u32)) -> Buffer {
    let limits = device.limits();
    let enable = RuntimeKey::TransportReuse.enabled();
    let diag = RuntimeKey::TransportDiagnostics.enabled();
    let limit = limits
        .max_buffer_size
        .min(u64::from(limits.max_storage_buffer_binding_size));
    let bytes = if adaptive_enabled() {
        adaptive_capacity(size, limit)
    } else {
        capacity(size, limit, enable)
    };
    let mut usage = BufferUsages::STORAGE;
    if bytes > pt_accum_size(size) {
        usage |= BufferUsages::COPY_DST;
    }
    if diag {
        usage |= BufferUsages::COPY_SRC;
    }
    device.create_buffer(&BufferDescriptor {
        label: Some("pt sample + optional transport links"),
        size: bytes,
        usage,
        mapped_at_creation: false,
    })
}

/// No extra bindings in ray-traversal pipelines. One publish pass creates a
/// deterministic destination index; all consumers remain GPU resident.
pub(crate) struct Publisher {
    pipeline: wgpu::ComputePipeline,
    group: wgpu::BindGroup,
    sources: u32,
    start: u64,
    bank_bytes: u64,
    enabled: AtomicBool,
}

impl Publisher {
    pub fn new(device: &Device, sample: &Buffer, size: (u32, u32)) -> Option<Self> {
        let front = pt_accum_size(size);
        if adaptive_enabled() || sample.size() == front {
            return None;
        }
        let sources = u32::try_from(source_count(size)).ok()?;
        let slots = sources * 2;
        let values = [u32::try_from(front / 16).ok()?, sources, slots, 0];
        let bytes: Vec<u8> = values.into_iter().flat_map(u32::to_le_bytes).collect();
        let info = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("PT link publish dimensions"),
            contents: &bytes,
            usage: BufferUsages::UNIFORM,
        });
        let src =
            super::resolve_imports(include_str!("../../../../shaders/transport_publish.wgsl"));
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("PT link publish"),
            source: wgpu::ShaderSource::Wgsl(src.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("PT link publish"),
            layout: None,
            module: &module,
            entry_point: Some("publish"),
            compilation_options: Default::default(),
            cache: None,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("PT link publish"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: sample.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: info.as_entire_binding(),
                },
            ],
        });
        Some(Self {
            pipeline,
            group,
            sources,
            start: front + 16 + u64::from(sources) * 2 * RECORD,
            bank_bytes: u64::from(slots) * 4,
            enabled: AtomicBool::new(false),
        })
    }

    pub fn set_enabled(&self, yes: bool) {
        self.enabled.store(yes, Ordering::Relaxed);
    }
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }
    pub fn publish(&self, ctx: &mut crate::stage::FrameContext) {
        let r = ctx.resources;
        let bank = ctx.frame_index % 2;
        ctx.encoder.clear_buffer(
            &r.pt_sample,
            self.start + bank * self.bank_bytes,
            Some(self.bank_bytes),
        );
        let stamp = ctx.gpu_stamp_compute("transport link publish");
        let mut pass = ctx
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("transport link publish"),
                timestamp_writes: stamp,
            });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.dispatch_workgroups(self.sources.div_ceil(64), 1, 1);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adaptive_double_bank_is_bounded_and_independent() {
        let size = (9, 7);
        let base = pt_accum_size(size);
        let bytes = 7 * base + 16;
        assert_eq!(adaptive_capacity(size, bytes), bytes);
        assert_eq!(adaptive_capacity(size, bytes - 1), base);
        assert_eq!(
            adaptive_capacity((3840, 2160), u64::MAX),
            pt_accum_size((3840, 2160))
        );
    }

    #[test]
    fn bounded_and_edge_tile_allocation() {
        let size = (9, 7);
        let base = pt_accum_size(size);
        let enabled = base + 16 + 2 * 2 * OWNERS * (RECORD + 8);
        assert_eq!(capacity(size, enabled, true), enabled);
        assert_eq!(capacity(size, enabled - 1, true), base);
        assert_eq!(capacity(size, u64::MAX, false), base);
        assert_eq!(
            capacity((3840, 2160), u64::MAX, true),
            pt_accum_size((3840, 2160))
        );
    }
}

#[cfg(test)]
#[path = "transport_links_gpu_test.rs"]
mod gpu_test;
