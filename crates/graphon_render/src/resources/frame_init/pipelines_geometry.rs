//! Геометрия мешей: gbuffer (+скин/override/wireframe/overdraw), декали, стекло, частицы.
//! (этап R12: механический вынос из create_pipelines
//! без изменения логики).
use super::*;

pub(crate) struct GeometryPipelines {
    pub(crate) gbuffer_pipeline: PbrCullPipeline,
    pub(crate) gbuffer_skinned_pipeline: PbrCullPipeline,
    /// Z-prepass (depth_prepass): depth-only силуэт gbuffer — тот же
    /// mesh.wgsl с entry fs_prepass (альфа-срез, без MRT-записей).
    /// Пишут rt.depth перед gbuffer; глубина чистая — Less.
    pub(crate) prepass_pipeline: PbrCullPipeline,
    pub(crate) prepass_skinned_pipeline: PbrCullPipeline,
    pub(crate) occlusion_prepass_pipeline: PbrCullPipeline,
    pub(crate) occlusion_prepass_skinned_pipeline: PbrCullPipeline,
    /// Masked-заливка непрозрачного forward (регион Forward): та же
    /// mesh.wgsl, пишутся depth/velocity/mask + gbuffer1 (нормаль листвы
    /// для GTAO/normal-offset марша/TAA, Э2 v2; см.
    /// gbuffer_fill_target_states_normals в resources.rs).
    pub(crate) gbuffer_fill_pipeline: PbrCullPipeline,
    pub(crate) gbuffer_fill_skinned_pipeline: PbrCullPipeline,
    /// Forward-пасс (forward_lit): shading во фрагменте поверх gi_applied.
    pub(crate) forward_lit_pipeline: PbrCullPipeline,
    pub(crate) forward_lit_skinned_pipeline: PbrCullPipeline,
    /// Planar reflections (Этап 5): зеркальные варианты forward_lit
    /// (перевёрнутый cull — зеркальная камера несобственная).
    pub(crate) planar_lit_pipeline: PbrCullPipeline,
    pub(crate) planar_lit_skinned_pipeline: PbrCullPipeline,
    pub(crate) debug_override_pipeline: PbrCullPipeline,
    pub(crate) debug_override_skinned_pipeline: PbrCullPipeline,
    pub(crate) debug_wireframe_pipeline: RenderPipeline,
    pub(crate) debug_wireframe_skinned_pipeline: RenderPipeline,
    pub(crate) debug_overdraw_pipeline: PbrCullPipeline,
    pub(crate) debug_overdraw_skinned_pipeline: PbrCullPipeline,
    pub(crate) decal_pipeline: RenderPipeline,
    pub(crate) glass_pipeline: RenderPipeline,
    pub(crate) planar_glass_pipeline: RenderPipeline,
    pub(crate) glass_motion_pipeline: RenderPipeline,
    pub(crate) glass_deform_motion_pipeline: RenderPipeline,
    pub(crate) glass_deform_motion_reset_pipeline: RenderPipeline,
    /// Depth-only стекла (glass-depth): vs_glass без фрагмента, пишет
    /// rt.depth_merged (стекло в depth для SSR/GTAO/DOF/outline).
    pub(crate) glass_depth_pipeline: RenderPipeline,
    pub(crate) particle_pipeline: RenderPipeline,
    pub(crate) particle_depth_pipeline: RenderPipeline,
    pub(crate) particle_merged_depth_pipeline: RenderPipeline,
    pub(crate) particle_motion_pipeline: RenderPipeline,
    pub(crate) particle_depth_motion_pipeline: RenderPipeline,
    pub(crate) particle_hashed_pipeline: RenderPipeline,
    pub(crate) particle_distortion_pipeline: RenderPipeline,
    /// Built-in caster'ы частиц в тенях: CSM и грани точечных (alpha-only
    /// depth, группа 0 — bgl_shadow_sg_vp вместо bgl_frame).
    pub(crate) particle_shadow_pipeline: RenderPipeline,
    pub(crate) particle_shadow_point_pipeline: RenderPipeline,
}

/// Конструктор теневого (depth-only) пайплайна частиц: layout
/// [bgl_shadow_sg_vp, bgl_particles], квад — тот же 6-вершинный буфер.
pub(crate) fn create_particle_shadow_pipeline(
    device: &Device,
    bgl_shadow_sg_vp: &BindGroupLayout,
    bgl_particles: &BindGroupLayout,
    shader: &wgpu::ShaderModule,
    label: &str,
    vertex_entry: &str,
    fragment_entry: &str,
) -> RenderPipeline {
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&pipeline_layout(
            device,
            &[Some(bgl_shadow_sg_vp), Some(bgl_particles)],
        )),
        vertex: VertexState {
            module: shader,
            entry_point: Some(vertex_entry),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: 8,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &[wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x2,
                    offset: 0,
                    shader_location: 0,
                }],
            })],
            compilation_options: Default::default(),
        },
        fragment: Some(FragmentState {
            module: shader,
            entry_point: Some(fragment_entry),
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
    })
}

