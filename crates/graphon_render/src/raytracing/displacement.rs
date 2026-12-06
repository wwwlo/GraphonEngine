//! Compile the raster Shader Graph VertexOutput into a GPU arena writer.
//! No separate bytecode evaluator or approximation of vertex math.
use super::{material_graph, BlasKey, RaySceneCache};
use crate::{
    resources::FrameResources,
    shader_graph::{self, SgKind, ShaderGraph},
    snapshot::{FrameFnSource, RenderSnapshot, SgFrameGraph},
};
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
}

#[derive(Default)]
pub(super) struct VertexDisplacement {
    pipelines: HashMap<PipelineKey, Result<Pipeline, String>>,
    pub active: HashMap<usize, ActiveVertex>,
    pub unsupported_instances: u32,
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
    ) || preset_sampler_index(name).is_some()
}

fn preset_sampler_index(name: &str) -> Option<usize> {
    shader_graph::SG_PRESETS.iter().position(|preset| preset.name == name)
}

/// The exact compute entry-point resource usage determines invalidation.
/// Anything beyond immutable source vertices, the graph page and the packed
/// object record remains conservatively volatile until its resource version
/// is available (frame, textures, custom storage and samplers).
fn needs_frame_refresh(bindings: &[(u32, u32, String)]) -> bool {
    bindings.iter().any(|(_, _, name)| !matches!(name.as_str(),
        "instances" | "sg_params" | "rt_vertex_arena" | "rt_vertex_job"))
}

fn vertex_generation(
    key: PipelineKey,
    params: &[f32],
    record: &[f32],
    epoch: Option<u64>,
) -> u64 {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut hash);
    epoch.hash(&mut hash);
    for value in params.iter().chain(record) {
        value.to_bits().hash(&mut hash);
    }
    hash.finish()
}

impl Pipeline {
    fn new(
        device: &wgpu::Device,
        graph: &SgFrameGraph,
        snapshot: &RenderSnapshot,
    ) -> Result<Self, String> {
        let wgsl = source(graph, snapshot)?;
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
        Ok(Self { pipeline, bindings })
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
                        "material_tex" => {
                            wgpu::BindingResource::TextureView(&resources.material_tex_view)
                        }
                        "material_data_tex" => {
                            wgpu::BindingResource::TextureView(&resources.material_data_tex_view)
                        }
                        "material_sampler" => {
                            wgpu::BindingResource::Sampler(&resources.material_sampler)
                        }
                        "material_sampler_clamp" => {
                            wgpu::BindingResource::Sampler(&resources.material_sampler_clamp)
                        }
                        "point_lights" => resources.lights_buffer.as_entire_binding(),
                        "rt_vertex_arena" => arena.as_entire_binding(),
                        "rt_vertex_job" => job_buffer.as_entire_binding(),
                        name => wgpu::BindingResource::Sampler(
                            &resources.sg_preset_samplers[preset_sampler_index(name)
                                .expect("checked preset sampler")],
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
            return;
        }
        let graphs: HashMap<_, _> = snapshot
            .surface_graphs
            .iter()
            .enumerate()
            .filter(|(_, g)| {
                g.graph.has_vertex_output()
                    || g.code.as_deref().is_some_and(|code| code.contains("@vertex"))
            })
            .map(|(i, g)| (material_graph::graph_variant(g), i))
            .collect();
        let mut used = HashSet::new();
        let stride = crate::resources::INSTANCE_RECORD_SIZE as usize / 4;
        for (i, inst) in snapshot
            .instances
            .iter()
            .take(crate::snapshot::MAX_INSTANCES)
            .enumerate()
        {
            if !inst.material.base_pass {
                continue;
            }
            let Some(&graph_index) = graphs.get(&material_graph::variant(&inst.material)) else {
                continue;
            };
            let graph = &snapshot.surface_graphs[graph_index];
            // Glass currently has no skinned/morphed raster vertex entry.
            if graph.graph.kind == SgKind::Glass
                && (inst.skin_base != 0 || inst.morph_weights.iter().any(|&w| w != 0.0))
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
        let count = snapshot.instances.len().min(crate::snapshot::MAX_INSTANCES);
        let mut map = vec![[0.0; 4]; count + 1];
        let mut valid = 0u32;
        for (&i, active) in &self.displacement.active {
            let inst = &snapshot.instances[i];
            let Some(asset) = snapshot.meshes.try_asset(inst.mesh) else { continue };
            let key = self.instance_blas_key(asset, inst, i);
            let Some(blas) = self.blases.get(&key) else { continue };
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
        self.shared_history.header.take().map(|(offset, mut header)| {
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
            let Some(asset) = snapshot.meshes.try_asset(inst.mesh) else { continue };
            let key = self.instance_blas_key(asset, inst, i);
            let bytes = u64::from(vertices) * 64;
            if next_bytes + bytes > max_bytes {
                continue;
            }
            // Duplicate identities are rare; keep a single persistent
            // copy but allow each raster row to address its previous data.
            if !entries.contains_key(&key) {
                entries.insert(key, HistoryEntry {
                    offset: next_bytes,
                    bytes,
                    asset_generation: asset.generation,
                });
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
        (arena_end, Some(SharedHistoryPlan { old, next, restore, store }))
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
            let key = self.instance_blas_key(asset, inst, i);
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
        &self,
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
        assert_ne!(baseline, vertex_generation((1, 3, 3, 4), &[0.25], &[1.0], None));
        assert_ne!(
            vertex_generation(key, &[], &[], Some(1)),
            vertex_generation(key, &[], &[], Some(2))
        );
    }

    #[test]
    fn shared_vertex_shader_contract() {
        let source = include_str!("../../../../shaders/triangle_shared_vertex.wgsl");
        let module = naga::front::wgsl::parse_str(source).expect("shared vertex lookup WGSL");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        ).validate(&module).expect("shared vertex lookup validation");
        assert!(source.contains("0x47525434u"));
        assert!(source.contains("0x47564431u"));
        assert!(source.contains("v.z != lod"));
    }

    #[test]
    fn vertex_resource_policy_is_conservative() {
        let mut bindings = vec![
            (0, 30, "rt_vertex_arena".into()),
            (0, 31, "rt_vertex_job".into()),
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
