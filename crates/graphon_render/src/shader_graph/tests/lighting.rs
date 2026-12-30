use super::*;

/// SG12a: порт custom_lighting — дефолт 0.0 (бит-в-бит стандартный
/// свет), константа 2.0 доезжает в let sg_shading_model.
#[test]
fn custom_lighting_port_and_shading_model() {
    let src = fragment_source(MESH_WGSL, Some(&ShaderGraph::new_surface("пустой"))).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg_shading_model = 0.0;"));
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "unlit".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 0, 2, 5)], // custom_lighting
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
    assert!(src.contains(&format!(
        "let sg_shading_model = sg_params.data[{c0}].x;",
        c0 = SG_CONST_BASE
    )));
}

/// SG12a: ноды света читают Frame-uniform (те же значения, что
/// deferred-пасс).
#[test]
fn light_nodes_read_frame_uniform() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "свет".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::SunDirection),
            n(2, 0.0, 0.0, SgNodeKind::SunColor),
            n(3, 0.0, 0.0, SgNodeKind::Multiply),
            n(4, 0.0, 0.0, SgNodeKind::AmbientSky),
            n(5, 0.0, 0.0, SgNodeKind::Add),
            n(6, 0.0, 0.0, SgNodeKind::CameraPos),
            n(7, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            n(8, 0.0, 0.0, SgNodeKind::NumPointLights),
        ],
        edges: vec![
            e(1, 0, 3, 0),
            e(2, 0, 3, 1),
            e(3, 0, 5, 0),
            e(4, 0, 5, 1),
            e(5, 0, 7, 3), // emissive
            e(6, 0, 7, 0), // base_color (демо-проводка)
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
    assert!(src.contains("let sg1_0 = frame.sun_dir.xyz;"));
    assert!(src.contains("let sg2_0 = (frame.sun_color.rgb * frame.sun_dir.w);"));
    assert!(src.contains("let sg4_0 = frame.ambient_sky.rgb;"));
    assert!(src.contains("let sg6_0 = frame.camera_pos.xyz;"));
    // NumPointLights недостижим от выхода (не подключён) — не эмитится.
    assert!(!src.contains("frame.params.w"));
}

/// SG12c: ShadowAtten зовёт хелпер атласа; полный модуль валиден
/// (биндинги b6/b7 объявлены в mesh.wgsl).
#[test]
fn shadow_atten_node_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "тень".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ShadowAtten),
            n(2, 0.0, 0.0, SgNodeKind::SunColor),
            n(3, 0.0, 0.0, SgNodeKind::Multiply),
            n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            n(5, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
        ],
        edges: vec![
            e(1, 0, 3, 0),
            e(2, 0, 3, 1),
            e(3, 0, 4, 3), // emissive = солнце × тень
            e(5, 0, 4, 5), // custom_lighting = 1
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
    assert!(src.contains("let sg1_0 = sg_custom_shadow(in.world, geom_n);"));
    assert!(src.contains("let strength = clamp(frame.shadows.x, 0.0, 1.0);"));
    let plane = src
        .find("sg_csm_surface_plane = csm_unit_plane(dpdx(in.world), dpdy(in.world)")
        .unwrap();
    let sample = src.find("let sg1_0 = sg_custom_shadow(").unwrap();
    assert!(plane < sample);
    assert!(src.contains("all(world == sg_csm_surface_world) && surface_n"));
    assert!(src.contains("select(normal, sg_csm_surface_plane, on_surface)"));
    assert!(src.contains("csm_visibility(sg_shadow_atlas, world, plane, vec2f(0.0))"));
    assert!(src.contains("return mix(1.0, vis, strength);"));
    assert!(src.contains(&format!(
        "let sg_shading_model = sg_params.data[{c0}].x;",
        c0 = SG_CONST_BASE
    )));
}

/// В ShadowCaster ShadowAtten не читает depth-target: нейтральный stub
/// сохраняет графовую alpha/cutout-цепочку и WGSL остаётся валиден.
#[test]
fn shadow_atten_alpha_uses_shadow_caster_stub() {
    let mut g = ShaderGraph::new_surface("shadow-atten-alpha");
    g.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        n(2, 0.0, 0.0, SgNodeKind::ShadowAtten),
    ];
    g.edges = vec![e(2, 0, 1, 6)];
    let src = shadow_fragment_source(
        SG_SHADOW_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("fn sg_custom_shadow(_world: vec3f, _normal: vec3f) -> f32"));
    assert!(src.contains("let sg2_0 = sg_custom_shadow(in.world, geom_n);"));
    assert!(src.contains("let sg_alpha = sg2_0;"));
    assert!(!src.contains("var sg_shadow_atlas"));
    assert!(!src.contains("sg_csm_surface_plane"));
}

