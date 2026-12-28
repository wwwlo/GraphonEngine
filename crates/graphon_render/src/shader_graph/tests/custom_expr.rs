use super::functions::{caller_graph, fn_map};
use super::*;

/// Волна 5.2: Custom WGSL в теле функции — `{имя}` входов подставляются,
/// выход присваивается `let {out}`, модуль валиден naga (k непоключён —
/// дефолт 0.0).
#[test]
fn sg19_custom_expr_emits_and_validates() {
    let mut fn_g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "cust".into(),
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
    fn_g.nodes = vec![
        SgNode::new(
            1,
            [40.0, 40.0],
            SgNodeKind::FunctionInput {
                name: "c".into(),
                ty: "vec3f".into(),
                default: String::new(),
            },
        ),
        SgNode::new(
            2,
            [320.0, 40.0],
            SgNodeKind::CustomExpr {
                code: "let {out} = normalize({c}) * {k};".into(),
                inputs: vec![
                    SgFnPin {
                        name: "c".into(),
                        ty: "vec3f".into(),
                        default: String::new(),
                    },
                    SgFnPin {
                        name: "k".into(),
                        ty: "f32".into(),
                        default: String::new(),
                    },
                ],
                outputs: vec![SgFnPin {
                    name: "out".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                }],
                out_ty: String::new(),
            },
        ),
        SgNode::new(
            3,
            [600.0, 40.0],
            SgNodeKind::FunctionOutput {
                outputs: vec![SgFnPin {
                    name: "col".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                }],
            },
        ),
    ];
    for (f, t, tp) in [(1, 2, 0), (2, 3, 0)] {
        fn_g.edges.push(SgEdge {
            from_node: f,
            from_port: 0,
            to_node: t,
            to_port: tp,
        });
    }
    let mut g = ShaderGraph::new_surface("потребитель");
    g.nodes.push(SgNode::new(
        10,
        [40.0, 200.0],
        SgNodeKind::ConstantColor {
            value: [0.9, 0.6, 0.3],
        },
    ));
    g.nodes.push(SgNode::new(
        11,
        [260.0, 200.0],
        SgNodeKind::FunctionCall {
            name: "cust".into(),
            uid: 93,
            path: "shader_graphs/functions/cust.gsf".into(),
            args: vec![SgFnPin {
                name: "c".into(),
                ty: "vec3f".into(),
                default: String::new(),
            }],
            rets: vec![SgFnPin {
                name: "col".into(),
                ty: "vec3f".into(),
                default: String::new(),
            }],
        },
    ));
    let out_id = g.nodes[0].id;
    g.edges.push(SgEdge {
        from_node: 10,
        from_port: 0,
        to_node: 11,
        to_port: 0,
    });
    g.edges.push(SgEdge {
        from_node: 11,
        from_port: 0,
        to_node: out_id,
        to_port: 0,
    });
    let src = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/cust.gsf", 93, fn_g.clone())]),
        &SgCustomParams::default(),
    )
    .unwrap();
    assert!(
        src.contains("let sg2_0 = normalize(sg1_0) * 0.0;"),
        "подстановка входов и let-объявление выхода: {src}"
    );
    validate_wgsl(&src).unwrap();
    assert!(!src.contains(SG_EXPORT_HEADER));
    let functions = fn_map(vec![("shader_graphs/functions/cust.gsf", 93, fn_g.clone())]);
    let export = fragment_source_export(MESH_WGSL, &g, &functions).unwrap();
    validate_wgsl(&export).unwrap();
    let (_, bodies) = crate::shader_graph_import::wgsl_to_graph_full(&export).unwrap();
    assert_eq!(bodies.len(), 1);
    assert_eq!(
        bodies[0].to_gsg_string().unwrap(),
        fn_g.to_gsg_string().unwrap()
    );
    // A stale comment cannot silently replace an edited WGSL expression.
    let edited = export.replace("normalize(sg1_0) * 0.0", "normalize(sg1_0) * 1.0");
    assert_ne!(edited, export);
    assert!(crate::shader_graph_import::wgsl_to_graph_full(&edited).is_err());
    let statements = "    let sg1_0 = c;\n    let sg2_0 = normalize(sg1_0) * 0.0;";
    let reordered = export.replace(
        statements,
        &statements.lines().rev().collect::<Vec<_>>().join("\n"),
    );
    assert_ne!(reordered, export);
    assert!(crate::shader_graph_import::wgsl_to_graph_full(&reordered).is_err());
    // YAML roundtrip ноды.
    let text = fn_g.to_gsg_string().unwrap();
    let back = ShaderGraph::from_gsg_str(&text).unwrap();
    let back_node = back.nodes.iter().find(|n| n.id == 2).unwrap();
    assert!(
        matches!(
            &back_node.kind,
            SgNodeKind::CustomExpr { code, inputs, outputs, .. }
                if code == "let {out} = normalize({c}) * {k};"
                    && inputs.len() == 2
                    && outputs.len() == 1
                    && outputs[0].name == "out"
                    && outputs[0].ty == "vec3f"
        ),
        "roundtrip CustomExpr: {:?}",
        back_node.kind
    );
}

