use super::*;

/// Поверхностный граф из узлов/рёбер (общая обвязка тестов ветвления).
fn graph(name: &str, nodes: Vec<SgNode>, edges: Vec<SgEdge>) -> ShaderGraph {
    ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: name.into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes,
        edges,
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
    }
}

fn scalar(id: u64, v: f32) -> SgNode {
    n(id, 0.0, 0.0, SgNodeKind::ConstantScalar { value: v })
}

fn color(id: u64, v: [f32; 3]) -> SgNode {
    n(id, 0.0, 0.0, SgNodeKind::ConstantColor { value: v })
}

/// UV.x < 0.5 — неоднородное условие; Time < 0.5 — однородное.
fn uv_less() -> Vec<SgNode> {
    vec![
        n(1, 0.0, 0.0, SgNodeKind::Uv),
        n(2, 0.0, 0.0, SgNodeKind::SplitVec2),
        scalar(3, 0.5),
        n(4, 0.0, 0.0, SgNodeKind::Compare { op: SgCmp::Less }),
    ]
}

fn time_less() -> Vec<SgNode> {
    vec![
        n(1, 0.0, 0.0, SgNodeKind::Time),
        scalar(3, 0.5),
        n(4, 0.0, 0.0, SgNodeKind::Compare { op: SgCmp::Less }),
    ]
}

fn branch_graph(
    mut nodes: Vec<SgNode>,
    cond_edges: Vec<SgEdge>,
    then_from: u64,
    else_from: u64,
) -> ShaderGraph {
    nodes.push(n(7, 0.0, 0.0, SgNodeKind::Branch));
    nodes.push(n(9, 0.0, 0.0, SgNodeKind::SurfaceOutput));
    let mut edges = cond_edges;
    edges.push(e(4, 0, 7, 0)); // cond
    edges.push(e(then_from, 0, 7, 1));
    edges.push(e(else_from, 0, 7, 2));
    edges.push(e(7, 0, 9, 0));
    graph("branch", nodes, edges)
}

/// Базовое ветвление: var выходного типа + if/else с присваиваниями,
/// невыбранная ветка — внутри своего блока (лениво), WGSL валиден.
#[test]
fn branch_emits_typed_var_and_if_else() {
    let g = branch_graph(
        {
            let mut v = uv_less();
            v.push(scalar(5, 0.2));
            v.push(scalar(8, 0.8));
            v.push(n(6, 0.0, 0.0, SgNodeKind::Multiply));
            v.push(n(10, 0.0, 0.0, SgNodeKind::Multiply));
            v
        },
        vec![
            e(1, 0, 2, 0),
            e(2, 0, 4, 0),
            e(3, 0, 4, 1),
            e(1, 0, 6, 0),
            e(5, 0, 6, 1),
            e(1, 0, 10, 0),
            e(8, 0, 10, 1),
        ],
        6,
        10,
    );
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap_or_else(|e| panic!("{e}"));
    validate_wgsl(&src).unwrap();
    assert!(src.contains("var sg7_0: vec2f;"), "{src}");
    assert!(src.contains("if (sg4_0) {"), "{src}");
    assert!(src.contains("sg7_0 = sg6_0;"), "{src}");
    assert!(src.contains("sg7_0 = sg10_0;"), "{src}");
    assert!(src.contains("let sg_albedo = vec3f(sg7_0, 0.0);"), "{src}");
    // Exclusive-узлы веток: их let'ы живут внутри соответствующих блоков.
    let if_pos = src.find("if (sg4_0) {").unwrap();
    let else_pos = src.find("} else {").unwrap();
    let c6 = src.find("let sg6_0").unwrap();
    let c10 = src.find("let sg10_0").unwrap();
    assert!(c6 > if_pos && c6 < else_pos, "then-узел вне своего блока");
    assert!(c10 > else_pos, "else-узел вне своего блока");
}

/// Общий предок обеих веток (и условие) поднимается ДО if — не дублируется
/// и не попадает в блок.
#[test]
fn shared_ancestor_is_hoisted_before_branch() {
    let g = branch_graph(
        {
            let mut v = time_less();
            v.push(scalar(5, 0.2));
            v.push(scalar(6, 0.8));
            v.push(n(8, 0.0, 0.0, SgNodeKind::Multiply));
            v.push(n(10, 0.0, 0.0, SgNodeKind::Multiply));
            v.push(n(11, 0.0, 0.0, SgNodeKind::Multiply));
            v
        },
        vec![
            e(1, 0, 4, 0),
            e(3, 0, 4, 1),
            e(1, 0, 8, 0),
            e(5, 0, 8, 1),
            e(8, 0, 10, 0),
            e(5, 0, 10, 1),
            e(8, 0, 11, 0),
            e(6, 0, 11, 1),
        ],
        10,
        11,
    );
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap_or_else(|e| panic!("{e}"));
    validate_wgsl(&src).unwrap();
    let if_pos = src.find("if (sg4_0) {").unwrap();
    let hoisted = src
        .find("let sg8_0")
        .expect("общий предок эмитится один раз");
    assert!(hoisted < if_pos, "общий предок обязан быть до ветвления");
    assert_eq!(
        src.matches("let sg8_0").count(),
        1,
        "общий предок не дублируется по веткам"
    );
}