/// Спот-затухание: SpotAtten зовёт spot_factor с индексом огня и L;
/// выходы dir/spot/cone у PointLightByIndex читают dir_kind/cone.
#[test]
fn spot_atten_and_point_light_extra_outputs() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "спот".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::PointLightByIndex),
            n(2, 0.0, 0.0, SgNodeKind::SpotAtten),
            n(3, 0.0, 0.0, SgNodeKind::Multiply),
            n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            n(5, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
            n(6, 0.0, 0.0, SgNodeKind::CombineVec3),
            n(7, 0.0, 0.0, SgNodeKind::SplitVec2),
            n(8, 0.0, 0.0, SgNodeKind::SplitVec3),
        ],
        edges: vec![
            e(5, 0, 1, 0), // index = 1
            e(1, 0, 2, 1), // l = pos огня (демо-проводка)
            e(5, 0, 2, 0), // index
            e(2, 0, 3, 0),
            e(1, 2, 3, 1), // × color
            e(3, 0, 4, 3), // emissive
            e(1, 3, 8, 0), // dir → split3
            e(8, 0, 6, 0), // dir.x → combine.x
            e(1, 4, 6, 1), // spot → combine.y
            e(1, 5, 7, 0), // cone → split2
            e(7, 0, 6, 2), // cone.x → combine.z
            e(6, 0, 4, 0), // base_color
            e(5, 0, 4, 5), // custom_lighting = 1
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
    assert!(src.contains(&format!(
        "spot_factor(point_lights[u32(max(sg_params.data[{c0}].x, 0.0))]",
        c0 = SG_CONST_BASE
    )));
    assert!(src.contains(".dir_kind.xyz"));
    assert!(src.contains(".dir_kind.w"));
    assert!(src.contains(".cone.xy"));
}

/// Э4 (v2 forward_lit): кодоген surface-графа на forward-шаблонах валиден
/// (naga) при группе 2 — световой набор shading.wgsl занимает группу 1,
/// графовые ресурсы (instances/страница параметров) живут на 2. Ловит
/// регресс трёхгруппового лейаута вариантных forward-пайплайнов.
#[test]
fn forward_source_group2_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "golden-fwd".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 0, 2, 0)],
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
    let lit = fragment_source_with_group(
        MESH_FORWARD_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
        2,
    )
    .unwrap();
    validate_wgsl(&lit).unwrap();
    assert!(
        lit.contains("@group(2) @binding(0) var<storage, read> instances"),
        "графовые ресурсы обязаны инжектиться на группу 2 (свет — 1)"
    );
    let fill = fragment_source_with_group(
        MESH_FORWARD_FILL_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
        2,
    )
    .unwrap();
    validate_wgsl(&fill).unwrap();
}

/// Э4 (v2 forward_lit): ShadowAtten во forward-SG — атлас инжектится на
/// группу 2 (b6/b7 зарезервированы в bgl_geometry_sg за атласом; кодоген
/// переписывает только номер группы). Раньше весь вариантный forward-пасс
/// молча отваливался на валидации и граф терялся в дефолтных пайплайнах.
#[test]
fn forward_shadow_atten_group2_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "fwd-тень".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ShadowAtten),
            n(2, 0.0, 0.0, SgNodeKind::SunColor),
            n(3, 0.0, 0.0, SgNodeKind::Multiply),
            n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            n(5, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
        ],
        edges: vec![
            e(1, 0, 3, 0),
            e(2, 0, 3, 1),
            e(3, 0, 4, 3), // emissive = солнце × тень
            e(5, 0, 4, 5), // custom_lighting = 1
        ],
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
    let lit = fragment_source_with_group(
        MESH_FORWARD_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
        2,
    )
    .unwrap();
    validate_wgsl(&lit).unwrap();
    assert!(
        lit.contains("@group(2) @binding(6) var sg_shadow_atlas: texture_depth_2d"),
        "атлас ShadowAtten обязан инжектиться на группу 2"
    );
    // fill-вариант того же графа тоже валиден (атлас туда же, bgl общий).
    let fill = fragment_source_with_group(
        MESH_FORWARD_FILL_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
        2,
    )
    .unwrap();
    validate_wgsl(&fill).unwrap();
}

