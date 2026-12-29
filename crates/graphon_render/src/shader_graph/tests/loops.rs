use super::functions::fn_map;
use super::*;

/// SG12b: цикл-свёртка — аккумулирует цвет точечных огней; тело
/// (PointLightByIndex) эмитится внутри for-блока, index подставляется
/// переменной цикла.
#[test]
fn loop_node_folds_point_lights() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "цикл огней".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::NumPointLights),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::ConstantColor {
                    value: [0.0, 0.0, 0.0],
                },
            ),
            n(4, 0.0, 0.0, SgNodeKind::PointLightByIndex),
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0), // count
            e(3, 0, 2, 1), // init = чёрный
            e(2, 1, 4, 0), // index → огонь
            e(4, 2, 2, 2), // color → body
            e(2, 0, 5, 3), // сумма → emissive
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
        "var sg2_acc = sg_params.data[{c0}].rgb;",
        c0 = SG_CONST_BASE
    )));
    assert!(src.contains("for (var sg2_i = 0u; sg2_i < u32(max(sg1_0, 0.0)); sg2_i++) {"));
    // Тело — внутри цикла: PointLightByIndex читает point_lights по
    // переменной цикла (u32(max(f32(sg2_i), 0.0)) — кламп отрицательных).
    assert!(src.contains("let sg4_2 = point_lights[u32(max(f32(sg2_i), 0.0))].color.rgb;"));
    assert!(src.contains("sg2_acc = (sg2_acc + sg4_2);"));
    assert!(src.contains("let sg2_0 = sg2_acc;"));
    assert!(src.contains("let sg_emissive = sg2_0;"));
}

/// SG12b: fold Min и скалярный аккумулятор; скаляр-выход сплатится на
/// векторном порту выхода.
#[test]
fn loop_min_fold_and_splat() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "минимум".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 4.0 }),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Min,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(3, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
            n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.5 }),
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0), // count = 4
            e(3, 0, 2, 1), // init = 1.0
            e(4, 0, 2, 2), // body = 0.5 (константа, регион пуст)
            e(2, 0, 5, 1), // → roughness (скаляр)
            e(2, 0, 5, 3), // → emissive (вектор: сплат)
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
        "var sg2_acc = sg_params.data[{c1}].x;",
        c1 = SG_CONST_BASE + 1
    )));
    assert!(src.contains(&format!(
        "for (var sg2_i = 0u; sg2_i < u32(max(sg_params.data[{c0}].x, 0.0)); sg2_i++) {{",
        c0 = SG_CONST_BASE
    )));
    assert!(src.contains(&format!(
        "sg2_acc = min(sg2_acc, sg_params.data[{c2}].x);",
        c2 = SG_CONST_BASE + 2
    )));
    assert!(src.contains("let sg_rough = sg2_0;"));
    assert!(src.contains("let sg_emissive = vec3f(sg2_0);"));
}

/// SG12b: узел тела, потребляемый снаружи цикла, — ошибка (его let
/// скоупится for-блоком).
#[test]
fn loop_body_leak_is_error() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "утечка тела".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::NumPointLights),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(4, 0.0, 0.0, SgNodeKind::PointLightByIndex),
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(2, 1, 4, 0), // index → огонь
            e(4, 2, 2, 2), // color → body
            e(2, 0, 5, 3), // сумма → emissive
            e(4, 0, 5, 0), // УТЕЧКА: pos → base_color снаружи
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
    assert_eq!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::LoopBodyLeak {
            node: 4,
            loop_node: 2
        }
    );
}

/// SG12b: чтение index вне тела — ошибка (переменная живёт только в for).
#[test]
fn loop_index_leak_is_error() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "утечка index".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::NumPointLights),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(3, 0.0, 0.0, SgNodeKind::PointLightByIndex),
            n(
                4,
                0.0,
                0.0,
                SgNodeKind::ConstantColor {
                    value: [0.0, 0.0, 0.0],
                },
            ),
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(4, 0, 2, 1),
            e(2, 1, 3, 0), // index → огонь
            e(3, 2, 2, 2), // color → body
            e(2, 0, 5, 3),
            e(2, 1, 5, 1), // УТЕЧКА: index → roughness (вне тела)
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
    assert_eq!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::LoopIndexLeak {
            node: 5,
            loop_node: 2
        }
    );
}