/// Depth-only cutout particle pass in rt.depth_transparent after color.
/// No writes to the GBuffer-matched opaque depth or CompositeDepth.
pub(crate) fn create_particle_merged_depth_pipeline(
    device: &Device,
    bgl_frame: &BindGroupLayout,
    bgl_particles: &BindGroupLayout,
    shader: &wgpu::ShaderModule,
    label: &str,
) -> RenderPipeline {
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&pipeline_layout(
            device,
            &[Some(bgl_frame), Some(bgl_particles)],
        )),
        vertex: VertexState {
            module: shader,
            entry_point: Some("vs_particles"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: 8,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &[wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x2,
                    offset: 0,
                    shader_location: 0,
                }],
            })],
            compilation_options: Default::default(),
        },
        fragment: Some(FragmentState {
            module: shader,
            entry_point: Some("fs_particles_depth_only"),
            targets: &[],
            compilation_options: Default::default(),
        }),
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
    })
}

/// Compile-time variant of the stock GBuffer material writer for Forward
/// geometry. It preserves SG goldens and the exact hashed coverage path while
/// setting the Forward bit in the per-pixel material identity.
pub(crate) fn default_forward_fill_source() -> String {
    const SOURCE: &str = concat!(
        include_str!("../../../../../shaders/mesh.wgsl"),
        "\n",
        include_str!("../../../../../shaders/occlusion_depth.wgsl"),
    );
    const MASK: &str = "var mask_val = bitcast<u32>(object.params4.w) << 1u;";
    assert!(SOURCE.contains(MASK), "Forward fill mask contract changed");
    SOURCE.replacen(
        MASK,
        "var mask_val = (bitcast<u32>(object.params4.w) << 1u) | MASK_BIT_FORWARD;",
        1,
    )
}

