//! GPU-only diagnostic pass, allocated with the directional VGSF channel.
use super::frame_init::{fullscreen_vertex_state, pipeline_layout};
use super::shadow_denoiser::params_buffer;
use super::RenderTargets;
use crate::snapshot::ShadowDenoiserSettings;
use wgpu::*;

pub(super) struct ShadowDebug {
    pipeline: RenderPipeline,
    groups: [BindGroup; 2],
}

impl ShadowDebug {
    pub(super) fn new(
        device: &Device,
        rt: &RenderTargets,
        frame: &BindGroupLayout,
        settings: ShadowDenoiserSettings,
        moments: &[Texture; 2],
        guides: &[Texture; 2],
        penumbra: &TextureView,
        tiles: Option<Texture>,
    ) -> Self {
        let entry = |binding, sample_type, dimension| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type,
                view_dimension: dimension,
                multisampled: false,
            },
            count: None,
        };
        let float = TextureSampleType::Float { filterable: false };
        let uint = TextureSampleType::Uint;
        let d2 = TextureViewDimension::D2;
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("VGSF debug"),
            entries: &[
                entry(0, float, d2),
                entry(1, float, d2),
                entry(2, uint, d2),
                entry(3, float, d2),
                entry(4, uint, TextureViewDimension::D2Array),
                BindGroupLayoutEntry {
                    visibility: ShaderStages::FRAGMENT,
                    ..super::shadow_denoiser::uniform(5)
                },
            ],
        });
        let adaptive = tiles.is_some();
        let tile_texture = tiles.unwrap_or_else(|| {
            super::shadow_denoiser::texture(
                device,
                "VGSF debug dummy tile",
                TextureFormat::R32Uint,
                (1, 1),
            )
        });
        let tile_view = super::shadow_tiles::array_view(&tile_texture);
        let params = params_buffer(
            device,
            [
                settings.max_history,
                if settings.spatial {
                    settings.atrous_iterations
                } else {
                    0
                },
                u32::from(adaptive),
                0,
            ],
        );
        let module = super::shader(
            device,
            "VGSF debug",
            include_str!("../../../../shaders/shadow_denoise_debug.wgsl"),
        );
        let format = rt
            .readback_source("intermediate")
            .expect("intermediate target")
            .1;
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("VGSF debug"),
            layout: Some(&pipeline_layout(device, &[Some(frame), Some(&layout)])),
            vertex: fullscreen_vertex_state(&module),
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some("fs_vgsf_debug"),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let groups = std::array::from_fn(|i| {
            let m = moments[i].create_view(&Default::default());
            let g = guides[i].create_view(&Default::default());
            let mut entries =
                super::shadow_denoiser::entries(&[&rt.shadow_vis, &m, &g, penumbra, &tile_view]);
            entries.push(BindGroupEntry {
                binding: 5,
                resource: params.as_entire_binding(),
            });
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("VGSF debug group"),
                layout: &layout,
                entries: &entries,
            })
        });
        Self { pipeline, groups }
    }

    pub(super) fn draw(
        &self,
        encoder: &mut CommandEncoder,
        frame: &BindGroup,
        target: &TextureView,
        parity: usize,
        stamp: Option<RenderPassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("VGSF debug"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                depth_slice: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
            })],
            timestamp_writes: stamp,
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, frame, &[]);
        pass.set_bind_group(1, &self.groups[parity], &[]);
        pass.draw(0..3, 0..1);
    }
}
