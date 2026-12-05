use super::*;

fn generate(graph: &ShaderGraph) -> Result<String, SgError> {
    fragment_source_with(
        PARTICLES_WGSL,
        graph,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
    )
}

fn generate_shadow(graph: &ShaderGraph) -> Result<String, SgError> {
    shadow_fragment_source(
        PARTICLES_SHADOW_WGSL,
        graph,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
    )
}

fn varying_graph() -> ShaderGraph {
    let mut g = ShaderGraph::new_particle("particle-varyings");
    g.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::ParticleOutput),
        n(2, 0.0, 0.0, SgNodeKind::ParticleColor),
        n(3, 0.0, 0.0, SgNodeKind::Uv),
        n(4, 0.0, 0.0, SgNodeKind::Add),
        n(5, 0.0, 0.0, SgNodeKind::ParticleLifetime),
    ];
    g.edges = vec![e(2, 0, 4, 0), e(3, 0, 4, 1), e(4, 0, 1, 0), e(5, 0, 1, 1)];
    g
}

#[test]
fn particle_default_golden_and_naga() {
    let src = generate(&ShaderGraph::new_particle("particle-default")).unwrap();
    validate_wgsl(&src).unwrap();
    let golden = concat!(
        "    // Шейдер-граф «particle-default»: 1 нод, 0 связей (сгенерировано, не правится руками).\n",
        "    let sg_particle_color = color.rgb;\n",
        "    let sg_particle_alpha = color.a;\n",
        "    let sg_particle_normal = particle_host_normal;\n",
        "    let sg_particle_lighting = particle_default_lighting(in, sg_particle_normal, normal_layer);\n",
        "    let sg_particle_distortion = sg_particle_normal.xy * system.anim.z * aspect;\n",
        "    let sg_particle_coverage = 1.0;\n",
    );
    assert!(src.contains(golden));
    assert!(src.contains("    shade.color = vec4f(sg_particle_color, sg_particle_alpha);"));
    // Общий блок один на оба fragment-entry — пара маркеров в файле одна.
    assert!(!src.contains(SG_BEGIN));
    assert!(!src.contains(SG_END));
}

#[test]
fn particle_varyings_and_uv_codegen() {
    let src = generate(&varying_graph()).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg2_0 = in.color;"));
    assert!(src.contains("let sg3_0 = in.uv;"));
    assert!(src.contains("let sg5_0 = in.lifetime_t;"));
    assert!(src.contains("let sg_particle_color = sg4_0.xyz;"));
    assert!(src.contains("let sg_particle_alpha = sg5_0;"));
    assert_eq!(SgNodeKind::ParticleColor.outputs(), &[SgType::Vec4]);
    assert_eq!(SgNodeKind::ParticleLifetime.outputs(), &[SgType::Scalar]);
}

