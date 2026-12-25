//! A partially weighted graph mixes its actual output with the original input
//! in the same render pass. Full-weight graphs retain their ordinary single draw.
use crate::{post_chain::PostSource, resources::FrameResources};
use wgpu::*;

pub(crate) struct LocalGraphMix {
    hdr: RenderPipeline,
    display: RenderPipeline,
}

impl LocalGraphMix {
    pub(crate) fn new(device: &Device, res: &FrameResources) -> Self {
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("local post blend input"),
            source: ShaderSource::Wgsl(include_str!("../../../shaders/post_graph_mix.wgsl").into()),
        });
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("local post compatible layout"),
            bind_group_layouts: &[Some(&res.bgl_frame), Some(&res.bgl_sg_post)],
            immediate_size: 0,
        });
        let pipeline = |format| {
            let component = BlendComponent {
                src_factor: BlendFactor::OneMinusConstant,
                dst_factor: BlendFactor::Constant,
                operation: BlendOperation::Add,
            };
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("local post weighted output"),
                layout: Some(&layout),
                vertex: VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some("fs_original"),
                    targets: &[Some(ColorTargetState {
                        format,
                        blend: Some(BlendState {
                            color: component,
                            alpha: component,
                        }),
                        write_mask: ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        Self {
            hdr: pipeline(crate::passes::gbuffer::light_buffer_format()),
            display: pipeline(crate::resources::ldr_format_of(res.target_format)),
        }
    }

    pub(crate) fn blend_original(&self, pass: &mut RenderPass<'_>, source: usize, weight: f32) {
        let display =
            source == PostSource::Display as usize || source == PostSource::DisplayScratch as usize;
        pass.set_pipeline(if display { &self.display } else { &self.hdr });
        let w = f64::from(weight);
        pass.set_blend_constant(Color {
            r: w,
            g: w,
            b: w,
            a: w,
        });
        pass.draw(0..3, 0..1);
    }
}
