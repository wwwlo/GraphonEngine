//! Пост-стек: composite, blit-копии, TAA, bloom, экспозиция, DoF, flares, CAS, FSR.
//! (этап R12: механический вынос из create_pipelines
//! без изменения логики).
use super::*;

pub(crate) struct PostPipelines {
    pub(crate) composite_pipeline: RenderPipeline,
    pub(crate) post_blit_pipeline: RenderPipeline,
    pub(crate) blit_pipeline: RenderPipeline,
    pub(crate) taa_pipeline: RenderPipeline,
    pub(crate) bloom_down0_pipeline: RenderPipeline,
    pub(crate) bloom_down_pipeline: RenderPipeline,
    pub(crate) bloom_up_pipeline: RenderPipeline,
    pub(crate) exposure_pipeline: ComputePipeline,
    pub(crate) dof_pipeline: RenderPipeline,
    pub(crate) dlaa_edge_pipeline: RenderPipeline,
    pub(crate) dlaa_fuse_pipeline: RenderPipeline,
    /// SMAA 1x (порт SMAA.h v2.8): edge (bgl_dlaa, Rgba8Unorm), weights
    /// (bgl_smaa_weights, Rgba8Unorm), blend (bgl_smaa_blend, формат свопчейна).
    pub(crate) smaa_edge_pipeline: RenderPipeline,
    pub(crate) smaa_weights_pipeline: RenderPipeline,
    pub(crate) smaa_blend_pipeline: RenderPipeline,
    pub(crate) flares_pipeline: RenderPipeline,
    pub(crate) cas_pipeline: RenderPipeline,
    pub(crate) easu_pipeline: RenderPipeline,
    pub(crate) rcas_pipeline: RenderPipeline,
    /// SSAA resolve (render_scale > 1): bilinear-даунсэмпл sharpened в полный
    /// размер; та же группа, что у EASU (тот же bgl_easu), вход fs_downsample.
    pub(crate) downsample_pipeline: RenderPipeline,
}

