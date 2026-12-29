use super::*;

/// .gsf: вход wp (vec3f), умножение на константу, один выход col.
fn triplanar_like_fn(scale: f32) -> ShaderGraph {
    let mut g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "tint".into(),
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
    g.nodes.push(SgNode::new(
        1,
        [40.0, 40.0],
        SgNodeKind::FunctionInput {
            name: "c".into(),
            ty: "vec3f".into(),
            default: "vec3f(1.0)".into(),
        },
    ));
    g.nodes.push(SgNode::new(
        2,
        [240.0, 40.0],
        SgNodeKind::ConstantScalar { value: scale },
    ));
    g.nodes
        .push(SgNode::new(3, [440.0, 40.0], SgNodeKind::Multiply));
    g.nodes.push(SgNode::new(
        4,
        [640.0, 40.0],
        SgNodeKind::FunctionOutput {
            outputs: vec![SgFnPin {
                name: "col".into(),
                ty: "vec3f".into(),
                default: String::new(),
            }],
        },
    ));
    g.edges.push(SgEdge {
        from_node: 1,
        from_port: 0,
        to_node: 3,
        to_port: 0,
    });
    g.edges.push(SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 3,
        to_port: 1,
    });
    g.edges.push(SgEdge {
        from_node: 3,
        from_port: 0,
        to_node: 4,
        to_port: 0,
    });
    g
}

/// Surface-граф: альбедо = вызов tint(WorldPos).
pub(super) fn caller_graph() -> ShaderGraph {
    let mut g = ShaderGraph::new_surface("потребитель");
    g.nodes
        .push(SgNode::new(10, [40.0, 240.0], SgNodeKind::WorldPos));
    g.nodes.push(SgNode::new(
        11,
        [240.0, 240.0],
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
    g
}

pub(super) fn fn_map(pairs: Vec<(&str, u64, ShaderGraph)>) -> FnMap {
    let mut m = HashMap::new();
    for (path, uid, g) in pairs {
        m.insert((uid, path.to_string()), g);
    }
    FnMap(m)
}

#[test]
fn sg19_function_emission_and_validation() {
    let fn_g = triplanar_like_fn(2.0);
    let g = caller_graph();
    let src = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/tint.gsf", 77, fn_g)]),
        &SgCustomParams::default(),
    )
    .unwrap();
    assert!(
        src.contains("fn sg_fn_tint(c: vec3f) -> vec3f {"),
        "сигнатура fn: {src}"
    );
    assert!(src.contains("return sg3_0;"), "return тела функции");
    assert!(src.contains("sg_fn_tint(sg10_0)"), "точка вызова");
    assert!(
        src.contains("let sg11_0 = sg_fn_tint(sg10_0);"),
        "let вызова"
    );
    validate_wgsl(&src).unwrap();
}

#[test]
fn nested_surface_normal_function_receives_the_callers_frame_in_all_lit_passes() {
    // Same public .gsf pin signature: the backend-only frame is carried even
    // through an intermediate .gsf which contains no TBN node of its own.
    let mut inner = triplanar_like_fn(1.0);
    inner.nodes.retain(|n| n.id != 2);
    inner.edges.retain(|e| e.from_node != 2);
    inner.nodes.iter_mut().find(|n| n.id == 3).unwrap().kind = SgNodeKind::TangentNormalToWorld;
    let mut outer = triplanar_like_fn(1.0);
    outer.nodes.retain(|n| n.id != 2);
    outer.edges.retain(|e| e.from_node != 2);
    let g = caller_graph();
    let mut inner_call = g.nodes.iter().find(|n| n.id == 11).unwrap().kind.clone();
    if let SgNodeKind::FunctionCall {
        name, uid, path, ..
    } = &mut inner_call
    {
        *name = "basis".into();
        *uid = 78;
        *path = "basis.gsf".into();
    }
    outer.nodes.iter_mut().find(|n| n.id == 3).unwrap().kind = inner_call;
    let fns = fn_map(vec![
        ("basis.gsf", 78, inner),
        ("shader_graphs/functions/tint.gsf", 77, outer),
    ]);
    for base in [
        MESH_WGSL,
        include_str!("../../../../../shaders/mesh_forward.wgsl"),
        include_str!("../../../../../shaders/mesh_forward_fill.wgsl"),
    ] {
        let src =
            fragment_source_with(base, &g, &BTreeMap::new(), &fns, &SgCustomParams::default())
                .unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("c: vec3f, sg_frame: SurfaceTangentFrame"));
        assert!(src.contains("sg_fn_tint(sg10_0, sg_frame)"));
        assert!(src.contains("surface_normal_to_world(sg_frame,"));
    }
    // Same .gsf used by the alpha branch of the actual shadow shader.
    let mut shadow = g.clone();
    shadow.nodes.push(n(12, 0.0, 0.0, SgNodeKind::SplitVec3));
    shadow.edges.push(e(11, 0, 12, 0));
    shadow.edges.push(e(12, 0, g.nodes[0].id, 6));
    let src = shadow_fragment_source(
        SG_SHADOW_WGSL,
        &shadow,
        &BTreeMap::new(),
        &fns,
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("sg_fn_tint(sg10_0, sg_frame)"));
}

#[test]
fn sg19_shadow_screen_position_gets_main_camera_hidden_arg() {
    let mut function = ShaderGraph::new_function("shadow_uv_x");
    function.nodes[0].kind = SgNodeKind::FunctionOutput {
        outputs: vec![SgFnPin {
            name: "out".into(),
            ty: "f32".into(),
            default: String::new(),
        }],
    };
    function
        .nodes
        .push(SgNode::new(2, [40.0, 40.0], SgNodeKind::ScreenPosition));
    function
        .nodes
        .push(SgNode::new(3, [240.0, 40.0], SgNodeKind::SplitVec2));
    function.edges.push(SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 3,
        to_port: 0,
    });
    function.edges.push(SgEdge {
        from_node: 3,
        from_port: 0,
        to_node: 1,
        to_port: 0,
    });

    let mut g = ShaderGraph::new_surface("shadow-function-camera-pos");
    let out_id = g.nodes[0].id;
    g.nodes.push(SgNode::new(
        10,
        [240.0, 240.0],
        SgNodeKind::FunctionCall {
            name: "shadow_uv_x".into(),
            uid: 78,
            path: "shader_graphs/functions/shadow_uv_x.gsf".into(),
            args: Vec::new(),
            rets: vec![SgFnPin {
                name: "out".into(),
                ty: "f32".into(),
                default: String::new(),
            }],
        },
    ));
    // SurfaceOutput alpha — порт 6; только эта цепочка попадает в shadow.
    g.edges.push(SgEdge {
        from_node: 10,
        from_port: 0,
        to_node: out_id,
        to_port: 6,
    });

    let src = shadow_fragment_source(
        SG_SHADOW_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![(
            "shader_graphs/functions/shadow_uv_x.gsf",
            78,
            function,
        )]),
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("fn sg_fn_shadow_uv_x(sg_shadow_camera_pos: vec4f) -> f32 {"));
    assert!(src.contains("shadow_camera_uv(sg_shadow_camera_pos)"));
    assert!(src.contains("sg_fn_shadow_uv_x(in.camera_pos)"));
}

#[test]
fn sg19_function_missing_is_error_variant() {
    let g = caller_graph();
    let err = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
    )
    .unwrap_err();
    assert!(matches!(err, SgError::FnMissing { .. }), "{err}");
}

#[test]
fn sg19_function_cycle_detected() {
    // tint вызывает саму себя: FunctionCall на себя же.
    let mut fn_g = triplanar_like_fn(2.0);
    fn_g.nodes.push(SgNode::new(
        5,
        [240.0, 240.0],
        SgNodeKind::FunctionCall {
            name: "tint".into(),
            uid: 77,
            path: "shader_graphs/functions/tint.gsf".into(),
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
    fn_g.edges.push(SgEdge {
        from_node: 5,
        from_port: 0,
        to_node: 4,
        to_port: 0,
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
    assert!(matches!(err, SgError::FnCycle { .. }), "{err}");
}

/// Волна .gsf-2: устаревший снапшот вызова (арность) — понятная ошибка
/// кодогена до naga, с подсказкой «Обновить сигнатуру».
#[test]
fn sg19_fn_call_stale_arity_is_clear_error() {
    let fn_g = triplanar_like_fn(2.0);
    let mut g = caller_graph();
    // Тело даёт 1 вход «c» — снапшот гонит два других имени.
    if let Some(node) = g.nodes.iter_mut().find(|n| n.id == 11) {
        node.kind = SgNodeKind::FunctionCall {
            name: "tint".into(),
            uid: 77,
            path: "shader_graphs/functions/tint.gsf".into(),
            args: vec![
                SgFnPin {
                    name: "old_arg".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                },
                SgFnPin {
                    name: "second".into(),
                    ty: "f32".into(),
                    default: String::new(),
                },
            ],
            rets: vec![SgFnPin {
                name: "col".into(),
                ty: "vec3f".into(),
                default: String::new(),
            }],
        };
    }
    let err = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/tint.gsf", 77, fn_g)]),
        &SgCustomParams::default(),
    )
    .unwrap_err();
    assert!(matches!(err, SgError::BadFunction { .. }), "{err}");
    let msg = err.to_string();
    assert!(msg.contains("сигнатура вызова устарела"), "{msg}");
    assert!(msg.contains("Обновить сигнатуру"), "{msg}");
}

/// Волна .gsf-2: расхождение ИМЁН при той же арности (переименовали вход)
/// — тоже устаревший снапшот, не тихая перекладка значений.
#[test]
fn sg19_fn_call_renamed_arg_is_stale_snapshot() {
    let fn_g = triplanar_like_fn(2.0);
    let mut g = caller_graph();
    if let Some(node) = g.nodes.iter_mut().find(|n| n.id == 11) {
        if let SgNodeKind::FunctionCall { args, .. } = &mut node.kind {
            args[0].name = "was_c".into();
        }
    }
    let err = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/tint.gsf", 77, fn_g)]),
        &SgCustomParams::default(),
    )
    .unwrap_err();
    assert!(
        matches!(err, SgError::BadFunction { .. }),
        "переименованный вход — устаревший снапшот: {err}"
    );
}

// ─── Волна .gsf-3: ресурсные пины (сэмплер, матрица) ─────────────────────

/// Тело функции, сэмплирующее материал по fn-пинам: uv vec2f, слой i32
/// (текстуры движка — слои пресет-массивов; на границе функции текстура =
/// слой), сэмплер sampler. Вызов из surface-графа: слой — дефолт снапшота,
/// сэмплер — ребро от SamplerState (имя пресета в argv).
#[test]
fn sg19_fn_resource_pins_sampler_layer_end_to_end() {
    let mut fn_g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "texfn".into(),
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
                name: "uv".into(),
                ty: "vec2f".into(),
                default: String::new(),
            },
        ),
        SgNode::new(
            2,
            [40.0, 160.0],
            SgNodeKind::FunctionInput {
                name: "layer".into(),
                ty: "i32".into(),
                default: "2".into(),
            },
        ),
        SgNode::new(
            3,
            [40.0, 280.0],
            SgNodeKind::FunctionInput {
                name: "smp".into(),
                ty: "sampler".into(),
                default: String::new(),
            },
        ),
        SgNode::new(
            4,
            [320.0, 80.0],
            SgNodeKind::SampleTextureLayer {
                mip: Default::default(),
            },
        ),
        SgNode::new(
            5,
            [600.0, 80.0],
            SgNodeKind::FunctionOutput {
                outputs: vec![SgFnPin {
                    name: "col".into(),
                    ty: "vec4f".into(),
                    default: String::new(),
                }],
            },
        ),
    ];
    for (f, fp, t, tp) in [(1, 0, 4, 0), (2, 0, 4, 1), (3, 0, 4, 2), (4, 0, 5, 0)] {
        fn_g.edges.push(SgEdge {
            from_node: f,
            from_port: fp,
            to_node: t,
            to_port: tp,
        });
    }
    let mut g = ShaderGraph::new_surface("потребитель");
    g.nodes.push(SgNode::new(10, [40.0, 200.0], SgNodeKind::Uv));
    g.nodes.push(SgNode::new(
        11,
        [40.0, 320.0],
        SgNodeKind::SamplerState {
            filter: SgSmpFilter::Point,
            wrap: SgSmpWrap::Clamp,
            aniso: SgSmpAniso::None,
        },
    ));
    g.nodes.push(SgNode::new(
        12,
        [300.0, 200.0],
        SgNodeKind::FunctionCall {
            name: "texfn".into(),
            uid: 88,
            path: "shader_graphs/functions/texfn.gsf".into(),
            args: vec![
                SgFnPin {
                    name: "uv".into(),
                    ty: "vec2f".into(),
                    default: String::new(),
                },
                SgFnPin {
                    name: "layer".into(),
                    ty: "i32".into(),
                    default: "2".into(),
                },
                SgFnPin {
                    name: "smp".into(),
                    ty: "sampler".into(),
                    default: String::new(),
                },
            ],
            rets: vec![SgFnPin {
                name: "col".into(),
                ty: "vec4f".into(),
                default: String::new(),
            }],
        },
    ));
    let out_id = g.nodes[0].id;
    g.edges.push(SgEdge {
        from_node: 10,
        from_port: 0,
        to_node: 12,
        to_port: 0,
    });
    g.edges.push(SgEdge {
        from_node: 11,
        from_port: 0,
        to_node: 12,
        to_port: 2,
    });
    g.edges.push(SgEdge {
        from_node: 12,
        from_port: 0,
        to_node: out_id,
        to_port: 0,
    });
    let src = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/texfn.gsf", 88, fn_g)]),
        &SgCustomParams::default(),
    )
    .unwrap();
    assert!(
        src.contains("fn sg_fn_texfn(uv: vec2f, layer: i32, smp: sampler) -> vec4f {"),
        "сигнатура с ресурсными параметрами: {src}"
    );
    assert!(
        src.contains("sg_smp_point_clamp"),
        "argv сэмплера — пресет: {src}"
    );
    assert!(
        src.contains(", 2, sg_smp_point_clamp"),
        "слой — дефолт снапшота: {src}"
    );
    validate_wgsl(&src).unwrap();
}