/// SG12-v2: вложенный Loop в теле другого Loop — легален (рекурсивные
/// области видимости): внутренний for эмитится внутри внешнего блока с
/// отступом глубже, имена уникальны по id нод, naga валидирует.
#[test]
fn nested_loop_codegen() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "вложенный".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                4,
                0.0,
                0.0,
                SgNodeKind::ConstantColor {
                    value: [0.0, 0.0, 0.0],
                },
            ),
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(4, 0, 2, 1),
            e(1, 0, 3, 0), // внутренний: count
            e(4, 0, 3, 1), // init
            e(4, 0, 3, 2), // body
            e(3, 0, 2, 2), // внутренний цикл — ТЕЛО внешнего
            e(2, 0, 5, 3),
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
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("for (var sg2_i = 0u;"));
    // Внутренний for — внутри блока внешнего (отступ глубже).
    assert!(src.contains("        for (var sg3_i = 0u;"));
    let outer_for = src.find("for (var sg2_i").unwrap();
    let inner_for = src.find("for (var sg3_i").unwrap();
    assert!(
        outer_for < inner_for,
        "внутренний for внутри внешнего:\n{src}"
    );
    // Свёртка внешнего цикла читает out внутреннего — после его блока.
    let fold = "        sg2_acc = (sg2_acc + sg3_0);";
    let fold_pos = src.find(fold).unwrap();
    assert!(
        inner_for < fold_pos,
        "свёртка после внутреннего блока:\n{src}"
    );
    assert!(src.contains("    let sg2_0 = sg2_acc;"));
}

/// SG12-v2: prev/index ВНЕШНЕГО цикла читаются во вложенном теле (let'ы
/// предка объявлены выше — скоуп валиден).
#[test]
fn nested_loop_ancestor_prev_index_in_body() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "prev предка во вложенном теле".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
            n(5, 0.0, 0.0, SgNodeKind::Add),
            n(6, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0), // внешний count
            e(4, 0, 2, 1), // внешний init
            e(3, 0, 2, 2), // внешнее тело ← out вложенного
            e(1, 0, 3, 0), // внутренний count
            e(4, 0, 3, 1), // внутренний init
            e(5, 0, 3, 2), // внутреннее тело ← Add
            e(2, 2, 5, 0), // prev ВНЕШНЕГО → Add (внутри вложенного тела)
            e(3, 1, 5, 1), // index ВЛОЖЕННОГО → Add
            e(2, 0, 6, 3),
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
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg2_prev0 = sg2_acc;"));
    assert!(src.contains("let sg5_0 = (sg2_prev0 + f32(sg3_i));"));
}

/// SG12-v2: выход out внешнего цикла, прочитанный во вложенном теле —
/// LoopOutLeak (out-лет объявлен ПОСЛЕ for-блока).
#[test]
fn nested_loop_outer_out_in_inner_body() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "out предка во вложенном теле".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                4,
                0.0,
                0.0,
                SgNodeKind::ConstantColor {
                    value: [0.0, 0.0, 0.0],
                },
            ),
            n(5, 0.0, 0.0, SgNodeKind::Multiply),
            n(6, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(4, 0, 2, 1),
            e(3, 0, 2, 2),
            e(1, 0, 3, 0),
            e(4, 0, 3, 1),
            e(5, 0, 3, 2), // внутреннее тело ← Multiply
            e(2, 0, 5, 0), // УТЕЧКА: out внешнего во вложенном теле
            e(4, 0, 5, 1),
            e(2, 0, 6, 3),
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
    assert_eq!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::LoopOutLeak {
            node: 5,
            loop_node: 2
        }
    );
}

