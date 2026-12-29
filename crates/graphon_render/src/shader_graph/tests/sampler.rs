use super::*;

/// SG26e: флаг clamp текстурных нод выбирает сэмплер статически — clamp:true
/// даёт material_sampler_clamp (декларация в шаблоне, биндинг g0b7),
/// clamp:false — прежний material_sampler.
#[test]
fn sg26e_sampler_clamp_selects_clamp_sampler() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "sg26e".into(),
        params: vec![SgParam {
            name: "tex".into(),
            default: SgParamValue::Texture(SgTexture {
                path: "a.png".into(),
                ..Default::default()
            }),
            is_static: false,
            count: None,
            array_defaults: Vec::new(),
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,
        }],
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::ParamTexture {
                    name: "tex".into(),
                    clamp: true,
                    mip: Default::default(),
                },
            ),
            n(2, 0.0, 0.0, SgNodeKind::Uv),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::BakedTexture {
                    layer: 2,
                    clamp: true,
                    mip: Default::default(),
                    sampler: None,
                    ty: Default::default(),
                    space: Default::default(),
                },
            ),
            n(
                4,
                0.0,
                0.0,
                SgNodeKind::BakedTexture {
                    layer: 1,
                    clamp: false,
                    mip: Default::default(),
                    sampler: None,
                    ty: Default::default(),
                    space: Default::default(),
                },
            ),
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(2, 0, 1, 0),
            e(1, 1, 5, 1), // roughness = param.alpha
            e(2, 0, 3, 0),
            e(3, 0, 5, 0), // base_color = baked(clamp).rgb
            e(2, 0, 4, 0),
            e(4, 0, 5, 3), // emissive = baked(repeat).rgb
        ],
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("textureSample(material_tex, material_sampler_clamp, sg2_0, 2)"));
    assert!(src.contains("textureSample(material_tex, material_sampler, sg2_0, 1)"));
    // ParamTexture с clamp: sampler передаётся в проверяемое чтение дескриптора.
    // UV текстурного параметра идёт через трансформ-строку страницы
    // (Tiling/Offset): (uv * data[16].xy + data[16].zw).
    assert!(src.contains(&format!("sg_resource_sample_grad(sg_resource_parameter(sg_params.data[0], false), material_sampler_clamp, (sg2_0 * sg_params.data[{uv0}].xy + sg_params.data[{uv0}].zw),", uv0 = SG_TEX_TRANSFORM_BASE)));
    assert!(!src.contains(&format!("textureSample(material_data_tex, material_sampler_clamp, (sg2_0 * sg_params.data[{uv0}].xy + sg_params.data[{uv0}].zw),", uv0 = SG_TEX_TRANSFORM_BASE)));
}

// ── Sampler State + мип-режимы (по образцу Unity Shader Graph) ──

/// Нода SamplerState (Point/Repeat) подключена к порту «sampler» ноды
/// SampleTexture: выборка идёт статическим пресетом sg_smp_point_repeat,
/// декларация инжектится с биндингом g1b11 (SG_PRESET_BINDING_BASE). Без
/// ребра — прежний material_sampler (легаси-путь не тронут).
#[test]
fn sg_sampler_state_preset_selects_preset_sampler() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "сэмплер".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::SamplerState {
                    filter: SgSmpFilter::Point,
                    wrap: SgSmpWrap::Repeat,
                    aniso: SgSmpAniso::None,
                },
            ),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::SampleTexture {
                    mip: SgMipMode::default(),
                    ty: Default::default(),
                    space: Default::default(),
                },
            ),
            n(3, 0.0, 0.0, SgNodeKind::Uv),
            n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(3, 0, 2, 0), e(1, 0, 2, 1), e(2, 0, 4, 0)],
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        probe: None,
        structs: Vec::new(),
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    // Пресет вместо легаси-сэмплера; декларация — ровно одна, с базовым
    // биндингом таблицы (Point/Repeat — первый пресет).
    assert!(src.contains(
        "textureSample(material_tex, sg_smp_point_repeat, sg3_0, i32(object.info.w + 0.5))"
    ));
    assert!(src.contains("@group(1) @binding(11) var sg_smp_point_repeat: sampler;"));
    assert!(!src.contains("sg_smp_point_clamp"));
}