/// Матрица через цепочку вызовов: B(k: f32) -> mat4x4f (identity/к),
/// поверхность: вызов B → mat-ребро в A(m: mat4x4f, c: vec4f) -> vec4f
/// (Multiply — `mat4x4f * vec4f`, валидный WGSL без сплата).
#[test]
fn sg19_fn_mat4_chain_through_multiply() {
    let mat_node = |id: u64, name: &str| {
        SgNode::new(
            id,
            [40.0, 40.0],
            SgNodeKind::FunctionInput {
                name: name.into(),
                ty: "mat4x4f".into(),
                default: String::new(),
            },
        )
    };
    // B: fn(m: mat4x4f, k: f32) -> mat4x4f = m*k (WGSL деления матрицы
    // не определяет — только умножение), m — непоключённый (identity).
    let mut b = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "matb".into(),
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
    b.nodes = vec![
        mat_node(1, "m"),
        SgNode::new(
            2,
            [40.0, 160.0],
            SgNodeKind::FunctionInput {
                name: "k".into(),
                ty: "f32".into(),
                default: String::new(),
            },
        ),
        SgNode::new(3, [300.0, 80.0], SgNodeKind::Multiply),
        SgNode::new(
            4,
            [560.0, 80.0],
            SgNodeKind::FunctionOutput {
                outputs: vec![SgFnPin {
                    name: "out".into(),
                    ty: "mat4x4f".into(),
                    default: String::new(),
                }],
            },
        ),
    ];
    for (f, t, tp) in [(1, 3, 0), (2, 3, 1), (3, 4, 0)] {
        b.edges.push(SgEdge {
            from_node: f,
            from_port: 0,
            to_node: t,
            to_port: tp,
        });
    }
    // A: fn(m: mat4x4f, c: vec4f) -> vec4f = m * c.
    let mut a = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "mata".into(),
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
    a.nodes = vec![
        mat_node(1, "m"),
        SgNode::new(
            2,
            [40.0, 160.0],
            SgNodeKind::FunctionInput {
                name: "c".into(),
                ty: "vec4f".into(),
                default: String::new(),
            },
        ),
        SgNode::new(3, [300.0, 80.0], SgNodeKind::Multiply),
        SgNode::new(
            4,
            [560.0, 80.0],
            SgNodeKind::FunctionOutput {
                outputs: vec![SgFnPin {
                    name: "col".into(),
                    ty: "vec4f".into(),
                    default: String::new(),
                }],
            },
        ),
    ];
    for (f, t, tp) in [(1, 3, 0), (2, 3, 1), (3, 4, 0)] {
        a.edges.push(SgEdge {
            from_node: f,
            from_port: 0,
            to_node: t,
            to_port: tp,
        });
    }
    // Поверхность: вызов B (k — дефолт 0.0), mat-ребро в A, цвет в A.
    let mut g = ShaderGraph::new_surface("потребитель");
    g.nodes.push(SgNode::new(
        10,
        [40.0, 320.0],
        SgNodeKind::ConstantColor {
            value: [1.0, 1.0, 1.0],
        },
    ));
    g.nodes.push(SgNode::new(
        11,
        [220.0, 120.0],
        SgNodeKind::FunctionCall {
            name: "matb".into(),
            uid: 91,
            path: "shader_graphs/functions/matb.gsf".into(),
            args: vec![
                // m в вызове не подключён — дефолт zero_expr(Matrix4),
                // единичная матрица.
                SgFnPin {
                    name: "m".into(),
                    ty: "mat4x4f".into(),
                    default: String::new(),
                },
                SgFnPin {
                    name: "k".into(),
                    ty: "f32".into(),
                    default: String::new(),
                },
            ],
            rets: vec![SgFnPin {
                name: "out".into(),
                ty: "mat4x4f".into(),
                default: String::new(),
            }],
        },
    ));
    g.nodes.push(SgNode::new(
        12,
        [420.0, 120.0],
        SgNodeKind::FunctionCall {
            name: "mata".into(),
            uid: 92,
            path: "shader_graphs/functions/mata.gsf".into(),
            args: vec![
                SgFnPin {
                    name: "m".into(),
                    ty: "mat4x4f".into(),
                    default: String::new(),
                },
                SgFnPin {
                    name: "c".into(),
                    ty: "vec4f".into(),
                    default: String::new(),
                },
            ],
            rets: vec![SgFnPin {
                name: "col".into(),
                ty: "vec4f".into(),
                default: String::new(),
            }],
        },
    ));
    let out_id = g.nodes[0].id;
    g.edges.push(SgEdge {
        from_node: 10,
        from_port: 0,
        to_node: 12,
        to_port: 1,
    });
    g.edges.push(SgEdge {
        from_node: 11,
        from_port: 0,
        to_node: 12,
        to_port: 0,
    });
    g.edges.push(SgEdge {
        from_node: 12,
        from_port: 0,
        to_node: out_id,
        to_port: 0,
    });
    let src = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![
            ("shader_graphs/functions/matb.gsf", 91, b),
            ("shader_graphs/functions/mata.gsf", 92, a),
        ]),
        &SgCustomParams::default(),
    )
    .unwrap();
    assert!(
        src.contains("fn sg_fn_matb(m: mat4x4f, k: f32) -> mat4x4f {"),
        "mat-сигнатура возврата: {src}"
    );
    assert!(
        src.contains("fn sg_fn_mata(m: mat4x4f, c: vec4f) -> vec4f {"),
        "mat-сигнатура аргумента: {src}"
    );
    assert!(
        src.contains("sg_fn_mata(sg11_0,"),
        "mat-ребро между вызовами: {src}"
    );
    validate_wgsl(&src).unwrap();
}

/// Сэмплер-ребро в value-порт — строгая ошибка типов, не мусорный WGSL.
#[test]
fn sg19_fn_sampler_into_value_port_rejected() {
    let mut fn_g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "badsmp".into(),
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
                name: "s".into(),
                ty: "sampler".into(),
                default: String::new(),
            },
        ),
        SgNode::new(
            2,
            [300.0, 40.0],
            SgNodeKind::FunctionOutput {
                outputs: vec![SgFnPin {
                    name: "col".into(),
                    ty: "vec4f".into(),
                    default: String::new(),
                }],
            },
        ),
    ];
    // Сэмплер → выход функции (порт vec4f).
    fn_g.edges.push(SgEdge {
        from_node: 1,
        from_port: 0,
        to_node: 2,
        to_port: 0,
    });
    // Снапшот вызова совпадает с телом — ошибка придёт ИЗ тела
    // (сэмплер в vec4f-порт), не от сверки сигнатуры.
    let mut g = ShaderGraph::new_surface("потребитель");
    g.nodes.push(SgNode::new(
        11,
        [240.0, 240.0],
        SgNodeKind::FunctionCall {
            name: "badsmp".into(),
            uid: 77,
            path: "shader_graphs/functions/tint.gsf".into(),
            args: vec![SgFnPin {
                name: "s".into(),
                ty: "sampler".into(),
                default: String::new(),
            }],
            rets: vec![SgFnPin {
                name: "col".into(),
                ty: "vec4f".into(),
                default: String::new(),
            }],
        },
    ));
    let out_id = g.nodes[0].id;
    g.edges.push(SgEdge {
        from_node: 11,
        from_port: 0,
        to_node: out_id,
        to_port: 0,
    });
    let err = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/tint.gsf", 77, fn_g)]),
        &SgCustomParams::default(),
    )
    .unwrap_err();
    assert!(matches!(err, SgError::TypeMismatch { .. }), "{err}");
}

