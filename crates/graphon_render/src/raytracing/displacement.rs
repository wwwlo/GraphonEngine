//! Compile the raster Shader Graph VertexOutput into a GPU arena writer.
//! No separate bytecode evaluator or approximation of vertex math.
use super::{material_graph, BlasKey, RaySceneCache};
use crate::{
    resources::FrameResources,
    shader_graph::{self, SgKind, ShaderGraph},
    snapshot::{FrameFnSource, RenderSnapshot, SgFrameGraph},
};
use std::collections::{HashMap, HashSet};
use wgpu::util::DeviceExt;

type PipelineKey = (u64, u64, u64, u64);
#[derive(Clone, Copy)]
pub(super) struct ActiveVertex {
    key: PipelineKey,
    graph: usize,
    pub lod: usize,
}

struct Pipeline {
    pipeline: wgpu::ComputePipeline,
    bindings: Vec<(u32, u32, String)>,
}

#[derive(Default)]
pub(super) struct VertexDisplacement {
    pipelines: HashMap<PipelineKey, Result<Pipeline, String>>,
    pub active: HashMap<usize, ActiveVertex>,
    pub epoch: u64,
    pub requested: bool,
}

fn source(graph: &SgFrameGraph, snapshot: &RenderSnapshot) -> Result<String, String> {
    if graph.code.is_some() || graph.graph.kind != SgKind::Surface {
        return Err("RT VertexOutput requires a generated Surface graph".into());
    }
    let template = format!(
        "{}\n{}",
        shader_graph::MESH_WGSL,
        include_str!("../../../../shaders/triangle_vertex_displacement.wgsl")
    );
    let wgsl = shader_graph::fragment_source_with(
        &template,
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
    )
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
                        _ => unreachable!("checked resource"),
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
    /// Preflight the complete active vertex programs before publishing any RT scene.
    pub fn configure(
        &mut self,
        device: &wgpu::Device,
        snapshot: &RenderSnapshot,
        lods: &[(u8, bool)],
        epoch: u64,
        enabled: bool,
    ) -> bool {
        self.active.clear();
        self.epoch = epoch;
        self.requested = false;
        if !enabled {
            self.pipelines.clear();
            return true;
        }
        let graphs: HashMap<_, _> = snapshot
            .surface_graphs
            .iter()
            .enumerate()
            .filter(|(_, g)| g.graph.has_vertex_output())
            .map(|(i, g)| (material_graph::graph_variant(g), i))
            .collect();
        let mut used = HashSet::new();
        let mut valid = true;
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
            self.requested = true;
            let graph = &snapshot.surface_graphs[graph_index];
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
                        "RT VertexOutput {}: {error}; using proxy fallback",
                        graph.uid
                    );
                }
                result
            });
            if result.is_err() {
                valid = false;
                continue;
            }
            let lod = lods.get(i).map_or(0, |v| v.0 as usize);
            self.active.insert(
                i,
                ActiveVertex {
                    key,
                    graph: graph_index,
                    lod,
                },
            );
        }
        self.pipelines.retain(|key, _| used.contains(key));
        valid
    }
}

impl RaySceneCache {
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
