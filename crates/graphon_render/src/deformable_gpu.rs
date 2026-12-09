//! GPU-resident deformable geometry bridge.
//!
//! The solver publishes FINAL local-space vec4 positions/previous positions,
//! normals and tangents. A compute dispatch writes only a per-instance 64-byte
//! raster vertex stream (no GPU->CPU readback); index/topology buffers remain
//! shared with the source mesh. All raster passes use FrameResources::mesh()
//! and therefore see the same effective vertices.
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
#[derive(Clone, Debug)]
pub struct GpuDeformableStream {
    pub object_id: u64,
    pub mesh: MeshId,
    pub current: Buffer,
    pub previous: Buffer,
    pub normals: Buffer,
    pub tangents: Buffer,
    pub vertices: u32,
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
        if self.vertices == 0 || asset.cpu.vertices.len() != self.vertices as usize {
            return Err("deformable vertex count differs from source MeshId".into());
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
    vertices: u32,
    base_generation: u64,
    topology_generation: u64,
}

pub struct DeformableGpuBridge {
    layout: BindGroupLayout,
    pipeline: ComputePipeline,
    motion_pipeline: RenderPipeline,
    motion_layout: BindGroupLayout,
    published: HashMap<u64, GpuDeformableStream>,
    raster: HashMap<MeshId, RasterGeometry>,
    /// Current object ID of each isolated MeshId; used by motion rendering.
    owners: HashMap<MeshId, u64>,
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
        let mut entries = Vec::with_capacity(8);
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
                buffers: &[crate::mesh::vertex_layout(), VertexBufferLayout {
                    array_stride: POSITION_STRIDE,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &[VertexAttribute {
                        shader_location: 7, offset: 0,
                        format: VertexFormat::Float32x4,
                    }],
                }],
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
                depth_write_enabled: false,
                depth_compare: CompareFunction::Equal,
                stencil: Default::default(), bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None, cache: None,
        });
        Self { layout, pipeline, motion_pipeline, motion_layout,
            published: HashMap::new(), raster: HashMap::new(),
            owners: HashMap::new() }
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
            }
        }
        Ok(())
    }

    pub fn remove(&mut self, object_id: u64) {
        if let Some(old) = self.published.remove(&object_id) {
            self.raster.remove(&old.mesh);
            self.owners.remove(&old.mesh);
        }
    }

    pub fn clear(&mut self) {
        self.published.clear();
        self.raster.clear();
        self.owners.clear();
    }

    /// Physical output does not overwrite static source mesh storage.
    /// Raster draws use the separate vertex stream with shared index/edge
    /// buffers, so Global Mesh Atlas interning stays valid.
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
        self.raster.keys().copied()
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
    pub fn has_published(&self) -> bool { !self.published.is_empty() }
    pub fn is_registered(&self, mesh: MeshId) -> bool {
        self.published.values().any(|entry| entry.mesh == mesh)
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
            // A raw vertex program has no final-local-space bypass contract.
            if snapshot.instances.iter().filter(|x| x.mesh == stream.mesh).any(|x| {
                snapshot.surface_graphs.iter().any(|g| g.uid == x.material.shader && g.code.is_some())
            }) {
                return Err(format!("mesh {}: raw vertex/surface program cannot consume a final deformation stream", stream.mesh.0));
            }
            if !static_meshes.contains_key(&stream.mesh) {
                return Err(format!("mesh {} not uploaded before deformable bake", stream.mesh.0));
            }
        }
        for stream in self.published.values() {
            live.insert(stream.mesh);
            let source = &static_meshes[&stream.mesh];
            let asset = snapshot.meshes.asset(stream.mesh);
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
                let motion_uniform = device.create_buffer(&BufferDescriptor {
                    label: Some("deformable motion matrices"), size: 256,
                    usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let motion_group = device.create_bind_group(&BindGroupDescriptor {
                    label: Some("deformable motion matrices group"),
                    layout: &self.motion_layout,
                    entries: &[BindGroupEntry {
                        binding: 0, resource: motion_uniform.as_entire_binding(),
                    }],
                });
                self.raster.insert(stream.mesh, RasterGeometry {
                    effective: Arc::new(GpuMesh {
                        vertex_buffer, index_buffer: source.index_buffer.clone(),
                        index_count: source.index_count,
                        edge_buffer: source.edge_buffer.clone(),
                        // Final positions already include skinning; don't apply
                        // the joint palette again in the raster vertex shader.
                        skin_buffer: None,
                        lod_ranges: source.lod_ranges.clone(),
                    }),
                    previous, history, last_model: Mat4::IDENTITY, cfg, motion_uniform, motion_group,
                    vertices: stream.vertices,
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
            let reset = reset_temporal || stream.reset_history || rebuild;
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
                &out.previous, &out.cfg,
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
            self.owners.insert(stream.mesh, stream.object_id);
            processed += 1;
        }
        self.raster.retain(|id, _| live.contains(id));
        self.owners.retain(|id, _| live.contains(id));
        Ok(processed)
    }
}

/// Rasterize the exact current/previous per-vertex motion on top of the
/// regular GBuffer velocity channel. Depth equality ensures that hidden
/// vertices cannot replace visible geometry's velocity.
pub fn draw_motion(ctx: &mut FrameContext, guide: Option<usize>) {
    if !ctx.resources.deformable_gpu.is_active() { return; }
    let timestamp = ctx.gpu_stamp("deformable per-vertex motion");
    let dither = guide.and_then(|layer| {
        ctx.resources.rt.dither_camera.as_ref()
            .map(|camera| camera.replay(ctx.frame_index, layer))
    });
    let target = dither.as_ref().map_or(&ctx.resources.rt.velocity, |frame| frame.colors[4]);
    let depth = dither.as_ref().map_or(&ctx.resources.rt.depth, |frame| frame.depth);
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
    pass.set_pipeline(&ctx.resources.deformable_gpu.motion_pipeline);
    for (&mesh_id, geometry) in &ctx.resources.deformable_gpu.raster {
        let Some(&owner) = ctx.resources.deformable_gpu.owners.get(&mesh_id) else { continue; };
        let asset = ctx.snapshot.meshes.asset(mesh_id);
        pass.set_bind_group(0, &geometry.motion_group, &[]);
        pass.set_vertex_buffer(0, geometry.effective.vertex_buffer.slice(..));
        pass.set_vertex_buffer(1, geometry.previous.slice(..));
        pass.set_index_buffer(geometry.effective.index_buffer.slice(..), IndexFormat::Uint32);
        for inst in ctx.snapshot.instances.iter().filter(|instance| {
            instance.mesh == mesh_id && instance.object_id == owner
                && instance.material.base_pass && !instance.transparent
        }) {
            let range = if inst.sectioned {
                asset.lod_surface_range(0, inst.section as usize)
            } else { Some((0, geometry.effective.lod0_index_count())) };
            if let Some((first, count)) = range {
                pass.draw_indexed(first..first + count, 0, 0..1);
            }
        }
    }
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
    fn final_stream_composition_contract() {
        assert!(validate_deformation_domain(DeformationDomain::FinalLocal).is_ok());
        assert!(validate_deformation_domain(DeformationDomain::PreSkin).is_err());
    }
    #[test]
    fn canonical_gpu_vertex_stride_matches_raster_layout() {
        assert_eq!(VERTEX_STRIDE, crate::mesh::vertex_layout().array_stride);
        assert_eq!(POSITION_STRIDE, 4 * std::mem::size_of::<f32>() as u64);
        assert!(COMPUTE_SHADER.contains("previous_vertices[v]"));
    }
}
