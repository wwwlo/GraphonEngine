//! Screen-space diffusion SSS: split deferred light, bilateral X, additive Y.
use super::frame_init::{fullscreen_vertex_state, pipeline_layout};
use super::*;
use crate::stage::{fullscreen_draw, FrameContext, CLEAR_BLACK};

const DIFFUSE_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

pub(crate) struct SssDiffusion {
    enabled: bool,
    split_pipeline: RenderPipeline,
    horizontal_pipeline: RenderPipeline,
    vertical_pipeline: RenderPipeline,
    blur_layout: BindGroupLayout,
    targets: SssTargets,
}

struct SssTargets {
    _source_tex: Texture,
    _horizontal_tex: Texture,
    source: TextureView,
    horizontal: TextureView,
    horizontal_group: BindGroup,
    vertical_group: BindGroup,
}

impl SssTargets {
    fn new(device: &Device, rt: &RenderTargets, layout: &BindGroupLayout) -> Self {
        let (source_tex, source) = rt_texture(
            device,
            "sss diffuse",
            DIFFUSE_FORMAT,
            rt.size,
            TextureUsages::empty(),
        );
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
        let horizontal_group = group("sss horizontal input", &source);
        let vertical_group = group("sss vertical input", &horizontal);
        Self {
            _source_tex: source_tex,
            _horizontal_tex: horizontal_tex,
            source,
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
        let targets = SssTargets::new(device, rt, &blur_layout);
        Self {
            enabled: std::env::var("GRAPHON_SSS").ok().as_deref() != Some("0"),
            split_pipeline,
            horizontal_pipeline,
            vertical_pipeline,
            blur_layout,
            targets,
        }
    }

    pub(crate) fn rebuild_targets(&mut self, device: &Device, rt: &RenderTargets) {
        self.targets = SssTargets::new(device, rt, &self.blur_layout);
    }

    pub(crate) fn needed(&self, snapshot: &crate::snapshot::RenderSnapshot) -> bool {
        self.enabled
            && !snapshot.shadow_debug
            && matches!(snapshot.debug_view.mode(), 0 | 2)
            && snapshot.instances.iter().any(|i| {
                !i.transparent
                    && !i.material.forward
                    && i.material.base_pass
                    && (i.material.transmission * i.material.sss_gain > 0.0
                        || (i.material.shader != 0
                            && snapshot
                                .surface_graphs
                                .iter()
                                .any(|g| g.uid == i.material.shader && graph_may_scatter(g))))
            })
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
                    attachment(&sss.targets.source, CLEAR_BLACK),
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
        fullscreen_draw(
            ctx.encoder,
            resources,
            "sss diffusion vertical + composite",
            &sss.vertical_pipeline,
            &sss.targets.vertical_group,
            &resources.rt.light_buffer,
            wgpu::LoadOp::Load,
            stamp,
        );
    }
}
