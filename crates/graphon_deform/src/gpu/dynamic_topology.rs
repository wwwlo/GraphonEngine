//! Fixed-capacity GPU cloth topology transaction and hierarchy reconstruction.
//!
//! The reference algorithm keeps all intermediate data on the GPU and commits
//! only after both hierarchy levels succeed. The explicit GPU-resident cloth
//! scheduler bridges this transaction to the native SimulationBuffers ABI.
use super::multigrid_rebuild::{GpuMultigridRebuild, GraphLayout};
use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

pub const INVALID: u32 = u32::MAX;
const HEADER: u64 = 12;
const VERTEX_WORDS: u64 = 20;
const FACE_WORDS: u64 = 16;
const EDGE_WORDS: u64 = 12;
const HINGE_WORDS: u64 = 8;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct VertexState {
    pub position: [f32; 4],
    pub previous: [f32; 4],
    pub velocity: [f32; 4],
    pub rest: [f32; 4],
    pub pinned: f32,
    pub lineage: u32,
    pub padding: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct FaceState {
    pub indices: [u32; 4],
    pub area: f32,
    pub dm_inverse: [f32; 4],
    pub fiber: [f32; 4],
    pub padding: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct EdgeState {
    pub metadata: [u32; 4],
    pub damage: [f32; 4],
    pub fractured: u32,
    pub hinge_weight: f32,
    pub hinge_index: u32,
    pub padding: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TopologyLayout {
    pub vertices: u32,
    pub faces: u32,
    pub edges: u32,
}

impl TopologyLayout {
    /// Worst-case fixed reserve for a cloth whose material faces can only
    /// be split or deactivated, never inserted or reactivated.
    pub fn for_cloth(initial_vertices: u32, material_faces: u32) -> Result<Self, String> {
        if initial_vertices == 0 || material_faces == 0 {
            return Err("empty cloth topology".into());
        }
        let edges = material_faces
            .checked_mul(3)
            .ok_or("cloth corner capacity overflow")?;
        let vertices = initial_vertices
            .checked_add(edges)
            .ok_or("cloth vertex capacity overflow")?;
        Ok(Self {
            vertices,
            faces: material_faces,
            edges,
        })
    }
    pub fn vertex_offset(self) -> u64 {
        HEADER
    }
    pub fn face_offset(self) -> u64 {
        self.vertex_offset() + u64::from(self.vertices) * VERTEX_WORDS
    }
    pub fn edge_offset(self) -> u64 {
        self.face_offset() + u64::from(self.faces) * FACE_WORDS
    }
    pub fn hinge_offset(self) -> u64 {
        self.edge_offset() + u64::from(self.edges) * EDGE_WORDS
    }
    pub fn index_offset(self) -> u64 {
        self.hinge_offset() + u64::from(self.edges) * HINGE_WORDS
    }
    pub fn state_bytes(self) -> u64 {
        (self.index_offset() + 3 * u64::from(self.faces)) * 4
    }
    pub fn output_bytes(self) -> u64 {
        self.state_bytes() + (u64::from(self.vertices) + 15 * u64::from(self.faces)) * 4
    }
    pub fn graph_layout(self) -> Result<GraphLayout, String> {
        let neighbors = self
            .edges
            .checked_mul(2)
            .and_then(|n| n.checked_add(self.vertices))
            .ok_or("GPU topology CSR capacity overflow")?;
        Ok(GraphLayout {
            vertices: self.vertices,
            neighbors,
        })
    }
    pub fn validate(self, device: &wgpu::Device) -> Result<(), String> {
        self.graph_layout()?.validate(device)?;
        let bytes = self.output_bytes();
        let limits = device.limits();
        if self.vertices == 0
            || self.faces == 0
            || self.edges == 0
            || bytes / 4 > u64::from(u32::MAX)
            || bytes > limits.max_buffer_size
            || bytes > u64::from(limits.max_storage_buffer_binding_size)
        {
            return Err("invalid GPU topology capacity".into());
        }
        Ok(())
    }

    /// Initial upload only. Subsequent structural transactions operate on the
    /// authoritative storage buffer, without mapping it.
    pub fn create_state(
        self,
        device: &wgpu::Device,
        vertices: &[VertexState],
        faces: &[FaceState],
        edges: &[EdgeState],
    ) -> Result<wgpu::Buffer, String> {
        self.validate(device)?;
        if vertices.is_empty()
            || faces.is_empty()
            || vertices.len() > self.vertices as usize
            || faces.len() > self.faces as usize
            || edges.len() > self.edges as usize
        {
            return Err("initial topology exceeds GPU capacities".into());
        }
        let mut words = vec![0u32; (self.state_bytes() / 4) as usize];
        words[0] = vertices.len() as u32;
        words[1] = faces.len() as u32;
        words[2] = edges.len() as u32;
        // Initialize the published hinge records too, so state is coherent
        // even before the first transaction has executed.
        let mut normalized_edges = edges.to_vec();
        let mut hinges = 0usize;
        for edge in &mut normalized_edges {
            let [a, b, f0, f1] = edge.metadata;
            if a == b
                || a as usize >= vertices.len()
                || b as usize >= vertices.len()
                || f0 as usize >= faces.len()
                || (f1 != INVALID && (f1 == f0 || f1 as usize >= faces.len()))
            {
                return Err("invalid initial edge incidence".into());
            }
            let opposite = |f: u32| -> Result<u32, String> {
                let tri = &faces[f as usize].indices[..3];
                if !tri.contains(&a) || !tri.contains(&b) {
                    return Err("initial edge is missing from incident face".into());
                }
                tri.iter()
                    .copied()
                    .find(|&v| v != a && v != b)
                    .ok_or_else(|| "invalid initial face".into())
            };
            let left = opposite(f0)?;
            if f1 == INVALID {
                edge.hinge_index = INVALID;
                edge.hinge_weight = 0.0;
                edge.damage[3] = 0.0;
            } else {
                let right = opposite(f1)?;
                edge.hinge_index = hinges as u32;
                if edge.fractured != 0 {
                    edge.hinge_weight = 0.0;
                }
                let at = self.hinge_offset() as usize + hinges * HINGE_WORDS as usize;
                words[at..at + 8].copy_from_slice(&[
                    left,
                    right,
                    a.min(b),
                    a.max(b),
                    edge.hinge_weight.to_bits(),
                    0,
                    0,
                    0,
                ]);
                hinges += 1;
            }
        }
        words[3] = hinges as u32;
        let mut indices = self.index_offset() as usize;
        for face in faces {
            if face.indices[3] == 0 && face.area > 0.0 {
                words[indices..indices + 3].copy_from_slice(&face.indices[..3]);
                indices += 3;
            }
        }
        words[6] = (indices - self.index_offset() as usize) as u32;
        words[7] = 1;
        for (offset, data) in [
            (
                self.vertex_offset(),
                bytemuck::cast_slice::<VertexState, u32>(vertices),
            ),
            (
                self.face_offset(),
                bytemuck::cast_slice::<FaceState, u32>(faces),
            ),
            (
                self.edge_offset(),
                bytemuck::cast_slice::<EdgeState, u32>(&normalized_edges),
            ),
        ] {
            let at = offset as usize;
            words[at..at + data.len()].copy_from_slice(data);
        }
        Ok(
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("authoritative GPU cloth topology"),
                contents: bytemuck::cast_slice(&words),
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST
                    | wgpu::BufferUsages::INDEX
                    | wgpu::BufferUsages::INDIRECT,
            }),
        )
    }
}

/// Header words: vertices, faces, edges, hinges, status, generation, followed
/// by DrawIndexedIndirect (5 words), then the squared rest exclusion radius. State data is
/// capacity-strided. The fine CSR and both hierarchy outputs use GraphLayout.
pub struct GpuTopologyRebuild {
    topology_passes: [(wgpu::ComputePipeline, wgpu::BindGroup, bool); 18],
    fine_passes: [(wgpu::ComputePipeline, wgpu::BindGroup, bool); 8],
    fine_groups: u32,
    commit: wgpu::ComputePipeline,
    commit_bind: wgpu::BindGroup,
    commit_groups: u32,
    output: wgpu::Buffer,
    fine_candidate: wgpu::Buffer,
    hierarchy: GpuMultigridRebuild,
    fine: wgpu::Buffer,
    coarse: wgpu::Buffer,
    supers: wgpu::Buffer,
}

impl GpuTopologyRebuild {
    pub async fn new(
        device: &wgpu::Device,
        state: &wgpu::Buffer,
        layout: TopologyLayout,
        coarse_size: u32,
        super_size: u32,
    ) -> Result<Self, String> {
        Self::new_with_mode(
            device,
            state,
            layout,
            coarse_size,
            super_size,
            crate::damage::TearingMode::DynamicVertexSplit,
        )
        .await
    }

    pub async fn new_with_mode(
        device: &wgpu::Device,
        state: &wgpu::Buffer,
        layout: TopologyLayout,
        coarse_size: u32,
        super_size: u32,
        mode: crate::damage::TearingMode,
    ) -> Result<Self, String> {
        layout.validate(device)?;
        if state.size() != layout.state_bytes()
            || !state.usage().contains(wgpu::BufferUsages::STORAGE)
        {
            return Err("invalid authoritative GPU topology buffer".into());
        }
        let graph_layout = layout.graph_layout()?;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU topology transaction and scratch"),
            size: layout.output_bytes(),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let fine_candidate = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU rebuilt fine CSR"),
            size: graph_layout.input_bytes(),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("GPU topology capacities"),
            contents: bytemuck::bytes_of(&[
                layout.vertices,
                layout.faces,
                layout.edges,
                graph_layout.neighbors,
                mode as u32,
                0,
                0,
                0,
            ]),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GPU cloth topology transaction"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../shaders/dynamic_topology_rebuild.wgsl").into(),
            ),
        });
        let make_pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };

        let commit = make_pipeline("commit");
        let make_bind = |pipeline: &wgpu::ComputePipeline, bindings: &[(u32, &wgpu::Buffer)]| {
            let entries: Vec<_> = bindings
                .iter()
                .map(|(binding, buffer)| wgpu::BindGroupEntry {
                    binding: *binding,
                    resource: buffer.as_entire_binding(),
                })
                .collect();
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("GPU topology bindings"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &entries,
            })
        };

        let cursor_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fine CSR atomic cursors and error"),
            size: (u64::from(layout.vertices) + 1) * 4,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let edge_ranges = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("deterministic edge/hinge allocation ranges"),
            size: {
                let n = layout.vertices.max(layout.faces).max(layout.edges);
                8 * (u64::from(n) + u64::from(n.div_ceil(64)))
            },
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let incidence = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("atomic face incidence owners and vertex heads"),
            size: (u64::from(layout.vertices) + 3 * u64::from(layout.faces) + 2) * 4,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let make_topology = |entry: &str,
                             source: bool,
                             graph: bool,
                             cursors: bool,
                             edges: bool,
                             owners: bool,
                             wide: bool| {
            let pipeline = make_pipeline(entry);
            let mut bindings = vec![(0, &params), (2, &output)];
            if source {
                bindings.push((1, state));
            }
            if owners {
                bindings.push((12, &incidence));
            }
            if graph {
                bindings.push((3, &fine_candidate));
            }
            if cursors {
                bindings.push((10, &cursor_buffer));
            }
            if edges {
                bindings.push((11, &edge_ranges));
            }
            let bind = make_bind(&pipeline, &bindings);
            (pipeline, bind, wide)
        };
        let topology_passes = [
            make_topology("rebuild", true, true, true, false, true, false),
            make_topology("incidence_clear", false, false, false, false, true, true),
            make_topology("incidence_faces", true, false, false, false, true, true),
            make_topology("incidence_edges", true, false, false, false, true, true),
            make_topology("incidence_resolve", true, false, false, false, true, true),
            make_topology("incidence_finish", false, false, false, false, true, false),
            make_topology("split_count", true, false, true, false, false, true),
            make_topology("split_alloc_local", true, false, true, true, false, true),
            make_topology("split_alloc_totals", true, false, true, true, false, false),
            make_topology("split_emit", true, false, false, true, false, true),
            make_topology("edge_classify", true, false, false, true, false, true),
            make_topology("edge_alloc_local", true, false, true, true, false, true),
            make_topology("edge_alloc_totals", true, false, true, true, false, false),
            make_topology("edge_emit", true, false, false, true, false, true),
            make_topology("draw_alloc_local", true, false, true, true, false, true),
            make_topology("draw_alloc_totals", true, false, true, true, false, false),
            make_topology("draw_emit", true, false, false, true, false, true),
            make_topology("topology_finalize", true, true, false, false, false, false),
        ];
        let make_fine = |entry: &str, graph: bool, wide: bool| {
            let pipeline = make_pipeline(entry);
            let mut bindings = vec![(0, &params), (2, &output), (10, &cursor_buffer)];
            if graph {
                bindings.push((3, &fine_candidate));
            }
            let bind = make_bind(&pipeline, &bindings);
            (pipeline, bind, wide)
        };
        let fine_passes = [
            make_fine("fine_clear", false, true),
            make_fine("fine_count", false, true),
            make_fine("fine_scan_local", true, true),
            make_fine("fine_scan_totals", true, false),
            make_fine("fine_begin_rows", true, true),
            make_fine("fine_scatter", true, true),
            make_fine("fine_sort", true, true),
            make_fine("fine_finalize", true, false),
        ];
        if let Some(error) = scope.pop().await {
            return Err(error.to_string());
        }
        let hierarchy = GpuMultigridRebuild::new(
            device,
            &fine_candidate,
            graph_layout,
            coarse_size,
            super_size,
        )
        .await?;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let published = |label, size| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            })
        };
        let fine = published("committed fine CSR", graph_layout.input_bytes());
        let coarse = published("committed coarse CSR", graph_layout.published_bytes());
        let supers = published("committed super CSR", graph_layout.published_bytes());
        let commit_bind = make_bind(
            &commit,
            &[
                (0, &params),
                (2, &output),
                (3, &fine_candidate),
                (4, state),
                (5, hierarchy.coarse()),
                (6, hierarchy.supers()),
                (7, &fine),
                (8, &coarse),
                (9, &supers),
            ],
        );
        if let Some(error) = scope.pop().await {
            return Err(error.to_string());
        }
        let commit_groups = (layout.state_bytes().max(graph_layout.published_bytes()) / 4)
            .div_ceil(64)
            .min(u64::from(
                device.limits().max_compute_workgroups_per_dimension,
            )) as u32;
        Ok(Self {
            topology_passes,
            fine_passes,
            fine_groups: layout.vertices.div_ceil(64),
            commit,
            commit_bind,
            commit_groups,
            output,
            fine_candidate,
            hierarchy,
            fine,
            coarse,
            supers,
        })
    }

    /// Record one complete GPU transaction. The authoritative state is
    /// replaced only if topology and both hierarchy levels report success.
    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder) {
        self.encode_topology(encoder, None);
        self.encode_fine(encoder, None);
        self.hierarchy.encode(encoder);
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.commit);
            pass.set_bind_group(0, &self.commit_bind, &[]);
            pass.dispatch_workgroups(self.commit_groups, 1, 1);
        }
    }

    pub(crate) fn commit_workgroups(&self) -> u32 {
        self.commit_groups
    }

    /// The caller produces one-or-zero rebuild dispatches and a corresponding
    /// commit dispatch record on the GPU. Quiet substeps execute no rebuild.
    pub(crate) fn encode_indirect(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        args: &wgpu::Buffer,
        rebuild_offset: u64,
        commit_offset: u64,
        hierarchy_parallel_offset: u64,
    ) {
        self.encode_topology(
            encoder,
            Some((args, rebuild_offset, hierarchy_parallel_offset)),
        );
        self.encode_fine(
            encoder,
            Some((args, rebuild_offset, hierarchy_parallel_offset)),
        );
        self.hierarchy
            .encode_indirect(encoder, args, rebuild_offset, hierarchy_parallel_offset);
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.commit);
            pass.set_bind_group(0, &self.commit_bind, &[]);
            pass.dispatch_workgroups_indirect(args, commit_offset);
        }
    }

    fn encode_topology(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        indirect: Option<(&wgpu::Buffer, u64, u64)>,
    ) {
        for (pipeline, bind, wide) in &self.topology_passes {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bind, &[]);
            if let Some((args, serial, parallel)) = indirect {
                pass.dispatch_workgroups_indirect(args, if *wide { parallel } else { serial });
            } else {
                pass.dispatch_workgroups(if *wide { self.fine_groups } else { 1 }, 1, 1);
            }
        }
    }

    fn encode_fine(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        indirect: Option<(&wgpu::Buffer, u64, u64)>,
    ) {
        for (pipeline, bind, wide) in &self.fine_passes {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bind, &[]);
            if let Some((args, serial, parallel)) = indirect {
                pass.dispatch_workgroups_indirect(args, if *wide { parallel } else { serial });
            } else {
                pass.dispatch_workgroups(if *wide { self.fine_groups } else { 1 }, 1, 1);
            }
        }
    }

    pub fn transaction(&self) -> &wgpu::Buffer {
        &self.output
    }
    pub fn fine(&self) -> &wgpu::Buffer {
        &self.fine
    }
    pub fn coarse(&self) -> &wgpu::Buffer {
        &self.coarse
    }
    pub fn supers(&self) -> &wgpu::Buffer {
        &self.supers
    }
    pub fn candidate_fine(&self) -> &wgpu::Buffer {
        &self.fine_candidate
    }
    pub fn candidate_coarse(&self) -> &wgpu::Buffer {
        self.hierarchy.coarse()
    }
    pub fn candidate_supers(&self) -> &wgpu::Buffer {
        self.hierarchy.supers()
    }
}
