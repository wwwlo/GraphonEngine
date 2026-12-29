use super::*;

/// SG8: узлы-параметры читают uniform-страницу; декларация дописана
/// на уровень модуля; без параметров декларации нет.
#[test]
fn param_nodes_codegen_reads_uniform_page() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "параметры".into(),
        params: vec![
            SgParam {
                name: "tint".into(),
                default: SgParamValue::Color([1.0, 0.5, 0.5, 1.0]),
                is_static: false,
                exposed: true,
                options: None,
                range: None,
                desc: None,
                sampler: None,
                count: None,
                array_defaults: Vec::new(),
            },
            SgParam {
                name: "scale".into(),
                default: SgParamValue::Scalar(4.0),
                is_static: false,
                exposed: true,
                options: None,
                range: None,
                desc: None,
                sampler: None,
                count: None,
                array_defaults: Vec::new(),
            },
            SgParam {
                name: "tex".into(),
                default: SgParamValue::Texture(SgTexture {
                    path: "assets/textures/grid.png".into(),
                    ..Default::default()
                }),
                is_static: false,
                exposed: true,
                options: None,
                range: None,
                desc: None,
                sampler: None,
                count: None,
                array_defaults: Vec::new(),
            },
        ],
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::ParamColor {
                    name: "tint".into(),
                },
            ),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::ParamScalar {
                    name: "scale".into(),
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
            n(4, 0.0, 0.0, SgNodeKind::Multiply),
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 0, 4, 0), e(3, 0, 4, 1), e(4, 0, 5, 0), e(2, 0, 5, 1)],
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
    // Сортировка по имени: scale=0, tex=1, tint=2 — независимо от
    // порядка в файле.
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("struct SgParams"));
    assert!(src.contains("@group(1) @binding(3) var<uniform> sg_params: SgParams;"));
    assert!(src.contains("sg_params.data[2].rgb"));
    assert!(src.contains("sg_params.data[0].x"));
    // Слой положительный + data-флаг (44b): оба массива в выборке,
    // массив выбирает select по row.y.
    assert!(
        src.contains("sg_resource_sample_grad(sg_resource_parameter(sg_params.data[1], false),")
    );
    assert!(src.contains("bitcast<vec2u>(row.zw)"));
    // Пост — свой свободный биндинг (b4) и своя выходная нода.
    let mut gp = g.clone();
    gp.kind = SgKind::Post;
    gp.nodes.retain(|nd| nd.id != 5);
    gp.nodes.push(n(5, 0.0, 0.0, SgNodeKind::PostOutput));
    gp.edges.retain(|ed| ed.to_node != 5);
    gp.edges.push(e(4, 0, 5, 0));
    let post = fragment_source(POST_WGSL, Some(&gp)).unwrap();
    validate_wgsl(&post).unwrap();
    assert!(post.contains("@group(1) @binding(4) var<uniform> sg_params: SgParams;"));
    // Граф без параметров декларацию не получает.
    let plain = fragment_source(MESH_WGSL, Some(&ShaderGraph::new_surface("пустой"))).unwrap();
    assert!(!plain.contains("SgParams"));
}

/// SG22e: значение константы графа — СТРУКТУРНО (запечено в WGSL,
/// смена = перекомпиляция варианта), в отличие от дефолта параметра.
#[test]
fn sg22e_const_value_is_structural() {
    let mk = |boost: f32| ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "ключ-конст".into(),
        params: vec![SgParam {
            name: "dyn".into(),
            default: SgParamValue::Scalar(1.0),
            is_static: false,
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,

            count: None,
            array_defaults: Vec::new(),
        }],
        consts: vec![SgConst {
            name: "BOOST".into(),
            value: SgParamValue::Scalar(boost),
            ty: SgParamType::Scalar,
        }],
        nodes: vec![],
        edges: vec![],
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
    let a = mk(1.0);
    let b = mk(2.0);
    assert_ne!(
        a.structure_key(),
        b.structure_key(),
        "значение константы структурно"
    );
    let mut c = mk(1.0);
    c.params[0].default = SgParamValue::Scalar(9.0);
    assert_eq!(
        a.structure_key(),
        c.structure_key(),
        "дефолт динамики — не структура (контраст)"
    );
}

/// SG8: значения не структурны — смена дефолта и оверрайда держит
/// structure_key; переименование и смена нод — меняют.
#[test]
fn structure_key_ignores_param_values() {
    let mk = |tint: [f32; 4], name: &str| ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "ключ".into(),
        params: vec![SgParam {
            name: name.into(),
            default: SgParamValue::Color(tint),
            is_static: false,
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,

            count: None,
            array_defaults: Vec::new(),
        }],
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ParamColor { name: name.into() }),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        consts: Vec::new(),
        edges: vec![e(1, 0, 2, 0)],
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
    let a = mk([1.0, 0.0, 0.0, 1.0], "tint");
    let b = mk([0.0, 1.0, 0.0, 0.5], "tint");
    assert_eq!(
        a.structure_key(),
        b.structure_key(),
        "смена дефолта — не структура"
    );
    let c = mk([1.0, 0.0, 0.0, 1.0], "оттенок");
    assert_ne!(
        a.structure_key(),
        c.structure_key(),
        "переименование — структура"
    );
    // Запечённый слой остаётся структурным (инлайнится в код WGSL).
    let mut d = ShaderGraph::new_surface("слой");
    d.nodes.push(n(
        3,
        0.0,
        0.0,
        SgNodeKind::BakedTexture {
            layer: 3,
            clamp: false,
            mip: Default::default(),
            sampler: None,
            ty: Default::default(),
            space: Default::default(),
        },
    ));
    let mut e5 = d.clone();
    e5.nodes.pop();
    e5.nodes.push(n(
        3,
        0.0,
        0.0,
        SgNodeKind::BakedTexture {
            layer: 5,
            clamp: false,
            mip: Default::default(),
            sampler: None,
            ty: Default::default(),
            space: Default::default(),
        },
    ));
    assert_ne!(d.structure_key(), e5.structure_key());
}

/// SG17a: константные ноды получают слоты после параметров (по
/// возрастанию id, лимит MAX_SG_CONSTS), кодоген читает uniform,
/// правка значения не меняет structure_key.
#[test]
fn buffered_consts_slots_codegen_and_structure_key() {
    let mk = |power: f32| ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "консты".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(2, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
            n(3, 0.0, 0.0, SgNodeKind::Multiply),
            n(4, 0.0, 0.0, SgNodeKind::Power),
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            n(6, 0.0, 0.0, SgNodeKind::ConstantScalar { value: power }),
        ],
        edges: vec![
            e(1, 0, 3, 0),
            e(2, 0, 3, 1),
            e(3, 0, 4, 0),
            e(6, 0, 4, 1),
            e(4, 0, 5, 0),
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
    // Слоты по возрастанию id: n2 → SG_CONST_BASE, n6 → +1.
    let g = mk(8.0);
    assert_eq!(
        g.buffered_consts()
            .iter()
            .map(|(id, ..)| *id)
            .collect::<Vec<_>>(),
        vec![2, 6]
    );
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains(&format!(
        "let sg3_0 = (sg1_0 * vec3f(sg_params.data[{c0}].x));",
        c0 = SG_CONST_BASE
    )));
    assert!(src.contains(&format!(
        "pow(sg3_0, vec3f(sg_params.data[{c1}].x))",
        c1 = SG_CONST_BASE + 1
    )));
    // Правка значения буферизованной константы — не структура.
    assert_eq!(g.structure_key(), mk(3.0).structure_key());
    // А страница и её ключ меняются.
    let mut no = |_p: &str| Some((0u32, false));
    let (_, _, key8) = params_page(&g, &mut no, &BTreeMap::new());
    let (_, _, key3) = params_page(&mk(3.0), &mut no, &BTreeMap::new());
    assert_ne!(key8, key3, "смена константы — новая страница");
    let (page, _, _) = params_page(&g, &mut no, &BTreeMap::new());
    assert_eq!(page[SG_CONST_BASE * 4], 2.0);
    assert_eq!(page[(SG_CONST_BASE + 1) * 4], 8.0);
}

/// SG17a: констант сверх лимита — первые 16 по id в страницу, остальные
/// инлайн-фолбэком и остаются структурными.
#[test]
fn consts_over_limit_fall_back_to_inline() {
    let mut nodes = vec![
        n(100, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
        n(200, 0.0, 0.0, SgNodeKind::SurfaceOutput),
    ];
    let mut edges = vec![e(100, 0, 200, 0)];
    // 17 констант с id 1..=17; питает roughness первая и последняя.
    for i in 1..=17u64 {
        nodes.push(n(
            i,
            0.0,
            0.0,
            SgNodeKind::ConstantScalar { value: i as f32 },
        ));
    }
    edges.push(e(1, 0, 200, 1));
    edges.push(e(17, 0, 200, 2));
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "перелимит".into(),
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
    };
    assert_eq!(g.buffered_consts().len(), MAX_SG_CONSTS);
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    // n1 в странице (базовый слот SG_CONST_BASE), n17 — последняя, за
    // лимитом → литерал; data[SG_PAGE_ROWS] — за границей страницы (было бы без фолбэка).
    assert!(src.contains(&format!("sg_params.data[{c0}].x", c0 = SG_CONST_BASE)));
    assert!(src.contains("17"));
    assert!(!src.contains(&format!("sg_params.data[{SG_PAGE_ROWS}]")));
    // Смена за-лимитной константы остаётся структурной.
    let mut g2 = g.clone();
    for n in &mut g2.nodes {
        if n.id == 17 {
            n.kind = SgNodeKind::ConstantScalar { value: 9.0 };
        }
    }
    assert_ne!(g.structure_key(), g2.structure_key());
}

