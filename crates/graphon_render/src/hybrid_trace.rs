//! P0.4: batched GPU closest-hit queries against one packed terrain/analytic-proxy scene.
//! The caller owns resource publication; there is no readback, submit, or camera dependency.
use crate::bvh::ProxyBvhOptions;
use bytemuck::{Pod, Zeroable};
use graphon_sdf::clipmap::{ClipmapBindings, CLIPMAP_QUERY};
use std::sync::Mutex;
use wgpu::{util::DeviceExt, *};

pub use crate::bvh::ProxyBvhOptions as HybridBvhOptions;
const MAX_STEPS: u32 = 8;
const WORKGROUP: u32 = 64;

/// World space; direction must be unit length. The world-distance interval is (min,max].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct HybridRay {
    pub origin_min: [f32; 4],
    pub direction_max: [f32; 4],
}
/// t = -1 for a verified miss, -2 for invalid input/source. Normals face the ray origin.
/// ids = packed primitive, full scene object_id (low/high), field triangle index or MAX.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct HybridHit {
    pub position_t: [f32; 4],
    pub normal: [f32; 4],
    pub ids: [u32; 4],
    pub albedo_metal: [f32; 4],
    pub emissive_transmission: [f32; 4],
    pub ext: [f32; 4],
}
impl HybridHit {
    pub fn object_id(&self) -> Option<u64> {
        (self.position_t[3] >= 0.).then(|| u64::from(self.ids[1]) | (u64::from(self.ids[2]) << 32))
    }
}
/// Per-ray counts, available only in the explicitly instrumented variant.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct HybridDiagnostics {
    /// Nonempty terrain intervals, clip samples, wholly pruned intervals, exact refinements.
    pub steps: [u32; 4],
    /// Unavailable (outside/stale/nonresident), ambiguous, near/no progress, step budget.
    pub fallback: [u32; 4],
}
pub struct HybridScene<'a> {
    /// Validated, published packed geometry, BVH and its complete terrain payload/materials.
    pub(crate) proxies: &'a Buffer,
    /// Two uint32s per packed primitive, one exact u64 scene object ID (low, high).
    pub(crate) objects: &'a Buffer,
    /// Only a view of the same authoritative terrain source. Absent is exact, never empty.
    pub(crate) clipmap: Option<ClipmapBindings<'a>>,
    /// Independently derived from the exact published field, not from its optional cache.
    pub(crate) source_key: Option<u64>,
    pub(crate) layout: HybridBvhOptions,
}

impl<'a> HybridScene<'a> {
    pub fn proxies(&self) -> &'a Buffer {
        self.proxies
    }
    pub fn objects(&self) -> &'a Buffer {
        self.objects
    }
    pub fn without_clipmap(mut self) -> Self {
        self.clipmap = None;
        self
    }
    pub fn has_clipmap(&self) -> bool {
        self.clipmap.is_some()
    }
}

struct Program {
    pipe: ComputePipeline,
    io: BindGroupLayout,
    scene: BindGroupLayout,
    cache: Option<BindGroupLayout>,
}
type LastControl = Option<([u32; 4], Buffer)>;
pub struct HybridTraceBackend {
    layout: HybridBvhOptions,
    exact: Program,
    accelerated: Option<Program>,
    acceleration_error: Option<String>,
    diagnostic: bool,
    max_steps: u32,
    control: Mutex<LastControl>,
}

/// The exact winner, normal, optional certified stepping and refinement are shared by batch
/// queries and inline SSRTGI. Resource locations, per-use output and audit storage are not.
pub(crate) fn append_trace_library(out: &mut String, cache: bool) {
    out.push_str(include_str!("../../../shaders/hybrid_trace_policy.wgsl"));
    out.push('\n');
    if cache {
        out.push_str(CLIPMAP_QUERY);
        out.push('\n');
        out.push_str(include_str!("../../../shaders/hybrid_trace_cache.wgsl"));
    } else {
        out.push_str(include_str!(
            "../../../shaders/hybrid_trace_cache_disabled.wgsl"
        ));
    }
    out.push('\n');
    out.push_str(include_str!("../../../shaders/hybrid_trace_core.wgsl"));
    out.push('\n');
}