/// Тень точечного (38d): PointShadowAtten зовёт sg_point_shadow с индексом
/// огня; атлас инжектится на b24 (без нового сэмплера — сравнение ручное
/// через material_sampler); полный модуль валиден.
#[test]
fn point_shadow_atten_node_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "тень-точечного".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::PointShadowAtten),
            n(2, 0.0, 0.0, SgNodeKind::PointLightByIndex),
            n(3, 0.0, 0.0, SgNodeKind::Multiply),
            n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            n(5, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
        ],
        edges: vec![
            e(5, 0, 1, 0), // index
            e(5, 0, 2, 0), // index
            e(1, 0, 3, 0),
            e(2, 2, 3, 1), // × color
            e(3, 0, 4, 3), // emissive
            e(5, 0, 4, 5), // custom_lighting = 1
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
    assert!(src.contains("@group(1) @binding(24) var sg_point_atlas: texture_depth_2d"));
    assert!(src.contains(&format!("sg_point_shadow(in.world, in.normal, point_lights[u32(max(sg_params.data[{c0}].x, 0.0))], material_sampler)", c0 = SG_CONST_BASE)
    ));
    // Без ноды — ни атласа, ни хелпера (пер-графовый инжект).
    let empty = fragment_source(MESH_WGSL, Some(&ShaderGraph::new_surface("пустой"))).unwrap();
    assert!(!empty.contains("sg_point_atlas"));
    assert!(!empty.contains("sg_point_shadow"));
}

/// Тень точечного на forward-шаблонах: декларации перебиндиваются на
/// группу 2 (как солнечный атлас).
#[test]
fn forward_point_shadow_group2_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "fwd-тень-точечного".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::PointShadowAtten),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            n(3, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
        ],
        edges: vec![e(1, 0, 2, 3), e(3, 0, 2, 5)],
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
    let lit = fragment_source_with_group(
        MESH_FORWARD_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
        2,
    )
    .unwrap();
    validate_wgsl(&lit).unwrap();
    assert!(
        lit.contains("@group(2) @binding(24) var sg_point_atlas: texture_depth_2d"),
        "атлас точечных теней обязан инжектиться на группу 2"
    );
    let fill = fragment_source_with_group(
        MESH_FORWARD_FILL_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
        2,
    )
    .unwrap();
    validate_wgsl(&fill).unwrap();
}

/// Экранные GI/SSR (поздний custom-indirect проход): ранний deferred-вариант
/// получает заглушки = 0 и принудительный custom direct, late-вариант —
/// настоящие биндинги группы 3; forward/shadow остаются на заглушках.
#[test]
fn directional_gi_nodes_early_and_late() {
    use SgNodeKind::*;
    for kind in [
        SampleDirectionalGi,
        GiDominantDirection,
        GiDirectionality,
        GiConfidence,
        SampleApvGi,
    ] {
        let mut g = ShaderGraph::new_surface("Directional GI");
        g.nodes = vec![n(1, 0., 0., kind.clone()), n(2, 0., 0., SurfaceOutput)];
        g.edges = vec![e(1, 0, 2, 3)];
        assert!(kind.fragment_only() && kind.surface_only());
        let early = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&early).unwrap();
        assert_eq!(
            graph_uses_screen_indirect(&g, &NoFnSource),
            kind.late_indirect_only()
        );
        if kind.late_indirect_only() {
            assert!(!early.contains("var filtered_l00"));
            let late = late_fragment_source_with(
                MESH_WGSL,
                &g,
                &BTreeMap::new(),
                &NoFnSource,
                &SgCustomParams::default(),
            )
            .unwrap();
            validate_wgsl(&late).unwrap();
            assert!(late.contains("sg_directional_gi.wgsl") || late.contains("var filtered_l00"));
            let shadow = shadow_fragment_source(
                SG_SHADOW_WGSL,
                &g,
                &BTreeMap::new(),
                &NoFnSource,
                &SgCustomParams::default(),
            )
            .unwrap();
            validate_wgsl(&shadow).unwrap();
            g.edges.clear();
            assert!(!graph_uses_screen_indirect(&g, &NoFnSource));
        } else {
            assert!(early.contains("fn sg_sample_apv_gi"));
        }
    }
}