/// Однородное условие: неявные textureSample разрешены и остаются внутри
/// веток (лениво), naga принимает.
#[test]
fn uniform_condition_allows_lazy_implicit_samples() {
    let g = branch_graph(
        {
            let mut v = time_less();
            v.push(n(
                5,
                0.0,
                0.0,
                SgNodeKind::SampleTexture {
                    mip: SgMipMode::Standard,
                    ty: SgTexType::Default,
                    space: SgNormalSpace::Tangent,
                },
            ));
            v.push(n(
                6,
                0.0,
                0.0,
                SgNodeKind::SampleTexture {
                    mip: SgMipMode::Standard,
                    ty: SgTexType::Default,
                    space: SgNormalSpace::Tangent,
                },
            ));
            v
        },
        vec![e(1, 0, 4, 0), e(3, 0, 4, 1)],
        5,
        6,
    );
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap_or_else(|e| panic!("{e}"));
    validate_wgsl(&src).unwrap();
    let if_pos = src.find("if (sg4_0) {").unwrap();
    assert!(src.find("let sg5_0").unwrap() > if_pos);
}

/// Неоднородное условие + неявный sample в exclusive-области: naga такое
/// принимает (uniformity-проверки фрагмента в naga 30 отключены), кодоген
/// обязан отвергнуть до naga.
#[test]
fn naga_accepts_but_compiler_rejects_implicit_sample_in_nonuniform_branch() {
    // 1) naga действительно принимает нарушающий WGSL.
    let violating = r#"
@group(0) @binding(0) var t: texture_2d_array<f32>;
@group(0) @binding(1) var s: sampler;
struct In { @location(0) uv: vec2f };
@fragment fn fs(in: In) -> @location(0) vec4f {
    var out: vec4f;
    if (in.uv.x > 0.5) {
        out = textureSample(t, s, in.uv, 0);
    } else {
        out = vec4f(1.0);
    }
    return out;
}
"#;
    validate_wgsl(violating).expect("naga 30 не проверяет uniformity фрагмента");

    // 2) Граф с тем же нарушением отвергается анализатором кодогена.
    let g = branch_graph(
        {
            let mut v = uv_less();
            v.push(n(
                5,
                0.0,
                0.0,
                SgNodeKind::SampleTexture {
                    mip: SgMipMode::Standard,
                    ty: SgTexType::Default,
                    space: SgNormalSpace::Tangent,
                },
            ));
            v.push(color(6, [0.0, 0.0, 1.0]));
            v
        },
        vec![e(1, 0, 2, 0), e(2, 0, 4, 0), e(3, 0, 4, 1)],
        5,
        6,
    );
    let err = fragment_source(MESH_WGSL, Some(&g)).expect_err("неявный sample в nonuniform-ветке");
    assert!(
        matches!(err, SgError::BranchFlowForbidden { node: 5, .. }),
        "{err}"
    );
}

/// Общий неявный sample обеих веток поднимается до if — даже неоднородное
/// условие безопасно (сэмпл вычисляется в однородном control flow).
#[test]
fn shared_implicit_sample_is_hoisted_out_of_nonuniform_branch() {
    let g = branch_graph(
        {
            let mut v = uv_less();
            v.push(n(
                5,
                0.0,
                0.0,
                SgNodeKind::SampleTexture {
                    mip: SgMipMode::Standard,
                    ty: SgTexType::Default,
                    space: SgNormalSpace::Tangent,
                },
            ));
            v.push(scalar(8, 0.5));
            v.push(scalar(10, 0.25));
            v.push(n(6, 0.0, 0.0, SgNodeKind::Multiply));
            v.push(n(11, 0.0, 0.0, SgNodeKind::Multiply));
            v
        },
        vec![
            e(1, 0, 2, 0),
            e(2, 0, 4, 0),
            e(3, 0, 4, 1),
            e(5, 0, 6, 0),
            e(8, 0, 6, 1),
            e(5, 0, 11, 0),
            e(10, 0, 11, 1),
        ],
        6,
        11,
    );
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap_or_else(|e| panic!("{e}"));
    validate_wgsl(&src).unwrap();
    let if_pos = src.find("if (sg4_0) {").unwrap();
    assert!(src.find("let sg5_0").unwrap() < if_pos);
}

