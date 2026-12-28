//! Optional, bounded wavefront execution of RGB/YCoCg Hybrid misses.
//! No feedback readback: sizing, dispatch command and consumption are ordered on the GPU.
use super::{frame_init, ray_material_source, resolve_ssrtgi_hybrid_source};
use crate::{bvh::ProxyBvhOptions, stage::sdf_clipmap::checked_gpu};
use std::sync::{Arc, OnceLock};
use wgpu::*;

#[path = "ssrtgi_miss_budget.rs"]
mod budget;
use budget::Size;

#[derive(Default, Debug, Clone)]
pub struct SsrtgiMissQueueStatus {
    pub active: bool,
    pub capacity: u32,
    pub allocated_bytes: u64,
    pub reason: Option<String>,
}

struct Program {
    classify: RenderPipeline,
    args: ComputePipeline,
    trace: ComputePipeline,
    resolve: RenderPipeline,
    data: BindGroupLayout,
}
#[derive(Default)]
struct Slot {
    scheduled: bool,
    result: Arc<OnceLock<Result<Program, String>>>,
}

fn storage(binding: u32, visibility: ShaderStages) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only: false },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}
fn program(
    d: &Device,
    frame: &BindGroupLayout,
    screen: &BindGroupLayout,
    compute_frame: &BindGroupLayout,
    geometry: &BindGroupLayout,
    cache: bool,
    ambient: bool,
) -> Result<Program, String> {
    checked_gpu(d, || {
        let stages = ShaderStages::FRAGMENT | ShaderStages::COMPUTE;
        let data = d.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("SSRTGI compact jobs and sample bank"),
            entries: &[storage(0, stages), storage(1, stages)],
        });
        let classify_layout = frame_init::pipeline_layout(
            d,
            &[Some(frame), Some(screen), Some(geometry), Some(&data)],
        );
        let sky_layout = d.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("selected sky for compute misses"),
            entries: &super::sky_layout(ShaderStages::COMPUTE),
        });
        let trace_layout = frame_init::pipeline_layout(
            d,
            &[
                Some(compute_frame),
                Some(&sky_layout),
                Some(geometry),
                Some(&data),
            ],
        );
        let resolve_layout = frame_init::pipeline_layout(d, &[None, None, None, Some(&data)]);
        let mut src = resolve_ssrtgi_hybrid_source(cache, ProxyBvhOptions::runtime());
        src.push_str(include_str!("../../../../shaders/ssrtgi_miss_queue.wgsl"));
        let src = ray_material_source(d, src);
        let module = d.create_shader_module(ShaderModuleDescriptor {
            label: Some("SSRTGI compact Hybrid misses"),
            source: ShaderSource::Wgsl(src.into()),
        });
        let graphics = |layout: &PipelineLayout, entry: &str, write| {
            d.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(layout),
                vertex: frame_init::fullscreen_vertex_state(&module),
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    targets: &[Some(ColorTargetState {
                        format: super::gbuffer_spec::GI_FORMAT,
                        blend: None,
                        write_mask: write,
                    })],
                    compilation_options: PipelineCompilationOptions {
                        constants: &[("GE_HYBRID_AMBIENT", if ambient { 1.0 } else { 0.0 })],
                        ..Default::default()
                    },
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let classify = graphics(
            &classify_layout,
            "fs_gi_miss_classify",
            ColorWrites::empty(),
        );
        let resolve = graphics(&resolve_layout, "fs_gi_miss_resolve", ColorWrites::ALL);
        let compute = |m: &ShaderModule, layout: Option<&PipelineLayout>, entry: &str| {
            d.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(entry),
                layout,
                module: m,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let trace = compute(&module, Some(&trace_layout), "cs_gi_misses");
        let args_module = d.create_shader_module(ShaderModuleDescriptor {
            label: Some("SSRTGI GPU miss command"),
            source: ShaderSource::Wgsl(
                include_str!("../../../../shaders/ssrtgi_miss_args.wgsl").into(),
            ),
        });
        let args = compute(&args_module, None, "cs_gi_miss_args");
        Ok(Program {
            classify,
            args,
            trace,
            resolve,
            data,
        })
    })
}

