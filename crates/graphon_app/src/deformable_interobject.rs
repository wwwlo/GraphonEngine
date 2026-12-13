//! Shared scene-wide GPU AABB hierarchy for collisions between deformable instances.
//!
//! Each sequential owner solve expands the current GPU positions of peer triangles,
//! refits a stackless hierarchy, and injects VT/EE contact gradients before
//! the tinyNeDO neural iteration. No CPU position readback or frame-rate step.
use graphon_deform::{
    gpu::simulation_buffers::SimulationBuffers,
    solver::{
        gpu_schedule::{HookKernelProfiler, SolverHooks},
        schedule::{FixedTick, HookPoint, SubstepContext},
        step_params::StepOptions,
    },
};

#[derive(Clone)]
pub struct PeerMesh {
    pub object_id: u64,
    pub positions: wgpu::Buffer,
    pub faces: wgpu::Buffer,
    pub face_count: u32,
    pub edges: wgpu::Buffer,
    pub edge_count: u32,
}

struct ExpandDispatch {
    group: wgpu::BindGroup,
    workgroups: u32,
}

struct PeerExpandBatch {
    groups: [wgpu::BindGroup; 3],
    workgroups: u32,
    objects: u32,
}

/// A real 2D dispatch across independent source meshes. One writable scene
/// binding per domain avoids aliasing the same storage buffer across groups.
struct PeerBatchPipeline {
    pipeline: wgpu::ComputePipeline,
    source_layout: wgpu::BindGroupLayout,
    output_layout: wgpu::BindGroupLayout,
}
impl PeerBatchPipeline {
    fn new(device: &wgpu::Device) -> Result<Option<Self>, String> {
        let limits = device.limits();
        if limits.max_bind_groups < 4
            || limits.max_storage_buffers_per_shader_stage < 11
            || limits.max_uniform_buffers_per_shader_stage < 3
        {
            return Ok(None);
        }
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let read = wgpu::BufferBindingType::Storage { read_only: true };
        let write = wgpu::BufferBindingType::Storage { read_only: false };
        let source_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("peer batch source"),
            entries: &[
                entry(0, wgpu::BufferBindingType::Uniform),
                entry(1, read),
                entry(2, read),
                entry(3, read),
            ],
        });
        let output_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("peer batch outputs"),
            entries: &[entry(0, write), entry(1, write)],
        });
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("multi-object peer geometry"),
            source: wgpu::ShaderSource::Wgsl(include_str!("deformable_peer_batch.wgsl").into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("multi-object peer geometry"),
            bind_group_layouts: &[
                Some(&output_layout),
                Some(&source_layout),
                Some(&source_layout),
                Some(&source_layout),
            ],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("expand peer geometry batch"),
            layout: Some(&layout),
            module: &module,
            entry_point: Some("expand_peer_batch"),
            compilation_options: Default::default(),
            cache: None,
        });
        if let Some(error) = pollster::block_on(scope.pop()) {
            return Err(error.to_string());
        }
        Ok(Some(Self {
            pipeline,
            source_layout,
            output_layout,
        }))
    }

    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        meshes: &[PeerMesh],
        faces: &wgpu::Buffer,
        edges: &wgpu::Buffer,
    ) -> (wgpu::BindGroup, Vec<PeerExpandBatch>) {
        let output = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("peer batch outputs"),
            layout: &self.output_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: faces.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: edges.as_entire_binding(),
                },
            ],
        });
        let mut face_offset = 0u32;
        let mut edge_offset = 0u32;
        let mut batches = Vec::new();
        let mut pending = Vec::with_capacity(3);
        let mut workgroups = 0;
        for peer in meshes
            .iter()
            .filter(|p| p.face_count != 0 || p.edge_count != 0)
        {
            let params = new_uniform(device, "peer batch source info");
            queue.write_buffer(
                &params,
                0,
                &uniform_bytes([
                    face_offset,
                    peer.face_count,
                    edge_offset,
                    peer.edge_count,
                    peer.object_id as u32,
                    (peer.object_id >> 32) as u32,
                    0,
                    0,
                ]),
            );
            face_offset += peer.face_count;
            edge_offset += peer.edge_count;
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("peer batch source"),
                layout: &self.source_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: params.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: peer.positions.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: peer.faces.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: peer.edges.as_entire_binding(),
                    },
                ],
            });
            workgroups = workgroups.max(peer.face_count.max(peer.edge_count).div_ceil(64));
            pending.push(group);
            if pending.len() == 3 {
                batches.push(PeerExpandBatch {
                    groups: [pending[0].clone(), pending[1].clone(), pending[2].clone()],
                    workgroups,
                    objects: 3,
                });
                pending.clear();
                workgroups = 0;
            }
        }
        if !pending.is_empty() {
            // Unused slots duplicate a read-only source. Dispatch Y excludes them.
            let groups = std::array::from_fn(|i| pending[i.min(pending.len() - 1)].clone());
            batches.push(PeerExpandBatch {
                groups,
                workgroups,
                objects: pending.len() as u32,
            });
        }
        (output, batches)
    }

    fn encode(
        &self,
        pass: &mut wgpu::ComputePass<'_>,
        output: &wgpu::BindGroup,
        batches: &[PeerExpandBatch],
    ) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, output, &[]);
        for batch in batches {
            for (i, group) in batch.groups.iter().enumerate() {
                pass.set_bind_group(i as u32 + 1, group, &[]);
            }
            pass.dispatch_workgroups(batch.workgroups, batch.objects, 1);
        }
    }
}

