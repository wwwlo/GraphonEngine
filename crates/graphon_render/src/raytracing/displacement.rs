//! Compile the raster Shader Graph VertexOutput into a GPU arena writer.
//! No separate bytecode evaluator or approximation of vertex math.
use super::{material_graph, BlasKey, RaySceneCache};
use crate::{
    resources::FrameResources,
    shader_graph::{self, SgKind, ShaderGraph},
    snapshot::{FrameFnSource, RenderSnapshot, SgFrameGraph},
};
use graphon_runtime_config::Key as RuntimeKey;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use wgpu::util::DeviceExt;

type PipelineKey = (u64, u64, u64, u64);
#[derive(Clone, Copy)]
pub(super) struct ActiveVertex {
    key: PipelineKey,
    graph: usize,
    pub lod: usize,
    pub generation: u64,
}

struct Pipeline {
    pipeline: wgpu::ComputePipeline,
    bindings: Vec<(u32, u32, String)>,
    rebuild_flags: u32,
}

#[derive(Default)]
pub(super) struct VertexDisplacement {
    pipelines: HashMap<PipelineKey, Result<Pipeline, String>>,
    pub active: HashMap<usize, ActiveVertex>,
    pub unsupported_instances: u32,
    reconstruction: Option<Result<FrameRebuild, String>>,
}

fn requires_rt_vertex_evaluation(graph: &ShaderGraph, code: Option<&str>) -> bool {
    graph.has_vertex_deformation() || code.is_some_and(|source| source.contains("@vertex"))
}

fn source(graph: &SgFrameGraph, snapshot: &RenderSnapshot) -> Result<String, String> {
    if graph.code.is_some() {
        return Err("raw vertex WGSL has no shared deformation contract".into());
    }
    let raster_template = match graph.graph.kind {
        SgKind::Surface => shader_graph::MESH_WGSL,
        SgKind::Glass => include_str!("../../../../shaders/glass.wgsl"),
        _ => return Err("RT VertexOutput requires a generated Surface or Glass graph".into()),
    };
    let wgsl = shader_graph::vertex_compute_source(
        raster_template,
        include_str!("../../../../shaders/triangle_vertex_displacement.wgsl"),
        &graph.graph,
        &graph.statics,
        &FrameFnSource(&snapshot.fn_graphs),
        &snapshot.custom_params.layout,
    )
    .map_err(|e| format!("{e:?}"))?;
    crate::resources::try_resolve_imports(&wgsl)
}

fn supported_binding(name: &str) -> bool {
    matches!(
        name,
        "frame"
            | "instances"
            | "sg_params"
            | "sg_surface_params"
            | "sg_material_params"
            | "material_tex"
            | "material_data_tex"
            | "material_sampler"
            | "material_sampler_clamp"
            | "point_lights"
            | "rt_vertex_arena"
            | "rt_vertex_job"
    ) || name.starts_with("graphon_native_color_")
        || name.starts_with("graphon_native_data_")
        || preset_sampler_index(name).is_some()
}

fn preset_sampler_index(name: &str) -> Option<usize> {
    shader_graph::SG_PRESETS
        .iter()
        .position(|preset| preset.name == name)
}

/// The exact compute entry-point resource usage determines invalidation.
/// Anything beyond immutable source vertices, the graph page and the packed
/// object record remains conservatively volatile until its resource version
/// is available (frame, textures, custom storage and samplers).
fn needs_frame_refresh(bindings: &[(u32, u32, String)]) -> bool {
    bindings.iter().any(|(_, _, name)| {
        !matches!(
            name.as_str(),
            "instances" | "sg_params" | "rt_vertex_arena" | "rt_vertex_job"
        )
    })
}

fn vertex_generation(key: PipelineKey, params: &[f32], record: &[f32], epoch: Option<u64>) -> u64 {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut hash);
    frame_rebuild_enabled().hash(&mut hash);
    epoch.hash(&mut hash);
    for value in params.iter().chain(record) {
        value.to_bits().hash(&mut hash);
    }
    hash.finish()
}

fn frame_rebuild_enabled() -> bool {
    super::shared_deformation_enabled() && RuntimeKey::DeformRebuild.enabled()
}

