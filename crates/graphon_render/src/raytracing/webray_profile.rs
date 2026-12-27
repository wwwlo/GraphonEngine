//! Pass-boundary GPU timestamps for the actual G-buffer WebRay estimator.
//! The default megakernel remains the shipping path. Never infer timings
//! inside that dispatch from another renderer or from CPU encoding time.
use crate::{resources::FrameResources, stage::FrameContext};
use graphon_runtime_config::Key as RuntimeKey;
use std::sync::{atomic::Ordering, Mutex, OnceLock};
const PATHS: u32 = 4;
const INTERSECTIONS: u32 = 4;
const STAMPS: u32 = PATHS * (1 + 2 * INTERSECTIONS) + 2; // reduction and temporal resolve
const PROXY_SPLIT_STAMPS: u32 = STAMPS + PATHS * INTERSECTIONS;
const PATH_BYTES: u64 = 80;
const HIT_BYTES: u64 = 96;
const MAX_SCRATCH: u64 = 256 << 20;
const ENTRIES: [&str; 7] = [
    "wr_first",
    "wr_next",
    "wr_intersect",
    "wr_shade",
    "wr_reduce",
    "wr_proxy_geometry",
    "wr_proxy_resolve",
];
const WGSL: &str = include_str!("../../../../shaders/webray_profile.wgsl");
const BASE: &str = include_str!("../../../../shaders/pathtrace.wgsl");

pub(crate) struct Runtime {
    pub(crate) requested: bool,
    pub(crate) adaptive_requested: bool,
    pub(crate) reuse_requested: bool,
    pub(crate) audit_page: &'static str,
    pub(crate) audit_export: Option<crate::profiler_audit::AuditReducer>,
    proxy_breakdown: bool,
    compatible: bool,
    device: wgpu::Device,
    variants: [OnceLock<Result<Pipelines, String>>; 2],
    scratch: Mutex<Option<Scratch>>,
}
impl Runtime {
    pub fn new(device: &wgpu::Device) -> Self {
        let audit_page = crate::profiler_export::audit_page_from_env();
        Self {
            requested: RuntimeKey::WebrayProfile.enabled(),
            adaptive_requested: RuntimeKey::GiAdaptive.enabled(),
            reuse_requested: RuntimeKey::TransportReuse.enabled(),
            audit_page,
            audit_export: crate::profiler_audit::AuditReducer::new(device, audit_page),
            proxy_breakdown: RuntimeKey::WebrayProxyBreakdown.enabled(),
            compatible: !RuntimeKey::TransportReuse.enabled()
                && !RuntimeKey::GiAdaptive.enabled()
                && !RuntimeKey::PathAudit.externally_present()
                && RuntimeKey::PathAudit.text() == "off",
            device: device.clone(),
            variants: Default::default(),
            scratch: Default::default(),
        }
    }
    pub fn capture_audit(&self, ctx: &mut FrameContext) {
        if let Some(reducer) = &self.audit_export {
            let status = if ctx.resources.rt.size != ctx.target_size {
                "invalid_range"
            } else {
                reducer.encode(
                    &self.device,
                    ctx.encoder,
                    &ctx.resources.pt_sample,
                    ctx.target_size,
                    ctx.frame_index,
                )
            };
            if let Some(context) = ctx.report.webray_context.as_mut() {
                context.audit_capture = status;
            }
        }
    }