#[test]
fn particle_output_ports_order_and_serde() {
    let inputs = SgNodeKind::ParticleOutput.inputs();
    let names: Vec<&str> = inputs.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "color",
            "alpha",
            "normal",
            "lighting",
            "distortion",
            "coverage"
        ]
    );
    // Старые порты 0/1 не сдвинуты; новые — append-only.
    assert_eq!(inputs[0].ty, SgType::Vec3);
    assert_eq!(inputs[0].default, "color.rgb");
    assert_eq!(inputs[1].ty, SgType::Scalar);
    assert_eq!(inputs[1].default, "color.a");
    assert_eq!(inputs[2].ty, SgType::Vec3);
    assert_eq!(inputs[2].default, "particle_host_normal");
    assert_eq!(inputs[3].ty, SgType::Vec3);
    assert_eq!(
        inputs[3].default,
        "particle_default_lighting(in, sg_particle_normal, normal_layer)"
    );
    assert_eq!(inputs[4].ty, SgType::Vec2);
    assert_eq!(
        inputs[4].default,
        "sg_particle_normal.xy * system.anim.z * aspect"
    );
    assert_eq!(inputs[5].ty, SgType::Scalar);
    assert_eq!(inputs[5].default, "1.0");

    // Новые ноды: particle-онли, serde-имена kebab-case.
    let mut g = ShaderGraph::new_particle("particle-nodes-serde");
    g.nodes.push(n(2, 0.0, 0.0, SgNodeKind::ParticleUv));
    g.nodes.push(n(3, 0.0, 0.0, SgNodeKind::ParticleFlow));
    g.nodes
        .push(n(4, 0.0, 0.0, SgNodeKind::ParticleWorldNormal));
    g.edges = vec![
        e(2, 0, 3, 0),
        e(2, 0, 4, 0),
        // vec3-нормаль и vec2-UV цветового порта — валидные widened-типы.
        e(3, 0, 1, 0),
        e(3, 2, 1, 1),
        e(4, 0, 1, 3),
        e(3, 1, 1, 4),
    ];
    let yaml = g.to_gsg_string().unwrap();
    assert!(yaml.contains("kind: particle-uv"));
    assert!(yaml.contains("kind: particle-flow"));
    assert!(yaml.contains("kind: particle-world-normal"));
    let back = ShaderGraph::from_gsg_str(&yaml).unwrap();
    assert_eq!(back.nodes.len(), g.nodes.len());
    for (actual, expected) in back.nodes.iter().zip(&g.nodes) {
        assert_eq!(actual.id, expected.id);
        assert_eq!(actual.kind, expected.kind);
    }
    assert_eq!(back.to_gsg_string().unwrap(), yaml);

    for kind in [
        SgNodeKind::ParticleUv,
        SgNodeKind::ParticleFlow,
        SgNodeKind::ParticleWorldNormal,
    ] {
        assert!(kind.particle_only(), "{kind:?}");
        assert!(kind.particle_allowed(), "{kind:?}");
    }
}

#[test]
fn particle_flow_normal_lighting_distortion_outputs() {
    let mut g = ShaderGraph::new_particle("particle-nodes");
    g.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::ParticleOutput),
        n(2, 0.0, 0.0, SgNodeKind::ParticleUv),
        n(3, 0.0, 0.0, SgNodeKind::ParticleFlow),
        n(4, 0.0, 0.0, SgNodeKind::ParticleWorldNormal),
        n(
            5,
            0.0,
            0.0,
            SgNodeKind::ConstantColor {
                value: [1.0, 0.5, 0.25],
            },
        ),
        n(6, 0.0, 0.0, SgNodeKind::ConstantVec2 { value: [0.5, -0.5] }),
        n(7, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.75 }),
    ];
    g.edges = vec![
        e(2, 0, 3, 0),
        // uv0 → color (vec2 → vec3), blend → alpha.
        e(3, 0, 1, 0),
        e(3, 2, 1, 1),
        e(5, 0, 4, 0),
        // world normal → lighting, смещение экрана и coverage.
        e(4, 0, 1, 3),
        e(6, 0, 1, 4),
        e(7, 0, 1, 5),
    ];
    let src = generate(&g).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains(
        "let sg2_0 = particle_uv(in.uv, in.flipbook_frame, systems[in.system].anim.xy);"
    ));
    assert!(src.contains("let sg3_0 = particle_flow_uv(sg2_0,"));
    assert!(src.contains("let sg3_1 = particle_flow_uv(sg2_0,"));
    assert!(src.contains("(in.lifetime_t) + 0.5"));
    assert!(src.contains("let sg3_2 = abs(fract(in.lifetime_t) * 2.0 - 1.0);"));
    assert!(src.contains("let sg4_0 = particle_world_normal(in,"));
    assert!(src.contains("let sg_particle_color = vec3f(sg3_0, 0.0);"));
    assert!(src.contains("let sg_particle_alpha = sg3_2;"));
    assert!(src.contains("let sg_particle_normal = particle_host_normal;"));
    assert!(src.contains("let sg_particle_lighting = sg4_0;"));
    // Константы вне inline-режима читаются из страницы параметров графа.
    assert!(src.contains("let sg_particle_distortion = sg_params.data["));
    assert!(src.contains("let sg_particle_coverage = sg_params.data["));
    // Оба entry вызывают общий блок, а distortion берёт coverage/distortion.
    assert_eq!(src.matches("let shade = particle_shade(in);").count(), 2);
    assert!(src.contains("shade.screen_uv + shade.distortion"));
    assert!(src.contains("* shade.coverage;"));
}

