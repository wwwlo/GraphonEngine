//! Геометрия мешей: gbuffer (+скин/override/wireframe/overdraw), декали, стекло, частицы.
//! (этап R12: механический вынос из create_pipelines
//! без изменения логики).
use super::*;

pub(crate) struct GeometryPipelines {
    pub(crate) gbuffer_pipeline: RenderPipeline,
    pub(crate) gbuffer_skinned_pipeline: RenderPipeline,
    /// Z-prepass (depth_prepass): depth-only силуэт gbuffer — тот же
    /// mesh.wgsl с entry fs_prepass (альфа-срез, без MRT-записей).
    /// Пишут rt.depth перед gbuffer; глубина чистая — Less.
    pub(crate) prepass_pipeline: RenderPipeline,
    pub(crate) prepass_skinned_pipeline: RenderPipeline,
    /// Masked-заливка непрозрачного forward (регион Forward): та же
    /// mesh.wgsl, пишутся depth/velocity/mask + gbuffer1 (нормаль листвы
    /// для GTAO/normal-offset марша/TAA, Э2 v2; см.
    /// gbuffer_fill_target_states_normals в resources.rs).
    pub(crate) gbuffer_fill_pipeline: RenderPipeline,
    pub(crate) gbuffer_fill_skinned_pipeline: RenderPipeline,
    /// Forward-пасс (forward_lit): shading во фрагменте поверх gi_applied.
    pub(crate) forward_lit_pipeline: RenderPipeline,
    pub(crate) forward_lit_skinned_pipeline: RenderPipeline,
    /// Planar reflections (Этап 5): зеркальные варианты forward_lit
    /// (перевёрнутый cull — зеркальная камера несобственная).
    pub(crate) planar_lit_pipeline: RenderPipeline,
    pub(crate) planar_lit_skinned_pipeline: RenderPipeline,
    pub(crate) debug_override_pipeline: RenderPipeline,
    pub(crate) debug_override_skinned_pipeline: RenderPipeline,
    pub(crate) debug_wireframe_pipeline: RenderPipeline,
    pub(crate) debug_wireframe_skinned_pipeline: RenderPipeline,
    pub(crate) debug_overdraw_pipeline: RenderPipeline,
    pub(crate) debug_overdraw_skinned_pipeline: RenderPipeline,
    pub(crate) decal_pipeline: RenderPipeline,
    pub(crate) glass_pipeline: RenderPipeline,
    /// Depth-only стекла (glass-depth): vs_glass без фрагмента, пишет
    /// rt.depth_merged (стекло в depth для SSR/GTAO/DOF/outline).
    pub(crate) glass_depth_pipeline: RenderPipeline,
    pub(crate) particle_pipeline_additive: RenderPipeline,
    pub(crate) particle_pipeline_alpha: RenderPipeline,
}

