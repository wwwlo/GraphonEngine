//! GPU-resident deformable geometry bridge.
//!
//! The solver publishes FINAL local-space vec4 positions/previous positions,
//! normals and tangents. A compute dispatch writes only a per-instance 64-byte
//! raster vertex stream (no GPU->CPU vertex readback). Stable topology shares
//! source indices; Stage 14 may publish replacement indices plus source-vertex
//! lineage for crack splits. All raster passes use FrameResources::mesh() and
//! therefore see the same effective vertices/topology.
//!
//! A single MeshId must not be shared by two independently deforming objects:
//! callers must fork the MeshId while keeping its identical source geometry.
//! Unsupported configurations fail explicitly rather than double-deforming.
use std::{collections::{HashMap, HashSet}, sync::Arc};
use wgpu::{util::DeviceExt, *};
use crate::{mesh::{GpuMesh, MeshId, MeshLibrary}, snapshot::RenderSnapshot, stage::FrameContext};
use glam::Mat4;
pub const MOTION_SHADER: &str = include_str!("../shaders/deformable_motion.wgsl");

pub const VERTEX_STRIDE: u64 = 64;
pub const POSITION_STRIDE: u64 = 16;
pub const COMPUTE_SHADER: &str = include_str!("../shaders/deformable_vertex_bake.wgsl");

/// Solver-owned GPU streams. They are never mapped by the render thread.
/// All positions are final local-space, after any skin/morph/displacement;
/// base mesh position and deformation must not be added a second time.
/// Original source vertices and barycentric weights for raster attributes
/// created by geometric fracture clipping. Solver positions remain GPU-owned.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeformableAttributeSource {
    pub vertices: [u32; 4],
    pub weights: [f32; 4],
}

impl DeformableAttributeSource {
    pub fn identity(vertex: u32) -> Self {
        Self { vertices: [vertex, vertex, vertex, vertex], weights: [1.0, 0.0, 0.0, 0.0] }
    }
}

