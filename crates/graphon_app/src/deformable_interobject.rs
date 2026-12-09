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

fn new_storage(device: &wgpu::Device, label: &'static str, size: u64) -> Result<wgpu::Buffer, String> {
    let limits = device.limits();
    let max = limits.max_buffer_size.min(u64::from(limits.max_storage_buffer_binding_size));
    if size > max { return Err(format!("{label} exceeds GPU storage buffer limit")); }
    Ok(device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size.max(16),
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    }))
}
fn new_uniform(device: &wgpu::Device, label: &'static str) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label), size: 32,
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
        device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("deform inter-object shared spatial hash"),
            source: wgpu::ShaderSource::Wgsl(include_str!("deformable_interobject.wgsl").into()),
        });
        let make = |name| device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(name),
            layout: None,
            module: &module,
            entry_point: Some(name),
            compilation_options: Default::default(),
            cache: None,
        });
        let expand = make("expand_faces");
        let clear = make("clear_hash");
        let insert = make("insert_faces");
        let query = make("query_vertices");
        if let Some(error) = pollster::block_on(device.pop_error_scope()) {
            return Err(format!("inter-object GPU shader validation: {error}"));
        }
        Ok(Self {
            expand, clear, insert, query,
            scene_faces: None, hash_head: None, hash_next: None, scene_info: None,
            clear_group: None, insert_group: None, expands: Vec::new(),
            triangle_count: 0, hash_mask: 0, face_capacity: 0, hash_capacity: 0,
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
        let count = meshes.iter().try_fold(0u32, |sum, peer| {
            sum.checked_add(peer.face_count).ok_or("inter-object triangle count overflow")
        })?;
        self.triangle_count = 0;
        if count == 0 { return Ok(()); }
        let groups_limit = device.limits().max_compute_workgroups_per_dimension;
        if count.div_ceil(64) > groups_limit {
            return Err("inter-object triangle dispatch exceeds GPU limit".into());
        }
        let desired_hash = count.checked_mul(2)
            .and_then(u32::checked_next_power_of_two)
            .ok_or("inter-object hash capacity overflow")?;
        if count > self.face_capacity || desired_hash > self.hash_capacity {
            let face_capacity = count.checked_next_power_of_two().unwrap_or(count);
            let hash_capacity = desired_hash;
            self.scene_faces = Some(new_storage(
                device, "deform scene triangles", u64::from(face_capacity) * 64
            )?);
            self.hash_next = Some(new_storage(
                device, "deform scene hash next", u64::from(face_capacity) * 4
            )?);
            self.hash_head = Some(new_storage(
                device, "deform scene hash heads", u64::from(hash_capacity) * 4
            )?);
            self.face_capacity = face_capacity;
            self.hash_capacity = hash_capacity;
        }
        let scene = self.scene_faces.as_ref().expect("face buffer allocated");
        let heads = self.hash_head.as_ref().expect("hash buffer allocated");
        let next = self.hash_next.as_ref().expect("hash next allocated");
        let scene_info = new_uniform(device, "deform broadphase info");
        queue.write_buffer(&scene_info, 0, &uniform_bytes([
            count, desired_hash - 1, 0, 0, 0, 0, 0, 0
        ]));
        self.clear_group = Some(bind(device, &self.clear, "deform hash clear group", &[
            wgpu::BindGroupEntry { binding: 4, resource: heads.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 6, resource: scene_info.as_entire_binding() },
        ]));
        self.insert_group = Some(bind(device, &self.insert, "deform hash insert group", &[
            wgpu::BindGroupEntry { binding: 3, resource: scene.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 4, resource: heads.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 5, resource: next.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 6, resource: scene_info.as_entire_binding() },
        ]));
        let mut offset = 0u32;
        for peer in meshes.iter().filter(|peer| peer.face_count != 0) {
            if peer.face_count.div_ceil(64) > groups_limit {
                return Err("inter-object peer dispatch exceeds GPU limit".into());
            }
            let info = new_uniform(device, "deform peer mesh info");
            queue.write_buffer(&info, 0, &uniform_bytes([
                offset, peer.face_count, peer.object_id as u32,
                (peer.object_id >> 32) as u32, 0, 0, 0, 0
            ]));
            let group = bind(device, &self.expand, "deform peer geometry upload", &[
                wgpu::BindGroupEntry { binding: 0, resource: info.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: peer.positions.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: peer.faces.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 3, resource: scene.as_entire_binding() },
            ]);
            self.expands.push(ExpandDispatch {
                group, workgroups: peer.face_count.div_ceil(64),
            });
            offset += peer.face_count;
        }
        self.scene_info = Some(scene_info);
        self.hash_mask = desired_hash - 1;
        self.triangle_count = count;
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
        let vertices = buffers.topology_counts().vertices;
        if self.triangle_count == 0 || vertices == 0 {
            return Ok(PeerContactHooks { scene: Some(self), query_group: None, groups: 0 });
        }
        let radius = options.contact_radius.max(1.0e-5) as f32;
        let search = (options.query_radius.max(options.contact_radius)) as f32;
        if !radius.is_finite() || !search.is_finite() {
            return Err("non-finite inter-object contact radius".into());
        }
        let info = new_uniform(device, "deform inter-object contact uniform");
        queue.write_buffer(&info, 0, &uniform_bytes([
            self.triangle_count, self.hash_mask, vertices, owner as u32,
            (owner >> 32) as u32, search.to_bits(), radius.to_bits(),
            (options.contact_stiffness as f32).to_bits(),
        ]));
        let group = bind(device, &self.query, "deform peer contact query", &[
            wgpu::BindGroupEntry {
                binding: 3, resource: self.scene_faces.as_ref().unwrap().as_entire_binding()
            },
            wgpu::BindGroupEntry {
                binding: 4, resource: self.hash_head.as_ref().unwrap().as_entire_binding()
            },
            wgpu::BindGroupEntry {
                binding: 5, resource: self.hash_next.as_ref().unwrap().as_entire_binding()
            },
            wgpu::BindGroupEntry { binding: 6, resource: info.as_entire_binding() },
            wgpu::BindGroupEntry {
                binding: 7, resource: buffers.get("candidate").as_entire_binding()
            },
            wgpu::BindGroupEntry {
                binding: 8, resource: buffers.get("grad_u32").as_entire_binding()
            },
        ]);
        Ok(PeerContactHooks {
            scene: Some(self), query_group: Some(group), groups: vertices.div_ceil(64),
        })
    }
}