#[test]
fn screen_indirect_nodes_early_and_late() {
    let mut g = ShaderGraph::new_surface("экранный indirect");
    g.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::SampleScreenGi),
        n(2, 0.0, 0.0, SgNodeKind::SampleSsr),
        n(3, 0.0, 0.0, SgNodeKind::Add),
        n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        n(5, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
    ];
    g.edges = vec![e(1, 0, 3, 0), e(2, 0, 3, 1), e(3, 0, 4, 3), e(5, 0, 4, 5)];
    assert!(graph_uses_screen_indirect(&g, &NoFnSource));
    assert!(graph_requires_forward_late_resolve(&g, &NoFnSource));

    let early = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&early).unwrap();
    assert!(early.contains("Экранные GI/SSR: ранняя фаза"));
    assert!(early.contains("sg_sample_screen_gi((in.pos.xy * frame.viewport.zw))"));
    assert!(early.contains("sg_sample_ssr((in.pos.xy * frame.viewport.zw))"));
    assert!(!early.contains("var sg_gi_tex"));
    assert!(!early.contains("var sg_ssr_delta"));
    assert!(
        !early.contains("fn sg_sample_directional_gi("),
        "preserve legacy export header"
    );
    // Поздний проход заменяет весь цвет → движковой прямой свет не нужен,
    // ранний direct-only цвет совпадает с пересчётом.
    assert!(early.contains("let sg_shading_model = 1.0;"));

    let late = late_fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&late).unwrap();
    assert!(late.contains("@group(3) @binding(0) var sg_gi_tex"));
    assert!(late.contains("@group(3) @binding(1) var sg_ssr_delta"));
    assert!(late.contains("@group(3) @binding(2) var sg_screen_depth"));
    assert!(!late.contains("Экранные GI/SSR: ранняя фаза"));
    assert!(!late.contains("let sg_shading_model = 1.0;"));
    assert!(late.contains(
        "fn fs_gbuffer_late(in: VsOutGBuffer, @builtin(front_facing) ff: bool) -> @location(0) vec4f"
    ));
    assert!(late.contains("return vec4f(surface.emissive, 1.0);"));

    let forward = fragment_source_with_group(
        MESH_FORWARD_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
        2,
    )
    .unwrap();
    validate_wgsl(&forward).unwrap();
    assert!(forward.contains("Экранные GI/SSR: ранняя фаза"));
    assert!(!forward.contains("var sg_gi_tex"));
    // Forward graphs sampling GI/SSR need a second, selective resolve.
    // The early geometry draw must keep its zero-valued screen stubs.
    let forward_late = forward_fragment_late_source_with(
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&forward_late).unwrap();
    assert!(forward_late.contains("@group(3) @binding(0) var sg_gi_tex"));
    assert!(forward_late.contains("@group(3) @binding(1) var sg_ssr_delta"));
    assert!(forward_late.contains("@group(3) @binding(17) var fade_depth"));
    assert!(!forward_late.contains("Экранные GI/SSR: ранняя фаза"));

    let shadow = shadow_fragment_source(
        SG_SHADOW_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&shadow).unwrap();
    assert!(shadow.contains("Экранные GI/SSR: ранняя фаза"));

    let empty = ShaderGraph::new_surface("пустой");
    assert!(!graph_uses_screen_indirect(&empty, &NoFnSource));
    let empty_src = fragment_source(MESH_WGSL, Some(&empty)).unwrap();
    assert!(!empty_src.contains("sg_sample_screen_gi"));
    assert!(!empty_src.contains("sg_sample_ssr"));
}

/// Экранные ноды внутри .gsf: детект идёт через used_fn_bodies, декларации
/// инжектятся в surface-хост (stubs early / decls late) один раз.
#[test]
fn screen_indirect_inside_gsf_detected() {
    let output = SgFnPin {
        name: "gi".into(),
        ty: "vec3f".into(),
        default: String::new(),
    };
    let input = SgFnPin {
        name: "uv".into(),
        ty: "vec2f".into(),
        default: "vec2f(0.0)".into(),
    };
    let mut function = ShaderGraph::new_function("screen_gi_fn");
    function.nodes = vec![
        n(
            10,
            0.0,
            0.0,
            SgNodeKind::FunctionInput {
                name: input.name.clone(),
                ty: input.ty.clone(),
                default: input.default.clone(),
            },
        ),
        n(1, 0.0, 0.0, SgNodeKind::SampleScreenGi),
        n(
            2,
            0.0,
            0.0,
            SgNodeKind::FunctionOutput {
                outputs: vec![output.clone()],
            },
        ),
    ];
    function.edges = vec![e(10, 0, 1, 0), e(1, 0, 2, 0)];
    let fns = super::functions::fn_map(vec![(
        "shader_graphs/functions/screen_gi_fn.gsf",
        89,
        function,
    )]);

    let mut g = ShaderGraph::new_surface("вызов screen-gi функции");
    g.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        n(
            2,
            0.0,
            0.0,
            SgNodeKind::FunctionCall {
                name: "screen_gi_fn".into(),
                uid: 89,
                path: "shader_graphs/functions/screen_gi_fn.gsf".into(),
                args: vec![input],
                rets: vec![output],
            },
        ),
        n(3, 0.0, 0.0, SgNodeKind::ScreenPosition),
    ];
    g.edges = vec![e(3, 0, 2, 0), e(2, 0, 1, 3)];
    assert!(graph_uses_screen_indirect(&g, &fns));

    let early = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fns,
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&early).unwrap();
    assert!(early.contains("Экранные GI/SSR: ранняя фаза"));
    assert!(early.contains("let sg_shading_model = 1.0;"));

    let late = late_fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fns,
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&late).unwrap();
    assert!(late.contains("@group(3) @binding(0) var sg_gi_tex"));
}