/// SG12-v2: узел тела вложенного цикла, потреблённый во внешнем теле вне
/// вложенного блока — LoopBodyLeak (его let скоупится вложенным for).
#[test]
fn nested_loop_inner_body_node_consumed_in_outer_scope() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "тело вложенного снаружи".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
            n(5, 0.0, 0.0, SgNodeKind::Multiply),
            n(6, 0.0, 0.0, SgNodeKind::Add),
            n(7, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(4, 0, 2, 1),
            e(6, 0, 2, 2), // внешнее тело ← Add
            e(1, 0, 3, 0),
            e(4, 0, 3, 1),
            e(5, 0, 3, 2), // внутреннее тело ← Multiply
            e(4, 0, 5, 0),
            e(4, 0, 5, 1),
            e(3, 0, 6, 0),
            e(5, 0, 6, 1), // УТЕЧКА: узел вложенного тела во внешнем теле
            e(2, 0, 7, 3),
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
    assert_eq!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::LoopBodyLeak {
            node: 5,
            loop_node: 3
        }
    );
}

/// SG12-v2: sibling-циклы во внешнем теле с разделяемым узлом —
/// LoopBodyLeak (частичное разделение тел не поддерживается).
#[test]
fn nested_loop_siblings_shared_node() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "siblings с общим узлом".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                4,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(5, 0.0, 0.0, SgNodeKind::Multiply), // разделяемый
            n(6, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
            n(7, 0.0, 0.0, SgNodeKind::Add),
            n(8, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(6, 0, 2, 1),
            e(7, 0, 2, 2), // внешнее тело ← Add
            e(1, 0, 3, 0),
            e(6, 0, 3, 1),
            e(5, 0, 3, 2), // sibling A тело ← разделяемый
            e(1, 0, 4, 0),
            e(6, 0, 4, 1),
            e(5, 0, 4, 2), // sibling B тело ← разделяемый
            e(6, 0, 5, 0),
            e(6, 0, 5, 1),
            e(3, 0, 7, 0),
            e(4, 0, 7, 1),
            e(2, 0, 8, 3),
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
    assert_eq!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::LoopBodyLeak {
            node: 5,
            loop_node: 3
        }
    );
}

/// SG12-v2: инвариант, питающий count обоих уровней и тело вложенного
/// цикла, эмитится ровно один раз — во внешней области, до блока цикла.
#[test]
fn nested_loop_invariant_emitted_once() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "инвариант один раз".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
            n(5, 0.0, 0.0, SgNodeKind::Multiply),
            n(6, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(5, 0, 2, 0), // внешний count ← инвариант
            e(4, 0, 2, 1),
            e(3, 0, 2, 2),
            e(5, 0, 3, 0), // внутренний count ← инвариант
            e(4, 0, 3, 1),
            e(5, 0, 3, 2), // внутреннее тело ← инвариант
            e(4, 0, 5, 0),
            e(4, 0, 5, 1),
            e(2, 0, 6, 3),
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
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert_eq!(
        src.matches("let sg5_0 =").count(),
        1,
        "инвариант эмитится ровно один раз:\n{src}"
    );
    assert!(
        src.find("let sg5_0 =").unwrap() < src.find("var sg2_acc").unwrap(),
        "инвариант — до блока внешнего цикла:\n{src}"
    );
}

/// SG12-v2: count вложенного цикла из узла его тела — узел не поднимается
/// (читает index цикла), чтение тела снаружи — LoopBodyLeak.
#[test]
fn nested_loop_count_from_inner_body_is_leak() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "count из тела".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
            n(5, 0.0, 0.0, SgNodeKind::Add),
            n(6, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(4, 0, 2, 1),
            e(3, 0, 2, 2),
            e(5, 0, 3, 0), // внутренний count ← Add (тело!)
            e(4, 0, 3, 1),
            e(5, 0, 3, 2), // внутреннее тело ← Add
            e(3, 1, 5, 0), // Add читает index вложенного — не поднимается
            e(4, 0, 5, 1),
            e(2, 0, 6, 3),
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
    assert_eq!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::LoopBodyLeak {
            node: 5,
            loop_node: 3
        }
    );
}