pub struct InterObjectGpuContacts {
    batch_pipeline: Option<PeerBatchPipeline>,
    batch_output: Option<wgpu::BindGroup>,
    batch_expands: Vec<PeerExpandBatch>,
    expand: wgpu::ComputePipeline,
    insert: wgpu::ComputePipeline,
    query: wgpu::ComputePipeline,
    combined_query: wgpu::ComputePipeline,
    prepared_meshes: Vec<PeerMesh>,
    edge_expand: wgpu::ComputePipeline,
    edge_insert: wgpu::ComputePipeline,
    edge_query: wgpu::ComputePipeline,
    scene_edges: Option<wgpu::Buffer>,
    edge_bounds: Option<wgpu::Buffer>,
    edge_info: Option<wgpu::Buffer>,
    edge_insert_group: Option<wgpu::BindGroup>,
    edge_expands: Vec<ExpandDispatch>,
    edge_count: u32,
    edge_leaves: u32,
    edge_capacity: u32,
    edge_leaf_capacity: u32,
    scene_faces: Option<wgpu::Buffer>,
    face_bounds: Option<wgpu::Buffer>,
    scene_info: Option<wgpu::Buffer>,
    insert_group: Option<wgpu::BindGroup>,
    expands: Vec<ExpandDispatch>,
    triangle_count: u32,
    face_leaves: u32,
    face_capacity: u32,
    face_leaf_capacity: u32,
}

