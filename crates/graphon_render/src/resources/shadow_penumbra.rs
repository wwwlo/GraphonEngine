//! CSM producer: PCSS visibility and blocker guide in the same raster pass.

use super::frame_init::{fullscreen_vertex_state, pipeline_layout};
use super::FrameResources;
use wgpu::*;

pub(super) const FORMAT: TextureFormat = TextureFormat::Rg16Float;

pub(crate) struct ShadowPenumbra {
    texture: Texture,
    view: TextureView,
    pipeline: RenderPipeline,
    size: (u32, u32),
}

impl ShadowPenumbra {
    pub(super) fn new(
        device: &Device,
        size: (u32, u32),
        frame: &BindGroupLayout,
        march: &BindGroupLayout,
    ) -> Self {
        let (texture, view) = super::rt_texture(
            device,
            "shadow penumbra",
            FORMAT,
            size,
            TextureUsages::COPY_SRC,
        );
        let module = super::shader(
            device,
            "shadow guided march",
            include_str!("../../../../shaders/shadow_march.wgsl"),
        );
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("shadow guided march"),
            layout: Some(&pipeline_layout(device, &[Some(frame), Some(march)])),
            vertex: fullscreen_vertex_state(&module),
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some("fs_march_guided"),
                targets: &[TextureFormat::R8Unorm, FORMAT].map(|format| {
                    Some(ColorTargetState {
                        format,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    })
                }),
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            texture,
            view,
            pipeline,
            size,
        }
    }

    pub(super) fn view(&self) -> &TextureView {
        &self.view
    }

    pub(super) fn readback_source(&self) -> (Texture, TextureFormat, (u32, u32)) {
        (self.texture.clone(), FORMAT, self.size)
    }

    pub(crate) fn march(
        &self,
        encoder: &mut CommandEncoder,
        resources: &FrameResources,
        stamp: Option<RenderPassTimestampWrites<'_>>,
    ) {
        let attachment = |view, color| {
            Some(RenderPassColorAttachment {
                view,
                resolve_target: None,
                depth_slice: None,
                ops: Operations {
                    load: LoadOp::Clear(color),
                    store: StoreOp::Store,
                },
            })
        };
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("shadow guided march"),
            color_attachments: &[
                attachment(&resources.rt.shadow_vis, Color::WHITE),
                attachment(
                    &self.view,
                    Color {
                        r: -1.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.0,
                    },
                ),
            ],
            timestamp_writes: stamp,
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, resources.frame_group(), &[]);
        pass.set_bind_group(1, resources.shadow_march_group(), &[]);
        pass.draw(0..3, 0..1);
    }
}