#[test]
fn particle_depth_fade_screen_and_sun_allowed() {
    // DepthFade: soft depth частицы использует общий g_depth/in.pos.
    let mut fade = ShaderGraph::new_particle("particle-fade");
    fade.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::ParticleOutput),
        n(2, 0.0, 0.0, SgNodeKind::DepthFade),
    ];
    fade.edges = vec![e(2, 0, 1, 1)];
    let src = generate(&fade).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("smoothstep(0.0, max(0.5, 1e-5)"));
    assert!(SgNodeKind::DepthFade.particle_allowed());
    assert!(!SgNodeKind::DepthFade.glass_only());

    // Экранная позиция и frame-свет солнца/ambient доступны частицам:
    // своё освещение через Particle World Normal.
    let mut lit = ShaderGraph::new_particle("particle-sun");
    lit.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::ParticleOutput),
        n(2, 0.0, 0.0, SgNodeKind::ParticleWorldNormal),
        n(3, 0.0, 0.0, SgNodeKind::SunDirection),
        n(4, 0.0, 0.0, SgNodeKind::Dot),
        n(5, 0.0, 0.0, SgNodeKind::AmbientSky),
        n(6, 0.0, 0.0, SgNodeKind::SunColor),
        n(7, 0.0, 0.0, SgNodeKind::Add),
        n(8, 0.0, 0.0, SgNodeKind::ScreenPosition),
    ];
    lit.edges = vec![
        e(3, 0, 2, 0),
        e(2, 0, 4, 0),
        e(3, 0, 4, 1),
        e(4, 0, 7, 0),
        e(5, 0, 7, 1),
        e(7, 0, 1, 3),
        e(8, 0, 1, 4),
    ];
    let src = generate(&lit).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg3_0 = frame.sun_dir.xyz;"));
    assert!(src.contains("(in.pos.xy * frame.viewport.zw)"));
    assert!(src.contains("let sg_particle_lighting = sg7_0;"));
    assert!(src.contains("let sg_particle_distortion = sg8_0;"));
    for kind in [
        SgNodeKind::DepthFade,
        SgNodeKind::ScreenPosition,
        SgNodeKind::SunDirection,
        SgNodeKind::SunColor,
        SgNodeKind::AmbientSky,
        SgNodeKind::AmbientGround,
        SgNodeKind::ParticleUv,
        SgNodeKind::ParticleFlow,
        SgNodeKind::ParticleWorldNormal,
    ] {
        assert!(kind.particle_allowed(), "{kind:?}");
    }
}

#[test]
fn particle_baked_and_param_textures_use_frame_resources() {
    let mut g = ShaderGraph::new_particle("particle-textures");
    g.params = vec![SgParam {
        name: "tex".into(),
        default: SgParamValue::Texture(SgTexture {
            path: "a.png".into(),
            ..Default::default()
        }),
        is_static: false,
        range: None,
        exposed: true,
        options: None,
        desc: None,
        sampler: None,
        count: None,
        array_defaults: Vec::new(),
    }];
    g.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::ParticleOutput),
        n(
            2,
            0.0,
            0.0,
            SgNodeKind::BakedTexture {
                layer: 2,
                clamp: false,
                mip: Default::default(),
                sampler: None,
                ty: Default::default(),
                space: Default::default(),
            },
        ),
        n(
            3,
            0.0,
            0.0,
            SgNodeKind::ParamTexture {
                name: "tex".into(),
                clamp: false,
                mip: Default::default(),
            },
        ),
        n(4, 0.0, 0.0, SgNodeKind::Add),
    ];
    g.edges = vec![e(2, 0, 4, 0), e(3, 0, 4, 1), e(4, 0, 1, 0)];
    let src = generate(&g).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("@group(1) @binding(4) var<uniform> sg_params: SgParams;"));
    assert!(src.contains("textureSample(material_tex, material_sampler, in.uv, 2)"));
    assert!(src.contains("textureSample(material_data_tex, material_sampler,"));
}