/// Болтающаяся (неподключённая) экранная нода НЕ меняет материал: ни force
/// shading model, ни late-варианта; stubs инжектятся лишь для покрытия
/// эмитимых тел (безвредны).
#[test]
fn screen_indirect_dangling_node_is_inert() {
    let mut g = ShaderGraph::new_surface("болтающаяся нода");
    g.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::SampleScreenGi),
        n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        n(3, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
    ];
    g.edges = vec![e(3, 0, 2, 5)];
    assert!(!graph_uses_screen_indirect(&g, &NoFnSource));
    let early = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&early).unwrap();
    assert!(!early.contains("let sg_shading_model = 1.0;"));
}

/// Вызов .gsf с экранной нодой внутри collapsed-подграфа: детект обязан
/// развернуть подграф (как кодоген), иначе decls не инжектятся и модуль
/// падает на валидации.
#[test]
fn screen_indirect_inside_collapsed_subgraph() {
    let output = SgFnPin {
        name: "gi".into(),
        ty: "vec3f".into(),
        default: String::new(),
    };
    let input = SgFnPin {
        name: "uv".into(),
        ty: "vec2f".into(),
        default: "vec2f(0.0)".into(),
    };
    let mut function = ShaderGraph::new_function("screen_gi_fn");
    function.nodes = vec![
        n(
            10,
            0.0,
            0.0,
            SgNodeKind::FunctionInput {
                name: input.name.clone(),
                ty: input.ty.clone(),
                default: input.default.clone(),
            },
        ),
        n(1, 0.0, 0.0, SgNodeKind::SampleScreenGi),
        n(
            2,
            0.0,
            0.0,
            SgNodeKind::FunctionOutput {
                outputs: vec![output.clone()],
            },
        ),
    ];
    function.edges = vec![e(10, 0, 1, 0), e(1, 0, 2, 0)];
    let fns = super::functions::fn_map(vec![(
        "shader_graphs/functions/screen_gi_fn.gsf",
        89,
        function,
    )]);

    let mut g = ShaderGraph::new_surface("вызов в подграфе");
    g.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        n(
            2,
            0.0,
            0.0,
            SgNodeKind::FunctionCall {
                name: "screen_gi_fn".into(),
                uid: 89,
                path: "shader_graphs/functions/screen_gi_fn.gsf".into(),
                args: vec![input],
                rets: vec![output],
            },
        ),
        n(3, 0.0, 0.0, SgNodeKind::ScreenPosition),
    ];
    g.edges = vec![e(3, 0, 2, 0), e(2, 0, 1, 3)];
    crate::shader_graph::collapse(&mut g, &[2], "подграф вызова").unwrap();
    assert!(graph_uses_screen_indirect(&g, &fns));

    let early = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fns,
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&early).unwrap();
    assert!(early.contains("Экранные GI/SSR: ранняя фаза"));

    let late = late_fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fns,
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&late).unwrap();
    assert!(late.contains("@group(3) @binding(0) var sg_gi_tex"));
}

