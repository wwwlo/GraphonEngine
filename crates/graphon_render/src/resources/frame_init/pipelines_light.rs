//! Свет и туман: deferred light, небо, fog scatter/apply, GTAO, GI, indirect, копия scene_color.
//! (этап R12: механический вынос из create_pipelines
//! без изменения логики).
use super::*;

const LIGHT_WGSL: &str = include_str!("../../../../../shaders/light.wgsl");

fn prelit_source() -> String {
    const MARKER: &str = "//%FORWARD_PRELIT_SKIP%";
    // Only the optional stage may skip authored shading. The single-entry
    // public stock WGSL is also the source of the Free Light graph importer.
    assert_eq!(LIGHT_WGSL.matches(MARKER).count(), 1);
    LIGHT_WGSL.replace(MARKER, "if g2.b * 2.0 >= 0.25 { return vec4f(0.0); }")
}

/// Reuse the stock layout; build the specialized module and PSO only on its
/// first certified frame. Disabled configurations compile only the ordinary
/// shader, whose public single entry point remains importable as Free Light.
pub(crate) struct PrelitLightPipeline {
    device: Device,
    layout: wgpu::PipelineLayout,
    optional: std::sync::OnceLock<RenderPipeline>,
}

impl PrelitLightPipeline {
    pub(crate) fn get(&self) -> &RenderPipeline {
        self.optional.get_or_init(|| {
            let specialized = shader(&self.device, "deferred light prelit Fill", &prelit_source());
            self.build(&specialized, "deferred light prelit Fill")
        })
    }