/// SG12-v2: count вложенного цикла из его собственного prev — истинно
/// циклический граф, честный Cycle (как «count из prev» в v1).
#[test]
fn nested_loop_prev_to_count_self_edge_is_cycle() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "prev→count self-edge".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(4, 0, 2, 1),
            e(3, 0, 2, 2),
            e(3, 2, 3, 0), // prev вложенного → его count: цикл
            e(4, 0, 3, 1),
            e(4, 0, 3, 2),
            e(2, 0, 5, 3),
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
    assert!(matches!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::Cycle { .. }
    ));
}

/// SG12-v2: вложенность в post-графе — Loop кросс-классовый.
#[test]
fn nested_loop_in_post_graph() {
    let post = template_for(SgKind::Post).unwrap().0;
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Post,
        name: "пост-вложенный".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 8.0 }),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                4,
                0.0,
                0.0,
                SgNodeKind::ConstantColor {
                    value: [0.0, 0.0, 0.0],
                },
            ),
            n(5, 0.0, 0.0, SgNodeKind::SceneColor),
            n(6, 0.0, 0.0, SgNodeKind::PostOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(4, 0, 2, 1),
            e(3, 0, 2, 2), // внешнее тело ← out вложенного
            e(1, 0, 3, 0),
            e(4, 0, 3, 1),
            e(5, 0, 3, 2), // внутреннее тело ← тап кадра
            e(2, 0, 6, 0),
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
    let src = fragment_source(post, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("        for (var sg3_i = 0u;"));
    // Тап кадра — внутри внутреннего for-блока.
    let inner_for = src.find("for (var sg3_i").unwrap();
    let body = "let sg5_0 = textureSampleLevel(scene_color, linear_sampler, in.uv, 0.0).rgb;";
    let body_pos = src.find(body).unwrap();
    assert!(inner_for < body_pos, "тело внутри внутреннего for:\n{src}");
    assert!(src.contains("        sg2_acc = (sg2_acc + sg3_0);"));
}

/// SG12-v2: вложенность в compute-графе; внешний цикл breakable с prev.
#[test]
fn nested_loop_in_compute_graph_breakable_prev() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Compute,
        name: "compute-вложенный".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 8.0 }),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: true,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.0 }),
            n(5, 0.0, 0.0, SgNodeKind::PixelCoord),
            n(6, 0.0, 0.0, SgNodeKind::DepthLoad),
            n(7, 0.0, 0.0, SgNodeKind::OneMinus),
            n(
                8,
                0.0,
                0.0,
                SgNodeKind::Compare {
                    op: crate::shader_graph::SgCmp::Less,
                },
            ),
            n(9, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 4.0 }),
            n(10, 0.0, 0.0, SgNodeKind::ComputeOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0), // внешний count
            e(4, 0, 2, 1), // внешний init
            e(3, 0, 2, 2), // внешнее тело ← out вложенного
            e(2, 2, 8, 0), // prev внешнего → cont
            e(9, 0, 8, 1),
            e(8, 0, 2, 3), // cont
            e(1, 0, 3, 0), // внутренний count
            e(4, 0, 3, 1),
            e(7, 0, 3, 2), // внутреннее тело ← 1−depth
            e(5, 0, 6, 0),
            e(6, 0, 7, 0),
            e(2, 0, 10, 0),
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
    let src = fragment_source(COMPUTE_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg2_prev0 = sg2_acc;"));
    assert!(src.contains("        for (var sg3_i = 0u;"));
    // Глубинное тело — внутри внутреннего for-блока, cont внешнего — после.
    let inner_for = src.find("for (var sg3_i").unwrap();
    let body_pos = src.find("let sg7_0 = (1.0 - sg6_0);").unwrap();
    assert!(inner_for < body_pos, "тело внутри внутреннего for:\n{src}");
    assert!(src.contains("(sg2_prev0 < sg_params.data["));
    assert!(src.contains("{ break; }"));
}