/// APV и reflection-пробы: per-graph инжект, полный surface/forward WGSL
/// валиден, shadow-вариант не тащит ресурсы эмиссионной ветки.
#[test]
fn irradiance_and_reflection_probe_nodes_validate() {
    let mut g = ShaderGraph::new_surface("пробы в графе");
    g.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::SampleIrradiance),
        n(2, 0.0, 0.0, SgNodeKind::SampleReflectionProbe),
        n(3, 0.0, 0.0, SgNodeKind::Add),
        n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        n(5, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
    ];
    g.edges = vec![e(1, 0, 3, 0), e(2, 0, 3, 1), e(3, 0, 4, 3), e(5, 0, 4, 5)];
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert_eq!(
        crate::shader_code::validate_shader_code(&src),
        Ok(SgKind::Surface)
    );
    assert!(src.contains("@group(1) @binding(26) var<uniform> sg_apv_table"));
    assert!(src.contains("@group(1) @binding(27) var<storage, read> sg_apv_sh"));
    assert!(src.contains("@group(1) @binding(28) var sg_reflection_cubes"));
    assert!(src.contains("@group(1) @binding(29) var<uniform> sg_reflection_params"));
    assert!(src.contains("sg_sample_irradiance(in.world, geom_n)"));
    assert!(src.contains(
        "sg_sample_reflection_probe(in.world, geom_n, normalize(frame.camera_pos.xyz - in.world), object.params.x"
    ));

    let forward = fragment_source_with_group(
        MESH_FORWARD_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
        2,
    )
    .unwrap();
    validate_wgsl(&forward).unwrap();
    assert!(forward.contains("@group(2) @binding(26) var<uniform> sg_apv_table"));
    assert!(forward.contains("@group(2) @binding(28) var sg_reflection_cubes"));

    let shadow = shadow_fragment_source(
        SG_SHADOW_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&shadow).unwrap();
    assert!(!shadow.contains("sg_apv_"));
    assert!(!shadow.contains("sg_reflection_"));

    let empty = fragment_source(MESH_WGSL, Some(&ShaderGraph::new_surface("пустой"))).unwrap();
    assert!(!empty.contains("sg_apv_"));
    assert!(!empty.contains("sg_reflection_"));
}

/// Ноды в .gsf компилируются в контексте surface-потребителя: декларации
/// APV/probe инжектятся один раз, а per-object код reflection-пробы приходит
/// скрытым аргументом функции вместо обращения к несуществующему `object`.
#[test]
fn indirect_probe_nodes_inside_gsf_use_surface_host() {
    let output = SgFnPin {
        name: "indirect".into(),
        ty: "vec3f".into(),
        default: String::new(),
    };
    let input = |name: &str, ty: &str, default: &str| SgFnPin {
        name: name.into(),
        ty: ty.into(),
        default: default.into(),
    };
    let inputs = vec![
        input("world", "vec3f", "vec3f(0.0)"),
        input("normal", "vec3f", "vec3f(0.0, 1.0, 0.0)"),
        input("view", "vec3f", "vec3f(0.0, 0.0, 1.0)"),
        input("roughness", "f32", "0.5"),
    ];
    let mut function = ShaderGraph::new_function("indirect_fn");
    function.nodes = vec![
        n(
            10,
            0.0,
            0.0,
            SgNodeKind::FunctionInput {
                name: inputs[0].name.clone(),
                ty: inputs[0].ty.clone(),
                default: inputs[0].default.clone(),
            },
        ),
        n(
            11,
            0.0,
            0.0,
            SgNodeKind::FunctionInput {
                name: inputs[1].name.clone(),
                ty: inputs[1].ty.clone(),
                default: inputs[1].default.clone(),
            },
        ),
        n(
            12,
            0.0,
            0.0,
            SgNodeKind::FunctionInput {
                name: inputs[2].name.clone(),
                ty: inputs[2].ty.clone(),
                default: inputs[2].default.clone(),
            },
        ),
        n(
            13,
            0.0,
            0.0,
            SgNodeKind::FunctionInput {
                name: inputs[3].name.clone(),
                ty: inputs[3].ty.clone(),
                default: inputs[3].default.clone(),
            },
        ),
        n(1, 0.0, 0.0, SgNodeKind::SampleIrradiance),
        n(6, 0.0, 0.0, SgNodeKind::SampleReflectionProbe),
        n(7, 0.0, 0.0, SgNodeKind::Add),
        n(
            2,
            0.0,
            0.0,
            SgNodeKind::FunctionOutput {
                outputs: vec![output.clone()],
            },
        ),
    ];
    function.edges = vec![
        e(10, 0, 1, 0),
        e(11, 0, 1, 1),
        e(10, 0, 6, 0),
        e(11, 0, 6, 1),
        e(12, 0, 6, 2),
        e(13, 0, 6, 3),
        e(1, 0, 7, 0),
        e(6, 0, 7, 1),
        e(7, 0, 2, 0),
    ];
    let fns = super::functions::fn_map(vec![(
        "shader_graphs/functions/indirect_fn.gsf",
        88,
        function,
    )]);

    let mut g = ShaderGraph::new_surface("вызов indirect-функции");
    g.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        n(
            2,
            0.0,
            0.0,
            SgNodeKind::FunctionCall {
                name: "indirect_fn".into(),
                uid: 88,
                path: "shader_graphs/functions/indirect_fn.gsf".into(),
                args: inputs,
                rets: vec![output],
            },
        ),
        n(3, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
        n(4, 0.0, 0.0, SgNodeKind::WorldPos),
        n(5, 0.0, 0.0, SgNodeKind::Normal),
        n(6, 0.0, 0.0, SgNodeKind::ViewDirection),
        n(7, 0.0, 0.0, SgNodeKind::ObjectRoughness),
    ];
    g.edges = vec![
        e(4, 0, 2, 0),
        e(5, 0, 2, 1),
        e(6, 0, 2, 2),
        e(7, 0, 2, 3),
        e(2, 0, 1, 3),
        e(3, 0, 1, 5),
    ];
    let src = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fns,
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("fn sg_fn_indirect_fn"));
    assert!(src.contains("@group(1) @binding(26) var<uniform> sg_apv_table"));
    assert!(src.contains("sg_sample_irradiance("));
    assert!(src.contains("sg_reflection_probe_code(sg_object_params6w)"));
    assert!(src.contains("sg_fn_indirect_fn(sg4_0, sg5_0, sg6_0, sg7_0, object.params6.w)"));
}

