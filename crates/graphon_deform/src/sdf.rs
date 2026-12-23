//! Physics contact adapter. Existing public baking/asset paths remain valid.
use crate::{collision::ContactMaterial, gpu::simulation_buffers::SimulationBuffers};
use bytemuck::{Pod, Zeroable};
use glam::{Quat, Vec3};
pub use graphon_sdf::{
    GpuSdf, OpenMeshPolicy, SdfAsset, SdfBaker, SdfBounds, SdfCache, SdfMesh, SdfResolution,
    MESH_TO_SDF, MESH_TO_SDF_BVH,
};

pub const VOXEL_SDF: &str = include_str!("../shaders/voxel_sdf.wgsl");
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct SampleParams {
    min: [f32; 4],
    inv_size: [f32; 4],
    contact: [f32; 4],
    origin: [f32; 4],
    rotation: [f32; 4],
    linear: [f32; 4],
    angular: [f32; 4],
    counts: [u32; 4],
}

fn pipeline(device: &wgpu::Device, source: &str, entry: &str) -> wgpu::ComputePipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(entry),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(entry),
        layout: None,
        module: &module,
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: None,
    })
}
#[derive(Clone, Copy, Debug)]
pub struct SdfTransform {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: f32,
    pub linear_velocity: Vec3,
    pub angular_velocity: Vec3,
}
impl Default for SdfTransform {
    fn default() -> Self {
        Self {
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: 1.0,
            linear_velocity: Vec3::ZERO,
            angular_velocity: Vec3::ZERO,
        }
    }
}
pub struct SdfContactPipelines {
    gradient: wgpu::ComputePipeline,
    project: wgpu::ComputePipeline,
    sampler: wgpu::Sampler,
    empty_pages: wgpu::Buffer,
}
pub struct BoundSdfContact {
    uniform: wgpu::Buffer,
    gradient: wgpu::BindGroup,
    project: wgpu::BindGroup,
    vertices: u32,
    bounds: SdfBounds,
    atlas_bricks: u32,
    resolution: u32,
}
impl SdfContactPipelines {
    pub async fn new(device: &wgpu::Device) -> Result<Self, String> {
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let gradient = pipeline(device, VOXEL_SDF, "voxel_sdf_grad");
        let project = pipeline(device, VOXEL_SDF, "voxel_sdf_project");
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        if let Some(e) = scope.pop().await {
            return Err(e.to_string());
        }
        let empty_pages = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("dense SDF empty page map"),
            size: 16,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        Ok(Self {
            gradient,
            project,
            sampler,
            empty_pages,
        })
    }
    pub fn bind(
        &self,
        device: &wgpu::Device,
        field: &GpuSdf,
        buffers: &SimulationBuffers,
    ) -> BoundSdfContact {
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("SDF contact parameters"),
            size: 128,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let view = field.texture.create_view(&Default::default());
        let make = |pipe: &wgpu::ComputePipeline, gradient: bool| {
            let mut entries = vec![
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                // Both the gradient and swept projection kernels read the previous position.
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: buffers.get("pos_curr").as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: buffers.get("candidate").as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: field
                        .page_table()
                        .unwrap_or(&self.empty_pages)
                        .as_entire_binding(),
                },
            ];
            if gradient {
                entries.push(wgpu::BindGroupEntry {
                    binding: 6,
                    resource: buffers.get("grad_u32").as_entire_binding(),
                });
            } else {
                entries.push(wgpu::BindGroupEntry {
                    binding: 5,
                    resource: buffers.get("vel_curr").as_entire_binding(),
                });
            }
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(if gradient {
                    "SDF contact gradient"
                } else {
                    "SDF swept projection"
                }),
                layout: &pipe.get_bind_group_layout(0),
                entries: &entries,
            })
        };
        let gradient = make(&self.gradient, true);
        let project = make(&self.project, false);
        BoundSdfContact {
            uniform,
            gradient,
            project,
            vertices: buffers.counts().0,
            bounds: field.bounds,
            atlas_bricks: field.atlas_bricks(),
            resolution: field.resolution.size(),
        }
    }
    pub fn encode_gradient(&self, pass: &mut wgpu::ComputePass<'_>, bound: &BoundSdfContact) {
        pass.set_pipeline(&self.gradient);
        pass.set_bind_group(0, &bound.gradient, &[]);
        pass.dispatch_workgroups(bound.vertices.div_ceil(64), 1, 1);
    }
    pub fn encode_projection(&self, pass: &mut wgpu::ComputePass<'_>, bound: &BoundSdfContact) {
        pass.set_pipeline(&self.project);
        pass.set_bind_group(0, &bound.project, &[]);
        pass.dispatch_workgroups(bound.vertices.div_ceil(64), 1, 1);
    }
}
impl BoundSdfContact {
    pub fn update(
        &self,
        queue: &wgpu::Queue,
        transform: SdfTransform,
        material: ContactMaterial,
        dt: f32,
    ) -> Result<(), String> {
        material.validate()?;
        if !dt.is_finite()
            || dt <= 0.0
            || !transform.scale.is_finite()
            || transform.scale <= 0.0
            || !transform.translation.is_finite()
            || !transform.rotation.is_finite()
            || transform.rotation.length_squared() < 1e-12
            || !transform.linear_velocity.is_finite()
            || !transform.angular_velocity.is_finite()
        {
            return Err("invalid SDF transform or timestep".into());
        }
        let p = SampleParams {
            min: self.bounds.min.extend(1.0).to_array(),
            inv_size: (Vec3::ONE / (self.bounds.max - self.bounds.min))
                .extend(dt)
                .to_array(),
            contact: [
                material.thickness,
                material.stiffness,
                material.friction,
                transform.scale,
            ],
            origin: transform.translation.extend(0.0).to_array(),
            rotation: transform.rotation.normalize().to_array(),
            linear: transform.linear_velocity.extend(0.0).to_array(),
            angular: transform.angular_velocity.extend(0.0).to_array(),
            counts: [self.vertices, self.atlas_bricks, self.resolution, 0],
        };
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&p));
        Ok(())
    }
}
/// Scheduler hook for one or more already baked local-space fields.
pub struct SdfContactHooks<'a> {
    pub pipelines: &'a SdfContactPipelines,
    pub colliders: &'a [BoundSdfContact],
}
impl crate::solver::gpu_schedule::SolverHooks for SdfContactHooks<'_> {
    fn encode(
        &mut self,
        point: crate::solver::schedule::HookPoint,
        _tick: crate::solver::schedule::FixedTick,
        _context: crate::solver::schedule::SubstepContext,
        pass: &mut wgpu::ComputePass<'_>,
        _buffers: &SimulationBuffers,
    ) {
        use crate::solver::schedule::HookPoint::*;
        for c in self.colliders {
            match point {
                AfterElastic => self.pipelines.encode_gradient(pass, c),
                AfterPredict | AfterApply => self.pipelines.encode_projection(pass, c),
                _ => {}
            }
        }
    }
}