#[test]
fn particle_serde_round_trip() {
    let g = varying_graph();
    let yaml = g.to_gsg_string().unwrap();
    assert!(yaml.contains("kind: particle"));
    assert!(yaml.contains("kind: particle-color"));
    assert!(yaml.contains("kind: particle-lifetime"));
    assert!(yaml.contains("kind: particle-output"));
    let back = ShaderGraph::from_gsg_str(&yaml).unwrap();
    assert_eq!(back.kind, SgKind::Particle);
    assert_eq!(back.nodes.len(), g.nodes.len());
    for (actual, expected) in back.nodes.iter().zip(&g.nodes) {
        assert_eq!(actual.id, expected.id);
        assert_eq!(actual.kind, expected.kind);
    }
    // Канонический writer сортирует рёбра; стабилен повторный round-trip.
    assert_eq!(back.to_gsg_string().unwrap(), yaml);
}

#[test]
fn particle_varyings_are_nonuniform_for_branch_validation() {
    let mut g = ShaderGraph::new_particle("particle-nonuniform");
    g.params = vec![SgParam {
        name: "tex".into(),
        default: SgParamValue::Texture(SgTexture {
            path: "a.png".into(),
            ..Default::default()
        }),
        is_static: false,
        range: None,
        exposed: true,
        options: None,
        desc: None,
        sampler: None,
        count: None,
        array_defaults: Vec::new(),
    }];
    g.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::ParticleOutput),
        n(
            2,
            0.0,
            0.0,
            SgNodeKind::ParamTexture {
                name: "tex".into(),
                clamp: false,
                mip: Default::default(),
            },
        ),
        n(3, 0.0, 0.0, SgNodeKind::ParticleLifetime),
        n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.5 }),
        n(5, 0.0, 0.0, SgNodeKind::Compare { op: SgCmp::Less }),
        n(6, 0.0, 0.0, SgNodeKind::Branch),
        n(7, 0.0, 0.0, SgNodeKind::ConstantColor { value: [1.0; 3] }),
    ];
    g.edges = vec![
        e(3, 0, 5, 0),
        e(4, 0, 5, 1),
        e(5, 0, 6, 0),
        e(2, 0, 6, 1),
        e(7, 0, 6, 2),
        e(6, 0, 1, 0),
    ];
    assert!(matches!(
        generate(&g),
        Err(SgError::BranchFlowForbidden { .. })
    ));
}

#[test]
fn particle_rejects_surface_and_vertex_outputs() {
    let mut wrong = ShaderGraph::new_particle("wrong-output");
    wrong.nodes[0].kind = SgNodeKind::SurfaceOutput;
    assert_eq!(
        generate(&wrong).unwrap_err(),
        SgError::OutputCount { found: 0 }
    );

    let mut vertex = ShaderGraph::new_particle("vertex-output");
    vertex.nodes.push(n(2, 0.0, 0.0, SgNodeKind::VertexOutput));
    assert!(matches!(
        generate(&vertex),
        Err(SgError::NodeKindForbidden { node: 2, .. })
    ));
}

#[test]
fn particle_rejects_object_world_scene_and_lighting_inputs() {
    let cases = vec![
        SgNodeKind::WorldPos,
        SgNodeKind::Normal,
        SgNodeKind::VertexColor,
        SgNodeKind::ObjectAlbedo,
        SgNodeKind::SampleTexture {
            mip: Default::default(),
            ty: Default::default(),
            space: Default::default(),
        },
        SgNodeKind::SceneColor,
        SgNodeKind::SampleObject,
        SgNodeKind::NumPointLights,
        SgNodeKind::PointLightByIndex,
        SgNodeKind::SampleIrradiance,
        SgNodeKind::SampleReflectionProbe,
        SgNodeKind::SampleScreenGi,
        SgNodeKind::SampleSsr,
        SgNodeKind::SurfaceParameters { params: Vec::new() },
        SgNodeKind::MaterialParameters { params: Vec::new() },
        SgNodeKind::ParamGlobal {
            name: "custom".into(),
        },
    ];
    for kind in cases {
        let mut g = ShaderGraph::new_particle("forbidden");
        g.nodes.push(n(2, 0.0, 0.0, kind.clone()));
        let port = if matches!(
            kind,
            SgNodeKind::SurfaceParameters { .. }
                | SgNodeKind::MaterialParameters { .. }
                | SgNodeKind::ParamGlobal { .. }
        ) {
            1
        } else {
            0
        };
        g.edges.push(e(2, 0, 1, port));
        assert!(
            matches!(
                generate(&g),
                Err(SgError::NodeKindForbidden { node: 2, .. })
            ),
            "{kind:?} должен отклоняться до naga"
        );
    }
}

