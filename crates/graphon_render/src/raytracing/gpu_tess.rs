//! Reuse the effective raster tessellation geometry for triangle queries.
use crate::{
    mesh::{CpuMesh, MeshId},
    resources::FrameResources,
};
use glam::Vec3;
use wgpu::util::DeviceExt;

#[derive(Clone, Copy)]
pub(super) struct TessRaySpec {
    pub factor: u32,
    pub inflate: f32,
}

impl TessRaySpec {
    pub fn generation(self, mesh_generation: u64) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        "rt tessellation".hash(&mut h);
        mesh_generation.hash(&mut h);
        self.factor.hash(&mut h);
        self.inflate.to_bits().hash(&mut h);
        h.finish()
    }

    /// Flat subdivision supplies indices and a fallback tree, not the
    /// displaced vertex attributes. Both chained GPU stages emit sequential
    /// triangle indices, grouped by the original primitive.
    pub fn placeholder(self, cpu: &CpuMesh, limit: u64) -> Option<(CpuMesh, (Vec3, Vec3))> {
        if !super::valid_cpu(cpu) || self.factor == 0 || !self.inflate.is_finite() {
            return None;
        }
        let triangles =
            (cpu.indices.len() as u64 / 3).checked_mul(u64::from(self.factor).pow(2))?;
        let vertices = triangles.checked_mul(3)?;
        if vertices > crate::tess::MAX_TESS_VERTS || vertices * 4 + triangles * 7 > limit {
            return None;
        }
        let placeholder =
            crate::tess::tessellate_cpu_stage(cpu, self.factor, 0.0, 0.0, 1.0, &|_, _| 0.0, 2);
        let (lo, hi) = super::mesh_bounds(cpu);
        let pad = Vec3::splat(self.inflate.abs() + 1e-4);
        Some((placeholder, (lo - pad, hi + pad)))
    }
}

pub(super) struct GpuTessTransfer {
    pipeline: wgpu::ComputePipeline,
}

impl GpuTessTransfer {
    pub fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("RT tessellation transfer"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../../../shaders/triangle_tess_transfer.wgsl").into(),
            ),
        });
        Self {
            pipeline: device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("RT tessellation transfer"),
                layout: None,
                module: &module,
                entry_point: Some("copy_vertices"),
                compilation_options: Default::default(),
                cache: None,
            }),
        }
    }

    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        resources: &FrameResources,
        jobs: &[(MeshId, [u32; 4], [u32; 4])],
    ) {
        for (mesh, params, _) in jobs {
            let (source, vertices) = if let Some(geometry) = resources.deformable_gpu.mesh(*mesh) {
                (&geometry.vertex_buffer, geometry.vertex_buffer.size() / crate::deformable_gpu::VERTEX_STRIDE)
            } else {
                let state = resources.tess_state(*mesh).expect("live RT tessellation state");
                if state.stage2_active {
                    (state.vertex_buffer2.as_ref().expect("stage2 buffer"), state.vert2_count)
                } else {
                    (&state.vertex_buffer, state.vert_count)
                }
            };
            assert_eq!(
                u64::from(params[2]),
                vertices,
                "raster/RT final geometry topology mismatch"
            );
            let bytes: Vec<u8> = params.iter().flat_map(|x| x.to_ne_bytes()).collect();
            let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("RT tessellation transfer job"),
                contents: &bytes,
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("RT tessellation transfer"),
                layout: &self.pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: source.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: resources.gi_proxy_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: uniform.as_entire_binding(),
                    },
                ],
            });
            let groups = params[2].div_ceil(64);
            let x = groups.min(device.limits().max_compute_workgroups_per_dimension);
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("RT tessellation transfer"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(x, groups.div_ceil(x), 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tessellation_placeholder_expands_primitive_ranges_and_bounds() {
        let mesh = crate::mesh::plane();
        let spec = TessRaySpec {
            factor: 6,
            inflate: 0.25,
        };
        let (expanded, (lo, hi)) = spec.placeholder(&mesh, 1 << 20).unwrap();
        assert_eq!(expanded.indices.len(), mesh.indices.len() * 36);
        assert!(expanded
            .indices
            .iter()
            .enumerate()
            .all(|(i, v)| i == *v as usize));
        assert!(lo.y <= -0.25 && hi.y >= 0.25);
        assert!(spec.placeholder(&mesh, 1).is_none());
    }
}