/// Волна 5.2 (негатив): плейсхолдер не из входов — ошибка до naga.
#[test]
fn sg19_custom_expr_unknown_placeholder_rejected() {
    let mut fn_g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "cust2".into(),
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
    fn_g.nodes = vec![
        SgNode::new(
            1,
            [40.0, 40.0],
            SgNodeKind::FunctionInput {
                name: "c".into(),
                ty: "vec3f".into(),
                default: String::new(),
            },
        ),
        SgNode::new(
            2,
            [320.0, 40.0],
            SgNodeKind::CustomExpr {
                code: "let {out} = {c} * {ghost};".into(),
                inputs: vec![SgFnPin {
                    name: "c".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                }],
                outputs: vec![SgFnPin {
                    name: "out".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                }],
                out_ty: String::new(),
            },
        ),
        SgNode::new(
            3,
            [600.0, 40.0],
            SgNodeKind::FunctionOutput {
                outputs: vec![SgFnPin {
                    name: "col".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                }],
            },
        ),
    ];
    for (f, t, tp) in [(1, 2, 0), (2, 3, 0)] {
        fn_g.edges.push(SgEdge {
            from_node: f,
            from_port: 0,
            to_node: t,
            to_port: tp,
        });
    }
    let g = caller_graph();
    let err = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/tint.gsf", 77, fn_g)]),
        &SgCustomParams::default(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("не является пином ноды"), "{err}");
}

