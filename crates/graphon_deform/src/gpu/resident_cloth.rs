//! Device-resident cloth topology ownership for the native physical solver.
//! Initial allocation is host-authored; fracture transactions are GPU-only.
use super::{
    allocator::BufferPool,
    compute::ComputePipelines,
    dynamic_topology::{
        EdgeState, FaceState, GpuTopologyRebuild, TopologyLayout, VertexState, INVALID,
    },
    multigrid_publish::GpuMultigridPublication,
    simulation_buffers::{BufferConfig, SimulationBuffers},
};
use crate::{
    damage::{DynamicTopologyCapacity, PreparedDamage, TearingComponent},
    preprocess::PreparedMesh,
    solver::schedule::TopologyCounts,
};
use wgpu::util::DeviceExt;

const PACK: u64 = 0;
const REBUILD: u64 = 12;
const COMMIT: u64 = 24;
const SCATTER: u64 = 36;
const HIERARCHY_PARALLEL: u64 = 64;

struct Dispatch {
    pipeline: wgpu::ComputePipeline,
    bind: wgpu::BindGroup,
}
impl Dispatch {
    fn record(&self, encoder: &mut wgpu::CommandEncoder, args: Option<(&wgpu::Buffer, u64)>) {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind, &[]);
        if let Some((buffer, offset)) = args {
            pass.dispatch_workgroups_indirect(buffer, offset);
        } else {
            pass.dispatch_workgroups(1, 1, 1);
        }
    }
}

pub struct GpuResidentCloth {
    layout: TopologyLayout,
    state: wgpu::Buffer,
    control: wgpu::Buffer,
    rebuild: GpuTopologyRebuild,
    publication: GpuMultigridPublication,
    native_identity: wgpu::Buffer,
    pub(crate) animation: super::resident_animation::ResidentAnimation,
    prepare: Dispatch,
    pack: [Dispatch; 3],
    finish: Dispatch,
    scatter: [Dispatch; 6],
    clear_edge_tail: Dispatch,
}

impl GpuResidentCloth {
    /// Reserve enough topology and neural scratch for all possible corner
    /// splits of the original material faces. No resizing during simulation.
    /// Returned native allocation must stay paired with this owner.
    pub async fn allocate(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pool: &mut BufferPool<'_>,
        mesh: &PreparedMesh,
        cfg: BufferConfig,
        pipelines: &ComputePipelines,
        mut tearing: TearingComponent,
        initial_velocities: Option<&[[f32; 4]]>,
    ) -> Result<(SimulationBuffers, Self), String> {
        if mesh.faces.iter().any(|f| f[3] != 0)
            || mesh.face_area.iter().any(|&a| !a.is_finite() || a <= 0.0)
        {
            return Err("GPU resident topology requires initially active cloth".into());
        }
        let layout = TopologyLayout::for_cloth(
            u32::try_from(mesh.positions.len()).map_err(|_| "vertex count overflow")?,
            u32::try_from(mesh.faces.len()).map_err(|_| "face count overflow")?,
        )?;
        layout.validate(device)?;
        let event_bound = layout
            .edges
            .checked_mul(2)
            .and_then(|n| n.checked_add(layout.faces))
            .ok_or("GPU damage capacity overflow")?;
        tearing.event_capacity = tearing.event_capacity.max(event_bound);
        let damage = tearing.prepare(mesh)?;
        let n = layout.vertices as usize;
        let e = layout.edges as usize;
        let cap = DynamicTopologyCapacity {
            vertices: n,
            faces: layout.faces as usize,
            edges: e,
            hinges: e,
            clusters: n,
            supers: n,
        };
        let mut buffers = SimulationBuffers::create_with_damage(
            pool,
            mesh,
            cfg,
            pipelines.tier.fp16(),
            &damage,
            cap,
            initial_velocities,
        )
        .map_err(str::to_owned)?;
        if let Err(e) = buffers.enable_streaming_damage() {
            buffers.retire(pool);
            return Err(e.into());
        }
        match Self::new(device, queue, mesh, &damage, &buffers, layout, pipelines).await {
            Ok(owner) => Ok((buffers, owner)),
            Err(e) => {
                buffers.retire(pool);
                Err(e)
            }
        }
    }