/// SG17a: граф только с константами (без params) получает декларацию
/// sg_params; экспорт в .wgsl инлайнит литералы.
#[test]
fn const_only_graph_decl_and_export_inlines() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "только консты".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::ConstantColor {
                    value: [0.2, 0.4, 0.6],
                },
            ),
            n(3, 0.0, 0.0, SgNodeKind::Multiply),
            n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 0, 3, 0), e(2, 0, 3, 1), e(3, 0, 4, 0)],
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
    assert!(g.params_use(), "константы требуют декларации sg_params");
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("var<uniform> sg_params"));
    assert!(src.contains(&format!("sg_params.data[{c0}].rgb", c0 = SG_CONST_BASE)));
    let exported = fragment_source_export(MESH_WGSL, &g, &NoFnSource).unwrap();
    validate_wgsl(&exported).unwrap();
    assert!(
        exported.contains("vec3f(0.2, 0.4, 0.6)"),
        "экспорт инлайнит литерал: {exported}"
    );
    assert!(!exported.contains(&format!("sg_params.data[{c0}]", c0 = SG_CONST_BASE)));
}

/// SG8: узел-параметр без объявления в таблице и несовместимый тип —
/// ошибки валидации.
#[test]
fn param_validation_errors() {
    let mut g = ShaderGraph::new_surface("мимо");
    g.nodes.push(n(
        9,
        0.0,
        0.0,
        SgNodeKind::ParamScalar {
            name: "нет".into()
        },
    ));
    g.edges.push(e(9, 0, 1, 1));
    assert!(matches!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::BadParam { .. }
    ));
    // Объявлен цветом, узел ждёт скаляр.
    let mut g2 = ShaderGraph::new_surface("не тот тип");
    g2.params.push(SgParam {
        name: "x".into(),
        default: SgParamValue::Color([0.0; 4]),
        is_static: false,
        range: None,
        exposed: true,
        options: None,
        desc: None,
        sampler: None,

        count: None,
        array_defaults: Vec::new(),
    });
    g2.nodes
        .push(n(9, 0.0, 0.0, SgNodeKind::ParamScalar { name: "x".into() }));
    g2.edges.push(e(9, 0, 1, 1));
    assert!(matches!(
        fragment_source(MESH_WGSL, Some(&g2)).unwrap_err(),
        SgError::BadParam { .. }
    ));
    // Лимит страницы.
    let mut g3 = ShaderGraph::new_surface("много");
    for i in 0..MAX_SG_PARAMS + 1 {
        g3.params.push(SgParam {
            name: format!("p{i}"),
            default: SgParamValue::Scalar(0.0),
            is_static: false,
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,

            count: None,
            array_defaults: Vec::new(),
        });
    }
    assert!(matches!(
        fragment_source(MESH_WGSL, Some(&g3)).unwrap_err(),
        SgError::BadParams { .. }
    ));
}

/// GPU Storage codegen must accept layouts beyond the legacy uniform-page
/// limit without changing the existing fixed-page production path.
#[test]
fn storage_codegen_compiles_17_64_and_256_dynamic_parameters() {
    for count in [17usize, 64, 256] {
        let mut graph = ShaderGraph::new_surface("storage parameters");
        for index in 0..count {
            graph.params.push(SgParam {
                name: format!("p{index:03}"),
                default: SgParamValue::Scalar(index as f32),
                is_static: false,
                exposed: true,
                options: None,
                range: None,
                desc: None,
                sampler: None,
                count: None,
                array_defaults: Vec::new(),
            });
        }
        graph.nodes.push(n(
            9,
            0.0,
            0.0,
            SgNodeKind::ParamScalar {
                name: format!("p{:03}", count - 1),
            },
        ));
        graph.edges.push(e(9, 0, 1, 1));
        let bindings = SgStorageParameterBindings {
            group: 1,
            arena_binding: 11,
            material_binding: 12,
        };
        let src = fragment_source_storage_with(
            MESH_WGSL,
            &graph,
            &graph.resolve_statics(&std::collections::BTreeMap::new()),
            &NoFnSource,
            &SgCustomParams::default(),
            bindings,
        )
        .unwrap();
        let row = SgParameterLayout::compile(&graph)
            .unwrap()
            .entry(&format!("p{:03}", count - 1))
            .unwrap()
            .offset;
        assert!(
            src.contains(&format!(
                "sg_dynamic_param(u32(object.params5.w), u32({row})).x"
            )),
            "{count} rows: missing final parameter read"
        );
        assert!(src.contains("@group(1) @binding(11) var<storage, read> sg_param_arena"));
        assert!(src.contains("@group(1) @binding(12) var<storage, read> sg_material_table"));
        assert!(!src.contains("var<uniform> sg_params"));
        validate_wgsl(&src).unwrap();
    }
}

/// A storage layout places the texture UV transform immediately after its
/// descriptor, unlike the legacy page's fixed transform region. Array rows
/// must not overwrite either texture row.
#[test]
fn storage_codegen_uses_packed_array_and_texture_offsets() {
    let mut graph = ShaderGraph::new_surface("storage texture and array");
    for index in 0..17 {
        graph.params.push(SgParam {
            name: format!("p{index:03}"),
            default: SgParamValue::Scalar(index as f32),
            is_static: false,
            exposed: true,
            options: None,
            range: None,
            desc: None,
            sampler: None,
            count: None,
            array_defaults: Vec::new(),
        });
    }
    graph.params.push(SgParam {
        name: "z_array".into(),
        default: SgParamValue::Scalar(0.0),
        is_static: false,
        exposed: true,
        options: None,
        range: None,
        desc: None,
        sampler: None,
        count: Some(8),
        array_defaults: (0..8).map(|value| value as f32).collect(),
    });
    graph.params.push(SgParam {
        name: "zz_texture".into(),
        default: SgParamValue::Texture(SgTexture {
            path: "test.png".into(),
            ..Default::default()
        }),
        is_static: false,
        exposed: true,
        options: None,
        range: None,
        desc: None,
        sampler: None,
        count: None,
        array_defaults: Vec::new(),
    });
    graph.nodes.push(n(
        9,
        0.0,
        0.0,
        SgNodeKind::ParamArray {
            name: "z_array".into(),
        },
    ));
    graph.nodes.push(n(
        10,
        0.0,
        0.0,
        SgNodeKind::ParamTexture {
            name: "zz_texture".into(),
            clamp: false,
            mip: Default::default(),
        },
    ));
    graph.edges.push(e(9, 0, 1, 1));
    graph.edges.push(e(10, 0, 1, 0));

    let layout = SgParameterLayout::compile(&graph).unwrap();
    assert_eq!(layout.entry("z_array").unwrap().offset, 17);
    assert_eq!(layout.entry("zz_texture").unwrap().offset, 25);
    assert_eq!(
        layout.entry("zz_texture").unwrap().texture_transform_offset,
        Some(26)
    );
    assert_eq!(layout.row_count, 27);
    let source = fragment_source_storage_with(
        MESH_WGSL,
        &graph,
        &graph.resolve_statics(&std::collections::BTreeMap::new()),
        &NoFnSource,
        &SgCustomParams::default(),
        SgStorageParameterBindings {
            group: 1,
            arena_binding: 11,
            material_binding: 12,
        },
    )
    .unwrap();
    assert!(source.contains(
        "sg_resource_parameter(sg_dynamic_param(u32(object.params5.w), u32(25)), false)"
    ));
    assert!(!source.contains("sg_params.data["));
    assert!(source.contains("sg_dynamic_param(u32(object.params5.w), u32(26)).xy"));
    assert!(source.contains("u32(17 + min(max(i32("));
    validate_wgsl(&source).unwrap();
    let generation = 0xffc0_0001_7fc0_0001u64;
    let lookup =
        |layer: u32, data: bool, array: bool| (layer == 77 && data && !array).then_some(generation);
    let (rows, missing, _) = layout
        .pack_values_with_texture_identities(
            &graph,
            &std::collections::BTreeMap::new(),
            &mut |_| Some((77, true)),
            &mut { lookup },
        )
        .unwrap();
    assert!(missing.is_empty());
    assert_eq!(
        rows[25].map(f32::to_bits),
        [
            77.0f32.to_bits(),
            1.25f32.to_bits(),
            generation as u32,
            (generation >> 32) as u32
        ]
    );
    assert_eq!(rows[26], [1.0, 1.0, 0.0, 0.0]);
    let (invalid, missing, _) = layout
        .pack_values_with_texture_identities(
            &graph,
            &std::collections::BTreeMap::new(),
            &mut |_| Some((77, true)),
            &mut |_, _, _| None,
        )
        .unwrap();
    assert_eq!(invalid[25], [77.0, 1.375, 0.0, 0.0]);
    assert_eq!(missing.len(), 1);
}