/// SG25: shift-регистры — два канала аккумуляторов, тело читает prev
/// (значение начала итерации), свёртка Set (замена).
#[test]
fn sg25_loop_shift_registers() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "shift-регистры".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 3.0 }), // count
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Set,
                    accs: 2,
                    breakable: false,
                },
            ),
            n(3, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }), // init0
            n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.5 }), // init1
            n(6, 0.0, 0.0, SgNodeKind::Add),                           // body0 = prev0 + 0.25
            n(7, 0.0, 0.0, SgNodeKind::Multiply),                      // body1 = prev1 * 2.0
            n(8, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.25 }),
            n(9, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0), // count
            e(3, 0, 2, 1), // init_0
            e(4, 0, 2, 3), // init_1
            e(2, 3, 6, 0), // prev_0 → тело
            e(8, 0, 6, 1),
            e(6, 0, 2, 2), // body_0
            e(2, 4, 7, 0), // prev_1 → тело
            e(9, 0, 7, 1),
            e(7, 0, 2, 4), // body_1
            e(2, 0, 5, 1), // out_0 → roughness
            e(2, 1, 5, 3), // out_1 → emissive (сплат)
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
    // Канальные аккумуляторы и feedback-пины до тела.
    assert!(src.contains("var sg2_acc0 = "), "{src}");
    assert!(src.contains("var sg2_acc1 = "), "{src}");
    assert!(src.contains("let sg2_prev0 = sg2_acc0;"), "{src}");
    assert!(src.contains("let sg2_prev1 = sg2_acc1;"), "{src}");
    assert!(src.contains("let sg6_0 = (sg2_prev0 + "), "{src}");
    assert!(src.contains("let sg7_0 = (sg2_prev1 * "), "{src}");
    // Свёртка Set — тело без чтения аккумулятора.
    assert!(src.contains("sg2_acc0 = sg6_0;"), "{src}");
    assert!(src.contains("sg2_acc1 = sg7_0;"), "{src}");
    // Выходы каналов.
    assert!(src.contains("let sg2_out0 = sg2_acc0;"), "{src}");
    assert!(src.contains("let sg2_out1 = sg2_acc1;"), "{src}");
    assert!(src.contains("let sg_rough = sg2_out0;"), "{src}");
    assert!(src.contains("let sg_emissive = vec3f(sg2_out1);"), "{src}");
}

/// SG25: breakable — предикат cont; источник cont (сравнение с prev)
/// живёт в теле, итерация с cont = false не сворачивается (break до
/// свёртки).
#[test]
fn sg25_loop_breakable_cont() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "break".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 4.0 }), // count
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: true,
                },
            ),
            n(3, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.0 }), // init
            n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }), // body
            n(
                6,
                0.0,
                0.0,
                SgNodeKind::Compare {
                    op: crate::shader_graph::SgCmp::Greater,
                },
            ), // cont = prev0 > 10
            n(7, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 10.0 }),
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0), // count
            e(3, 0, 2, 1), // init
            e(4, 0, 2, 2), // body
            e(2, 2, 6, 0), // prev_0 → сравнение
            e(7, 0, 6, 1),
            e(6, 0, 2, 3), // cont
            e(2, 0, 5, 3), // out → emissive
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
    assert!(src.contains("let sg2_prev0 = sg2_acc;"), "{src}");
    assert!(src.contains("let sg6_0 = (sg2_prev0 > "), "{src}");
    assert!(src.contains("if (!(sg6_0)) { break; }"), "{src}");
    // break — ДО свёртки.
    let brk = src.find("if (!(sg6_0)) { break; }").unwrap();
    let fold = src.find("sg2_acc = (sg2_acc + ").unwrap();
    assert!(brk < fold, "break обязан стоять до свёртки");
}