impl PostPipelines {
    pub(crate) fn create(
        device: &Device,
        layouts: &FrameLayouts,
        shaders: &FrameShaders,
        target_format: TextureFormat,
    ) -> Self {
        let FrameLayouts {
            bgl_frame,
            bgl_frame_compute,
            bgl_composite,
            bgl_blit,
            bgl_ui: _,
            bgl_taa,
            bgl_bloom,
            bgl_exposure,
            bgl_dof,
            bgl_dlaa,
            bgl_smaa_weights,
            bgl_smaa_blend,
            bgl_flares,
            bgl_cas,
            bgl_easu,
            bgl_rcas,
            ..
        } = layouts.clone();
        // LDR-цепочка пишет в не-sRGB таргеты (ручной sRGB-энкод в шейдерах);
        // свопчейн (blit/rcas) — в target_format.
        let ldr = crate::resources::ldr_format_of(target_format);
        let FrameShaders {
            blit_shader,
            bloom_shader,
            cas_shader,
            composite_shader,
            dlaa_shader,
            smaa_shader,
            dof_shader,
            exposure_shader,
            flares_shader,
            taa_shader,
            ..
        } = shaders.clone();

        let composite_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("post composite"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_composite)],
            )),
            vertex: fullscreen_vertex_state(&composite_shader),
            fragment: Some(FragmentState {
                module: &composite_shader,
                entry_point: Some("fs_composite"),
                targets: &[Some(ColorTargetState {
                    format: ldr,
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

        let post_blit_targets = [Some(ColorTargetState {
            format: gbuffer_spec::light_buffer_format(),
            blend: None,
            write_mask: ColorWrites::ALL,
        })];

        let post_blit_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("sg post readback blit"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_blit)],
            )),
            vertex: fullscreen_vertex_state(&blit_shader),
            fragment: Some(FragmentState {
                module: &blit_shader,
                // Чистый passthrough: читает/пишет HDR-линейный свет
                // (fs_blit кодирует sRGB — только для LDR-вывода в свопчейн).
                entry_point: Some("fs_blit_linear"),
                targets: &post_blit_targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let blit_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("blit copy"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_blit)],
            )),
            vertex: fullscreen_vertex_state(&blit_shader),
            fragment: Some(FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_blit"),
                targets: &[Some(ColorTargetState {
                    format: target_format,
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

        let taa_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("taa resolve"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_taa)],
            )),
            vertex: fullscreen_vertex_state(&taa_shader),
            fragment: Some(FragmentState {
                module: &taa_shader,
                entry_point: Some("fs_taa"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::light_buffer_format(),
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

        // Bloom (Beautify): bright-pass + даунсемпл и прогрессивный апсемпл.
        // Таргеты — локальная переменная: с рантайн-форматом (вызов
        // light_buffer_format()) литерал массива теряет rvalue static
        // promotion и замыкание не может вернуть ссылку на временный.
        let bloom_targets = [Some(ColorTargetState {
            format: gbuffer_spec::light_buffer_format(),
            blend: None,
            write_mask: ColorWrites::ALL,
        })];
        let bloom_fragment = |entry: &'static str| FragmentState {
            module: &bloom_shader,
            entry_point: Some(entry),
            targets: &bloom_targets,
            compilation_options: Default::default(),
        };

        let bloom_down0_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("bloom down0"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_bloom)],
            )),
            vertex: fullscreen_vertex_state(&bloom_shader),
            fragment: Some(bloom_fragment("fs_bloom_down0")),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let bloom_down_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("bloom down"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_bloom)],
            )),
            vertex: fullscreen_vertex_state(&bloom_shader),
            fragment: Some(bloom_fragment("fs_bloom_down")),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let bloom_up_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("bloom up"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_bloom)],
            )),
            vertex: fullscreen_vertex_state(&bloom_shader),
            fragment: Some(bloom_fragment("fs_bloom_up")),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Автоэкспозиция (Beautify): compute-редукция средней яркости.
        let exposure_pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("eye adaptation"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_exposure)],
            )),
            module: &exposure_shader,
            entry_point: Some("cs_exposure"),
            compilation_options: Default::default(),
            cache: None,
        });

        // DoF v1 (Beautify «Blur»): CoC-размытие выхода TAA.
        let dof_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("dof"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_dof)],
            )),
            vertex: fullscreen_vertex_state(&dof_shader),
            fragment: Some(FragmentState {
                module: &dof_shader,
                entry_point: Some("fs_dof"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::light_buffer_format(),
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

        // DLAA (порт GShade DLAA.fx): edge пишет копию с силой края в
        // альфе (Rgba8Unorm — гамма-цвета без sRGB-декода), fuse возвращает
        // результат в intermediate (формат свопчейна, sRGB-энкод на записи).
        let dlaa_edge_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("dlaa edge"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_dlaa)],
            )),
            vertex: fullscreen_vertex_state(&dlaa_shader),
            fragment: Some(FragmentState {
                module: &dlaa_shader,
                entry_point: Some("fs_dlaa_edge"),
                targets: &[Some(ColorTargetState {
                    format: TextureFormat::Rgba8Unorm,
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

        let dlaa_fuse_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("dlaa fuse"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_dlaa)],
            )),
            vertex: fullscreen_vertex_state(&dlaa_shader),
            fragment: Some(FragmentState {
                module: &dlaa_shader,
                entry_point: Some("fs_dlaa_fuse"),
                targets: &[Some(ColorTargetState {
                    format: ldr,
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

        // SMAA 1x (порт SMAA.h v2.8): luma edge detection → smaa_edges
        // (Rgba8Unorm, битые флаги рёбер), blending weights (area/search LUT)
        // → smaa_weights (Rgba8Unorm), neighborhood blending → smaa_output
        // (формат свопчейна, sRGB-энкод на записи — CAS читает его вместо
        // intermediate).
        let smaa_edge_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("smaa edge"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_dlaa)],
            )),
            vertex: fullscreen_vertex_state(&smaa_shader),
            fragment: Some(FragmentState {
                module: &smaa_shader,
                entry_point: Some("fs_smaa_edge"),
                targets: &[Some(ColorTargetState {
                    format: TextureFormat::Rgba8Unorm,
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

        let smaa_weights_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("smaa weights"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_smaa_weights)],
            )),
            vertex: fullscreen_vertex_state(&smaa_shader),
            fragment: Some(FragmentState {
                module: &smaa_shader,
                entry_point: Some("fs_smaa_weights"),
                targets: &[Some(ColorTargetState {
                    format: TextureFormat::Rgba8Unorm,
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

        let smaa_blend_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("smaa blend"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_smaa_blend)],
            )),
            vertex: fullscreen_vertex_state(&smaa_shader),
            fragment: Some(FragmentState {
                module: &smaa_shader,
                entry_point: Some("fs_smaa_blend"),
                targets: &[Some(ColorTargetState {
                    format: ldr,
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

        // Lens flares (Beautify): anamorphic + sun ghosts/galo, ¼-res.
        let flares_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("lens flares"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_flares)],
            )),
            vertex: fullscreen_vertex_state(&flares_shader),
            fragment: Some(FragmentState {
                module: &flares_shader,
                entry_point: Some("fs_flares"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::light_buffer_format(),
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

        let cas_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("cas"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_cas)],
            )),
            vertex: fullscreen_vertex_state(&cas_shader),
            fragment: Some(FragmentState {
                module: &cas_shader,
                entry_point: Some("fs_cas"),
                targets: &[Some(ColorTargetState {
                    format: ldr,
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

        // FSR 1.0 (фаза 5): EASU (sharpened → upscaled) и RCAS (upscaled →
        // вывод). Оба в формате таргета; шарпénинг только при апскейле.
        let easu_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("fsr easu"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_easu)],
            )),
            vertex: fullscreen_vertex_state(&blit_shader),
            fragment: Some(FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_easu"),
                targets: &[Some(ColorTargetState {
                    format: ldr,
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

        let rcas_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("fsr rcas"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_rcas)],
            )),
            vertex: fullscreen_vertex_state(&blit_shader),
            fragment: Some(FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_rcas"),
                targets: &[Some(ColorTargetState {
                    format: target_format,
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

        // SSAA resolve (render_scale > 1): та же раскладка/группа, что у EASU
        // (frame + bgl_easu: sharpened + linear-сэмплер), другой вход.
        let downsample_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("ssaa downsample"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_easu)],
            )),
            vertex: fullscreen_vertex_state(&blit_shader),
            fragment: Some(FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_downsample"),
                targets: &[Some(ColorTargetState {
                    format: ldr,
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

        Self {
            composite_pipeline,
            post_blit_pipeline,
            blit_pipeline,
            taa_pipeline,
            bloom_down0_pipeline,
            bloom_down_pipeline,
            bloom_up_pipeline,
            exposure_pipeline,
            dof_pipeline,
            dlaa_edge_pipeline,
            dlaa_fuse_pipeline,
            smaa_edge_pipeline,
            smaa_weights_pipeline,
            smaa_blend_pipeline,
            flares_pipeline,
            cas_pipeline,
            easu_pipeline,
            rcas_pipeline,
            downsample_pipeline,
        }
    }
}