#[test]
fn storage_array_resource_and_collapsed_constant_use_the_same_layout_as_codegen() {
    let mut graph = ShaderGraph::new_surface("storage array");
    graph.params.push(SgParam {
        name: "atlas".into(),
        default: SgParamValue::Texture(Default::default()),
        is_static: false,
        exposed: true,
        options: None,
        range: None,
        desc: None,
        sampler: None,
        count: None,
        array_defaults: Vec::new(),
    });
    graph.nodes.push(n(
        2,
        0.0,
        0.0,
        SgNodeKind::TextureArrayParameter {
            name: "atlas".into(),
        },
    ));
    graph.nodes.push(n(
        3,
        0.0,
        0.0,
        SgNodeKind::SampleTextureArray {
            mip: SgMipMode::Lod,
        },
    ));
    graph
        .nodes
        .push(n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.375 }));
    graph
        .edges
        .extend([e(2, 0, 3, 0), e(3, 0, 1, 0), e(4, 0, 1, 1)]);
    let flat_layout = SgParameterLayout::compile(&graph).unwrap();
    collapse(&mut graph, &[4], "group").unwrap();
    let layout = SgParameterLayout::compile(&graph).unwrap();
    assert_eq!(layout, flat_layout);
    let (rows, missing, _) = layout
        .pack_values_with_texture_identities(
            &graph,
            &Default::default(),
            &mut |_| Some((19, true)),
            &mut |_, _, array| array.then_some(7),
        )
        .unwrap();
    assert!(missing.is_empty());
    assert_eq!(
        rows[0].map(f32::to_bits),
        [19.0f32.to_bits(), 1.125f32.to_bits(), 7, 0]
    );
    assert_eq!(rows[layout.const_offset as usize][0], 0.375);
    let src = fragment_source_storage_with(
        MESH_WGSL,
        &graph,
        &Default::default(),
        &NoFnSource,
        &SgCustomParams::default(),
        SgStorageParameterBindings {
            group: 1,
            arena_binding: 11,
            material_binding: 12,
        },
    )
    .unwrap();
    assert!(src
        .contains("sg_resource_parameter(sg_dynamic_param(u32(object.params5.w), u32(0)), true)"));
    assert!(src.contains("sg_dynamic_param(u32(object.params5.w), u32(2)).x"));
    assert!(!src.contains("sg_params.data["));
    validate_wgsl(&src).unwrap();
}

/// SG8: страница параметров — сортировка по имени, оверрайды поверх
/// дефолтов, резолв текстур в слои, ключ различает значения.
#[test]
fn params_page_layout_and_overrides() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "страница".into(),
        params: vec![
            SgParam {
                name: "zeta".into(),
                default: SgParamValue::Scalar(1.0),
                is_static: false,
                range: None,
                exposed: true,
                options: None,
                desc: None,
                sampler: None,

                count: None,
                array_defaults: Vec::new(),
            },
            SgParam {
                name: "alpha".into(),
                default: SgParamValue::Texture(SgTexture {
                    path: "assets/t.png".into(),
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
            },
            SgParam {
                name: "mid".into(),
                default: SgParamValue::Color([0.1, 0.2, 0.3, 0.4]),
                is_static: false,
                range: None,
                exposed: true,
                options: None,
                desc: None,
                sampler: None,

                count: None,
                array_defaults: Vec::new(),
            },
        ],
        consts: Vec::new(),
        nodes: vec![n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput)],
        edges: vec![],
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
    let mut resolve = |p: &str| (p == "assets/t.png").then_some((7u32, false));
    let (page, missing, key) = params_page(&g, &mut resolve, &BTreeMap::new());
    assert!(missing.is_empty());
    // alpha (текстура) → строка 0 (слой + data-флаг), mid → 1, zeta → 2.
    assert_eq!(&page[0..2], &[7.0, 0.0]);
    assert_eq!(&page[4..8], &[0.1, 0.2, 0.3, 0.4]);
    assert_eq!(page[8], 1.0);
    // Трансформ UV текстурного параметра: строка SG_TEX_TRANSFORM_BASE
    // (слот 0) — нейтральный [1,1]/[0,0] у дефолта.
    assert_eq!(
        &page[SG_TEX_TRANSFORM_BASE * 4..SG_TEX_TRANSFORM_BASE * 4 + 4],
        &[1.0, 1.0, 0.0, 0.0]
    );
    // Оверрайд перекрывает дефолт и меняет ключ; частичный оверрайд
    // ключ тоже меняет.
    let mut over = BTreeMap::new();
    over.insert("zeta".to_string(), SgParamValue::Scalar(5.0));
    let (_, _, key_over) = params_page(&g, &mut resolve, &over);
    assert_ne!(key, key_over);
    let (_, _, key_same) = params_page(&g, &mut resolve, &BTreeMap::new());
    assert_eq!(key, key_same);
    // Нет пути в библиотеке — слой «missing» (шахматка) и путь в отчёте;
    // трансформ пишется независимо от резолва слоя.
    let (page2, missing2, _) = params_page(&g, &mut |_| None, &BTreeMap::new());
    assert_eq!(missing2, vec!["assets/t.png".to_string()]);
    assert_eq!(
        page2[0],
        crate::textures::MISSING_TEXTURE_LAYER as f32,
        "потерянная текстура — слой missing"
    );
    assert_eq!(
        &page2[SG_TEX_TRANSFORM_BASE * 4..SG_TEX_TRANSFORM_BASE * 4 + 4],
        &[1.0, 1.0, 0.0, 0.0]
    );
    // Тайлинг/оффсет оверрайда едут в .xy/.zw трансформ-строки; ключ
    // страницы отличается от нейтрального.
    let mut tex_over = BTreeMap::new();
    tex_over.insert(
        "alpha".to_string(),
        SgParamValue::Texture(SgTexture {
            path: "assets/t.png".into(),
            tiling: [4.0, 2.0],
            offset: [0.5, 0.25],
        }),
    );
    let (page3, _, key_tex) = params_page(&g, &mut resolve, &tex_over);
    assert_eq!(
        &page3[SG_TEX_TRANSFORM_BASE * 4..SG_TEX_TRANSFORM_BASE * 4 + 4],
        &[4.0, 2.0, 0.5, 0.25]
    );
    assert_ne!(key, key_tex, "смена трансформа — новая страница");
}

/// SG22a: все типы параметров ездят через serde; legacy-формы старых
/// файлов читаются как раньше (целый литерал — Scalar, не Int!), а
/// Int ездит только в тегированной форме `{int: N}`.
#[test]
fn sg22_serde_all_param_types_and_legacy() {
    let yaml = "\
- name: a
  default: 1
- name: b
  default: 0.5
- name: c
  default: [0.25, 0.5]
- name: d
  default: [0.1, 0.2, 0.3]
- name: e
  default: [1.0, 0.0, 0.0, 1.0]
- name: f
  default: assets/t.png
- name: g
  default:
    int: 5
- name: h
  default: true
- name: i
  default: 2.0
  range: [0.0, 4.0]
";
    let ps: Vec<SgParam> = serde_yaml_ng::from_str(yaml).unwrap();
    let ty = |i: usize| ps[i].default.ty();
    assert_eq!(
        ty(0),
        SgParamType::Scalar,
        "целый литерал — Scalar (legacy)"
    );
    assert_eq!(ps[0].default, SgParamValue::Scalar(1.0));
    assert_eq!(ty(1), SgParamType::Scalar);
    assert_eq!(ty(2), SgParamType::Vec2);
    assert_eq!(ty(3), SgParamType::Vec3);
    assert_eq!(ty(4), SgParamType::Color);
    assert_eq!(ty(5), SgParamType::Texture);
    assert_eq!(ty(6), SgParamType::Int);
    assert_eq!(ps[6].default, SgParamValue::Int(SgInt(5)));
    assert_eq!(ty(7), SgParamType::Bool);
    assert_eq!(ps[8].range, Some([0.0, 4.0]));
    // Round-trip: каждый тип сохраняется и читается бит-в-бит.
    let text = serde_yaml_ng::to_string(&ps).unwrap();
    assert!(text.contains("int: 5"), "Int — тегированная форма");
    let back: Vec<SgParam> = serde_yaml_ng::from_str(&text).unwrap();
    assert_eq!(ps, back);
    // None-диапазон не пишется (формат старых файлов не растёт).
    let one: Vec<SgParam> = serde_yaml_ng::from_str("- name: x\n  default: 0.5\n").unwrap();
    assert!(!serde_yaml_ng::to_string(&one).unwrap().contains("range"));
}

/// SG22a: диапазон слайдера — чисто редакторское: в structure_key не
/// входит (смена не перекомпилирует вариант), в структуру нод не лезет.
#[test]
fn sg22_range_is_not_structural() {
    let mk = |range: Option<[f32; 2]>| {
        // new_surface уже несёт SurfaceOutput (id 1) — roughness-порт 1.
        let mut g = ShaderGraph::new_surface("диапазон");
        g.params.push(SgParam {
            name: "amt".into(),
            default: SgParamValue::Scalar(0.5),
            is_static: false,
            range,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,

            count: None,
            array_defaults: Vec::new(),
        });
        g.nodes.push(n(
            2,
            0.0,
            0.0,
            SgNodeKind::ParamScalar { name: "amt".into() },
        ));
        g.edges.push(e(2, 0, 1, 1));
        g
    };
    assert_eq!(
        mk(None).structure_key(),
        mk(Some([0.0, 1.0])).structure_key(),
        "range не входит в ключ варианта"
    );
    // Смена дефолта при заданном range тоже не структурна.
    let mut g = mk(Some([0.0, 1.0]));
    g.params[0].default = SgParamValue::Scalar(0.9);
    assert_eq!(g.structure_key(), mk(Some([0.0, 1.0])).structure_key());
}

// ── Хинты декларации параметра: desc + сэмплер (Godot-стиль) ──