#[test]
fn particle_only_nodes_rejected_outside_particle() {
    for kind in [
        SgNodeKind::ParticleUv,
        SgNodeKind::ParticleFlow,
        SgNodeKind::ParticleWorldNormal,
    ] {
        assert!(kind.particle_only(), "{kind:?}");
        let mut g = ShaderGraph::new_surface("surface");
        // Выход surface ждёт 9 финалов — нода запрещена ещё до них.
        g.nodes.push(n(2, 0.0, 0.0, kind.clone()));
        g.edges.push(e(2, 0, 1, 0));
        assert!(
            matches!(
                generate(&g),
                Err(SgError::NodeKindForbidden { node: 2, .. })
            ),
            "{kind:?} должен быть запрещён вне particle"
        );
    }

    // DepthFade больше не glass-only, но вне glass/particle его отсекает
    // отдельный классовый гейт.
    assert!(!SgNodeKind::DepthFade.glass_only());
    let mut surface = ShaderGraph::new_surface("surface-fade");
    surface.nodes.push(n(2, 0.0, 0.0, SgNodeKind::DepthFade));
    surface.edges.push(e(2, 0, 1, 0));
    assert!(matches!(
        generate(&surface),
        Err(SgError::NodeKindForbidden { node: 2, .. })
    ));
}

#[test]
fn particle_rejects_sampler_and_texture_object_inputs() {
    let mut sampler = ShaderGraph::new_particle("sampler");
    sampler.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::ParticleOutput),
        n(
            2,
            0.0,
            0.0,
            SgNodeKind::BakedTexture {
                layer: 0,
                clamp: false,
                mip: Default::default(),
                sampler: None,
                ty: Default::default(),
                space: Default::default(),
            },
        ),
        n(
            3,
            0.0,
            0.0,
            SgNodeKind::SamplerState {
                filter: Default::default(),
                wrap: Default::default(),
                aniso: Default::default(),
            },
        ),
    ];
    sampler.edges = vec![e(3, 0, 2, 1), e(2, 0, 1, 0)];
    assert!(matches!(
        generate(&sampler),
        Err(SgError::NodeKindForbidden { node: 3, .. })
    ));

    let mut object = ShaderGraph::new_particle("texture-object");
    object.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::ParticleOutput),
        n(2, 0.0, 0.0, SgNodeKind::SampleObject),
        n(
            3,
            0.0,
            0.0,
            SgNodeKind::TextureObject {
                obj: Default::default(),
            },
        ),
    ];
    object.edges = vec![e(3, 0, 2, 0), e(2, 0, 1, 0)];
    assert!(matches!(
        generate(&object),
        Err(SgError::NodeKindForbidden { node: 2, .. })
    ));
}