/// Явный LOD/производная-независимый sample допустим в неоднородной ветке.
#[test]
fn explicit_lod_sample_allowed_in_nonuniform_branch() {
    let g = branch_graph(
        {
            let mut v = uv_less();
            v.push(n(
                5,
                0.0,
                0.0,
                SgNodeKind::SampleTexture {
                    mip: SgMipMode::Lod,
                    ty: SgTexType::Default,
                    space: SgNormalSpace::Tangent,
                },
            ));
            v.push(scalar(10, 0.0));
            v.push(color(6, [0.0, 0.0, 1.0]));
            v
        },
        vec![
            e(1, 0, 2, 0),
            e(2, 0, 4, 0),
            e(3, 0, 4, 1),
            e(10, 0, 5, 2), // lod
        ],
        5,
        6,
    );
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap_or_else(|e| panic!("{e}"));
    validate_wgsl(&src).unwrap();
    assert!(src.contains("textureSampleLevel("));
}

/// The shadow tap may be conditional or in a repeat; the receiver derivatives may not.
#[test]
fn shadow_atten_plane_precedes_varying_branch_in_repeat() {
    let mut nodes = uv_less();
    nodes.extend([
        n(5, 0.0, 0.0, SgNodeKind::ShadowAtten),
        scalar(6, 1.0),
        n(7, 0.0, 0.0, SgNodeKind::Branch),
        scalar(8, 3.0),
        scalar(30, 0.0),
        n(
            31,
            0.0,
            0.0,
            SgNodeKind::RepeatCore {
                fold: SgFold::Add,
                accs: 1,
                breakable: false,
            },
        ),
        n(9, 0.0, 0.0, SgNodeKind::SurfaceOutput),
    ]);
    let edges = vec![
        e(1, 0, 2, 0),
        e(2, 0, 4, 0),
        e(3, 0, 4, 1),
        e(4, 0, 7, 0),
        e(5, 0, 7, 1),
        e(6, 0, 7, 2),
        e(8, 0, 31, 0),
        e(30, 0, 31, 1),
        e(7, 0, 31, 2),
        e(31, 0, 9, 0),
    ];
    let g = graph("conditional CSM", nodes, edges);
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    let receiver = src
        .find("sg_csm_surface_plane = csm_unit_plane(dpdx(in.world)")
        .unwrap();
    let repeat = src.find("for (var sg31_i").unwrap();
    let branch = src.find("if (sg4_0) {").unwrap();
    let shadow = src.find("let sg5_0 = sg_custom_shadow(").unwrap();
    assert!(receiver < repeat && repeat < branch && branch < shadow);
}

/// Производная (fwidth) в неоднородной ветке отвергается.
#[test]
fn derivative_in_nonuniform_branch_is_forbidden() {
    let g = branch_graph(
        {
            let mut v = uv_less();
            v.push(n(5, 0.0, 0.0, SgNodeKind::Fwidth));
            v.push(color(6, [0.0, 0.0, 1.0]));
            v
        },
        vec![e(1, 0, 2, 0), e(2, 0, 4, 0), e(3, 0, 4, 1), e(1, 0, 5, 0)],
        5,
        6,
    );
    let err = fragment_source(MESH_WGSL, Some(&g)).expect_err("fwidth в nonuniform-ветке");
    assert!(
        matches!(err, SgError::BranchFlowForbidden { node: 5, .. }),
        "{err}"
    );
}

/// Узел, зависящий от неявного sample внутри той же неоднородной ветки,
/// тоже отвергается (зависимые узлы).
#[test]
fn dependent_node_of_implicit_sample_is_forbidden() {
    let g = branch_graph(
        {
            let mut v = uv_less();
            v.push(n(11, 0.0, 0.0, SgNodeKind::Saturate));
            v.push(n(
                20,
                0.0,
                0.0,
                SgNodeKind::SampleTexture {
                    mip: SgMipMode::Standard,
                    ty: SgTexType::Default,
                    space: SgNormalSpace::Tangent,
                },
            ));
            v.push(color(6, [0.0, 0.0, 1.0]));
            v
        },
        vec![e(1, 0, 2, 0), e(2, 0, 4, 0), e(3, 0, 4, 1), e(20, 0, 11, 0)],
        11,
        6,
    );
    let err = fragment_source(MESH_WGSL, Some(&g)).expect_err("зависимый узел недопустим");
    assert!(
        matches!(err, SgError::BranchFlowForbidden { node: 11, .. }),
        "{err}"
    );
}