    /// Reserve all query pairs atomically so concurrent encoders cannot leave
    /// half a breakdown reported as complete. Last pair times the real resolve.
    pub fn encode<'a>(&self, ctx: &mut FrameContext<'a>) -> Result<ResolveStamp<'a>, &'static str> {
        if !self.requested {
            return Err("");
        }
        if !self.compatible {
            ctx.note_pass("WebRay detail unavailable: reuse/adaptive/audit active; fused trace");
            return Err("reuse_adaptive_or_audit");
        }
        let Some(timer) = ctx.gpu_timer else {
            ctx.note_pass(
                "WebRay detail unavailable: GPU timestamps disabled/unsupported; fused trace",
            );
            return Err("no_timestamps");
        };
        let (w, h) = ctx.target_size;
        let pixels = u64::from(w) * u64::from(h);
        if !fits(pixels, &self.device.limits()) || ctx.resources.rt.size != (w, h) {
            ctx.note_pass("WebRay detail unavailable: scratch/target limit; fused trace");
            return Err("scratch_or_target_limit");
        }
        let triangles = ctx.snapshot.ray_backend.uses_triangles();
        let proxy_breakdown = self.proxy_breakdown && !triangles;
        let stamps = if proxy_breakdown {
            PROXY_SPLIT_STAMPS
        } else {
            STAMPS
        };
        let pipeline = self.variants[usize::from(triangles)].get_or_init(|| {
            let result = Pipelines::new(&self.device, ctx.resources, triangles, proxy_breakdown);
            if let Err(e) = &result {
                log::warn!("WebRay profile unavailable: {e}");
            }
            result
        });
        let Ok(p) = pipeline else {
            ctx.note_pass("WebRay detail unavailable: pipeline validation; fused trace");
            return Err("pipeline_validation");
        };
        let Ok(mut next) = timer
            .cursor
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |i| {
                i.checked_add(stamps * 2).filter(|n| *n <= timer.capacity)
            })
        else {
            ctx.note_pass("WebRay detail unavailable: timestamp capacity; fused trace");
            return Err("timestamp_capacity");
        };
        let mut locked = self.scratch.lock().expect("WebRay profiler scratch");
        if locked.as_ref().map(|s| s.pixels) != Some(pixels) {
            *locked = Some(Scratch::new(&self.device, pixels));
        }
        let group = p.group(
            &self.device,
            ctx.resources,
            locked.as_ref().expect("WebRay scratch"),
        );
        let mut dispatch = |stage: usize, label: String| {
            let index = next;
            next += 2;
            ctx.report.note_pass_gpu(label.clone(), Some(index / 2));
            let mut pass = ctx
                .encoder
                .begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some(&label),
                    timestamp_writes: Some(stamp(timer.query_set, index)),
                });
            pass.set_pipeline(&p.pipelines[stage]);
            pass.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
            pass.set_bind_group(1, &group, &[]);
            if let Some(native) = &ctx.resources.native_rt {
                pass.set_bind_group(2, &native.group, &[]);
            }
            pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
        };
        for path in 0..PATHS {
            dispatch(usize::from(path != 0), format!("WebRay raygen path {path}"));
            for bounce in 0..INTERSECTIONS {
                if proxy_breakdown {
                    dispatch(
                        5,
                        format!("WebRay proxy_geometry path {path} bounce {bounce}"),
                    );
                    dispatch(
                        6,
                        format!("WebRay proxy_hit_resolve path {path} bounce {bounce}"),
                    );
                } else {
                    dispatch(2, format!("WebRay traversal path {path} bounce {bounce}"));
                }
                dispatch(3, format!("WebRay shading path {path} bounce {bounce}"));
            }
        }
        dispatch(4, "WebRay sample reduction".into());
        Ok(ResolveStamp {
            query: timer.query_set,
            index: next,
            proxy_breakdown,
        })
    }
}
pub(crate) struct ResolveStamp<'a> {
    query: &'a wgpu::QuerySet,
    index: u32,
    pub(crate) proxy_breakdown: bool,
}
impl<'a> ResolveStamp<'a> {
    pub fn begin(self, ctx: &mut FrameContext<'a>) -> wgpu::ComputePassTimestampWrites<'a> {
        ctx.report
            .note_pass_gpu("WebRay accumulation", Some(self.index / 2));
        stamp(self.query, self.index)
    }
}
fn stamp(query_set: &wgpu::QuerySet, index: u32) -> wgpu::ComputePassTimestampWrites<'_> {
    wgpu::ComputePassTimestampWrites {
        query_set,
        beginning_of_pass_write_index: Some(index),
        end_of_pass_write_index: Some(index + 1),
    }
}
fn fits(pixels: u64, l: &wgpu::Limits) -> bool {
    let limit = l
        .max_buffer_size
        .min(u64::from(l.max_storage_buffer_binding_size));
    pixels > 0 && pixels <= MAX_SCRATCH / (PATH_BYTES + HIT_BYTES) && pixels <= limit / HIT_BYTES
}
struct Scratch {
    pixels: u64,
    paths: wgpu::Buffer,
    hits: wgpu::Buffer,
}
impl Scratch {
    fn new(device: &wgpu::Device, pixels: u64) -> Self {
        let buffer = |label, stride| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: pixels * stride,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        };
        Self {
            pixels,
            paths: buffer("WebRay profiler paths", PATH_BYTES),
            hits: buffer("WebRay profiler hits", HIT_BYTES),
        }
    }
}
struct Pipelines {
    layout: wgpu::BindGroupLayout,
    pipelines: Vec<wgpu::ComputePipeline>,
}
impl Pipelines {
    fn new(
        device: &wgpu::Device,
        r: &FrameResources,
        triangles: bool,
        proxy_breakdown: bool,
    ) -> Result<Self, String> {
        use wgpu::*;
        let guard = device.push_error_scope(ErrorFilter::Validation);
        let storage = |binding, read_only| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let tex = |binding, sample_type| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::COMPUTE,
            ty: BindingType::Texture {
                sample_type,
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let float = TextureSampleType::Float { filterable: false };
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("WebRay detailed profiler"),
            entries: &[
                crate::resources::sky_layout(ShaderStages::COMPUTE)[0],
                crate::resources::sky_layout(ShaderStages::COMPUTE)[1],
                tex(3, TextureSampleType::Depth),
                tex(4, float),
                tex(5, float),
                storage(6, false),
                storage(9, true),
                storage(31, false),
                storage(32, false),
            ],
        });
        let native = r.native_rt.as_ref();
        let layouts = crate::raytracing::hardware::trace_layouts(
            &r.bgl_frame_compute,
            &layout,
            native.map(|n| &n.layout),
        );
        let pl = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("WebRay detailed profiler"),
            bind_group_layouts: &layouts,
            immediate_size: 0,
        });
        let mut src = crate::resources::resolve_ray_source(BASE, triangles);
        src.push_str(WGSL);
        if triangles && native.is_some() {
            src = crate::resources::native_ray_source(src);
        }
        let src = crate::resources::ray_material_source(device, src);
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("WebRay staged GI"),
            source: ShaderSource::Wgsl(src.into()),
        });
        let pipelines = ENTRIES
            .into_iter()
            .take(if proxy_breakdown { ENTRIES.len() } else { 5 })
            .map(|entry| {
                device.create_compute_pipeline(&ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: Some(&pl),
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
            })
            .collect();
        if let Some(e) = crate::resources::captured_validation_error(device, guard) {
            return Err(e);
        }
        Ok(Self { layout, pipelines })
    }
    fn group(&self, d: &wgpu::Device, r: &FrameResources, s: &Scratch) -> wgpu::BindGroup {
        use wgpu::{BindGroupEntry as E, BindingResource::TextureView as V};
        d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("WebRay G-buffer / paths"),
            layout: &self.layout,
            entries: &[
                crate::resources::sky_entries(r.sky_env_binding(), &r.linear_sampler)[0].clone(),
                crate::resources::sky_entries(r.sky_env_binding(), &r.linear_sampler)[1].clone(),
                E {
                    binding: 3,
                    resource: V(&r.rt.depth),
                },
                E {
                    binding: 4,
                    resource: V(&r.rt.gbuffer0),
                },
                E {
                    binding: 5,
                    resource: V(&r.rt.gbuffer1),
                },
                E {
                    binding: 6,
                    resource: r.pt_sample.as_entire_binding(),
                },
                E {
                    binding: 9,
                    resource: r.gi_proxy_buffer.as_entire_binding(),
                },
                E {
                    binding: 31,
                    resource: s.paths.as_entire_binding(),
                },
                E {
                    binding: 32,
                    resource: s.hits.as_entire_binding(),
                },
            ],
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn webray_profile_stages_validate_proxy_software_and_native() {
        for (triangles, native) in [(false, false), (true, false), (true, true)] {
            let mut src = crate::resources::resolve_ray_source(BASE, triangles);
            src.push_str(WGSL);
            if native {
                src = crate::resources::native_ray_source(src);
            }
            let module = naga::front::wgsl::parse_str(&src)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&src)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .expect("WebRay staged shader");
            for entry in ENTRIES {
                assert!(module.entry_points.iter().any(|e| e.name == entry));
            }
            assert!(src.contains(&format!("const PT_INDIRECT_RAYS: u32 = {PATHS}u;")));
            assert!(src.contains(&format!("const MAX_BOUNCES: u32 = {INTERSECTIONS}u;")));
        }
    }
    #[test]
    fn webray_profile_scratch_and_query_budget_are_bounded() {
        let l = wgpu::Limits::default();
        assert!(fits(1280 * 720, &l));
        assert!(!fits(0, &l));
        assert!(!fits(3840 * 2160, &l));
        assert_eq!(STAMPS, 38);
        assert_eq!(PROXY_SPLIT_STAMPS, 54);
    }
}