/// desc/sampler в YAML: читаются, round-trip бит-в-бит, None не пишется,
/// неизвестные поля внутри хинта отвергаются.
#[test]
fn sg28_hints_serde_roundtrip() {
    let yaml = "\
- name: t
  default: assets/t.png
  desc: маска шума
  sampler:
    filter: point
    wrap: clamp
";
    let ps: Vec<SgParam> = serde_yaml_ng::from_str(yaml).unwrap();
    assert_eq!(ps[0].desc.as_deref(), Some("маска шума"));
    assert_eq!(
        ps[0].sampler,
        Some(SgSamplerHint {
            filter: SgSmpFilter::Point,
            wrap: SgSmpWrap::Clamp,
            aniso: SgSmpAniso::None,
        }),
        "aniso не задан — дефолт"
    );
    let text = serde_yaml_ng::to_string(&ps).unwrap();
    let back: Vec<SgParam> = serde_yaml_ng::from_str(&text).unwrap();
    assert_eq!(ps, back);
    // None-поля не пишутся (формат старых файлов не растёт).
    let one: Vec<SgParam> = serde_yaml_ng::from_str("- name: x\n  default: 0.5\n").unwrap();
    let s = serde_yaml_ng::to_string(&one).unwrap();
    assert!(!s.contains("desc") && !s.contains("sampler"));
    // Опечатка в поле хинта — громкая ошибка, а не тихий дефолт.
    let bad = "- name: t\n  default: assets/t.png\n  sampler:\n    wrapp: clamp\n";
    assert!(serde_yaml_ng::from_str::<Vec<SgParam>>(bad).is_err());
}

/// desc — редакторское (как range: в structure_key не входит); sampler —
/// структурное (смена хинта пересобирает вариант).
#[test]
fn sg28_hints_structure_key() {
    let mut g = ShaderGraph::new_surface("хинты");
    g.params.push(SgParam {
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
    });
    g.nodes.push(n(
        2,
        0.0,
        0.0,
        SgNodeKind::ParamTexture {
            name: "tex".into(),
            clamp: false,
            mip: Default::default(),
        },
    ));
    g.edges.push(e(2, 0, 1, 0));
    let base = g.structure_key();
    g.params[0].desc = Some("описание".into());
    assert_eq!(base, g.structure_key(), "desc не входит в ключ варианта");
    g.params[0].desc = None;
    g.params[0].sampler = Some(SgSamplerHint {
        filter: SgSmpFilter::Point,
        wrap: SgSmpWrap::Clamp,
        aniso: SgSmpAniso::None,
    });
    assert_ne!(base, g.structure_key(), "сэмплер-хинт структурен");
}

fn sg28_param_graph(sampler: Option<SgSamplerHint>, clamp: bool) -> ShaderGraph {
    let mut g = ShaderGraph::new_surface("sg28");
    g.params.push(SgParam {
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
        sampler,
    });
    g.nodes.push(n(2, 0.0, 0.0, SgNodeKind::Uv));
    g.nodes.push(n(
        3,
        0.0,
        0.0,
        SgNodeKind::ParamTexture {
            name: "tex".into(),
            clamp,
            mip: Default::default(),
        },
    ));
    g.edges.push(e(2, 0, 3, 0));
    g.edges.push(e(3, 0, 1, 0));
    g
}

/// Хинт декларации: ParamTexture без ребра сэмплит пресетным сэмплером
/// (point/clamp) в ОБЕИХ ветках select'а массива, декларация пресета
/// инжектится с биндингом g1b12. Хинт сильнее clamp-флага ноды.
#[test]
fn sg28_sampler_hint_param_texture_uses_preset() {
    let g = sg28_param_graph(
        Some(SgSamplerHint {
            filter: SgSmpFilter::Point,
            wrap: SgSmpWrap::Clamp,
            aniso: SgSmpAniso::None,
        }),
        false,
    );
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains(&format!("sg_resource_sample_grad(sg_resource_parameter(sg_params.data[0], false), sg_smp_point_clamp, (sg2_0 * sg_params.data[{uv0}].xy + sg_params.data[{uv0}].zw),", uv0 = SG_TEX_TRANSFORM_BASE)));
    assert!(!src.contains(&format!("textureSample(material_data_tex, sg_smp_point_clamp, (sg2_0 * sg_params.data[{uv0}].xy + sg_params.data[{uv0}].zw),", uv0 = SG_TEX_TRANSFORM_BASE)));
    assert!(
        src.contains("@group(1) @binding(12) var sg_smp_point_clamp: sampler;"),
        "декларация задействованного пресета с биндингом g1b12"
    );
}

/// Ребро SamplerState сильнее хинта декларации; без хинта и ребра —
/// прежние пути (clamp-флаг / material_sampler) не тронуты.
#[test]
fn sg28_sampler_edge_beats_hint_and_fallbacks_kept() {
    // Ребро поверх хинта: сэмплинг пресетом ноды, не хинта.
    let mut g = sg28_param_graph(
        Some(SgSamplerHint {
            filter: SgSmpFilter::Point,
            wrap: SgSmpWrap::Clamp,
            aniso: SgSmpAniso::None,
        }),
        false,
    );
    g.nodes.push(n(
        4,
        0.0,
        0.0,
        SgNodeKind::SamplerState {
            filter: SgSmpFilter::Trilinear,
            wrap: SgSmpWrap::Mirror,
            aniso: SgSmpAniso::None,
        },
    ));
    g.edges.push(e(4, 0, 3, 1));
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("sg_resource_sample_grad(sg_resource_parameter(sg_params.data[0], false), sg_smp_trilinear_mirror,"));
    assert!(!src.contains("sg_smp_point_clamp,"), "хинт не применился");

    // Без хинта: clamp-флаг ноды по-прежнему material_sampler_clamp.
    let legacy = sg28_param_graph(None, true);
    let src = fragment_source(MESH_WGSL, Some(&legacy)).unwrap();
    assert!(src.contains("sg_resource_sample_grad(sg_resource_parameter(sg_params.data[0], false), material_sampler_clamp,"));
}

/// Валидация хинта: у не-Texture-параметра и вне таблицы пресетов — ошибка.
#[test]
fn sg28_sampler_hint_validation() {
    let mut g = ShaderGraph::new_surface("невалидный");
    g.params.push(SgParam {
        name: "amt".into(),
        default: SgParamValue::Scalar(0.5),
        is_static: false,
        range: None,
        exposed: true,
        options: None,
        desc: None,
        sampler: Some(SgSamplerHint {
            filter: SgSmpFilter::Point,
            wrap: SgSmpWrap::Clamp,
            aniso: SgSmpAniso::None,
        }),

        count: None,
        array_defaults: Vec::new(),
    });
    g.nodes.push(n(
        2,
        0.0,
        0.0,
        SgNodeKind::ParamScalar { name: "amt".into() },
    ));
    g.edges.push(e(2, 0, 1, 1));
    let err = fragment_source(MESH_WGSL, Some(&g)).unwrap_err();
    assert!(
        err.to_string().contains("Texture-параметра"),
        "хинт не у текстуры отвергается: {err}"
    );

    // Комбинация вне SG_PRESETS (анизо у Point) — тоже ошибка.
    let mut bad = sg28_param_graph(
        Some(SgSamplerHint {
            filter: SgSmpFilter::Point,
            wrap: SgSmpWrap::Clamp,
            aniso: SgSmpAniso::A4,
        }),
        false,
    );
    bad.name = "вне таблицы".into();
    let err = fragment_source(MESH_WGSL, Some(&bad)).unwrap_err();
    assert!(
        err.to_string().contains("валидные"),
        "невалидная комбинация отвергается со списком: {err}"
    );
}

// ── Хинт сэмплинга на ноде ConstantTexture (SG28b) ──

fn sg28b_const_graph(sampler: Option<SgSamplerHint>) -> ShaderGraph {
    let mut g = ShaderGraph::new_surface("sg28b");
    g.nodes.push(n(2, 0.0, 0.0, SgNodeKind::Uv));
    g.nodes.push(n(
        3,
        0.0,
        0.0,
        SgNodeKind::ConstantTexture {
            path: "a.png".into(),
            clamp: false,
            mip: Default::default(),
            sampler,
            ty: Default::default(),
            space: Default::default(),
        },
    ));
    g.edges.push(e(2, 0, 3, 0));
    g.edges.push(e(3, 0, 1, 0));
    g
}

/// Хинт на ноде: ConstantTexture без ребра сэмплит пресетом (point/clamp),
/// декларация пресета инжектится; хинт структурен (structure_key).
#[test]
fn sg28b_node_sampler_hint_constant_texture() {
    let hint = SgSamplerHint {
        filter: SgSmpFilter::Point,
        wrap: SgSmpWrap::Clamp,
        aniso: SgSmpAniso::None,
    };
    let g = sg28b_const_graph(Some(hint));
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("textureSample(material_tex, sg_smp_point_clamp, sg2_0, 0)"));
    assert!(src.contains("@group(1) @binding(12) var sg_smp_point_clamp: sampler;"));
    // Структурность: смена хинта меняет ключ варианта.
    let key0 = sg28b_const_graph(Some(hint)).structure_key();
    let key1 = sg28b_const_graph(Some(SgSamplerHint::default())).structure_key();
    assert_ne!(key0, key1, "хинт ноды структурен");
}