/// Вложенное ветвление: внешняя ветка (однородная) содержит внутреннюю;
/// обе эмитятся, WGSL валиден.
#[test]
fn nested_branch_emits_two_ifs() {
    let mut nodes = time_less();
    nodes.push(color(5, [1.0, 0.0, 0.0]));
    nodes.push(color(6, [0.0, 0.0, 1.0]));
    nodes.push(scalar(20, 0.25));
    nodes.push(n(21, 0.0, 0.0, SgNodeKind::Compare { op: SgCmp::Greater }));
    nodes.push(n(22, 0.0, 0.0, SgNodeKind::Branch));
    nodes.push(color(23, [0.0, 1.0, 0.0]));
    nodes.push(n(7, 0.0, 0.0, SgNodeKind::Branch));
    nodes.push(n(9, 0.0, 0.0, SgNodeKind::SurfaceOutput));
    let edges = vec![
        e(1, 0, 4, 0),
        e(3, 0, 4, 1),
        e(4, 0, 7, 0),
        e(1, 0, 21, 0),
        e(20, 0, 21, 1),
        e(21, 0, 22, 0),
        e(23, 0, 22, 1),
        e(5, 0, 22, 2),
        e(22, 0, 7, 1),
        e(6, 0, 7, 2),
        e(7, 0, 9, 0),
    ];
    let g = graph("nested", nodes, edges);
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap_or_else(|e| panic!("{e}"));
    validate_wgsl(&src).unwrap();
    assert_eq!(src.matches("if (sg4_0) {").count(), 1);
    assert!(src.contains("var sg22_0: vec3f;"), "{src}");
    assert!(src.contains("var sg7_0: vec3f;"), "{src}");
}

/// Ветвление внутри тела цикла: RepeatCore и Branch сосуществуют,
/// ветка эмитится внутри for-блока.
#[test]
fn branch_inside_loop_body() {
    let mut nodes = time_less();
    nodes.push(color(5, [1.0, 0.0, 0.0]));
    nodes.push(color(6, [0.0, 0.0, 1.0]));
    nodes.push(n(7, 0.0, 0.0, SgNodeKind::Branch));
    nodes.push(scalar(8, 3.0));
    nodes.push(color(30, [0.0, 0.0, 0.0]));
    nodes.push(n(
        31,
        0.0,
        0.0,
        SgNodeKind::RepeatCore {
            fold: SgFold::Add,
            accs: 1,
            breakable: false,
        },
    ));
    nodes.push(n(9, 0.0, 0.0, SgNodeKind::SurfaceOutput));
    let edges = vec![
        e(1, 0, 4, 0),
        e(3, 0, 4, 1),
        e(4, 0, 7, 0),
        e(5, 0, 7, 1),
        e(6, 0, 7, 2),
        e(8, 0, 31, 0),  // count
        e(30, 0, 31, 1), // init
        e(7, 0, 31, 2),  // body читает выход ветки
        e(31, 0, 9, 0),
    ];
    let g = graph("branch in loop", nodes, edges);
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap_or_else(|e| panic!("{e}"));
    validate_wgsl(&src).unwrap();
    let for_pos = src.find("for (var sg31_i").unwrap();
    let if_pos = src.find("if (sg4_0) {").unwrap();
    assert!(if_pos > for_pos, "ветка обязана быть внутри for-блока");
    assert!(src.contains("let sg31_0 = sg31_acc;"), "{src}");
}

/// Динамические параметры не меняют structure_key: смена дефолта
/// параметра — значение uniform-страницы, не структура.
#[test]
fn dynamic_param_default_does_not_change_structure_key() {
    let param = SgParam {
        name: "Threshold".into(),
        default: SgParamValue::Scalar(0.5),
        range: None,
        exposed: true,
        desc: None,
        options: None,
        sampler: None,
        count: None,
        array_defaults: Vec::new(),
        is_static: false,
    };
    let build = |default: f32| {
        let mut nodes = time_less();
        nodes.retain(|node| node.id != 3);
        nodes.push(n(
            3,
            0.0,
            0.0,
            SgNodeKind::ParamScalar {
                name: "Threshold".into(),
            },
        ));
        nodes.push(color(5, [1.0, 0.0, 0.0]));
        nodes.push(color(6, [0.0, 0.0, 1.0]));
        let mut g = branch_graph(nodes, vec![e(1, 0, 4, 0), e(3, 0, 4, 1)], 5, 6);
        let mut p = param.clone();
        p.default = SgParamValue::Scalar(default);
        g.params.push(p);
        g
    };
    assert_eq!(build(0.2).structure_key(), build(0.8).structure_key());
}