#[derive(Clone, Debug)]
pub struct GpuDeformableTopology {
    pub indices: Arc<[u32]>,
    pub vertex_lineage: Arc<[u32]>,
    pub vertex_sources: Option<Arc<[DeformableAttributeSource]>>,
    pub surface_ranges: Arc<[(u32, u32)]>,
}
impl GpuDeformableTopology {
    fn validate(&self, asset: &crate::mesh::MeshAsset, vertices: u32) -> Result<(), String> {
        if self.indices.is_empty() || self.indices.len() % 3 != 0
            || self.vertex_lineage.len() != vertices as usize
            || self.indices.len() > u32::MAX as usize
        { return Err("invalid dynamic deformable topology counts".into()); }
        if self.indices.iter().any(|&index| index >= vertices)
            || self.vertex_lineage.iter().any(|&source| source as usize >= asset.cpu.vertices.len())
        { return Err("dynamic deformable topology index out of range".into()); }
        if let Some(sources) = &self.vertex_sources {
            if sources.len() != vertices as usize || sources.iter().any(|source| {
                source.vertices.iter().any(|&v| v as usize >= asset.cpu.vertices.len())
                    || source.weights.iter().any(|weight| !weight.is_finite() || *weight < -1e-5)
                    || (source.weights.iter().sum::<f32>() - 1.0).abs() > 1e-4
            }) {
                return Err("invalid clipped deformable attribute sources".into());
            }
        }
        if self.surface_ranges.len() != asset.surface_count() {
            return Err("dynamic deformable surface range count mismatch".into());
        }
        let mut cursor = 0u32;
        for &(first, count) in self.surface_ranges.iter() {
            if first != cursor || first % 3 != 0 || count % 3 != 0
                || first.checked_add(count).is_none_or(|end| end as usize > self.indices.len())
            { return Err("invalid dynamic deformable surface ranges".into()); }
            cursor += count;
        }
        if cursor as usize != self.indices.len() {
            return Err("dynamic deformable surface ranges do not cover index buffer".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct GpuDeformableStream {
    pub object_id: u64,
    pub mesh: MeshId,
    pub current: Buffer,
    pub previous: Buffer,
    pub normals: Buffer,
    pub tangents: Buffer,
    pub vertices: u32,
    pub topology: Option<GpuDeformableTopology>,
    /// Increment when topology, vertex mapping or GPU allocation changes.
    pub topology_generation: u64,
    /// A frame in which history must be invalidated (teleport/retarget).
    pub reset_history: bool,
}
impl GpuDeformableStream {
    pub fn validate(&self, library: &MeshLibrary) -> Result<(), String> {
        if self.object_id == 0 { return Err("deformation needs a nonzero stable object ID".into()); }
        let asset = library.try_asset(self.mesh)
            .ok_or("deformable stream references an absent mesh")?;
        if self.vertices == 0 { return Err("deformable stream has no vertices".into()); }
        match &self.topology {
            Some(topology) => topology.validate(asset, self.vertices)?,
            None if asset.cpu.vertices.len() != self.vertices as usize => {
                return Err("deformable vertex count differs from source MeshId".into());
            }
            None => {}
        }
        // This edition cannot safely mix base baked LOD streams with a
        // per-instance solver stream. Distinct LODs need their own mapping.
        if !asset.lods.is_empty() {
            return Err("deformable GPU source requires an un-LODed mesh".into());
        }
        for (buffer, minimum, name) in [
            (&self.current, POSITION_STRIDE, "current"),
            (&self.previous, POSITION_STRIDE, "previous"),
            (&self.normals, POSITION_STRIDE, "normals"),
            (&self.tangents, POSITION_STRIDE, "tangents"),
        ] {
            if !buffer.usage().contains(BufferUsages::STORAGE)
                || buffer.size() < minimum * self.vertices as u64 {
                return Err(format!("invalid GPU deformable {name} buffer"));
            }
        }
        Ok(())
    }
}

struct RasterGeometry {
    effective: Arc<GpuMesh>,
    previous: Buffer,
    // Last actually rendered local-space positions (not the last physics tick).
    history: Buffer,
    last_model: Mat4,
    cfg: Buffer,
    motion_uniform: Buffer,
    motion_group: BindGroup,
    // Persistent post-solver history for arbitrary supported raw WGSL.
    modifier_uniform: Buffer,
    normal_history: Buffer,
    tangent_history: Buffer,
    modifier_key: Option<u64>,
    vertices: u32,
    lineage: Buffer,
    surface_ranges: Option<Arc<[(u32, u32)]>>,
    base_generation: u64,
    topology_generation: u64,
}

pub struct DeformableGpuBridge {
    layout: BindGroupLayout,
    pipeline: ComputePipeline,
    motion_pipeline: RenderPipeline,
    transparent_motion_pipeline: RenderPipeline,
    /// Glass-depth parity: only the nearest visible transparent surface owns velocity.
    transparent_depth_motion_pipeline: RenderPipeline,
    motion_layout: BindGroupLayout,
    published: HashMap<u64, GpuDeformableStream>,
    raster: HashMap<MeshId, RasterGeometry>,
    /// Current object ID of each isolated MeshId; used by motion rendering.
    owners: HashMap<MeshId, u64>,
    /// Per-render-frame reset verdict, captured before raster state is rebuilt.
    /// Shader Graph prepares instance uniforms after encode(), so examining
    /// raster.topology_generation there would lose the frame's reset event.
    last_frame_resets: HashMap<MeshId, bool>,
    modifiers: crate::deformable_modifier::PostModifierRuntime,
    modifier_resources: HashMap<MeshId, Vec<crate::deformable_modifier::PostModifierBinding>>,
    modifier_frame: u64,
}

/// History reset is a per-frame event. Comparing the raster generation
/// only after encode() incorrectly reports "valid" on the very frame where
/// the GPU buffers were rebuilt and the previous vertex data was discarded.
fn composition_history_state(
    generation: u64,
    explicit_reset: bool,
    baked_generation: Option<u64>,
    frame_reset: Option<bool>,
) -> (u32, bool) {
    let unbaked = baked_generation != Some(generation);
    (
        (generation as u32) & 0x7fff_ffff,
        explicit_reset || frame_reset.unwrap_or(unbaked),
    )
}

/// One MeshId has one canonical GPU vertex stream; disjoint surfaces with
/// incompatible per-material vertex displacement cannot safely share it.
struct SelectedVertexModifier<'a> {
    source: &'a str,
    instance_index: u32,
    material_params: [f32; 4],
}

fn stream_vertex_modifier<'a>(
    snapshot: &'a RenderSnapshot,
    stream: &GpuDeformableStream,
) -> Result<Option<SelectedVertexModifier<'a>>, String> {
    let mut selected: Option<SelectedVertexModifier<'a>> = None;
    let mut saw_unmodified = false;
    for (index, inst) in snapshot.instances.iter().enumerate()
        .filter(|(_, instance)| instance.mesh == stream.mesh && instance.object_id == stream.object_id)
    {
        let module = snapshot.surface_graphs.iter()
            .find(|graph| graph.uid == inst.material.shader)
            .and_then(|graph| graph.graph.vertex_module_source());
        match module {
            None => saw_unmodified = true,
            Some(source) => {
                let params = [
                    inst.material.roughness, inst.material.metalness,
                    inst.material.emissive_intensity,
                    f32::from(inst.material.checker as u8),
                ];
                if let Some(previous) = &selected {
                    if previous.source != source || previous.material_params != params {
                        return Err(format!(
                            "deformable mesh {} has incompatible vertex modifiers or material parameters across sections",
                            stream.mesh.0,
                        ));
                    }
                } else {
                    selected = Some(SelectedVertexModifier {
                        source, instance_index: index as u32, material_params: params,
                    });
                }
            }
        }
    }
    if saw_unmodified && selected.is_some() {
        return Err(format!(
            "deformable mesh {} has mixed modified and unmodified sections; split the MeshId or use one vertex module",
            stream.mesh.0,
        ));
    }
    Ok(selected)
}

impl DeformableGpuBridge {
    pub fn new(device: &Device) -> Self {
        let storage = |read_only| BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let mut entries = Vec::with_capacity(9);
        for i in 0..7 {
            let mut item = storage(i < 5 && i != 2);
            item.binding = i;
            entries.push(item);
        }
        entries.push(BindGroupLayoutEntry {
            binding: 7,
            visibility: ShaderStages::COMPUTE,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false, min_binding_size: None,
            },
            count: None,
        });
        let mut lineage_entry = storage(true);
        lineage_entry.binding = 8;
        entries.push(lineage_entry);
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("deformable GPU raster input"), entries: &entries,
        });
        let pipe_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("deformable GPU raster"), bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("deformable packed positions"), source: ShaderSource::Wgsl(COMPUTE_SHADER.into()),
        });
        let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("deformable vertex bake"), layout: Some(&pipe_layout),
            module: &shader, entry_point: Some("cs_main"),
            compilation_options: Default::default(), cache: None,
        });
        let motion_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("deformable motion matrices"),
            entries: &[BindGroupLayoutEntry {
                binding: 0, visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer { ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }],
        });
        let motion_pl = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("deformable motion"), bind_group_layouts: &[Some(&motion_layout)],
            immediate_size: 0,
        });
        let motion_wgsl = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("deformable per-vertex motion"),
            source: ShaderSource::Wgsl(MOTION_SHADER.into()),
        });
        let motion_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("deformable motion overlay"),
            layout: Some(&motion_pl),
            vertex: VertexState {
                module: &motion_wgsl, entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(crate::mesh::vertex_layout()), Some(VertexBufferLayout {
                    array_stride: POSITION_STRIDE,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &[VertexAttribute {
                        shader_location: 7, offset: 0,
                        format: VertexFormat::Float32x4,
                    }],
                })],
            },
            fragment: Some(FragmentState {
                module: &motion_wgsl, entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format: crate::passes::gbuffer::VELOCITY_FORMAT,
                    blend: None, write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: PrimitiveState {
                cull_mode: None, ..Default::default()
            },
            depth_stencil: Some(DepthStencilState {
                format: crate::passes::gbuffer::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::Equal),
                stencil: Default::default(), bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None, cache: None,
        });
        // Glass does not write the opaque depth buffer. Its deformation
        // velocity therefore tests against the nearest opaque depth rather
        // than requiring exact equality with it.
        let transparent_motion_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("deformable transparent motion overlay"),
            layout: Some(&motion_pl),
            vertex: VertexState {
                module: &motion_wgsl, entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(crate::mesh::vertex_layout()), Some(VertexBufferLayout {
                    array_stride: POSITION_STRIDE,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &[VertexAttribute {
                        shader_location: 7, offset: 0,
                        format: VertexFormat::Float32x4,
                    }],
                })],
            },
            fragment: Some(FragmentState {
                module: &motion_wgsl, entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format: crate::passes::gbuffer::VELOCITY_FORMAT,
                    blend: None, write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(DepthStencilState {
                format: crate::passes::gbuffer::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::LessEqual),
                stencil: Default::default(), bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None, cache: None,
        });
        // Glass-depth is populated by the same transparent geometry used
        // by the Forward pass. Equal selects the foremost glass layer;
        // hidden layers must not overwrite its motion vectors.
        let transparent_depth_motion_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("deformable glass-depth-matched motion overlay"),
            layout: Some(&motion_pl),
            vertex: VertexState {
                module: &motion_wgsl, entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(crate::mesh::vertex_layout()), Some(VertexBufferLayout {
                    array_stride: POSITION_STRIDE,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &[VertexAttribute {
                        shader_location: 7, offset: 0,
                        format: VertexFormat::Float32x4,
                    }],
                })],
            },
            fragment: Some(FragmentState {
                module: &motion_wgsl, entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format: crate::passes::gbuffer::VELOCITY_FORMAT,
                    blend: None, write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: PrimitiveState { cull_mode: None, ..Default::default() },
            depth_stencil: Some(DepthStencilState {
                format: crate::passes::gbuffer::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::Equal),
                stencil: Default::default(), bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None, cache: None,
        });
        Self { layout, pipeline, motion_pipeline, transparent_motion_pipeline,
            transparent_depth_motion_pipeline, motion_layout,
            published: HashMap::new(), raster: HashMap::new(),
            owners: HashMap::new(), last_frame_resets: HashMap::new(),
            modifiers: crate::deformable_modifier::PostModifierRuntime::new(device),
            modifier_resources: HashMap::new(),
            modifier_frame: 0 }
    }

    /// Register a live GPU solver result. The source buffers are NOT copied.
    /// Two separately deforming objects cannot share the same MeshId.
    pub fn publish(&mut self, stream: GpuDeformableStream) -> Result<(), String> {
        if stream.object_id == 0 || stream.vertices == 0 {
            return Err("invalid deformable stream identity or vertex count".into());
        }
        if self.published.values().any(|other|
            other.mesh == stream.mesh && other.object_id != stream.object_id) {
            return Err(format!("MeshId {} has multiple deformed owners; fork the MeshId", stream.mesh.0));
        }
        let object_id = stream.object_id;
        let mesh = stream.mesh;
        if let Some(old) = self.published.insert(object_id, stream) {
            if old.mesh != mesh {
                self.raster.remove(&old.mesh);
                self.owners.remove(&old.mesh);
                self.last_frame_resets.remove(&old.mesh);
            }
        }
        Ok(())
    }

    pub fn remove(&mut self, object_id: u64) {
        if let Some(old) = self.published.remove(&object_id) {
            self.raster.remove(&old.mesh);
            self.owners.remove(&old.mesh);
            self.last_frame_resets.remove(&old.mesh);
        }
    }

    pub fn clear(&mut self) {
        self.published.clear();
        self.raster.clear();
        self.owners.clear();
        self.last_frame_resets.clear();
        self.modifier_frame = 0;
    }

    /// Physical output does not overwrite static source mesh storage.
    /// Stable topology shares source index/edge buffers; topology-changing
    /// streams own isolated replacements for this forked MeshId.
    pub fn mesh(&self, mesh: MeshId) -> Option<&GpuMesh> {
        self.raster.get(&mesh).map(|g| g.effective.as_ref())
    }

    pub fn previous_positions(&self, mesh: MeshId) -> Option<&Buffer> {
        self.raster.get(&mesh).map(|g| &g.previous)
    }

    pub fn owner(&self, mesh: MeshId) -> Option<u64> {
        self.owners.get(&mesh).copied()
    }

    pub fn is_active(&self) -> bool { !self.raster.is_empty() }

    pub(crate) fn active_meshes(&self) -> impl Iterator<Item = MeshId> + '_ {
        self.published.values().map(|stream| stream.mesh)
    }

    pub fn topology(&self, mesh: MeshId) -> Option<&GpuDeformableTopology> {
        self.published.values().find(|stream| stream.mesh == mesh)?.topology.as_ref()
    }

    pub fn topology_generation(&self, mesh: MeshId) -> Option<u64> {
        self.published.values().find(|stream| stream.mesh == mesh)
            .map(|stream| stream.topology_generation)
    }

    pub fn draw_range(&self, mesh: MeshId, section: Option<usize>) -> Option<(u32, u32)> {
        let topology = self.topology(mesh)?;
        match section {
            None => Some((0, topology.indices.len() as u32)),
            Some(section) => topology.surface_ranges.get(section).copied(),
        }
    }

    pub(crate) fn needs_history_reset(&self, library: &MeshLibrary) -> bool {
        self.published.values().any(|stream| {
            stream.reset_history || self.raster.get(&stream.mesh).is_none_or(|old| {
                old.vertices != stream.vertices
                    || old.topology_generation != stream.topology_generation
                    || library.try_asset(stream.mesh).is_none_or(|a| a.generation != old.base_generation)
                    || self.owners.get(&stream.mesh) != Some(&stream.object_id)
            })
        })
    }
    /// Provide actual GPU resources for original user @group/@binding slots.
    /// Call before encode(); all resources are sampled by the common post-solver
    /// compute pass, never independently by the shadow/RT/raster pipelines.
    pub fn set_vertex_resources(
        &mut self, mesh: MeshId,
        bindings: Vec<crate::deformable_modifier::PostModifierBinding>,
    ) {
        self.modifier_resources.insert(mesh, bindings);
    }

    pub fn clear_vertex_resources(&mut self, mesh: MeshId) {
        self.modifier_resources.remove(&mesh);
    }

    pub fn has_published(&self) -> bool { !self.published.is_empty() }
    pub fn is_registered(&self, mesh: MeshId) -> bool {
        self.published.values().any(|entry| entry.mesh == mesh)
    }

    /// Per-object vertex-composition state published by the deformable owner.
    /// The low 31 bits carry topology generation; bit 31 carries the reset
    /// verdict from the frame's GPU bake, not the post-bake raster cache.
    pub fn vertex_composition_state(&self, mesh: MeshId) -> Option<(u32, bool)> {
        self.published.values().find(|entry| entry.mesh == mesh).map(|entry| {
            composition_history_state(
                entry.topology_generation,
                entry.reset_history,
                self.raster.get(&mesh).map(|previous| previous.topology_generation),
                self.last_frame_resets.get(&mesh).copied(),
            )
        })
    }

    /// Encodes the update in the caller's command encoder, BEFORE every
    /// depth/shadow/gbuffer/forward/RT stage. No queue.submit and no CPU map.
    /// Each source may be published again to replace resized GPU buffers.
    pub fn encode(
        &mut self,
        device: &Device, queue: &Queue, encoder: &mut CommandEncoder,
        snapshot: &RenderSnapshot,
        static_meshes: &HashMap<MeshId, Arc<GpuMesh>>,
        reset_temporal: bool, current_view_proj: Mat4, previous_view_proj: Option<Mat4>,
    ) -> Result<usize, String> {
        let mut processed = 0usize;
        let mut live = HashSet::new();
        self.modifier_frame = self.modifier_frame.wrapping_add(1);
        // Prevalidate the ENTIRE frame to avoid half-updated raster output.
        for stream in self.published.values() {
            stream.validate(&snapshot.meshes)?;
            let matches = snapshot.instances.iter().filter(|x|
                x.mesh == stream.mesh && x.object_id == stream.object_id).count();
            let other = snapshot.instances.iter().any(|x|
                x.mesh == stream.mesh && x.object_id != stream.object_id);
            if matches == 0 || other {
                return Err(format!(
                    "deformed mesh {} must belong only to object {} (sections allowed)",
                    stream.mesh.0, stream.object_id
                ));
            }
            // Arbitrary authored vertex WGSL must explicitly adopt the
            // final-local-space contract. Raw fragment shading remains free
            // to customize surface output; the vertex entry must consume
            // the already-deformed canonical positions without a second
            // skin/morph/displacement pass.
            for instance in snapshot.instances.iter().filter(|x| x.mesh == stream.mesh) {
                for graph in snapshot.surface_graphs.iter()
                    .filter(|graph| graph.uid == instance.material.shader)
                {
                    if let Some(code) = graph.code.as_deref() {
                        validate_raw_final_local_contract(code).map_err(|error|
                            format!("mesh {}: {error}", stream.mesh.0))?;
                    }
                }
            }
            if let Some(selected) = stream_vertex_modifier(snapshot, stream)? {
                // Validate *all* user code before any GPU command in this
                // frame can modify the effective mesh. Bound resources need
                // an explicit cross-pass binding plan, never a partial draw.
                let bindings = self.modifier_resources.get(&stream.mesh)
                    .map(Vec::as_slice).unwrap_or(&[]);
                crate::deformable_modifier::PostModifierRuntime::validate_bindings(
                    selected.source, bindings,
                )?;
            }
            if !static_meshes.contains_key(&stream.mesh) {
                return Err(format!("mesh {} not uploaded before deformable bake", stream.mesh.0));
            }
        }
        for stream in self.published.values() {
            live.insert(stream.mesh);
            let source = &static_meshes[&stream.mesh];
            let asset = snapshot.meshes.asset(stream.mesh);
            let modifier = stream_vertex_modifier(snapshot, stream)?;
            let modifier_key = modifier.as_ref().map(|entry|
                crate::hash::fnv1a(entry.source.as_bytes())
            );
            let modifier_changed = self.raster.get(&stream.mesh).is_some_and(|old|
                old.modifier_key != modifier_key
            );
            let rebuild = self.raster.get(&stream.mesh).is_none_or(|old|
                old.vertices != stream.vertices
                || old.base_generation != asset.generation
                || old.topology_generation != stream.topology_generation);
            if rebuild {
                let vertex_buffer = device.create_buffer(&BufferDescriptor {
                    label: Some("deformable final raster vertices"),
                    size: VERTEX_STRIDE * stream.vertices as u64,
                    usage: BufferUsages::STORAGE | BufferUsages::VERTEX,
                    mapped_at_creation: false,
                });
                let previous = device.create_buffer(&BufferDescriptor {
                    label: Some("deformable previous raster positions"),
                    size: POSITION_STRIDE * stream.vertices as u64,
                    usage: BufferUsages::STORAGE | BufferUsages::VERTEX,
                    mapped_at_creation: false,
                });
                let history = device.create_buffer(&BufferDescriptor {
                    label: Some("deformable last rendered positions"),
                    size: POSITION_STRIDE * stream.vertices as u64,
                    usage: BufferUsages::STORAGE,
                    mapped_at_creation: false,
                });
                let cfg = device.create_buffer_init(&util::BufferInitDescriptor {
                    label: Some("deformable vertex bake uniforms"),
                    contents: &[0u8; 16],
                    usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                });
                let attribute_sources: Vec<DeformableAttributeSource> =
                    match stream.topology.as_ref() {
                        Some(topology) => topology.vertex_sources.as_ref()
                            .map(|sources| sources.to_vec())
                            .unwrap_or_else(|| topology.vertex_lineage.iter().copied()
                                .map(DeformableAttributeSource::identity).collect()),
                        None => (0..stream.vertices)
                            .map(DeformableAttributeSource::identity).collect(),
                    };
                let lineage = device.create_buffer_init(&util::BufferInitDescriptor {
                    label: Some("deformable interpolated source attributes"),
                    contents: unsafe {
                        std::slice::from_raw_parts(
                            attribute_sources.as_ptr().cast::<u8>(),
                            std::mem::size_of_val(attribute_sources.as_slice()),
                        )
                    },
                    usage: BufferUsages::STORAGE,
                });
                let motion_uniform = device.create_buffer(&BufferDescriptor {
                    label: Some("deformable motion matrices"), size: 256,
                    usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let modifier_uniform = device.create_buffer(&BufferDescriptor {
                    label: Some("deformable post-modifier frame context"), size: 48,
                    usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let history_attribute = |label| device.create_buffer(&BufferDescriptor {
                    label: Some(label), size: POSITION_STRIDE * stream.vertices as u64,
                    usage: BufferUsages::STORAGE,
                    mapped_at_creation: false,
                });
                let normal_history = history_attribute("deformable history normals");
                let tangent_history = history_attribute("deformable history tangents");
                let motion_group = device.create_bind_group(&BindGroupDescriptor {
                    label: Some("deformable motion matrices group"),
                    layout: &self.motion_layout,
                    entries: &[BindGroupEntry {
                        binding: 0, resource: motion_uniform.as_entire_binding(),
                    }],
                });
                let (index_buffer, index_count, edge_buffer, lod_ranges, surface_ranges) =
                    if let Some(topology) = &stream.topology {
                        let indices = topology.indices.as_ref();
                        let mut seen = HashSet::with_capacity(indices.len());
                        let mut edges = Vec::with_capacity(indices.len());
                        for tri in indices.chunks_exact(3) {
                            for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
                                let key = if a < b { (a, b) } else { (b, a) };
                                if seen.insert(key) { edges.extend_from_slice(&[key.0, key.1]); }
                            }
                        }
                        edges.resize(indices.len().max(2), 0);
                        let bytes = |data: &[u32]| unsafe {
                            std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), std::mem::size_of_val(data))
                        };
                        (
                            device.create_buffer_init(&util::BufferInitDescriptor {
                                label: Some("deformable dynamic indices"),
                                contents: bytes(indices),
                                usage: BufferUsages::INDEX | BufferUsages::STORAGE,
                            }),
                            indices.len() as u32,
                            device.create_buffer_init(&util::BufferInitDescriptor {
                                label: Some("deformable dynamic edges"),
                                contents: bytes(&edges),
                                usage: BufferUsages::INDEX,
                            }),
                            Vec::new(),
                            Some(Arc::clone(&topology.surface_ranges)),
                        )
                    } else {
                        (source.index_buffer.clone(), source.index_count, source.edge_buffer.clone(), source.lod_ranges.clone(), None)
                    };
                self.raster.insert(stream.mesh, RasterGeometry {
                    effective: Arc::new(GpuMesh {
                        vertex_buffer, index_buffer, index_count, edge_buffer,
                        skin_buffer: None, lod_ranges,
                    }),
                    previous, history, last_model: Mat4::IDENTITY, cfg, motion_uniform, motion_group,
                    modifier_uniform, normal_history, tangent_history, modifier_key,
                    vertices: stream.vertices, lineage, surface_ranges,
                    base_generation: asset.generation,
                    topology_generation: stream.topology_generation,
                });
            }
            // Bake exact previous/current camera + object transforms into
            // the motion pass uniform; a first frame or a topology change
            // writes zero deformation velocity instead of stale history.
            let model = snapshot.instances.iter()
                .find(|instance| instance.object_id == stream.object_id
                    && instance.mesh == stream.mesh)
                .expect("validated owner in this frame");
            let reset = reset_temporal || stream.reset_history || rebuild || modifier_changed;
            self.last_frame_resets.insert(stream.mesh, reset);
            // Match the G-buffer's actual jittered projection for depth equality.
            let now_vp = current_view_proj;
            let previous_vp = if reset { now_vp } else { previous_view_proj.unwrap_or(now_vp) };
            let out = self.raster.get_mut(&stream.mesh).expect("raster stream allocated");
            let prev_model = if reset { model.model } else { out.last_model };
            let frame = [now_vp.to_cols_array(), previous_vp.to_cols_array(),
                model.model.to_cols_array(), prev_model.to_cols_array()];
            out.last_model = model.model;
            let uniforms = [stream.vertices, u32::from(reset), 0, 0];
            let matrices: Vec<f32> = frame.into_iter().flatten().collect();
            queue.write_buffer(&out.motion_uniform, 0, unsafe {
                std::slice::from_raw_parts(
                    matrices.as_ptr().cast::<u8>(), matrices.len() * 4,
                )
            });
            queue.write_buffer(&out.cfg, 0, unsafe {
                std::slice::from_raw_parts(uniforms.as_ptr().cast::<u8>(), 16)
            });
            let bindings = [
                &source.vertex_buffer,
                &stream.current, &out.history,
                &stream.normals, &stream.tangents,
                &out.effective.vertex_buffer,
                &out.previous, &out.cfg, &out.lineage,
            ];
            let bind_group = device.create_bind_group(&BindGroupDescriptor {
                label: Some("deformable raster GPU bake"),
                layout: &self.layout,
                entries: &bindings.iter().enumerate().map(|(i, buffer)| BindGroupEntry {
                    binding: i as u32, resource: buffer.as_entire_binding(),
                }).collect::<Vec<_>>(),
            });
            {
                let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                    label: Some("deformable vertex bake"), timestamp_writes: None,
                });
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                let groups = stream.vertices.div_ceil(64);
                let x = groups.min(device.limits().max_compute_workgroups_per_dimension);
                pass.dispatch_workgroups(x, groups.div_ceil(x), 1);
            }
            if let Some(modifier) = modifier {
                // All following consumers (raster, shadows, exact per-vertex
                // motion overlay, RT triangle transfer) read the same modified
                // canonical output. Never evaluate this modifier again in
                // individual raster passes.
                let modifier_layout = self.modifiers.layout.clone();
                let resources = self.modifier_resources.get(&stream.mesh)
                    .map(Vec::as_slice).unwrap_or(&[]);
                let (_compiled_key, pipeline, resource_layout) =
                    self.modifiers.pipeline_with_bindings(device, modifier.source, resources)?;
                let words = [
                    stream.vertices,
                    u32::from(reset),
                    (stream.topology_generation as u32) & 0x7fff_ffff,
                    modifier.instance_index,
                    snapshot.time_s.to_bits(),
                    (self.modifier_frame as f32).to_bits(),
                    0u32, 0u32,
                    modifier.material_params[0].to_bits(),
                    modifier.material_params[1].to_bits(),
                    modifier.material_params[2].to_bits(),
                    modifier.material_params[3].to_bits(),
                ];
                queue.write_buffer(&out.modifier_uniform, 0, unsafe {
                    std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), 48)
                });
                let inputs = [
                    &out.effective.vertex_buffer,
                    &out.history,
                    &out.previous,
                    &out.motion_uniform,
                    &out.modifier_uniform,
                    &out.normal_history,
                    &out.tangent_history,
                ];
                let modifier_group = device.create_bind_group(&BindGroupDescriptor {
                    label: Some("deformable post-modifier GPU stream"),
                    layout: &modifier_layout,
                    entries: &inputs.iter().enumerate().map(|(i, buffer)| BindGroupEntry {
                        binding: i as u32, resource: buffer.as_entire_binding(),
                    }).collect::<Vec<_>>(),
                });
                // Bind group must outlive the entire compute pass.
                let extra_group = if let Some(layout) = resource_layout {
                    let composed = crate::deformable_modifier::PostModifierRuntime::composed(modifier.source)?;
                    let entries: Vec<_> = composed.extra_resources.iter().map(|extra| {
                        let resource = resources.iter().find(|binding|
                            binding.group == extra.original_group && binding.binding == extra.original_binding
                        ).expect("prevalidated modifier resources");
                        BindGroupEntry {
                            binding: extra.compute_binding,
                            resource: resource.resource.as_binding(),
                        }
                    }).collect();
                    Some(device.create_bind_group(&BindGroupDescriptor {
                        label: Some("deformable user WGSL resources"),
                        layout,
                        entries: &entries,
                    }))
                } else {
                    None
                };
                let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                    label: Some("post-solver vertex composition before raster/RT"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &modifier_group, &[]);
                if let Some(group) = &extra_group {
                    pass.set_bind_group(1, group, &[]);
                }
                let groups = stream.vertices.div_ceil(64);
                let x = groups.min(device.limits().max_compute_workgroups_per_dimension);
                pass.dispatch_workgroups(x, groups.div_ceil(x), 1);
            }
            out.modifier_key = modifier_key;
            self.owners.insert(stream.mesh, stream.object_id);
            processed += 1;
        }
        self.raster.retain(|id, _| live.contains(id));
        self.owners.retain(|id, _| live.contains(id));
        self.last_frame_resets.retain(|id, _| live.contains(id));
        Ok(processed)
    }
}