fn source(options: ProxyBvhOptions, cache: bool, diagnostic: bool) -> String {
    let proxies = include_str!("../../../shaders/proxies.wgsl");
    let mut out = String::from("const GE_TERRAIN_PROGRAM:bool=true;\n");
    out.push_str("@group(1) @binding(9) var<storage,read> proxies:array<vec4f>;\n");
    out.push_str("@group(0) @binding(2) var<uniform> hybrid_control:HybridControl;\n");
    out.push_str(if diagnostic {
        "fn hybrid_instrumented()->bool{return true;}\n"
    } else {
        "fn hybrid_instrumented()->bool{return false;}\n"
    });
    for line in options.specialize(proxies).lines() {
        let module = match line.trim() {
            "#import \"terrain_query.wgsl\"" => graphon_sdf::terrain::TERRAIN_QUERY,
            "#import \"proxy_trace_policy.wgsl\"" => continue, // shared kernel below
            _ => line,
        };
        out.push_str(module);
        out.push('\n');
    }
    append_trace_library(&mut out, cache);
    out.push_str(include_str!("../../../shaders/hybrid_trace.wgsl"));
    out.push('\n');
    out.push_str(if diagnostic { "@group(0) @binding(3) var<storage,read_write> hybrid_diag:array<HybridCounters>;\nfn hybrid_report(id:u32){hybrid_diag[id]=hybrid_work;}"}
                 else {"fn hybrid_report(id:u32){}"});
    out
}