/// Цикл внутри ветки: его значение и тело читаются в блоке if, но
/// источники тела вне области ветки эмитятся ДО if (порядок Кана);
/// WGSL валиден, for-блок вложен в then.
#[test]
fn loop_inside_branch_arm_orders_external_before_if() {
    let mut nodes = time_less();
    nodes.push(color(6, [0.0, 0.0, 1.0]));
    nodes.push(scalar(8, 4.0));
    nodes.push(color(30, [0.0, 0.0, 0.0]));
    nodes.push(n(
        31,
        0.0,
        0.0,
        SgNodeKind::RepeatCore {
            fold: SgFold::Add,
            accs: 1,
            breakable: false,
        },
    ));
    nodes.push(scalar(40, 0.25));
    nodes.push(color(42, [1.0, 0.0, 0.0]));
    nodes.push(n(41, 0.0, 0.0, SgNodeKind::Multiply));
    nodes.push(n(7, 0.0, 0.0, SgNodeKind::Branch));
    nodes.push(n(9, 0.0, 0.0, SgNodeKind::SurfaceOutput));
    let edges = vec![
        e(1, 0, 4, 0),
        e(3, 0, 4, 1),
        e(4, 0, 7, 0),
        e(31, 0, 7, 1),
        e(6, 0, 7, 2),
        e(8, 0, 31, 0),  // count
        e(30, 0, 31, 1), // init
        e(42, 0, 41, 0),
        e(40, 0, 41, 1),
        e(41, 0, 31, 2), // body
        e(7, 0, 9, 0),
    ];
    let g = graph("loop in branch", nodes, edges);
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap_or_else(|e| panic!("{e}"));
    validate_wgsl(&src).unwrap();
    let if_pos = src.find("if (sg4_0) {").unwrap();
    let for_pos = src.find("for (var sg31_i").unwrap();
    assert!(for_pos > if_pos, "цикл обязан быть внутри then-блока");
    // Тело цикла (41) — внутри for-блока: его источник принадлежит региону
    // цикла, а не области ветки.
    assert!(src.find("let sg41_0").unwrap() > for_pos);
}

/// Условие ветвления — строгий скалярный bool: bool-вектор (сравнение
/// векторов) отвергается до эмиссии.
#[test]
fn branch_cond_must_be_scalar_bool() {
    let mut nodes = uv_less();
    // Compare(Uv, const vec2) → bool-вектор ширины 2.
    nodes.push(n(
        20,
        0.0,
        0.0,
        SgNodeKind::ConstantVec2 { value: [0.5; 2] },
    ));
    nodes.push(n(21, 0.0, 0.0, SgNodeKind::Compare { op: SgCmp::Greater }));
    nodes.push(color(5, [1.0, 0.0, 0.0]));
    nodes.push(color(6, [0.0, 0.0, 1.0]));
    nodes.push(n(7, 0.0, 0.0, SgNodeKind::Branch));
    nodes.push(n(9, 0.0, 0.0, SgNodeKind::SurfaceOutput));
    let edges = vec![
        e(1, 0, 21, 0),
        e(20, 0, 21, 1),
        e(21, 0, 7, 0),
        e(5, 0, 7, 1),
        e(6, 0, 7, 2),
        e(7, 0, 9, 0),
    ];
    let g = graph("bool vec cond", nodes, edges);
    let err = fragment_source(MESH_WGSL, Some(&g)).expect_err("cond не скалярный bool");
    assert!(matches!(err, SgError::BadBranch { node: 7, .. }), "{err}");
}

/// then/else обязаны быть float: булево значение в ветке — BadBranch
/// (V1 не поддерживает bool/matrix handle).
#[test]
fn branch_arms_must_be_float() {
    let mut nodes = time_less();
    nodes.push(n(5, 0.0, 0.0, SgNodeKind::Compare { op: SgCmp::Less }));
    nodes.push(color(6, [0.0, 0.0, 1.0]));
    nodes.push(n(7, 0.0, 0.0, SgNodeKind::Branch));
    nodes.push(n(9, 0.0, 0.0, SgNodeKind::SurfaceOutput));
    let edges = vec![
        e(1, 0, 4, 0),
        e(3, 0, 4, 1),
        e(4, 0, 7, 0),
        e(1, 0, 5, 0),
        e(3, 0, 5, 1),
        e(5, 0, 7, 1),
        e(6, 0, 7, 2),
        e(7, 0, 9, 0),
    ];
    let g = graph("bool arm", nodes, edges);
    let err = fragment_source(MESH_WGSL, Some(&g)).expect_err("bool в then");
    assert!(matches!(err, SgError::BadBranch { node: 7, .. }), "{err}");
}

// ─── Follow-up review regressions ─────────────────────────────────────────