/// Rasterize the exact current/previous per-vertex motion on top of the
/// regular GBuffer velocity channel. Depth equality ensures that hidden
/// vertices cannot replace visible geometry's velocity.
pub fn draw_motion(ctx: &mut FrameContext, guide: Option<usize>) {
    draw_motion_impl(ctx, guide, false);
}

/// Write deformable glass motion to the TAA velocity buffer after Forward.
/// With glass-depth enabled, compare Equal against merged depth so only the
/// frontmost glass layer contributes. With it disabled, use LessEqual against
/// opaque depth; motion order is then stable but has no per-layer alpha mask.
pub fn draw_transparent_motion(ctx: &mut FrameContext) {
    if !ctx.snapshot.glass_enabled { return; }
    draw_motion_impl(ctx, None, true);
}

/// Glass-depth merges opaque depth and the nearest visible glass geometry.
/// Select it only when its stage ran; disabled glass-depth requires the
/// backwards-compatible opaque depth test.
fn use_merged_glass_motion_depth(transparent: bool, glass_depth_enabled: bool) -> bool {
    transparent && glass_depth_enabled
}

fn draw_motion_impl(ctx: &mut FrameContext, guide: Option<usize>, transparent: bool) {
    if !ctx.resources.deformable_gpu.is_active() { return; }
    let merged_glass_depth = use_merged_glass_motion_depth(
        transparent, ctx.snapshot.glass_depth_enabled,
    );
    let timestamp = ctx.gpu_stamp("deformable per-vertex motion");
    let dither = guide.and_then(|layer| {
        ctx.resources.rt.dither_camera.as_ref()
            .map(|camera| camera.replay(ctx.frame_index, layer))
    });
    let target = dither.as_ref().map_or(&ctx.resources.rt.velocity, |frame| frame.colors[4]);
    let depth = if merged_glass_depth {
        &ctx.resources.rt.depth_merged
    } else {
        dither.as_ref().map_or(&ctx.resources.rt.depth, |frame| frame.depth)
    };
    let mut pass = ctx.encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("deformable motion vectors"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: target, resolve_target: None, depth_slice: None,
            ops: Operations { load: LoadOp::Load, store: StoreOp::Store },
        })],
        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
            view: depth, depth_ops: None, stencil_ops: None,
        }),
        timestamp_writes: timestamp,
        occlusion_query_set: None, multiview_mask: None,
    });
    pass.set_pipeline(if merged_glass_depth {
        &ctx.resources.deformable_gpu.transparent_depth_motion_pipeline
    } else if transparent {
        &ctx.resources.deformable_gpu.transparent_motion_pipeline
    } else {
        &ctx.resources.deformable_gpu.motion_pipeline
    });
    // HashMap iteration order changes between runs; absent merged depth this
    // caused transparent layers to overwrite velocity nondeterministically.
    let mut geometries: Vec<_> = ctx.resources.deformable_gpu.raster.iter().collect();
    geometries.sort_unstable_by_key(|(id, _)| id.0);
    for (&mesh_id, geometry) in geometries {
        let Some(&owner) = ctx.resources.deformable_gpu.owners.get(&mesh_id) else { continue; };
        let asset = ctx.snapshot.meshes.asset(mesh_id);
        pass.set_bind_group(0, &geometry.motion_group, &[]);
        pass.set_vertex_buffer(0, geometry.effective.vertex_buffer.slice(..));
        pass.set_vertex_buffer(1, geometry.previous.slice(..));
        pass.set_index_buffer(geometry.effective.index_buffer.slice(..), IndexFormat::Uint32);
        for inst in ctx.snapshot.instances.iter().filter(|instance| {
            instance.mesh == mesh_id && instance.object_id == owner
                && instance.material.base_pass && instance.transparent == transparent
        }) {
            let range = if inst.sectioned {
                geometry.surface_ranges.as_ref()
                    .and_then(|ranges| ranges.get(inst.section as usize).copied())
                    .or_else(|| asset.lod_surface_range(0, inst.section as usize))
            } else { Some((0, geometry.effective.lod0_index_count())) };
            if let Some((first, count)) = range {
                pass.draw_indexed(first..first + count, 0, 0..1);
            }
        }
    }
}