/// Explicit normal/tangent outputs (including default overrides) take
/// precedence over automatic geometric reconstruction.
fn frame_rebuild_flags(graph: &ShaderGraph) -> u32 {
    let Ok(flat) = shader_graph::prepare_graph(graph) else {
        return 0;
    };
    let Some(node) = flat
        .nodes
        .iter()
        .find(|n| matches!(n.kind, shader_graph::SgNodeKind::VertexOutput))
    else {
        return 0;
    };
    let ports = node.kind.inputs();
    let authored = |port: usize| {
        flat.edges
            .iter()
            .any(|e| e.to_node == node.id && e.to_port == port as u32)
            || ports
                .get(port)
                .is_some_and(|p| node.defaults.contains_key(&p.name))
    };
    if !authored(0) {
        return 0;
    }
    u32::from(!authored(1)) | (u32::from(!authored(2)) << 1)
}

/// Compact CSR adjacency. Each incident triangle contributes the two
/// cyclically ordered neighboring vertex indices. Source UVs are stored
/// separately so compute never reads a normal slot another lane writes.
fn adjacency_words(mesh: &crate::mesh::CpuMesh) -> Option<Vec<u32>> {
    let n = mesh.vertices.len();
    let edges = mesh.indices.len();
    if n == 0 || edges % 3 != 0 || edges > u32::MAX as usize {
        return None;
    }
    let mut offsets = vec![0u32; n + 1];
    for &index in &mesh.indices {
        let count = offsets.get_mut(index as usize + 1)?;
        *count = count.checked_add(1)?;
    }
    for i in 1..=n {
        offsets[i] = offsets[i].checked_add(offsets[i - 1])?;
    }
    let pair_base = n + 1;
    let uv_base = pair_base.checked_add(edges.checked_mul(2)?)?;
    let size = uv_base.checked_add(n.checked_mul(2)?)?;
    if size > u32::MAX as usize {
        return None;
    }
    let mut words = vec![0u32; size];
    words[..pair_base].copy_from_slice(&offsets);
    let mut cursor = offsets;
    for tri in mesh.indices.chunks_exact(3) {
        for i in 0..3 {
            let v = tri[i] as usize;
            let at = pair_base + cursor[v] as usize * 2;
            words[at] = tri[(i + 1) % 3];
            words[at + 1] = tri[(i + 2) % 3];
            cursor[v] += 1;
        }
    }
    for (i, vertex) in mesh.vertices.iter().enumerate() {
        words[uv_base + 2 * i] = vertex[6].to_bits();
        words[uv_base + 2 * i + 1] = vertex[7].to_bits();
    }
    Some(words)
}

struct FrameRebuild {
    pipeline: wgpu::ComputePipeline,
    adjacency: HashMap<(crate::mesh::MeshId, usize, u64), wgpu::Buffer>,
}

impl FrameRebuild {
    fn new(device: &wgpu::Device) -> Result<Self, String> {
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("RT displaced normal/tangent reconstruction"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../../../shaders/triangle_rebuild_frame.wgsl").into(),
            ),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("RT displaced normal/tangent reconstruction"),
            layout: None,
            module: &module,
            entry_point: Some("cs_rebuild_frame"),
            compilation_options: Default::default(),
            cache: None,
        });
        if let Some(error) = crate::resources::captured_validation_error(device, guard) {
            return Err(error);
        }
        Ok(Self {
            pipeline,
            adjacency: HashMap::new(),
        })
    }

    fn encode(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arena: &wgpu::Buffer,
        key: (crate::mesh::MeshId, usize, u64),
        mesh: &crate::mesh::CpuMesh,
        job: [u32; 4],
    ) {
        let count = job[2];
        if count == 0 || mesh.vertices.len() != count as usize {
            return;
        }
        if !self.adjacency.contains_key(&key) {
            let bytes = (3u64 * count as u64 + 1 + 2 * mesh.indices.len() as u64) * 4;
            let limits = device.limits();
            if bytes > limits.max_buffer_size
                || bytes > u64::from(limits.max_storage_buffer_binding_size)
            {
                log::warn!("RT frame reconstruction adjacency exceeds device limits");
                return;
            }
            let Some(words) = adjacency_words(mesh) else {
                return;
            };
            let data: Vec<u8> = words.iter().flat_map(|x| x.to_ne_bytes()).collect();
            let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("RT vertex adjacency and UVs"),
                contents: &data,
                usage: wgpu::BufferUsages::STORAGE,
            });
            self.adjacency
                .retain(|(mesh, lod, _), _| *mesh != key.0 || *lod != key.1);
            self.adjacency.insert(key, buffer);
        }
        let bytes: Vec<u8> = job.iter().flat_map(|x| x.to_ne_bytes()).collect();
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("RT frame reconstruction job"),
            contents: &bytes,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("RT frame reconstruction resources"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: arena.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.adjacency[&key].as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: uniform.as_entire_binding(),
                },
            ],
        });
        let groups = count.div_ceil(64);
        let x = groups.min(device.limits().max_compute_workgroups_per_dimension);
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(x, groups.div_ceil(x), 1);
    }
}