/// H200: общий предок веток внутри тела цикла, лежащий ВНЕ цикла, обязан
/// эмититься до `for` (id предка больше id цикла). Внешние зависимости
/// ветки протягиваются в `loops.external` после build_branches.
#[test]
fn branch_inside_loop_hoists_external_ancestor_before_for() {
    let mut nodes = time_less();
    nodes.push(color(6, [0.0, 0.0, 1.0]));
    nodes.push(scalar(8, 3.0));
    nodes.push(color(30, [0.0, 0.0, 0.0]));
    nodes.push(n(
        31,
        0.0,
        0.0,
        SgNodeKind::RepeatCore {
            fold: SgFold::Add,
            accs: 1,
            breakable: false,
        },
    ));
    // Общий предок обеих веток с id > id цикла.
    nodes.push(scalar(40, 0.25));
    nodes.push(color(42, [0.5, 0.5, 0.5]));
    nodes.push(n(41, 0.0, 0.0, SgNodeKind::Multiply));
    nodes.push(n(7, 0.0, 0.0, SgNodeKind::Branch));
    nodes.push(n(9, 0.0, 0.0, SgNodeKind::SurfaceOutput));
    let edges = vec![
        e(1, 0, 4, 0),
        e(3, 0, 4, 1),
        e(4, 0, 7, 0),
        e(41, 0, 7, 1),
        e(41, 0, 7, 2),
        e(8, 0, 31, 0),
        e(30, 0, 31, 1),
        e(7, 0, 31, 2),
        e(42, 0, 41, 0),
        e(40, 0, 41, 1),
        e(31, 0, 9, 0),
    ];
    let g = graph("branch in loop external", nodes, edges);
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap_or_else(|e| panic!("{e}"));
    validate_wgsl(&src).unwrap();
    let for_pos = src.find("for (var sg31_i").unwrap();
    let anc = src.find("let sg41_0").unwrap();
    assert!(
        anc < for_pos,
        "общий предок ветки обязан быть до for: {src}"
    );
}

/// Индекс цикла однороден, если однороден счётчик: ветка по индексу внутри
/// цикла — однородный control flow, implicit-сэмпл в ветке допустим.
#[test]
fn loop_index_is_uniform_for_branch_condition() {
    let mut nodes = vec![
        scalar(8, 3.0),
        color(30, [0.0, 0.0, 0.0]),
        n(
            31,
            0.0,
            0.0,
            SgNodeKind::RepeatCore {
                fold: SgFold::Add,
                accs: 1,
                breakable: false,
            },
        ),
        scalar(50, 0.5),
        n(51, 0.0, 0.0, SgNodeKind::Compare { op: SgCmp::Less }),
        n(
            5,
            0.0,
            0.0,
            SgNodeKind::SampleTexture {
                mip: SgMipMode::Standard,
                ty: SgTexType::Default,
                space: SgNormalSpace::Tangent,
            },
        ),
        color(6, [0.0, 0.0, 1.0]),
        n(7, 0.0, 0.0, SgNodeKind::Branch),
        n(9, 0.0, 0.0, SgNodeKind::SurfaceOutput),
    ];
    let edges = vec![
        e(8, 0, 31, 0),
        e(30, 0, 31, 1),
        e(31, 1, 51, 0), // index (accs=1 → порт 1)
        e(50, 0, 51, 1),
        e(51, 0, 7, 0),
        e(5, 0, 7, 1),
        e(6, 0, 7, 2),
        e(7, 0, 31, 2),
        e(31, 0, 9, 0),
    ];
    let g = graph("index uniform branch", nodes, edges);
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap_or_else(|e| panic!("{e}"));
    validate_wgsl(&src).unwrap();
    assert!(src.contains("textureSample("), "{src}");
}

/// Hash12 без ребра читает `in.uv` (дефолт порта) — условие ветки
/// неоднородно, implicit-сэмпл в ветке запрещён.
#[test]
fn unconnected_varying_default_makes_condition_nonuniform() {
    let mut nodes = vec![
        n(20, 0.0, 0.0, SgNodeKind::Hash12),
        scalar(3, 0.5),
        n(4, 0.0, 0.0, SgNodeKind::Compare { op: SgCmp::Less }),
        n(
            5,
            0.0,
            0.0,
            SgNodeKind::SampleTexture {
                mip: SgMipMode::Standard,
                ty: SgTexType::Default,
                space: SgNormalSpace::Tangent,
            },
        ),
        color(6, [0.0, 0.0, 1.0]),
        n(7, 0.0, 0.0, SgNodeKind::Branch),
        n(9, 0.0, 0.0, SgNodeKind::SurfaceOutput),
    ];
    nodes.push(scalar(21, 0.1));
    let edges = vec![
        e(20, 0, 4, 0),
        e(3, 0, 4, 1),
        e(4, 0, 7, 0),
        e(5, 0, 7, 1),
        e(6, 0, 7, 2),
        e(7, 0, 9, 0),
    ];
    let g = graph("hash default", nodes, edges);
    let err = fragment_source(MESH_WGSL, Some(&g)).expect_err("cond из in.uv неоднороден");
    assert!(
        matches!(err, SgError::BranchFlowForbidden { node: 5, .. }),
        "{err}"
    );
}