/// Raw WGSL is accepted only with an explicit, parsed final-local-space
/// declaration. Its vertex entry must consume location(0) as the already
/// deformed local position and must not run skin/morph/displacement again.
/// This is an authoring contract, not an attempt to automatically compose
/// arbitrary vertex deformation after the simulation has already finished.
pub fn validate_raw_final_local_contract(code: &str) -> Result<(), String> {
    let module = crate::shader_code::parse_and_validate(code)?;
    let marker = module.functions.iter().find(|(_, function)| {
        function.name.as_deref() == Some("graphon_deform_final_local")
    }).map(|(_, function)| function);
    let Some(marker) = marker else {
        return Err(
            "raw WGSL vertex program requires fn graphon_deform_final_local() -> bool { return true; } to opt into consuming the final deformable position".into()
        );
    };
    if !marker.arguments.is_empty() || marker.result.is_none() {
        return Err("invalid graphon_deform_final_local declaration".into());
    }
    let is_true = marker.body.iter().any(|statement| matches!(
        statement,
        naga::Statement::Return { value: Some(handle) }
            if matches!(marker.expressions[*handle], naga::Expression::Literal(naga::Literal::Bool(true)))
    ));
    if !is_true {
        return Err("graphon_deform_final_local must explicitly return true".into());
    }
    Ok(())
}