impl Pipeline {
    fn new(
        device: &wgpu::Device,
        graph: &SgFrameGraph,
        snapshot: &RenderSnapshot,
    ) -> Result<Self, String> {
        let wgsl = crate::resources::ray_material_source(device, source(graph, snapshot)?);
        let parsed = naga::front::wgsl::parse_str(&wgsl).map_err(|e| e.emit_to_string(&wgsl))?;
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&parsed)
        .map_err(|e| format!("{e:?}"))?;
        let entry = parsed
            .entry_points
            .iter()
            .position(|e| e.name == "cs_rt_vertex")
            .ok_or("missing RT vertex entry")?;
        let used = info.get_entry_point(entry);
        let mut bindings = Vec::new();
        for (handle, global) in parsed.global_variables.iter() {
            if used[handle].is_empty() {
                continue;
            }
            let Some(binding) = global.binding.as_ref() else {
                continue;
            };
            let name = global.name.as_deref().unwrap_or("");
            if !supported_binding(name) {
                return Err(format!("RT VertexOutput cannot bind {name}"));
            }
            bindings.push((binding.group, binding.binding, name.to_owned()));
        }
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Shader Graph RT VertexOutput"),
            source: wgpu::ShaderSource::Wgsl(wgsl.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Shader Graph RT VertexOutput"),
            layout: None,
            module: &module,
            entry_point: Some("cs_rt_vertex"),
            compilation_options: Default::default(),
            cache: None,
        });
        if let Some(error) = crate::resources::captured_validation_error(device, guard) {
            return Err(error);
        }
        Ok(Self {
            pipeline,
            bindings,
            rebuild_flags: frame_rebuild_flags(&graph.graph),
        })
    }

    fn encode(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        resources: &FrameResources,
        arena: &wgpu::Buffer,
        job: [u32; 4],
        graph: &SgFrameGraph,
    ) {
        let uniform = |label, bytes: &[u8]| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytes,
                usage: wgpu::BufferUsages::UNIFORM,
            })
        };
        let job_bytes: Vec<_> = job.iter().flat_map(|x| x.to_ne_bytes()).collect();
        let params_bytes: Vec<_> = graph
            .params_page
            .iter()
            .flat_map(|x| x.to_ne_bytes())
            .collect();
        let job_buffer = uniform("RT vertex job", &job_bytes);
        let params = uniform("RT vertex graph params", &params_bytes);
        let max_group = self.bindings.iter().map(|b| b.0).max().unwrap_or(0);
        let physical = resources.gpu_texture_descriptors.material_bindings(8);
        let mut groups = Vec::new();
        for group in 0..=max_group {
            let entries: Vec<_> = self
                .bindings
                .iter()
                .filter(|b| b.0 == group)
                .map(|(_, binding, name)| {
                    let resource = match name.as_str() {
                        "frame" => resources.frame_buffer.as_entire_binding(),
                        "instances" => resources.instances_buffer().as_entire_binding(),
                        "sg_params" => params.as_entire_binding(),
                        "sg_surface_params" => {
                            resources.sg_surface_params_buffer.as_entire_binding()
                        }
                        "sg_material_params" => {
                            resources.sg_material_params_buffer.as_entire_binding()
                        }
                        name if name.starts_with("graphon_native_") => physical
                            .iter()
                            .find(|e| e.binding == *binding)
                            .expect("reflected material pool")
                            .resource
                            .clone(),
                        "material_tex" => wgpu::BindingResource::TextureView(
                            resources
                                .gpu_texture_descriptors
                                .pool_view(crate::resources::TextureRole::Color),
                        ),
                        "material_data_tex" => wgpu::BindingResource::TextureView(
                            resources
                                .gpu_texture_descriptors
                                .pool_view(crate::resources::TextureRole::Data),
                        ),
                        "material_sampler" => {
                            wgpu::BindingResource::Sampler(&resources.material_sampler)
                        }
                        "material_sampler_clamp" => {
                            wgpu::BindingResource::Sampler(&resources.material_sampler_clamp)
                        }
                        "point_lights" => {
                            crate::resources::point_lights_binding(&resources.lights_buffer)
                        }
                        "rt_vertex_arena" => arena.as_entire_binding(),
                        "rt_vertex_job" => job_buffer.as_entire_binding(),
                        name => wgpu::BindingResource::Sampler(
                            &resources.sg_preset_samplers
                                [preset_sampler_index(name).expect("checked preset sampler")],
                        ),
                    };
                    wgpu::BindGroupEntry {
                        binding: *binding,
                        resource,
                    }
                })
                .collect();
            groups.push(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("RT vertex resources"),
                layout: &self.pipeline.get_bind_group_layout(group),
                entries: &entries,
            }));
        }
        let count = job[2].div_ceil(64);
        let x = count.min(device.limits().max_compute_workgroups_per_dimension);
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&self.pipeline);
        for (index, group) in groups.iter().enumerate() {
            pass.set_bind_group(index as u32, group, &[]);
        }
        pass.dispatch_workgroups(x, count.div_ceil(x), 1);
    }
}