/// Мульти-выход Custom WGSL: два выхода через `let {имя}`, промежуточный
/// let пользователя и ссылка выхода на выражение; вызов раздаёт реты по
/// портам, модуль валиден naga.
#[test]
fn sg19_custom_expr_multi_output_emits_and_validates() {
    let mut fn_g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "multi".into(),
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
    fn_g.nodes = vec![
        SgNode::new(
            1,
            [40.0, 40.0],
            SgNodeKind::FunctionInput {
                name: "c".into(),
                ty: "vec3f".into(),
                default: String::new(),
            },
        ),
        SgNode::new(
            2,
            [320.0, 40.0],
            SgNodeKind::CustomExpr {
                code: "let t = {c} * 2.0; let {h} = t; let {n} = t.x;".into(),
                inputs: vec![SgFnPin {
                    name: "c".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                }],
                outputs: vec![
                    SgFnPin {
                        name: "h".into(),
                        ty: "vec3f".into(),
                        default: String::new(),
                    },
                    SgFnPin {
                        name: "n".into(),
                        ty: "f32".into(),
                        default: String::new(),
                    },
                ],
                out_ty: String::new(),
            },
        ),
        SgNode::new(
            3,
            [600.0, 40.0],
            SgNodeKind::FunctionOutput {
                outputs: vec![
                    SgFnPin {
                        name: "h".into(),
                        ty: "vec3f".into(),
                        default: String::new(),
                    },
                    SgFnPin {
                        name: "n".into(),
                        ty: "f32".into(),
                        default: String::new(),
                    },
                ],
            },
        ),
    ];
    for (f, t, fp, tp) in [(1, 2, 0, 0), (2, 3, 0, 0), (2, 3, 1, 1)] {
        fn_g.edges.push(SgEdge {
            from_node: f,
            from_port: fp,
            to_node: t,
            to_port: tp,
        });
    }
    let mut g = ShaderGraph::new_surface("потребитель");
    g.nodes.push(SgNode::new(
        10,
        [40.0, 200.0],
        SgNodeKind::ConstantColor {
            value: [0.9, 0.6, 0.3],
        },
    ));
    g.nodes.push(SgNode::new(
        11,
        [260.0, 200.0],
        SgNodeKind::FunctionCall {
            name: "multi".into(),
            uid: 94,
            path: "shader_graphs/functions/multi.gsf".into(),
            args: vec![SgFnPin {
                name: "c".into(),
                ty: "vec3f".into(),
                default: String::new(),
            }],
            rets: vec![
                SgFnPin {
                    name: "h".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                },
                SgFnPin {
                    name: "n".into(),
                    ty: "f32".into(),
                    default: String::new(),
                },
            ],
        },
    ));
    let out_id = g.nodes[0].id;
    g.edges.push(SgEdge {
        from_node: 10,
        from_port: 0,
        to_node: 11,
        to_port: 0,
    });
    // Второй ret вызова не подключён — пусть выхода ноды всё равно
    // эмитятся (потребитель читает только h).
    g.edges.push(SgEdge {
        from_node: 11,
        from_port: 0,
        to_node: out_id,
        to_port: 0,
    });
    let src = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/multi.gsf", 94, fn_g)]),
        &SgCustomParams::default(),
    )
    .unwrap();
    assert!(
        src.contains("let t = sg1_0 * 2.0;"),
        "промежуточный let: {src}"
    );
    assert!(src.contains("let sg2_0 = t;"), "выход h: {src}");
    assert!(src.contains("let sg2_1 = t.x;"), "выход n: {src}");
    assert!(
        src.contains("let sg11_1 = sg11_c.n;"),
        "раздача ретов вызова: {src}"
    );
    validate_wgsl(&src).unwrap();
}

/// Миграция legacy волны 5.2: `out_ty` + код-выражение → `outputs` +
/// let-обёртка при загрузке; legacy-поле не пишется, повторная загрузка
/// идемпотентна.
#[test]
fn sg19_custom_expr_legacy_out_ty_migrates() {
    let yaml = "version: 2\nkind: function\nname: legacy\nnodes:\n- id: 1\n  pos:\n  - 40.0\n  - 40.0\n  kind: custom-expr\n  code: \"normalize({c})\"\n  inputs:\n  - name: c\n    ty: vec3f\n    default: ''\n  out_ty: vec3f\n";
    let g = ShaderGraph::from_gsg_str(yaml).unwrap();
    let node = &g.nodes[0];
    let SgNodeKind::CustomExpr {
        code,
        inputs,
        outputs,
        out_ty,
    } = &node.kind
    else {
        panic!("не CustomExpr: {:?}", node.kind)
    };
    assert_eq!(code, "let {out} = (normalize({c}));", "обёртка кода");
    assert_eq!(inputs.len(), 1);
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].name, "out");
    assert_eq!(outputs[0].ty, "vec3f");
    assert!(out_ty.is_empty(), "legacy-поле вычищено");
    // Идемпотентность: перезапись/чтение ничего не меняет.
    let text = g.to_gsg_string().unwrap();
    assert!(!text.contains("out_ty"), "legacy-поле не пишется: {text}");
    let back = ShaderGraph::from_gsg_str(&text).unwrap();
    let back_node = &back.nodes[0];
    assert!(matches!(
        &back_node.kind,
        SgNodeKind::CustomExpr { code, outputs, .. }
            if code == "let {out} = (normalize({c}));"
                && outputs.len() == 1
                && outputs[0].name == "out"
                && outputs[0].ty == "vec3f"
    ));
}