/// Волна 5.3: цепочка вызовов глубже лимита — честная ошибка.
#[test]
fn sg19_fn_chain_depth_limit_is_clear_error() {
    // fn9 ← fn8 ← … ← fn1; вызов fn1 потребителем уводит рекурсию
    // планирования на глубину 9 > 8.
    let mut fns = HashMap::new();
    for i in 1..=9usize {
        let mut g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Function,
            name: format!("deep{i}"),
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
        g.nodes.push(SgNode::new(
            1,
            [40.0, 40.0],
            SgNodeKind::FunctionOutput {
                outputs: vec![SgFnPin {
                    name: "out".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                }],
            },
        ));
        if i < 9 {
            g.nodes.push(SgNode::new(
                2,
                [300.0, 40.0],
                SgNodeKind::FunctionCall {
                    name: format!("deep{}", i + 1),
                    uid: 0,
                    path: format!("shader_graphs/functions/deep{}.gsf", i + 1),
                    args: vec![],
                    rets: vec![SgFnPin {
                        name: "out".into(),
                        ty: "vec3f".into(),
                        default: String::new(),
                    }],
                },
            ));
            g.edges.push(SgEdge {
                from_node: 2,
                from_port: 0,
                to_node: 1,
                to_port: 0,
            });
        }
        fns.insert((0u64, format!("shader_graphs/functions/deep{}.gsf", i)), g);
    }
    let mut g = ShaderGraph::new_surface("потребитель");
    g.nodes.push(SgNode::new(
        10,
        [240.0, 240.0],
        SgNodeKind::FunctionCall {
            name: "deep1".into(),
            uid: 0,
            path: "shader_graphs/functions/deep1.gsf".into(),
            args: vec![],
            rets: vec![SgFnPin {
                name: "out".into(),
                ty: "vec3f".into(),
                default: String::new(),
            }],
        },
    ));
    let out_id = g.nodes[0].id;
    g.edges.push(SgEdge {
        from_node: 10,
        from_port: 0,
        to_node: out_id,
        to_port: 0,
    });
    let err = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &FnMap(fns),
        &SgCustomParams::default(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("глубина вложенности"), "{err}");
}

/// Волна 5.3: тело функции в structure_key — ХЭШ, не полный текст: ключ
/// потребителя короткий при большом теле, семантика смены сохранена.
#[test]
fn sg19_structure_key_hashes_fn_body() {
    // Большое тело: цепочка умножений на 200 нод.
    let mut fn_g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "tint".into(),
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
    fn_g.nodes.push(SgNode::new(
        1,
        [40.0, 40.0],
        SgNodeKind::FunctionInput {
            name: "c".into(),
            ty: "vec3f".into(),
            default: String::new(),
        },
    ));
    for i in 0..200u64 {
        fn_g.nodes
            .push(SgNode::new(2 + i, [0.0, 0.0], SgNodeKind::Multiply));
    }
    fn_g.nodes.push(SgNode::new(
        402,
        [600.0, 40.0],
        SgNodeKind::FunctionOutput {
            outputs: vec![SgFnPin {
                name: "col".into(),
                ty: "vec3f".into(),
                default: String::new(),
            }],
        },
    ));
    for i in 0..199u64 {
        let (a, b) = if i == 0 { (1, 2) } else { (1 + i, 2 + i) };
        fn_g.edges.push(SgEdge {
            from_node: a,
            from_port: 0,
            to_node: b,
            to_port: if i == 0 { 0 } else { 1 },
        });
    }
    fn_g.edges.push(SgEdge {
        from_node: 201,
        from_port: 0,
        to_node: 402,
        to_port: 0,
    });
    let g = caller_graph();
    let src = fn_map(vec![("shader_graphs/functions/tint.gsf", 77, fn_g)]);
    let key = g.structure_key_with(&BTreeMap::new(), &src);
    assert!(
        key.contains("fn shader_graphs/functions/tint.gsf"),
        "тело представлено хэш-строкой: {key}"
    );
    assert!(
        key.len() < 2048,
        "ключ не раздувается телом (200 нод): {} байт",
        key.len()
    );
    // Семантика смены тела сохранена.
    let other = fn_map(vec![(
        "shader_graphs/functions/tint.gsf",
        77,
        triplanar_like_fn(2.0),
    )]);
    assert_ne!(key, g.structure_key_with(&BTreeMap::new(), &other));
}

/// Handle-тип (sampler) возвратом функции — WGSL запрещает; честная
/// ошибка кодогена вместо невнятной от naga.
#[test]
fn sg19_fn_handle_return_rejected() {
    let mut fn_g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "retsmp".into(),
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
    fn_g.nodes = vec![SgNode::new(
        1,
        [40.0, 40.0],
        SgNodeKind::FunctionOutput {
            outputs: vec![SgFnPin {
                name: "s".into(),
                ty: "sampler".into(),
                default: String::new(),
            }],
        },
    )];
    // Потребитель сэмплера: без него вызов был бы недостижим (вычищен).
    let mut cons = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "smpcons".into(),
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
    cons.nodes = vec![
        SgNode::new(
            1,
            [40.0, 40.0],
            SgNodeKind::FunctionInput {
                name: "sm".into(),
                ty: "sampler".into(),
                default: String::new(),
            },
        ),
        SgNode::new(
            2,
            [300.0, 40.0],
            SgNodeKind::FunctionOutput {
                outputs: vec![SgFnPin {
                    name: "col".into(),
                    ty: "vec4f".into(),
                    default: String::new(),
                }],
            },
        ),
    ];
    let mut g = ShaderGraph::new_surface("потребитель");
    g.nodes.push(SgNode::new(
        11,
        [220.0, 240.0],
        SgNodeKind::FunctionCall {
            name: "retsmp".into(),
            uid: 77,
            path: "shader_graphs/functions/tint.gsf".into(),
            args: vec![],
            rets: vec![SgFnPin {
                name: "s".into(),
                ty: "sampler".into(),
                default: String::new(),
            }],
        },
    ));
    g.nodes.push(SgNode::new(
        12,
        [440.0, 240.0],
        SgNodeKind::FunctionCall {
            name: "smpcons".into(),
            uid: 78,
            path: "shader_graphs/functions/smpcons.gsf".into(),
            args: vec![SgFnPin {
                name: "sm".into(),
                ty: "sampler".into(),
                default: String::new(),
            }],
            rets: vec![SgFnPin {
                name: "col".into(),
                ty: "vec4f".into(),
                default: String::new(),
            }],
        },
    ));
    let out_id = g.nodes[0].id;
    g.edges.push(SgEdge {
        from_node: 11,
        from_port: 0,
        to_node: 12,
        to_port: 0,
    });
    g.edges.push(SgEdge {
        from_node: 12,
        from_port: 0,
        to_node: out_id,
        to_port: 0,
    });
    let err = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![
            ("shader_graphs/functions/tint.gsf", 77, fn_g),
            ("shader_graphs/functions/smpcons.gsf", 78, cons),
        ]),
        &SgCustomParams::default(),
    )
    .unwrap_err();
    assert!(matches!(err, SgError::BadFunction { .. }), "{err}");
    assert!(err.to_string().contains("handle-типы"), "{err}");
}

// ─── Волна «Texture2D-пины»: текстура-объект через границу функции ──────

fn fn_shell(name: &str) -> ShaderGraph {
    ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: name.into(),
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
    }
}

/// Текстурный пин end-to-end: вызывающий подаёт TextureObject{MaterialData}
/// (argv — `material_data_tex`), тело сэмплит нодой SampleObject (в теле —
/// через рерут: хэндл в let не заворачивается). Модуль валиден naga.
#[test]
fn sg19_fn_texture_object_pin_end_to_end() {
    let mut fn_g = fn_shell("texfn");
    fn_g.nodes = vec![
        SgNode::new(
            1,
            [40.0, 40.0],
            SgNodeKind::FunctionInput {
                name: "uv".into(),
                ty: "vec2f".into(),
                default: String::new(),
            },
        ),
        SgNode::new(
            2,
            [40.0, 160.0],
            SgNodeKind::FunctionInput {
                name: "tex".into(),
                ty: "texture_2d_array<f32>".into(),
                default: String::new(),
            },
        ),
        SgNode::new(
            3,
            [40.0, 280.0],
            SgNodeKind::FunctionInput {
                name: "smp".into(),
                ty: "sampler".into(),
                default: String::new(),
            },
        ),
        SgNode::new(
            4,
            [40.0, 400.0],
            SgNodeKind::FunctionInput {
                name: "layer".into(),
                ty: "i32".into(),
                default: "2".into(),
            },
        ),
        SgNode::new(5, [320.0, 200.0], SgNodeKind::Reroute),
        SgNode::new(6, [560.0, 160.0], SgNodeKind::SampleObject),
        SgNode::new(
            7,
            [820.0, 160.0],
            SgNodeKind::FunctionOutput {
                outputs: vec![SgFnPin {
                    name: "col".into(),
                    ty: "vec4f".into(),
                    default: String::new(),
                }],
            },
        ),
    ];
    // uv→uv, tex→рерут→tex, smp→smp, layer→layer, сэмпл→выход.
    for (f, t, tp) in [
        (1, 6, 1),
        (2, 5, 0),
        (5, 6, 0),
        (3, 6, 3),
        (4, 6, 2),
        (6, 7, 0),
    ] {
        fn_g.edges.push(SgEdge {
            from_node: f,
            from_port: 0,
            to_node: t,
            to_port: tp,
        });
    }
    let mut g = ShaderGraph::new_surface("потребитель");
    g.nodes.push(SgNode::new(10, [40.0, 200.0], SgNodeKind::Uv));
    g.nodes.push(SgNode::new(
        11,
        [40.0, 320.0],
        SgNodeKind::TextureObject {
            obj: SgTextureObj::MaterialData,
        },
    ));
    g.nodes.push(SgNode::new(
        12,
        [40.0, 440.0],
        SgNodeKind::SamplerState {
            filter: SgSmpFilter::Linear,
            wrap: SgSmpWrap::Repeat,
            aniso: SgSmpAniso::None,
        },
    ));
    g.nodes.push(SgNode::new(
        13,
        [300.0, 260.0],
        SgNodeKind::FunctionCall {
            name: "texfn".into(),
            uid: 95,
            path: "shader_graphs/functions/texfn.gsf".into(),
            args: vec![
                SgFnPin {
                    name: "uv".into(),
                    ty: "vec2f".into(),
                    default: String::new(),
                },
                SgFnPin {
                    name: "tex".into(),
                    ty: "texture_2d_array<f32>".into(),
                    default: String::new(),
                },
                SgFnPin {
                    name: "smp".into(),
                    ty: "sampler".into(),
                    default: String::new(),
                },
                SgFnPin {
                    name: "layer".into(),
                    ty: "i32".into(),
                    default: "2".into(),
                },
            ],
            rets: vec![SgFnPin {
                name: "col".into(),
                ty: "vec4f".into(),
                default: String::new(),
            }],
        },
    ));
    let out_id = g.nodes[0].id;
    for (f, t, tp) in [(10, 13, 0), (11, 13, 1), (12, 13, 2), (13, out_id, 0)] {
        g.edges.push(SgEdge {
            from_node: f,
            from_port: 0,
            to_node: t,
            to_port: tp,
        });
    }
    let src = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/texfn.gsf", 95, fn_g)]),
        &SgCustomParams::default(),
    )
    .unwrap();
    assert!(
        src.contains(
            "fn sg_fn_texfn(uv: vec2f, tex: texture_2d_array<f32>, smp: sampler, layer: i32) -> vec4f {"
        ),
        "сигнатура с текстурным пином: {src}"
    );
    assert!(
        src.contains("material_data_tex, sg"),
        "argv текстуры — идентификатор биндинга: {src}"
    );
    assert!(
        src.contains("textureSampleLevel(tex,"),
        "тело сэмплит параметр (рерут без let): {src}"
    );
    validate_wgsl(&src).unwrap();
}