/// Дефолтное тело particles_shadow.wgsl (без графа) и граф с альфой из
/// текстуры: оба варианта — валидный WGSL для CSM и граней точечных (один
/// модуль, две vs-entry + отдельные CSM/point fs-entry), альфа читается только
/// с порта ParticleOutput (sg_particle_alpha).
#[test]
fn particle_shadow_default_and_graph_naga() {
    let src = generate_shadow(&ShaderGraph::new_particle("particle-shadow-default")).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg_particle_alpha = color.a;"));
    assert!(!src.contains("sg_alpha_from_graph"));
    for entry in [
        "fn vs_particles_shadow(",
        "fn vs_particles_point_shadow(",
        "fn fs_particles_shadow(",
        "fn fs_particles_point_shadow(",
    ] {
        assert!(src.contains(entry), "нет entry: {entry}");
    }
    // CSM — cascade_vp × world; point — точная дистанция после интерполяции world.
    assert!(src.contains("out.pos = cascade_vp * vec4f(billboard.world, 1.0);"));
    assert!(src.contains("@builtin(frag_depth) f32"));
    assert!(src.contains("return length(in.world - light_pos) * inv_range;"));
    // Срез альфы системы.
    assert!(src.contains("if (alpha < system.variants.w)"));
    assert!(src.contains("discard;"));

    let mut textured = ShaderGraph::new_particle("particle-shadow-texture");
    textured.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::ParticleOutput),
        n(
            2,
            0.0,
            0.0,
            SgNodeKind::BakedTexture {
                layer: 2,
                clamp: false,
                mip: Default::default(),
                sampler: None,
                ty: Default::default(),
                space: Default::default(),
            },
        ),
        n(3, 0.0, 0.0, SgNodeKind::SplitVec4),
    ];
    textured.edges = vec![e(2, 0, 3, 0), e(3, 3, 1, 1)];
    let src = generate_shadow(&textured).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg3_3 ="));
    assert!(src.contains("let sg_particle_alpha = sg3_3;"));
    assert!(src.contains("textureSample(material_tex, material_sampler"));
    // color-вариант того же графа по-прежнему собирается и валиден.
    let color = generate(&textured).unwrap();
    validate_wgsl(&color).unwrap();
}

/// Flow-фазы в теневой альфе: граф с ParticleFlow тянет
/// textureSampleLevel(material_data_tex) и particle_flow_uv — те же фазы,
/// что у color-прохода (обе половины crossfade смешиваются).
#[test]
fn particle_shadow_flow_alpha_naga() {
    let mut g = ShaderGraph::new_particle("particle-shadow-flow");
    g.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::ParticleOutput),
        n(2, 0.0, 0.0, SgNodeKind::ParticleFlow),
        n(3, 0.0, 0.0, SgNodeKind::SplitVec2),
    ];
    g.edges = vec![e(2, 0, 3, 0), e(3, 0, 1, 1)];
    let src = generate_shadow(&g).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("textureSampleLevel(material_data_tex, material_sampler,"));
    assert!(src.contains("particle_flow_uv("));
    assert!(src.contains("in.lifetime_t + 0.5"));
    assert!(src.contains("let sg_particle_alpha = sg3_0;"));
}

/// DepthFade/ScreenPosition в тени частиц читают основную камеру:
/// VS передаёт camera_pos отдельным varying, DepthFade берёт g_depth из
/// bgl_particles b2. Координаты shadow-atlas в эти ноды не протекают.
#[test]
fn particle_shadow_camera_inputs_use_main_camera() {
    for (i, kind) in [SgNodeKind::DepthFade, SgNodeKind::ScreenPosition]
        .into_iter()
        .enumerate()
    {
        let mut g = ShaderGraph::new_particle("particle-shadow-camera-input");
        g.nodes = vec![
            n(1, 0.0, 0.0, SgNodeKind::ParticleOutput),
            n(2, 0.0, 0.0, kind),
        ];
        g.edges = if i == 0 {
            vec![e(2, 0, 1, 1)]
        } else {
            g.nodes.push(n(3, 0.0, 0.0, SgNodeKind::SplitVec2));
            vec![e(2, 0, 3, 0), e(3, 0, 1, 1)]
        };
        let shadow = generate_shadow(&g).unwrap();
        validate_wgsl(&shadow).unwrap();
        assert!(shadow.contains("@group(1) @binding(2) var g_depth: texture_depth_2d;"));
        assert!(shadow.contains("@location(9) camera_pos: vec4f;"));
        assert!(shadow.contains(
            "out.camera_pos = frame.view_proj * vec4f(billboard.world, 1.0);"
        ));
        if i == 0 {
            assert!(shadow.contains("shadow_depth_fade(in.camera_pos, 0.5)"));
            assert!(!shadow.contains(
                "linear_depth(textureLoad(g_depth, vec2i(in.pos.xy), 0))"
            ));
        } else {
            assert!(shadow.contains("shadow_camera_uv(in.camera_pos)"));
            assert!(!shadow.contains("(in.pos.xy * frame.viewport.zw)"));
        }
        // Обычный color-вариант сохраняет прежнюю семантику in.pos.
        validate_wgsl(&generate(&g).unwrap()).unwrap();
    }
}

