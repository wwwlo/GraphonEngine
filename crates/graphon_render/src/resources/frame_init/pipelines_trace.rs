//! Трасса и куллинг: пирамида глубины, SSR (+фолбэк), path tracer, cull/shadow cull.
//! (этап R12: механический вынос из create_pipelines
//! без изменения логики).
use super::*;

pub(crate) struct TracePipelines {
    pub(crate) depth_pyramid_seed_pipeline: ComputePipeline,
    pub(crate) depth_pyramid_down_pipeline: ComputePipeline,
    pub(crate) ssr_pipeline: RenderPipeline,
    pub(crate) ssr_acc_pipeline: RenderPipeline,
    pub(crate) ssr_compact_pipeline: ComputePipeline,
    pub(crate) ssr_zero_pipeline: ComputePipeline,
    pub(crate) ssr_fallback_pipeline: RayPipeline<ComputePipeline>,
    pub(crate) pt_trace_pipeline: RayPipeline<ComputePipeline>,
    pub(crate) pt_resolve_pipeline: ComputePipeline,
    pub(crate) pt_filter_pipeline: ComputePipeline,
    pub(crate) pt_post_pipeline: ComputePipeline,
    pub(crate) cull_pipeline: ComputePipeline,
    pub(crate) cull_late_pipeline: ComputePipeline,
    pub(crate) graph_early_pipeline: ComputePipeline,
    pub(crate) graph_final_pipeline: ComputePipeline,
    pub(crate) shadow_cull_pipeline: ComputePipeline,
}

