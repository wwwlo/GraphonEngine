//! Оверлеи редактора: маска/контур выделения, сетка земли, вспышка поверхности (+буферы).
//! (этап R12: механический вынос из create_pipelines
//! без изменения логики).
use super::*;

pub(crate) struct EditorPipelines {
    pub(crate) selection_mask_pipeline: RenderPipeline,
    pub(crate) outline_edge_pipeline: RenderPipeline,
    pub(crate) grid_pipeline: RenderPipeline,
    pub(crate) grid_vertex_capacity: u64,
    pub(crate) grid_vertex_buffer: Buffer,
    pub(crate) surface_flash_pipeline: RenderPipeline,
    pub(crate) surface_flash_vertex_capacity: u64,
    pub(crate) surface_flash_vertex_buffer: Buffer,
}

impl EditorPipelines {
    pub(crate) fn create(device: &Device, layouts: &FrameLayouts, shaders: &FrameShaders) -> Self {
        let FrameLayouts {
            bgl_frame,
            bgl_geometry,
            bgl_surface_flash,
            bgl_outline_edge,
            ..
        } = layouts.clone();
        let FrameShaders {
            grid_shader,
            outline_shader,
            surface_flash_shader,
            ..
        } = shaders.clone();

        // Оверлей редактора (этап 3): инвертированный хулл выделенного
        // инстанса. Depth read-only (тест по готовой глубине, запись —
        // только в fogged), cull Front — рисуются задние грани расширенного
        // хулла = силуэт. Материалы инстансов не трогает (PT-сброс не нужен).
        // Контур выделения (Unity-стиль), шаг 1: заливка выделенных
        // инстансов в маску R8 по глубине сцены (read-only LessEqual,
        // cull нет — плоскости тоже дают силуэт).
        let selection_mask_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("editor selection mask"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &outline_shader,
                entry_point: Some("vs_selection_mask"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &outline_shader,
                entry_point: Some("fs_selection_mask"),
                targets: &[Some(ColorTargetState {
                    format: TextureFormat::R8Unorm,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: shaders.graphics_cache.get(),
        });

        // Шаг 2: fullscreen поиск края маски (крест Робертса) — оранжевый
        // контур ~2 px с мягкой альфой поверх кадра (fogged, до TAA).
        let outline_edge_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("editor outline edge"),
            layout: Some(&pipeline_layout(device, &[Some(&bgl_outline_edge)])),
            vertex: fullscreen_vertex_state(&outline_shader),
            fragment: Some(FragmentState {
                module: &outline_shader,
                entry_point: Some("fs_outline_edge"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::light_buffer_format(),
                    blend: Some(BlendState::ALPHA_BLENDING),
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

        // Сетка земли редактора (этап 24a): CPU-линии одним LineList-дро.
        // Blend поверх кадра (fogged), глубина read-only LessEqual — сетка
        // за геометрией скрыта. Материалы не трогает (PT-сброс не нужен).
        let grid_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("editor grid"),
            layout: Some(&pipeline_layout(device, &[Some(&bgl_frame)])),
            vertex: VertexState {
                module: &grid_shader,
                entry_point: Some("vs_grid"),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: 24,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &[
                        VertexAttribute {
                            offset: 0,
                            shader_location: 0,
                            format: VertexFormat::Float32x3,
                        },
                        VertexAttribute {
                            offset: 12,
                            shader_location: 1,
                            format: VertexFormat::Float32x3,
                        },
                    ],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &grid_shader,
                entry_point: Some("fs_grid"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::light_buffer_format(),
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                ..Default::default()
            },
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: shaders.graphics_cache.get(),
        });

        let grid_vertex_capacity: u64 = 256 * 1024; // f32 (1 МиБ)

        let grid_vertex_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("editor grid lines"),
            size: grid_vertex_capacity * 4,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // Вспышка поверхности (клик в «Поверхностях» инспектора): CPU-
        // треугольники локальных координат одним TriangleList-дро. Аддитив
        // в fogged (как свет в LightBuffer) — видна на любом альбедо;
        // глубина read-only LessEqual + bias: совпадает с полигонами меша
        // без z-fight. Начальная ёмкость — 1 МиБ f32, растёт по ассету.
        let surface_flash_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("surface flash"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_surface_flash)],
            )),
            vertex: VertexState {
                module: &surface_flash_shader,
                entry_point: Some("vs_surface_flash"),
                buffers: &[Some(VertexBufferLayout {
                    array_stride: 12,
                    step_mode: VertexStepMode::Vertex,
                    attributes: &[VertexAttribute {
                        offset: 0,
                        shader_location: 0,
                        format: VertexFormat::Float32x3,
                    }],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &surface_flash_shader,
                entry_point: Some("fs_surface_flash"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::light_buffer_format(),
                    // Аддитив по rgb (альфа кадра не трогаем) — как у света.
                    blend: Some(FrameResources::light_blend()),
                    write_mask: ColorWrites::RED | ColorWrites::GREEN | ColorWrites::BLUE,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::LessEqual),
                stencil: Default::default(),
                // Сдвиг к камере — в вершинном шейдере (−w·ε в клипе): bias
                // для float-глубины работает в сырых единицах глубины и
                // константой лишь уводит вспышку за поверхность.
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: shaders.graphics_cache.get(),
        });

        let surface_flash_vertex_capacity: u64 = 256 * 1024; // f32 (1 МиБ)

        let surface_flash_vertex_buffer = device.create_buffer(&BufferDescriptor {
            label: Some("surface flash verts"),
            size: surface_flash_vertex_capacity * 4,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            selection_mask_pipeline,
            outline_edge_pipeline,
            grid_pipeline,
            grid_vertex_capacity,
            grid_vertex_buffer,
            surface_flash_pipeline,
            surface_flash_vertex_capacity,
            surface_flash_vertex_buffer,
        }
    }
}
