//! GPU skinning and bounds construction/refit for CPU topology.
use wgpu::util::DeviceExt;

#[derive(Default)]
pub struct GpuSkinJobs {
    jobs: Vec<[u32; 4]>,
    data: Vec<[u32; 4]>,
}

impl GpuSkinJobs {
    #[cfg(test)]
    pub(crate) fn upload_slots(&self) -> usize {
        self.data.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    pub(super) fn append(
        &mut self,
        base: u32,
        start: u32,
        vertices: usize,
        skin: Option<(&crate::mesh::SkinAsset, crate::anim::SkinPaletteView<'_>)>,
        morph: Option<(&crate::mesh::MorphTargets, &[f32])>,
    ) {
        if skin.is_some_and(|(skin, _)| {
            skin.joints.len() != vertices || skin.weights.len() != vertices
        }) {
            return;
        }
        let offset = self.data.len();
        self.jobs
            .push([base, start, vertices as u32, offset as u32]);
        // All pointers are relative to the per-mesh buffer, not the combined job list.
        self.data.push([0; 4]);
        if let Some((skin, palette)) = skin {
            self.data[offset][0] = 1 + 2 * vertices as u32;
            for (&j, &w) in skin.joints.iter().zip(&skin.weights) {
                // RT already owns a vertex-joint stream; translate it directly
                // instead of expanding a compact pose or changing its WGSL ABI.
                let [Some(a), Some(b), Some(c), Some(d)] = std::array::from_fn(|i| {
                    let source = if w[i] == 0.0 { 0 } else { j[i] as usize };
                    palette.joint_index(source).map(|k| k as u32)
                }) else {
                    self.jobs.pop();
                    self.data.truncate(offset);
                    return;
                };
                self.data.extend([[a, b, c, d], w.map(f32::to_bits)]);
            }
            for mat in palette.active_matrices() {
                self.data
                    .extend(mat.to_cols_array_2d().map(|v| v.map(f32::to_bits)));
            }
        }
        if let Some((morphs, weights)) = morph {
            // CSR adjacency: one invocation owns one vertex, so no float atomics
            // or races between targets. Multiplication and accumulation stay on GPU.
            let mut rows = vec![Vec::<[u32; 4]>::new(); vertices];
            for (channel, deltas) in [
                &morphs.deltas,
                &morphs.normal_deltas,
                &morphs.tangent_deltas,
            ]
            .into_iter()
            .enumerate()
            {
                for (deltas, &weight) in deltas.iter().zip(weights) {
                    if weight == 0.0 {
                        continue;
                    }
                    for &(vertex, delta) in deltas {
                        if let Some(row) = rows.get_mut(vertex as usize) {
                            row.push([
                                delta[0].to_bits(),
                                delta[1].to_bits(),
                                delta[2].to_bits(),
                                weight.to_bits(),
                            ]);
                            row.push([channel as u32, 0, 0, 0]);
                        }
                    }
                }
            }
            self.data[offset][1] = (self.data.len() - offset) as u32;
            let table = self.data.len();
            self.data.resize(table + vertices, [0; 4]);
            for (i, row) in rows.into_iter().enumerate() {
                self.data[table + i] = [
                    (self.data.len() - offset) as u32,
                    (row.len() / 2) as u32,
                    0,
                    0,
                ];
                self.data.extend(row);
            }
        }
    }
}

pub struct GpuBlasRefit {
    pipeline: wgpu::ComputePipeline,
    skin_pipeline: wgpu::ComputePipeline,
    occlusion_bounds_pipeline: wgpu::ComputePipeline,
}

fn storage(device: &wgpu::Device, label: &str, values: &[[u32; 4]]) -> wgpu::Buffer {
    let bytes: Vec<u8> = values
        .iter()
        .flatten()
        .flat_map(|x| x.to_ne_bytes())
        .collect();
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: &bytes,
        usage: wgpu::BufferUsages::STORAGE,
    })
}

impl GpuBlasRefit {
    pub fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("triangle BLAS compute"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../../../shaders/triangle_refit.wgsl").into(),
            ),
        });
        let build = |entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        Self {
            pipeline: build("refit_blas"),
            skin_pipeline: build("skin_vertices"),
            occlusion_bounds_pipeline: build("write_occlusion_bounds"),
        }
    }

    fn dispatch(
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::ComputePipeline,
        group: &wgpu::BindGroup,
        count: usize,
    ) {
        let max = device.limits().max_compute_workgroups_per_dimension;
        let x = (count as u32).min(max);
        let y = (count as u32).div_ceil(x);
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("triangle BLAS compute"),
            timestamp_writes: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.dispatch_workgroups(x, y, 1);
    }

    /// Job = [arena header slot, relative BLAS root, node count, reserved].
    /// Jobs must contain disjoint, validated trees.
    pub fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arena: &wgpu::Buffer,
        jobs: &[[u32; 4]],
    ) {
        if jobs.is_empty() {
            return;
        }
        let data = storage(device, "triangle refit jobs", jobs);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("triangle BLAS refit bind group"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: arena.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: data.as_entire_binding(),
                },
            ],
        });
        Self::dispatch(device, encoder, &self.pipeline, &group, jobs.len());
    }

    /// Write conservative current-frame world spheres into Object.bounds from
    /// the already deformed/refitted BLAS roots. No CPU readback is involved.
    pub fn encode_occlusion_bounds(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arena: &wgpu::Buffer,
        instances: &wgpu::Buffer,
        jobs: &[[u32; 4]],
    ) {
        if jobs.is_empty() {
            return;
        }
        let data = storage(device, "occlusion dynamic bounds jobs", jobs);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("occlusion dynamic bounds bind group"),
            layout: &self.occlusion_bounds_pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: arena.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: data.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: instances.as_entire_binding(),
                },
            ],
        });
        Self::dispatch(
            device,
            encoder,
            &self.occlusion_bounds_pipeline,
            &group,
            jobs.len().div_ceil(64),
        );
    }

    /// Apply skin only to freshly uploaded source vertices, before refit.
    /// Split into bounded per-mesh buffers to respect storage binding limits.
    pub fn encode_skin(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arena: &wgpu::Buffer,
        skin: &GpuSkinJobs,
    ) {
        for (i, &job) in skin.jobs.iter().enumerate() {
            let start = job[3] as usize;
            let end = skin
                .jobs
                .get(i + 1)
                .map_or(skin.data.len(), |j| j[3] as usize);
            let data = storage(device, "triangle deformation data", &skin.data[start..end]);
            let jobs = storage(device, "triangle skin job", &[[job[0], job[1], job[2], 0]]);
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("triangle skin bind group"),
                layout: &self.skin_pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: arena.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: jobs.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: data.as_entire_binding(),
                    },
                ],
            });
            Self::dispatch(
                device,
                encoder,
                &self.skin_pipeline,
                &group,
                job[2].div_ceil(64) as usize,
            );
        }
    }
}
