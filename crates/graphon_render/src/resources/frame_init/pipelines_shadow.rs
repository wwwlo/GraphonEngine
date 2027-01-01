//! Тени: CSM/point depth × обычный/скин, мягкие тени (марч, TAA, сепарабельный blur).
//! (этап R12: механический вынос из create_pipelines
//! без изменения логики).
use super::*;

pub(crate) struct ShadowPipelines {
    pub(crate) shadow_pipeline: PbrCullPipeline,
    pub(crate) shadow_skinned_pipeline: PbrCullPipeline,
    pub(crate) shadow_point_pipeline: RenderPipeline,
    pub(crate) shadow_point_skinned_pipeline: RenderPipeline,
    /// Теневые SG-пайплайны дефолтного тела (чистый sg_shadow.wgsl без
    /// кодогена = семантика fs_shadow по CPU-слотам): общий фолбэк бакетов
    /// вариантов без своего теневого модуля (Glass/Post/raw/free/битый).
    pub(crate) shadow_sg_default_pipeline: PbrCullPipeline,
    pub(crate) shadow_sg_default_skinned_pipeline: PbrCullPipeline,
    pub(crate) shadow_sg_default_point_pipeline: PbrCullPipeline,
    pub(crate) shadow_sg_default_point_skinned_pipeline: PbrCullPipeline,
    pub(crate) shadow_march_pipeline: RenderPipeline,
    pub(crate) shadow_taa_pipeline: RenderPipeline,
    pub(crate) shadow_blur_pipeline_h: RenderPipeline,
    pub(crate) shadow_blur_pipeline_v: RenderPipeline,
}

impl ShadowPipelines {
    pub(crate) fn create(device: &Device, layouts: &FrameLayouts, shaders: &FrameShaders) -> Self {
        let FrameLayouts {
            bgl_frame,
            bgl_geometry,
            bgl_shadow_vp,
            bgl_shadow_sg_vp,
            bgl_shadow_sg_geom,
            bgl_shadow_march,
            bgl_shadow_taa,
            bgl_shadow_blur,
            ..
        } = layouts.clone();
        let FrameShaders {
            shadow_blur_shader,
            shadow_march_shader,
            shadow_shader,
            sg_shadow_shader,
            shadow_taa_shader,
            ..
        } = shaders.clone();

        // --- Пайплайны -------------------------------------------------
        let shadow_pipeline = PbrCullPipeline::new(
            device,
            &RenderPipelineDescriptor {
                label: Some("shadow depth"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_shadow_vp), Some(&bgl_geometry)],
                )),
                vertex: VertexState {
                    module: &shadow_shader,
                    entry_point: Some("vs_shadow"),
                    buffers: &[Some(vertex_layout())],
                    compilation_options: Default::default(),
                },
                // Фрагментная стадия (срез альфы, листва): depth-only запись
                // остаётся, цветовых целей нет.
                fragment: Some(FragmentState {
                    module: &shadow_shader,
                    entry_point: Some("fs_shadow"),
                    targets: &[],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: Some(DepthStencilState {
                    format: gbuffer_spec::DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: shaders.graphics_cache.get(),
            },
        );

        // Скин-вариант shadow (этап 13c): + вторая vertex-запись, вход
        // vs_shadow_skinned (JOINTS/WEIGHTS, палитра в bgl_geometry@2).
        let shadow_skinned_pipeline = PbrCullPipeline::new(
            device,
            &RenderPipelineDescriptor {
                label: Some("shadow depth skinned"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_shadow_vp), Some(&bgl_geometry)],
                )),
                vertex: VertexState {
                    module: &shadow_shader,
                    entry_point: Some("vs_shadow_skinned"),
                    buffers: &[Some(vertex_layout()), Some(skin_layout())],
                    compilation_options: Default::default(),
                },
                // Фрагментная стадия (срез альфы, листва): depth-only запись
                // остаётся, цветовых целей нет.
                fragment: Some(FragmentState {
                    module: &shadow_shader,
                    entry_point: Some("fs_shadow"),
                    targets: &[],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: Some(DepthStencilState {
                    format: gbuffer_spec::DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: shaders.graphics_cache.get(),
            },
        );

        // Грани точечных (38d): те же BGL, линейная дистанция пишется
        // отдельным fs_point_shadow через @builtin(frag_depth).
        let shadow_point_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("point shadow depth"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_shadow_vp), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &shadow_shader,
                entry_point: Some("vs_point_shadow"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            // Точная линейная дистанция пишется во fragment через frag_depth.
            fragment: Some(FragmentState {
                module: &shadow_shader,
                entry_point: Some("fs_point_shadow"),
                targets: &[],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: shaders.graphics_cache.get(),
        });

        // Скин-вариант граней (JOINTS/WEIGHTS второй записью).
        let shadow_point_skinned_pipeline =
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("point shadow depth skinned"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_shadow_vp), Some(&bgl_geometry)],
                )),
                vertex: VertexState {
                    module: &shadow_shader,
                    entry_point: Some("vs_point_shadow_skinned"),
                    buffers: &[Some(vertex_layout()), Some(skin_layout())],
                    compilation_options: Default::default(),
                },
                // Точная линейная дистанция пишется во fragment через frag_depth.
                fragment: Some(FragmentState {
                    module: &shadow_shader,
                    entry_point: Some("fs_point_shadow"),
                    targets: &[],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: Some(DepthStencilState {
                    format: gbuffer_spec::DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: shaders.graphics_cache.get(),
            });

        // Мягкие тени Tiny Glade (фаза 5b): марч по атласу и накопление.
        let shadow_r8 = || {
            Some(ColorTargetState {
                format: TextureFormat::R8Unorm,
                blend: None,
                write_mask: ColorWrites::ALL,
            })
        };

        let shadow_march_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("shadow march"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_shadow_march)],
            )),
            vertex: fullscreen_vertex_state(&shadow_march_shader),
            fragment: Some(FragmentState {
                module: &shadow_march_shader,
                entry_point: Some("fs_march"),
                targets: &[shadow_r8()],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: shaders.graphics_cache.get(),
        });