    async fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mesh: &PreparedMesh,
        damage: &PreparedDamage,
        buffers: &SimulationBuffers,
        layout: TopologyLayout,
        pipelines: &ComputePipelines,
    ) -> Result<Self, String> {
        let vertices: Vec<_> = mesh
            .positions
            .iter()
            .enumerate()
            .map(|(i, &position)| VertexState {
                position,
                previous: position,
                velocity: [0., 0., 0., mesh.pinned[i]],
                rest: mesh.rest_pos[i],
                pinned: mesh.pinned[i],
                lineage: i as u32,
                padding: [i as u32, 0],
            })
            .collect();
        let faces: Vec<_> = mesh
            .faces
            .iter()
            .enumerate()
            .map(|(i, &indices)| FaceState {
                indices,
                area: mesh.face_area[i],
                dm_inverse: mesh.face_dm_inv[i],
                fiber: mesh.face_fiber[i],
                padding: [0; 3],
            })
            .collect();
        let edges: Vec<_> = damage
            .edge_meta
            .iter()
            .enumerate()
            .map(|(i, &metadata)| {
                let [hinge, fractured] = damage.edge_aux[i];
                EdgeState {
                    metadata,
                    damage: damage.edge_data[i],
                    fractured,
                    hinge_weight: if hinge == INVALID {
                        0.
                    } else {
                        mesh.hinge_weight[hinge as usize]
                    },
                    hinge_index: hinge,
                    padding: 0,
                }
            })
            .collect();
        let state = layout.create_state(device, &vertices, &faces, &edges)?;
        let cluster =
            u32::try_from(damage.component.cluster_size).map_err(|_| "cluster size overflow")?;
        let rebuild = GpuTopologyRebuild::new_with_mode(
            device,
            &state,
            layout,
            cluster,
            cluster,
            damage.component.mode,
        )
        .await?;
        let publication =
            GpuMultigridPublication::new(device, &rebuild, layout.graph_layout()?, pipelines)
                .await?;
        publication.capacity_counts(buffers, pipelines)?;
        let animation = super::resident_animation::ResidentAnimation::new(
            device,
            &state,
            buffers.get("pin_targets"),
            mesh.positions.len(),
            layout.vertices,
        )
        .await?;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let control = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("GPU cloth topology transaction control"),
            size: 80,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("GPU cloth bridge capacities"),
            contents: bytemuck::bytes_of(&[
                layout.vertices,
                layout.faces,
                layout.edges,
                rebuild.commit_workgroups(),
            ]),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("native GPU cloth topology bridge"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../shaders/dynamic_topology_bridge.wgsl").into(),
            ),
        });
        let native = [
            "pos_curr",
            "pos_prev",
            "vel_curr",
            "rest_pos",
            "faces",
            "face_area",
            "face_dm_area",
            "face_fiber",
            "damage_edge_meta",
            "damage_edge_data",
            "damage_edge_aux",
            "hinge_weight",
            "hinges",
            "edges",
        ];
        let resolve = |binding: u32| -> &wgpu::Buffer {
            match binding {
                0 => &params,
                1 => &state,
                2 | 21 => &control,
                3 => buffers.get("damage_events"),
                4 => rebuild.transaction(),
                5 => rebuild.candidate_coarse(),
                6 => rebuild.candidate_supers(),
                7..=20 => buffers.get(native[(binding - 7) as usize]),
                22 => buffers.get("pin_targets"),
                23 => buffers.get("last_grad"),
                24 => buffers.get("last_update"),
                _ => unreachable!("internal topology bridge binding"),
            }
        };
        let make = |entry: &str, bindings: &[u32]| {
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: None,
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            });
            let entries: Vec<_> = bindings
                .iter()
                .map(|&binding| wgpu::BindGroupEntry {
                    binding,
                    resource: resolve(binding).as_entire_binding(),
                })
                .collect();
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(entry),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &entries,
            });
            Dispatch { pipeline, bind }
        };
        let prepare = make("prepare_transaction", &[0, 1, 2, 3]);
        // vertex_at does not use cfg; pack/scatter vertex entries omit binding 0.
        let pack = [
            make("pack_vertices", &[1, 7, 8, 9, 10]),
            make("pack_faces", &[0, 1, 11, 12, 13, 14]),
            make("pack_edges", &[0, 1, 15, 16, 17, 18]),
        ];
        let finish = make("finish_transaction", &[1, 2, 4, 5, 6]);
        let scatter = [
            make("scatter_vertices", &[1, 7, 8, 9, 10]),
            make("scatter_history", &[1, 21, 22, 23, 24]),
            make("scatter_faces", &[0, 1, 11, 12, 13, 14]),
            make("scatter_edges", &[0, 1, 15, 16, 17, 20]),
            make("scatter_hinges", &[0, 1, 18, 19]),
            make("clear_committed_events", &[1, 3]),
        ];
        let clear_edge_tail = make("clear_inactive_edges", &[1, 20]);
        if let Some(e) = scope.pop().await {
            return Err(e.to_string());
        }
        // Publish the initial hierarchy before any physical step. Initial
        // geometry already lives in native buffers; do not overwrite it.
        let mut enc = device.create_command_encoder(&Default::default());
        rebuild.encode(&mut enc);
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&clear_edge_tail.pipeline);
            pass.set_bind_group(0, &clear_edge_tail.bind, &[]);
            pass.dispatch_workgroups(layout.edges.div_ceil(64), 1, 1);
        }
        publication.encode(&mut enc);
        queue.submit([enc.finish()]);
        Ok(Self {
            layout,
            state,
            control,
            rebuild,
            publication,
            native_identity: buffers.get("pos_curr").clone(),
            animation,
            prepare,
            pack,
            finish,
            scatter,
            clear_edge_tail,
        })
    }

    pub(crate) fn matches(&self, buffers: &SimulationBuffers) -> bool {
        &self.native_identity == buffers.get("pos_curr")
    }
    pub fn capacity_counts(&self) -> TopologyCounts {
        TopologyCounts {
            vertices: self.layout.vertices,
            faces: self.layout.faces,
            edges: self.layout.edges,
            hinges: self.layout.edges,
            damage_faces: self.layout.faces,
            damage_edges: self.layout.edges,
            damage_hinges: self.layout.edges,
            ..Default::default()
        }
    }
    pub fn layout(&self) -> TopologyLayout {
        self.layout
    }
    pub fn state(&self) -> &wgpu::Buffer {
        &self.state
    }
    pub fn transaction_control(&self) -> &wgpu::Buffer {
        &self.control
    }
    pub fn visual_animation_targets(&self) -> &wgpu::Buffer {
        self.animation.visual()
    }
    pub fn publication(&self) -> &GpuMultigridPublication {
        &self.publication
    }
    /// GPU index buffer uses this byte offset; draw-indexed-indirect arguments
    /// are at 6 * 4 bytes in the same topology buffer.
    pub fn index_offset_bytes(&self) -> u64 {
        self.layout.index_offset() * 4
    }
    pub const DRAW_INDIRECT_OFFSET: u64 = 24;

    pub(crate) fn snapshot_previous(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        buffers: &SimulationBuffers,
    ) {
        encoder.copy_buffer_to_buffer(
            buffers.get("pos_curr"),
            0,
            buffers.get("pos_prev"),
            0,
            u64::from(self.layout.vertices) * 16,
        );
    }

    /// The host can still update material/timestep/collision uniforms normally;
    /// their leading active-count fields are overwritten by GPU-to-GPU copies.
    pub(crate) fn patch_counts(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        buffers: &SimulationBuffers,
    ) {
        for (name, src, dst, size) in [
            ("sim", 0, 0, 8),
            ("sim", 12, 8, 4),
            ("sim", 8, 12, 4),
            (
                "sim",
                44,
                std::mem::offset_of!(crate::solver::uniforms::SimParams, rest_excl_r2) as u64,
                4,
            ),
            ("dat", 0, 0, 8),
            ("tear_params", 4, 0, 4),
            ("tear_params", 12, 4, 4),
            ("tear_params", 8, 8, 4),
        ] {
            encoder.copy_buffer_to_buffer(&self.state, src, buffers.get(name), dst, size);
        }
    }

    /// After TearPlastic/TearEdges/TearHinges and before the next Prepare.
    /// Quiet steps execute no pack/rebuild/scatter workgroups. Native state is
    /// updated only on a successful transaction, then the structural stream
    /// is drained on-device. No CPU readback or reallocation.
    pub(crate) fn encode_damage(&self, encoder: &mut wgpu::CommandEncoder) {
        self.prepare.record(encoder, None);
        for d in &self.pack {
            d.record(encoder, Some((&self.control, PACK)));
        }
        self.rebuild
            .encode_indirect(encoder, &self.control, REBUILD, COMMIT, HIERARCHY_PARALLEL);
        self.finish.record(encoder, None);
        for d in &self.scatter {
            d.record(encoder, Some((&self.control, SCATTER)));
        }
        // The reserved tail is never a physical edge, including after
        // repeated face deactivation or edge-count contraction.
        self.clear_edge_tail
            .record(encoder, Some((&self.control, HIERARCHY_PARALLEL)));
        // Publish only after a successful transaction; quiet and error paths
        // retain the previous native hierarchy and indirect dimensions.
        self.publication
            .encode_committed(encoder, &self.control, SCATTER);
    }
}