/// Формы (Ellipse/RoundedRect/Polygon) и нормаль TBN — производные/varying:
/// в неоднородной ветке запрещены.
#[test]
fn shapes_and_tbn_normal_are_flow_sensitive() {
    for kind in [
        SgNodeKind::Ellipse,
        SgNodeKind::RoundedRect,
        SgNodeKind::Polygon,
        SgNodeKind::TangentNormalToWorld,
    ] {
        let mut nodes = uv_less();
        nodes.push(scalar(10, 0.5));
        nodes.push(n(5, 0.0, 0.0, kind.clone()));
        nodes.push(color(6, [0.0, 0.0, 1.0]));
        nodes.push(n(7, 0.0, 0.0, SgNodeKind::Branch));
        nodes.push(n(9, 0.0, 0.0, SgNodeKind::SurfaceOutput));
        let edges = vec![
            e(1, 0, 2, 0),
            e(2, 0, 4, 0),
            e(3, 0, 4, 1),
            e(10, 0, 5, 0),
            e(4, 0, 7, 0),
            e(5, 0, 7, 1),
            e(6, 0, 7, 2),
            e(7, 0, 9, 0),
        ];
        let g = graph("shape flow", nodes, edges);
        let err = fragment_source(MESH_WGSL, Some(&g)).expect_err("flow-sensitive в ветке");
        assert!(
            matches!(err, SgError::BranchFlowForbidden { node: 5, .. }),
            "{kind:?}: {err}"
        );
    }
}

/// Вызов .gsf в неоднородной ветке не анализируется на uniformity —
/// консервативно запрещён (triplanar.gsf не должен обходить проверку).
#[test]
fn function_call_in_nonuniform_branch_is_forbidden() {
    use super::functions::fn_map;
    let mut fg = ShaderGraph::new_surface("fn");
    fg.kind = SgKind::Function;
    fg.name = "tint".into();
    fg.nodes = vec![
        SgNode::new(
            1,
            [0.0, 0.0],
            SgNodeKind::FunctionInput {
                name: "c".into(),
                ty: "vec3f".into(),
                default: "vec3f(1.0)".into(),
            },
        ),
        SgNode::new(2, [0.0, 0.0], SgNodeKind::ConstantScalar { value: 2.0 }),
        SgNode::new(3, [0.0, 0.0], SgNodeKind::Multiply),
        SgNode::new(
            4,
            [0.0, 0.0],
            SgNodeKind::FunctionOutput {
                outputs: vec![SgFnPin {
                    name: "col".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                }],
            },
        ),
    ];
    fg.edges = vec![e(1, 0, 3, 0), e(2, 0, 3, 1), e(3, 0, 4, 0)];
    let mut nodes = uv_less();
    nodes.push(n(
        11,
        0.0,
        0.0,
        SgNodeKind::FunctionCall {
            name: "tint".into(),
            uid: 77,
            path: "shader_graphs/functions/tint.gsf".into(),
            args: vec![SgFnPin {
                name: "c".into(),
                ty: "vec3f".into(),
                default: "vec3f(1.0)".into(),
            }],
            rets: vec![SgFnPin {
                name: "col".into(),
                ty: "vec3f".into(),
                default: String::new(),
            }],
        },
    ));
    nodes.push(color(6, [0.0, 0.0, 1.0]));
    nodes.push(n(7, 0.0, 0.0, SgNodeKind::Branch));
    nodes.push(n(9, 0.0, 0.0, SgNodeKind::SurfaceOutput));
    let edges = vec![
        e(1, 0, 2, 0),
        e(2, 0, 4, 0),
        e(3, 0, 4, 1),
        e(4, 0, 7, 0),
        e(11, 0, 7, 1),
        e(6, 0, 7, 2),
        e(7, 0, 9, 0),
    ];
    let g = graph("fn in branch", nodes, edges);
    let err = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/tint.gsf", 77, fg)]),
        &SgCustomParams::default(),
    )
    .expect_err("вызов .gsf в nonuniform-ветке");
    assert!(
        matches!(err, SgError::BranchFlowForbidden { node: 11, .. }),
        "{err}"
    );
}