/// Мип-режимы: Lod → textureSampleLevel(tex, smp, uv, layer, lod),
/// Bias → textureSampleBias, Gradient → textureSampleGrad(tex, smp, uv,
/// layer, ddx, ddy). Неподключённые порты дают дефолты (0.0 / vec2f(0.0)).
#[test]
fn sg_sampler_state_mip_modes_emit_builtins() {
    for (mip, want) in [
        (
            SgMipMode::Lod,
            "textureSampleLevel(material_tex, material_sampler, sg9_0, 2, 0.0)",
        ),
        (
            SgMipMode::Bias,
            "textureSampleBias(material_tex, material_sampler, sg9_0, 2, 0.0)",
        ),
        (
            SgMipMode::Gradient,
            "textureSampleGrad(material_tex, material_sampler, sg9_0, 2, vec2f(0.0), vec2f(0.0))",
        ),
    ] {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "мип-режим".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(9, 0.0, 0.0, SgNodeKind::Uv),
                n(
                    10,
                    0.0,
                    0.0,
                    SgNodeKind::BakedTexture {
                        layer: 2,
                        clamp: false,
                        mip,
                        sampler: None,
                        ty: Default::default(),
                        space: Default::default(),
                    },
                ),
                n(11, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(9, 0, 10, 0), e(10, 0, 11, 0)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            probe: None,
            structs: Vec::new(),
            subgraphs: Vec::new(),
            post_stage: Default::default(),
            render_state: SgRenderState::default(),
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains(want), "{mip:?}: нет «{want}»");
    }
}

/// Гвард UI-правила анизотропии: allowed (варианты комбо) обязан совпадать
/// с таблицей на всех 27 комбинациях — иначе комбо предложит недостижимый
/// пресет (ошибка кодогена) или скроет достижимый.
#[test]
fn sg_aniso_rule_matches_preset_table() {
    for f in SgSmpFilter::ALL {
        for w in SgSmpWrap::ALL {
            for a in SgSmpAniso::ALL {
                assert_eq!(
                    a.allowed(*f, *w),
                    sg_preset_name(*f, *w, *a).is_some(),
                    "{f:?}/{w:?}/{a:?}: правило UI расходится с SG_PRESETS"
                );
            }
        }
    }
}

/// Комбинация вне таблицы пресетов (анизо у Point) — NodeKindForbidden
/// со списком валидных (как «not all modes on all platforms» у Unity).
#[test]
fn sg_sampler_state_unknown_combo_rejected() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "анизо у point".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::SamplerState {
                    filter: SgSmpFilter::Point,
                    wrap: SgSmpWrap::Repeat,
                    aniso: SgSmpAniso::A4,
                },
            ),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::SampleTexture {
                    mip: SgMipMode::default(),
                    ty: Default::default(),
                    space: Default::default(),
                },
            ),
            n(3, 0.0, 0.0, SgNodeKind::Uv),
            n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(3, 0, 2, 0), e(1, 0, 2, 1), e(2, 0, 4, 0)],
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        probe: None,
        structs: Vec::new(),
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
    };
    let err = fragment_source(MESH_WGSL, Some(&g)).unwrap_err();
    let msg = err.to_string();
    assert!(
        matches!(err, SgError::NodeKindForbidden { node: 1, .. }),
        "ожидался NodeKindForbidden, получено: {msg}"
    );
    assert!(
        msg.contains("валидные"),
        "в ошибке нет списка валидных: {msg}"
    );
}

/// SamplerState, подключённый НЕ к порту «sampler» (а в uv) — TypeMismatch
/// на кодогене, а не мусорный WGSL.
#[test]
fn sg_sampler_state_wrong_port_rejected() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "сэмплер в uv".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::SamplerState {
                    filter: SgSmpFilter::Linear,
                    wrap: SgSmpWrap::Repeat,
                    aniso: SgSmpAniso::None,
                },
            ),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::SampleTexture {
                    mip: SgMipMode::default(),
                    ty: Default::default(),
                    space: Default::default(),
                },
            ),
            n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        // Ребро в порт uv (0) вместо «sampler» (1).
        edges: vec![e(1, 0, 2, 0), e(2, 0, 3, 0)],
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        probe: None,
        structs: Vec::new(),
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
    };
    assert!(matches!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::TypeMismatch { node: 2, .. }
    ));
}

/// SamplerState вне surface (post-граф) — NodeKindForbidden: пресеты
/// биндит только geometry-группа surface-пайплайнов.
#[test]
fn sg_sampler_state_post_forbidden() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Post,
        name: "пост сэмплер".into(),
        params: vec![SgParam {
            name: "tex".into(),
            default: SgParamValue::Texture(SgTexture {
                path: "a.png".into(),
                ..Default::default()
            }),
            is_static: false,
            count: None,
            array_defaults: Vec::new(),
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,
        }],
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::ParamTexture {
                    name: "tex".into(),
                    clamp: false,
                    mip: Default::default(),
                },
            ),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::SamplerState {
                    filter: SgSmpFilter::Linear,
                    wrap: SgSmpWrap::Repeat,
                    aniso: SgSmpAniso::None,
                },
            ),
            n(3, 0.0, 0.0, SgNodeKind::PostOutput),
        ],
        edges: vec![e(1, 0, 3, 0), e(2, 0, 1, 1)],
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    let err = fragment_source(POST_WGSL, Some(&g)).unwrap_err();
    assert!(
        matches!(err, SgError::NodeKindForbidden { node: 2, .. }),
        "ожидался NodeKindForbidden, получено: {err}"
    );
}

