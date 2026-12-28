//! RGB-only, non-TAA temporal history. Guides alternate without copying G-buffer data.
use super::{frame_init::fullscreen_vertex_state, rt_texture, shader, RenderTargets};
use wgpu::*;

pub(crate) struct RgbMotionHistory {
    pub(crate) fresh: TextureView,
    pub(crate) previous_forward: Option<glam::Vec3>,
    guide: [TextureView; 2],
    pipeline: RenderPipeline,
    frame: BindGroup,
    input: [BindGroup; 2],
}

impl RgbMotionHistory {
    pub(crate) fn new(device: &Device, rt: &RenderTargets, uniform: &Buffer) -> Self {
        let size = (rt.gi_tex.width(), rt.gi_tex.height());
        let target =
            |label, format| rt_texture(device, label, format, size, TextureUsages::empty()).1;
        let fresh = rt_texture(
            device,
            "RGB GI current",
            TextureFormat::Rgba16Float,
            size,
            TextureUsages::COPY_SRC,
        )
        .1;
        let guide =
            std::array::from_fn(|_| target("RGB GI depth/normal/ID", TextureFormat::Rg32Uint));
        let module = shader(
            device,
            "RGB GI temporal",
            include_str!("../../../../shaders/gi_rgb_temporal.wgsl"),
        );
        let formats = [TextureFormat::Rgba16Float, TextureFormat::Rg32Uint].map(|format| {
            Some(ColorTargetState {
                format,
                blend: None,
                write_mask: ColorWrites::ALL,
            })
        });
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("RGB GI temporal"),
            layout: None,
            vertex: fullscreen_vertex_state(&module),
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some("fs_rgb_temporal"),
                compilation_options: Default::default(),
                targets: &formats,
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let frame = device.create_bind_group(&BindGroupDescriptor {
            label: Some("RGB GI temporal frame"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let input = std::array::from_fn(|i| {
            let views = [
                &fresh,
                &rt.gi_hist,
                &rt.depth,
                &rt.gbuffer1,
                &rt.mask,
                &rt.velocity,
                &guide[1 - i],
            ];
            let entries: Vec<_> = views
                .iter()
                .enumerate()
                .map(|(i, view)| BindGroupEntry {
                    binding: i as u32,
                    resource: BindingResource::TextureView(view),
                })
                .collect();
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("RGB GI temporal inputs"),
                layout: &pipeline.get_bind_group_layout(1),
                entries: &entries,
            })
        });
        Self {
            fresh,
            guide,
            pipeline,
            frame,
            input,
            previous_forward: None,
        }
    }
    pub(crate) fn resolve(
        &self,
        encoder: &mut CommandEncoder,
        output: &TextureView,
        parity: usize,
        stamp: Option<RenderPassTimestampWrites<'_>>,
    ) {
        let attachments = [output, &self.guide[parity]].map(|view| {
            Some(RenderPassColorAttachment {
                view,
                resolve_target: None,
                depth_slice: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::TRANSPARENT),
                    store: StoreOp::Store,
                },
            })
        });
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("RGB GI temporal"),
            color_attachments: &attachments,
            timestamp_writes: stamp,
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.frame, &[]);
        pass.set_bind_group(1, &self.input[parity], &[]);
        pass.draw(0..3, 0..1);
    }
}