fn uniform_bytes(values: [u32; 8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (index, value) in values.iter().enumerate() {
        out[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    out
}

fn new_storage(
    device: &wgpu::Device,
    label: &'static str,
    size: u64,
) -> Result<wgpu::Buffer, String> {
    let limits = device.limits();
    let max = limits
        .max_buffer_size
        .min(u64::from(limits.max_storage_buffer_binding_size));
    if size > max {
        return Err(format!("{label} exceeds GPU storage buffer limit"));
    }
    Ok(device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size.max(16),
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_DST
            | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    }))
}
fn new_uniform(device: &wgpu::Device, label: &'static str) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: 32,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
fn bind(
    device: &wgpu::Device,
    pipeline: &wgpu::ComputePipeline,
    label: &'static str,
    entries: &[wgpu::BindGroupEntry<'_>],
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout: &pipeline.get_bind_group_layout(0),
        entries,
    })
}

impl InterObjectGpuContacts {
    pub fn new(device: &wgpu::Device) -> Result<Self, String> {
        let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("deform inter-object shared spatial hash"),
            source: wgpu::ShaderSource::Wgsl(include_str!("deformable_interobject.wgsl").into()),
        });
        let make = |name| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(name),
                layout: None,
                module: &module,
                entry_point: Some(name),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let expand = make("expand_faces");
        let insert = make("refit_faces");
        let query = make("query_vertices");
        let combined_query = make("query_peer_contacts");
        let edge_expand = make("expand_edges");
        let edge_insert = make("refit_edges");
        let edge_query = make("query_local_edges");
        if let Some(error) = pollster::block_on(error_scope.pop()) {
            return Err(format!("inter-object GPU shader validation: {error}"));
        }
        let batch_pipeline = match PeerBatchPipeline::new(device) {
            Ok(pipeline) => pipeline,
            Err(error) => {
                log::warn!("peer batch pipeline unavailable: {error}");
                None
            }
        };
        Ok(Self {
            batch_pipeline,
            batch_output: None,
            batch_expands: Vec::new(),
            expand,
            insert,
            query,
            combined_query,
            prepared_meshes: Vec::new(),
            edge_expand,
            edge_insert,
            edge_query,
            scene_edges: None,
            edge_bounds: None,
            edge_info: None,
            edge_insert_group: None,
            edge_expands: Vec::new(),
            edge_count: 0,
            edge_leaves: 0,
            edge_capacity: 0,
            edge_leaf_capacity: 0,
            scene_faces: None,
            face_bounds: None,
            scene_info: None,
            insert_group: None,
            expands: Vec::new(),
            triangle_count: 0,
            face_leaves: 0,
            face_capacity: 0,
            face_leaf_capacity: 0,
        })
    }

    /// Build a shared scene-domain over every currently live deformable mesh.
    /// The actual vertices are read in the fixed-step compute pass, not here.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        meshes: &[PeerMesh],
    ) -> Result<(), String> {
        if meshes.len() == self.prepared_meshes.len()
            && meshes.iter().zip(&self.prepared_meshes).all(|(a, b)| {
                a.object_id == b.object_id
                    && a.face_count == b.face_count
                    && a.edge_count == b.edge_count
                    && a.positions == b.positions
                    && a.faces == b.faces
                    && a.edges == b.edges
            })
        {
            return Ok(());
        }
        self.prepared_meshes.clear();
        self.expands.clear();
        self.batch_output = None;
        self.batch_expands.clear();
        self.edge_expands.clear();
        self.triangle_count = 0;
        self.edge_count = 0;
        self.insert_group = None;
        self.edge_insert_group = None;
        // A single owner cannot have inter-object contacts; avoid all
        // hash uploads/dispatches in the common single-cloth Play case.
        let mut owners = std::collections::BTreeSet::new();
        owners.extend(meshes.iter().map(|peer| peer.object_id));
        if owners.len() < 2 {
            self.prepared_meshes = meshes.to_vec();
            return Ok(());
        }
        let face_count = meshes.iter().try_fold(0u32, |sum, peer| {
            sum.checked_add(peer.face_count)
                .ok_or("inter-object triangle count overflow")
        })?;
        let edge_count = meshes.iter().try_fold(0u32, |sum, peer| {
            sum.checked_add(peer.edge_count)
                .ok_or("inter-object edge count overflow")
        })?;
        let groups_limit = device.limits().max_compute_workgroups_per_dimension;
        if face_count.div_ceil(64) > groups_limit || edge_count.div_ceil(64) > groups_limit {
            return Err("inter-object broadphase dispatch exceeds GPU limit".into());
        }

        let use_batch = self.batch_pipeline.is_some() && face_count > 0 && edge_count > 0;
        if face_count > 0 {
            let leaf_count = face_count
                .div_ceil(8)
                .checked_next_power_of_two()
                .ok_or("inter-object triangle hash capacity overflow")?;
            if leaf_count.saturating_mul(2).div_ceil(64) > groups_limit {
                return Err("inter-object triangle hash dispatch exceeds GPU limit".into());
            }
            if face_count > self.face_capacity || leaf_count > self.face_leaf_capacity {
                let capacity = face_count.checked_next_power_of_two().unwrap_or(face_count);
                self.scene_faces = Some(new_storage(
                    device,
                    "deform scene triangles",
                    u64::from(capacity) * 64,
                )?);
                self.face_bounds = Some(new_storage(
                    device,
                    "deform triangle BVH nodes",
                    u64::from(leaf_count) * 2 * 32,
                )?);
                self.face_capacity = capacity;
                self.face_leaf_capacity = leaf_count;
            }
            let faces = self.scene_faces.as_ref().unwrap();
            let heads = self.face_bounds.as_ref().unwrap();
            let info = new_uniform(device, "deform triangle broadphase info");
            queue.write_buffer(
                &info,
                0,
                &uniform_bytes([face_count, leaf_count, 0, 0, 0, 0, 0, 0]),
            );
            self.insert_group = Some(bind(
                device,
                &self.insert,
                "deform triangle BVH refit",
                &[
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: faces.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: heads.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: info.as_entire_binding(),
                    },
                ],
            ));
            let mut offset = 0u32;
            for peer in meshes
                .iter()
                .filter(|peer| !use_batch && peer.face_count != 0)
            {
                let params = new_uniform(device, "deform triangle source info");
                queue.write_buffer(
                    &params,
                    0,
                    &uniform_bytes([
                        offset,
                        peer.face_count,
                        peer.object_id as u32,
                        (peer.object_id >> 32) as u32,
                        0,
                        0,
                        0,
                        0,
                    ]),
                );
                let group = bind(
                    device,
                    &self.expand,
                    "deform triangle source",
                    &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: params.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: peer.positions.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: peer.faces.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: faces.as_entire_binding(),
                        },
                    ],
                );
                self.expands.push(ExpandDispatch {
                    group,
                    workgroups: peer.face_count.div_ceil(64),
                });
                offset += peer.face_count;
            }
            self.scene_info = Some(info);
            self.face_leaves = leaf_count;
            self.triangle_count = face_count;
        }

        if edge_count > 0 {
            let leaf_count = edge_count
                .div_ceil(8)
                .checked_next_power_of_two()
                .ok_or("inter-object edge hash capacity overflow")?;
            if leaf_count.saturating_mul(2).div_ceil(64) > groups_limit {
                return Err("inter-object edge hash dispatch exceeds GPU limit".into());
            }
            if edge_count > self.edge_capacity || leaf_count > self.edge_leaf_capacity {
                let capacity = edge_count.checked_next_power_of_two().unwrap_or(edge_count);
                self.scene_edges = Some(new_storage(
                    device,
                    "deform scene edges",
                    u64::from(capacity) * 48,
                )?);
                self.edge_bounds = Some(new_storage(
                    device,
                    "deform edge BVH nodes",
                    u64::from(leaf_count) * 2 * 32,
                )?);
                self.edge_capacity = capacity;
                self.edge_leaf_capacity = leaf_count;
            }
            let edges = self.scene_edges.as_ref().unwrap();
            let heads = self.edge_bounds.as_ref().unwrap();
            let info = new_uniform(device, "deform edge broadphase info");
            queue.write_buffer(
                &info,
                0,
                &uniform_bytes([edge_count, leaf_count, 0, 0, 0, 0, 0, 0]),
            );
            self.edge_insert_group = Some(bind(
                device,
                &self.edge_insert,
                "deform edge BVH refit",
                &[
                    wgpu::BindGroupEntry {
                        binding: 10,
                        resource: edges.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 11,
                        resource: heads.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 14,
                        resource: info.as_entire_binding(),
                    },
                ],
            ));
            let mut offset = 0u32;
            for peer in meshes
                .iter()
                .filter(|peer| !use_batch && peer.edge_count != 0)
            {
                let params = new_uniform(device, "deform edge source info");
                queue.write_buffer(
                    &params,
                    0,
                    &uniform_bytes([
                        offset,
                        peer.edge_count,
                        peer.object_id as u32,
                        (peer.object_id >> 32) as u32,
                        0,
                        0,
                        0,
                        0,
                    ]),
                );
                let group = bind(
                    device,
                    &self.edge_expand,
                    "deform edge source",
                    &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: params.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: peer.positions.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 9,
                            resource: peer.edges.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 10,
                            resource: edges.as_entire_binding(),
                        },
                    ],
                );
                self.edge_expands.push(ExpandDispatch {
                    group,
                    workgroups: peer.edge_count.div_ceil(64),
                });
                offset += peer.edge_count;
            }
            self.edge_info = Some(info);
            self.edge_leaves = leaf_count;
            self.edge_count = edge_count;
        }
        if use_batch {
            let (output, batches) = self.batch_pipeline.as_ref().unwrap().prepare(
                device,
                queue,
                meshes,
                self.scene_faces.as_ref().unwrap(),
                self.scene_edges.as_ref().unwrap(),
            );
            self.batch_output = Some(output);
            self.batch_expands = batches;
        }
        self.prepared_meshes = meshes.to_vec();
        Ok(())
    }

    /// Source expansion dispatches per AfterPredict hook; excludes hash/query.
    pub fn expansion_dispatch_counts(&self) -> (u32, u32) {
        (
            self.batch_expands.len() as u32,
            (self.expands.len() + self.edge_expands.len()) as u32,
        )
    }

    pub fn hooks_for(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        owner: u64,
        buffers: &SimulationBuffers,
        options: StepOptions,
    ) -> Result<PeerContactHooks<'_>, String> {
        self.hooks_for_impl(device, queue, owner, buffers, options, None)
    }

    /// The reserved dimensions drive dispatch; authoritative active counts
    /// are read from GPU topology by every VT/EE query.
    pub fn hooks_for_resident(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        owner: u64,
        buffers: &SimulationBuffers,
        options: StepOptions,
        resident: &graphon_deform::gpu::resident_cloth::GpuResidentCloth,
    ) -> Result<PeerContactHooks<'_>, String> {
        self.hooks_for_impl(device, queue, owner, buffers, options, Some(resident))
    }
    fn hooks_for_impl(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        owner: u64,
        buffers: &SimulationBuffers,
        options: StepOptions,
        resident: Option<&graphon_deform::gpu::resident_cloth::GpuResidentCloth>,
    ) -> Result<PeerContactHooks<'_>, String> {
        let counts = resident.map_or_else(|| buffers.topology_counts(), |r| r.capacity_counts());
        let active_counts = if let Some(r) = resident {
            r.state().clone()
        } else {
            let b = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("static peer active counts"),
                size: 32,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(
                &b,
                0,
                &uniform_bytes([
                    counts.vertices,
                    counts.faces,
                    counts.edges,
                    counts.hinges,
                    0,
                    0,
                    0,
                    0,
                ]),
            );
            b
        };
        let radius = options.contact_radius.max(1.0e-5) as f32;
        let search = (options.query_radius.max(options.contact_radius)) as f32;
        let stiffness = options.contact_stiffness as f32;
        if !radius.is_finite()
            || !search.is_finite()
            || !stiffness.is_finite()
            || radius <= 0.0
            || search <= 0.0
            || stiffness <= 0.0
        {
            return Err("invalid inter-object contact settings".into());
        }
        let mut face_query_info = None;
        let mut edge_query_info = None;
        let query_group = if self.triangle_count > 0 && counts.vertices > 0 {
            let info = new_uniform(device, "deform peer vertex contact info");
            queue.write_buffer(
                &info,
                0,
                &uniform_bytes([
                    self.triangle_count,
                    self.face_leaves,
                    counts.vertices,
                    owner as u32,
                    (owner >> 32) as u32,
                    search.to_bits(),
                    radius.to_bits(),
                    stiffness.to_bits(),
                ]),
            );
            face_query_info = Some(info.clone());
            Some(bind(
                device,
                &self.query,
                "deform peer vertex contact query",
                &[
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: self.scene_faces.as_ref().unwrap().as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: self.face_bounds.as_ref().unwrap().as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: info.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: buffers.get("candidate").as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 8,
                        resource: buffers.get("grad_u32").as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 15,
                        resource: active_counts.as_entire_binding(),
                    },
                ],
            ))
        } else {
            None
        };
        let edge_group = if self.edge_count > 0 && counts.edges > 0 {
            let info = new_uniform(device, "deform peer edge contact info");
            queue.write_buffer(
                &info,
                0,
                &uniform_bytes([
                    self.edge_count,
                    self.edge_leaves,
                    counts.edges,
                    owner as u32,
                    (owner >> 32) as u32,
                    search.to_bits(),
                    radius.to_bits(),
                    stiffness.to_bits(),
                ]),
            );
            edge_query_info = Some(info.clone());
            Some(bind(
                device,
                &self.edge_query,
                "deform peer edge contact query",
                &[
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: buffers.get("candidate").as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 8,
                        resource: buffers.get("grad_u32").as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 15,
                        resource: active_counts.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 10,
                        resource: self.scene_edges.as_ref().unwrap().as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 11,
                        resource: self.edge_bounds.as_ref().unwrap().as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 13,
                        resource: buffers.get("edges").as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 14,
                        resource: info.as_entire_binding(),
                    },
                ],
            ))
        } else {
            None
        };
        let combined_group = if let (Some(face), Some(edge)) = (&face_query_info, &edge_query_info)
        {
            Some(bind(
                device,
                &self.combined_query,
                "combined peer VT/EE query",
                &[
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: self.scene_faces.as_ref().unwrap().as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: self.face_bounds.as_ref().unwrap().as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: face.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: buffers.get("candidate").as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 8,
                        resource: buffers.get("grad_u32").as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 15,
                        resource: active_counts.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 10,
                        resource: self.scene_edges.as_ref().unwrap().as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 11,
                        resource: self.edge_bounds.as_ref().unwrap().as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 13,
                        resource: buffers.get("edges").as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 14,
                        resource: edge.as_entire_binding(),
                    },
                ],
            ))
        } else {
            None
        };
        Ok(PeerContactHooks {
            scene: Some(self),
            query_group,
            edge_group,
            combined_group,
            peer_snapshot_ready: false,
            refits: 0,
            reused_substeps: 0,
            query_dispatches: 0,
            groups: counts.vertices.div_ceil(64),
            edge_groups: counts.edges.div_ceil(64),
            batched_dispatches: 0,
            legacy_dispatches: 0,
        })
    }
}

