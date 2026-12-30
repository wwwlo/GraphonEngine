//! Screen-space diffusion SSS: split deferred light, bilateral X, additive Y.
use super::frame_init::{fullscreen_vertex_state, pipeline_layout};
use super::*;
use crate::stage::{fullscreen_draw, FrameContext, CLEAR_BLACK};
use graphon_runtime_config::Key as RuntimeKey;
use std::collections::HashSet;

const DIFFUSE_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

pub(crate) struct SssDiffusion {
    enabled: bool,
    graph_cache: SssGraphCache,
    split_pipeline: RenderPipeline,
    horizontal_pipeline: RenderPipeline,
    vertical_pipeline: RenderPipeline,
    retain_pipeline: RenderPipeline,
    any_scattering: bool,
    forward_scattering: bool,
    blur_layout: BindGroupLayout,
    targets: SssTargets,
}

struct SssTargets {
    _horizontal_tex: Texture,
    horizontal: TextureView,
    horizontal_group: BindGroup,
    vertical_group: BindGroup,
}

impl SssTargets {
    fn new(device: &Device, rt: &RenderTargets, layout: &BindGroupLayout) -> Self {
        let (horizontal_tex, horizontal) = rt_texture(
            device,
            "sss horizontal",
            DIFFUSE_FORMAT,
            rt.size,
            TextureUsages::empty(),
        );
        let group = |label, input: &TextureView| {
            let views = [input, &rt.gbuffer1, &rt.depth, &rt.mask, &rt.sss_profile];
            let entries: Vec<_> = views
                .iter()
                .enumerate()
                .map(|(i, view)| BindGroupEntry {
                    binding: i as u32,
                    resource: BindingResource::TextureView(view),
                })
                .collect();
            device.create_bind_group(&BindGroupDescriptor {
                label: Some(label),
                layout,
                entries: &entries,
            })
        };
        let horizontal_group = group("sss horizontal input", &rt.sss_diffuse);
        let vertical_group = group("sss vertical input", &horizontal);
        Self {
            _horizontal_tex: horizontal_tex,
            horizontal,
            horizontal_group,
            vertical_group,
        }
    }
}

fn pipeline(
    device: &Device,
    label: &str,
    module: &wgpu::ShaderModule,
    entry: &str,
    layouts: &[Option<&BindGroupLayout>],
    targets: &[Option<ColorTargetState>],
) -> RenderPipeline {
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&pipeline_layout(device, layouts)),
        vertex: fullscreen_vertex_state(module),
        fragment: Some(FragmentState {
            module,
            entry_point: Some(entry),
            targets,
            compilation_options: Default::default(),
        }),
        primitive: PrimitiveState::default(),
        depth_stencil: None,
        multisample: MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn additive_target() -> Option<ColorTargetState> {
    Some(ColorTargetState {
        format: gbuffer_spec::light_buffer_format(),
        blend: Some(FrameResources::light_blend()),
        write_mask: ColorWrites::RED | ColorWrites::GREEN | ColorWrites::BLUE,
    })
}

fn diffuse_target() -> Option<ColorTargetState> {
    Some(ColorTargetState {
        format: DIFFUSE_FORMAT,
        blend: None,
        write_mask: ColorWrites::ALL,
    })
}

fn graph_may_scatter(frame: &crate::snapshot::SgFrameGraph) -> bool {
    use crate::shader_graph::{SgKind, SgNodeKind};
    if frame.code.is_some() || frame.graph.kind == SgKind::Free {
        return true;
    }
    frame.graph.nodes.iter().any(|node| {
        if !matches!(node.kind, SgNodeKind::SurfaceOutput) {
            return false;
        }
        ["subsurface_weight", "translucency"].iter().any(|name| {
            let Some(port) = node.kind.inputs().iter().position(|p| p.name == *name) else {
                return false;
            };
            frame
                .graph
                .edges
                .iter()
                .any(|e| e.to_node == node.id && e.to_port == port as u32)
                || node
                    .defaults
                    .get(*name)
                    .is_some_and(|s| s.trim().parse::<f32>().map_or(true, |v| v > 0.0))
        })
    })
}