/// A solver-produced stream is FINAL: raster skin/morph/displacement/tessellation
/// may not be re-applied. The renderer must use a single composition domain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeformationDomain {
    /// Output of solver already includes all upstream vertex deformations.
    FinalLocal,
    /// Requires a dedicated composition pass, not direct vertex bake.
    PreSkin,
}
pub fn validate_deformation_domain(domain: DeformationDomain) -> Result<(), &'static str> {
    match domain {
        DeformationDomain::FinalLocal => Ok(()),
        DeformationDomain::PreSkin => Err("GPU position stream is not final; double deformation prevented"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deformable_shaders_validate() {
        for (name, source) in [("vertex bake", COMPUTE_SHADER), ("motion", MOTION_SHADER)] {
            let module = naga::front::wgsl::parse_str(source)
                .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all(),
            ).validate(&module).unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }
    #[test]
    fn transparent_motion_tracks_glass_depth_enablement() {
        assert!(!use_merged_glass_motion_depth(false, true));
        assert!(!use_merged_glass_motion_depth(true, false));
        assert!(use_merged_glass_motion_depth(true, true));
    }
    #[test]
    fn topology_rebuild_reset_survives_gpu_bake_for_shader_graph() {
        // After encode(), raster.topology_generation is already current.
        // The frame-local reset must remain asserted while instance uniforms
        // for GBuffer, depth, shadow and Forward are being generated.
        assert_eq!(composition_history_state(8, false, Some(8), Some(true)), (8, true));
        assert_eq!(composition_history_state(8, false, Some(8), Some(false)), (8, false));
        assert_eq!(composition_history_state(9, false, Some(8), None), (9, true));
        assert_eq!(composition_history_state(9, false, None, None), (9, true));
        assert_eq!(composition_history_state(9, true, Some(9), Some(false)), (9, true));
        assert_eq!(
            composition_history_state(0xffff_ffff, false, Some(0xffff_ffff), Some(false)),
            (0x7fff_ffff, false),
        );
    }

    #[test]
    fn final_stream_composition_contract() {
        assert!(validate_deformation_domain(DeformationDomain::FinalLocal).is_ok());
        assert!(validate_deformation_domain(DeformationDomain::PreSkin).is_err());
    }
    fn block_on_test<F: std::future::Future>(future: F) -> F::Output {
        struct ThreadWake(std::thread::Thread);
        impl std::task::Wake for ThreadWake {
            fn wake(self: std::sync::Arc<Self>) { self.0.unpark(); }
            fn wake_by_ref(self: &std::sync::Arc<Self>) { self.0.unpark(); }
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

    #[test]
    #[ignore = "requires GPU"]
    fn transparent_motion_pipeline_compiles_on_gpu() {
        let instance = wgpu::Instance::new(
            wgpu::InstanceDescriptor::new_without_display_handle_from_env()
        );
        let adapter = block_on_test(
            instance.request_adapter(&wgpu::RequestAdapterOptions::default())
        ).expect("GPU adapter");
        let (device, _) = block_on_test(
            adapter.request_device(&wgpu::DeviceDescriptor {
                required_features: wgpu::Features::empty(),
                required_limits: adapter.limits(),
                ..Default::default()
            })
        ).expect("GPU device");
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let _bridge = DeformableGpuBridge::new(&device);
        assert!(block_on_test(scope.pop()).is_none(), "motion pipeline validation");
    }

    #[test]
    fn raw_final_local_contract_requires_explicit_true() {
        let source = crate::shader_code::STARTER_SURFACE;
        assert!(validate_raw_final_local_contract(source).is_err());
        let approved = format!(
            "{source}\nfn graphon_deform_final_local() -> bool {{ return true; }}\n"
        );
        assert!(validate_raw_final_local_contract(&approved).is_ok());
        let denied = format!(
            "{source}\nfn graphon_deform_final_local() -> bool {{ return false; }}\n"
        );
        assert!(validate_raw_final_local_contract(&denied).is_err());
    }

    #[test]
    fn canonical_gpu_vertex_stride_matches_raster_layout() {
        assert_eq!(VERTEX_STRIDE, crate::mesh::vertex_layout().array_stride);
        assert_eq!(POSITION_STRIDE, 4 * std::mem::size_of::<f32>() as u64);
        assert!(COMPUTE_SHADER.contains("previous_vertices[v]"));
    }
}
