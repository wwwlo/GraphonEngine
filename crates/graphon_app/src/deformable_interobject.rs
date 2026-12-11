//! Shared scene-wide GPU spatial hash for collisions between deformable instances.
//!
//! Every fixed substep expands the current GPU positions of peer triangles,
//! rebuilds a global centroid hash, and injects VT contact gradients before
//! the tinyNeDO neural iteration. No CPU position readback or frame-rate step.
use graphon_deform::{
    gpu::simulation_buffers::SimulationBuffers,
    solver::{
        gpu_schedule::SolverHooks,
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

pub struct InterObjectGpuContacts {
    expand: wgpu::ComputePipeline,
    clear: wgpu::ComputePipeline,
    insert: wgpu::ComputePipeline,
    query: wgpu::ComputePipeline,
    edge_expand: wgpu::ComputePipeline,
    edge_clear: wgpu::ComputePipeline,
    edge_insert: wgpu::ComputePipeline,
    edge_query: wgpu::ComputePipeline,
    scene_edges: Option<wgpu::Buffer>,
    edge_hash_head: Option<wgpu::Buffer>,
    edge_hash_next: Option<wgpu::Buffer>,
    edge_info: Option<wgpu::Buffer>,
    edge_clear_group: Option<wgpu::BindGroup>,
    edge_insert_group: Option<wgpu::BindGroup>,
    edge_expands: Vec<ExpandDispatch>,
    edge_count: u32,
    edge_hash_mask: u32,
    edge_capacity: u32,
    edge_hash_capacity: u32,
    scene_faces: Option<wgpu::Buffer>,
    hash_head: Option<wgpu::Buffer>,
    hash_next: Option<wgpu::Buffer>,
    scene_info: Option<wgpu::Buffer>,
    clear_group: Option<wgpu::BindGroup>,
    insert_group: Option<wgpu::BindGroup>,
    expands: Vec<ExpandDispatch>,
    triangle_count: u32,
    hash_mask: u32,
    face_capacity: u32,
    hash_capacity: u32,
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
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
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
        let clear = make("clear_hash");
        let insert = make("insert_faces");
        let query = make("query_vertices");
        let edge_expand = make("expand_edges");
        let edge_clear = make("clear_edge_hash");
        let edge_insert = make("insert_edges");
        let edge_query = make("query_local_edges");
        if let Some(error) = pollster::block_on(error_scope.pop()) {
            return Err(format!("inter-object GPU shader validation: {error}"));
        }
        Ok(Self {
            expand,
            clear,
            insert,
            query,
            edge_expand,
            edge_clear,
            edge_insert,
            edge_query,
            scene_edges: None,
            edge_hash_head: None,
            edge_hash_next: None,
            edge_info: None,
            edge_clear_group: None,
            edge_insert_group: None,
            edge_expands: Vec::new(),
            edge_count: 0,
            edge_hash_mask: 0,
            edge_capacity: 0,
            edge_hash_capacity: 0,
            scene_faces: None,
            hash_head: None,
            hash_next: None,
            scene_info: None,
            clear_group: None,
            insert_group: None,
            expands: Vec::new(),
            triangle_count: 0,
            hash_mask: 0,
            face_capacity: 0,
            hash_capacity: 0,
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
        self.expands.clear();
        self.edge_expands.clear();
        self.triangle_count = 0;
        self.edge_count = 0;
        self.clear_group = None;
        self.insert_group = None;
        self.edge_clear_group = None;
        self.edge_insert_group = None;
        // A single owner cannot have inter-object contacts; avoid all
        // hash uploads/dispatches in the common single-cloth Play case.
        let mut owners = std::collections::BTreeSet::new();
        owners.extend(meshes.iter().map(|peer| peer.object_id));
        if owners.len() < 2 {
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

        if face_count > 0 {
            let hash_size = face_count
                .checked_mul(2)
                .and_then(u32::checked_next_power_of_two)
                .ok_or("inter-object triangle hash capacity overflow")?;
            if hash_size.div_ceil(64) > groups_limit {
                return Err("inter-object triangle hash dispatch exceeds GPU limit".into());
            }
            if face_count > self.face_capacity || hash_size > self.hash_capacity {
                let capacity = face_count.checked_next_power_of_two().unwrap_or(face_count);
                self.scene_faces = Some(new_storage(
                    device,
                    "deform scene triangles",
                    u64::from(capacity) * 64,
                )?);
                self.hash_next = Some(new_storage(
                    device,
                    "deform triangle hash next",
                    u64::from(capacity) * 4,
                )?);
                self.hash_head = Some(new_storage(
                    device,
                    "deform triangle hash heads",
                    u64::from(hash_size) * 4,
                )?);
                self.face_capacity = capacity;
                self.hash_capacity = hash_size;
            }
            let faces = self.scene_faces.as_ref().unwrap();
            let heads = self.hash_head.as_ref().unwrap();
            let next = self.hash_next.as_ref().unwrap();
            let info = new_uniform(device, "deform triangle broadphase info");
            queue.write_buffer(
                &info,
                0,
                &uniform_bytes([face_count, hash_size - 1, 0, 0, 0, 0, 0, 0]),
            );
            self.clear_group = Some(bind(
                device,
                &self.clear,
                "deform triangle hash clear",
                &[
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
            self.insert_group = Some(bind(
                device,
                &self.insert,
                "deform triangle hash insert",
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
                        binding: 5,
                        resource: next.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: info.as_entire_binding(),
                    },
                ],
            ));
            let mut offset = 0u32;
            for peer in meshes.iter().filter(|peer| peer.face_count != 0) {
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
            self.hash_mask = hash_size - 1;
            self.triangle_count = face_count;
        }

        if edge_count > 0 {
            let hash_size = edge_count
                .checked_mul(2)
                .and_then(u32::checked_next_power_of_two)
                .ok_or("inter-object edge hash capacity overflow")?;
            if hash_size.div_ceil(64) > groups_limit {
                return Err("inter-object edge hash dispatch exceeds GPU limit".into());
            }
            if edge_count > self.edge_capacity || hash_size > self.edge_hash_capacity {
                let capacity = edge_count.checked_next_power_of_two().unwrap_or(edge_count);
                self.scene_edges = Some(new_storage(
                    device,
                    "deform scene edges",
                    u64::from(capacity) * 48,
                )?);
                self.edge_hash_next = Some(new_storage(
                    device,
                    "deform edge hash next",
                    u64::from(capacity) * 4,
                )?);
                self.edge_hash_head = Some(new_storage(
                    device,
                    "deform edge hash heads",
                    u64::from(hash_size) * 4,
                )?);
                self.edge_capacity = capacity;
                self.edge_hash_capacity = hash_size;
            }
            let edges = self.scene_edges.as_ref().unwrap();
            let heads = self.edge_hash_head.as_ref().unwrap();
            let next = self.edge_hash_next.as_ref().unwrap();
            let info = new_uniform(device, "deform edge broadphase info");
            queue.write_buffer(
                &info,
                0,
                &uniform_bytes([edge_count, hash_size - 1, 0, 0, 0, 0, 0, 0]),
            );
            self.edge_clear_group = Some(bind(
                device,
                &self.edge_clear,
                "deform edge hash clear",
                &[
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
            self.edge_insert_group = Some(bind(
                device,
                &self.edge_insert,
                "deform edge hash insert",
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
                        binding: 12,
                        resource: next.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 14,
                        resource: info.as_entire_binding(),
                    },
                ],
            ));
            let mut offset = 0u32;
            for peer in meshes.iter().filter(|peer| peer.edge_count != 0) {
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
            self.edge_hash_mask = hash_size - 1;
            self.edge_count = edge_count;
        }
        Ok(())
    }

    pub fn hooks_for(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        owner: u64,
        buffers: &SimulationBuffers,
        options: StepOptions,
    ) -> Result<PeerContactHooks<'_>, String> {
        let counts = buffers.topology_counts();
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
        let query_group = if self.triangle_count > 0 && counts.vertices > 0 {
            let info = new_uniform(device, "deform peer vertex contact info");
            queue.write_buffer(
                &info,
                0,
                &uniform_bytes([
                    self.triangle_count,
                    self.hash_mask,
                    counts.vertices,
                    owner as u32,
                    (owner >> 32) as u32,
                    search.to_bits(),
                    radius.to_bits(),
                    stiffness.to_bits(),
                ]),
            );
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
                        resource: self.hash_head.as_ref().unwrap().as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: self.hash_next.as_ref().unwrap().as_entire_binding(),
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
                    self.edge_hash_mask,
                    counts.edges,
                    owner as u32,
                    (owner >> 32) as u32,
                    search.to_bits(),
                    radius.to_bits(),
                    stiffness.to_bits(),
                ]),
            );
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
                        binding: 10,
                        resource: self.scene_edges.as_ref().unwrap().as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 11,
                        resource: self.edge_hash_head.as_ref().unwrap().as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 12,
                        resource: self.edge_hash_next.as_ref().unwrap().as_entire_binding(),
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
        Ok(PeerContactHooks {
            scene: Some(self),
            query_group,
            edge_group,
            groups: counts.vertices.div_ceil(64),
            edge_groups: counts.edges.div_ceil(64),
        })
    }
}

/// A hook lives for one solver call and advances at fixed substep boundaries.
pub struct PeerContactHooks<'a> {
    scene: Option<&'a InterObjectGpuContacts>,
    query_group: Option<wgpu::BindGroup>,
    edge_group: Option<wgpu::BindGroup>,
    groups: u32,
    edge_groups: u32,
}
impl PeerContactHooks<'_> {
    pub fn disabled() -> Self {
        Self {
            scene: None,
            query_group: None,
            edge_group: None,
            groups: 0,
            edge_groups: 0,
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
        _tick: FixedTick,
        _context: SubstepContext,
        pass: &mut wgpu::ComputePass<'_>,
        _buffers: &SimulationBuffers,
    ) {
        let Some(scene) = self.scene else {
            return;
        };
        match point {
            HookPoint::AfterPredict => {
                if self.query_group.is_some() {
                    pass.set_pipeline(&scene.expand);
                    for dispatch in &scene.expands {
                        pass.set_bind_group(0, &dispatch.group, &[]);
                        pass.dispatch_workgroups(dispatch.workgroups, 1, 1);
                    }
                    pass.set_pipeline(&scene.clear);
                    pass.set_bind_group(0, scene.clear_group.as_ref().unwrap(), &[]);
                    pass.dispatch_workgroups((scene.hash_mask + 1).div_ceil(64), 1, 1);
                    pass.set_pipeline(&scene.insert);
                    pass.set_bind_group(0, scene.insert_group.as_ref().unwrap(), &[]);
                    pass.dispatch_workgroups(scene.triangle_count.div_ceil(64), 1, 1);
                }
                if self.edge_group.is_some() {
                    pass.set_pipeline(&scene.edge_expand);
                    for dispatch in &scene.edge_expands {
                        pass.set_bind_group(0, &dispatch.group, &[]);
                        pass.dispatch_workgroups(dispatch.workgroups, 1, 1);
                    }
                    pass.set_pipeline(&scene.edge_clear);
                    pass.set_bind_group(0, scene.edge_clear_group.as_ref().unwrap(), &[]);
                    pass.dispatch_workgroups((scene.edge_hash_mask + 1).div_ceil(64), 1, 1);
                    pass.set_pipeline(&scene.edge_insert);
                    pass.set_bind_group(0, scene.edge_insert_group.as_ref().unwrap(), &[]);
                    pass.dispatch_workgroups(scene.edge_count.div_ceil(64), 1, 1);
                }
            }
            HookPoint::AfterContact => {
                if let Some(group) = self.query_group.as_ref() {
                    pass.set_pipeline(&scene.query);
                    pass.set_bind_group(0, group, &[]);
                    pass.dispatch_workgroups(self.groups, 1, 1);
                }
                if let Some(group) = self.edge_group.as_ref() {
                    pass.set_pipeline(&scene.edge_query);
                    pass.set_bind_group(0, group, &[]);
                    pass.dispatch_workgroups(self.edge_groups, 1, 1);
                }
            }
            _ => {}
        }
    }
}
