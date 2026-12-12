//! Fixed material-patch render layout with GPU-resident fracture fan welding.
//! Render indices, UV/material lineage and surface ranges are prepared once.
//! Dynamic cage reconstruction, normals, tangents and history stay on GPU.
use super::{resident_cloth::GpuResidentCloth, simulation_buffers::SimulationBuffers};
use crate::render_mesh::fracture::GpuFractureRenderPlan;
use wgpu::util::DeviceExt;

struct Pass {
    pipeline: wgpu::ComputePipeline,
    bind: wgpu::BindGroup,
    groups: u32,
}

pub struct GpuResidentRenderCage {
    current: wgpu::Buffer,
    previous: wgpu::Buffer,
    normals: wgpu::Buffer,
    tangents: wgpu::Buffer,
    roots: wgpu::Buffer,
    passes: [Pass; 4],
    vertices: u32,
}

impl GpuResidentRenderCage {
    pub async fn new(
        device: &wgpu::Device,
        owner: &GpuResidentCloth,
        native: &SimulationBuffers,
        plan: &GpuFractureRenderPlan,
    ) -> Result<Self, String> {
        let vertices = plan.vertex_count();
        if !owner.matches(native)
            || vertices == 0
            || vertices % 3 != 0
            || plan
                .bindings
                .iter()
                .any(|b| b.indices[0] >= owner.layout().faces)
            || plan.uvs.len() != vertices as usize
            || plan.members.len() != vertices as usize
            || plan.link_offsets.len() != vertices as usize + 1
            || plan.group_offsets.len() < 2
        {
            return Err("GPU resident render cage layout mismatch".into());
        }
        let groups =
            u32::try_from(plan.group_offsets.len() - 1).map_err(|_| "visual group overflow")?;
        let limit = device.limits();
        if vertices.div_ceil(64) > limit.max_compute_workgroups_per_dimension
            || groups.div_ceil(64) > limit.max_compute_workgroups_per_dimension
        {
            return Err("GPU render cage dispatch capacity exceeded".into());
        }
        let mut graph = plan.group_offsets.clone();
        let member_base = u32::try_from(graph.len()).map_err(|_| "visual graph overflow")?;
        graph.extend_from_slice(&plan.members);
        let row_base = u32::try_from(graph.len()).map_err(|_| "visual graph overflow")?;
        graph.extend_from_slice(&plan.link_offsets);
        let link_base = u32::try_from(graph.len()).map_err(|_| "visual graph overflow")?;
        graph.extend_from_slice(bytemuck::cast_slice::<[u32; 4], u32>(&plan.links));
        let graph_words = u32::try_from(graph.len()).map_err(|_| "visual graph overflow")?;
        let bytes = u64::from(vertices) * 16;
        let storage_limit = limit
            .max_buffer_size
            .min(u64::from(limit.max_storage_buffer_binding_size));
        if bytes * 3 > storage_limit || u64::from(graph_words) * 4 > storage_limit {
            return Err("GPU resident render cage exceeds storage binding limit".into());
        }
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let upload = |label, contents: &[u8], usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage,
            })
        };
        let storage = wgpu::BufferUsages::STORAGE;
        let cfg = upload(
            "GPU visual patch parameters",
            bytemuck::bytes_of(&[vertices, groups, member_base, row_base, link_base, 0, 0, 0]),
            wgpu::BufferUsages::UNIFORM,
        );
        let graph = upload(
            "GPU visual fan graph",
            bytemuck::cast_slice(&graph),
            storage,
        );
        let bindings = upload(
            "GPU material face bindings",
            bytemuck::cast_slice(&plan.bindings),
            storage,
        );
        let uv = upload(
            "GPU visual patch UV",
            bytemuck::cast_slice(&plan.uvs),
            storage,
        );
        let allocate = |label, size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let stream = storage
            | wgpu::BufferUsages::COPY_SRC
            | wgpu::BufferUsages::COPY_DST
            | wgpu::BufferUsages::VERTEX;
        let roots = allocate(
            "GPU visual fan roots",
            u64::from(vertices) * 4,
            storage | wgpu::BufferUsages::COPY_SRC,
        );
        let current = allocate("GPU fracture visual position", bytes, stream);
        let previous = allocate("GPU fracture previous visual position", bytes, stream);
        let normals = allocate("GPU fracture smooth normals", bytes, stream);
        let tangents = allocate("GPU fracture smooth tangents", bytes, stream);
        let frames = allocate("GPU fracture face frames", bytes, storage);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GPU fracture render cage"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../shaders/resident_render_cage.wgsl").into(),
            ),
        });
        let sources = [
            &cfg,
            &graph,
            &bindings,
            native.get("faces"),
            &roots,
            native.get("pos_curr"),
            &current,
            &uv,
            &frames,
            &normals,
            &tangents,
            owner.visual_animation_targets(),
        ];
        let make = |entry, ids: &[u32], count: u32| {
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            });
            let entries: Vec<_> = ids
                .iter()
                .map(|&binding| wgpu::BindGroupEntry {
                    binding,
                    resource: sources[binding as usize].as_entire_binding(),
                })
                .collect();
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(entry),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &entries,
            });
            Pass {
                pipeline,
                bind,
                groups: count.div_ceil(64),
            }
        };
        let passes = [
            make("weld", &[0, 1, 2, 3, 4], groups),
            make("reconstruct", &[0, 2, 3, 4, 5, 6, 11], vertices),
            make("face_frames", &[0, 6, 7, 8], vertices / 3),
            make("smooth_frames", &[0, 1, 4, 8, 9, 10], groups),
        ];
        if let Some(e) = scope.pop().await {
            return Err(e.to_string());
        }
        Ok(Self {
            current,
            previous,
            normals,
            tangents,
            roots,
            passes,
            vertices,
        })
    }

    /// The caller sets reset_history on first publication or teleport.
    /// On other frames the exact last rendered geometry is retained, even
    /// when a material fan disconnects during the current physics frame.
    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder, reset_history: bool) {
        let size = self.current.size();
        if !reset_history {
            encoder.copy_buffer_to_buffer(&self.current, 0, &self.previous, 0, size);
        }
        for p in &self.passes {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&p.pipeline);
            pass.set_bind_group(0, &p.bind, &[]);
            pass.dispatch_workgroups(p.groups, 1, 1);
        }
        if reset_history {
            encoder.copy_buffer_to_buffer(&self.current, 0, &self.previous, 0, size);
        }
    }
    pub fn vertices(&self) -> u32 {
        self.vertices
    }
    pub fn current(&self) -> &wgpu::Buffer {
        &self.current
    }
    pub fn previous(&self) -> &wgpu::Buffer {
        &self.previous
    }
    pub fn normals(&self) -> &wgpu::Buffer {
        &self.normals
    }
    pub fn tangents(&self) -> &wgpu::Buffer {
        &self.tangents
    }
    pub fn roots(&self) -> &wgpu::Buffer {
        &self.roots
    }
}