/// SG25: чтение prev вне тела цикла — ошибка (prev-let живёт внутри
/// for-блока; снаружи это out).
#[test]
fn sg25_loop_prev_leak_is_error() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "утечка prev".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: true,
                },
            ),
            n(3, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.0 }), // init
            n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }), // body
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(3, 0, 2, 1),
            e(4, 0, 2, 2),
            e(2, 2, 5, 0), // УТЕЧКА: prev_0 → base_color снаружи
            e(2, 0, 5, 3),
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
    assert!(matches!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::LoopPrevLeak { .. }
    ));
}

/// SG12 кросс-класс: Loop в пост-графе. Цикл — чистая управляющая
/// конструкция (классовых ресурсов не читает), эмиссия та же, что в
/// surface: свёртка 8 тапов scene_color в аккумулятор, тело (нода SceneColor)
/// — let'ом внутри for-блока, сэмплер — постовый linear_sampler.
#[test]
fn loop_node_in_post_graph_codegen_validates() {
    let post = template_for(SgKind::Post).unwrap().0;
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Post,
        name: "пост-цикл".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 8.0 }),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::ConstantColor {
                    value: [0.0, 0.0, 0.0],
                },
            ),
            n(4, 0.0, 0.0, SgNodeKind::SceneColor),
            n(5, 0.0, 0.0, SgNodeKind::PostOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0), // count
            e(3, 0, 2, 1), // init = чёрный
            e(4, 0, 2, 2), // body = тап кадра (регион — нода 4)
            e(2, 0, 5, 0), // сумма → sg_color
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
    let src = fragment_source(post, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    // Константы по возрастанию id: 8.0 — строка 16, чёрный — строка 17.
    assert!(src.contains(&format!(
        "var sg2_acc = sg_params.data[{c1}].rgb;",
        c1 = SG_CONST_BASE + 1
    )));
    assert!(src.contains(&format!(
        "for (var sg2_i = 0u; sg2_i < u32(max(sg_params.data[{c0}].x, 0.0)); sg2_i++) {{",
        c0 = SG_CONST_BASE
    )));
    // Тело — внутри for-блока (let SceneColor ниже строки for).
    let for_pos = src.find("for (var sg2_i").unwrap();
    let body = "let sg4_0 = textureSampleLevel(scene_color, linear_sampler, in.uv, 0.0).rgb;";
    let body_pos = src.find(body).unwrap();
    assert!(
        for_pos < body_pos,
        "тело обязано эмититься внутри for-блока:\n{src}"
    );
    assert!(src.contains("sg2_acc = (sg2_acc + sg4_0);"));
    assert!(src.contains("let sg2_0 = sg2_acc;"));
    assert!(src.contains("let sg_color = sg2_0;"));
}