impl VertexDisplacement {
    /// Preflight individual vertex programs. Unsupported objects retain source
    /// triangles; they must never invalidate unrelated acceleration structures.
    pub fn configure(
        &mut self,
        device: &wgpu::Device,
        snapshot: &RenderSnapshot,
        lods: &[(u8, bool)],
        instance_records: &[f32],
        epoch: u64,
        enabled: bool,
    ) {
        self.active.clear();
        self.unsupported_instances = 0;
        if !enabled {
            self.pipelines.clear();
            self.reconstruction = None;
            return;
        }
        let graphs: HashMap<_, _> = snapshot
            .surface_graphs
            .iter()
            .enumerate()
            .filter(|(_, g)| requires_rt_vertex_evaluation(&g.graph, g.code.as_deref()))
            .map(|(i, g)| (material_graph::graph_variant(g), i))
            .collect();
        let mut used = HashSet::new();
        let stride = crate::resources::INSTANCE_RECORD_SIZE as usize / 4;
        for (i, inst) in snapshot.instances.iter().enumerate() {
            if !inst.material.base_pass {
                continue;
            }
            let Some(&graph_index) = graphs.get(&material_graph::variant(&inst.material)) else {
                continue;
            };
            let graph = &snapshot.surface_graphs[graph_index];
            // Glass currently has no skinned/morphed raster vertex entry.
            if graph.graph.kind == SgKind::Glass
                && (snapshot
                    .meshes
                    .try_asset(inst.mesh)
                    .is_some_and(|asset| super::active_skin(asset, inst, snapshot).is_some())
                    || inst.morph_weights.iter().any(|&w| w != 0.0))
            {
                self.unsupported_instances += 1;
                continue;
            }
            let key = (
                graph.uid,
                graph.identity_hash,
                ShaderGraph::static_hash_of(&graph.statics),
                snapshot.custom_params.layout.layout_hash(),
            );
            used.insert(key);
            let result = self.pipelines.entry(key).or_insert_with(|| {
                let result = Pipeline::new(device, graph, snapshot);
                if let Err(error) = &result {
                    log::warn!(
                        "RT VertexOutput {}: {error}; using source triangles for affected instances only",
                        graph.uid
                    );
                }
                result
            });
            let Ok(pipeline) = result else {
                self.unsupported_instances += 1;
                continue;
            };
            let Some(record) = instance_records.get(i * stride..(i + 1) * stride) else {
                self.unsupported_instances += 1;
                continue;
            };
            let generation = vertex_generation(
                key,
                &graph.params_page,
                record,
                needs_frame_refresh(&pipeline.bindings).then_some(epoch),
            );
            let lod = lods.get(i).map_or(0, |v| v.0 as usize);
            self.active.insert(
                i,
                ActiveVertex {
                    key,
                    graph: graph_index,
                    lod,
                    generation,
                },
            );
        }
        self.pipelines.retain(|key, _| used.contains(key));
        if let Some(Ok(rebuild)) = self.reconstruction.as_mut() {
            rebuild.adjacency.retain(|(mesh, lod, generation), _| {
                snapshot.meshes.try_asset(*mesh).is_some_and(|asset| {
                    asset.generation == *generation && asset.lod_cpu(*lod).is_some()
                })
            });
        }
    }
}