/// Непоключённый текстурный аргумент вызова — честная ошибка (у хэндла
/// нет дефолта-значения).
#[test]
fn sg19_fn_texture_arg_unconnected_rejected() {
    let mut fn_g = fn_shell("texfn");
    fn_g.nodes = vec![
        SgNode::new(
            1,
            [40.0, 40.0],
            SgNodeKind::FunctionInput {
                name: "tex".into(),
                ty: "texture_2d_array<f32>".into(),
                default: String::new(),
            },
        ),
        SgNode::new(
            2,
            [300.0, 40.0],
            SgNodeKind::FunctionOutput {
                outputs: vec![SgFnPin {
                    name: "col".into(),
                    ty: "vec4f".into(),
                    default: String::new(),
                }],
            },
        ),
    ];
    // Аргумент tex в теле не используется (вывод — константа): проверяем
    // именно вызов с непоключённым текст-аргументом.
    fn_g.nodes.push(SgNode::new(
        3,
        [40.0, 160.0],
        SgNodeKind::ConstantColor {
            value: [0.5, 0.5, 0.5],
        },
    ));
    fn_g.edges.push(SgEdge {
        from_node: 3,
        from_port: 0,
        to_node: 2,
        to_port: 0,
    });
    let mut g = ShaderGraph::new_surface("потребитель");
    g.nodes.push(SgNode::new(
        11,
        [240.0, 240.0],
        SgNodeKind::FunctionCall {
            name: "texfn".into(),
            uid: 96,
            path: "shader_graphs/functions/texfn.gsf".into(),
            args: vec![SgFnPin {
                name: "tex".into(),
                ty: "texture_2d_array<f32>".into(),
                default: String::new(),
            }],
            rets: vec![SgFnPin {
                name: "col".into(),
                ty: "vec4f".into(),
                default: String::new(),
            }],
        },
    ));
    let out_id = g.nodes[0].id;
    g.edges.push(SgEdge {
        from_node: 11,
        from_port: 0,
        to_node: out_id,
        to_port: 0,
    });
    let err = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/texfn.gsf", 96, fn_g)]),
        &SgCustomParams::default(),
    )
    .unwrap_err();
    assert!(err.to_string().contains("обязан быть подключён"), "{err}");
}

/// Текстурный пин в value-порт — строгий TypeMismatch (хэндл не
/// сплатится и не коэрсится).
#[test]
fn sg19_fn_texture_into_value_port_rejected() {
    let mut fn_g = fn_shell("badtex");
    fn_g.nodes = vec![
        SgNode::new(
            1,
            [40.0, 40.0],
            SgNodeKind::FunctionInput {
                name: "t".into(),
                ty: "texture_2d_array<f32>".into(),
                default: String::new(),
            },
        ),
        SgNode::new(
            2,
            [300.0, 40.0],
            SgNodeKind::FunctionOutput {
                outputs: vec![SgFnPin {
                    name: "col".into(),
                    ty: "vec4f".into(),
                    default: String::new(),
                }],
            },
        ),
    ];
    fn_g.edges.push(SgEdge {
        from_node: 1,
        from_port: 0,
        to_node: 2,
        to_port: 0,
    });
    let mut g = ShaderGraph::new_surface("потребитель");
    g.nodes.push(SgNode::new(
        11,
        [240.0, 240.0],
        SgNodeKind::FunctionCall {
            name: "badtex".into(),
            uid: 97,
            path: "shader_graphs/functions/badtex.gsf".into(),
            args: vec![SgFnPin {
                name: "t".into(),
                ty: "texture_2d_array<f32>".into(),
                default: String::new(),
            }],
            rets: vec![SgFnPin {
                name: "col".into(),
                ty: "vec4f".into(),
                default: String::new(),
            }],
        },
    ));
    let out_id = g.nodes[0].id;
    g.edges.push(SgEdge {
        from_node: 11,
        from_port: 0,
        to_node: out_id,
        to_port: 0,
    });
    let err = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/badtex.gsf", 97, fn_g)]),
        &SgCustomParams::default(),
    )
    .unwrap_err();
    assert!(matches!(err, SgError::TypeMismatch { .. }), "{err}");
}

#[test]
fn sg19_structure_key_tracks_fn_body() {
    let g = caller_graph();
    let a = triplanar_like_fn(2.0);
    let b = triplanar_like_fn(3.0);
    let src = fn_map(vec![("shader_graphs/functions/tint.gsf", 77, a)]);
    let other = fn_map(vec![("shader_graphs/functions/tint.gsf", 77, b)]);
    let missing = FnMap(HashMap::new());
    let k1 = g.structure_key_with(&BTreeMap::new(), &src);
    let k2 = g.structure_key_with(&BTreeMap::new(), &other);
    let k3 = g.structure_key_with(&BTreeMap::new(), &missing);
    // Тело функции структурно: смена scale (константа вне страницы у
    // .gsf без слота — структурна) меняет ключ; отсутствие функции — тоже.
    assert_ne!(k1, k2, "тело функции — часть ключа");
    assert_ne!(k1, k3, "отсутствие функции — другой ключ");
    let a2 = triplanar_like_fn(2.0);
    let same = fn_map(vec![("shader_graphs/functions/tint.gsf", 77, a2)]);
    assert_eq!(k1, g.structure_key_with(&BTreeMap::new(), &same));
}

/// Кросс-класс SG19: вызов .gsf легален в glass (запрет снят — раньше
/// тест отрицал; теперь тело fn и точка вызова эмитятся в стекольный
/// шаблон, модуль валиден).
#[test]
fn sg19_function_call_in_glass_codegen_validates() {
    let mut g = ShaderGraph::new_surface("стекло");
    g.kind = SgKind::Glass;
    g.nodes[0].kind = SgNodeKind::GlassOutput;
    g.nodes.push(SgNode::new(
        9,
        [40.0, 100.0],
        SgNodeKind::ConstantColor {
            value: [0.4, 0.5, 0.6],
        },
    ));
    g.nodes.push(SgNode::new(
        10,
        [40.0, 240.0],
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
    g.edges.push(e(9, 0, 10, 0));
    g.edges.push(e(10, 0, g.nodes[0].id, 0));
    let src = fragment_source_with(
        GLASS_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![(
            "shader_graphs/functions/tint.gsf",
            77,
            triplanar_like_fn(2.0),
        )]),
        &SgCustomParams::default(),
    )
    .unwrap();
    assert!(
        src.contains("fn sg_fn_tint(c: vec3f) -> vec3f {"),
        "тело fn в стекольном шаблоне: {src}"
    );
    assert!(src.contains("sg_fn_tint("), "точка вызова: {src}");
    validate_wgsl(&src).unwrap();
}

/// Кросс-класс SG19: вызов .gsf из post и sky — тело fn и вызов эмитятся
/// в шаблон, модуль валиден (sg_params биндят оба класса — b4 bgl_sg_post).
#[test]
fn sg19_function_call_in_post_and_sky_codegen_validates() {
    for (kind, tpl, out_kind) in [
        (SgKind::Post, POST_WGSL, SgNodeKind::PostOutput),
        (SgKind::Sky, SKY_WGSL, SgNodeKind::SkyOutput),
    ] {
        let mut g = ShaderGraph::new_surface("потребитель");
        g.kind = kind;
        g.nodes[0].kind = out_kind;
        g.nodes.push(SgNode::new(
            9,
            [40.0, 100.0],
            SgNodeKind::ConstantColor {
                value: [0.4, 0.5, 0.6],
            },
        ));
        g.nodes.push(SgNode::new(
            10,
            [40.0, 240.0],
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
        g.edges.push(e(9, 0, 10, 0));
        g.edges.push(e(10, 0, g.nodes[0].id, 0));
        let src = fragment_source_with(
            tpl,
            &g,
            &BTreeMap::new(),
            &fn_map(vec![(
                "shader_graphs/functions/tint.gsf",
                77,
                triplanar_like_fn(2.0),
            )]),
            &SgCustomParams::default(),
        )
        .unwrap();
        assert!(
            src.contains("fn sg_fn_tint(c: vec3f) -> vec3f {"),
            "тело fn в шаблоне {kind:?}"
        );
        assert!(src.contains("sg_fn_tint("), "точка вызова ({kind:?})");
        validate_wgsl(&src).unwrap();
    }
}

/// Кросс-класс SG19: вызов из compute — аргумент PixelCoord, скалярный
/// выход сплатится в vec4 ComputeOutput; модуль валиден.
#[test]
fn sg19_function_call_in_compute_codegen_validates() {
    // .gsf: gain(x) = x·2 — чистая математика, любому классу годится.
    let mut f = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "gain".into(),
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
            name: "x".into(),
            ty: "f32".into(),
            default: "0.0".into(),
        },
    ));
    f.nodes.push(SgNode::new(
        2,
        [240.0, 40.0],
        SgNodeKind::ConstantScalar { value: 2.0 },
    ));
    f.nodes
        .push(SgNode::new(3, [440.0, 40.0], SgNodeKind::Multiply));
    f.nodes.push(SgNode::new(
        4,
        [640.0, 40.0],
        SgNodeKind::FunctionOutput {
            outputs: vec![SgFnPin {
                name: "y".into(),
                ty: "f32".into(),
                default: String::new(),
            }],
        },
    ));
    f.edges.push(e(1, 0, 3, 0));
    f.edges.push(e(2, 0, 3, 1));
    f.edges.push(e(3, 0, 4, 0));

    let mut g = ShaderGraph::new_surface("compute-потребитель");
    g.kind = SgKind::Compute;
    g.nodes[0].kind = SgNodeKind::ComputeOutput;
    g.nodes
        .push(SgNode::new(9, [40.0, 100.0], SgNodeKind::PixelCoord));
    g.nodes
        .push(SgNode::new(10, [40.0, 240.0], SgNodeKind::SplitVec2));
    g.nodes.push(SgNode::new(
        11,
        [240.0, 240.0],
        SgNodeKind::FunctionCall {
            name: "gain".into(),
            uid: 78,
            path: "shader_graphs/functions/gain.gsf".into(),
            args: vec![SgFnPin {
                name: "x".into(),
                ty: "f32".into(),
                default: "0.0".into(),
            }],
            rets: vec![SgFnPin {
                name: "y".into(),
                ty: "f32".into(),
                default: String::new(),
            }],
        },
    ));
    g.edges.push(e(9, 0, 10, 0));
    g.edges.push(e(10, 0, 11, 0));
    g.edges.push(e(11, 0, g.nodes[0].id, 0));
    let src = fragment_source_with(
        COMPUTE_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/gain.gsf", 78, f)]),
        &SgCustomParams::default(),
    )
    .unwrap();
    assert!(
        src.contains("fn sg_fn_gain(x: f32) -> f32 {"),
        "тело fn в compute-шаблоне: {src}"
    );
    assert!(src.contains("sg_fn_gain("), "точка вызова: {src}");
    assert!(src.contains("vec4f(sg11_0)"), "скаляр → vec4: {src}");
    validate_wgsl(&src).unwrap();
}

