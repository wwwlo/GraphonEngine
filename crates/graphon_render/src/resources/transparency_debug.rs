//! Lazily constructed per RenderTargets generation. All sampling is at the producer
//! boundary: later sorted draws may overwrite SceneColor; particles may change depth.
use super::{
    frame_init::fullscreen_vertex_state, ldr_format_of, rt_texture, shader, RenderTargets,
};
use crate::DebugView;
use wgpu::*;

pub(crate) struct TransparencyDebug {
    module: ShaderModule,
    display: RenderPipeline,
    paths: [(RenderPipeline, BindGroup); 2],
    scene: BindGroup,
    resolved: BindGroup,
    coverage: BindGroup,
    delta: Option<LayerDelta>,
}

struct LayerDelta {
    view: TextureView,
    pair: BindGroup,
    present: BindGroup,
    add: RenderPipeline,
}

fn pipeline(
    device: &Device,
    module: &ShaderModule,
    fs: &'static str,
    format: TextureFormat,
    blend: Option<BlendState>,
) -> RenderPipeline {
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(fs),
        layout: None,
        vertex: fullscreen_vertex_state(module),
        fragment: Some(FragmentState {
            module,
            entry_point: Some(fs),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format,
                blend,
                write_mask: ColorWrites::ALL,
            })],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn group(device: &Device, pipeline: &RenderPipeline, views: &[(u32, &TextureView)]) -> BindGroup {
    let entries: Vec<_> = views
        .iter()
        .map(|(binding, view)| BindGroupEntry {
            binding: *binding,
            resource: BindingResource::TextureView(view),
        })
        .collect();
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("transparency diagnostic inputs"),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &entries,
    })
}

fn draw(
    encoder: &mut CommandEncoder,
    target: &TextureView,
    load: LoadOp<Color>,
    draw: Option<(&RenderPipeline, &BindGroup, u32)>,
    label: &'static str,
) {
    draw_gated(encoder, target, load, draw, label, None);
}

fn draw_gated(
    encoder: &mut CommandEncoder,
    target: &TextureView,
    load: LoadOp<Color>,
    draw: Option<(&RenderPipeline, &BindGroup, u32)>,
    label: &'static str,
    gate: Option<(&Buffer, u64)>,
) {
    let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            depth_slice: None,
            ops: Operations {
                load,
                store: StoreOp::Store,
            },
        })],
        ..Default::default()
    });
    if let Some((pipe, inputs, kind)) = draw {
        pass.set_pipeline(pipe);
        pass.set_bind_group(0, inputs, &[]);
        if let Some((b, off)) = gate {
            pass.draw_indirect(b, off)
        } else {
            pass.draw(0..3, kind..kind + 1)
        }
    }
}

pub(crate) fn unavailable(encoder: &mut CommandEncoder, output: &TextureView) {
    draw(
        encoder,
        output,
        LoadOp::Clear(Color::BLACK),
        None,
        "transparency debug unavailable",
    );
}

impl TransparencyDebug {
    fn new(device: &Device, rt: &RenderTargets, format: TextureFormat) -> Self {
        let module = shader(
            device,
            "transparency diagnostics",
            include_str!("../../../../shaders/transparency_debug.wgsl"),
        );
        let display = pipeline(device, &module, "fs_present", ldr_format_of(format), None);
        let inputs = |view: &TextureView| {
            group(
                device,
                &display,
                &[(0, view), (1, &rt.depth), (2, &rt.depth_transparent)],
            )
        };
        let scene = inputs(&rt.scene_color_mips[0]);
        let resolved = inputs(&rt.fogged);
        let coverage = inputs(&rt.transparent_motion.view);
        let paths = ["fs_path_hybrid", "fs_path_overflow"].map(|entry| {
            let pipe = pipeline(device, &module, entry, ldr_format_of(format), None);
            let bind = group(device, &pipe, &[(0, &rt.transparent_motion.view)]);
            (pipe, bind)
        });
        Self {
            paths,
            module,
            display,
            scene,
            resolved,
            coverage,
            delta: None,
        }
    }