/// GPU-only history of the last submitted live deformation, indexed by
/// the stable BLAS identity. Retain the source asset generation to reject
/// vertex correspondence changes even if the vertex count stays constant.
#[derive(Clone, Copy)]
struct HistoryEntry {
    offset: u64,
    bytes: u64,
    asset_generation: u64,
}

#[derive(Default)]
pub(super) struct SharedVertexHistory {
    buffer: Option<wgpu::Buffer>,
    entries: HashMap<BlasKey, HistoryEntry>,
    header: Option<(u64, [f32; 4])>,
}

pub(crate) struct SharedHistoryPlan {
    old: Option<wgpu::Buffer>,
    next: wgpu::Buffer,
    restore: Vec<(u64, u64, u64)>,
    store: Vec<(u64, u64, u64)>,
}

impl SharedHistoryPlan {
    pub(crate) fn encode(self, encoder: &mut wgpu::CommandEncoder, arena: &wgpu::Buffer) {
        // The old buffer may be the same allocation as the next buffer.
        // Restore every previous range before overwriting any of it.
        if let Some(old) = &self.old {
            for (src, dst, bytes) in self.restore {
                encoder.copy_buffer_to_buffer(old, src, arena, dst, bytes);
            }
        }
        for (src, dst, bytes) in self.store {
            encoder.copy_buffer_to_buffer(arena, src, &self.next, dst, bytes);
        }
    }
}

impl RaySceneCache {
    /// A table indexed by the original raster instance index. Offsets are
    /// relative to the triangle arena header, not to the storage buffer.
    pub(crate) fn shared_vertex_map(&self, snapshot: &RenderSnapshot) -> Vec<[f32; 4]> {
        let count = snapshot.instances.len();
        let mut map = vec![[0.0; 4]; count + 1];
        let mut valid = 0u32;
        for (&i, active) in &self.displacement.active {
            let inst = &snapshot.instances[i];
            let Some(asset) = snapshot.meshes.try_asset(inst.mesh) else {
                continue;
            };
            let key = self.instance_blas_key(asset, inst, i, snapshot);
            let Some(blas) = self.blases.get(&key) else {
                continue;
            };
            if key.1 != active.lod || blas.vertices == 0 {
                continue;
            }
            map[i + 1] = super::words(blas.start as u32, blas.vertices as u32, key.1 as u32, 0);
            valid += 1;
        }
        if valid == 0 {
            return vec![[0.0; 4]];
        }
        map[0] = super::words(0x47564431, count as u32, valid, 0);
        map
    }

    /// Retire history on scene changes and aborted frames. Leave the old
    /// header token so a cache-hit frame can explicitly suppress stale data.
    pub(crate) fn reset_shared_history(&mut self) {
        self.shared_history.entries.clear();
        self.shared_history_instances = 0;
    }

    /// On cache hits current vertices equal the preceding frame's vertices.
    /// No history copy is needed; clear the previous-position selector once.
    pub(crate) fn clear_shared_history_header(&mut self) -> Option<(u64, [f32; 4])> {
        self.shared_history_instances = 0;
        self.shared_history
            .header
            .take()
            .map(|(offset, mut header)| {
                header[3] = 0.0;
                (offset, header)
            })
    }