/// Мульти-выход (негатив): выход без `let {имя}` в коде — ошибка до naga.
#[test]
fn sg19_custom_expr_output_not_assigned_rejected() {
    let fn_g = custom_negative_fn(SgNodeKind::CustomExpr {
        code: "let {h} = {c};".into(),
        inputs: vec![SgFnPin {
            name: "c".into(),
            ty: "vec3f".into(),
            default: String::new(),
        }],
        outputs: vec![
            SgFnPin {
                name: "h".into(),
                ty: "vec3f".into(),
                default: String::new(),
            },
            SgFnPin {
                name: "n".into(),
                ty: "f32".into(),
                default: String::new(),
            },
        ],
        out_ty: String::new(),
    });
    let g = caller_graph();
    let err = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/tint.gsf", 77, fn_g)]),
        &SgCustomParams::default(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("не присвоен в коде"), "{err}");
}

/// Мульти-выход (негатив): handle-выход (sampler) — ошибка до naga
/// (handle-типы — только входы, как запрет handle-возвратов fn_def).
#[test]
fn sg19_custom_expr_handle_output_rejected() {
    let fn_g = custom_negative_fn(SgNodeKind::CustomExpr {
        code: "let {h} = {c}; let {t} = {c};".into(),
        inputs: vec![SgFnPin {
            name: "c".into(),
            ty: "vec3f".into(),
            default: String::new(),
        }],
        outputs: vec![
            SgFnPin {
                name: "h".into(),
                ty: "vec3f".into(),
                default: String::new(),
            },
            SgFnPin {
                name: "t".into(),
                ty: "sampler".into(),
                default: String::new(),
            },
        ],
        out_ty: String::new(),
    });
    let g = caller_graph();
    let err = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/tint.gsf", 77, fn_g)]),
        &SgCustomParams::default(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("handle-тип"), "{err}");
}

/// Мульти-выход (негатив): имя выхода совпадает с именем входа — одно
/// пространство плейсхолдеров, подстановка разъехалась бы.
#[test]
fn sg19_custom_expr_output_input_name_clash_rejected() {
    let fn_g = custom_negative_fn(SgNodeKind::CustomExpr {
        code: "let {a} = {a} * 2.0;".into(),
        inputs: vec![SgFnPin {
            name: "a".into(),
            ty: "vec3f".into(),
            default: String::new(),
        }],
        outputs: vec![SgFnPin {
            name: "a".into(),
            ty: "vec3f".into(),
            default: String::new(),
        }],
        out_ty: String::new(),
    });
    let g = caller_graph();
    let err = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/tint.gsf", 77, fn_g)]),
        &SgCustomParams::default(),
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("совпадает с именем входа"),
        "{err}"
    );
}

/// Тело функции-заготовки для негативов Custom WGSL: FunctionInput c →
/// custom → FunctionOutput col (сигнатура совпадает со снапшотом
/// caller_graph, чтобы раньше не сработала сверка арности).
fn custom_negative_fn(custom: SgNodeKind) -> ShaderGraph {
    let mut fn_g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "cust_neg".into(),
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
    fn_g.nodes = vec![
        SgNode::new(
            1,
            [40.0, 40.0],
            SgNodeKind::FunctionInput {
                name: "c".into(),
                ty: "vec3f".into(),
                default: String::new(),
            },
        ),
        SgNode::new(2, [320.0, 40.0], custom),
        SgNode::new(
            3,
            [600.0, 40.0],
            SgNodeKind::FunctionOutput {
                outputs: vec![SgFnPin {
                    name: "col".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                }],
            },
        ),
    ];
    for (f, t, tp) in [(1, 2, 0), (2, 3, 0)] {
        fn_g.edges.push(SgEdge {
            from_node: f,
            from_port: 0,
            to_node: t,
            to_port: tp,
        });
    }
    fn_g
}