/// A hook lives for one solver call and advances at fixed substep boundaries.
pub struct PeerContactHooks<'a> {
    scene: Option<&'a InterObjectGpuContacts>,
    query_group: Option<wgpu::BindGroup>,
    edge_group: Option<wgpu::BindGroup>,
    combined_group: Option<wgpu::BindGroup>,
    peer_snapshot_ready: bool,
    refits: u64,
    reused_substeps: u64,
    query_dispatches: u64,
    groups: u32,
    edge_groups: u32,
    batched_dispatches: u64,
    legacy_dispatches: u64,
}
impl PeerContactHooks<'_> {
    pub fn expansion_workload(&self) -> (u64, u64) {
        (self.batched_dispatches, self.legacy_dispatches)
    }
    pub fn contact_workload(&self) -> (u64, u64, u64) {
        (self.refits, self.reused_substeps, self.query_dispatches)
    }
    pub fn disabled() -> Self {
        Self {
            scene: None,
            query_group: None,
            edge_group: None,
            combined_group: None,
            peer_snapshot_ready: false,
            refits: 0,
            reused_substeps: 0,
            query_dispatches: 0,
            groups: 0,
            edge_groups: 0,
            batched_dispatches: 0,
            legacy_dispatches: 0,
        }
    }
}

/// A missing or unsupported GPU pipeline only disables inter-object contacts.
pub fn make_peer_hooks<'a>(
    scene: Option<&'a InterObjectGpuContacts>,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    owner: u64,
    buffers: &SimulationBuffers,
    options: StepOptions,
) -> Result<PeerContactHooks<'a>, String> {
    match scene {
        Some(scene) => scene.hooks_for(device, queue, owner, buffers, options),
        None => Ok(PeerContactHooks::disabled()),
    }
}