    /// Reserve previous-vertex storage after the lookup table. Build copy
    /// commands against the persistent history buffer, not the current arena:
    /// direct queue uploads may overwrite source vertices before encoding.
    pub(crate) fn plan_shared_history(
        &mut self,
        device: &wgpu::Device,
        snapshot: &RenderSnapshot,
        map: &mut [[f32; 4]],
        base_bytes: u64,
        map_offset: u64,
        max_bytes: u64,
    ) -> (u64, Option<SharedHistoryPlan>) {
        let map_end = map_offset + map.len() as u64 * 16;
        self.shared_history.header = None;
        self.shared_history_instances = 0;
        if map.first().map_or(0, |h| h[2].to_bits()) == 0 {
            self.reset_shared_history();
            return (map_end, None);
        }

        let old = self.shared_history.buffer.clone();
        let mut entries = HashMap::new();
        let mut restore = Vec::new();
        let mut store = Vec::new();
        let mut next_bytes = 0u64;
        let mut arena_end = map_end;
        for (i, row) in map.iter_mut().skip(1).enumerate() {
            let start = row[0].to_bits();
            let vertices = row[1].to_bits();
            if start == 0 || vertices == 0 {
                continue;
            }
            let inst = &snapshot.instances[i];
            let Some(asset) = snapshot.meshes.try_asset(inst.mesh) else {
                continue;
            };
            let key = self.instance_blas_key(asset, inst, i, snapshot);
            let bytes = u64::from(vertices) * 64;
            if next_bytes + bytes > max_bytes {
                continue;
            }
            // Duplicate identities are rare; keep a single persistent
            // copy but allow each raster row to address its previous data.
            if !entries.contains_key(&key) {
                entries.insert(
                    key,
                    HistoryEntry {
                        offset: next_bytes,
                        bytes,
                        asset_generation: asset.generation,
                    },
                );
                store.push((base_bytes + u64::from(start) * 16, next_bytes, bytes));
                next_bytes += bytes;
            }
            if let Some(previous) = self.shared_history.entries.get(&key) {
                if old.is_some()
                    && previous.bytes == bytes
                    && previous.asset_generation == asset.generation
                    && arena_end + bytes <= max_bytes
                {
                    row[3] = f32::from_bits(((arena_end - base_bytes) / 16) as u32);
                    restore.push((previous.offset, arena_end, bytes));
                    arena_end += bytes;
                    self.shared_history_instances += 1;
                }
            }
        }
        if next_bytes == 0 {
            self.reset_shared_history();
            return (map_end, None);
        }
        let next = match &self.shared_history.buffer {
            Some(buffer) if buffer.size() >= next_bytes => buffer.clone(),
            _ => device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("shared displacement previous vertices"),
                size: next_bytes,
                usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
        };
        if !restore.is_empty() {
            map[0][3] = f32::from_bits(1);
            self.shared_history.header = Some((map_offset, map[0]));
        }
        self.shared_history.buffer = Some(next.clone());
        self.shared_history.entries = entries;
        (
            arena_end,
            Some(SharedHistoryPlan {
                old,
                next,
                restore,
                store,
            }),
        )
    }

    pub(crate) fn displacement_jobs(
        &self,
        snapshot: &RenderSnapshot,
        base: u32,
        ranges: &[std::ops::Range<usize>],
    ) -> Vec<(usize, [u32; 4])> {
        let mut jobs = Vec::new();
        let mut seen: HashSet<BlasKey> = HashSet::new();
        for (&i, _) in &self.displacement.active {
            let inst = &snapshot.instances[i];
            let Some(asset) = snapshot.meshes.try_asset(inst.mesh) else {
                continue;
            };
            let key = self.instance_blas_key(asset, inst, i, snapshot);
            let Some(b) = self.blases.get(&key) else {
                continue;
            };
            if ranges
                .iter()
                .any(|r| r.start < b.end() - 1 && r.end > b.start - 1)
                && seen.insert(key)
            {
                jobs.push((i, [base + b.start as u32, i as u32, b.vertices as u32, 0]));
            }
        }
        jobs
    }