impl GeometryPipelines {
    pub(crate) fn create(
        device: &Device,
        layouts: &FrameLayouts,
        shaders: &FrameShaders,
        normals_mode: gbuffer_spec::NormalsMode,
    ) -> Self {
        let FrameLayouts {
            bgl_frame,
            bgl_geometry,
            bgl_decal,
            bgl_forward_light,
            bgl_glass,
            bgl_particles,
            bgl_fade,
            ..
        } = layouts.clone();
        let FrameShaders {
            decal_shader,
            glass_shader,
            mesh_forward_shader,
            mesh_shader,
            particle_shader,
            ..
        } = shaders.clone();

        let gbuffer_targets = gbuffer_target_states(normals_mode);
        let gbuffer_fill_targets = gbuffer_fill_target_states_normals(normals_mode);

        let gbuffer_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("gbuffer"),
            // Третья группа — bgl_fade (mesh blend): копия prepass-глубины
            // для depth-fade в fs_gbuffer; пасс биндит fade_group один раз.
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry), Some(&bgl_fade)],
            )),
            vertex: VertexState {
                module: &mesh_shader,
                entry_point: Some("vs_mesh"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &mesh_shader,
                entry_point: Some("fs_gbuffer"),
                targets: &gbuffer_targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                // LessEqual (Z-prepass): фрагменты с глубиной, уже лёгшей в
                // depth_prepass, проходят и перезаписывают ту же величину —
                // результат бит-в-бит прежний; без prepass равной глубины
                // от разных поверхностей вне coplanar-файтинга нет.
                depth_compare: Some(CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Скин-варианты (этап 13c): vs_mesh_skinned с JOINTS/WEIGHTS.
        let gbuffer_skinned_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("gbuffer skinned"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry), Some(&bgl_fade)],
            )),
            vertex: VertexState {
                module: &mesh_shader,
                entry_point: Some("vs_mesh_skinned"),
                buffers: &[Some(vertex_layout()), Some(skin_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &mesh_shader,
                entry_point: Some("fs_gbuffer"),
                targets: &gbuffer_targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                // LessEqual — по той же причине, что у нормального gbuffer.
                depth_compare: Some(CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Z-prepass (depth_prepass): тот же vertex-вход gbuffer + entry
        // fs_prepass (только альфа-срез, цветовых таргетов нет — глубина
        // пишется fixed-function). Силуэт бит-в-бит gbuffer (общие хелперы
        // alpha_lod_floor/alpha_cut). Глубина чистая — Less достаточно.
        let prepass_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("depth prepass"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &mesh_shader,
                entry_point: Some("vs_mesh"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &mesh_shader,
                entry_point: Some("fs_prepass"),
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
            cache: None,
        });
        let prepass_skinned_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("depth prepass skinned"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &mesh_shader,
                entry_point: Some("vs_mesh_skinned"),
                buffers: &[Some(vertex_layout()), Some(skin_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &mesh_shader,
                entry_point: Some("fs_prepass"),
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
            cache: None,
        });
        // инстансы render_path=Forward рисуются здесь вторым проходом того же
        // gbuffer-пасса — глубина/velocity/mask обязаны лечь ДО shadow_march/
        // GTAO/TAA. Форматы таргетов те же (подпись пасса), write_mask пустой
        // на цветных — deferred под ними посчитает мусор, forward перезапишет.
        let fill_depth = || {
            DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                // LessEqual — по той же причине, что у gbuffer выше.
                depth_compare: Some(CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }
        };
        let gbuffer_fill_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("gbuffer fill (forward)"),
            // Fill рисует fs_gbuffer (mesh.wgsl) — ему нужна группа fade
            // (mesh blend): заливка depth/velocity/mask обязана повторять
            // fade-срез lit-прохода, иначе контур разойдётся с цветом.
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry), Some(&bgl_fade)],
            )),
            vertex: VertexState {
                module: &mesh_shader,
                entry_point: Some("vs_mesh"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &mesh_shader,
                entry_point: Some("fs_gbuffer"),
                targets: &gbuffer_fill_targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(fill_depth()),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let gbuffer_fill_skinned_pipeline =
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("gbuffer fill (forward) skinned"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_geometry), Some(&bgl_fade)],
                )),
                vertex: VertexState {
                    module: &mesh_shader,
                    entry_point: Some("vs_mesh_skinned"),
                    buffers: &[Some(vertex_layout()), Some(skin_layout())],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &mesh_shader,
                    entry_point: Some("fs_gbuffer"),
                    targets: &gbuffer_fill_targets,
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: Some(fill_depth()),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        // Forward-пасс (forward_lit): непрозрачный forward — shading во
        // фрагменте (shading.wgsl) поверх gi_applied. Глубина read-only,
        // LessEqual: заливка gbuffer уже записала точную глубину инстансов.
        let fwd_targets = [Some(ColorTargetState {
            format: gbuffer_spec::light_buffer_format(),
            blend: None,
            write_mask: ColorWrites::ALL,
        })];
        let fwd_depth = DepthStencilState {
            format: gbuffer_spec::DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        };
        let forward_lit_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("forward lit"),
            // Четвёртая группа — bgl_fade (mesh blend): fs_forward сэмплирует
            // копию prepass-глубины; пасс биндит fade_group один раз.
            layout: Some(&pipeline_layout(
                device,
                &[
                    Some(&bgl_frame),
                    Some(&bgl_forward_light),
                    Some(&bgl_geometry),
                    Some(&bgl_fade),
                ],
            )),
            vertex: VertexState {
                module: &mesh_forward_shader,
                entry_point: Some("vs_mesh"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &mesh_forward_shader,
                entry_point: Some("fs_forward"),
                targets: &fwd_targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(fwd_depth.clone()),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let forward_lit_skinned_pipeline =
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("forward lit skinned"),
                layout: Some(&pipeline_layout(
                    device,
                    &[
                        Some(&bgl_frame),
                        Some(&bgl_forward_light),
                        Some(&bgl_geometry),
                        Some(&bgl_fade),
                    ],
                )),
                vertex: VertexState {
                    module: &mesh_forward_shader,
                    entry_point: Some("vs_mesh_skinned"),
                    buffers: &[Some(vertex_layout()), Some(skin_layout())],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &mesh_forward_shader,
                    entry_point: Some("fs_forward"),
                    targets: &fwd_targets,
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: Some(fwd_depth),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        // Planar reflections (Этап 5): зеркальные варианты forward_lit.
        // Зеркальная камера несобственная (W' = R·W, det < 0) — обмотка
        // треугольников перевёрнута, cull флипаем. Таргет — Rgba16Float
        // планарного буфера.
        let planar_targets = &[Some(ColorTargetState {
            format: TextureFormat::Rgba16Float,
            blend: None,
            write_mask: ColorWrites::ALL,
        })];
        let planar_primitive = PrimitiveState {
            cull_mode: Some(wgpu::Face::Front),
            ..PrimitiveState::default()
        };
        let mk_planar_depth = || DepthStencilState {
            format: gbuffer_spec::DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        };
        let planar_lit_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("planar reflection"),
            layout: Some(&pipeline_layout(
                device,
                &[
                    Some(&bgl_frame),
                    Some(&bgl_forward_light),
                    Some(&bgl_geometry),
                ],
            )),
            vertex: VertexState {
                module: &mesh_forward_shader,
                entry_point: Some("vs_mesh"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &mesh_forward_shader,
                // Без mesh blend: fade_depth снята с главной камеры — в
                // зеркале она дала бы мусорный fade (см. mesh_forward.wgsl).
                entry_point: Some("fs_forward_planar"),
                targets: planar_targets,
                compilation_options: Default::default(),
            }),
            primitive: planar_primitive,
            depth_stencil: Some(mk_planar_depth()),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let planar_lit_skinned_pipeline =
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("planar reflection skinned"),
                layout: Some(&pipeline_layout(
                    device,
                    &[
                        Some(&bgl_frame),
                        Some(&bgl_forward_light),
                        Some(&bgl_geometry),
                    ],
                )),
                vertex: VertexState {
                    module: &mesh_forward_shader,
                    entry_point: Some("vs_mesh_skinned"),
                    buffers: &[Some(vertex_layout()), Some(skin_layout())],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &mesh_forward_shader,
                    entry_point: Some("fs_forward_planar"),
                    targets: planar_targets,
                    compilation_options: Default::default(),
                }),
                primitive: planar_primitive,
                depth_stencil: Some(mk_planar_depth()),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        // Material override (этап 34c): та же геометрия, что у gbuffer, но
        // атрибут режима пишется прямо в LightBuffer (свет-стадии скипнуты).
        let debug_override_shader = shader(
            device,
            "debug_override.wgsl",
            include_str!("../../../../../shaders/debug_override.wgsl"),
        );

        let debug_override_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("debug override"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &debug_override_shader,
                entry_point: Some("vs_override"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &debug_override_shader,
                entry_point: Some("fs_override"),
                targets: &gbuffer_targets,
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
            cache: None,
        });

        let debug_override_skinned_pipeline =
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("debug override skinned"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_geometry)],
                )),
                vertex: VertexState {
                    module: &debug_override_shader,
                    entry_point: Some("vs_override_skinned"),
                    buffers: &[Some(vertex_layout()), Some(skin_layout())],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &debug_override_shader,
                    entry_point: Some("fs_override"),
                    targets: &gbuffer_targets,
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
                cache: None,
            });

        // Wireframe (этап 34d): LineList по edge-индексам меша, один таргет
        // (LightBuffer), глубина read-only с pull-байсом — линии лежат на
        // поверхностях и без него мерцают z-файтингом.
        let debug_wireframe_shader = shader(
            device,
            "debug_wireframe.wgsl",
            include_str!("../../../../../shaders/debug_wireframe.wgsl"),
        );

        // Без depth bias: WebGPU запрещает bias для не-triangle топологий;
        // LessEqual хватает — глубина рёбер совпадает с глубиной поверхности.
        let wireframe_depth = || DepthStencilState {
            format: gbuffer_spec::DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        };

        let debug_wireframe_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("debug wireframe"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &debug_wireframe_shader,
                entry_point: Some("vs_wireframe"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &debug_wireframe_shader,
                entry_point: Some("fs_wireframe"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::light_buffer_format(),
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState {
                topology: PrimitiveTopology::LineList,
                ..Default::default()
            },
            depth_stencil: Some(wireframe_depth()),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Overdraw-хитмапы (этап 34e): те же дро, аддитивный блендинг 1/32
        // на слой, depth test off — счёт слоёв читает композит (jet-шкала).
        let overdraw_blend = Some(BlendState {
            color: BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        });

        let overdraw_targets = &[Some(ColorTargetState {
            format: gbuffer_spec::light_buffer_format(),
            blend: overdraw_blend,
            write_mask: ColorWrites::ALL,
        })];

        let debug_overdraw_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("debug overdraw"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_geometry)],
            )),
            vertex: VertexState {
                module: &debug_override_shader,
                entry_point: Some("vs_override"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &debug_override_shader,
                entry_point: Some("fs_overdraw"),
                targets: overdraw_targets,
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let debug_overdraw_skinned_pipeline =
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("debug overdraw skinned"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_geometry)],
                )),
                vertex: VertexState {
                    module: &debug_override_shader,
                    entry_point: Some("vs_override_skinned"),
                    buffers: &[Some(vertex_layout()), Some(skin_layout())],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &debug_override_shader,
                    entry_point: Some("fs_overdraw"),
                    targets: overdraw_targets,
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        let debug_wireframe_skinned_pipeline =
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("debug wireframe skinned"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_geometry)],
                )),
                vertex: VertexState {
                    module: &debug_wireframe_shader,
                    entry_point: Some("vs_wireframe_skinned"),
                    buffers: &[Some(vertex_layout()), Some(skin_layout())],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &debug_wireframe_shader,
                    entry_point: Some("fs_wireframe"),
                    targets: &[Some(ColorTargetState {
                        format: gbuffer_spec::light_buffer_format(),
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState {
                    topology: PrimitiveTopology::LineList,
                    ..Default::default()
                },
                depth_stencil: Some(wireframe_depth()),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        // Декали (50a): blend выключен — шейдер читает копии GBuffer и лерпит
        // каналы сам, флаги DecalSnapshot.blend дают честное «канал не трогать».
        let decal_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("decals"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_decal)],
            )),
            vertex: VertexState {
                module: &decal_shader,
                entry_point: Some("vs_decal"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &decal_shader,
                entry_point: Some("fs_decal"),
                targets: &[
                    // MRT0 light_buffer — декали его не пишут, но пасс связан
                    // с 6-таргетным фреймбуфером.
                    Some(ColorTargetState {
                        format: gbuffer_spec::light_buffer_format(),
                        blend: None,
                        write_mask: ColorWrites::empty(),
                    }),
                    Some(ColorTargetState {
                        format: gbuffer_spec::gbuffer_formats(normals_mode)[0],
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    }),
                    // gbuffer1: нормали + roughness — кодировка по режиму
                    // normals_mode (в RG16/RGB10A2 rough живёт в g0.a).
                    Some(ColorTargetState {
                        format: gbuffer_spec::gbuffer_formats(normals_mode)[1],
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    }),
                    // gbuffer2: металличность (R) — флагом; остальное из копии.
                    Some(ColorTargetState {
                        format: gbuffer_spec::gbuffer_formats(normals_mode)[2],
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    }),
                    Some(ColorTargetState {
                        format: gbuffer_spec::VELOCITY_FORMAT,
                        blend: None,
                        write_mask: ColorWrites::empty(),
                    }),
                    // Material Mask: uint-таргет без блендинга — пишем бит поверх.
                    Some(ColorTargetState {
                        format: TextureFormat::R32Uint,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    }),
                ],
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
            cache: None,
        });

        // Стекло (webray-диэлектрик в реальном времени): forward-пасс поверх
        // LightBuffer, depth read-only, цвет — replace (фон внутри рефракции).
        let glass_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("glass forward"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_glass)],
            )),
            vertex: VertexState {
                module: &glass_shader,
                entry_point: Some("vs_glass"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &glass_shader,
                entry_point: Some("fs_glass"),
                targets: &[Some(ColorTargetState {
                    format: gbuffer_spec::light_buffer_format(),
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Glass-depth (хвост «стекло в depth»): тот же vs_glass без фрагмента,
        // пишет глубину в rt.depth_merged (копия opaque + LessEqual — стекло
        // ближе перекрывает, дальше отсекается). Сортировка дро — back-to-front
        // по дистанции (пробы стекла читают чистую rt.depth, self-hit нет).
        let glass_depth_pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("glass depth"),
            layout: Some(&pipeline_layout(
                device,
                &[Some(&bgl_frame), Some(&bgl_glass)],
            )),
            vertex: VertexState {
                module: &glass_shader,
                entry_point: Some("vs_glass"),
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: None,
            primitive: PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: gbuffer_spec::DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // Частицы (этап 17): квад из статичного вершинного буфера, инстансы
        // — записи storage-буфера. Depth read-only (тест по готовой глубине,
        // запись не нужна — прозрачные). Два режима блендинга: additive
        // (RGB One/One) и классический alpha (записи сортирует CPU).
        let particle_vertex_layout = wgpu::VertexBufferLayout {
            array_stride: 8,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 0,
                shader_location: 0,
            }],
        };

        let particle_depth = DepthStencilState {
            format: gbuffer_spec::DEPTH_FORMAT,
            depth_write_enabled: Some(false),
            // Equal-случай разрешаем: частица вплотную к поверхности не
            // мерцает (строгий Less отрезал бы и её).
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        };

        let mk_particle_pipeline = |label: &'static str, blend: BlendState, writes: ColorWrites| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_particles)],
                )),
                vertex: VertexState {
                    module: &particle_shader,
                    entry_point: Some("vs_particles"),
                    buffers: &[Some(particle_vertex_layout.clone())],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &particle_shader,
                    entry_point: Some("fs_particles"),
                    targets: &[Some(ColorTargetState {
                        format: gbuffer_spec::light_buffer_format(),
                        blend: Some(blend),
                        write_mask: writes,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: Some(particle_depth.clone()),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };

        let particle_pipeline_additive = mk_particle_pipeline(
            "particles additive",
            BlendState {
                color: BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: BlendComponent::REPLACE,
            },
            // Канал альфы LightBuffer не трогаем (как indirect_apply).
            ColorWrites::RED | ColorWrites::GREEN | ColorWrites::BLUE,
        );

        let particle_pipeline_alpha = mk_particle_pipeline(
            "particles alpha",
            BlendState {
                color: BlendComponent {
                    src_factor: wgpu::BlendFactor::SrcAlpha,
                    dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: BlendComponent::REPLACE,
            },
            ColorWrites::ALL,
        );

        Self {
            gbuffer_pipeline,
            gbuffer_skinned_pipeline,
            prepass_pipeline,
            prepass_skinned_pipeline,
            gbuffer_fill_pipeline,
            gbuffer_fill_skinned_pipeline,
            forward_lit_pipeline,
            forward_lit_skinned_pipeline,
            planar_lit_pipeline,
            planar_lit_skinned_pipeline,
            debug_override_pipeline,
            debug_override_skinned_pipeline,
            debug_wireframe_pipeline,
            debug_wireframe_skinned_pipeline,
            debug_overdraw_pipeline,
            debug_overdraw_skinned_pipeline,
            decal_pipeline,
            glass_pipeline,
            glass_depth_pipeline,
            particle_pipeline_additive,
            particle_pipeline_alpha,
        }
    }
}