/// Surface-тень не задета new-портом частиц: финал — sg_alpha, флаг
/// sg_alpha_from_graph, sg_particle_alpha не появляется.
#[test]
fn surface_shadow_screen_position_uses_main_camera_varying() {
    let mut g = ShaderGraph::new_surface("surface-shadow-screen-position");
    g.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        n(2, 0.0, 0.0, SgNodeKind::ScreenPosition),
        n(3, 0.0, 0.0, SgNodeKind::SplitVec2),
    ];
    // SurfaceOutput alpha — порт 6; тень редуцируется именно до этой цепочки.
    g.edges = vec![e(2, 0, 3, 0), e(3, 0, 1, 6)];
    let src = shadow_fragment_source(
        SG_SHADOW_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("@location(6) camera_pos: vec4f,"));
    assert!(src.contains("out.camera_pos = frame.view_proj * world;"));
    assert!(src.contains("out.camera_pos = frame.view_proj * world_node;"));
    assert!(src.contains("shadow_camera_uv(in.camera_pos)"));
    assert!(!src.contains("(in.pos.xy * frame.viewport.zw)"));
}

#[test]
fn surface_shadow_alpha_golden_unchanged() {
    let mut g = ShaderGraph::new_surface("surface-shadow-regression");
    g.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        n(2, 0.0, 0.0, SgNodeKind::Uv),
        n(3, 0.0, 0.0, SgNodeKind::SplitVec2),
    ];
    g.edges = vec![e(2, 0, 3, 0), e(3, 0, 1, 6)];
    let src = shadow_fragment_source(
        SG_SHADOW_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg_alpha = sg3_0;"));
    assert!(src.contains("let sg_alpha_from_graph = true;"));
    assert!(!src.contains("sg_particle_alpha"));
}

/// Параметр-текстура в теневой альфе: страница sg_params инжектится в
/// группу 1 (bgl_particles b4), модуль валиден для обеих vs-entry.
#[test]
fn particle_shadow_param_texture_naga() {
    let mut g = ShaderGraph::new_particle("particle-shadow-param");
    g.params = vec![SgParam {
        name: "tex".into(),
        default: SgParamValue::Texture(SgTexture {
            path: "a.png".into(),
            ..Default::default()
        }),
        is_static: false,
        range: None,
        exposed: true,
        options: None,
        desc: None,
        sampler: None,
        count: None,
        array_defaults: Vec::new(),
    }];
    g.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::ParticleOutput),
        n(
            2,
            0.0,
            0.0,
            SgNodeKind::ParamTexture {
                name: "tex".into(),
                clamp: false,
                mip: Default::default(),
            },
        ),
        n(3, 0.0, 0.0, SgNodeKind::SplitVec4),
    ];
    g.edges = vec![e(2, 0, 3, 0), e(3, 3, 1, 1)];
    let src = generate_shadow(&g).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("@group(1) @binding(4) var<uniform> sg_params: SgParams;"));
    assert!(src.contains("let sg_particle_alpha = sg3_3;"));
}

/// Particle casters рисуются и при отключённых графах, и с графом:
/// группа 0/1 и quad-буфер — общие с color-проходом; глобальная
/// сортировка записей не меняется (проверка runs — passes::particles).
#[test]
fn particle_shadow_template_contract() {
    for marker in [
        "vs_particles_shadow",
        "vs_particles_point_shadow",
        "fs_particles_shadow",
        "fs_particles_point_shadow",
        "@builtin(frag_depth) f32",
        "system.variants.y < 0.5",
        "system.layers.z > 1.5",
        "@group(0) @binding(1) var<uniform> cascade_vp: mat4x4f;",
        "@group(0) @binding(2) var<uniform> sel: array<vec4<u32>, 2u>;",
        "@group(1) @binding(2) var g_depth: texture_depth_2d;",
        "@location(9) camera_pos: vec4f;",
        "shadow_depth_fade(",
    ] {
        assert!(
            PARTICLES_SHADOW_WGSL.contains(marker),
            "particles_shadow.wgsl: нет `{marker}`"
        );
    }
}