/// Приоритет: ребро SamplerState сильнее хинта ноды; без хинта — clamp-флаг
/// и material_sampler по-прежнему работают; невалидная комбинация — ошибка.
#[test]
fn sg28b_node_sampler_edge_beats_hint_and_validation() {
    let hint = SgSamplerHint {
        filter: SgSmpFilter::Point,
        wrap: SgSmpWrap::Clamp,
        aniso: SgSmpAniso::None,
    };
    let mut g = sg28b_const_graph(Some(hint));
    g.nodes.push(n(
        4,
        0.0,
        0.0,
        SgNodeKind::SamplerState {
            filter: SgSmpFilter::Trilinear,
            wrap: SgSmpWrap::Mirror,
            aniso: SgSmpAniso::None,
        },
    ));
    g.edges.push(e(4, 0, 3, 1));
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("material_tex, sg_smp_trilinear_mirror, sg2_0, 0)"));
    assert!(!src.contains("sg_smp_point_clamp,"), "хинт не применился");

    // Без хинта: clamp-флаг ноды по-прежнему material_sampler_clamp.
    let mut legacy = sg28b_const_graph(None);
    if let SgNodeKind::ConstantTexture { clamp, .. } = &mut legacy.nodes[2].kind {
        *clamp = true;
    }
    let src = fragment_source(MESH_WGSL, Some(&legacy)).unwrap();
    assert!(src.contains("textureSample(material_tex, material_sampler_clamp, sg2_0, 0)"));

    // Невалидная комбинация хинта ноды — ошибка со списком.
    let bad = sg28b_const_graph(Some(SgSamplerHint {
        filter: SgSmpFilter::Point,
        wrap: SgSmpWrap::Clamp,
        aniso: SgSmpAniso::A4,
    }));
    let err = fragment_source(MESH_WGSL, Some(&bad)).unwrap_err();
    assert!(
        err.to_string().contains("валидные"),
        "невалидный хинт ноды отвергается: {err}"
    );
}

/// Запекание тащит хинт: ConstantTexture → BakedTexture с тем же сэмплером.
#[test]
fn sg28b_bake_carries_sampler_hint() {
    let hint = SgSamplerHint {
        filter: SgSmpFilter::Point,
        wrap: SgSmpWrap::Clamp,
        aniso: SgSmpAniso::None,
    };
    let mut g = sg28b_const_graph(Some(hint));
    let missing = crate::shader_graph::params::bake_textures(
        &mut g,
        &mut |_| Some(7),
        &mut |_| None,
        &mut |_| None,
    );
    assert!(missing.is_empty());
    match &g.nodes[2].kind {
        SgNodeKind::BakedTexture { layer, sampler, .. } => {
            assert_eq!(*layer, 7);
            assert_eq!(*sampler, Some(hint), "хинт перенесён при запекании");
        }
        other => panic!("нода не запеклась: {other:?}"),
    }
    // Запечённая с хинтом сэмплирует пресетом.
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    assert!(src.contains("textureSample(material_tex, sg_smp_point_clamp, sg2_0, 7)"));
}

// ── Глобальные параметры проекта (42e) ──

fn sg42e_custom(name: &str, kind: SgCustomKind) -> SgCustomParams {
    SgCustomParams {
        surface: Vec::new(),
        material: Vec::new(),
        global: vec![SgCustomParam {
            name: name.into(),
            kind,
        }],
    }
}

fn sg42e_graph(name: &str) -> ShaderGraph {
    let mut g = ShaderGraph::new_surface("42e");
    g.nodes.push(n(
        2,
        0.0,
        0.0,
        SgNodeKind::ParamGlobal { name: name.into() },
    ));
    g.edges.push(e(2, 0, 1, 1));
    g
}

/// ParamGlobal читает своё слово frame.globals: f32 — напрямую, i32/u32 —
/// биткастом; layout снабжает смещение по имени.
#[test]
fn sg42e_param_global_codegen() {
    let custom = sg42e_custom("wind_strength", SgCustomKind::F32);
    let src = fragment_source_with(
        MESH_WGSL,
        &sg42e_graph("wind_strength"),
        &BTreeMap::new(),
        &NoFnSource,
        &custom,
    )
    .unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("frame.globals[0].x"), "слово 0 → компонента x");

    // Второй параметр — слово 1 (i32, биткаст), третий — слово 3 (u32).
    let custom3 = SgCustomParams {
        global: vec![
            SgCustomParam {
                name: "a".into(),
                kind: SgCustomKind::F32,
            },
            SgCustomParam {
                name: "b".into(),
                kind: SgCustomKind::I32,
            },
            SgCustomParam {
                name: "c".into(),
                kind: SgCustomKind::U32,
            },
        ],
        surface: Vec::new(),
        material: Vec::new(),
    };
    let mut g3 = ShaderGraph::new_surface("42e");
    g3.nodes
        .push(n(2, 0.0, 0.0, SgNodeKind::ParamGlobal { name: "b".into() }));
    g3.nodes
        .push(n(3, 0.0, 0.0, SgNodeKind::ParamGlobal { name: "c".into() }));
    g3.edges.push(e(2, 0, 1, 1));
    g3.edges.push(e(3, 0, 1, 0));
    let src =
        fragment_source_with(MESH_WGSL, &g3, &BTreeMap::new(), &NoFnSource, &custom3).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("f32(bitcast<i32>(frame.globals[0].y))"));
    assert!(src.contains("f32(bitcast<u32>(frame.globals[0].z))"));
}

/// Неизвестное имя — ошибка варианта; смена layout (layout_hash) меняет
/// хэш варианта.
#[test]
fn sg42e_validation_and_layout_hash() {
    // Чужое имя — ошибка компиляции варианта.
    let custom = sg42e_custom("wind_strength", SgCustomKind::F32);
    let err = fragment_source_with(
        MESH_WGSL,
        &sg42e_graph("heat"),
        &BTreeMap::new(),
        &NoFnSource,
        &custom,
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("глобальном наборе"),
        "неизвестное имя отвергается: {err}"
    );

    // Смена состава layout'а — хэш меняется (перекомпиляция вариантов).
    let a = sg42e_custom("a", SgCustomKind::F32).layout_hash();
    let b = sg42e_custom("b", SgCustomKind::F32).layout_hash();
    assert_ne!(a, b);
    let c = sg42e_custom("a", SgCustomKind::I32).layout_hash();
    assert_ne!(a, c);
    let empty = SgCustomParams::default().layout_hash();
    let with_global = SgCustomParams {
        global: vec![SgCustomParam {
            name: "g".into(),
            kind: SgCustomKind::F32,
        }],
        surface: Vec::new(),
        material: Vec::new(),
    }
    .layout_hash();
    assert_ne!(empty, with_global);
}

/// Пост-класс: тот же кодоген, шаблон post тоже видит frame.globals.
#[test]
fn sg42e_param_global_post_class() {
    let custom = sg42e_custom("g", SgCustomKind::F32);
    let gp = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Post,
        name: "42e_post".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(2, 0.0, 0.0, SgNodeKind::ParamGlobal { name: "g".into() }),
            n(3, 0.0, 0.0, SgNodeKind::PostOutput),
        ],
        edges: vec![e(2, 0, 3, 0)],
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
    let post_tpl = include_str!("../../../../../shaders/post_graph.wgsl");
    let src = fragment_source_with(post_tpl, &gp, &BTreeMap::new(), &NoFnSource, &custom).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("frame.globals[0].x"));
}