/// Кросс-класс SG19: compute-нода (ChainLoad) в теле .gsf легальна для
/// compute-потребителя — textureLoad внутри fn, модуль валиден.
#[test]
fn sg19_fn_body_compute_node_for_compute_host() {
    let mut f = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "tap".into(),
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
            name: "pix".into(),
            ty: "vec2f".into(),
            default: "vec2f(0.0)".into(),
        },
    ));
    f.nodes
        .push(SgNode::new(2, [240.0, 40.0], SgNodeKind::ChainLoad));
    f.nodes.push(SgNode::new(
        3,
        [440.0, 40.0],
        SgNodeKind::FunctionOutput {
            outputs: vec![SgFnPin {
                name: "c".into(),
                ty: "vec4f".into(),
                default: String::new(),
            }],
        },
    ));
    f.edges.push(e(1, 0, 2, 0));
    f.edges.push(e(2, 0, 3, 0));

    let mut g = ShaderGraph::new_surface("compute-потребитель");
    g.kind = SgKind::Compute;
    g.nodes[0].kind = SgNodeKind::ComputeOutput;
    g.nodes
        .push(SgNode::new(9, [40.0, 100.0], SgNodeKind::PixelCoord));
    g.nodes.push(SgNode::new(
        10,
        [240.0, 100.0],
        SgNodeKind::FunctionCall {
            name: "tap".into(),
            uid: 79,
            path: "shader_graphs/functions/tap.gsf".into(),
            args: vec![SgFnPin {
                name: "pix".into(),
                ty: "vec2f".into(),
                default: "vec2f(0.0)".into(),
            }],
            rets: vec![SgFnPin {
                name: "c".into(),
                ty: "vec4f".into(),
                default: String::new(),
            }],
        },
    ));
    g.edges.push(e(9, 0, 10, 0));
    g.edges.push(e(10, 0, g.nodes[0].id, 0));
    let src = fragment_source_with(
        COMPUTE_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/tap.gsf", 79, f)]),
        &SgCustomParams::default(),
    )
    .unwrap();
    assert!(
        src.contains("fn sg_fn_tap(pix: vec2f) -> vec4f {"),
        "сигнатура fn: {src}"
    );
    assert!(
        src.contains("textureLoad(chain_in, vec2i("),
        "ChainLoad внутри тела fn: {src}"
    );
    validate_wgsl(&src).unwrap();
}

/// Кросс-класс SG19: ноды тела .gsf валидируются по классу ПОТРЕБИТЕЛЯ.
/// FrameSize (TextureDimensions): post-потребитель — scene_color (биндит
/// пост-шаблон), compute-потребитель — g_depth (SG15b).
#[test]
fn sg19_fn_body_screensize_follows_host_class() {
    let mut f = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "frame_size".into(),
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
    f.nodes
        .push(SgNode::new(1, [40.0, 40.0], SgNodeKind::TextureDimensions));
    f.nodes.push(SgNode::new(
        2,
        [240.0, 40.0],
        SgNodeKind::FunctionOutput {
            outputs: vec![SgFnPin {
                name: "size".into(),
                ty: "vec2f".into(),
                default: String::new(),
            }],
        },
    ));
    f.edges.push(e(1, 0, 2, 0));
    let fns = || {
        fn_map(vec![(
            "shader_graphs/functions/frame_size.gsf",
            80,
            f.clone(),
        )])
    };

    // Post-потребитель: размер — со scene_color.
    let mut post = ShaderGraph::new_surface("пост");
    post.kind = SgKind::Post;
    post.nodes[0].kind = SgNodeKind::PostOutput;
    post.nodes.push(SgNode::new(
        10,
        [40.0, 240.0],
        SgNodeKind::FunctionCall {
            name: "frame_size".into(),
            uid: 80,
            path: "shader_graphs/functions/frame_size.gsf".into(),
            args: Vec::new(),
            rets: vec![SgFnPin {
                name: "size".into(),
                ty: "vec2f".into(),
                default: String::new(),
            }],
        },
    ));
    post.edges.push(e(10, 0, post.nodes[0].id, 0));
    let src = fragment_source_with(
        POST_WGSL,
        &post,
        &BTreeMap::new(),
        &fns(),
        &SgCustomParams::default(),
    )
    .unwrap();
    assert!(
        src.contains("vec2f(textureDimensions(scene_color))"),
        "post-хост читает размер со scene_color: {src}"
    );
    validate_wgsl(&src).unwrap();

    // Compute-потребитель: размер — с g_depth (compute-флаг хоста).
    let mut comp = ShaderGraph::new_surface("compute");
    comp.kind = SgKind::Compute;
    comp.nodes[0].kind = SgNodeKind::ComputeOutput;
    comp.nodes.push(SgNode::new(
        10,
        [40.0, 240.0],
        SgNodeKind::FunctionCall {
            name: "frame_size".into(),
            uid: 80,
            path: "shader_graphs/functions/frame_size.gsf".into(),
            args: Vec::new(),
            rets: vec![SgFnPin {
                name: "size".into(),
                ty: "vec2f".into(),
                default: String::new(),
            }],
        },
    ));
    comp.edges.push(e(10, 0, comp.nodes[0].id, 0));
    let src = fragment_source_with(
        COMPUTE_WGSL,
        &comp,
        &BTreeMap::new(),
        &fns(),
        &SgCustomParams::default(),
    )
    .unwrap();
    assert!(
        src.contains("vec2f(textureDimensions(g_depth))"),
        "compute-хост читает размер с g_depth: {src}"
    );
    validate_wgsl(&src).unwrap();
}

/// Кросс-класс SG19 (негатив): фрагментная нода (SceneColor) в .gsf,
/// вызванной из compute, — честный NodeKindForbidden по классу хоста,
/// а не мусор для naga про отсутствующий биндинг.
#[test]
fn sg19_fn_body_fragment_node_rejected_for_compute_host() {
    let mut f = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "frame".into(),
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
            name: "uv".into(),
            ty: "vec2f".into(),
            default: "vec2f(0.0)".into(),
        },
    ));
    f.nodes
        .push(SgNode::new(2, [240.0, 40.0], SgNodeKind::SceneColor));
    f.nodes.push(SgNode::new(
        3,
        [440.0, 40.0],
        SgNodeKind::FunctionOutput {
            outputs: vec![SgFnPin {
                name: "c".into(),
                ty: "vec3f".into(),
                default: String::new(),
            }],
        },
    ));
    f.edges.push(e(1, 0, 2, 0));
    f.edges.push(e(2, 0, 3, 0));

    let mut g = ShaderGraph::new_surface("compute-потребитель");
    g.kind = SgKind::Compute;
    g.nodes[0].kind = SgNodeKind::ComputeOutput;
    g.nodes
        .push(SgNode::new(9, [40.0, 100.0], SgNodeKind::PixelCoord));
    g.nodes.push(SgNode::new(
        10,
        [240.0, 100.0],
        SgNodeKind::FunctionCall {
            name: "frame".into(),
            uid: 81,
            path: "shader_graphs/functions/frame.gsf".into(),
            args: vec![SgFnPin {
                name: "uv".into(),
                ty: "vec2f".into(),
                default: "vec2f(0.0)".into(),
            }],
            rets: vec![SgFnPin {
                name: "c".into(),
                ty: "vec3f".into(),
                default: String::new(),
            }],
        },
    ));
    g.edges.push(e(9, 0, 10, 0));
    g.edges.push(e(10, 0, g.nodes[0].id, 0));
    let err = fragment_source_with(
        COMPUTE_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/frame.gsf", 81, f)]),
        &SgCustomParams::default(),
    )
    .unwrap_err();
    assert!(
        matches!(
            &err,
            SgError::NodeKindForbidden { reason, .. }
                if reason.contains("нода недоступна в compute-графе")
        ),
        "{err}"
    );
}

/// Кросс-класс SG19 (негатив): compute-нода (ChainLoad) в .gsf, вызванной
/// из surface — NodeKindForbidden (compute_only по классу хоста).
#[test]
fn sg19_fn_body_compute_node_rejected_for_surface_host() {
    let mut f = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "tap".into(),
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
            name: "pix".into(),
            ty: "vec2f".into(),
            default: "vec2f(0.0)".into(),
        },
    ));
    f.nodes
        .push(SgNode::new(2, [240.0, 40.0], SgNodeKind::ChainLoad));
    f.nodes.push(SgNode::new(
        3,
        [440.0, 40.0],
        SgNodeKind::FunctionOutput {
            outputs: vec![SgFnPin {
                name: "c".into(),
                ty: "vec4f".into(),
                default: String::new(),
            }],
        },
    ));
    f.edges.push(e(1, 0, 2, 0));
    f.edges.push(e(2, 0, 3, 0));

    let mut g = ShaderGraph::new_surface("потребитель");
    g.nodes.push(SgNode::new(9, [40.0, 100.0], SgNodeKind::Uv));
    g.nodes.push(SgNode::new(
        10,
        [240.0, 100.0],
        SgNodeKind::FunctionCall {
            name: "tap".into(),
            uid: 79,
            path: "shader_graphs/functions/tap.gsf".into(),
            args: vec![SgFnPin {
                name: "pix".into(),
                ty: "vec2f".into(),
                default: "vec2f(0.0)".into(),
            }],
            rets: vec![SgFnPin {
                name: "c".into(),
                ty: "vec4f".into(),
                default: String::new(),
            }],
        },
    ));
    // Выход surface не принимает vec4 — но ошибка класса вылетит раньше
    // эмиссии, на валидации тела fn.
    let out_id = g.nodes[0].id;
    g.edges.push(e(9, 0, 10, 0));
    g.edges.push(e(10, 0, out_id, 0));
    let err = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/tap.gsf", 79, f)]),
        &SgCustomParams::default(),
    )
    .unwrap_err();
    assert!(
        matches!(
            &err,
            SgError::NodeKindForbidden { reason, .. }
                if reason.contains("нода доступна только в compute-графе")
        ),
        "{err}"
    );
}