/// SG12/SG25 кросс-класс: Loop в compute-графе. Два канала аккумуляторов
/// (сумма «открытости» по глубине + сумма индексов), breakable-конт по
/// prev-каналу (break до свёртки), тело — из compute-нод (DepthLoad по
/// PixelCoord). prev-let эмитится только для читаемого канала.
#[test]
fn loop_node_in_compute_graph_breakable_prev() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Compute,
        name: "compute-цикл".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 8.0 }), // count
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 2,
                    breakable: true,
                },
            ),
            n(3, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.0 }), // init_0
            n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.0 }), // init_1
            n(5, 0.0, 0.0, SgNodeKind::PixelCoord),
            n(6, 0.0, 0.0, SgNodeKind::DepthLoad),
            n(7, 0.0, 0.0, SgNodeKind::OneMinus), // body_0 = 1 − depth
            n(
                9,
                0.0,
                0.0,
                SgNodeKind::Compare {
                    op: crate::shader_graph::SgCmp::Less,
                },
            ), // cont = prev_1 < 4
            n(10, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 4.0 }),
            n(11, 0.0, 0.0, SgNodeKind::ComputeOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),  // count
            e(3, 0, 2, 1),  // init_0
            e(7, 0, 2, 2),  // body_0
            e(4, 0, 2, 3),  // init_1
            e(2, 2, 2, 4),  // body_1 = index (f32(sg2_i) — self-ребро)
            e(5, 0, 6, 0),  // pix → depth
            e(6, 0, 7, 0),  // depth → 1−x
            e(2, 4, 9, 0),  // prev_1 → cont
            e(10, 0, 9, 1), // 4.0
            e(9, 0, 2, 5),  // cont
            e(2, 0, 11, 0), // out_0 → color (сплат до vec4)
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
    let src = fragment_source(COMPUTE_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    // Константы по возрастанию id: 8.0 — 16, init_0 — 17, init_1 — 18, 4.0 — 19.
    assert!(src.contains(&format!(
        "var sg2_acc0 = sg_params.data[{c1}].x;",
        c1 = SG_CONST_BASE + 1
    )));
    assert!(src.contains(&format!(
        "var sg2_acc1 = sg_params.data[{c2}].x;",
        c2 = SG_CONST_BASE + 2
    )));
    assert!(src.contains(&format!(
        "for (var sg2_i = 0u; sg2_i < u32(max(sg_params.data[{c0}].x, 0.0)); sg2_i++) {{",
        c0 = SG_CONST_BASE
    )));
    // prev-let — только канала 1 (канал 0 prev не читает).
    assert!(src.contains("let sg2_prev1 = sg2_acc1;"));
    assert!(
        !src.contains("sg2_prev0"),
        "prev0 не читается — let не нужен:\n{src}"
    );
    // Тело из compute-нод — внутри for-блока.
    let for_pos = src.find("for (var sg2_i").unwrap();
    let body_pos = src
        .find("let sg6_0 = textureLoad(g_depth, vec2i(sg5_0), 0);")
        .unwrap();
    assert!(
        for_pos < body_pos,
        "тело обязано эмититься внутри for-блока:\n{src}"
    );
    assert!(src.contains("let sg5_0 = vec2f(gid.xy);"));
    assert!(src.contains("let sg7_0 = (1.0 - sg6_0);"));
    assert!(src.contains(&format!(
        "let sg9_0 = (sg2_prev1 < sg_params.data[{c3}].x);",
        c3 = SG_CONST_BASE + 3
    )));
    // break — ДО свёртки.
    let brk = src.find("if (!(sg9_0)) { break; }").unwrap();
    let fold0 = src.find("sg2_acc0 = (sg2_acc0 + sg7_0);").unwrap();
    assert!(brk < fold0, "break обязан стоять до свёртки:\n{src}");
    assert!(src.contains("sg2_acc1 = (sg2_acc1 + f32(sg2_i));"));
    assert!(src.contains("let sg_color = vec4f(sg2_out0);"));
}

/// SG25: дефолты (accs = 1, breakable = false) не сериализуются —
/// старые .gsg пишутся байт-в-байт; нестандартная форма — пишется.
#[test]
fn sg25_yaml_defaults_not_serialized() {
    let mk = |accs: u32, breakable: bool| ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "yaml".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs,
                    breakable,
                },
            ),
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(2, 0, 5, 3)],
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
    let legacy = mk(1, false).to_gsg_string().unwrap();
    assert!(!legacy.contains("accs"), "{legacy}");
    assert!(!legacy.contains("breakable"), "{legacy}");
    assert!(legacy.contains("kind: repeat-input"), "{legacy}");
    assert!(legacy.contains("kind: repeat-output"), "{legacy}");
    assert!(!legacy.contains("kind: repeat-core"), "{legacy}");
    assert!(!legacy.contains("kind: loop"), "{legacy}");
    let shaped = mk(3, true).to_gsg_string().unwrap();
    assert!(shaped.contains("accs: 3"), "{shaped}");
    assert!(shaped.contains("breakable: true"), "{shaped}");
}