    pub(super) fn encode_displacement(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        resources: &FrameResources,
        snapshot: &RenderSnapshot,
        jobs: &[(usize, [u32; 4])],
    ) {
        for &(i, job) in jobs {
            let active = self.displacement.active[&i];
            let pipeline = self.displacement.pipelines[&active.key]
                .as_ref()
                .expect("preflighted RT vertex pipeline");
            pipeline.encode(
                device,
                encoder,
                resources,
                &resources.gi_proxy_buffer,
                job,
                &snapshot.surface_graphs[active.graph],
            );
            let flags = pipeline.rebuild_flags;
            if flags == 0 || !frame_rebuild_enabled() {
                continue;
            }
            let inst = &snapshot.instances[i];
            let Some(asset) = snapshot.meshes.try_asset(inst.mesh) else {
                continue;
            };
            let key = self.instance_blas_key(asset, inst, i, snapshot);
            let Some(mesh) = asset.lod_cpu(key.1) else {
                continue;
            };
            let rebuild = self.displacement.reconstruction.get_or_insert_with(|| {
                let result = FrameRebuild::new(device);
                if let Err(error) = &result {
                    log::warn!("RT frame reconstruction disabled: {error}");
                }
                result
            });
            if let Ok(rebuild) = rebuild {
                rebuild.encode(
                    device,
                    encoder,
                    &resources.gi_proxy_buffer,
                    (inst.mesh, key.1, asset.generation),
                    mesh,
                    [job[0], job[1], job[2], flags],
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_vertex_generation_tracks_program_page_and_object() {
        let key = (1, 2, 3, 4);
        let baseline = vertex_generation(key, &[0.25], &[1.0], None);
        assert_eq!(baseline, vertex_generation(key, &[0.25], &[1.0], None));
        assert_ne!(baseline, vertex_generation(key, &[0.5], &[1.0], None));
        assert_ne!(baseline, vertex_generation(key, &[0.25], &[2.0], None));
        assert_ne!(
            baseline,
            vertex_generation((1, 3, 3, 4), &[0.25], &[1.0], None)
        );
        assert_ne!(
            vertex_generation(key, &[], &[], Some(1)),
            vertex_generation(key, &[], &[], Some(2))
        );
    }

    #[test]
    fn displacement_frame_adjacency_and_shader() {
        let mut mesh = crate::mesh::CpuMesh {
            vertices: vec![[0.0; 16]; 4],
            indices: vec![0, 1, 2, 0, 2, 3],
        };
        mesh.vertices[1][6] = 0.75;
        let words = adjacency_words(&mesh).unwrap();
        assert_eq!(&words[..5], &[0, 2, 3, 5, 6]);
        assert_eq!(&words[5..9], &[1, 2, 2, 3]);
        assert_eq!(f32::from_bits(words[19]), 0.75);
        mesh.indices[0] = 4;
        assert!(adjacency_words(&mesh).is_none());
        let module = naga::front::wgsl::parse_str(include_str!(
            "../../../../shaders/triangle_rebuild_frame.wgsl"
        ))
        .unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }

    #[test]
    fn shared_vertex_shader_contract() {
        let source = include_str!("../../../../shaders/triangle_shared_vertex.wgsl");
        let module = naga::front::wgsl::parse_str(source).expect("shared vertex lookup WGSL");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("shared vertex lookup validation");
        assert!(source.contains("0x47525434u"));
        assert!(source.contains("0x47564431u"));
        assert!(source.contains("v.z != lod"));
    }

    #[test]
    fn rt_vertex_dispatch_includes_raw_wgsl_without_graph_vertex_output() {
        let mut graph = ShaderGraph::new_surface("raw RT displacement");
        graph.set_vertex_module_source(Some(
            "fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult { return graphon_vertex_identity(v); }",
        ));
        assert!(requires_rt_vertex_evaluation(&graph, None));
        graph.set_vertex_module_source(None);
        assert!(!requires_rt_vertex_evaluation(&graph, None));
        assert!(requires_rt_vertex_evaluation(
            &graph,
            Some("@vertex fn user() {}")
        ));
    }

    #[test]
    fn vertex_resource_policy_is_conservative() {
        let mut bindings = vec![
            (2, 0, "rt_vertex_arena".into()),
            (2, 1, "rt_vertex_job".into()),
            (1, 0, "instances".into()),
            (1, 5, "sg_params".into()),
        ];
        assert!(!needs_frame_refresh(&bindings));
        bindings.push((0, 0, "frame".into()));
        assert!(needs_frame_refresh(&bindings));
        for (index, preset) in shader_graph::SG_PRESETS.iter().enumerate() {
            assert!(supported_binding(preset.name));
            assert_eq!(preset_sampler_index(preset.name), Some(index));
        }
        assert!(!supported_binding("g_depth"));
    }
}
