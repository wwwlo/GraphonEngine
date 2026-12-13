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
                (
                    &geometry.vertex_buffer,
                    geometry.vertex_buffer.size() / crate::deformable_gpu::VERTEX_STRIDE,
                )
            } else {
                let state = resources
                    .tess_state(*mesh)
                    .expect("live RT tessellation state");
                if state.stage2_active {
                    (
                        state.vertex_buffer2.as_ref().expect("stage2 buffer"),
                        state.vert2_count,
                    )
                } else {
                    (&state.vertex_buffer, state.vert_count)
                }
            };
            assert_eq!(
                u64::from(params[2]),
                vertices,
                "raster/RT final geometry topology mismatch"
            );
            self.encode_source(device, encoder, source, &resources.gi_proxy_buffer, *params);
        }
    }

    /// The production final-raster -> BLAS transfer can be exercised
    /// independently of FrameResources in physical-GPU acceptance tests.
    pub(super) fn encode_source(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::Buffer,
        arena: &wgpu::Buffer,
        params: [u32; 4],
    ) {
        if params[2] == 0 {
            return;
        }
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
                    resource: arena.as_entire_binding(),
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
            label: Some("RT final raster vertex transfer"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(x, groups.div_ceil(x), 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn block_on_test<F: std::future::Future>(future: F) -> F::Output {
        struct ThreadWake(std::thread::Thread);
        impl std::task::Wake for ThreadWake {
            fn wake(self: std::sync::Arc<Self>) {
                self.0.unpark();
            }
            fn wake_by_ref(self: &std::sync::Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = std::task::Waker::from(std::sync::Arc::new(ThreadWake(std::thread::current())));
        let mut cx = std::task::Context::from_waker(&waker);
        let mut future = std::pin::pin!(future);
        loop {
            match future.as_mut().poll(&mut cx) {
                std::task::Poll::Ready(result) => return result,
                std::task::Poll::Pending => std::thread::park(),
            }
        }
    }

    fn gpu_bytes<T>(values: &[T]) -> &[u8] {
        unsafe {
            std::slice::from_raw_parts(values.as_ptr().cast::<u8>(), std::mem::size_of_val(values))
        }
    }

    /// The actual production vertex-transfer and BLAS refit/bounds kernels
    /// operate on the split topology, not a CPU-computed bounding proxy.
    /// Two successive frames deliberately have different connectivity.
    #[test]
    #[ignore = "requires physical GPU"]
    fn physical_gpu_fracture_displacement_blas_and_occlusion_bounds() {
        use wgpu::*;
        let instance = Instance::new(InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = block_on_test(instance.request_adapter(&RequestAdapterOptions::default()))
            .expect("physical GPU adapter");
        let info = adapter.get_info();
        assert!(
            matches!(
                info.device_type,
                DeviceType::DiscreteGpu | DeviceType::IntegratedGpu
            ),
            "this acceptance test requires a physical GPU, got {:?} ({:?})",
            info.name,
            info.device_type,
        );
        let (device, queue) = block_on_test(adapter.request_device(&DeviceDescriptor {
            required_features: Features::empty(),
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .expect("GPU device");
        let transfer = GpuTessTransfer::new(&device);
        let refit = crate::raytracing::GpuBlasRefit::new(&device);

        // These are two consecutive snapshots of one cloth. The second
        // duplicates shared seam endpoints and moves only the torn side.
        let original = crate::mesh::plane();
        let mut fractured = original.clone();
        let mut moved_a = original.vertices[0];
        let mut moved_b = original.vertices[2];
        moved_a[1] = 3.0;
        moved_b[1] = 3.0;
        fractured.vertices.push(moved_a);
        fractured.vertices.push(moved_b);
        fractured.indices = vec![0, 2, 1, 4, 3, 5];
        assert_eq!(fractured.indices.len(), original.indices.len());
        assert_ne!(fractured.indices, original.indices);

        let displacement_shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("user vertex displacement GPU acceptance"),
            source: ShaderSource::Wgsl(
                r#"
@group(0) @binding(0) var<storage, read_write> final_vertices: array<vec4f>;
@compute @workgroup_size(64)
fn cs_main(@builtin(global_invocation_id) id: vec3u) {
    let v = id.x;
    if (v >= arrayLength(&final_vertices) / 4u) { return; }
    // A user-authored post-solver vertex deformation shifts local X.
    final_vertices[v * 4u].x += 1.25;
}
"#
                .into(),
            ),
        });
        let displacement_pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("test post-solver displacement"),
            layout: None,
            module: &displacement_shader,
            entry_point: Some("cs_main"),
            compilation_options: Default::default(),
            cache: None,
        });

        for (frame, (cpu, apply_displacement, world_scale)) in [
            (&original, false, [1.0f32, 1.0, 1.0]),
            (&fractured, true, [1.0, 1.0, 1.0]),
            (&fractured, true, [2.0, 0.5, 3.0]),
        ]
        .into_iter()
        .enumerate()
        {
            // CPU builds the *connectivity* only. The actual final vertices,
            // refitted BLAS root and world bounds are generated on the GPU.
            let mut packed = Vec::<[f32; 4]>::new();
            let (root, _, _) =
                crate::raytracing::pack_blas(&mut packed, cpu, None).expect("valid cloth topology");
            let vertices = cpu.vertices.len();
            let node_count = ((packed.len() - root as usize) / 3) as u32;
            let source = device.create_buffer_init(&util::BufferInitDescriptor {
                label: Some("final raster stream for BLAS"),
                contents: gpu_bytes(&cpu.vertices),
                usage: BufferUsages::STORAGE | BufferUsages::VERTEX,
            });
            let arena = device.create_buffer_init(&util::BufferInitDescriptor {
                label: Some("triangle BLAS arena"),
                contents: gpu_bytes(&packed),
                usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
            });
            // Three transform matrices, followed by 9 vec4 values.
            let mut objects = [0.0f32; 84];
            for index in [0usize, 16, 32] {
                for axis in 0..4 {
                    objects[index + axis * 5] = 1.0;
                }
            }
            // Non-uniform scale must be included in the conservative world sphere.
            objects[0] = world_scale[0];
            objects[5] = world_scale[1];
            objects[10] = world_scale[2];
            objects[12] = 3.0; // world translation of model
            objects[14] = -1.0;
            let objects = device.create_buffer_init(&util::BufferInitDescriptor {
                label: Some("occlusion object records"),
                contents: gpu_bytes(&objects),
                usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
            });
            let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
                label: Some("fracture -> displacement -> BLAS -> bounds"),
            });
            if apply_displacement {
                let group = device.create_bind_group(&BindGroupDescriptor {
                    label: Some("user vertex displacement input"),
                    layout: &displacement_pipeline.get_bind_group_layout(0),
                    entries: &[BindGroupEntry {
                        binding: 0,
                        resource: source.as_entire_binding(),
                    }],
                });
                let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                    label: Some("user vertex displacement"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&displacement_pipeline);
                pass.set_bind_group(0, &group, &[]);
                pass.dispatch_workgroups((vertices as u32).div_ceil(64), 1, 1);
            }
            // Identical production shader and binding contract to
            // DeformableGpuBridge -> RT final geometry transfer.
            transfer.encode_source(
                &device,
                &mut encoder,
                &source,
                &arena,
                [0, 0, vertices as u32, 0],
            );
            // Verify BLAS bounds use copied/deformed vertices, then update
            // the Object.bounds consumed by Two-Phase culling.
            refit.encode(&device, &mut encoder, &arena, &[[0, root, node_count, 0]]);
            refit.encode_occlusion_bounds(
                &device,
                &mut encoder,
                &arena,
                &objects,
                &[[0, root, 0, 0]],
            );
            let arena_copy = device.create_buffer(&BufferDescriptor {
                label: Some("BLAS physical-GPU readback"),
                size: (packed.len() * 16) as u64,
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let objects_copy = device.create_buffer(&BufferDescriptor {
                label: Some("bounds physical-GPU readback"),
                size: 336,
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_buffer_to_buffer(&arena, 0, &arena_copy, 0, (packed.len() * 16) as u64);
            encoder.copy_buffer_to_buffer(&objects, 0, &objects_copy, 0, 336);
            queue.submit([encoder.finish()]);
            let readback = |buffer: &Buffer| -> Vec<f32> {
                let slice = buffer.slice(..);
                let (tx, rx) = std::sync::mpsc::channel();
                slice.map_async(MapMode::Read, move |result| tx.send(result).unwrap());
                device.poll(PollType::wait_indefinitely()).unwrap();
                rx.recv().unwrap().unwrap();
                let bytes = slice.get_mapped_range().unwrap();
                let data = bytes
                    .chunks_exact(4)
                    .map(|quad| f32::from_ne_bytes(quad.try_into().unwrap()))
                    .collect();
                drop(bytes);
                buffer.unmap();
                data
            };
            let blas = readback(&arena_copy);
            let world = readback(&objects_copy);
            let root_min = &blas[root as usize * 4..root as usize * 4 + 3];
            let root_max = &blas[(root as usize + 1) * 4..(root as usize + 1) * 4 + 3];
            let (expected_y, expected_x) = if apply_displacement {
                (3.0f32, 1.75f32)
            } else {
                (0.0, 0.5)
            };
            assert!(
                (root_min[0] - (expected_x - 1.0)).abs() < 0.002,
                "frame={frame}: GPU BLAS min x = {:?}",
                root_min
            );
            assert!(
                (root_max[0] - expected_x).abs() < 0.002,
                "frame={frame}: GPU BLAS max x = {:?}",
                root_max
            );
            assert!((root_min[1] - 0.0).abs() < 0.002);
            assert!(
                (root_max[1] - expected_y).abs() < 0.002,
                "fractured side not represented in BLAS root"
            );
            // Object.bounds is vec4 at byte 240 = float offset 60.
            let center = &world[60..63];
            let radius = world[63];
            let expected_center = [
                3.0 + (expected_x - 0.5) * world_scale[0],
                expected_y * 0.5 * world_scale[1],
                -1.0,
            ];
            for axis in 0..3 {
                assert!(
                    (center[axis] - expected_center[axis]).abs() < 0.002,
                    "frame={frame}: world center {:?} vs {:?}",
                    center,
                    expected_center
                );
            }
            let expected_radius = ((0.5 * world_scale[0]).powi(2)
                + (expected_y * 0.5 * world_scale[1]).powi(2)
                + (0.5 * world_scale[2]).powi(2))
            .sqrt()
                * 1.0001;
            assert!(
                (radius - expected_radius).abs() < 0.003,
                "frame={frame}: world radius {radius} vs {expected_radius}"
            );
            // Check the fracture's *GPU* triangle pointers: a shared seam
            // must refer to the duplicated vertices on the displaced side.
            if frame > 0 {
                let tri_base = vertices * 4;
                let mut prim_indices = Vec::new();
                for tri in blas[tri_base * 4..(tri_base + 2) * 4].chunks_exact(4) {
                    let id = f32::to_bits(tri[3]) as usize;
                    let mapped = (0..3)
                        .map(|axis| (f32::to_bits(tri[axis]) as usize) / 4)
                        .collect::<Vec<_>>();
                    prim_indices.push((id, mapped));
                }
                prim_indices.sort_by_key(|(id, _)| *id);
                assert_eq!(prim_indices[0].1, vec![0, 2, 1]);
                assert_eq!(prim_indices[1].1, vec![4, 3, 5]);
            }
        }
    }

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