    fn build(&self, module: &wgpu::ShaderModule, label: &'static str) -> RenderPipeline {
        self.device
            .create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&self.layout),
                vertex: fullscreen_vertex_state(module),
                fragment: Some(FragmentState {
                    module,
                    entry_point: Some("fs_deferred_light"),
                    targets: &[Some(ColorTargetState {
                        format: gbuffer_spec::light_buffer_format(),
                        blend: Some(FrameResources::light_blend()),
                        write_mask: ColorWrites::RED | ColorWrites::GREEN | ColorWrites::BLUE,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
    }
}

pub(crate) struct LightPipelines {
    pub(crate) light_pipeline: RenderPipeline,
    pub(crate) prelit_light_pipeline: PrelitLightPipeline,
    pub(crate) sky_pipeline: RenderPipeline,
    pub(crate) probe_sky_pipeline: RenderPipeline,
    /// Бейк спекулярного IBL (план отражений, Этап 1): префильтр кубмапы
    /// окружения + BRDF LUT — два entry модуля env_spec_bake.wgsl.
    pub(crate) env_spec_pipeline: ComputePipeline,
    pub(crate) env_spec_brdf_pipeline: ComputePipeline,
    pub(crate) fog_scatter_pipeline: ComputePipeline,
    pub(crate) fog_apply_pipeline: RenderPipeline,
    pub(crate) gtao_main_pipeline: RayPipeline<ComputePipeline>,
    pub(crate) gtao_denoise_pipeline: ComputePipeline,
    pub(crate) gtao_denoise_final_pipeline: ComputePipeline,
    pub(crate) sao_pipeline: RenderPipeline,
    pub(crate) sao_blur_v_pipeline: RenderPipeline,
    pub(crate) sao_blur_h_pipeline: RenderPipeline,
    pub(crate) gi_world_trace_pipeline: RayPipeline<RenderPipeline>,
    pub(crate) gi_trace_pipeline: RayPipeline<RenderPipeline>,
    pub(crate) gi_directional_trace_pipeline: RayPipeline<RenderPipeline>,
    pub(crate) gi_apply_pipeline: RenderPipeline,
    pub(crate) indirect_apply_pipeline: RenderPipeline,
    pub(crate) scene_color_copy_pipeline: RenderPipeline,
    /// Даунсэмпл мип-цепочек scene_color/gi_applied (размытие проб стекла
    /// по roughness): fs_blit_linear с вью-источника = один уровень цепочки.
    pub(crate) mip_blit_pipeline: RenderPipeline,
    pub(crate) planar_mip_blit_pipeline: RenderPipeline,
}

impl LightPipelines {
    pub(crate) fn create(device: &Device, layouts: &FrameLayouts, shaders: &FrameShaders) -> Self {
        let FrameLayouts {
            bgl_frame,
            bgl_frame_compute,
            bgl_light,
            bgl_sky,
            bgl_env_spec,
            bgl_blit,
            bgl_gtao_main,
            bgl_gtao_denoise,
            bgl_sao,
            bgl_sao_blur,
            bgl_fog_scatter,
            bgl_fog_apply,
            bgl_gi_trace,
            bgl_gi_apply,
            bgl_indirect_apply,
            ..
        } = layouts.clone();
        let FrameShaders {
            blit_shader,
            fog_apply_shader,
            fog_scatter_shader,
            env_spec_shader,
            gi_apply_shader,
            gi_trace_shader,
            indirect_apply_shader,
            light_shader,
            sky_shader,
            gtao_shader,
            sao_shader,
            ..
        } = shaders.clone();

        // Свет копится аддитивно в LightBuffer, где уже лежит emissive (Flax).
        let additive = FrameResources::light_blend();

        let prelit_light_pipeline = PrelitLightPipeline {
            device: device.clone(),
            layout: pipeline_layout(device, &[Some(&bgl_frame), Some(&bgl_light)]),
            optional: Default::default(),
        };
        let light_pipeline = prelit_light_pipeline.build(&light_shader, "deferred light");

        let make_sky = |probe: bool| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(if probe { "probe sky" } else { "sky" }),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_sky)],
                )),
                vertex: fullscreen_vertex_state(&sky_shader),
                fragment: Some(FragmentState {
                    module: &sky_shader,
                    entry_point: Some(if probe { "fs_probe_sky" } else { "fs_sky" }),
                    targets: &[Some(ColorTargetState {
                        format: if probe {
                            REFLECTION_CAPTURE_FORMAT
                        } else {
                            gbuffer_spec::light_buffer_format()
                        },
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: probe.then_some(DepthStencilState {
                    format: gbuffer_spec::DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(CompareFunction::Always),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: shaders.graphics_cache.get(),
            })
        };
        let sky_pipeline = make_sky(false);
        let probe_sky_pipeline = make_sky(true);

        // Бейк спекулярного IBL: префильтр кубмапы окружения (диспетч:
        // 128²/64 × 6 граней × 8 мипов) и BRDF LUT (64²). Перебейк — по
        // хэшу неба в пассе env_spec; здесь пайплайны статичны.
        let env_spec_layout =
            pipeline_layout(device, &[Some(&bgl_frame_compute), Some(&bgl_env_spec)]);
        let env_spec_pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("env spec bake"),
            layout: Some(&env_spec_layout),
            module: &env_spec_shader,
            entry_point: Some("cs_env_spec"),
            compilation_options: Default::default(),
            cache: shaders.graphics_cache.get(),
        });
        let env_spec_brdf_pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("env spec brdf lut"),
            layout: Some(&env_spec_layout),
            module: &env_spec_shader,
            entry_point: Some("cs_brdf_lut"),
            compilation_options: Default::default(),
            cache: shaders.graphics_cache.get(),
        });

        // GTAO (XeGTAO-подобный, compute): интеграл + две итерации денойза.
        let gtao_main_pipeline = RayPipeline::compute(
            device,
            "gtao main",
            gtao_shader.clone(),
            pipeline_layout(
                device,
                &crate::raytracing::hardware::trace_layouts(
                    &bgl_frame_compute,
                    &bgl_gtao_main,
                    layouts.bgl_native_rt.as_ref(),
                ),
            ),
            "cs_main",
        );

        let gtao_denoise_pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("gtao denoise"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_gtao_denoise)],
            )),
            module: gtao_shader.filter_module(),
            entry_point: Some("cs_denoise"),
            compilation_options: Default::default(),
            cache: shaders.graphics_cache.get(),
        });

        let gtao_denoise_final_pipeline =
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some("gtao denoise final"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame_compute), Some(&bgl_gtao_denoise)],
                )),
                module: gtao_shader.filter_module(),
                entry_point: Some("cs_denoise_final"),
                compilation_options: Default::default(),
                cache: shaders.graphics_cache.get(),
            });

        // SAO (второй AO, порт GShade AO_SAO): расчёт + сепарабельный блюр.
        // Фрагментные фуллскрин-пассы — нормали из производных позиции.
        let sao_fragment = |entry: &'static str| FragmentState {
            module: &sao_shader,
            entry_point: Some(entry),
            targets: &[Some(ColorTargetState {
                format: TextureFormat::Rgba8Unorm,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        };

        let sao_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("sao main"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_sao)],
            )),
            vertex: fullscreen_vertex_state(&sao_shader),
            fragment: Some(sao_fragment("fs_sao")),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: shaders.graphics_cache.get(),
        });

        let sao_blur_v_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("sao blur v"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_sao_blur)],
            )),
            vertex: fullscreen_vertex_state(&sao_shader),
            fragment: Some(sao_fragment("fs_blur_v")),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: shaders.graphics_cache.get(),
        });

        let sao_blur_h_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("sao blur h"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_sao_blur)],
            )),
            vertex: fullscreen_vertex_state(&sao_shader),
            fragment: Some(sao_fragment("fs_blur_h")),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: shaders.graphics_cache.get(),
        });

        let fog_scatter_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("fog scatter"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame_compute), Some(&bgl_fog_scatter)],
                )),
                module: &fog_scatter_shader,
                entry_point: Some("cs_froxel"),
                compilation_options: Default::default(),
                cache: shaders.graphics_cache.get(),
            });

        let fog_apply_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("fog apply"),
            layout: Some(&pipeline_layout(
                device,
                &[
                    Some(&bgl_frame),
                    Some(&bgl_fog_apply),
                    Some(&crate::passes::atmosphere::aerial_layout(device)),
                ],
            )),
            vertex: fullscreen_vertex_state(&fog_apply_shader),
            fragment: Some(FragmentState {
                module: &fog_apply_shader,
                entry_point: Some("fs_fog_apply"),
                targets: &[
                    Some(ColorTargetState {
                        format: gbuffer_spec::light_buffer_format(),
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    }),
                    Some(ColorTargetState {
                        format: TextureFormat::R8Unorm,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    }),
                ],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: shaders.graphics_cache.get(),
        });

        // Непрямое освещение (фаза 5e): аддитивное применение накопленного
        // терма к LightBuffer — тот же аддитивный блендинг, что у deferred_light.
        let indirect_apply_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("indirect apply"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_indirect_apply)],
            )),
            vertex: fullscreen_vertex_state(&indirect_apply_shader),
            fragment: Some(FragmentState {
                module: &indirect_apply_shader,
                entry_point: Some("fs_indirect_apply"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::light_buffer_format(),
                    blend: Some(additive),
                    write_mask: ColorWrites::RED | ColorWrites::GREEN | ColorWrites::BLUE,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: shaders.graphics_cache.get(),
        });

        // HDR-копия fogged → scene_color для стекла: только linear passthrough.
        // fs_blit здесь запрещён: он делает sRGB decode, clamp и UI composite
        // для swapchain, из-за чего прозрачность затемняет весь HDR-фон.
        let scene_color_copy_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("scene color copy"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_blit)],
            )),
            vertex: fullscreen_vertex_state(&blit_shader),
            fragment: Some(FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_blit_linear"),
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
            cache: shaders.graphics_cache.get(),
        });

        // Даунсэмпл мип-цепочек экранных текстур (scene_color/gi_applied):
        // тот же HDR-пасsthrough fs_blit_linear, что и у копии сцены, но
        // вью-источник = предыдущий уровень цепочки (один мип) — билинейный
        // сэмпл с тексельных центров даёт ровно box 2×2 на уровень.
        let make_mip_blit = |label, format| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_blit)],
                )),
                vertex: fullscreen_vertex_state(&blit_shader),
                fragment: Some(FragmentState {
                    module: &blit_shader,
                    entry_point: Some("fs_blit_linear"),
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
                cache: shaders.graphics_cache.get(),
            })
        };
        let main_hdr_format = gbuffer_spec::light_buffer_format();
        let mip_blit_pipeline = make_mip_blit("mip blit", main_hdr_format);
        let planar_mip_blit_pipeline = if main_hdr_format == REFLECTION_CAPTURE_FORMAT {
            mip_blit_pipeline.clone()
        } else {
            make_mip_blit("planar mip blit", REFLECTION_CAPTURE_FORMAT)
        };

        let gi_layout = pipeline_layout(
            device,
            &crate::raytracing::hardware::trace_layouts(
                &bgl_frame,
                &bgl_gi_trace,
                layouts.bgl_native_rt.as_ref(),
            ),
        );
        let gi_trace_pipeline = RayPipeline::fullscreen(
            device,
            "gi trace",
            gi_trace_shader.clone(),
            gi_layout.clone(),
            "fs_gi_trace",
            &[gbuffer_spec::GI_FORMAT],
        );
        let gi_world_trace_pipeline = RayPipeline::fullscreen(
            device,
            "gi trace world cascade",
            gi_trace_shader.clone(),
            gi_layout.clone(),
            "fs_gi_trace",
            &[gbuffer_spec::GI_FORMAT],
        );
        let mut sh_formats = vec![
            crate::resources::directional_sh::GI_SH_FORMAT;
            crate::resources::directional_sh::GI_SH_COEFFICIENTS
        ];
        sh_formats.push(gbuffer_spec::GI_FORMAT);
        let gi_directional_trace_pipeline = RayPipeline::fullscreen(
            device,
            "gi trace directional",
            gi_trace_shader,
            gi_layout,
            "fs_gi_trace_directional",
            &sh_formats,
        );

        let gi_apply_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("gi apply"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_gi_apply)],
            )),
            vertex: fullscreen_vertex_state(&gi_apply_shader),
            fragment: Some(FragmentState {
                module: &gi_apply_shader,
                entry_point: Some("fs_gi_apply"),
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
            cache: shaders.graphics_cache.get(),
        });

        Self {
            light_pipeline,
            prelit_light_pipeline,
            sky_pipeline,
            probe_sky_pipeline,
            env_spec_pipeline,
            env_spec_brdf_pipeline,
            fog_scatter_pipeline,
            fog_apply_pipeline,
            gtao_main_pipeline,
            gtao_denoise_pipeline,
            gtao_denoise_final_pipeline,
            sao_pipeline,
            sao_blur_v_pipeline,
            sao_blur_h_pipeline,
            gi_world_trace_pipeline,
            gi_trace_pipeline,
            gi_directional_trace_pipeline,
            gi_apply_pipeline,
            indirect_apply_pipeline,
            scene_color_copy_pipeline,
            mip_blit_pipeline,
            planar_mip_blit_pipeline,
        }
    }
}