/// The identity hash covers output defaults, nodes, edges and raw WGSL.
/// Refresh before encoding so parallel stages only read immutable data.
#[derive(Default)]
struct SssGraphCache {
    keys: Vec<(u64, u64, bool)>,
    scattering_uids: HashSet<u64>,
}

impl SssGraphCache {
    fn refresh(&mut self, graphs: &[crate::snapshot::SgFrameGraph]) {
        let keys = graphs
            .iter()
            .map(|g| (g.uid, g.identity_hash, g.code.is_some()));
        if self.keys.iter().copied().eq(keys.clone()) {
            return;
        }

        self.keys.clear();
        self.keys.extend(keys);
        self.scattering_uids.clear();
        // Multiple parameter pages can share a graph variant. Inspect it only
        // once even when the cache is rebuilt after an edit.
        let mut seen = HashSet::new();
        for (graph, &key) in graphs.iter().zip(&self.keys) {
            if seen.insert(key) && graph_may_scatter(graph) {
                self.scattering_uids.insert(graph.uid);
            }
        }
    }

    fn may_scatter(&self, uid: u64) -> bool {
        uid != 0 && self.scattering_uids.contains(&uid)
    }
}

impl SssDiffusion {
    pub(crate) fn new(
        device: &Device,
        frame: &BindGroupLayout,
        light: &BindGroupLayout,
        rt: &RenderTargets,
    ) -> Self {
        let split_shader = shader(
            device,
            "sss light split",
            include_str!("../../../../shaders/sss_light.wgsl"),
        );
        let blur_shader = shader(
            device,
            "sss diffusion",
            include_str!("../../../../shaders/sss_diffusion.wgsl"),
        );
        let split_pipeline = pipeline(
            device,
            "sss light split",
            &split_shader,
            "fs_sss_light",
            &[Some(frame), Some(light)],
            &[additive_target(), diffuse_target()],
        );
        let sample_types = [
            TextureSampleType::Float { filterable: false },
            TextureSampleType::Float { filterable: false },
            TextureSampleType::Depth,
            TextureSampleType::Uint,
            TextureSampleType::Uint,
        ];
        let entries: Vec<_> = sample_types
            .into_iter()
            .enumerate()
            .map(|(i, sample_type)| BindGroupLayoutEntry {
                binding: i as u32,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type,
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            })
            .collect();
        let blur_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("sss diffusion inputs"),
            entries: &entries,
        });
        let layouts = [Some(frame), Some(&blur_layout)];
        let horizontal_pipeline = pipeline(
            device,
            "sss horizontal",
            &blur_shader,
            "fs_sss_horizontal",
            &layouts,
            &[diffuse_target()],
        );
        let vertical_pipeline = pipeline(
            device,
            "sss vertical composite",
            &blur_shader,
            "fs_sss_vertical_composite",
            &layouts,
            &[additive_target()],
        );
        let retain_pipeline = pipeline(
            device,
            "sss vertical composite and retain",
            &blur_shader,
            "fs_sss_vertical_retain",
            &layouts,
            &[additive_target(), diffuse_target()],
        );
        let targets = SssTargets::new(device, rt, &blur_layout);
        Self {
            enabled: RuntimeKey::Sss.enabled(),
            graph_cache: SssGraphCache::default(),
            split_pipeline,
            horizontal_pipeline,
            vertical_pipeline,
            retain_pipeline,
            any_scattering: false,
            forward_scattering: false,
            blur_layout,
            targets,
        }
    }

    pub(crate) fn rebuild_targets(&mut self, device: &Device, rt: &RenderTargets) {
        self.targets = SssTargets::new(device, rt, &self.blur_layout);
    }

    pub(crate) fn prepare(&mut self, snapshot: &crate::snapshot::RenderSnapshot) {
        self.any_scattering = false;
        self.forward_scattering = false;
        if !self.enabled
            || snapshot.shadow_debug
            || !matches!(snapshot.debug_view.scene_view().mode(), 0 | 2)
        {
            return;
        }
        self.graph_cache.refresh(&snapshot.surface_graphs);
        for i in snapshot
            .instances
            .iter()
            .filter(|i| !i.transparent && i.material.base_pass)
        {
            if i.material.transmission * i.material.sss_gain > 0.0
                || self.graph_cache.may_scatter(i.material.shader)
            {
                self.any_scattering = true;
                self.forward_scattering |= i.material.forward;
                if self.forward_scattering || !snapshot.has_forward {
                    break;
                }
            }
        }
        if !self.any_scattering {
            if let Some(scatter) =
                crate::procedural_scatter::attached_scene(snapshot).filter(|s| !s.tiles.is_empty())
            {
                // Inspect variant descriptors, never individual GPU scatter candidates.
                self.any_scattering = scatter.variants.iter().any(|v| {
                    let uid = u64::from(v.indices[2]) | (u64::from(v.indices[3]) << 32);
                    // Object ABI: 3 mat4, albedo, params, then params2.x (transmission × SSS gain).
                    const TRANSMISSION: usize = 3 * 16 + 2 * 4;
                    self.graph_cache.may_scatter(uid)
                        || scatter
                            .templates
                            .get(v.indices[0] as usize)
                            .is_some_and(|t| t[TRANSMISSION] > 0.0)
                });
            }
        }
    }

    /// The main Forward passes can consume the retained split only after this
    /// frame's Fill and Deferred Light. Stage skips/reordering must fail closed.
    pub(crate) fn produced_before_forward<'a>(stages: impl IntoIterator<Item = &'a str>) -> bool {
        let (mut filled, mut filtered, mut consumed) = (false, false, false);
        for stage in stages {
            match stage {
                "gbuffer" => {
                    filled = true;
                    filtered = false;
                }
                "deferred_light" => filtered = filled,
                "forward_opaque_base" | "forward_opaque_resolve" => {
                    if !filtered {
                        return false;
                    }
                    consumed = true;
                }
                _ => {}
            }
        }
        consumed
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }
    pub(crate) fn graph_may_scatter(&self, uid: u64) -> bool {
        self.graph_cache.may_scatter(uid)
    }
    pub(crate) fn needed(&self) -> bool {
        self.any_scattering
    }
    pub(crate) fn forward_needed(&self) -> bool {
        self.forward_scattering
    }

    pub(crate) fn run(ctx: &mut FrameContext, parity: u32) {
        let resources = ctx.resources;
        let sss = &resources.sss_diffusion;
        let stamp = ctx.gpu_stamp("sss light split");
        {
            let attachment = |view, load| {
                Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })
            };
            let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("sss light split"),
                color_attachments: &[
                    attachment(&resources.rt.light_buffer, wgpu::LoadOp::Load),
                    attachment(&resources.rt.sss_diffuse, CLEAR_BLACK),
                ],
                depth_stencil_attachment: None,
                timestamp_writes: stamp,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&sss.split_pipeline);
            pass.set_bind_group(0, resources.frame_group(), &[]);
            pass.set_bind_group(1, resources.light_group(parity), &[]);
            pass.draw(0..3, 0..1);
        }
        Self::filter(ctx, false);
    }

    /// The split source is no longer an input after horizontal filtering. Publish the
    /// vertical result there as a second target, without a new full-resolution allocation.
    pub(crate) fn filter(ctx: &mut FrameContext, late: bool) {
        let resources = ctx.resources;
        let sss = &resources.sss_diffusion;
        let stamp = ctx.gpu_stamp("sss diffusion horizontal");
        fullscreen_draw(
            ctx.encoder,
            resources,
            "sss diffusion horizontal",
            &sss.horizontal_pipeline,
            &sss.targets.horizontal_group,
            &sss.targets.horizontal,
            CLEAR_BLACK,
            stamp,
        );
        let stamp = ctx.gpu_stamp("sss diffusion vertical + composite");
        let target = if late {
            &resources.rt.gi_applied_mips[0]
        } else {
            &resources.rt.light_buffer
        };
        if late || !resources.frame_forward_sss_valid {
            fullscreen_draw(
                ctx.encoder,
                resources,
                "sss vertical composite",
                &sss.vertical_pipeline,
                &sss.targets.vertical_group,
                target,
                wgpu::LoadOp::Load,
                stamp,
            );
            return;
        }
        let attachment = |view, load| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })
        };
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("sss vertical: composite and retain for Forward"),
            color_attachments: &[
                attachment(target, wgpu::LoadOp::Load),
                attachment(&resources.rt.sss_diffuse, CLEAR_BLACK),
            ],
            depth_stencil_attachment: None,
            timestamp_writes: stamp,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&sss.retain_pipeline);
        pass.set_bind_group(0, resources.frame_group(), &[]);
        pass.set_bind_group(1, &sss.targets.vertical_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
#[path = "sss_relief_gpu_test.rs"]
mod relief_gpu_test;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader_graph::{ShaderGraph, SG_PARAMS_PAGE_FLOATS};
    use crate::snapshot::SgFrameGraph;

    fn graph(uid: u64, weight: &str) -> SgFrameGraph {
        let mut graph = ShaderGraph::new_surface("SSS cache test");
        graph.nodes[0]
            .defaults
            .insert("subsurface_weight".into(), weight.into());
        let identity_hash = crate::hash::fnv1a(graph.structure_key().as_bytes());
        SgFrameGraph {
            uid,
            graph,
            params_key: 0,
            params_page: [0.0; SG_PARAMS_PAGE_FLOATS],
            params_storage_rows: None,
            statics: Default::default(),
            identity_hash,
            code: None,
        }
    }

    #[test]
    fn retained_diffuse_requires_fill_and_filter_before_each_consumer() {
        let ok = [
            "gbuffer",
            "deferred_light",
            "sky",
            "forward_opaque_base",
            "forward_opaque_resolve",
        ];
        assert!(SssDiffusion::produced_before_forward(ok));
        for removed in ["gbuffer", "deferred_light"] {
            assert!(!SssDiffusion::produced_before_forward(
                ok.into_iter().filter(|s| *s != removed)
            ));
        }
        assert!(!SssDiffusion::produced_before_forward([
            "gbuffer",
            "forward_opaque_base",
            "deferred_light",
            "forward_opaque_resolve"
        ]));
        assert!(!SssDiffusion::produced_before_forward([
            "gbuffer",
            "deferred_light",
            "gbuffer",
            "forward_opaque_base"
        ]));
        assert!(!SssDiffusion::produced_before_forward([
            "gbuffer",
            "deferred_light"
        ]));
    }

    #[test]
    fn sss_cache_tracks_graph_edits_and_removal() {
        let mut cache = SssGraphCache::default();
        let opaque = graph(1, "0.0");
        let scattering = graph(1, "1.0");
        assert_ne!(opaque.identity_hash, scattering.identity_hash);
        cache.refresh(std::slice::from_ref(&opaque));
        assert!(!cache.may_scatter(1));
        cache.refresh(std::slice::from_ref(&scattering));
        assert!(cache.may_scatter(1));
        cache.refresh(&[opaque]);
        assert!(!cache.may_scatter(1));
        cache.refresh(&[scattering]);
        cache.refresh(&[]);
        assert!(!cache.may_scatter(1));
    }

    #[test]
    fn sss_cache_combines_variants_and_ignores_parameter_page_changes() {
        let mut cache = SssGraphCache::default();
        let opaque = graph(1, "0.0");
        let scattering = graph(1, "1.0");
        let other = graph(2, "0.0");
        let mut page = scattering.clone();
        page.params_key = 123;
        cache.refresh(&[
            opaque.clone(),
            scattering.clone(),
            other.clone(),
            page.clone(),
        ]);
        assert!(cache.may_scatter(1));
        assert!(!cache.may_scatter(2));
        assert!(!cache.may_scatter(0));
        page.params_key = 456;
        cache.refresh(&[opaque, scattering, other, page]);
        assert!(cache.may_scatter(1));
        assert!(!cache.may_scatter(2));
    }

    #[test]
    fn sss_cache_keeps_raw_shader_conservative() {
        let mut cache = SssGraphCache::default();
        let opaque = graph(1, "0.0");
        let mut raw = opaque.clone();
        raw.code = Some("raw WGSL".into());
        cache.refresh(&[opaque.clone(), raw]);
        assert!(cache.may_scatter(1));
        cache.refresh(&[opaque]);
        assert!(!cache.may_scatter(1));
    }
}