/// Смешанные ширины веток: vec3 then, vec4 else — паддинг нулями
/// (`vec4f(sg, 0.0)`), не невалидный `vec4f(vec3f)`; naga принимает.
#[test]
fn mixed_width_branch_pads_vectors() {
    let mut nodes = time_less();
    nodes.push(color(5, [1.0, 0.0, 0.0]));
    nodes.push(scalar(10, 1.0));
    nodes.push(scalar(11, 0.0));
    nodes.push(scalar(12, 0.0));
    nodes.push(scalar(13, 1.0));
    nodes.push(n(14, 0.0, 0.0, SgNodeKind::CombineVec4));
    nodes.push(n(7, 0.0, 0.0, SgNodeKind::Branch));
    nodes.push(n(9, 0.0, 0.0, SgNodeKind::SurfaceOutput));
    let edges = vec![
        e(1, 0, 4, 0),
        e(3, 0, 4, 1),
        e(4, 0, 7, 0),
        e(5, 0, 7, 1),
        e(14, 0, 7, 2),
        e(10, 0, 14, 0),
        e(11, 0, 14, 1),
        e(12, 0, 14, 2),
        e(13, 0, 14, 3),
        e(7, 0, 9, 0),
    ];
    let g = graph("mixed width", nodes, edges);
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap_or_else(|e| panic!("{e}"));
    validate_wgsl(&src).unwrap();
    assert!(src.contains("var sg7_0: vec4f;"), "{src}");
    assert!(
        src.contains(&format!(
            "vec4f(sg_params.data[{c1}].rgb, 0.0)",
            c1 = SG_CONST_BASE + 1
        )),
        "{src}"
    );
}

/// Много-стейтментная нода (PlanarReflection) внутри ветки: эмитятся
/// let'ы прелюдии, а не `let = ;`.
#[test]
fn planar_reflection_inside_branch_arm_emits_prelude() {
    let mut nodes = time_less();
    nodes.push(n(5, 0.0, 0.0, SgNodeKind::PlanarReflection));
    nodes.push(color(6, [0.0, 0.0, 1.0]));
    nodes.push(n(7, 0.0, 0.0, SgNodeKind::Branch));
    nodes.push(n(9, 0.0, 0.0, SgNodeKind::SurfaceOutput));
    let edges = vec![
        e(1, 0, 4, 0),
        e(3, 0, 4, 1),
        e(4, 0, 7, 0),
        e(5, 0, 7, 1),
        e(6, 0, 7, 2),
        e(7, 0, 9, 0),
    ];
    let g = graph("planar arm", nodes, edges);
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap_or_else(|e| panic!("{e}"));
    validate_wgsl(&src).unwrap();
    let if_pos = src.find("if (sg4_0) {").unwrap();
    assert!(src.find("let sg5_uv").unwrap() > if_pos, "{src}");
    assert!(src.find("let sg5_p").unwrap() > if_pos, "{src}");
}

/// PlanarReflection внутри тела цикла: loop_lines идёт через planar_lines.
#[test]
fn planar_reflection_inside_loop_body_emits_prelude() {
    let nodes = vec![
        scalar(8, 2.0),
        color(30, [0.0, 0.0, 0.0]),
        n(5, 0.0, 0.0, SgNodeKind::PlanarReflection),
        n(
            31,
            0.0,
            0.0,
            SgNodeKind::RepeatCore {
                fold: SgFold::Add,
                accs: 1,
                breakable: false,
            },
        ),
        n(9, 0.0, 0.0, SgNodeKind::SurfaceOutput),
    ];
    let edges = vec![
        e(8, 0, 31, 0),
        e(30, 0, 31, 1),
        e(5, 0, 31, 2),
        e(31, 0, 9, 0),
    ];
    let g = graph("planar loop", nodes, edges);
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap_or_else(|e| panic!("{e}"));
    validate_wgsl(&src).unwrap();
    let for_pos = src.find("for (var sg31_i").unwrap();
    assert!(src.find("let sg5_uv").unwrap() > for_pos, "{src}");
}

/// ScreenProbe (glass) внутри ветки: push_arm_lines зовёт
/// screen_probe_lines (let uv → color), WGSL валиден.
#[test]
fn screen_probe_inside_branch_arm_emits_prelude() {
    let mut nodes = time_less();
    nodes.push(n(
        5,
        0.0,
        0.0,
        SgNodeKind::ScreenProbe {
            mode: SgProbeMode::Refract,
        },
    ));
    nodes.push(color(6, [0.0, 0.0, 1.0]));
    nodes.push(n(7, 0.0, 0.0, SgNodeKind::Branch));
    nodes.push(n(9, 0.0, 0.0, SgNodeKind::GlassOutput));
    let edges = vec![
        e(1, 0, 4, 0),
        e(3, 0, 4, 1),
        e(4, 0, 7, 0),
        e(5, 0, 7, 1),
        e(6, 0, 7, 2),
        e(7, 0, 9, 0),
    ];
    let mut g = graph("screen probe arm", nodes, edges);
    g.kind = SgKind::Glass;
    let src = fragment_source(GLASS_WGSL, Some(&g)).unwrap_or_else(|e| panic!("{e}"));
    validate_wgsl(&src).unwrap();
    let if_pos = src.find("if (sg4_0) {").unwrap();
    assert!(src.find("let sg5_1").unwrap() > if_pos, "{src}");
    assert!(src.find("let sg5_0").unwrap() > if_pos, "{src}");
}
