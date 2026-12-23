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
use crate::{
    mesh::{GpuMesh, MeshId, MeshLibrary},
    snapshot::RenderSnapshot,
    stage::FrameContext,
};
use glam::Mat4;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use wgpu::{util::DeviceExt, *};
pub const MOTION_SHADER: &str = include_str!("../shaders/deformable_motion.wgsl");

pub const TRANSPARENT_MOTION_RESOLVE: &str =
    include_str!("../shaders/deformable_motion_resolve.wgsl");

/// Separate RGBA16F accumulated velocity/coverage. The color channels hold
/// premultiplied velocity and A holds union coverage: a + (1-a)*behind.
pub struct TransparentMotionTarget {
    pub view: TextureView,
    pub group: BindGroup,
    pub resolve_pipeline: RenderPipeline,
    // Keep texture alive even if its binding is reallocated during resize.
    _texture: Texture,
}

impl TransparentMotionTarget {
    pub fn new(device: &Device, size: (u32, u32)) -> Self {
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("deformable transparent weighted velocity"),
            size: Extent3d {
                width: size.0.max(1),
                height: size.1.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&TextureViewDescriptor::default());
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("transparent velocity resolve texture"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: false },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("transparent velocity accumulation input"),
            layout: &layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(&view),
            }],
        });
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("transparent velocity weighted resolve WGSL"),
            source: ShaderSource::Wgsl(TRANSPARENT_MOTION_RESOLVE.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("transparent velocity resolve layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let resolve_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("alpha-weighted transparent velocity resolve"),
            layout: Some(&pipeline_layout),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format: crate::passes::gbuffer::VELOCITY_FORMAT,
                    blend: Some(BlendState {
                        color: BlendComponent {
                            src_factor: BlendFactor::SrcAlpha,
                            dst_factor: BlendFactor::OneMinusSrcAlpha,
                            operation: BlendOperation::Add,
                        },
                        alpha: BlendComponent::REPLACE,
                    }),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            view,
            group,
            resolve_pipeline,
            _texture: texture,
        }
    }
}

pub const VERTEX_STRIDE: u64 = 64;
pub const POSITION_STRIDE: u64 = 16;