struct Allocation {
    size: Size,
    variant: usize,
    ids: Buffer,
    args: Buffer,
    data: BindGroup,
    command: BindGroup,
}
impl Allocation {
    fn new(d: &Device, size: Size, variant: usize, p: &Program) -> Result<Self, String> {
        checked_gpu(d, || {
            let ids = d.create_buffer(&BufferDescriptor {
                label: Some("SSRTGI compact IDs and count"),
                size: size.jobs,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
                mapped_at_creation: true,
            });
            {
                let mut header = ids
                    .slice(..16)
                    .get_mapped_range_mut()
                    .map_err(|e| format!("miss header: {e:?}"))?;
                header.copy_from_slice(bytemuck::cast_slice(&[
                    0,
                    size.width,
                    size.height,
                    size.spp,
                ]));
            }
            ids.unmap();
            let scratch = d.create_buffer(&BufferDescriptor {
                label: Some("SSRTGI ordered samples and receiver state"),
                size: size.scratch,
                usage: BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            let args = d.create_buffer(&BufferDescriptor {
                label: Some("SSRTGI actual miss DispatchIndirect"),
                size: 12,
                usage: BufferUsages::STORAGE | BufferUsages::INDIRECT | BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let bind = |layout: &BindGroupLayout, a: &Buffer, b: &Buffer| {
                d.create_bind_group(&BindGroupDescriptor {
                    label: Some("SSRTGI miss bindings"),
                    layout,
                    entries: &[
                        BindGroupEntry {
                            binding: 0,
                            resource: a.as_entire_binding(),
                        },
                        BindGroupEntry {
                            binding: 1,
                            resource: b.as_entire_binding(),
                        },
                    ],
                })
            };
            let data = bind(&p.data, &ids, &scratch);
            let command = bind(&p.args.get_bind_group_layout(0), &ids, &args);
            Ok(Self {
                size,
                variant,
                ids,
                args,
                data,
                command,
            })
        })
    }
}

#[derive(Default)]
pub(crate) struct State {
    slots: [Slot; 4],
    buffers: Option<Allocation>,
    failed_size: Option<(Size, usize, String)>,
    pub status: SsrtgiMissQueueStatus,
}
pub(crate) struct Inputs<'a> {
    pub frame: &'a BindGroupLayout,
    pub screen: &'a BindGroupLayout,
    pub compute_frame: &'a BindGroupLayout,
    pub geometry: &'a BindGroupLayout,
    pub cache: bool,
    pub ambient: bool,
}
impl State {
    fn inactive(&mut self, reason: Option<&str>) {
        self.buffers = None;
        // Don't allocate a repeated reason string on steady fallback.
        if self.status.active || self.status.reason.as_deref() != reason {
            self.status = SsrtgiMissQueueStatus {
                reason: reason.map(str::to_owned),
                ..Default::default()
            };
        }
    }
    pub(crate) fn prepare(
        &mut self,
        d: &Device,
        enabled: bool,
        inputs: Option<Inputs>,
        extent: Extent3d,
        spp: u32,
    ) {
        if !enabled {
            self.failed_size = None;
            self.inactive(None);
            return;
        }
        let Some(i) = inputs else {
            self.inactive(Some("no published Hybrid route or diagnostic mode"));
            return;
        };
        let limits = d.limits();
        if limits.max_bind_groups < 4
            || limits.max_storage_buffers_per_shader_stage < if i.cache { 10 } else { 8 }
            || limits.max_compute_invocations_per_workgroup < 64
            || limits.max_compute_workgroup_size_x < 64
        {
            self.inactive(Some("adapter bindings or compute limits"));
            return;
        }
        let max = limits
            .max_buffer_size
            .min(u64::from(limits.max_storage_buffer_binding_size));
        let Some(size) = Size::plan(
            extent.width,
            extent.height,
            spp,
            max,
            limits.max_compute_workgroups_per_dimension,
        ) else {
            self.inactive(Some(
                "worst-case ray queue exceeds 64 MiB or adapter limit; using inline",
            ));
            return;
        };
        let variant = usize::from(i.cache) + 2 * usize::from(i.ambient);
        let slot = &mut self.slots[variant];
        if !slot.scheduled {
            slot.scheduled = true;
            let (d, frame, screen, compute, geom) = (
                d.clone(),
                i.frame.clone(),
                i.screen.clone(),
                i.compute_frame.clone(),
                i.geometry.clone(),
            );
            let (cache, ambient) = (i.cache, i.ambient);
            let result = slot.result.clone();
            let spawn = std::thread::Builder::new()
                .name("ssrtgi-queue-pipeline".into())
                .spawn(move || {
                    let p = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        program(&d, &frame, &screen, &compute, &geom, cache, ambient)
                    }))
                    .unwrap_or_else(|_| Err("miss queue compiler failed".into()));
                    if let Err(e) = &p {
                        log::warn!("SSRTGI miss queue unavailable: {e}");
                    }
                    let _ = result.set(p);
                });
            if let Err(e) = spawn {
                let _ = slot.result.set(Err(e.to_string()));
            }
        }
        let result = slot.result.clone();
        let p = match result.get() {
            Some(Ok(p)) => p,
            Some(Err(e)) => {
                self.inactive(Some(e));
                return;
            }
            None => {
                self.inactive(Some("compiling miss queue"));
                return;
            }
        };
        if self
            .buffers
            .as_ref()
            .is_some_and(|b| b.size == size && b.variant == variant)
        {
            return;
        }
        if self
            .failed_size
            .as_ref()
            .is_some_and(|(s, v, _)| *s == size && *v == variant)
        {
            return;
        }
        self.buffers = None;
        match Allocation::new(d, size, variant, p) {
            Ok(b) => {
                self.buffers = Some(b);
                self.failed_size = None;
                self.status = SsrtgiMissQueueStatus {
                    active: true,
                    capacity: size.rays,
                    allocated_bytes: size.scratch + size.jobs + 12,
                    reason: None,
                };
            }
            Err(e) => {
                self.inactive(Some(&e));
                self.failed_size = Some((size, variant, e));
            }
        }
    }
    pub(crate) fn debug_buffers(&self) -> Option<(&Buffer, &Buffer)> {
        self.buffers.as_ref().map(|b| (&b.ids, &b.args))
    }
    pub(crate) fn encode(
        &self,
        ctx: &mut crate::stage::FrameContext,
        source: &BindGroup,
        output: &TextureView,
        parity: u32,
    ) {
        let b = self.buffers.as_ref().expect("prepared miss queue");
        let p = self.slots[b.variant]
            .result
            .get()
            .unwrap()
            .as_ref()
            .unwrap();
        ctx.encoder.clear_buffer(&b.ids, 0, Some(4));
        let stamp = ctx.gpu_stamp("gi miss classify");
        {
            let mut pass = ctx.encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("gi miss classify"),
                timestamp_writes: stamp,
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: output,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Discard,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&p.classify);
            pass.set_bind_group(0, ctx.resources.frame_group(), &[]);
            pass.set_bind_group(1, ctx.resources.gi_trace_group(parity), &[]);
            pass.set_bind_group(2, source, &[]);
            pass.set_bind_group(3, &b.data, &[]);
            pass.draw(0..3, 0..1);
        }
        let stamp = ctx.gpu_stamp_compute("gi miss dispatch args");
        {
            let mut pass = ctx.encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("gi miss dispatch args"),
                timestamp_writes: stamp,
            });
            pass.set_pipeline(&p.args);
            pass.set_bind_group(0, &b.command, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        let stamp = ctx.gpu_stamp_compute("gi miss indirect");
        {
            let mut pass = ctx.encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("gi miss indirect"),
                timestamp_writes: stamp,
            });
            pass.set_pipeline(&p.trace);
            pass.set_bind_group(0, ctx.resources.frame_group_compute(), &[]);
            pass.set_bind_group(1, &ctx.resources.sky_miss_group, &[]);
            pass.set_bind_group(2, source, &[]);
            pass.set_bind_group(3, &b.data, &[]);
            pass.dispatch_workgroups_indirect(&b.args, 0);
        }
        let stamp = ctx.gpu_stamp("gi miss resolve");
        {
            let mut pass = ctx.encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("gi miss resolve"),
                timestamp_writes: stamp,
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: output,
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&p.resolve);
            pass.set_bind_group(3, &b.data, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

#[cfg(test)]
#[path = "ssrtgi_miss_queue_tests.rs"]
mod tests;