    fn new_delta(&self, device: &Device, rt: &RenderTargets) -> LayerDelta {
        let format = TextureFormat::Rgba16Float;
        let view = rt_texture(
            device,
            "diagnostic refraction absolute HDR difference",
            format,
            rt.size,
            TextureUsages::empty(),
        )
        .1;
        let plus = BlendComponent {
            src_factor: BlendFactor::One,
            dst_factor: BlendFactor::One,
            operation: BlendOperation::Add,
        };
        let add = pipeline(
            device,
            &self.module,
            "fs_difference",
            format,
            Some(BlendState {
                color: plus,
                alpha: plus,
            }),
        );
        let pair = group(
            device,
            &add,
            &[(0, &rt.transparency_color), (3, &rt.scene_color_mips[0])],
        );
        let present = group(
            device,
            &self.display,
            &[(0, &view), (1, &rt.depth), (2, &rt.depth_transparent)],
        );
        LayerDelta {
            view,
            pair,
            present,
            add,
        }
    }

    pub(crate) fn clear_delta(&self, encoder: &mut CommandEncoder) {
        if let Some(d) = &self.delta {
            draw(
                encoder,
                &d.view,
                LoadOp::Clear(Color::TRANSPARENT),
                None,
                "clear refraction diagnostic",
            );
        }
    }
    pub(crate) fn add_layer(&self, encoder: &mut CommandEncoder, gate: Option<(&Buffer, u64)>) {
        if let Some(d) = &self.delta {
            draw_gated(
                encoder,
                &d.view,
                LoadOp::Load,
                Some((&d.add, &d.pair, 0)),
                "accumulate refractive layer change",
                gate,
            );
        }
    }

    pub(crate) fn capture_gpu_path(
        &self,
        encoder: &mut CommandEncoder,
        rt: &RenderTargets,
        b: &super::hybrid_kbuffer::HybridKBuffer,
    ) {
        for (i, rank) in [Some(b.layers - 1), None].into_iter().enumerate() {
            let (pipe, g) = &self.paths[i];
            draw_gated(
                encoder,
                &rt.intermediate,
                if i == 0 {
                    LoadOp::Clear(Color::BLACK)
                } else {
                    LoadOp::Load
                },
                Some((pipe, g, 0)),
                "current-frame GPU transparency path",
                Some((&b.indirect, b.fullscreen_offset(rank))),
            );
        }
    }

    pub(crate) fn capture(
        &self,
        encoder: &mut CommandEncoder,
        rt: &RenderTargets,
        mode: DebugView,
        oit: bool,
    ) {
        let (inputs, kind) = match mode {
            DebugView::TransparentDepthOrder => (&self.coverage, 1),
            DebugView::RefractionSource => (&self.scene, 4),
            DebugView::TransparentResolved => (&self.resolved, 4),
            DebugView::TransparentCoverage => (&self.coverage, 0),
            DebugView::TransparencyPath => (&self.coverage, if oit { 3 } else { 2 }),
            DebugView::RefractionChange => {
                (&self.delta.as_ref().expect("prepared delta").present, 4)
            }
            _ => return,
        };
        draw(
            encoder,
            &rt.intermediate,
            LoadOp::Clear(Color::BLACK),
            Some((&self.display, inputs, kind)),
            "capture transparent debug product",
        );
    }
}

impl RenderTargets {
    pub(crate) fn prepare_transparency_debug(
        &mut self,
        device: &Device,
        format: TextureFormat,
        mode: DebugView,
        ready: bool,
    ) {
        if !ready {
            self.transparency_debug = None;
            return;
        }
        let mut debug = self
            .transparency_debug
            .take()
            .unwrap_or_else(|| TransparencyDebug::new(device, self, format));
        if mode == DebugView::RefractionChange {
            if debug.delta.is_none() {
                debug.delta = Some(debug.new_delta(device, self));
            }
        } else {
            debug.delta = None;
        }
        self.transparency_debug = Some(debug);
    }
}