/// YAML: SamplerState и mip сериализуются канонически (kebab-kind,
/// mip пропускается при Standard), раунд-трип сохраняет структурный ключ.
#[test]
fn sampler_state_gsg_roundtrip() {
    let mut g = ShaderGraph::new_surface("сэмплер yaml");
    g.nodes.push(n(
        1,
        0.0,
        0.0,
        SgNodeKind::SamplerState {
            filter: SgSmpFilter::Point,
            wrap: SgSmpWrap::Mirror,
            aniso: SgSmpAniso::None,
        },
    ));
    g.nodes.push(n(
        2,
        0.0,
        0.0,
        SgNodeKind::SampleTexture {
            mip: SgMipMode::Lod,
            ty: Default::default(),
            space: Default::default(),
        },
    ));
    g.edges.push(e(1, 0, 2, 1));
    let s = g.to_gsg_string().unwrap();
    assert!(
        s.contains("kind: sampler-state"),
        "нет тега sampler-state:\n{s}"
    );
    assert!(s.contains("mip: lod"), "нет mip: lod:\n{s}");
    assert!(
        !s.contains("mip: standard"),
        "standard не должен сериализоваться:\n{s}"
    );
    let g2 = ShaderGraph::from_gsg_str(&s).unwrap();
    assert_eq!(g.structure_key(), g2.structure_key());
}

/// SG26f: equirect-окружение — нода сэмплит направлением через инжектируемый
/// хелпер sg_env_sample (декларация g1b8 — только у графов с нодой);
/// запекание SampleCubemap → BakedCubemap по env-resolve; не surface — отказ.
#[test]
fn sg26f_sample_cubemap_codegen_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "sg26f".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::BakedCubemap { layer: 2 }),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::SampleCubemap {
                    path: "assets/textures/HDRI/x.exr".into(),
                },
            ),
            n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 3, 0), // base_color = env(слой 2)
            e(2, 0, 3, 3), // emissive = env(сырой → слой 0)
        ],
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    // Декларации инжектятся (g1b8), хелпер вызывается с константным слоем.
    assert!(src.contains("@group(1) @binding(8) var sg_env_tex"));
    assert!(src.contains("let sg1_0 = sg_env_sample(vec3f(0.0, 1.0, 0.0), 2);"));
    assert!(src.contains("let sg2_0 = sg_env_sample(vec3f(0.0, 1.0, 0.0), 0);"));

    // Запекание: env-resolve даёт слой; None — слой 0 + в списке missing.
    let mut raw = g.clone();
    raw.nodes[0] = n(
        1,
        0.0,
        0.0,
        SgNodeKind::SampleCubemap {
            path: "a.exr".into(),
        },
    );
    raw.nodes[1] = n(
        2,
        0.0,
        0.0,
        SgNodeKind::SampleCubemap {
            path: "a.exr".into(),
        },
    );
    let mut baked = raw.clone();
    let missing = super::bake_textures(&mut baked, &mut |_| None, &mut |_| None, &mut |p| {
        if p == "a.exr" {
            Some(3)
        } else {
            None
        }
    });
    assert!(missing.is_empty());
    assert!(matches!(
        baked.nodes[0].kind,
        SgNodeKind::BakedCubemap { layer: 3 }
    ));
    let mut baked = raw.clone();
    let missing = super::bake_textures(&mut baked, &mut |_| None, &mut |_| None, &mut |_| None);
    assert_eq!(missing.len(), 2);
    assert!(missing.iter().all(|p| p == "a.exr"));
    assert!(matches!(
        baked.nodes[0].kind,
        SgNodeKind::BakedCubemap { layer: 0 }
    ));

    // Не surface-граф — отказ (массив живёт в geometry-sg группе).
    let glass = ShaderGraph {
        kind: SgKind::Glass,
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::SampleCubemap {
                    path: "a.exr".into(),
                },
            ),
            n(2, 0.0, 0.0, SgNodeKind::GlassOutput),
        ],
        edges: vec![e(1, 0, 2, 0)],
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
        probe: None,
        ..g.clone()
    };
    assert!(matches!(
        fragment_source(GLASS_WGSL, Some(&glass)).unwrap_err(),
        SgError::NodeKindForbidden { node: 1, .. }
    ));
}