/// SG22a: ноды новых типов читают свою строку страницы (Int — как f32,
/// Bool — bool через `> 0.5`, vec2/vec3 — свизлы); модуль валиден naga.
#[test]
fn sg22_new_param_node_kinds_codegen() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "типы".into(),
        params: vec![
            SgParam {
                name: "count".into(),
                default: SgParamValue::Int(SgInt(3)),
                is_static: false,
                count: None,
                array_defaults: Vec::new(),
                range: None,
                exposed: true,
                options: None,
                desc: None,
                sampler: None,
            },
            SgParam {
                name: "flag".into(),
                default: SgParamValue::Bool(true),
                is_static: false,
                range: None,
                exposed: true,
                options: None,
                desc: None,
                sampler: None,

                count: None,
                array_defaults: Vec::new(),
            },
            SgParam {
                name: "uv_scale".into(),
                default: SgParamValue::Vec2([1.0, 2.0]),
                is_static: false,
                range: None,
                exposed: true,
                options: None,
                desc: None,
                sampler: None,

                count: None,
                array_defaults: Vec::new(),
            },
            SgParam {
                name: "alb".into(),
                default: SgParamValue::Vec3([0.2, 0.3, 0.4]),
                is_static: false,
                range: None,
                exposed: true,
                options: None,
                desc: None,
                sampler: None,

                count: None,
                array_defaults: Vec::new(),
            },
            SgParam {
                name: "nrm".into(),
                default: SgParamValue::Vec3([0.0, 1.0, 0.0]),
                is_static: false,
                range: None,
                exposed: true,
                options: None,
                desc: None,
                sampler: None,

                count: None,
                array_defaults: Vec::new(),
            },
        ],
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::ParamInt {
                    name: "count".into(),
                },
            ),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::ParamBool {
                    name: "flag".into(),
                },
            ),
            n(3, 0.0, 0.0, SgNodeKind::Select),
            n(
                4,
                0.0,
                0.0,
                SgNodeKind::ParamVec2 {
                    name: "uv_scale".into(),
                },
            ),
            n(5, 0.0, 0.0, SgNodeKind::Dot),
            n(6, 0.0, 0.0, SgNodeKind::ParamVec3 { name: "alb".into() }),
            n(7, 0.0, 0.0, SgNodeKind::ParamVec3 { name: "nrm".into() }),
            n(8, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        // Select(1.0, 0.0, flag) → metallic; Dot(uv_scale) → custom_lighting.
        edges: vec![
            e(1, 0, 8, 1),
            e(2, 0, 3, 2),
            e(3, 0, 8, 2),
            e(4, 0, 5, 0),
            e(5, 0, 8, 5),
            e(6, 0, 8, 0),
            e(7, 0, 8, 4),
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
    // Слоты по имени: alb=0, count=1, flag=2, nrm=3, uv_scale=4.
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(
        src.contains("let sg1_0 = sg_params.data[1].x;"),
        "Int — f32-чтение"
    );
    assert!(
        src.contains("sg_params.data[2].x > 0.5"),
        "Bool — bool-выход"
    );
    assert!(src.contains("sg_params.data[4].xy"), "vec2 — свизл xy");
    assert!(src.contains("sg_params.data[0].xyz"), "vec3 — свизл xyz");
    assert!(src.contains("select("), "Bool в cond селекта");
}

/// SG22a: страница упаковывает новые типы (Int/Bool в .x как f32,
/// vec2/vec3 в начало строки), оверрайды перекрывают дефолты.
#[test]
fn sg22_params_page_packs_new_types() {
    let mut g = ShaderGraph::new_surface("упаковка");
    g.params = vec![
        SgParam {
            name: "b".into(),
            default: SgParamValue::Bool(false),
            is_static: false,
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,

            count: None,
            array_defaults: Vec::new(),
        },
        SgParam {
            name: "i".into(),
            default: SgParamValue::Int(SgInt(7)),
            is_static: false,
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,

            count: None,
            array_defaults: Vec::new(),
        },
        SgParam {
            name: "v2".into(),
            default: SgParamValue::Vec2([3.0, 4.0]),
            is_static: false,
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,

            count: None,
            array_defaults: Vec::new(),
        },
        SgParam {
            name: "v3".into(),
            default: SgParamValue::Vec3([5.0, 6.0, 7.0]),
            is_static: false,
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,

            count: None,
            array_defaults: Vec::new(),
        },
    ];
    let (page, missing, _) = params_page(&g, &mut |_| None, &BTreeMap::new());
    assert!(missing.is_empty());
    // Слоты: b=0, i=1, v2=2, v3=3.
    assert_eq!(page[0], 0.0);
    assert_eq!(page[4], 7.0);
    assert_eq!(&page[8..12], &[3.0, 4.0, 0.0, 0.0]);
    assert_eq!(&page[12..16], &[5.0, 6.0, 7.0, 0.0]);
    // Оверрайд флага переворачивает .x.
    let mut over = BTreeMap::new();
    over.insert("b".to_string(), SgParamValue::Bool(true));
    let (page2, ..) = params_page(&g, &mut |_| None, &over);
    assert_eq!(page2[0], 1.0);
}

/// SG22a: статические Int/Bool рулят StaticSwitch (≠0 / true — ветка
/// «true»), мёртвая ветка и её подграф не эмитятся.
#[test]
fn sg22_static_int_bool_switch() {
    let mk = |mode: i32, on: bool| {
        // new_surface уже несёт SurfaceOutput (id 1): roughness-порт 1,
        // metallic-порт 2.
        let mut g = ShaderGraph::new_surface("статы-типы");
        g.params = vec![
            SgParam {
                name: "mode".into(),
                default: SgParamValue::Int(SgInt(mode)),
                is_static: true,
                range: None,
                exposed: true,
                options: None,
                desc: None,
                sampler: None,

                count: None,
                array_defaults: Vec::new(),
            },
            SgParam {
                name: "on".into(),
                default: SgParamValue::Bool(on),
                is_static: true,
                range: None,
                exposed: true,
                options: None,
                desc: None,
                sampler: None,

                count: None,
                array_defaults: Vec::new(),
            },
        ];
        g.nodes.extend([
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::StaticSwitch {
                    name: "mode".into(),
                },
            ),
            n(3, 0.0, 0.0, SgNodeKind::StaticSwitch { name: "on".into() }),
            n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 9.0 }),
            n(5, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 7.0 }),
            n(6, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 5.0 }),
            n(7, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 3.0 }),
        ]);
        g.edges = vec![
            e(4, 0, 2, 0),
            e(5, 0, 2, 1),
            e(6, 0, 3, 0),
            e(7, 0, 3, 1),
            e(2, 0, 1, 1),
            e(3, 0, 1, 2),
        ];
        g
    };
    // mode=1 (≠0) → ветка true (константа 9.0); on=false → ветка false
    // (3.0). Константы едут в страницу SG17a: слоты по id — 4→16,
    // 5→17, 6→18, 7→19; мёртвая ветка своего слота не читает.
    let src = fragment_source(MESH_WGSL, Some(&mk(1, false))).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(
        src.contains(&format!(
            "let sg2_0 = sg_params.data[{c0}].x;",
            c0 = SG_CONST_BASE
        )),
        "Int: ≠0 → true-ветка"
    );
    assert!(
        !src.contains(&format!("sg_params.data[{c1}]", c1 = SG_CONST_BASE + 1)),
        "мёртвая false-ветка Int не эмитится"
    );
    assert!(
        src.contains(&format!(
            "let sg3_0 = sg_params.data[{c3}].x;",
            c3 = SG_CONST_BASE + 3
        )),
        "Bool: false → false-ветка"
    );
    assert!(
        !src.contains(&format!("sg_params.data[{c2}]", c2 = SG_CONST_BASE + 2)),
        "мёртвая true-ветка Bool не эмитится"
    );
    // Инверсии.
    let src2 = fragment_source(MESH_WGSL, Some(&mk(0, true))).unwrap();
    assert!(src2.contains(&format!(
        "let sg2_0 = sg_params.data[{c1}].x;",
        c1 = SG_CONST_BASE + 1
    )));
    assert!(src2.contains(&format!(
        "let sg3_0 = sg_params.data[{c2}].x;",
        c2 = SG_CONST_BASE + 2
    )));
}

/// SG22a: нода ждёт свой тип параметра — несовпадение даёт BadParam.
#[test]
fn sg22_param_kind_type_mismatch() {
    let mut g = ShaderGraph::new_surface("мисматч");
    g.params.push(SgParam {
        name: "x".into(),
        default: SgParamValue::Scalar(1.0),
        is_static: false,
        range: None,
        exposed: true,
        options: None,
        desc: None,
        sampler: None,

        count: None,
        array_defaults: Vec::new(),
    });
    g.nodes
        .push(n(2, 0.0, 0.0, SgNodeKind::ParamInt { name: "x".into() }));
    g.edges.push(e(2, 0, 1, 1));
    let err = fragment_source(MESH_WGSL, Some(&g)).unwrap_err();
    assert!(
        matches!(err, SgError::BadParam { ref reason, .. } if reason.contains("целое")),
        "ожидалась ошибка типа, got: {err:?}"
    );
}

/// Снапшот пинов ноды «Параметры поверхности» под тестовый layout.
fn params_node(_id: u64) -> SgNodeKind {
    SgNodeKind::SurfaceParameters {
        params: vec![
            SgFnPin {
                name: "wipe".into(),
                ty: "f32".into(),
                default: String::new(),
            },
            SgFnPin {
                name: "count".into(),
                ty: "i32".into(),
                default: String::new(),
            },
            SgFnPin {
                name: "mask".into(),
                ty: "u32".into(),
                default: String::new(),
            },
        ],
    }
}

/// Layout кадра: wipe f32, count i32, mask u32.
fn custom_layout(names: &[(&str, SgCustomKind)]) -> SgCustomParams {
    SgCustomParams {
        surface: names
            .iter()
            .map(|(n, k)| SgCustomParam {
                name: n.to_string(),
                kind: *k,
            })
            .collect(),
        material: Vec::new(),
        global: Vec::new(),
    }
}

/// 42a: нода читает built-in слова и параметры layout'а — смещения по
/// имени, биткасты по типу слова; декларация буфера — b9, строки
/// block_rows. Скаляры на векторных входах сплатятся.
#[test]
fn surface_parameters_emits_block_reads() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "параметры".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, params_node(1)),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0), // object_id → base_color (сплат)
            e(1, 4, 2, 1), // wipe f32 → roughness
            e(1, 5, 2, 2), // count i32 → metalness
            e(1, 6, 2, 3), // mask u32 → emissive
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
    let custom = custom_layout(&[
        ("wipe", SgCustomKind::F32),
        ("count", SgCustomKind::I32),
        ("mask", SgCustomKind::U32),
    ]);
    let src = fragment_source_with(MESH_WGSL, &g, &BTreeMap::new(), &NoFnSource, &custom).unwrap();
    validate_wgsl(&src).unwrap();
    // Built-in vec4: слова 0..4 строки 0 из блока на 2 строки (7 слов).
    assert!(
        src.contains("f32(sg_surface_params[in.obj * 2 + 0].x)"),
        "object_id: {src}"
    );
    // Параметры: слова 4.. — строка 1, биткаст по типу слова.
    assert!(src.contains("bitcast<f32>(sg_surface_params[in.obj * 2 + 1].x)"));
    assert!(src.contains("f32(bitcast<i32>(sg_surface_params[in.obj * 2 + 1].y))"));
    assert!(src.contains("f32(sg_surface_params[in.obj * 2 + 1].z)"));
    // Декларация: плоский array<vec4<u32>> (элемент 16 Б — min_binding_size
    // лейаута не зависит от layout), биндинг 9.
    assert!(
        src.contains(
            "@group(1) @binding(9) var<storage, read> sg_surface_params: array<vec4<u32>>;"
        ),
        "декларация буфера: {src}"
    );
}

/// 42a: без layout'а кадра (панель/экспорт) имя не резолвится —
/// внятная ошибка варианта, а не нули.
#[test]
fn surface_parameters_without_layout_errors() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "без layout".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, params_node(1)),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 4, 2, 1)],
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
    let err = fragment_source(MESH_WGSL, Some(&g))
        .unwrap_err()
        .to_string();
    assert!(err.contains("wipe"), "имя параметра в ошибке: {err}");
}