/// SG12×SG19: источник count, питающий И счётчик, И тело (аргумент .gsf,
/// дающий count и шаг тела), поднимается из региона — его let эмитится
/// ДО for, тело читает по скоупу. Регрессия: раньше Кана мертвился
/// (цикл ждал узел, помечаемый только после эмиссии цикла → Cycle).
#[test]
fn sg25_loop_count_source_hoisted_from_region() {
    // fn: mul_sum(n) = Σ (n · index) — n питает count (порт 0) и тело.
    let mut f = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "mul_sum".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: Vec::new(),
        edges: Vec::new(),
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
    f.nodes.push(SgNode::new(
        1,
        [40.0, 40.0],
        SgNodeKind::FunctionInput {
            name: "n".into(),
            ty: "f32".into(),
            default: "0.0".into(),
        },
    ));
    f.nodes.push(SgNode::new(
        2,
        [240.0, 40.0],
        SgNodeKind::RepeatCore {
            fold: SgFold::Add,
            accs: 1,
            breakable: false,
        },
    ));
    f.nodes.push(SgNode::new(
        3,
        [240.0, 200.0],
        SgNodeKind::ConstantScalar { value: 0.0 },
    ));
    f.nodes
        .push(SgNode::new(4, [440.0, 40.0], SgNodeKind::Multiply));
    f.nodes.push(SgNode::new(
        5,
        [440.0, 200.0],
        SgNodeKind::FunctionOutput {
            outputs: vec![SgFnPin {
                name: "s".into(),
                ty: "f32".into(),
                default: String::new(),
            }],
        },
    ));
    f.edges.push(e(1, 0, 2, 0)); // count = n
    f.edges.push(e(3, 0, 2, 1)); // init = 0
    f.edges.push(e(2, 1, 4, 1)); // index → n·index
    f.edges.push(e(1, 0, 4, 0)); // n → тело
    f.edges.push(e(4, 0, 2, 2)); // body
    f.edges.push(e(2, 0, 5, 0)); // out → возврат

    let mut g = ShaderGraph::new_surface("потребитель");
    g.nodes.push(SgNode::new(
        11,
        [40.0, 100.0],
        SgNodeKind::ConstantScalar { value: 4.0 },
    ));
    g.nodes.push(SgNode::new(
        12,
        [240.0, 100.0],
        SgNodeKind::FunctionCall {
            name: "mul_sum".into(),
            uid: 93,
            path: "shader_graphs/functions/mul_sum.gsf".into(),
            args: vec![SgFnPin {
                name: "n".into(),
                ty: "f32".into(),
                default: "0.0".into(),
            }],
            rets: vec![SgFnPin {
                name: "s".into(),
                ty: "f32".into(),
                default: String::new(),
            }],
        },
    ));
    let out_id = g.nodes[0].id;
    g.edges.push(e(11, 0, 12, 0));
    g.edges.push(e(12, 0, out_id, 0));
    let src = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/mul_sum.gsf", 93, f)]),
        &SgCustomParams::default(),
    )
    .unwrap();
    // Порядок: let аргумента ДО for, тело (let умножения) — внутри, свёртка
    // после тела.
    let pos_let = src.find("let sg1_0 = n;").expect("let аргумента до цикла");
    let pos_for = src
        .find("for (var sg2_i = 0u; sg2_i < u32(max(sg1_0, 0.0)); sg2_i++) {")
        .expect("for со счётчиком из аргумента");
    let pos_fold = src
        .find("sg2_acc = (sg2_acc + sg4_0);")
        .expect("свёртка тела");
    let pos_mul = src
        .find("let sg4_0 = (sg1_0 * f32(sg2_i));")
        .expect("тело читает поднятый аргумент по скоупу");
    let pos_fold = src
        .find("sg2_acc = (sg2_acc + sg4_0);")
        .expect("свёртка тела");
    assert!(
        pos_let < pos_for && pos_for < pos_mul && pos_mul < pos_fold,
        "порядок: {src}"
    );
    validate_wgsl(&src).unwrap();
}