impl TracePipelines {
    pub(crate) fn create(device: &Device, layouts: &FrameLayouts, shaders: &FrameShaders) -> Self {
        let FrameLayouts {
            bgl_frame,
            bgl_frame_compute,
            bgl_cull_compute,
            bgl_shadow_cull,
            bgl_depth_pyramid_seed,
            bgl_depth_pyramid_down,
            bgl_ssr,
            bgl_ssr_acc,
            bgl_ssr_fallback,
            bgl_pt,
            bgl_pt_filter,
            bgl_pt_post,
            ..
        } = layouts.clone();
        let FrameShaders {
            cull_shader,
            shadow_cull_shader,
            pt_shader,
            ssr_fallback_shader,
            ssr_shader,
            ssr_acc_shader,
            ..
        } = shaders.clone();

        // Пирамида глубины (этап 34b): сид и max-даунсемпл 2×2; модуль общий,
        // лейауты разные (texture_depth_2d vs texture_2d<f32>).
        let depth_pyramid_shader = shader(
            device,
            "depth_pyramid.wgsl",
            include_str!("../../../../../shaders/depth_pyramid.wgsl"),
        );

        let depth_pyramid_seed_pipeline =
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some("depth pyramid seed"),
                layout: Some(&pipeline_layout(device, &[Some(&bgl_depth_pyramid_seed)])),
                module: &depth_pyramid_shader,
                entry_point: Some("cs_seed"),
                compilation_options: Default::default(),
                cache: None,
            });

        let depth_pyramid_down_pipeline =
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some("depth pyramid downsample"),
                layout: Some(&pipeline_layout(device, &[Some(&bgl_depth_pyramid_down)])),
                module: &depth_pyramid_shader,
                entry_point: Some("cs_downsample"),
                compilation_options: Default::default(),
                cache: None,
            });

        let ssr_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("ssr"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_ssr)],
            )),
            vertex: fullscreen_vertex_state(&ssr_shader),
            fragment: Some(FragmentState {
                module: &ssr_shader,
                entry_point: Some("fs_ssr"),
                targets: &[
                    Some(ColorTargetState {
                        // reflect — ВСЕГДА RGBA16F: storage-запись BVH-
                        // фолбэка (R11G11B10 storage не умеет), см.
                        // RenderTargets::new и bgl_ssr_fallback.
                        format: TextureFormat::Rgba16Float,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    }),
                    // Маска промахов для BVH-фолбэка (фаза 5c).
                    Some(ColorTargetState {
                        format: TextureFormat::R8Unorm,
                        blend: None,
                        write_mask: ColorWrites::RED,
                    }),
                ],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Темпоральный накопитель SSR (Этап 3 плана «аналог HDRP»):
        // reflect + light_buffer + история дельты → два таргета формата
        // цепочки света: location 0 — RGBA16F дельта (alpha = счётчик 1..3),
        // location 1 — композит scene + дельта (ssr_hist, потребители).
        let ssr_acc_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("ssr accumulate"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_ssr_acc)],
            )),
            vertex: fullscreen_vertex_state(&ssr_acc_shader),
            fragment: Some(FragmentState {
                module: &ssr_acc_shader,
                entry_point: Some("fs_ssr_accumulate"),
                targets: &[
                    Some(ColorTargetState {
                        format: TextureFormat::Rgba16Float,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    }),
                    Some(ColorTargetState {
                        format: gbuffer_spec::light_buffer_format(),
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
            cache: None,
        });

        // SSR-фолбэк (фаза 5c): компакция промахов и трасса по BVH.
        let ssr_compact_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("ssr compact"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame_compute), Some(&bgl_ssr_fallback)],
                )),
                module: ssr_fallback_shader.get(false),
                entry_point: Some("cs_compact"),
                compilation_options: Default::default(),
                cache: None,
            });

        let ssr_zero_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("ssr zero"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_ssr_fallback)],
            )),
            module: ssr_fallback_shader.get(false),
            entry_point: Some("cs_zero"),
            compilation_options: Default::default(),
            cache: None,
        });

        let ssr_fallback_pipeline = RayPipeline::compute(
            device,
            "ssr fallback",
            ssr_fallback_shader.clone(),
            pipeline_layout(
                device,
                &crate::raytracing::hardware::trace_layouts(
                    &bgl_frame_compute,
                    &bgl_ssr_fallback,
                    layouts.bgl_native_rt.as_ref(),
                ),
            ),
            "cs_fallback",
        );

        // Path tracer (фаза 5d, webray-style): прогрессивное накопление.
        // Структура Unigine: сэмпл-генератор и temporal-накопитель — два
        // пайплайна одной группы (cs_trace → pt_raw, cs_resolve → pt_display).
        let pt_trace_pipeline = RayPipeline::compute(
            device,
            "pathtrace trace",
            pt_shader.clone(),
            pipeline_layout(
                device,
                &crate::raytracing::hardware::trace_layouts(
                    &bgl_frame_compute,
                    &bgl_pt,
                    layouts.bgl_native_rt.as_ref(),
                ),
            ),
            "cs_trace",
        );

        let pt_resolve_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("pathtrace resolve"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame_compute), Some(&bgl_pt)],
                )),
                module: pt_shader.get(false),
                entry_point: Some("cs_resolve"),
                compilation_options: Default::default(),
                cache: None,
            });

        // Пространственный денойз свежего сэмпла (à-trous, порядок Unigine
        // «денойз → temporal»): между cs_trace и cs_resolve, 1–4 итерации.
        let pt_filter_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("pathtrace filter"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_pt_filter)],
            )),
            module: pt_shader.get(false),
            entry_point: Some("cs_filter"),
            compilation_options: Default::default(),
            cache: None,
        });

        let pt_post_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("pathtrace post"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_pt_post)],
            )),
            module: pt_shader.get(false),
            entry_point: Some("cs_filter_display"),
            compilation_options: Default::default(),
            cache: None,
        });

        // Куллинг (фаза 5): фрустум-компакция. Счётчики обнуляет CPU
        // (заголовок + аргументы перезаписываются каждый кадр) — cs_zero
        // больше не нужен.
        let cull_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("cull"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_cull_compute)],
            )),
            module: &cull_shader,
            entry_point: Some("cs_cull_early"),
            compilation_options: Default::default(),
            cache: None,
        });

        let cull_late_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("cull late"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame_compute), Some(&bgl_cull_compute)],
            )),
            module: &cull_shader,
            entry_point: Some("cs_cull_late"),
            compilation_options: Default::default(),
            cache: None,
        });

        let make_graph = |entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame_compute), Some(&bgl_cull_compute)],
                )),
                module: &cull_shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let graph_early_pipeline = make_graph("cs_graph_early");
        let graph_final_pipeline = make_graph("cs_graph_final");
        // Отсев кастеров теней (38c): та же атомарная компакция, что cs_cull,
        // но по объёмам теней (каскады CSM, с 38d грани точечных) и с фильтром
        // cast_shadows (38a, params2.w).
        let foliage_shadow_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("foliage shadow hierarchy mask input"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(16),
                    },
                    count: None,
                }],
            });
        let shadow_cull_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("shadow cull"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_shadow_cull), Some(&foliage_shadow_layout)],
                )),
                module: &shadow_cull_shader,
                entry_point: Some("cs_shadow_cull"),
                compilation_options: Default::default(),
                cache: None,
            });

        Self {
            depth_pyramid_seed_pipeline,
            depth_pyramid_down_pipeline,
            ssr_pipeline,
            ssr_acc_pipeline,
            ssr_compact_pipeline,
            ssr_zero_pipeline,
            ssr_fallback_pipeline,
            pt_trace_pipeline,
            pt_resolve_pipeline,
            pt_filter_pipeline,
            pt_post_pipeline,
            cull_pipeline,
            cull_late_pipeline,
            graph_early_pipeline,
            graph_final_pipeline,
            shadow_cull_pipeline,
        }
    }
}