/// SG19 (негатив): функциональные пины (FunctionInput/FunctionOutput) вне
/// .gsf — NodeKindForbidden (живут только в графах-функциях).
#[test]
fn sg19_function_pins_outside_gsf_rejected() {
    let mut g = ShaderGraph::new_surface("пины снаружи");
    g.nodes.push(SgNode::new(
        10,
        [40.0, 100.0],
        SgNodeKind::FunctionInput {
            name: "c".into(),
            ty: "vec3f".into(),
            default: "vec3f(1.0)".into(),
        },
    ));
    g.edges.push(e(10, 0, g.nodes[0].id, 0));
    let err = fragment_source(MESH_WGSL, Some(&g)).unwrap_err();
    assert!(
        matches!(
            &err,
            SgError::NodeKindForbidden { node: 10, .. }
                if err.to_string().contains("только в графах-функциях")
        ),
        "{err}"
    );
}

/// SG19+SG12: вложенные циклы через .gsf (обходной путь запрета
/// loop-in-loop в одном графе): ВНЕШНИЙ Loop во фрагменте зовёт
/// функцию, чьё тело содержит ВНУТРЕННИЙ Loop. Оба for — в валидном
/// WGSL (в разных функциях, коллизий имён нет).
#[test]
fn sg19_nested_loops_via_function_surface() {
    // .gsf: sum_to(n) = Σ inner_index — внутренний цикл (count = аргумент).
    let mut f = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "sum_to".into(),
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
    f.nodes.push(SgNode::new(
        4,
        [440.0, 40.0],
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
    f.edges.push(e(2, 1, 2, 2)); // body = inner index (self-ребро)
    f.edges.push(e(2, 0, 4, 0)); // out → возврат

    // Surface: ВНЕШНИЙ цикл — 4 прохода, тело = sum_to(f32(outer_index)).
    // Id нод 11+ — у new_surface выход занимает id 1.
    let mut g = ShaderGraph::new_surface("вложенность");
    g.nodes.push(SgNode::new(
        11,
        [40.0, 100.0],
        SgNodeKind::ConstantScalar { value: 4.0 },
    ));
    g.nodes.push(SgNode::new(
        12,
        [240.0, 100.0],
        SgNodeKind::RepeatCore {
            fold: SgFold::Add,
            accs: 1,
            breakable: false,
        },
    ));
    g.nodes.push(SgNode::new(
        13,
        [40.0, 260.0],
        SgNodeKind::ConstantScalar { value: 0.0 },
    ));
    g.nodes.push(SgNode::new(
        14,
        [440.0, 100.0],
        SgNodeKind::FunctionCall {
            name: "sum_to".into(),
            uid: 90,
            path: "shader_graphs/functions/sum_to.gsf".into(),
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
    g.edges.push(e(11, 0, 12, 0)); // count = 4
    g.edges.push(e(13, 0, 12, 1)); // init = 0
    g.edges.push(e(12, 1, 14, 0)); // outer index → аргумент n
    g.edges.push(e(14, 0, 12, 2)); // вызов → body
    g.edges.push(e(12, 0, out_id, 3)); // сумма → emissive

    let src = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/sum_to.gsf", 90, f)]),
        &SgCustomParams::default(),
    )
    .unwrap();
    // Два for с ОДНИМ именем счётчика (sg2_i) — но в РАЗНЫХ функциях:
    // внешний (sg12_i) во фрагменте, внутренний (sg2_i) в sg_fn_sum_to.
    assert!(
        src.contains(&format!(
            "for (var sg12_i = 0u; sg12_i < u32(max(sg_params.data[{c0}].x, 0.0)); sg12_i++) {{",
            c0 = SG_CONST_BASE
        )),
        "внешний for по константе: {src}"
    );
    assert!(
        src.contains("fn sg_fn_sum_to(n: f32) -> f32 {"),
        "тело fn: {src}"
    );
    assert!(
        src.contains("for (var sg2_i = 0u; sg2_i < u32(max(sg1_0, 0.0)); sg2_i++) {"),
        "внутренний for по аргументу n (let sg1_0 = n): {src}"
    );
    assert!(
        src.contains("sg_fn_sum_to(f32(sg12_i))"),
        "аргумент — индекс внешнего цикла: {src}"
    );
    // Порядок: fn целиком до fs_gbuffer (тела вставляются после импортов).
    let fn_pos = src.find("fn sg_fn_sum_to").unwrap();
    let call_pos = src.find("sg_fn_sum_to(f32(sg12_i))").unwrap();
    assert!(fn_pos < call_pos, "fn объявлена раньше вызова: {src}");
    validate_wgsl(&src).unwrap();
}

/// Вложенные циклы через .gsf — пост-вариант: чистая математика fn
/// работает в любом классе, внешний цикл эмитится в пост-шаблон.
#[test]
fn sg19_nested_loops_via_function_post() {
    let mut f = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "sum_to".into(),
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
    f.nodes.push(SgNode::new(
        4,
        [440.0, 40.0],
        SgNodeKind::FunctionOutput {
            outputs: vec![SgFnPin {
                name: "s".into(),
                ty: "f32".into(),
                default: String::new(),
            }],
        },
    ));
    f.edges.push(e(1, 0, 2, 0));
    f.edges.push(e(3, 0, 2, 1));
    f.edges.push(e(2, 1, 2, 2));
    f.edges.push(e(2, 0, 4, 0));

    let mut g = ShaderGraph::new_surface("пост-вложенность");
    g.kind = SgKind::Post;
    g.nodes[0].kind = SgNodeKind::PostOutput;
    g.nodes.push(SgNode::new(
        11,
        [40.0, 100.0],
        SgNodeKind::ConstantScalar { value: 4.0 },
    ));
    g.nodes.push(SgNode::new(
        12,
        [240.0, 100.0],
        SgNodeKind::RepeatCore {
            fold: SgFold::Add,
            accs: 1,
            breakable: false,
        },
    ));
    g.nodes.push(SgNode::new(
        13,
        [40.0, 260.0],
        SgNodeKind::ConstantScalar { value: 0.0 },
    ));
    g.nodes.push(SgNode::new(
        14,
        [440.0, 100.0],
        SgNodeKind::FunctionCall {
            name: "sum_to".into(),
            uid: 90,
            path: "shader_graphs/functions/sum_to.gsf".into(),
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
    g.edges.push(e(13, 0, 12, 1));
    g.edges.push(e(12, 1, 14, 0));
    g.edges.push(e(14, 0, 12, 2));
    g.edges.push(e(12, 0, out_id, 0));
    let src = fragment_source_with(
        POST_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/sum_to.gsf", 90, f)]),
        &SgCustomParams::default(),
    )
    .unwrap();
    assert!(
        src.contains(&format!(
            "for (var sg12_i = 0u; sg12_i < u32(max(sg_params.data[{c0}].x, 0.0)); sg12_i++) {{",
            c0 = SG_CONST_BASE
        )),
        "внешний for: {src}"
    );
    assert!(
        src.contains("fn sg_fn_sum_to(n: f32) -> f32 {"),
        "тело fn: {src}"
    );
    validate_wgsl(&src).unwrap();
}

/// Вложенные циклы через .gsf — compute-вариант: внешний цикл из
/// compute-нод не нужен, чистая математика fn; выход — сплат в vec4.
#[test]
fn sg19_nested_loops_via_function_compute() {
    let mut f = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "sum_to".into(),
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
    f.nodes.push(SgNode::new(
        4,
        [440.0, 40.0],
        SgNodeKind::FunctionOutput {
            outputs: vec![SgFnPin {
                name: "s".into(),
                ty: "f32".into(),
                default: String::new(),
            }],
        },
    ));
    f.edges.push(e(1, 0, 2, 0));
    f.edges.push(e(3, 0, 2, 1));
    f.edges.push(e(2, 1, 2, 2));
    f.edges.push(e(2, 0, 4, 0));

    let mut g = ShaderGraph::new_surface("compute-вложенность");
    g.kind = SgKind::Compute;
    g.nodes[0].kind = SgNodeKind::ComputeOutput;
    g.nodes.push(SgNode::new(
        11,
        [40.0, 100.0],
        SgNodeKind::ConstantScalar { value: 4.0 },
    ));
    g.nodes.push(SgNode::new(
        12,
        [240.0, 100.0],
        SgNodeKind::RepeatCore {
            fold: SgFold::Add,
            accs: 1,
            breakable: false,
        },
    ));
    g.nodes.push(SgNode::new(
        13,
        [40.0, 260.0],
        SgNodeKind::ConstantScalar { value: 0.0 },
    ));
    g.nodes.push(SgNode::new(
        14,
        [440.0, 100.0],
        SgNodeKind::FunctionCall {
            name: "sum_to".into(),
            uid: 90,
            path: "shader_graphs/functions/sum_to.gsf".into(),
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
    g.edges.push(e(13, 0, 12, 1));
    g.edges.push(e(12, 1, 14, 0));
    g.edges.push(e(14, 0, 12, 2));
    g.edges.push(e(12, 0, out_id, 0)); // scalar → vec4 (сплат)
    let src = fragment_source_with(
        COMPUTE_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/sum_to.gsf", 90, f)]),
        &SgCustomParams::default(),
    )
    .unwrap();
    assert!(
        src.contains(&format!(
            "for (var sg12_i = 0u; sg12_i < u32(max(sg_params.data[{c0}].x, 0.0)); sg12_i++) {{",
            c0 = SG_CONST_BASE
        )),
        "внешний for: {src}"
    );
    assert!(
        src.contains("fn sg_fn_sum_to(n: f32) -> f32 {"),
        "тело fn: {src}"
    );
    assert!(
        src.contains("let sg_color = vec4f(sg12_0);"),
        "сплат: {src}"
    );
    validate_wgsl(&src).unwrap();
}

/// Цепочка .gsf→.gsf с циклами: потребитель → fn A (с циклом) → fn B
/// (с циклом). Три for, две fn, модуль валиден — глубина вложенности
/// через функции не ограничена (прямая вложенность в одном графе
/// запрещена, см. loop-nested).
#[test]
fn sg19_fn_chain_with_loops() {
    // B: sum_to(n) — внутренний сумматор.
    let mut b = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "sum_to".into(),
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
    b.nodes.push(SgNode::new(
        1,
        [40.0, 40.0],
        SgNodeKind::FunctionInput {
            name: "n".into(),
            ty: "f32".into(),
            default: "0.0".into(),
        },
    ));
    b.nodes.push(SgNode::new(
        2,
        [240.0, 40.0],
        SgNodeKind::RepeatCore {
            fold: SgFold::Add,
            accs: 1,
            breakable: false,
        },
    ));
    b.nodes.push(SgNode::new(
        3,
        [240.0, 200.0],
        SgNodeKind::ConstantScalar { value: 0.0 },
    ));
    b.nodes.push(SgNode::new(
        4,
        [440.0, 40.0],
        SgNodeKind::FunctionOutput {
            outputs: vec![SgFnPin {
                name: "s".into(),
                ty: "f32".into(),
                default: String::new(),
            }],
        },
    ));
    b.edges.push(e(1, 0, 2, 0));
    b.edges.push(e(3, 0, 2, 1));
    b.edges.push(e(2, 1, 2, 2));
    b.edges.push(e(2, 0, 4, 0));

    // A: double_sum(n) = sum_to(n) · 2 — тело содержит и цикл (свой),
    // и вызов B (где тоже цикл).
    let mut a = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "double_sum".into(),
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
    a.nodes.push(SgNode::new(
        1,
        [40.0, 40.0],
        SgNodeKind::FunctionInput {
            name: "n".into(),
            ty: "f32".into(),
            default: "0.0".into(),
        },
    ));
    a.nodes.push(SgNode::new(
        2,
        [240.0, 40.0],
        SgNodeKind::RepeatCore {
            fold: SgFold::Add,
            accs: 1,
            breakable: false,
        },
    ));
    a.nodes.push(SgNode::new(
        3,
        [240.0, 200.0],
        SgNodeKind::ConstantScalar { value: 0.0 },
    ));
    a.nodes.push(SgNode::new(
        5,
        [440.0, 100.0],
        SgNodeKind::FunctionCall {
            name: "sum_to".into(),
            uid: 90,
            path: "shader_graphs/functions/sum_to.gsf".into(),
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
    a.nodes.push(SgNode::new(
        6,
        [440.0, 240.0],
        SgNodeKind::ConstantScalar { value: 2.0 },
    ));
    a.nodes
        .push(SgNode::new(7, [640.0, 100.0], SgNodeKind::Multiply));
    a.nodes.push(SgNode::new(
        8,
        [840.0, 40.0],
        SgNodeKind::FunctionOutput {
            outputs: vec![SgFnPin {
                name: "s".into(),
                ty: "f32".into(),
                default: String::new(),
            }],
        },
    ));
    a.edges.push(e(1, 0, 2, 0)); // count = n
    a.edges.push(e(3, 0, 2, 1)); // init = 0
    a.edges.push(e(2, 1, 5, 0)); // index → sum_to
    a.edges.push(e(5, 0, 2, 2)); // вызов → body
    a.edges.push(e(2, 0, 7, 0)); // out цикла → ×2
    a.edges.push(e(6, 0, 7, 1));
    a.edges.push(e(7, 0, 8, 0)); // → возврат

    // Потребитель: пост-цикл по double_sum. Id 11+ — выход new_surface
    // занимает id 1.
    let mut g = ShaderGraph::new_surface("цепочка");
    g.kind = SgKind::Post;
    g.nodes[0].kind = SgNodeKind::PostOutput;
    g.nodes.push(SgNode::new(
        11,
        [40.0, 100.0],
        SgNodeKind::ConstantScalar { value: 3.0 },
    ));
    g.nodes.push(SgNode::new(
        12,
        [240.0, 100.0],
        SgNodeKind::RepeatCore {
            fold: SgFold::Add,
            accs: 1,
            breakable: false,
        },
    ));
    g.nodes.push(SgNode::new(
        13,
        [40.0, 260.0],
        SgNodeKind::ConstantScalar { value: 0.0 },
    ));
    g.nodes.push(SgNode::new(
        14,
        [440.0, 100.0],
        SgNodeKind::FunctionCall {
            name: "double_sum".into(),
            uid: 91,
            path: "shader_graphs/functions/double_sum.gsf".into(),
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
    g.edges.push(e(13, 0, 12, 1));
    g.edges.push(e(12, 1, 14, 0));
    g.edges.push(e(14, 0, 12, 2));
    g.edges.push(e(12, 0, out_id, 0));
    let src = fragment_source_with(
        POST_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![
            ("shader_graphs/functions/sum_to.gsf", 90, b),
            ("shader_graphs/functions/double_sum.gsf", 91, a),
        ]),
        &SgCustomParams::default(),
    )
    .unwrap();
    // Три for: потребитель (sg12_i) + цикл в double_sum (sg2_i) + цикл
    // в sum_to (sg2_i — имя счётчика в другой fn, коллизии нет).
    assert_eq!(src.matches("for (var sg").count(), 3, "три for: {src}");
    assert!(
        src.contains("fn sg_fn_sum_to(n: f32) -> f32 {"),
        "fn B: {src}"
    );
    assert!(
        src.contains("fn sg_fn_double_sum(n: f32) -> f32 {"),
        "fn A: {src}"
    );
    // Тела обеих fn — до точки вызова.
    let pos_a = src.find("fn sg_fn_double_sum").unwrap();
    let pos_b = src.find("fn sg_fn_sum_to").unwrap();
    let pos_call = src.find("sg_fn_double_sum(f32(sg12_i))").unwrap();
    assert!(
        pos_a < pos_call && pos_b < pos_call,
        "fn раньше вызова: {src}"
    );
    validate_wgsl(&src).unwrap();
}

/// Негатив: prev-утечка внутри СОБСТВЕННОГО цикла .gsf (prev прочитан
/// возвратом fn, а не телом цикла) — LoopPrevLeak ловится на графе fn и
/// доходит до потребителя как SgError.
#[test]
fn sg19_fn_body_loop_prev_leak_rejected() {
    let mut f = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "bad".into(),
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
    f.nodes.push(SgNode::new(
        4,
        [440.0, 40.0],
        SgNodeKind::FunctionOutput {
            outputs: vec![SgFnPin {
                name: "s".into(),
                ty: "f32".into(),
                default: String::new(),
            }],
        },
    ));
    f.edges.push(e(1, 0, 2, 0));
    f.edges.push(e(3, 0, 2, 1));
    f.edges.push(e(2, 1, 2, 2)); // body = index
    f.edges.push(e(2, 2, 4, 0)); // УТЕЧКА: prev (порт 2) → возврат fn

    let mut g = ShaderGraph::new_surface("потребитель");
    g.nodes.push(SgNode::new(
        10,
        [40.0, 100.0],
        SgNodeKind::ConstantScalar { value: 4.0 },
    ));
    g.nodes.push(SgNode::new(
        11,
        [240.0, 100.0],
        SgNodeKind::FunctionCall {
            name: "bad".into(),
            uid: 92,
            path: "shader_graphs/functions/bad.gsf".into(),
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
    g.edges.push(e(10, 0, 11, 0));
    g.edges.push(e(11, 0, out_id, 0));
    let err = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/bad.gsf", 92, f)]),
        &SgCustomParams::default(),
    )
    .unwrap_err();
    assert!(
        matches!(err, SgError::LoopPrevLeak { .. }),
        "prev-утечка в теле fn: {err}"
    );
}

#[test]
fn sg19_gsg_roundtrip_preserves_function_call() {
    // Сериализация: FunctionCall и owned-пины едут через YAML без потерь.
    let g = caller_graph();
    let text = g.to_gsg_string().unwrap();
    let back = ShaderGraph::from_gsg_str(&text).unwrap();
    assert_eq!(back.nodes.len(), g.nodes.len());
    let call = back
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::FunctionCall { .. }))
        .unwrap();
    match &call.kind {
        SgNodeKind::FunctionCall {
            name,
            uid,
            path,
            args,
            rets,
        } => {
            assert_eq!(name, "tint");
            assert_eq!(*uid, 77);
            assert_eq!(path, "shader_graphs/functions/tint.gsf");
            assert_eq!(args.len(), 1);
            assert_eq!(args[0].name, "c");
            assert_eq!(args[0].ty, "vec3f");
            assert_eq!(rets[0].name, "col");
        }
        _ => unreachable!(),
    }
    // Пины вызова видны портовой таблице (owned-пины).
    assert_eq!(call.kind.inputs().len(), 1);
    assert_eq!(call.kind.inputs()[0].name, "c");
    assert_eq!(call.kind.inputs()[0].default, "vec3f(1.0)");
    assert_eq!(call.kind.outputs().len(), 1);
}

#[test]
fn sg19_multi_output_function_uses_struct() {
    // .gsf с двумя выходами: split vec3 по константной маске.
    let mut fn_g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Function,
        name: "splitter".into(),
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
        structs: Vec::new(),
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    fn_g.nodes.push(SgNode::new(
        1,
        [40.0, 40.0],
        SgNodeKind::FunctionInput {
            name: "v".into(),
            ty: "vec3f".into(),
            default: "vec3f(0.0)".into(),
        },
    ));
    fn_g.nodes
        .push(SgNode::new(2, [240.0, 40.0], SgNodeKind::SplitVec3));
    fn_g.nodes.push(SgNode::new(
        3,
        [440.0, 40.0],
        SgNodeKind::FunctionOutput {
            outputs: vec![
                SgFnPin {
                    name: "x".into(),
                    ty: "f32".into(),
                    default: String::new(),
                },
                SgFnPin {
                    name: "yz_avg".into(),
                    ty: "f32".into(),
                    default: String::new(),
                },
            ],
        },
    ));
    fn_g.edges.push(SgEdge {
        from_node: 1,
        from_port: 0,
        to_node: 2,
        to_port: 0,
    });
    fn_g.edges.push(SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 3,
        to_port: 0,
    });
    fn_g.edges.push(SgEdge {
        from_node: 2,
        from_port: 1,
        to_node: 3,
        to_port: 1,
    });
    // Потребитель: скалярный выход 1 → roughness.
    let mut g = ShaderGraph::new_surface("мульти");
    g.nodes
        .push(SgNode::new(10, [40.0, 240.0], SgNodeKind::WorldPos));
    g.nodes.push(SgNode::new(
        11,
        [240.0, 240.0],
        SgNodeKind::FunctionCall {
            name: "splitter".into(),
            uid: 78,
            path: "shader_graphs/functions/splitter.gsf".into(),
            args: vec![SgFnPin {
                name: "v".into(),
                ty: "vec3f".into(),
                default: "vec3f(0.0)".into(),
            }],
            rets: vec![
                SgFnPin {
                    name: "x".into(),
                    ty: "f32".into(),
                    default: String::new(),
                },
                SgFnPin {
                    name: "yz_avg".into(),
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
    g.edges.push(SgEdge {
        from_node: 11,
        from_port: 1,
        to_node: out_id,
        to_port: 1,
    });
    let src = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![("shader_graphs/functions/splitter.gsf", 78, fn_g)]),
        &SgCustomParams::default(),
    )
    .unwrap();
    assert!(
        src.contains("struct SgFnOut_splitter {"),
        "структура: {src}"
    );
    assert!(src.contains("x: f32,"));
    assert!(src.contains("return SgFnOut_splitter(sg2_0, sg2_1);"));
    assert!(
        src.contains("let sg11_c = sg_fn_splitter(sg10_0);"),
        "один вызов в temp"
    );
    assert!(
        src.contains("let sg11_1 = sg11_c.yz_avg;"),
        "поля по портам"
    );
    validate_wgsl(&src).unwrap();
}

// ── Кастомные параметры поверхностей (42a) ────────────────────────────

#[test]
fn sg_function_in_vertex_output_uses_shared_function_plan() {
    let mut g = caller_graph();
    g.nodes.iter_mut().find(|node| node.id == 10).unwrap().kind = SgNodeKind::VertexPosition;
    g.nodes
        .push(SgNode::new(12, [0.0; 2], SgNodeKind::VertexOutput));
    g.edges.retain(|edge| edge.to_node != 1);
    g.edges.push(SgEdge {
        from_node: 11,
        from_port: 0,
        to_node: 12,
        to_port: 0,
    });
    let src = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![(
            "shader_graphs/functions/tint.gsf",
            77,
            triplanar_like_fn(0.25),
        )]),
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&src).unwrap();
    assert_eq!(src.matches("vs_pos = vs_pos + sg11_0;").count(), 2);
}

// Authored logical texture resources must be values in the .gsf ABI. They are
// not WGSL opaque image handles or physical layer indices (including through
// reroutes, nested calls and function returns).
#[test]
fn typed_p0_logical_2d_round_trips_through_function_and_samples_descriptor() {
    let edge = |from_node, to_node, to_port| SgEdge {
        from_node,
        from_port: 0,
        to_node,
        to_port,
    };
    let pin = |name: &str| SgFnPin {
        name: name.into(),
        ty: "Texture2D".into(),
        default: String::new(),
    };
    let mut function = fn_shell("pass_resource");
    function.nodes = vec![
        SgNode::new(
            1,
            [0.; 2],
            SgNodeKind::FunctionInput {
                name: "map".into(),
                ty: "Texture2D".into(),
                default: String::new(),
            },
        ),
        SgNode::new(
            2,
            [0.; 2],
            SgNodeKind::FunctionOutput {
                outputs: vec![pin("value")],
            },
        ),
    ];
    function.edges = vec![edge(1, 2, 0)];
    let mut g = ShaderGraph::new_surface("logical texture client");
    let out_id = g.nodes[0].id;
    let path = "shader_graphs/functions/pass_resource.gsf";
    g.nodes.extend([
        SgNode::new(
            10,
            [0.; 2],
            SgNodeKind::TextureAsset2D {
                path: "textures/map.png".into(),
                role: SgTextureObj::MaterialData,
            },
        ),
        SgNode::new(
            11,
            [0.; 2],
            SgNodeKind::FunctionCall {
                name: "pass_resource".into(),
                uid: 79,
                path: path.into(),
                args: vec![pin("map")],
                rets: vec![pin("value")],
            },
        ),
        SgNode::new(12, [0.; 2], SgNodeKind::Reroute),
        SgNode::new(
            13,
            [0.; 2],
            SgNodeKind::SampleTexture {
                mip: SgMipMode::Lod,
                ty: SgTexType::Default,
                space: SgNormalSpace::Tangent,
            },
        ),
    ]);
    g.edges.extend([
        edge(10, 11, 0),
        edge(11, 12, 0),
        edge(12, 13, 3),
        edge(13, out_id, 0),
    ]);
    let source = fragment_source_with(
        MESH_WGSL,
        &g,
        &BTreeMap::new(),
        &fn_map(vec![(path, 79, function.clone())]),
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&source).unwrap();
    assert!(source.contains("sg_resource_sample_level("));
    assert!(source.contains("fn sg_fn_pass_resource(map: SgTexture2DRef) -> SgTexture2DRef"));
    assert!(source.contains("sg_resource_sample_level(sg11_0,"));

    // A second function forwards the argument through a reroute, then returns
    // the nested call result. Pin the snapshot to a generation wider than u32.
    let mut outer = function.clone();
    outer.name = "outer_ref".into();
    outer
        .nodes
        .push(g.nodes.iter().find(|n| n.id == 11).unwrap().clone());
    outer
        .nodes
        .push(SgNode::new(12, [0.; 2], SgNodeKind::Reroute));
    outer.edges = vec![edge(1, 12, 0), edge(12, 11, 0), edge(11, 2, 0)];
    let outer_path = "shader_graphs/functions/outer_ref.gsf";
    let call = g.nodes.iter_mut().find(|n| n.id == 11).unwrap();
    if let SgNodeKind::FunctionCall { uid, path, .. } = &mut call.kind {
        *uid = 80;
        *path = outer_path.into();
    }
    let functions = fn_map(vec![(path, 79, function), (outer_path, 80, outer)]);
    let missing = bake_texture_refs(&mut g, &mut |_, _| Some((7, Some(0x1234_5678_0000_0009))));
    assert!(missing.is_empty());
    let compile = |graph: &ShaderGraph| {
        fragment_source_with(
            MESH_WGSL,
            graph,
            &BTreeMap::new(),
            &functions,
            &SgCustomParams::default(),
        )
    };
    let source = compile(&g).unwrap();
    validate_wgsl(&source).unwrap();
    assert!(source.contains("sg_fn_outer_ref(SgTexture2DRef(7u, 1u, 9u, 305419896u))"));
    assert!(source.contains("sg_fn_pass_resource(map)"));
    let mut stale = g.nodes.iter().find(|n| n.id == 11).unwrap().clone();
    stale.id = 20;
    if let SgNodeKind::FunctionCall { args, .. } = &mut stale.kind {
        args[0].ty = "texture_2d<f32>".into();
    }
    g.nodes.push(stale);
    assert!(matches!(
        compile(&g),
        Err(SgError::BadFunction { node: 20, .. })
    ));
}
#[test]
fn typed_p0_texture_pin_types_must_not_alias_dimension_or_scalar() {
    let pin = |ty: &str| {
        SgFnPin {
            name: "t".into(),
            ty: ty.into(),
            default: String::new(),
        }
        .sg_type()
    };
    assert_ne!(pin("texture_2d<f32>"), pin("texture_2d_array<f32>"));
    assert_ne!(pin("texture_2d<u32>"), pin("texture_2d<i32>"));
    assert_ne!(pin("texture_depth_2d"), pin("texture_multisampled_2d<f32>"));
    assert_ne!(pin("texture_cube<f32>"), pin("texture_3d<f32>"));
    assert_ne!(pin("Texture2D"), pin("vec4f"));
}

#[test]
fn unified_sampler_logical_array_through_gsf_rejects_d2_argument() {
    let path = "shader_graphs/functions/read_layer.gsf";
    let pin = |name: &str, ty: &str| SgFnPin {
        name: name.into(),
        ty: ty.into(),
        default: String::new(),
    };
    let mut f = fn_shell("read_layer");
    f.nodes = vec![
        SgNode::new(
            1,
            [0.; 2],
            SgNodeKind::FunctionInput {
                name: "tex".into(),
                ty: "Texture2DArray".into(),
                default: String::new(),
            },
        ),
        SgNode::new(
            2,
            [0.; 2],
            SgNodeKind::SampleTextureArray {
                mip: SgMipMode::Lod,
            },
        ),
        SgNode::new(
            3,
            [0.; 2],
            SgNodeKind::FunctionOutput {
                outputs: vec![pin("value", "vec4f")],
            },
        ),
    ];
    f.nodes.push(SgNode::new(
        4,
        [0.; 2],
        SgNodeKind::FunctionInput {
            name: "smp".into(),
            ty: "sampler".into(),
            default: String::new(),
        },
    ));
    f.nodes[1].defaults.insert("uv".into(), "vec2f(0.5)".into());
    f.nodes[1].defaults.insert("index".into(), "2.0".into());
    let edge = |from_node, from_port, to_node, to_port| SgEdge {
        from_node,
        from_port,
        to_node,
        to_port,
    };
    f.edges = vec![edge(1, 0, 2, 0), edge(4, 0, 2, 3), edge(2, 2, 3, 0)];
    let mut g = ShaderGraph::new_surface("read logical array");
    let output = g.nodes[0].id;
    g.nodes.extend([
        SgNode::new(
            10,
            [0.; 2],
            SgNodeKind::BakedTextureArrayAsset {
                layer: 99,
                generation: Some((7u64 << 32) + 9),
                role: SgTextureObj::MaterialData,
            },
        ),
        SgNode::new(
            11,
            [0.; 2],
            SgNodeKind::FunctionCall {
                name: "read_layer".into(),
                uid: 78,
                path: path.into(),
                args: vec![pin("tex", "Texture2DArray"), pin("smp", "sampler")],
                rets: vec![pin("value", "vec4f")],
            },
        ),
    ]);
    g.nodes.push(SgNode::new(
        12,
        [0.; 2],
        SgNodeKind::SamplerState {
            filter: SgSmpFilter::Point,
            wrap: SgSmpWrap::Clamp,
            aniso: SgSmpAniso::None,
        },
    ));
    g.edges.extend([
        edge(10, 0, 11, 0),
        edge(12, 0, 11, 1),
        edge(11, 0, output, 0),
    ]);
    let lib = fn_map(vec![(path, 78, f)]);
    let compile = |g: &ShaderGraph| {
        fragment_source_with(
            MESH_WGSL,
            g,
            &BTreeMap::new(),
            &lib,
            &SgCustomParams::default(),
        )
    };
    let wgsl = compile(&g).unwrap();
    validate_wgsl(&wgsl).unwrap();
    assert!(wgsl.contains("sg_fn_read_layer(SgTexture2DRef(99u, 1u, 9u, 7u), sg_smp_point_clamp)"));
    let read = wgsl
        .lines()
        .find(|line| {
            line.contains("sg_resource_array_level(tex,")
                && line.contains("sg_resource_array_index(2.0)")
        })
        .expect("indexed .gsf sample");
    assert!(
        read.contains("tex, smp, vec2f(0.5)")
            || (wgsl.contains("let sg4_0 = smp;") && read.contains("tex, sg4_0, vec2f(0.5)")),
        "function sampler must reach the actual sample: {read}"
    );
    g.nodes.iter_mut().find(|n| n.id == 10).unwrap().kind = SgNodeKind::BakedTextureAsset2D {
        layer: 99,
        generation: Some(9),
        role: SgTextureObj::MaterialData,
    };
    assert!(matches!(compile(&g), Err(SgError::TypeMismatch { .. })));
}