/// Общий конструктор built-in и Shader Graph particle pipelines.
pub(crate) fn create_particle_pipeline(
    device: &Device,
    bgl_frame: &BindGroupLayout,
    bgl_particles: &BindGroupLayout,
    shader: &wgpu::ShaderModule,
    label: &str,
    vertex_entry: &str,
    fragment_entry: &str,
    depth_write: bool,
    motion_vectors: bool,
    hashed_alpha: bool,
) -> RenderPipeline {
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&pipeline_layout(
            device,
            &[Some(bgl_frame), Some(bgl_particles)],
        )),
        vertex: VertexState {
            module: shader,
            entry_point: Some(vertex_entry),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: 8,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &[wgpu::VertexAttribute {
                    format: wgpu::VertexFormat::Float32x2,
                    offset: 0,
                    shader_location: 0,
                }],
            })],
            compilation_options: Default::default(),
        },
        fragment: Some(FragmentState {
            module: shader,
            entry_point: Some(fragment_entry),
            targets: &[
                Some(ColorTargetState {
                    format: gbuffer_spec::light_buffer_format(),
                    blend: Some(BlendState {
                        color: BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: BlendComponent::REPLACE,
                    }),
                    write_mask: ColorWrites::ALL,
                }),
                // Attachment присутствует во всех particle passes. Обычный
                // pipeline маской NONE не затирает velocity opaque-геометрии;
                // motion entry дополнительно пишет @location(1).
                Some(ColorTargetState {
                    format: gbuffer_spec::VELOCITY_FORMAT,
                    blend: None,
                    write_mask: if motion_vectors {
                        ColorWrites::ALL
                    } else {
                        ColorWrites::empty()
                    },
                }),
                // Hashed-частицы отмечают стохастический силуэт для TAA.
                // Остальные pipelines имеют attachment, но не затирают ID и
                // материальные биты уже записанной геометрии.
                Some(ColorTargetState {
                    format: TextureFormat::R32Uint,
                    blend: None,
                    write_mask: if hashed_alpha {
                        ColorWrites::ALL
                    } else {
                        ColorWrites::empty()
                    },
                }),
            ],
            compilation_options: Default::default(),
        }),
        primitive: PrimitiveState::default(),
        depth_stencil: Some(DepthStencilState {
            format: gbuffer_spec::DEPTH_FORMAT,
            depth_write_enabled: Some(depth_write),
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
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
            bgl_shadow_sg_vp,
            bgl_fade,
            ..
        } = layouts.clone();
        let FrameShaders {
            decal_shader,
            glass_shader,
            mesh_forward_shader,
            mesh_shader,
            particle_shader,
            particle_shadow_shader,
            ..
        } = shaders.clone();

        let gbuffer_targets = gbuffer_target_states(normals_mode);
        let gbuffer_fill_targets = gbuffer_fill_target_states_normals(normals_mode);
        let mesh_forward_fill_shader = super::super::shader(
            device,
            "mesh opaque forward geometry fill",
            &default_forward_fill_source(),
        );

        let gbuffer_pipeline = PbrCullPipeline::shaded(
            device,
            &RenderPipelineDescriptor {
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
                cache: shaders.graphics_cache.get(),
            },
        );

        // Скин-варианты (этап 13c): vs_mesh_skinned с JOINTS/WEIGHTS.
        let gbuffer_skinned_pipeline = PbrCullPipeline::shaded(
            device,
            &RenderPipelineDescriptor {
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
                cache: shaders.graphics_cache.get(),
            },
        );

        // Z-prepass (depth_prepass): тот же vertex-вход gbuffer + entry
        // fs_prepass (только альфа-срез, цветовых таргетов нет — глубина
        // пишется fixed-function). Силуэт бит-в-бит gbuffer (общие хелперы
        // alpha_lod_floor/alpha_cut). Глубина чистая — Less достаточно.
        let prepass_pipeline = PbrCullPipeline::new(
            device,
            &RenderPipelineDescriptor {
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
                cache: shaders.graphics_cache.get(),
            },
        );
        let prepass_skinned_pipeline = PbrCullPipeline::new(
            device,
            &RenderPipelineDescriptor {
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
                cache: shaders.graphics_cache.get(),
            },
        );
        let occlusion_prepass_pipeline = PbrCullPipeline::new(
            device,
            &RenderPipelineDescriptor {
                label: Some("conservative occlusion depth"),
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
                    entry_point: Some("fs_occlusion_depth"),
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
        let occlusion_prepass_skinned_pipeline = PbrCullPipeline::new(
            device,
            &RenderPipelineDescriptor {
                label: Some("conservative occlusion depth skinned"),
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
                    entry_point: Some("fs_occlusion_depth"),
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
        let gbuffer_fill_pipeline = PbrCullPipeline::shaded(
            device,
            &RenderPipelineDescriptor {
                label: Some("gbuffer fill (forward)"),
                // Fill рисует fs_gbuffer (mesh.wgsl) — ему нужна группа fade
                // (mesh blend): заливка depth/velocity/mask обязана повторять
                // fade-срез lit-прохода, иначе контур разойдётся с цветом.
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_geometry), Some(&bgl_fade)],
                )),
                vertex: VertexState {
                    module: &mesh_forward_fill_shader,
                    entry_point: Some("vs_mesh"),
                    buffers: &[Some(vertex_layout())],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &mesh_forward_fill_shader,
                    entry_point: Some("fs_gbuffer"),
                    targets: &gbuffer_fill_targets,
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: Some(fill_depth()),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: shaders.graphics_cache.get(),
            },
        );
        let gbuffer_fill_skinned_pipeline = PbrCullPipeline::shaded(
            device,
            &RenderPipelineDescriptor {
                label: Some("gbuffer fill (forward) skinned"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_geometry), Some(&bgl_fade)],
                )),
                vertex: VertexState {
                    module: &mesh_forward_fill_shader,
                    entry_point: Some("vs_mesh_skinned"),
                    buffers: &[Some(vertex_layout()), Some(skin_layout())],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &mesh_forward_fill_shader,
                    entry_point: Some("fs_gbuffer"),
                    targets: &gbuffer_fill_targets,
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: Some(fill_depth()),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: shaders.graphics_cache.get(),
            },
        );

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
        let forward_lit_pipeline = PbrCullPipeline::shaded(
            device,
            &RenderPipelineDescriptor {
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
                cache: shaders.graphics_cache.get(),
            },
        );
        let forward_lit_skinned_pipeline = PbrCullPipeline::shaded(
            device,
            &RenderPipelineDescriptor {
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
                cache: shaders.graphics_cache.get(),
            },
        );

        // Planar reflections (Этап 5): зеркальные варианты forward_lit.
        // Зеркальная камера несобственная (W' = R·W, det < 0) — обмотка
        // треугольников перевёрнута, cull флипаем. Таргет — Rgba16Float
        // планарного буфера.
        let planar_targets = &[Some(ColorTargetState {
            format: REFLECTION_CAPTURE_FORMAT,
            blend: None,
            write_mask: ColorWrites::ALL,
        })];
        let planar_primitive = PrimitiveState {
            cull_mode: None,
            ..PrimitiveState::default()
        };
        let mk_planar_depth = || DepthStencilState {
            format: gbuffer_spec::DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        };
        let planar_lit_pipeline = PbrCullPipeline::shaded(
            device,
            &RenderPipelineDescriptor {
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
                    entry_point: Some("fs_pbr_capture"),
                    targets: planar_targets,
                    compilation_options: Default::default(),
                }),
                primitive: planar_primitive,
                depth_stencil: Some(mk_planar_depth()),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: shaders.graphics_cache.get(),
            },
        );
        let planar_lit_skinned_pipeline = PbrCullPipeline::shaded(
            device,
            &RenderPipelineDescriptor {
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
                    entry_point: Some("fs_pbr_capture"),
                    targets: planar_targets,
                    compilation_options: Default::default(),
                }),
                primitive: planar_primitive,
                depth_stencil: Some(mk_planar_depth()),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: shaders.graphics_cache.get(),
            },
        );

        // Material override (этап 34c): та же геометрия, что у gbuffer, но
        // атрибут режима пишется прямо в LightBuffer (свет-стадии скипнуты).
        let debug_override_shader = shader(
            device,
            "debug_override.wgsl",
            include_str!("../../../../../shaders/debug_override.wgsl"),
        );

        let debug_override_pipeline = PbrCullPipeline::shaded(
            device,
            &RenderPipelineDescriptor {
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
                cache: shaders.graphics_cache.get(),
            },
        );

        let debug_override_skinned_pipeline = PbrCullPipeline::shaded(
            device,
            &RenderPipelineDescriptor {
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
                cache: shaders.graphics_cache.get(),
            },
        );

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
            cache: shaders.graphics_cache.get(),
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

        let debug_overdraw_pipeline = PbrCullPipeline::new(
            device,
            &RenderPipelineDescriptor {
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
                cache: shaders.graphics_cache.get(),
            },
        );

        let debug_overdraw_skinned_pipeline = PbrCullPipeline::new(
            device,
            &RenderPipelineDescriptor {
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
                cache: shaders.graphics_cache.get(),
            },
        );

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
                cache: shaders.graphics_cache.get(),
            });

        // Декали (50a): blend выключен — шейдер читает копии GBuffer и лерпит
        // каналы сам, флаги DecalSnapshot.blend дают честное «канал не трогать».
        let decal_pipeline = crate::resources::decal_graph::create_pipeline(
            device,
            &bgl_frame,
            &bgl_decal,
            &decal_shader,
            normals_mode,
        );

        // Стекло (webray-диэлектрик в реальном времени): forward-пасс поверх
        // LightBuffer, depth read-only, цвет — replace (фон внутри рефракции).
        // The reflection reverses winding. Even with culling disabled, the
        // physical Glass dielectric relies on front_facing to distinguish
        // entry from exit, including total internal reflection.
        let make_glass = |label, front_face, format| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(label),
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
                        format,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &[(
                            "GLASS_MIRROR_PROJECTION",
                            if front_face == wgpu::FrontFace::Cw {
                                1.0
                            } else {
                                0.0
                            },
                        )],
                        ..Default::default()
                    },
                }),
                primitive: PrimitiveState {
                    front_face,
                    ..Default::default()
                },
                depth_stencil: Some(DepthStencilState {
                    format: gbuffer_spec::DEPTH_FORMAT,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(CompareFunction::Less),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: shaders.graphics_cache.get(),
            })
        };

        let glass_pipeline = make_glass(
            "glass forward",
            wgpu::FrontFace::Ccw,
            gbuffer_spec::light_buffer_format(),
        );
        let planar_glass_pipeline = make_glass(
            "planar glass forward",
            wgpu::FrontFace::Cw,
            REFLECTION_CAPTURE_FORMAT,
        );

        // Transparent velocity keeps its own premultiplied RGBA16F surface:
        // the final resolve composites it over opaque motion before TAA.
        let make_glass_motion = |vs: &'static str| {
            let buffers = if vs == "vs_glass" {
                vec![Some(vertex_layout())]
            } else {
                vec![
                    Some(vertex_layout()),
                    Some(crate::deformable_gpu::previous_position_vertex_layout()),
                ]
            };
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("default glass transparent motion"),
                layout: Some(&pipeline_layout(
                    device,
                    &[Some(&bgl_frame), Some(&bgl_glass)],
                )),
                vertex: VertexState {
                    module: &glass_shader,
                    entry_point: Some(vs),
                    buffers: &buffers,
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &glass_shader,
                    entry_point: Some("fs_glass_motion"),
                    targets: &[Some(ColorTargetState {
                        format: TextureFormat::Rgba16Float,
                        blend: Some(BlendState::ALPHA_BLENDING),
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
                cache: shaders.graphics_cache.get(),
            })
        };
        let glass_motion_pipeline = make_glass_motion("vs_glass");
        let glass_deform_motion_pipeline = make_glass_motion("vs_glass_deform_motion");
        let glass_deform_motion_reset_pipeline = make_glass_motion("vs_glass_deform_motion_reset");

        // Transparent depth uses the same vertex and fragment evaluation as
        // glass color (including Shader Graph discard), but writes exclusively
        // to rt.depth_transparent. CompositeDepth resolves the merged depth.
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
            fragment: Some(FragmentState {
                module: &glass_shader,
                entry_point: Some("fs_glass_depth"),
                targets: &[],
                compilation_options: Default::default(),
            }),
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
            cache: shaders.graphics_cache.get(),
        });

        // Частицы: квад из статичного вершинного буфера, инстансы — записи
        // storage-буфера. Alpha и additive используют premultiplied output.
        // Depth/motion — отдельные opt-in pipelines, старый путь read-only.
        let particle_pipeline = create_particle_pipeline(
            device,
            &bgl_frame,
            &bgl_particles,
            &particle_shader,
            "particles premultiplied",
            "vs_particles",
            "fs_particles",
            false,
            false,
            false,
        );
        let particle_depth_pipeline = create_particle_pipeline(
            device,
            &bgl_frame,
            &bgl_particles,
            &particle_shader,
            "particles premultiplied + depth",
            "vs_particles",
            "fs_particles_depth",
            true,
            false,
            false,
        );
        let particle_merged_depth_pipeline = create_particle_merged_depth_pipeline(
            device,
            &bgl_frame,
            &bgl_particles,
            &particle_shader,
            "particles merged depth",
        );
        let particle_motion_pipeline = create_particle_pipeline(
            device,
            &bgl_frame,
            &bgl_particles,
            &particle_shader,
            "particles premultiplied + motion",
            "vs_particles_motion",
            "fs_particles_motion",
            false,
            true,
            false,
        );
        let particle_depth_motion_pipeline = create_particle_pipeline(
            device,
            &bgl_frame,
            &bgl_particles,
            &particle_shader,
            "particles premultiplied + depth + motion",
            "vs_particles_motion",
            "fs_particles_depth_motion",
            true,
            true,
            false,
        );
        let particle_hashed_pipeline = create_particle_pipeline(
            device,
            &bgl_frame,
            &bgl_particles,
            &particle_shader,
            "particles hashed alpha + depth + motion + mask",
            "vs_particles_motion",
            "fs_particles_hashed_motion",
            true,
            true,
            true,
        );
        let particle_distortion_pipeline = create_particle_pipeline(
            device,
            &bgl_frame,
            &bgl_particles,
            &particle_shader,
            "particles distortion",
            "vs_particles_distortion",
            "fs_particles_distortion",
            false,
            false,
            false,
        );
        // Built-in тени частиц: alpha-only caster'ы (CSM и грани точечных).
        let particle_shadow_pipeline = create_particle_shadow_pipeline(
            device,
            &bgl_shadow_sg_vp,
            &bgl_particles,
            &particle_shadow_shader,
            "particles shadow",
            "vs_particles_shadow",
            "fs_particles_shadow",
        );
        let particle_shadow_point_pipeline = create_particle_shadow_pipeline(
            device,
            &bgl_shadow_sg_vp,
            &bgl_particles,
            &particle_shadow_shader,
            "particles point shadow",
            "vs_particles_point_shadow",
            "fs_particles_point_shadow",
        );

        Self {
            gbuffer_pipeline,
            gbuffer_skinned_pipeline,
            prepass_pipeline,
            prepass_skinned_pipeline,
            occlusion_prepass_pipeline,
            occlusion_prepass_skinned_pipeline,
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
            planar_glass_pipeline,
            glass_motion_pipeline,
            glass_deform_motion_pipeline,
            glass_deform_motion_reset_pipeline,
            glass_depth_pipeline,
            particle_pipeline,
            particle_depth_pipeline,
            particle_merged_depth_pipeline,
            particle_motion_pipeline,
            particle_depth_motion_pipeline,
            particle_hashed_pipeline,
            particle_distortion_pipeline,
            particle_shadow_pipeline,
            particle_shadow_point_pipeline,
        }
    }
}