/// Обе ноды относятся только к surface: палитра использует тот же флаг,
/// кодоген glass отклоняет их до эмиссии отсутствующих биндингов.
#[test]
fn indirect_probe_nodes_are_surface_only() {
    for kind in [
        SgNodeKind::SampleIrradiance,
        SgNodeKind::SampleReflectionProbe,
    ] {
        assert!(kind.surface_only());
        assert!(kind.fragment_only());
        let mut g = ShaderGraph::new_surface("классовый гейт");
        g.kind = SgKind::Glass;
        g.nodes = vec![
            n(1, 0.0, 0.0, kind),
            n(2, 0.0, 0.0, SgNodeKind::GlassOutput),
        ];
        g.edges = vec![e(1, 0, 2, 0)];
        let err = fragment_source(GLASS_WGSL, Some(&g))
            .unwrap_err()
            .to_string();
        assert!(err.contains("surface/MaterialPass"), "{err}");
    }
}

/// Per-графный срез альфы в тенях: shadow_fragment_source редуцирует блок
/// обратным DFS до порта «Альфа» — эмиссионная ветка не эмитится, TBN-
/// эпилог поверхности и инжект теневого атласа отсутствуют, флаг
/// sg_alpha_from_graph поднят (эпилог снимает текстурный гейт среза).
#[test]
fn sg_shadow_alpha_pruning_codegen() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "тень-альфа".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(2, 0.0, 0.0, SgNodeKind::Uv),
            n(3, 0.0, 0.0, SgNodeKind::SplitVec2),
            n(4, 0.0, 0.0, SgNodeKind::Time),
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 5, 0), // albedo ← ObjectAlbedo (мёртвая для тени ветка)
            e(2, 0, 3, 0),
            e(3, 0, 5, 6), // alpha ← uv.x (живая)
            e(4, 0, 5, 3), // emissive ← Time (мёртвая)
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
    let src = shadow_fragment_source(
        SG_SHADOW_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&src).unwrap();
    assert!(
        src.contains("let sg_alpha = sg3_0;"),
        "альфа из uv.x:\n{src}"
    );
    assert!(
        src.contains("let sg_alpha_from_graph = true;"),
        "флаг графовой альфы:\n{src}"
    );
    assert!(
        !src.contains("sg4_0"),
        "Time-ветка (emissive) не эмитится:\n{src}"
    );
    assert!(!src.contains("sg1_0"), "альбедо-ветка не эмитится:\n{src}");
    assert!(
        !src.contains("let n_view = (frame.view * vec4f(sg_n"),
        "TBN-эпилог поверхности отсутствует:\n{src}"
    );
    assert!(
        !src.contains("sg_shadow_atlas") && !src.contains("sg_custom_shadow"),
        "инжект теневого атласа отсутствует (feedback с таргетом пасса):\n{src}"
    );
    // Маркерные строки заменены полностью (в обеих VS — тоже). Литералы
    // без // префикса не проверяем: заголовочный комментарий шаблона их
    // упоминает.
    for m in [
        "//%SG_BEGIN%",
        "//%SG_END%",
        "//%SG_VS_BEGIN%",
        "//%SG_VS_END%",
        "//%SG_VSOUT_EXTRA%",
        "//%SG_VSOUT_INIT%",
    ] {
        assert!(
            !src.contains(m),
            "маркер {m} не заменён:
{src}"
        );
    }
}