/// A hook lives for one solver call and advances at fixed substep boundaries.
pub struct PeerContactHooks<'a> {
    scene: Option<&'a InterObjectGpuContacts>,
    query_group: Option<wgpu::BindGroup>,
    groups: u32,
}
impl PeerContactHooks<'_> {
    pub fn disabled() -> Self {
        Self { scene: None, query_group: None, groups: 0 }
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
    fn encode(
        &mut self,
        point: HookPoint,
        _tick: FixedTick,
        _context: SubstepContext,
        pass: &mut wgpu::ComputePass<'_>,
        _buffers: &SimulationBuffers,
    ) {
        let Some(scene) = self.scene else { return; };
        if self.query_group.is_none() { return; }
        match point {
            HookPoint::AfterPredict => {
                pass.set_pipeline(&scene.expand);
                for dispatch in &scene.expands {
                    pass.set_bind_group(0, &dispatch.group, &[]);
                    pass.dispatch_workgroups(dispatch.workgroups, 1, 1);
                }
                pass.set_pipeline(&scene.clear);
                pass.set_bind_group(0, scene.clear_group.as_ref().unwrap(), &[]);
                pass.dispatch_workgroups(scene.hash_mask.saturating_add(1).div_ceil(64), 1, 1);
                pass.set_pipeline(&scene.insert);
                pass.set_bind_group(0, scene.insert_group.as_ref().unwrap(), &[]);
                pass.dispatch_workgroups(scene.triangle_count.div_ceil(64), 1, 1);
            }
            HookPoint::AfterContact => {
                pass.set_pipeline(&scene.query);
                pass.set_bind_group(0, self.query_group.as_ref().unwrap(), &[]);
                pass.dispatch_workgroups(self.groups, 1, 1);
            }
            _ => {}
        }
    }
}