/// 42a: устаревший снапшот (параметр удалён из layout'а) — ошибка
/// варианта, не чтение чужого слова.
#[test]
fn surface_parameters_unknown_name_errors() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "устаревший".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, params_node(1)),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 4, 2, 1)],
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
    let custom = custom_layout(&[("другое", SgCustomKind::F32)]);
    let err = fragment_source_with(MESH_WGSL, &g, &BTreeMap::new(), &NoFnSource, &custom)
        .unwrap_err()
        .to_string();
    assert!(err.contains("нет в layout"), "{err}");
}

/// 42a: буфер блоков биндит только surface-класс — glass даёт
/// NodeKindForbidden.
#[test]
fn surface_parameters_surface_only() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Glass,
        name: "стекло".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, params_node(1)),
            n(2, 0.0, 0.0, SgNodeKind::GlassOutput),
        ],
        edges: vec![e(1, 0, 2, 0)],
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
    let err = fragment_source(GLASS_WGSL, Some(&g))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("параметры поверхности доступны surface/MaterialPass-графам"),
        "{err}"
    );
}

/// 42a: снапшот пинов едет через YAML (ассет .gsg) без потерь;
/// смена снапшота — другая структура варианта.
#[test]
fn surface_parameters_round_trip_and_key() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "снапшот".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, params_node(1)),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 4, 2, 1)],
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
        g.nodes[0].kind.outputs().len(),
        7,
        "4 built-in + 3 параметра"
    );
    let text = g.to_gsg_string().unwrap();
    let back = ShaderGraph::from_gsg_str(&text).unwrap();
    let SgNodeKind::SurfaceParameters { params } = &back.nodes[0].kind else {
        panic!("нода потерялась при round-trip");
    };
    assert_eq!(params.len(), 3);
    assert_eq!(params[1].name, "count");
    assert_eq!(params[1].ty, "i32");
    // Снапшот — структура: другой набор пинов — другой ключ варианта.
    let mut other = g.clone();
    other.nodes[0].kind = SgNodeKind::SurfaceParameters {
        params: vec![SgFnPin {
            name: "wipe".into(),
            ty: "f32".into(),
            default: String::new(),
        }],
    };
    assert_ne!(g.structure_key(), other.structure_key());
}

/// 42b: «Параметры материала» — слова из материального набора layout'а,
/// буфер b10 sg_material_params; декларация зеркальна поверхностной.
#[test]
fn material_parameters_emits_block_reads() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "материал".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::MaterialParameters {
                    params: vec![
                        SgFnPin {
                            name: "gain".into(),
                            ty: "f32".into(),
                            default: String::new(),
                        },
                        SgFnPin {
                            name: "seed".into(),
                            ty: "i32".into(),
                            default: String::new(),
                        },
                    ],
                },
            ),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0), // object_id → base_color (сплат)
            e(1, 4, 2, 1), // gain f32 → roughness
            e(1, 5, 2, 2), // seed i32 → metalness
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
    let custom = SgCustomParams {
        surface: vec![SgCustomParam {
            name: "чужое".into(),
            kind: SgCustomKind::F32,
        }],
        material: vec![
            SgCustomParam {
                name: "gain".into(),
                kind: SgCustomKind::F32,
            },
            SgCustomParam {
                name: "seed".into(),
                kind: SgCustomKind::I32,
            },
        ],
        global: Vec::new(),
    };
    let src = fragment_source_with(MESH_WGSL, &g, &BTreeMap::new(), &NoFnSource, &custom).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(
        src.contains("f32(sg_material_params[in.obj * 2 + 0].x)"),
        "object_id из материального буфера: {src}"
    );
    assert!(src.contains("bitcast<f32>(sg_material_params[in.obj * 2 + 1].x)"));
    assert!(src.contains("f32(bitcast<i32>(sg_material_params[in.obj * 2 + 1].y))"));
    // Декларация b10; поверхностный буфер граф не использует.
    assert!(
        src.contains(
            "@group(1) @binding(10) var<storage, read> sg_material_params: array<vec4<u32>>;"
        ),
        "декларация b10: {src}"
    );
    assert!(!src.contains("@binding(9)"), "лишний b9: {src}");
}

/// 42b: материальный набор едет через YAML и меняет структуру варианта.
#[test]
fn material_parameters_round_trip_and_key() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "материал-снапшот".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::MaterialParameters {
                    params: vec![SgFnPin {
                        name: "mat_g".into(),
                        ty: "f32".into(),
                        default: String::new(),
                    }],
                },
            ),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 4, 2, 1)],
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
        g.nodes[0].kind.outputs().len(),
        5,
        "4 built-in + 1 параметр"
    );
    let text = g.to_gsg_string().unwrap();
    let back = ShaderGraph::from_gsg_str(&text).unwrap();
    let SgNodeKind::MaterialParameters { params } = &back.nodes[0].kind else {
        panic!("нода потерялась при round-trip");
    };
    assert_eq!(params[0].name, "mat_g");
    let mut other = g.clone();
    other.nodes[0].kind = SgNodeKind::MaterialParameters { params: Vec::new() };
    assert_ne!(g.structure_key(), other.structure_key());
}

/// SG22i: константы новых баз WGSL — литералы со суффиксами (u32/f16),
/// векторы i/u/h — конструкторы predeclared-алиасов, bool-вектор —
/// spelled-форма vecN<bool>.
#[test]
fn sg22i_const_literals_of_new_wgsl_types() {
    let mk = |ty: SgParamType, value: SgParamValue| SgConst {
        name: "K".into(),
        ty,
        value,
    };
    let u = mk(SgParamType::U32, SgParamValue::Int(SgInt(7)));
    assert_eq!(u.wgsl_decl(), "const K: u32 = 7u;");
    let h = mk(SgParamType::F16, SgParamValue::Scalar(1.5));
    assert_eq!(h.wgsl_decl(), "const K: f16 = 1.5h;");
    let iv = mk(SgParamType::IVec3, SgParamValue::Vec3([1.0, 2.0, 3.0]));
    let bv = mk(
        SgParamType::BVec4,
        SgParamValue::Color([1.0, 0.0, 2.0, 0.0]),
    );
    let uv = mk(SgParamType::UVec2, SgParamValue::Vec2([1.0, 0.0]));
    assert_eq!(uv.wgsl_decl(), "const K: vec2u = vec2u(1u, 0u);");
    let bv = mk(
        SgParamType::BVec4,
        SgParamValue::Color([1.0, 0.0, 2.0, 0.0]),
    );
    assert_eq!(
        bv.wgsl_decl(),
        "const K: vec4<bool> = vec4<bool>(true, false, true, false);"
    );
    let c = mk(
        SgParamType::Color,
        SgParamValue::Color([1.0, 0.0, 0.0, 1.0]),
    );
    let f = mk(SgParamType::Scalar, SgParamValue::Scalar(0.5));
    assert_eq!(f.wgsl_decl(), "const K: f32 = 0.5;");
    let c = mk(
        SgParamType::Color,
        SgParamValue::Color([1.0, 0.0, 0.0, 1.0]),
    );
    assert_eq!(c.wgsl_decl(), "const K: vec4f = vec4f(1.0, 0.0, 0.0, 1.0);");
}

/// SG22i: старые .gsg без поля `ty` грузятся — тип восстанавливается из
/// значения (фолбэк Deserialize).
#[test]
fn sg22i_const_deserialize_without_ty_falls_back_to_value() {
    let back: SgConst = serde_yaml_ng::from_str("name: BOOST\nvalue: [0.1, 0.2]").unwrap();
    assert_eq!(back.ty, SgParamType::Vec2);
    let back: SgConst = serde_yaml_ng::from_str("name: K\nvalue: 1.5").unwrap();
    assert_eq!(back.ty, SgParamType::Scalar);
    // Явное поле побеждает (новые файлы).
    let back: SgConst = serde_yaml_ng::from_str("name: K\nty: uvec2\nvalue: [1.0, 0.0]").unwrap();
    assert_eq!(back.ty, SgParamType::UVec2);
    assert_eq!(back.wgsl_decl(), "const K: vec2u = vec2u(1u, 0u);");
}

/// SG22i: константы новых баз читаются приведением к float-порту
/// (`f32(K)`, `vec2f(K)`) — WGSL валиден naga; `enable f16;` стоит первым
/// в шапке (выше uniform-деклараций).
#[test]
fn sg22i_new_base_consts_read_via_cast_and_validate() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Post,
        name: "константы i/u/h".into(),
        params: Vec::new(),
        consts: vec![
            SgConst {
                name: "K_U".into(),
                ty: SgParamType::U32,
                value: SgParamValue::Int(SgInt(7)),
            },
            SgConst {
                name: "K_H".into(),
                ty: SgParamType::F16,
                value: SgParamValue::Scalar(1.5),
            },
            SgConst {
                name: "K_I2".into(),
                ty: SgParamType::IVec2,
                value: SgParamValue::Vec2([1.0, 2.0]),
            },
        ],
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::NamedConst {
                    name: "K_U".into(),
                    ty: SgParamType::U32,
                },
            ),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::NamedConst {
                    name: "K_H".into(),
                    ty: SgParamType::F16,
                },
            ),
            n(3, 0.0, 0.0, SgNodeKind::Add),
            n(
                4,
                0.0,
                0.0,
                SgNodeKind::NamedConst {
                    name: "K_I2".into(),
                    ty: SgParamType::IVec2,
                },
            ),
            n(5, 0.0, 0.0, SgNodeKind::SplitVec2),
            n(6, 0.0, 0.0, SgNodeKind::CombineVec3),
            n(7, 0.0, 0.0, SgNodeKind::PostOutput),
        ],
        edges: vec![
            e(1, 0, 3, 0),
            e(2, 0, 3, 1),
            e(4, 0, 5, 0),
            e(5, 0, 6, 0),
            e(3, 0, 6, 1),
            e(3, 0, 6, 2),
            e(6, 0, 7, 0),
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
    let src = fragment_source(POST_WGSL, Some(&g)).unwrap();
    assert!(
        src.starts_with("enable f16;\n"),
        "директива — первой строкой"
    );
    assert!(src.contains("const K_U: u32 = 7u;"));
    assert!(src.contains("const K_H: f16 = 1.5h;"));
    assert!(src.contains("const K_I2: vec2i = vec2i(1, 2);"));
    assert!(src.contains("let sg3_0 = (f32(K_U) + f32(K_H));"), "{src}");
    assert!(src.contains("let sg5_0 = vec2f(K_I2).x;"), "{src}");
    validate_wgsl(&src).unwrap();
}