        let shadow_taa_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("shadow taa"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_shadow_taa)],
            )),
            vertex: fullscreen_vertex_state(&shadow_taa_shader),
            fragment: Some(FragmentState {
                module: &shadow_taa_shader,
                entry_point: Some("fs_resolve"),
                targets: &[shadow_r8()],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: shaders.graphics_cache.get(),
        });

        // Blur поля видимости теней: сепарабельный H/V над R8 (vis/tmp).
        let make_blur_pipeline = |label: &str, entry: &str| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_shadow_blur)],
                )),
                vertex: fullscreen_vertex_state(&shadow_blur_shader),
                fragment: Some(FragmentState {
                    module: &shadow_blur_shader,
                    entry_point: Some(entry),
                    targets: &[shadow_r8()],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: shaders.graphics_cache.get(),
            })
        };

        let shadow_blur_pipeline_h = make_blur_pipeline("shadow blur h", "fs_blur_h");

        let shadow_blur_pipeline_v = make_blur_pipeline("shadow blur v", "fs_blur_v");

        // Теневые SG-пайплайны дефолтного тела: чистый sg_shadow.wgsl
        // (маркеры не тронуты — дефолтное тело = альфа слота текстуры,
        // бит-в-бит семантика fs_shadow, но по CPU-слотам бакетов).
        // Растер — как у обычного shadow-пайплайна (без куллинга).
        let sg_default_layout = pipeline_layout(
            device,
            &[Some(&bgl_shadow_sg_vp), Some(&bgl_shadow_sg_geom)],
        );
        let sg_default_static = [Some(vertex_layout())];
        let sg_default_skinned = [Some(vertex_layout()), Some(skin_layout())];
        let make_sg_default = |label: &str, vertex: &str, fragment: &str, skinned: bool| {
            PbrCullPipeline::new(
                device,
                &RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&sg_default_layout),
                    vertex: VertexState {
                        module: &sg_shadow_shader,
                        entry_point: Some(vertex),
                        buffers: if skinned {
                            &sg_default_skinned[..]
                        } else {
                            &sg_default_static[..]
                        },
                        compilation_options: Default::default(),
                    },
                    fragment: Some(FragmentState {
                        module: &sg_shadow_shader,
                        entry_point: Some(fragment),
                        targets: &[],
                        compilation_options: Default::default(),
                    }),
                    primitive: PrimitiveState::default(),
                    depth_stencil: Some(DepthStencilState {
                        format: gbuffer_spec::DEPTH_FORMAT,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(CompareFunction::Less),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: MultisampleState::default(),
                    multiview_mask: None,
                    cache: shaders.graphics_cache.get(),
                },
            )
        };
        let shadow_sg_default_pipeline =
            make_sg_default("shadow sg default", "vs_sg_shadow", "fs_sg_shadow", false);
        let shadow_sg_default_skinned_pipeline = make_sg_default(
            "shadow sg default skinned",
            "vs_sg_shadow_skinned",
            "fs_sg_shadow",
            true,
        );
        let shadow_sg_default_point_pipeline = make_sg_default(
            "shadow sg default point",
            "vs_sg_point_shadow",
            "fs_sg_point_shadow",
            false,
        );
        let shadow_sg_default_point_skinned_pipeline = make_sg_default(
            "shadow sg default point skinned",
            "vs_sg_point_shadow_skinned",
            "fs_sg_point_shadow",
            true,
        );

        Self {
            shadow_pipeline,
            shadow_skinned_pipeline,
            shadow_point_pipeline,
            shadow_point_skinned_pipeline,
            shadow_sg_default_pipeline,
            shadow_sg_default_skinned_pipeline,
            shadow_sg_default_point_pipeline,
            shadow_sg_default_point_skinned_pipeline,
            shadow_march_pipeline,
            shadow_taa_pipeline,
            shadow_blur_pipeline_h,
            shadow_blur_pipeline_v,
        }
    }
}