fn program(
    d: &Device,
    opt: ProxyBvhOptions,
    cache: bool,
    diagnostic: bool,
) -> Result<Program, String> {
    let l = d.limits();
    let groups = if cache { 3 } else { 2 };
    let storages = 4 + u32::from(diagnostic) + if cache { 2 } else { 0 };
    if l.max_bind_groups < groups
        || l.max_storage_buffers_per_shader_stage < storages
        || l.max_uniform_buffers_per_shader_stage < 1 + u32::from(cache)
        || (cache && l.max_sampled_textures_per_shader_stage < 3)
        || l.max_compute_workgroup_size_x < WORKGROUP
        || l.max_compute_invocations_per_workgroup < WORKGROUP
        || l.max_bindings_per_bind_group <= 9
    {
        return Err("unsupported Hybrid Trace resource limits".into());
    }
    let internal = d.push_error_scope(ErrorFilter::Internal);
    let oom = d.push_error_scope(ErrorFilter::OutOfMemory);
    let validation = d.push_error_scope(ErrorFilter::Validation);
    let label = Some(if cache {
        "Hybrid Trace: clipmap + exact terrain/proxies"
    } else {
        "Hybrid Trace: exact terrain/proxies"
    });
    let shader = d.create_shader_module(ShaderModuleDescriptor {
        label,
        source: ShaderSource::Wgsl(source(opt, cache, diagnostic).into()),
    });
    let pipe = d.create_compute_pipeline(&ComputePipelineDescriptor {
        label,
        layout: None,
        module: &shader,
        entry_point: Some("hybrid_dispatch"),
        compilation_options: Default::default(),
        cache: None,
    });
    let errs = [validation, oom, internal].map(crate::resources::hybrid_kbuffer::error_in);
    for err in errs {
        if let Some(msg) = err.map_err(|_| "Hybrid Trace pipeline validation was not confirmed")? {
            return Err(msg);
        }
    }
    Ok(Program {
        io: pipe.get_bind_group_layout(0),
        scene: pipe.get_bind_group_layout(1),
        cache: cache.then(|| pipe.get_bind_group_layout(2)),
        pipe,
    })
}
fn buffer(binding: u32, b: &Buffer) -> BindGroupEntry<'_> {
    BindGroupEntry {
        binding,
        resource: b.as_entire_binding(),
    }
}
fn group(d: &Device, l: &BindGroupLayout, entries: &[BindGroupEntry<'_>]) -> BindGroup {
    d.create_bind_group(&BindGroupDescriptor {
        label: Some("Hybrid Trace resources"),
        layout: l,
        entries,
    })
}
impl HybridTraceBackend {
    pub fn new(
        device: &Device,
        options: HybridBvhOptions,
        diagnostics: bool,
    ) -> Result<Self, String> {
        let exact = program(device, options, false, diagnostics)?;
        let accelerated = program(device, options, true, diagnostics);
        let acceleration_error = accelerated.as_ref().err().cloned();
        Ok(Self {
            layout: options,
            exact,
            accelerated: accelerated.ok(),
            acceleration_error,
            diagnostic: diagnostics,
            max_steps: MAX_STEPS,
            control: Default::default(),
        })
    }
    /// Exact tracing is still usable on devices unable to bind all three clip levels.
    pub fn acceleration_error(&self) -> Option<&str> {
        self.acceleration_error.as_deref()
    }
    /// Optional QA override. A zero budget still performs exact triangle refinement.
    pub fn set_step_budget(&mut self, steps: u32) -> Result<(), String> {
        if steps > MAX_STEPS {
            return Err(format!("Hybrid Trace step budget is 0..={MAX_STEPS}"));
        }
        self.max_steps = steps;
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &self,
        d: &Device,
        e: &mut CommandEncoder,
        scene: HybridScene<'_>,
        rays: &Buffer,
        hits: &Buffer,
        diagnostics: Option<&Buffer>,
        count: u32,
    ) -> Result<(), String> {
        if self.layout != scene.layout {
            return Err("Hybrid Trace BVH layout does not match the published arena".into());
        }
        if self.diagnostic != diagnostics.is_some() {
            return Err("diagnostic pipeline and buffer must match".into());
        }
        if count == 0 {
            return Ok(());
        }
        let l = d.limits();
        let groups = count.div_ceil(WORKGROUP);
        if groups > l.max_compute_workgroups_per_dimension {
            return Err("too many rays for a single Hybrid Trace dispatch".into());
        }
        let n = u64::from(count);
        let check = |buf: &Buffer, size: u64| {
            buf.size() >= size
                && buf.size() <= u64::from(l.max_storage_buffer_binding_size)
                && buf.usage().contains(BufferUsages::STORAGE)
        };
        if !check(rays, n * 32)
            || !check(hits, n * 96)
            || !check(scene.proxies, 16)
            || !check(scene.objects, 8)
            || diagnostics.is_some_and(|b| !check(b, n * 32))
        {
            return Err("Hybrid Trace requires correctly sized STORAGE buffers".into());
        }
        let reads = [rays, scene.proxies, scene.objects];
        if reads.contains(&hits) || diagnostics.is_some_and(|b| b == hits || reads.contains(&b)) {
            return Err("Hybrid Trace output aliases an input or another output".into());
        }
        let (p, clip) = match (&self.accelerated, scene.clipmap) {
            (Some(p), Some(v)) if scene.source_key.is_some() => (p, Some(v)),
            _ => (&self.exact, None),
        };
        let key = scene.source_key.unwrap_or(0);
        let params = [key as u32, (key >> 32) as u32, self.max_steps, count];
        // Never rewrite a uniform already referenced by an unsubmitted command buffer.
        let ctrl = {
            let mut slot = self
                .control
                .lock()
                .map_err(|_| "Hybrid Trace control lock poisoned")?;
            if !slot.as_ref().is_some_and(|(k, _)| *k == params) {
                *slot = Some((
                    params,
                    d.create_buffer_init(&util::BufferInitDescriptor {
                        label: Some("Hybrid Trace immutable source/limits"),
                        contents: bytemuck::bytes_of(&params),
                        usage: BufferUsages::UNIFORM,
                    }),
                ));
            }
            slot.as_ref().unwrap().1.clone()
        };
        let io = if let Some(b) = diagnostics {
            group(
                d,
                &p.io,
                &[
                    buffer(0, rays),
                    buffer(1, hits),
                    buffer(2, &ctrl),
                    buffer(3, b),
                ],
            )
        } else {
            group(
                d,
                &p.io,
                &[buffer(0, rays), buffer(1, hits), buffer(2, &ctrl)],
            )
        };
        let geom = group(
            d,
            &p.scene,
            &[buffer(0, scene.objects), buffer(9, scene.proxies)],
        );
        let cached = clip.as_ref().map(|c| {
            group(
                d,
                p.cache.as_ref().unwrap(),
                &[
                    buffer(0, c.params),
                    buffer(1, c.tags),
                    buffer(2, c.expected),
                    BindGroupEntry {
                        binding: 3,
                        resource: BindingResource::TextureView(c.fields[0]),
                    },
                    BindGroupEntry {
                        binding: 4,
                        resource: BindingResource::TextureView(c.fields[1]),
                    },
                    BindGroupEntry {
                        binding: 5,
                        resource: BindingResource::TextureView(c.fields[2]),
                    },
                ],
            )
        });
        let mut pass = e.begin_compute_pass(&ComputePassDescriptor {
            label: Some("Hybrid Trace"),
            ..Default::default()
        });
        pass.set_pipeline(&p.pipe);
        pass.set_bind_group(0, &io, &[]);
        pass.set_bind_group(1, &geom, &[]);
        if let Some(bg) = &cached {
            pass.set_bind_group(2, bg, &[]);
        }
        pass.dispatch_workgroups(groups, 1, 1);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layouts_and_specializations_validate() {
        assert_eq!(
            (
                size_of::<HybridRay>(),
                size_of::<HybridHit>(),
                size_of::<HybridDiagnostics>()
            ),
            (32, 96, 32)
        );
        for cache in [false, true] {
            for diag in [false, true] {
                let src = source(Default::default(), cache, diag);
                let m = naga::front::wgsl::parse_str(&src)
                    .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&src)));
                naga::valid::Validator::new(
                    naga::valid::ValidationFlags::all(),
                    naga::valid::Capabilities::empty(),
                )
                .validate(&m)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&src)));
            }
        }
    }
}