fn sg42f_array_param(name: &str, n: u8, defaults: &[f32]) -> SgParam {
    SgParam {
        name: name.into(),
        default: SgParamValue::Scalar(0.5),
        is_static: false,
        range: None,
        exposed: true,
        options: None,
        desc: None,
        sampler: None,
        count: Some(n),
        array_defaults: defaults.to_vec(),
    }
}

/// Раскладка страницы: массив занимает count строк подряд со своего слота,
/// последующие параметры сдвигаются (слот t = 5 при a + w[4]); элементы —
/// из array_defaults, оверрайд «w[2]» перекрывает элемент 2.
#[test]
fn sg42f_array_page_rows_and_slots() {
    let mut g = ShaderGraph::new_surface("42f");
    g.params.push(SgParam {
        name: "a".into(),
        default: SgParamValue::Scalar(0.25),
        is_static: false,
        range: None,
        exposed: true,
        options: None,
        desc: None,
        sampler: None,
        count: None,
        array_defaults: Vec::new(),
    });
    g.params
        .push(sg42f_array_param("w", 4, &[1.0, 2.0, 3.0, 4.0]));
    let mut ov = BTreeMap::new();
    ov.insert("w[2]".to_string(), SgParamValue::Scalar(9.0));
    let (page, _, _) = crate::shader_graph::params::params_page(&g, &mut |_| None, &ov);
    let row = |i: usize| page[i * 4];
    assert_eq!(row(0), 0.25, "a — слот 0");
    assert_eq!(row(1), 1.0);
    assert_eq!(row(2), 2.0);
    assert_eq!(row(3), 9.0, "оверрайд w[2]");
    assert_eq!(row(4), 4.0);
    // Слот следующего параметра — 5: текстура с пустым путём даёт слой 0.
    let mut g2 = g.clone();
    g2.params.push(SgParam {
        name: "t".into(),
        default: SgParamValue::Texture(crate::shader_graph::SgTexture::default()),
        is_static: false,
        range: None,
        exposed: true,
        options: None,
        desc: None,
        sampler: None,
        count: None,
        array_defaults: Vec::new(),
    });
    let (page2, _, _) =
        crate::shader_graph::params::params_page(&g2, &mut |_| None, &BTreeMap::new());
    // Канонайзер сортирует по имени: a(строка 0), t(1), w[4](2..5).
    assert_eq!(
        page2[1 * 4],
        crate::textures::MISSING_TEXTURE_LAYER as f32,
        "t — слот 1 (текстуры нет — слой missing)"
    );
    assert_eq!(page2[2 * 4], 1.0, "w — слот 2 после a и t");
    assert_eq!(page2[5 * 4], 4.0, "w[3] — последняя строка массива");
}

/// Кодоген ParamArray: динамический индекс с клампом к [0, count-1] и
/// кумулятивным слотом; ParamScalar на массиве — ошибка.
#[test]
fn sg42f_param_array_codegen_and_guards() {
    let mut g = ShaderGraph::new_surface("42f");
    g.params
        .push(sg42f_array_param("w", 4, &[1.0, 2.0, 3.0, 4.0]));
    g.nodes
        .push(n(2, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }));
    g.nodes
        .push(n(3, 0.0, 0.0, SgNodeKind::ParamArray { name: "w".into() }));
    g.edges.push(e(2, 0, 3, 0));
    g.edges.push(e(3, 0, 1, 0));
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains(&format!(
        "sg_params.data[0 + min(max(i32(sg_params.data[{c0}].x), 0), 4 - 1)].x",
        c0 = SG_CONST_BASE
    )));

    // ParamScalar на массиве — ошибка варианта.
    let mut bad = ShaderGraph::new_surface("42f_bad");
    bad.params
        .push(sg42f_array_param("w", 4, &[1.0, 2.0, 3.0, 4.0]));
    bad.nodes
        .push(n(2, 0.0, 0.0, SgNodeKind::ParamScalar { name: "w".into() }));
    bad.edges.push(e(2, 0, 1, 1));
    let err = fragment_source(MESH_WGSL, Some(&bad)).unwrap_err();
    assert!(err.to_string().contains("Элемент массива"), "{err}");

    // Валидация декларации: массив на Color и статический массив — ошибки.
    let mut bad2 = ShaderGraph::new_surface("42f_bad2");
    let mut p = sg42f_array_param("w", 4, &[1.0, 2.0, 3.0, 4.0]);
    p.default = SgParamValue::Color([0.0; 4]);
    bad2.params.push(p);
    bad2.nodes
        .push(n(2, 0.0, 0.0, SgNodeKind::ParamArray { name: "w".into() }));
    bad2.edges.push(e(2, 0, 1, 0));
    assert!(fragment_source(MESH_WGSL, Some(&bad2)).is_err());

    // Переполнение страницы: 8 строк массива плюс скаляры превышают общий лимит на одну строку.
    let mut bad3 = ShaderGraph::new_surface("42f_bad3");
    bad3.params.push(sg42f_array_param("w", 8, &[0.0; 8]));
    for i in 0..(MAX_SG_PARAMS + 1 - 8) {
        bad3.params.push(SgParam {
            name: format!("p{i}"),
            default: SgParamValue::Scalar(0.5),
            is_static: false,
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,
            count: None,
            array_defaults: Vec::new(),
        });
    }
    bad3.nodes
        .push(n(2, 0.0, 0.0, SgNodeKind::ParamArray { name: "w".into() }));
    bad3.nodes
        .push(n(3, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.0 }));
    bad3.edges.push(e(3, 0, 2, 0));
    bad3.edges.push(e(2, 0, 1, 0));
    let err = fragment_source(MESH_WGSL, Some(&bad3)).unwrap_err();
    assert!(err.to_string().contains("строк страницы"), "{err}");
}

/// Структурность: смена count меняет ключ варианта, смена ЗНАЧЕНИЙ
/// элементов (array_defaults) — нет (едут страницей).
#[test]
fn sg42f_structure_key() {
    let mut g = ShaderGraph::new_surface("42f");
    g.params
        .push(sg42f_array_param("w", 4, &[1.0, 2.0, 3.0, 4.0]));
    g.nodes
        .push(n(2, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.0 }));
    g.nodes
        .push(n(3, 0.0, 0.0, SgNodeKind::ParamArray { name: "w".into() }));
    g.edges.push(e(3, 0, 1, 0));
    g.edges.push(e(2, 0, 3, 0));
    let base = g.structure_key();
    g.params[0].array_defaults = vec![9.0, 9.0, 9.0, 9.0];
    assert_eq!(base, g.structure_key(), "значения элементов не структурны");
    g.params[0].count = Some(5);
    g.params[0].array_defaults = vec![1.0, 2.0, 3.0, 4.0, 5.0];
    assert_ne!(base, g.structure_key(), "count структурен");
}

#[test]
fn static_params_do_not_shift_uniform_rows() {
    let mut g = ShaderGraph::new_surface("static and dynamic parameter layout");
    let param = |name: &str, value: f32, is_static: bool| SgParam {
        name: name.into(),
        default: SgParamValue::Scalar(value),
        is_static,
        exposed: true,
        options: None,
        range: None,
        desc: None,
        sampler: None,
        count: None,
        array_defaults: vec![],
    };
    g.params = vec![
        param("a_static", 7.0, true),
        param("b_dynamic", 0.25, false),
        param("c_static", 9.0, true),
        param("d_dynamic", 0.75, false),
    ];
    g.nodes.push(n(
        2,
        0.0,
        0.0,
        SgNodeKind::ParamScalar {
            name: "b_dynamic".into(),
        },
    ));
    g.nodes.push(n(
        3,
        0.0,
        0.0,
        SgNodeKind::ParamScalar {
            name: "d_dynamic".into(),
        },
    ));
    g.edges.extend([e(2, 0, 1, 1), e(3, 0, 1, 2)]);
    let (page, _, key) = params_page(&g, &mut |_| None, &BTreeMap::new());
    assert_eq!(page[0], 0.25);
    assert_eq!(page[4], 0.75);
    assert_eq!(page[8], 0.0);
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("sg_params.data[0].x"));
    assert!(src.contains("sg_params.data[1].x"));
    let (_, _, static_override_key) = params_page(
        &g,
        &mut |_| None,
        &BTreeMap::from([("a_static".into(), SgParamValue::Scalar(2.0))]),
    );
    assert_eq!(key, static_override_key);
}