impl SolverHooks for PeerContactHooks<'_> {
    fn allows_substep_batching(&self) -> bool {
        true
    }

    fn encode(
        &mut self,
        point: HookPoint,
        tick: FixedTick,
        context: SubstepContext,
        pass: &mut wgpu::ComputePass<'_>,
        buffers: &SimulationBuffers,
    ) {
        self.encode_profiled(point, tick, context, pass, buffers, None);
    }

    fn encode_profiled(
        &mut self,
        point: HookPoint,
        _tick: FixedTick,
        _context: SubstepContext,
        pass: &mut wgpu::ComputePass<'_>,
        _buffers: &SimulationBuffers,
        profile: Option<&HookKernelProfiler<'_>>,
    ) {
        let Some(scene) = self.scene else {
            return;
        };
        match point {
            HookPoint::AfterPredict => {
                if self.query_group.is_none() && self.edge_group.is_none() {
                    return;
                }
                if self.peer_snapshot_ready {
                    self.reused_substeps += 1;
                    return;
                }
                self.peer_snapshot_ready = true;
                self.refits += 1;
                let expanded = profile.and_then(|p| p.begin(pass, 0, "PeerExpand"));
                if (self.query_group.is_some() || self.edge_group.is_some())
                    && scene.batch_output.is_some()
                {
                    self.batched_dispatches += scene.batch_expands.len() as u64;
                } else {
                    if self.query_group.is_some() {
                        self.legacy_dispatches += scene.expands.len() as u64;
                    }
                    if self.edge_group.is_some() {
                        self.legacy_dispatches += scene.edge_expands.len() as u64;
                    }
                }
                if (self.query_group.is_some() || self.edge_group.is_some())
                    && scene.batch_output.is_some()
                {
                    scene.batch_pipeline.as_ref().unwrap().encode(
                        pass,
                        scene.batch_output.as_ref().unwrap(),
                        &scene.batch_expands,
                    );
                }
                if self.query_group.is_some() && !scene.expands.is_empty() {
                    pass.set_pipeline(&scene.expand);
                    for dispatch in &scene.expands {
                        pass.set_bind_group(0, &dispatch.group, &[]);
                        pass.dispatch_workgroups(dispatch.workgroups, 1, 1);
                    }
                }
                if self.edge_group.is_some() && !scene.edge_expands.is_empty() {
                    pass.set_pipeline(&scene.edge_expand);
                    for dispatch in &scene.edge_expands {
                        pass.set_bind_group(0, &dispatch.group, &[]);
                        pass.dispatch_workgroups(dispatch.workgroups, 1, 1);
                    }
                }
                if let Some(p) = profile {
                    p.end(pass, expanded);
                }
                if self.query_group.is_some() {
                    let pair = profile.and_then(|p| p.begin(pass, 1, "PeerRefitVT"));
                    pass.set_pipeline(&scene.insert);
                    pass.set_bind_group(0, scene.insert_group.as_ref().unwrap(), &[]);
                    pass.dispatch_workgroups((scene.face_leaves * 2 - 1).div_ceil(64), 1, 1);
                    if let Some(p) = profile {
                        p.end(pass, pair);
                    }
                }
                if self.edge_group.is_some() {
                    let pair = profile.and_then(|p| p.begin(pass, 2, "PeerRefitEE"));
                    pass.set_pipeline(&scene.edge_insert);
                    pass.set_bind_group(0, scene.edge_insert_group.as_ref().unwrap(), &[]);
                    pass.dispatch_workgroups((scene.edge_leaves * 2 - 1).div_ceil(64), 1, 1);
                    if let Some(p) = profile {
                        p.end(pass, pair);
                    }
                }
            }
            HookPoint::AfterContact => {
                if let Some(group) = self.combined_group.as_ref() {
                    let pair = profile.and_then(|p| p.begin(pass, 3, "PeerQueryCombined"));
                    pass.set_pipeline(&scene.combined_query);
                    pass.set_bind_group(0, group, &[]);
                    pass.dispatch_workgroups(self.groups.max(self.edge_groups), 2, 1);
                    self.query_dispatches += 1;
                    if let Some(p) = profile {
                        p.end(pass, pair);
                    }
                    return;
                }
                if let Some(group) = self.query_group.as_ref() {
                    let pair = profile.and_then(|p| p.begin(pass, 4, "PeerQueryVT"));
                    pass.set_pipeline(&scene.query);
                    pass.set_bind_group(0, group, &[]);
                    pass.dispatch_workgroups(self.groups, 1, 1);
                    self.query_dispatches += 1;
                    if let Some(p) = profile {
                        p.end(pass, pair);
                    }
                }
                if let Some(group) = self.edge_group.as_ref() {
                    let pair = profile.and_then(|p| p.begin(pass, 5, "PeerQueryEE"));
                    pass.set_pipeline(&scene.edge_query);
                    pass.set_bind_group(0, group, &[]);
                    pass.dispatch_workgroups(self.edge_groups, 1, 1);
                    self.query_dispatches += 1;
                    if let Some(p) = profile {
                        p.end(pass, pair);
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod gpu_batch_tests {
    use super::*;

    #[test]
    #[ignore = "physical GPU, independent peer mesh expansion A/B"]
    fn peer_batch_matches_legacy_gpu() {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .unwrap();
        let info = adapter.get_info();
        assert!(matches!(
            info.device_type,
            wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
        ));
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: graphon_gfx::desktop_limits(&adapter),
            ..Default::default()
        }))
        .unwrap();
        let upload = |data: &[u8]| {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("peer A/B input"),
                size: data.len().max(16) as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&buffer, 0, data);
            buffer
        };
        let mut meshes = Vec::new();
        for object in 0..5u32 {
            let n = 67 + object * 13;
            let positions: Vec<_> = (0..n)
                .map(|i| [object as f32 * 4.0, i as f32 * 0.1, 0.25, 1.0])
                .collect();
            let faces: Vec<_> = (0..n - 2)
                .map(|i| {
                    if i % 7 == 0 {
                        [i, i + 1, i + 2, 1]
                    } else {
                        [i, i + 1, i + 2, 0]
                    }
                })
                .collect();
            let edges: Vec<_> = (0..n - 1)
                .map(|i| {
                    if i % 11 == 0 {
                        [u32::MAX, u32::MAX]
                    } else {
                        [i, i + 1]
                    }
                })
                .collect();
            meshes.push(PeerMesh {
                object_id: 0x1234_5678_0000_0000u64 + u64::from(object),
                positions: upload(
                    &positions
                        .iter()
                        .flatten()
                        .flat_map(|x| x.to_le_bytes())
                        .collect::<Vec<_>>(),
                ),
                faces: upload(
                    &faces
                        .iter()
                        .flatten()
                        .flat_map(|x| x.to_le_bytes())
                        .collect::<Vec<_>>(),
                ),
                face_count: faces.len() as u32,
                edges: upload(
                    &edges
                        .iter()
                        .flatten()
                        .flat_map(|x| x.to_le_bytes())
                        .collect::<Vec<_>>(),
                ),
                edge_count: edges.len() as u32,
            });
        }
        let mut batched = InterObjectGpuContacts::new(&device).unwrap();
        assert!(
            batched.batch_pipeline.is_some(),
            "physical GPU batch pipeline unavailable"
        );
        let mut legacy = InterObjectGpuContacts::new(&device).unwrap();
        legacy.batch_pipeline = None;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        for count in [2, 3, 4, 5] {
            batched.prepare(&device, &queue, &meshes[..count]).unwrap();
            legacy.prepare(&device, &queue, &meshes[..count]).unwrap();
            assert_eq!(
                batched.expansion_dispatch_counts(),
                ((count as u32).div_ceil(3), 0)
            );
            assert_eq!(legacy.expansion_dispatch_counts(), (0, count as u32 * 2));
            let fb = u64::from(batched.triangle_count) * 64;
            let eb = u64::from(batched.edge_count) * 48;
            let bytes = fb + eb;
            let staging = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("peer A/B output"),
                size: bytes * 2,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                batched.batch_pipeline.as_ref().unwrap().encode(
                    &mut pass,
                    batched.batch_output.as_ref().unwrap(),
                    &batched.batch_expands,
                );
                pass.set_pipeline(&legacy.expand);
                for dispatch in &legacy.expands {
                    pass.set_bind_group(0, &dispatch.group, &[]);
                    pass.dispatch_workgroups(dispatch.workgroups, 1, 1);
                }
                pass.set_pipeline(&legacy.edge_expand);
                for dispatch in &legacy.edge_expands {
                    pass.set_bind_group(0, &dispatch.group, &[]);
                    pass.dispatch_workgroups(dispatch.workgroups, 1, 1);
                }
            }
            for (offset, scene) in [(0, &batched), (bytes, &legacy)] {
                encoder.copy_buffer_to_buffer(
                    scene.scene_faces.as_ref().unwrap(),
                    0,
                    &staging,
                    offset,
                    fb,
                );
                encoder.copy_buffer_to_buffer(
                    scene.scene_edges.as_ref().unwrap(),
                    0,
                    &staging,
                    offset + fb,
                    eb,
                );
            }
            queue.submit([encoder.finish()]);
            let (tx, rx) = std::sync::mpsc::channel();
            staging.slice(..).map_async(wgpu::MapMode::Read, move |r| {
                let _ = tx.send(r);
            });
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            rx.recv().unwrap().unwrap();
            let mapped = staging.slice(..).get_mapped_range().unwrap();
            assert_eq!(
                &mapped[..bytes as usize],
                &mapped[bytes as usize..],
                "peer geometry differs for {count} objects"
            );
            drop(mapped);
            staging.unmap();
            println!(
                "peer A/B objects={count} dispatches={} -> {} bytes={bytes} exact",
                count * 2,
                count.div_ceil(3)
            );
        }
        assert!(pollster::block_on(scope.pop()).is_none());
        println!("peer A/B GPU {}", info.name);
    }
}