/// Shared vertex-buffer layout for final-local previous positions. The
/// transparent Shader Graph motion pass consumes the same history stream as
/// the deformation-only velocity path.
pub(crate) fn previous_position_vertex_layout() -> VertexBufferLayout<'static> {
    VertexBufferLayout {
        array_stride: POSITION_STRIDE,
        step_mode: VertexStepMode::Vertex,
        attributes: &[VertexAttribute {
            shader_location: 7,
            offset: 0,
            format: VertexFormat::Float32x4,
        }],
    }
}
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
        Self {
            vertices: [vertex, vertex, vertex, vertex],
            weights: [1.0, 0.0, 0.0, 0.0],
        }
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
        if self.indices.is_empty()
            || self.indices.len() % 3 != 0
            || self.vertex_lineage.len() != vertices as usize
            || self.indices.len() > u32::MAX as usize
        {
            return Err("invalid dynamic deformable topology counts".into());
        }
        if self.indices.iter().any(|&index| index >= vertices)
            || self
                .vertex_lineage
                .iter()
                .any(|&source| source as usize >= asset.cpu.vertices.len())
        {
            return Err("dynamic deformable topology index out of range".into());
        }
        if let Some(sources) = &self.vertex_sources {
            if sources.len() != vertices as usize
                || sources.iter().any(|source| {
                    source
                        .vertices
                        .iter()
                        .any(|&v| v as usize >= asset.cpu.vertices.len())
                        || source
                            .weights
                            .iter()
                            .any(|weight| !weight.is_finite() || *weight < -1e-5)
                        || (source.weights.iter().sum::<f32>() - 1.0).abs() > 1e-4
                })
            {
                return Err("invalid clipped deformable attribute sources".into());
            }
        }
        if self.surface_ranges.len() != asset.surface_count() {
            return Err("dynamic deformable surface range count mismatch".into());
        }
        let mut cursor = 0u32;
        for &(first, count) in self.surface_ranges.iter() {
            if first != cursor
                || first % 3 != 0
                || count % 3 != 0
                || first
                    .checked_add(count)
                    .is_none_or(|end| end as usize > self.indices.len())
            {
                return Err("invalid dynamic deformable surface ranges".into());
            }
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
        if self.object_id == 0 {
            return Err("deformation needs a nonzero stable object ID".into());
        }
        let asset = library
            .try_asset(self.mesh)
            .ok_or("deformable stream references an absent mesh")?;
        if self.vertices == 0 {
            return Err("deformable stream has no vertices".into());
        }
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
                || buffer.size() < minimum * self.vertices as u64
            {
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
    // Cache the raster bake binding only while all four GPU source handles match.
    // Topology rebuilds recreate this RasterGeometry and invalidate the group.
    bake_sources: Option<[Buffer; 4]>,
    bake_group: Option<BindGroup>,
    // Persistent post-solver history for arbitrary supported raw WGSL.
    modifier_uniform: Buffer,
    normal_history: Buffer,
    tangent_history: Buffer,
    // These bind groups depend on persistent raster buffers; do not rebuild
    // them on every frame. User resources invalidate only the extra group.
    modifier_group: Option<BindGroup>,
    modifier_extra_group: Option<BindGroup>,
    modifier_validated: bool,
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
    /// Optional per-mesh transparency coverage multiplier (0..1).
    motion_alpha: HashMap<MeshId, f32>,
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
    for (index, inst) in snapshot
        .instances
        .iter()
        .enumerate()
        .filter(|(_, instance)| {
            instance.mesh == stream.mesh && instance.object_id == stream.object_id
        })
    {
        let module = snapshot
            .surface_graphs
            .iter()
            .find(|graph| graph.uid == inst.material.shader)
            .and_then(|graph| graph.graph.vertex_module_source());
        match module {
            None => saw_unmodified = true,
            Some(source) => {
                let params = [
                    inst.material.roughness,
                    inst.material.metalness,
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
                        source,
                        instance_index: index as u32,
                        material_params: params,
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
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        });
        let mut lineage_entry = storage(true);
        lineage_entry.binding = 8;
        entries.push(lineage_entry);
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("deformable GPU raster input"),
            entries: &entries,
        });
        let pipe_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("deformable GPU raster"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("deformable packed positions"),
            source: ShaderSource::Wgsl(COMPUTE_SHADER.into()),
        });
        let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("deformable vertex bake"),
            layout: Some(&pipe_layout),
            module: &shader,
            entry_point: Some("cs_main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let motion_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("deformable motion matrices"),
            entries: &[BindGroupLayoutEntry {
                binding: 0,
                visibility: ShaderStages::VERTEX,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let motion_pl = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("deformable motion"),
            bind_group_layouts: &[Some(&motion_layout)],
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
                module: &motion_wgsl,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[
                    Some(crate::mesh::vertex_layout()),
                    Some(VertexBufferLayout {
                        array_stride: POSITION_STRIDE,
                        step_mode: VertexStepMode::Vertex,
                        attributes: &[VertexAttribute {
                            shader_location: 7,
                            offset: 0,
                            format: VertexFormat::Float32x4,
                        }],
                    }),
                ],
            },
            fragment: Some(FragmentState {
                module: &motion_wgsl,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format: crate::passes::gbuffer::VELOCITY_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(DepthStencilState {
                format: crate::passes::gbuffer::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::Equal),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        // Glass does not write the opaque depth buffer. Its deformation
        // velocity therefore tests against the nearest opaque depth rather
        // than requiring exact equality with it.
        let transparent_motion_pipeline =
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("deformable transparent motion overlay"),
                layout: Some(&motion_pl),
                vertex: VertexState {
                    module: &motion_wgsl,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[
                        Some(crate::mesh::vertex_layout()),
                        Some(VertexBufferLayout {
                            array_stride: POSITION_STRIDE,
                            step_mode: VertexStepMode::Vertex,
                            attributes: &[VertexAttribute {
                                shader_location: 7,
                                offset: 0,
                                format: VertexFormat::Float32x4,
                            }],
                        }),
                    ],
                },
                fragment: Some(FragmentState {
                    module: &motion_wgsl,
                    entry_point: Some("fs_transparent"),
                    compilation_options: Default::default(),
                    targets: &[Some(ColorTargetState {
                        format: TextureFormat::Rgba16Float,
                        blend: Some(BlendState::ALPHA_BLENDING),
                        write_mask: ColorWrites::ALL,
                    })],
                }),
                primitive: PrimitiveState {
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(DepthStencilState {
                    format: crate::passes::gbuffer::DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });
        Self {
            layout,
            pipeline,
            motion_pipeline,
            transparent_motion_pipeline,
            motion_layout,
            published: HashMap::new(),
            raster: HashMap::new(),
            owners: HashMap::new(),
            last_frame_resets: HashMap::new(),
            modifiers: crate::deformable_modifier::PostModifierRuntime::new(device),
            modifier_resources: HashMap::new(),
            motion_alpha: HashMap::new(),
            modifier_frame: 0,
        }
    }

    /// Register a live GPU solver result. The source buffers are NOT copied.
    /// Two separately deforming objects cannot share the same MeshId.
    pub fn publish(&mut self, stream: GpuDeformableStream) -> Result<(), String> {
        if stream.object_id == 0 || stream.vertices == 0 {
            return Err("invalid deformable stream identity or vertex count".into());
        }
        if self
            .published
            .values()
            .any(|other| other.mesh == stream.mesh && other.object_id != stream.object_id)
        {
            return Err(format!(
                "MeshId {} has multiple deformed owners; fork the MeshId",
                stream.mesh.0
            ));
        }
        let object_id = stream.object_id;
        let mesh = stream.mesh;
        if let Some(old) = self.published.insert(object_id, stream) {
            if old.mesh != mesh {
                self.raster.remove(&old.mesh);
                self.owners.remove(&old.mesh);
                self.last_frame_resets.remove(&old.mesh);
                self.motion_alpha.remove(&old.mesh);
            }
        }
        Ok(())
    }

    pub fn remove(&mut self, object_id: u64) {
        if let Some(old) = self.published.remove(&object_id) {
            self.raster.remove(&old.mesh);
            self.owners.remove(&old.mesh);
            self.last_frame_resets.remove(&old.mesh);
            self.motion_alpha.remove(&old.mesh);
        }
    }

    pub fn clear(&mut self) {
        self.published.clear();
        self.raster.clear();
        self.owners.clear();
        self.last_frame_resets.clear();
        self.motion_alpha.clear();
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

    pub fn is_active(&self) -> bool {
        !self.raster.is_empty()
    }

    pub(crate) fn active_meshes(&self) -> impl Iterator<Item = MeshId> + '_ {
        self.published.values().map(|stream| stream.mesh)
    }

    pub fn topology(&self, mesh: MeshId) -> Option<&GpuDeformableTopology> {
        self.published
            .values()
            .find(|stream| stream.mesh == mesh)?
            .topology
            .as_ref()
    }

    pub fn topology_generation(&self, mesh: MeshId) -> Option<u64> {
        self.published
            .values()
            .find(|stream| stream.mesh == mesh)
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
            stream.reset_history
                || self.raster.get(&stream.mesh).is_none_or(|old| {
                    old.vertices != stream.vertices
                        || old.topology_generation != stream.topology_generation
                        || library
                            .try_asset(stream.mesh)
                            .is_none_or(|a| a.generation != old.base_generation)
                        || self.owners.get(&stream.mesh) != Some(&stream.object_id)
                })
        })
    }
    /// Provide actual GPU resources for original user @group/@binding slots.
    /// Call before encode(); all resources are sampled by the common post-solver
    /// compute pass, never independently by the shadow/RT/raster pipelines.
    pub fn set_vertex_resources(
        &mut self,
        mesh: MeshId,
        bindings: Vec<crate::deformable_modifier::PostModifierBinding>,
    ) {
        self.modifier_resources.insert(mesh, bindings);
        if let Some(raster) = self.raster.get_mut(&mesh) {
            raster.modifier_extra_group = None;
            raster.modifier_validated = false;
        }
    }

    pub fn clear_vertex_resources(&mut self, mesh: MeshId) {
        self.modifier_resources.remove(&mesh);
        if let Some(raster) = self.raster.get_mut(&mesh) {
            raster.modifier_extra_group = None;
            raster.modifier_validated = false;
        }
    }

    /// Coverage factor of deformable transparent geometry. Multiplied by
    /// interpolated vertex-color alpha before alpha-over accumulation.
    pub fn set_transparent_motion_alpha(&mut self, mesh: MeshId, alpha: f32) {
        self.motion_alpha.insert(
            mesh,
            if alpha.is_finite() {
                alpha.clamp(0.0, 1.0)
            } else {
                0.0
            },
        );
    }

    pub fn has_published(&self) -> bool {
        !self.published.is_empty()
    }
    pub fn is_registered(&self, mesh: MeshId) -> bool {
        self.published.values().any(|entry| entry.mesh == mesh)
    }

    /// Per-object vertex-composition state published by the deformable owner.
    /// The low 31 bits carry topology generation; bit 31 carries the reset
    /// verdict from the frame's GPU bake, not the post-bake raster cache.
    pub fn vertex_composition_state(&self, mesh: MeshId) -> Option<(u32, bool)> {
        self.published
            .values()
            .find(|entry| entry.mesh == mesh)
            .map(|entry| {
                composition_history_state(
                    entry.topology_generation,
                    entry.reset_history,
                    self.raster
                        .get(&mesh)
                        .map(|previous| previous.topology_generation),
                    self.last_frame_resets.get(&mesh).copied(),
                )
            })
    }

    /// Encodes the update in the caller's command encoder, BEFORE every
    /// depth/shadow/gbuffer/forward/RT stage. No queue.submit and no CPU map.
    /// Each source may be published again to replace resized GPU buffers.
    pub fn encode(
        &mut self,
        device: &Device,
        queue: &Queue,
        encoder: &mut CommandEncoder,
        snapshot: &RenderSnapshot,
        static_meshes: &HashMap<MeshId, Arc<GpuMesh>>,
        reset_temporal: bool,
        current_view_proj: Mat4,
        previous_view_proj: Option<Mat4>,
    ) -> Result<usize, String> {
        let mut processed = 0usize;
        let mut live = HashSet::new();
        self.modifier_frame = self.modifier_frame.wrapping_add(1);
        // Prevalidate the ENTIRE frame to avoid half-updated raster output.
        for stream in self.published.values() {
            stream.validate(&snapshot.meshes)?;
            let matches = snapshot
                .instances
                .iter()
                .filter(|x| x.mesh == stream.mesh && x.object_id == stream.object_id)
                .count();
            let other = snapshot
                .instances
                .iter()
                .any(|x| x.mesh == stream.mesh && x.object_id != stream.object_id);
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
                for graph in snapshot
                    .surface_graphs
                    .iter()
                    .filter(|graph| graph.uid == instance.material.shader)
                {
                    if let Some(code) = graph.code.as_deref() {
                        validate_raw_final_local_contract(code)
                            .map_err(|error| format!("mesh {}: {error}", stream.mesh.0))?;
                    }
                }
            }
            if let Some(selected) = stream_vertex_modifier(snapshot, stream)? {
                // Validate *all* user code before any GPU command in this
                // frame can modify the effective mesh. Bound resources need
                // an explicit cross-pass binding plan, never a partial draw.
                let bindings = self
                    .modifier_resources
                    .get(&stream.mesh)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let already_validated = self.raster.get(&stream.mesh).is_some_and(|cached| {
                    cached.modifier_validated
                        && cached.modifier_key
                            == Some(crate::hash::fnv1a(selected.source.as_bytes()))
                });
                if !already_validated {
                    crate::deformable_modifier::PostModifierRuntime::validate_bindings(
                        selected.source,
                        bindings,
                    )?;
                }
            }
            if !static_meshes.contains_key(&stream.mesh) {
                return Err(format!(
                    "mesh {} not uploaded before deformable bake",
                    stream.mesh.0
                ));
            }
        }
        for stream in self.published.values() {
            live.insert(stream.mesh);
            let source = &static_meshes[&stream.mesh];
            let asset = snapshot.meshes.asset(stream.mesh);
            let modifier = stream_vertex_modifier(snapshot, stream)?;
            let modifier_key = modifier
                .as_ref()
                .map(|entry| crate::hash::fnv1a(entry.source.as_bytes()));
            let modifier_changed = self
                .raster
                .get(&stream.mesh)
                .is_some_and(|old| old.modifier_key != modifier_key);
            let rebuild = self.raster.get(&stream.mesh).is_none_or(|old| {
                old.vertices != stream.vertices
                    || old.base_generation != asset.generation
                    || old.topology_generation != stream.topology_generation
            });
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
                        Some(topology) => topology
                            .vertex_sources
                            .as_ref()
                            .map(|sources| sources.to_vec())
                            .unwrap_or_else(|| {
                                topology
                                    .vertex_lineage
                                    .iter()
                                    .copied()
                                    .map(DeformableAttributeSource::identity)
                                    .collect()
                            }),
                        None => (0..stream.vertices)
                            .map(DeformableAttributeSource::identity)
                            .collect(),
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
                    label: Some("deformable motion matrices"),
                    size: 272,
                    usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let modifier_uniform = device.create_buffer(&BufferDescriptor {
                    label: Some("deformable post-modifier frame context"),
                    size: 48,
                    usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let history_attribute = |label| {
                    device.create_buffer(&BufferDescriptor {
                        label: Some(label),
                        size: POSITION_STRIDE * stream.vertices as u64,
                        usage: BufferUsages::STORAGE,
                        mapped_at_creation: false,
                    })
                };
                let normal_history = history_attribute("deformable history normals");
                let tangent_history = history_attribute("deformable history tangents");
                let motion_group = device.create_bind_group(&BindGroupDescriptor {
                    label: Some("deformable motion matrices group"),
                    layout: &self.motion_layout,
                    entries: &[BindGroupEntry {
                        binding: 0,
                        resource: motion_uniform.as_entire_binding(),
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
                                if seen.insert(key) {
                                    edges.extend_from_slice(&[key.0, key.1]);
                                }
                            }
                        }
                        edges.resize(indices.len().max(2), 0);
                        let bytes = |data: &[u32]| unsafe {
                            std::slice::from_raw_parts(
                                data.as_ptr().cast::<u8>(),
                                std::mem::size_of_val(data),
                            )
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
                        (
                            source.index_buffer.clone(),
                            source.index_count,
                            source.edge_buffer.clone(),
                            source.lod_ranges.clone(),
                            None,
                        )
                    };
                self.raster.insert(
                    stream.mesh,
                    RasterGeometry {
                        effective: Arc::new(GpuMesh {
                            bounded_vertex_bytes: None, // GPU-owned streams may change topology
                            vertex_buffer,
                            index_buffer,
                            index_count,
                            edge_buffer,
                            skin_buffer: None,
                            lod_ranges,
                        }),
                        previous,
                        history,
                        last_model: Mat4::IDENTITY,
                        cfg,
                        motion_uniform,
                        motion_group,
                        bake_sources: None,
                        bake_group: None,
                        modifier_uniform,
                        normal_history,
                        tangent_history,
                        modifier_group: None,
                        modifier_extra_group: None,
                        modifier_validated: false,
                        modifier_key,
                        vertices: stream.vertices,
                        lineage,
                        surface_ranges,
                        base_generation: asset.generation,
                        topology_generation: stream.topology_generation,
                    },
                );
            }
            // Bake exact previous/current camera + object transforms into
            // the motion pass uniform; a first frame or a topology change
            // writes zero deformation velocity instead of stale history.
            let model = snapshot
                .instances
                .iter()
                .find(|instance| {
                    instance.object_id == stream.object_id && instance.mesh == stream.mesh
                })
                .expect("validated owner in this frame");
            let reset = reset_temporal || stream.reset_history || rebuild || modifier_changed;
            self.last_frame_resets.insert(stream.mesh, reset);
            // Match the G-buffer's actual jittered projection for depth equality.
            let now_vp = current_view_proj;
            let previous_vp = if reset {
                now_vp
            } else {
                previous_view_proj.unwrap_or(now_vp)
            };
            let out = self
                .raster
                .get_mut(&stream.mesh)
                .expect("raster stream allocated");
            if modifier_changed {
                // A new user module can have a different resource layout.
                out.modifier_extra_group = None;
            }
            let prev_model = if reset { model.model } else { out.last_model };
            let frame = [
                now_vp.to_cols_array(),
                previous_vp.to_cols_array(),
                model.model.to_cols_array(),
                prev_model.to_cols_array(),
            ];
            out.last_model = model.model;
            let uniforms = [stream.vertices, u32::from(reset), 0, 0];
            // A single queued write carries the four matrices and alpha coverage.
            let mut motion_data = [0.0f32; 68];
            for (index, matrix) in frame.into_iter().enumerate() {
                motion_data[index * 16..(index + 1) * 16].copy_from_slice(&matrix);
            }
            motion_data[64] = self.motion_alpha.get(&stream.mesh).copied().unwrap_or(0.5);
            queue.write_buffer(&out.motion_uniform, 0, unsafe {
                std::slice::from_raw_parts(motion_data.as_ptr().cast::<u8>(), motion_data.len() * 4)
            });
            queue.write_buffer(&out.cfg, 0, unsafe {
                std::slice::from_raw_parts(uniforms.as_ptr().cast::<u8>(), 16)
            });
            // Solvers may rotate their output buffers; rebind on handle change,
            // not on position updates. This also covers new tearing topology
            // (which reallocates RasterGeometry above).
            let source_handles = [
                source.vertex_buffer.clone(),
                stream.current.clone(),
                stream.normals.clone(),
                stream.tangents.clone(),
            ];
            if out.bake_sources.as_ref() != Some(&source_handles) {
                let bindings = [
                    &source.vertex_buffer,
                    &stream.current,
                    &out.history,
                    &stream.normals,
                    &stream.tangents,
                    &out.effective.vertex_buffer,
                    &out.previous,
                    &out.cfg,
                    &out.lineage,
                ];
                out.bake_group = Some(
                    device.create_bind_group(&BindGroupDescriptor {
                        label: Some("deformable raster GPU bake"),
                        layout: &self.layout,
                        entries: &bindings
                            .iter()
                            .enumerate()
                            .map(|(i, buffer)| BindGroupEntry {
                                binding: i as u32,
                                resource: buffer.as_entire_binding(),
                            })
                            .collect::<Vec<_>>(),
                    }),
                );
                out.bake_sources = Some(source_handles);
            }
            {
                let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                    label: Some("deformable vertex bake"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(
                    0,
                    out.bake_group
                        .as_ref()
                        .expect("cached deformable bake group"),
                    &[],
                );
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
                let resources = self
                    .modifier_resources
                    .get(&stream.mesh)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let (_compiled_key, pipeline, resource_layout) = self
                    .modifiers
                    .pipeline_with_validated_bindings(device, modifier.source, resources)?;
                let words = [
                    stream.vertices,
                    u32::from(reset),
                    (stream.topology_generation as u32) & 0x7fff_ffff,
                    modifier.instance_index,
                    snapshot.time_s.to_bits(),
                    (self.modifier_frame as f32).to_bits(),
                    0u32,
                    0u32,
                    modifier.material_params[0].to_bits(),
                    modifier.material_params[1].to_bits(),
                    modifier.material_params[2].to_bits(),
                    modifier.material_params[3].to_bits(),
                ];
                queue.write_buffer(&out.modifier_uniform, 0, unsafe {
                    std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), 48)
                });
                if out.modifier_group.is_none() {
                    let inputs = [
                        &out.effective.vertex_buffer,
                        &out.history,
                        &out.previous,
                        &out.motion_uniform,
                        &out.modifier_uniform,
                        &out.normal_history,
                        &out.tangent_history,
                    ];
                    out.modifier_group = Some(
                        device.create_bind_group(&BindGroupDescriptor {
                            label: Some("deformable post-modifier GPU stream"),
                            layout: &modifier_layout,
                            entries: &inputs
                                .iter()
                                .enumerate()
                                .map(|(i, buffer)| BindGroupEntry {
                                    binding: i as u32,
                                    resource: buffer.as_entire_binding(),
                                })
                                .collect::<Vec<_>>(),
                        }),
                    );
                }
                // Cache external bindings until the authored module or resource
                // registrations change. Reuploading the texture explicitly
                // invalidates this group via set_vertex_resources().
                if let Some(layout) = resource_layout {
                    if out.modifier_extra_group.is_none() {
                        let composed = crate::deformable_modifier::PostModifierRuntime::composed(
                            modifier.source,
                        )?;
                        let entries: Vec<_> = composed
                            .extra_resources
                            .iter()
                            .map(|extra| {
                                let resource = resources
                                    .iter()
                                    .find(|binding| {
                                        binding.group == extra.original_group
                                            && binding.binding == extra.original_binding
                                    })
                                    .expect("prevalidated modifier resources");
                                BindGroupEntry {
                                    binding: extra.compute_binding,
                                    resource: resource.resource.as_binding(),
                                }
                            })
                            .collect();
                        out.modifier_extra_group =
                            Some(device.create_bind_group(&BindGroupDescriptor {
                                label: Some("deformable user WGSL resources"),
                                layout,
                                entries: &entries,
                            }));
                    }
                }
                let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                    label: Some("post-solver vertex composition before raster/RT"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(
                    0,
                    out.modifier_group.as_ref().expect("cached modifier group"),
                    &[],
                );
                if let Some(group) = out.modifier_extra_group.as_ref() {
                    pass.set_bind_group(1, group, &[]);
                }
                let groups = stream.vertices.div_ceil(64);
                let x = groups.min(device.limits().max_compute_workgroups_per_dimension);
                pass.dispatch_workgroups(x, groups.div_ceil(x), 1);
            }
            out.modifier_validated = modifier_key.is_some();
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
    draw_motion_impl(ctx, guide);
}

/// Back-to-front compositing of transparent velocity, not last-writer-wins.
/// The accumulation target stores premultiplied velocity and union alpha:
/// C = v_front * a_front + C_behind * (1-a_front)
/// A = a_front + A_behind * (1-a_front).
/// A final fullscreen pass composites C over the opaque velocity.
pub fn draw_transparent_motion(ctx: &mut FrameContext) {
    if !ctx.snapshot.glass_enabled || !ctx.resources.deformable_gpu.is_active() {
        return;
    }
    // Sort all *sections* across all deformable meshes. The draw order has
    // to be back-to-front for alpha-over blending, regardless of HashMap order.
    let mut draws = Vec::new();
    for (&mesh_id, geometry) in &ctx.resources.deformable_gpu.raster {
        let Some(&owner) = ctx.resources.deformable_gpu.owners.get(&mesh_id) else {
            continue;
        };
        let asset = ctx.snapshot.meshes.asset(mesh_id);
        for inst in ctx.snapshot.instances.iter().filter(|inst| {
            inst.mesh == mesh_id
                && inst.object_id == owner
                && inst.material.base_pass
                && inst.transparent
        }) {
            let range = if inst.sectioned {
                geometry
                    .surface_ranges
                    .as_ref()
                    .and_then(|ranges| ranges.get(inst.section as usize).copied())
                    .or_else(|| asset.lod_surface_range(0, inst.section as usize))
            } else {
                Some((0, geometry.effective.lod0_index_count()))
            };
            let Some((first, count)) = range else {
                continue;
            };
            if count == 0 {
                continue;
            }
            let center = inst.model.transform_point3(glam::Vec3::ZERO);
            let depth = ctx.snapshot.camera.view.transform_point3(center).z;
            draws.push((depth, mesh_id.0, inst.section, geometry, first, count));
        }
    }
    if draws.is_empty() {
        return;
    }
    // Right-handed view: more-negative z is further from camera.
    draws.sort_unstable_by(|a, b| {
        a.0.total_cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    let target = &ctx.resources.rt.transparent_motion;
    {
        let mut pass = ctx.encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("transparent alpha-weighted velocity accumulation"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &target.view,
                resolve_target: None,
                depth_slice: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::TRANSPARENT),
                    store: StoreOp::Store,
                },
            })],
            // Compare against *opaque* depth. Merged glass depth is nearest
            // only and would incorrectly reject every rear transparent layer.
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &ctx.resources.rt.depth,
                depth_ops: None,
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&ctx.resources.deformable_gpu.transparent_motion_pipeline);
        for (_, _, _, geo, first, count) in draws {
            pass.set_bind_group(0, &geo.motion_group, &[]);
            pass.set_vertex_buffer(0, geo.effective.vertex_buffer.slice(..));
            pass.set_vertex_buffer(1, geo.previous.slice(..));
            pass.set_index_buffer(geo.effective.index_buffer.slice(..), IndexFormat::Uint32);
            pass.draw_indexed(first..first + count, 0, 0..1);
        }
    }
    {
        let mut pass = ctx.encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("transparent alpha-weighted velocity resolve"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &ctx.resources.rt.velocity,
                resolve_target: None,
                depth_slice: None,
                ops: Operations {
                    load: LoadOp::Load,
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&target.resolve_pipeline);
        pass.set_bind_group(0, &target.group, &[]);
        pass.draw(0..3, 0..1);
    }
    ctx.note_pass("transparent velocity alpha-weighted resolve");
}

fn draw_motion_impl(ctx: &mut FrameContext, guide: Option<usize>) {
    if !ctx.resources.deformable_gpu.is_active() {
        return;
    }
    let timestamp = ctx.gpu_stamp("deformable per-vertex motion");
    let dither = guide.and_then(|layer| {
        ctx.resources
            .rt
            .dither_camera
            .as_ref()
            .map(|camera| camera.replay(ctx.frame_index, layer))
    });
    let target = dither
        .as_ref()
        .map_or(&ctx.resources.rt.velocity, |frame| frame.colors[4]);
    let depth = dither
        .as_ref()
        .map_or(&ctx.resources.rt.depth, |frame| frame.depth);
    let mut pass = ctx.encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("deformable motion vectors"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            depth_slice: None,
            ops: Operations {
                load: LoadOp::Load,
                store: StoreOp::Store,
            },
        })],
        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
            view: depth,
            depth_ops: None,
            stencil_ops: None,
        }),
        timestamp_writes: timestamp,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(&ctx.resources.deformable_gpu.motion_pipeline);
    // Deterministic opaque overlay order.
    let mut geometries: Vec<_> = ctx.resources.deformable_gpu.raster.iter().collect();
    geometries.sort_unstable_by_key(|(id, _)| id.0);
    for (&mesh_id, geometry) in geometries {
        let Some(&owner) = ctx.resources.deformable_gpu.owners.get(&mesh_id) else {
            continue;
        };
        let asset = ctx.snapshot.meshes.asset(mesh_id);
        pass.set_bind_group(0, &geometry.motion_group, &[]);
        pass.set_vertex_buffer(0, geometry.effective.vertex_buffer.slice(..));
        pass.set_vertex_buffer(1, geometry.previous.slice(..));
        pass.set_index_buffer(
            geometry.effective.index_buffer.slice(..),
            IndexFormat::Uint32,
        );
        for inst in ctx.snapshot.instances.iter().filter(|instance| {
            instance.mesh == mesh_id
                && instance.object_id == owner
                && instance.material.base_pass
                && !instance.transparent
        }) {
            let range = if inst.sectioned {
                geometry
                    .surface_ranges
                    .as_ref()
                    .and_then(|ranges| ranges.get(inst.section as usize).copied())
                    .or_else(|| asset.lod_surface_range(0, inst.section as usize))
            } else {
                Some((0, geometry.effective.lod0_index_count()))
            };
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
    let marker = module
        .functions
        .iter()
        .find(|(_, function)| function.name.as_deref() == Some("graphon_deform_final_local"))
        .map(|(_, function)| function);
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
        DeformationDomain::PreSkin => {
            Err("GPU position stream is not final; double deformation prevented")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deformable_shaders_validate() {
        for (name, source) in [
            ("vertex bake", COMPUTE_SHADER),
            ("motion", MOTION_SHADER),
            ("transparent motion resolve", TRANSPARENT_MOTION_RESOLVE),
        ] {
            let module = naga::front::wgsl::parse_str(source)
                .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }
    /// Motion overlay uses CompareFunction::Equal against the depth written
    /// by the material's geometry pass; every matching VS clip output must
    /// retain the WGSL invariant contract to prevent cross-pass depth drift.
    #[test]
    fn exact_depth_motion_pipeline_has_invariant_clip_position() {
        for (name, source) in [
            ("deformable motion", MOTION_SHADER),
            (
                "deferred GBuffer",
                include_str!("../../../shaders/mesh.wgsl"),
            ),
            (
                "forward opaque",
                include_str!("../../../shaders/mesh_forward.wgsl"),
            ),
            (
                "forward fill",
                include_str!("../../../shaders/mesh_forward_fill.wgsl"),
            ),
        ] {
            assert!(
                source.contains("@invariant @builtin(position)"),
                "{name} must mark the vertex clip position invariant"
            );
        }
    }

    #[test]
    fn topology_rebuild_reset_survives_gpu_bake_for_shader_graph() {
        // After encode(), raster.topology_generation is already current.
        // The frame-local reset must remain asserted while instance uniforms
        // for GBuffer, depth, shadow and Forward are being generated.
        assert_eq!(
            composition_history_state(8, false, Some(8), Some(true)),
            (8, true)
        );
        assert_eq!(
            composition_history_state(8, false, Some(8), Some(false)),
            (8, false)
        );
        assert_eq!(
            composition_history_state(9, false, Some(8), None),
            (9, true)
        );
        assert_eq!(composition_history_state(9, false, None, None), (9, true));
        assert_eq!(
            composition_history_state(9, true, Some(9), Some(false)),
            (9, true)
        );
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

    #[test]
    #[ignore = "requires GPU"]
    fn transparent_motion_pipeline_compiles_on_gpu() {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter =
            block_on_test(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .expect("GPU adapter");
        let (device, _) = block_on_test(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: wgpu::Features::empty(),
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .expect("GPU device");
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let _bridge = DeformableGpuBridge::new(&device);
        let _weighted = TransparentMotionTarget::new(&device, (32, 32));
        assert!(
            block_on_test(scope.pop()).is_none(),
            "motion and weighted resolve pipelines validation"
        );
    }

    #[test]
    #[ignore = "requires GPU"]
    fn transparent_weighted_motion_two_layers_gpu() {
        let instance = Instance::new(InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = block_on_test(instance.request_adapter(&RequestAdapterOptions::default()))
            .expect("GPU adapter");
        let (device, queue) = block_on_test(adapter.request_device(&DeviceDescriptor {
            required_features: Features::empty(),
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .expect("GPU device");
        let weighted = TransparentMotionTarget::new(&device, (1, 1));
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("two layers opposite velocity test"),
            source: ShaderSource::Wgsl(
                r#"
struct Out {
    @builtin(position) clip: vec4f,
    @location(0) @interpolate(flat) layer: u32,
}
@vertex fn vs_main(@builtin(vertex_index) vi: u32,
                   @builtin(instance_index) instance: u32) -> Out {
    let uv = vec2f(f32((vi << 1u) & 2u), f32(vi & 2u));
    return Out(vec4f(uv * 2.0 - 1.0, 0.0, 1.0), instance);
}
@fragment fn fs_main(input: Out) -> @location(0) vec4f {
    // Back layer moves up; front layer moves right; alpha=0.5 each.
    return select(vec4f(0.0, 1.0, 0.0, 0.5),
                  vec4f(1.0, 0.0, 0.0, 0.5), input.layer == 1u);
}
"#
                .into(),
            ),
        });
        let layer_pipe = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("two-layer motion accumulation"),
            layout: None,
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format: TextureFormat::Rgba16Float,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let velocity = device.create_texture(&TextureDescriptor {
            label: Some("resolved velocity test"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: crate::passes::gbuffer::VELOCITY_FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = velocity.create_view(&TextureViewDescriptor::default());
        let readback = device.create_buffer(&BufferDescriptor {
            label: Some("two-layer RG16F readback"),
            size: 256,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("two-layer velocity test encoder"),
        });
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("two-layer weighted accumulation"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &weighted.view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&layer_pipe);
            pass.draw(0..3, 0..2);
        }
        // Opaque motion contributes only in the remaining uncovered fraction.
        {
            let _pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("opaque velocity base"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color {
                            r: 0.25,
                            g: 0.0,
                            b: 0.0,
                            a: 1.0,
                        }),
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("two-layer resolved velocity"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: Operations {
                        load: LoadOp::Load,
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&weighted.resolve_pipeline);
            pass.set_bind_group(0, &weighted.group, &[]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            TexelCopyTextureInfo {
                texture: &velocity,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            TexelCopyBufferInfo {
                buffer: &readback,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(1),
                },
            },
            Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(MapMode::Read, move |result| {
            tx.send(result).unwrap();
        });
        device.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let data = slice.get_mapped_range().unwrap();
        let vx = u16::from_le_bytes(data[0..2].try_into().unwrap());
        let vy = u16::from_le_bytes(data[2..4].try_into().unwrap());
        // (front * .5 + back * .5 * .5) + opaque * (1-.75):
        // (0.5 + 0.25*0.25, 0.25) = (0.5625, 0.25).
        assert_eq!(
            (vx, vy),
            (0x3880, 0x3400),
            "RG16F motion must contain both layers and underlying opaque motion"
        );
        drop(data);
        readback.unmap();
    }

    #[test]
    fn raw_final_local_contract_requires_explicit_true() {
        let source = crate::shader_code::STARTER_SURFACE;
        assert!(validate_raw_final_local_contract(source).is_err());
        let approved =
            format!("{source}\nfn graphon_deform_final_local() -> bool {{ return true; }}\n");
        assert!(validate_raw_final_local_contract(&approved).is_ok());
        let denied =
            format!("{source}\nfn graphon_deform_final_local() -> bool {{ return false; }}\n");
        assert!(validate_raw_final_local_contract(&denied).is_err());
    }

    #[test]
    fn canonical_gpu_vertex_stride_matches_raster_layout() {
        assert_eq!(VERTEX_STRIDE, crate::mesh::vertex_layout().array_stride);
        assert_eq!(POSITION_STRIDE, 4 * std::mem::size_of::<f32>() as u64);
        assert!(COMPUTE_SHADER.contains("previous_vertices[v]"));
    }
}