/// Теневой вариант без графовой альфы: порт не подключен — сгенерированный
/// блок даёт дефолт 1.0, эпилог валиден; чистый шаблон (дефолтное тело =
/// семантика fs_shadow) валиден сам по себе.
#[test]
fn sg_shadow_default_body_valid() {
    let mut g = ShaderGraph::new_surface("тень-дефолт"); // выход — id 1
    g.nodes.push(n(2, 0.0, 0.0, SgNodeKind::ObjectAlbedo));
    g.edges.push(e(2, 0, 1, 0)); // только albedo
    let src = shadow_fragment_source(
        SG_SHADOW_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&src).unwrap();
    assert!(
        src.contains("let sg_alpha_from_graph = true;"),
        "флаг поднят и при дефолтной альфе (гейт «слой > 0» эпилога решает):\n{src}"
    );
    // Чистый шаблон — общий фолбэк вариантов без теневого модуля.
    validate_wgsl(SG_SHADOW_WGSL).unwrap();
}

#[test]
fn contact_shadow_node_uses_phase_correct_bindings() {
    let mut g = ShaderGraph::new_surface("Contact shadows");
    g.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::ContactShadowAtten),
        n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
    ];
    g.edges = vec![e(1, 0, 2, 3)];
    assert!(graph_uses_screen_indirect(&g, &NoFnSource));
    let early = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&early).unwrap();
    assert!(early.contains("fn sg_contact_shadow("));
    assert!(!early.contains("var sg_contact_sun"));
    let late = late_fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&late).unwrap();
    assert!(late.contains("@group(3) @binding(10) var sg_contact_sun"));
    let forward = fragment_source_with_group(
        MESH_FORWARD_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
        2,
    )
    .unwrap();
    validate_wgsl(&forward).unwrap();
    assert!(forward.contains("@group(1) @binding(18) var sg_contact_sun"));
}

#[test]
fn vgsf_nodes_use_current_late_bindings() {
    for kind in [
        SgNodeKind::RawShadowAtten,
        SgNodeKind::ShadowVariance,
        SgNodeKind::ShadowPenumbra,
        SgNodeKind::ShadowHitDistance,
        SgNodeKind::ShadowHistoryConfidence,
    ] {
        let mut g = ShaderGraph::new_surface("VGSF");
        g.nodes = vec![
            n(1, 0.0, 0.0, kind),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ];
        g.edges = vec![e(1, 0, 2, 3)];
        assert!(graph_uses_screen_indirect(&g, &NoFnSource));
        assert!(
            !graph_requires_forward_late_resolve(&g, &NoFnSource),
            "VGSF data is available in the early Forward pass"
        );
        let early = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&early).unwrap();
        assert!(!early.contains("var sg_vgsf_moments"));
        let late = late_fragment_source_with(
            MESH_WGSL,
            &g,
            &BTreeMap::new(),
            &NoFnSource,
            &SgCustomParams::default(),
        )
        .unwrap();
        validate_wgsl(&late).unwrap();
        assert!(late.contains("@group(3) @binding(12) var sg_vgsf_moments"));
        let forward = forward_fragment_source_with(
            &g,
            &BTreeMap::new(),
            &NoFnSource,
            &SgCustomParams::default(),
        )
        .unwrap();
        validate_wgsl(&forward).unwrap();
        assert!(forward.contains("@group(3) @binding(12) var sg_vgsf_moments"));
        for base in [MESH_FORWARD_FILL_WGSL, MESH_FORWARD_WGSL] {
            let capture_or_fill = fragment_source_with_group(
                base,
                &g,
                &BTreeMap::new(),
                &NoFnSource,
                &SgCustomParams::default(),
                2,
            )
            .unwrap();
            validate_wgsl(&capture_or_fill).unwrap();
            assert!(!capture_or_fill.contains("var sg_vgsf_moments"));
        }
    }
}

#[test]
fn forward_late_shares_receiver_and_geometry_shadow_atlas_bindings() {
    for shadow in [SgNodeKind::ShadowAtten, SgNodeKind::PointShadowAtten] {
        let mut g = ShaderGraph::new_surface("late light aliases");
        g.nodes = vec![
            n(1, 0.0, 0.0, shadow),
            n(2, 0.0, 0.0, SgNodeKind::SampleScreenGi),
            n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ];
        g.edges = vec![e(1, 0, 3, 3), e(2, 0, 3, 0)];
        let late = forward_fragment_late_source_with(
            &g,
            &BTreeMap::new(),
            &NoFnSource,
            &SgCustomParams::default(),
        )
        .unwrap();
        validate_wgsl(&late).unwrap();
        assert!(late.contains("let receiver = forward_live_decal_material("));
        for (binding, name) in [(6, "sun_shadow_atlas"), (24, "point_atlas")] {
            assert!(late.contains(&format!("@group(2) @binding({binding}) var {name}:")));
        }
        assert!(!late.contains("var sg_shadow_atlas:"));
        assert!(!late.contains("var sg_point_atlas:"));
    }
}
