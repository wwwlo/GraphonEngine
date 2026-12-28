//! Both update and lookup bind the same published exact arena and cache views.
//! The CPU never reads probes. Its activity window only skips entire passes once
//! even a fully unoccluded lattice is guaranteed to have finished convergence.
use super::super::{frame_init, ray_material_source, resolve_ambient_hybrid_update_source};
use super::work::Window;
use crate::{bvh::ProxyBvhOptions, stage::sdf_clipmap::checked_gpu};
use std::sync::atomic::{AtomicBool, Ordering};
use wgpu::*;

pub(crate) struct Program {
    integrate: ComputePipeline,
    compact: ComputePipeline,
}
fn buffer(binding: u32, ty: BufferBindingType) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::COMPUTE,
        ty: BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}
impl Program {
    pub fn new(device: &Device, geometry: &BindGroupLayout, cache: bool) -> Self {
        let local = |label, entries: &[BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        let uniforms = local(
            "Hybrid Ambient frame",
            &[
                buffer(0, BufferBindingType::Uniform),
                buffer(1, BufferBindingType::Uniform),
                buffer(super::CELESTIAL_BINDING, BufferBindingType::Uniform),
            ],
        );
        let jobs = local(
            "Hybrid Ambient probe jobs",
            &[
                super::super::sky_layout(ShaderStages::COMPUTE)[0],
                super::super::sky_layout(ShaderStages::COMPUTE)[1],
                buffer(14, BufferBindingType::Storage { read_only: false }),
                buffer(15, BufferBindingType::Storage { read_only: true }),
            ],
        );
        let layout =
            frame_init::pipeline_layout(device, &[Some(&uniforms), Some(&jobs), Some(geometry)]);
        let source = ray_material_source(
            device,
            resolve_ambient_hybrid_update_source(cache, ProxyBvhOptions::runtime()),
        );
        let update = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("Hybrid Ambient integration"),
            source: ShaderSource::Wgsl(source.into()),
        });
        let schedule = super::super::shader(
            device,
            "Hybrid Ambient dirty-slot compaction",
            include_str!("../../../../shaders/ambient_cube_schedule.wgsl"),
        );
        let pipeline =
            |module: &ShaderModule, layout: Option<&PipelineLayout>, entry_point: &str| {
                device.create_compute_pipeline(&ComputePipelineDescriptor {
                    label: Some(entry_point),
                    layout,
                    module,
                    entry_point: Some(entry_point),
                    compilation_options: Default::default(),
                    cache: None,
                })
            };
        Self {
            integrate: pipeline(&update, Some(&layout), "update_ambient_cube"),
            compact: pipeline(&schedule, None, "compact_ambient_cube"),
        }
    }
}

struct Buffers {
    jobs: Buffer,
    args: Buffer,
}
struct Groups {
    pipeline: ComputePipeline,
    table: Buffer,
    sky: TextureView,
    frame: BindGroup,
    jobs: BindGroup,
    scan_frame: BindGroup,
    scan_jobs: BindGroup,
}
#[derive(Default)]
pub(crate) struct Hybrid {
    buffers: Option<Buffers>,
    groups: Option<Groups>,
    window: Window,
    encoded: AtomicBool,
    pub planned: bool,
    pub active: bool,
}

impl Hybrid {
    pub fn deactivate(&mut self) {
        self.active = false;
        self.planned = false;
        self.groups = None;
        self.buffers = None;
        self.encoded.store(false, Ordering::Relaxed);
        self.window.abort();
    }
    pub fn args(&self) -> Option<&Buffer> {
        self.active.then(|| &self.buffers.as_ref().unwrap().args)
    }
    pub fn bind(
        &mut self,
        d: &Device,
        p: &Program,
        table: &Buffer,
        frame: &Buffer,
        lights: &Buffer,
        sky: &TextureView,
        sampler: &Sampler,
    ) -> Result<(), String> {
        if self
            .groups
            .as_ref()
            .is_some_and(|g| g.pipeline == p.integrate && &g.table == table && &g.sky == sky)
        {
            return Ok(());
        }
        if self.buffers.is_none() {
            self.buffers = Some(checked_gpu(d, || {
                let buffer = |label, size, usage| {
                    d.create_buffer(&BufferDescriptor {
                        label: Some(label),
                        size,
                        usage,
                        mapped_at_creation: false,
                    })
                };
                Ok(Buffers {
                    jobs: buffer(
                        "SSRTGI Ambient dirty probe indices",
                        32 * 4,
                        BufferUsages::STORAGE | BufferUsages::COPY_SRC,
                    ),
                    args: buffer(
                        "SSRTGI Ambient exact dirty workload",
                        12,
                        BufferUsages::STORAGE | BufferUsages::INDIRECT | BufferUsages::COPY_SRC,
                    ),
                })
            })?);
        }
        let b = self.buffers.as_ref().unwrap();
        self.groups = Some(checked_gpu(d, || {
            use super::bind;
            Ok(Groups {
                pipeline: p.integrate.clone(),
                table: table.clone(),
                sky: sky.clone(),
                frame: super::bind_ambient_frame(d, &p.integrate, frame, lights),
                jobs: super::bind_sky_jobs(
                    d,
                    &p.integrate,
                    &[(14, table), (15, &b.jobs)],
                    sky,
                    sampler,
                ),
                scan_frame: bind(d, &p.compact, 0, &[(0, frame)]),
                scan_jobs: bind(
                    d,
                    &p.compact,
                    1,
                    &[(14, table), (15, &b.jobs), (16, &b.args)],
                ),
            })
        })?);
        Ok(())
    }

    pub fn plan(&mut self, camera: [i32; 3], reset: bool) -> u32 {
        self.planned = self.window.plan(
            camera,
            reset || !self.active,
            self.encoded.swap(false, Ordering::Relaxed),
        );
        self.active = true;
        self.window.phase
    }

    pub fn encode(
        &self,
        encoder: &mut CommandEncoder,
        compute: &Program,
        geometry: &BindGroup,
        scan_stamp: Option<ComputePassTimestampWrites<'_>>,
        integrate_stamp: Option<ComputePassTimestampWrites<'_>>,
    ) {
        if !self.active || !self.planned {
            return;
        }
        let (Some(b), Some(g)) = (&self.buffers, &self.groups) else {
            return;
        };
        {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("gi ambient cube compact"),
                timestamp_writes: scan_stamp,
                ..Default::default()
            });
            pass.set_pipeline(&compute.compact);
            pass.set_bind_group(0, &g.scan_frame, &[]);
            pass.set_bind_group(1, &g.scan_jobs, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("gi ambient cube update"),
                timestamp_writes: integrate_stamp,
                ..Default::default()
            });
            pass.set_pipeline(&compute.integrate);
            pass.set_bind_group(0, &g.frame, &[]);
            pass.set_bind_group(1, &g.jobs, &[]);
            pass.set_bind_group(2, geometry, &[]);
            pass.dispatch_workgroups_indirect(&b.args, 0);
        }
        self.encoded.store(true, Ordering::Relaxed);
    }
}
