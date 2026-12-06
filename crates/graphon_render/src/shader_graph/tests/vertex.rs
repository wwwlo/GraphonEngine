use super::*;

/// Текстурная нода с мип-режимом LOD легальна в vertex-стадии (как в
/// Unity: LOD — единственный режим в Vertex-контексте): textureSampleLevel
/// без производных валиден в vs. Стандартный режим — по-прежнему отказ
/// (тест texture_in_vertex_chain_rejected выше).
#[test]
fn sg_texture_lod_allowed_in_vertex() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "vertex LOD".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::SampleTexture {
                    mip: SgMipMode::Lod,
                    ty: Default::default(),
                    space: Default::default(),
                },
            ),
            n(2, 0.0, 0.0, SgNodeKind::VertexOutput),
            n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    // Блок вставлен в ОБЕ vs-функции (vs_mesh и vs_mesh_skinned); в каждой —
    // по выборке на выходной пин ноды (SG46c: шесть пинов rgb/a/rgba/r/g/b):
    // 6 × 2 = 12.
    let want =
        "textureSampleLevel(material_tex, material_sampler, in.uv, i32(object.info.w + 0.5), 0.0)";
    assert_eq!(
        src.matches(want).count(),
        12,
        "LOD-выборка должна быть в обеих vs-функциях (по разу на выходной пин)"
    );
}

/// Волна по вершинам: блок генерируется в ОБЕ vs-функции (vs_pos/
/// vs_nrm/vs_tan), фрагментная часть не трогается, WGSL валиден.
#[test]
fn vertex_stage_wave_deforms_both_functions() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "волна".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::VertexPosition),
            n(2, 0.0, 0.0, SgNodeKind::Time),
            n(3, 0.0, 0.0, SgNodeKind::Add),
            n(4, 0.0, 0.0, SgNodeKind::Sin),
            n(5, 0.0, 0.0, SgNodeKind::VertexOutput),
            n(6, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 0, 3, 0), e(2, 0, 3, 1), e(3, 0, 4, 0), e(4, 0, 5, 0)],
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        subgraphs: Vec::new(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    // Оператор применения — в обеих vs-функциях, фрагмент чист.
    assert_eq!(src.matches("vs_pos = vs_pos + sg4_0;").count(), 2);
    assert!(src.contains("vs_nrm = vs_nrm + vec3f(0.0);"));
    assert!(src.contains("vs_tan = vs_tan + vec3f(0.0);"));
    assert!(src.contains("vertex-стадия"));
    // Фрагментные финалы на месте.
    assert!(src.contains("let sg_albedo = "));
}

/// Граф без ноды VertexOutput: вершинные маркеры вырезаны, операторов
/// смещения нет — геометрия бит-в-бит прежняя.
#[test]
fn no_vertex_output_leaves_markers_empty() {
    let g = ShaderGraph::new_surface("legacy");
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(!src.contains(SG_VS_BEGIN) && !src.contains(SG_VS_END));
    assert!(!src.contains("vs_pos = vs_pos +"));
    assert!(src.contains("var vs_pos = morph_position(object,vi,in.pos,false);"));
}

/// Текстурная нода в vertex-цепочке — NodeKindForbidden (textureSample
/// в vertex запрещён WGSL).
#[test]
fn texture_in_vertex_chain_rejected() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "текстура в вершине".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::SampleTexture {
                    mip: Default::default(),
                    ty: Default::default(),
                    space: Default::default(),
                },
            ),
            n(2, 0.0, 0.0, SgNodeKind::VertexOutput),
            n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    assert!(matches!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::NodeKindForbidden { node: 1, .. }
    ));
}

/// Нода vertex-стадии во фрагментной цепочке — запрещена: vs_pos живёт
/// только в vs-функциях.
#[test]
fn vertex_node_in_fragment_chain_rejected() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "вершина в фрагменте".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::VertexPosition),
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
        structs: Vec::new(),
        subgraphs: Vec::new(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    assert!(matches!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::NodeKindForbidden { node: 1, .. }
    ));
}

/// Две ноды VertexOutput — OutputCount; VertexOutput в post-графе —
/// NodeKindForbidden.
#[test]
fn vertex_output_count_and_kind_rules() {
    let double = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "две вершины".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::VertexOutput),
            n(2, 0.0, 0.0, SgNodeKind::VertexOutput),
            n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    assert_eq!(
        fragment_source(MESH_WGSL, Some(&double)).unwrap_err(),
        SgError::OutputCount { found: 2 }
    );
    let in_post = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Post,
        name: "вершина в посте".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::VertexOutput),
            n(2, 0.0, 0.0, SgNodeKind::PostOutput),
        ],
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    assert!(matches!(
        fragment_source(POST_WGSL, Some(&in_post)).unwrap_err(),
        SgError::NodeKindForbidden { node: 1, .. }
    ));
}

/// Тангент (мир) — только surface-графы; vertex-выход сериализуется
/// и меняет ключ структуры варианта.
#[test]
fn tangent_world_surface_only_and_serialization() {
    let glass = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Glass,
        name: "тангент в стекле".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::TangentWorld),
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    assert!(matches!(
        fragment_source(GLASS_WGSL, Some(&glass)).unwrap_err(),
        SgError::NodeKindForbidden { node: 1, .. }
    ));

    let mut g = ShaderGraph::new_surface("сериал");
    g.nodes.push(n(9, 40.0, 40.0, SgNodeKind::VertexOutput));
    let s = g.to_gsg_string().unwrap();
    assert!(s.contains("kind: vertex-output"), "{s}");
    let back = ShaderGraph::from_gsg_str(&s).unwrap();
    assert!(back
        .nodes
        .iter()
        .any(|x| matches!(x.kind, SgNodeKind::VertexOutput)));
    // Ключ структуры чувствителен к vertex-части (варианты перекомпилируются).
    let without = ShaderGraph::new_surface("сериал");
    assert_ne!(g.structure_key(), without.structure_key());
}

/// SG46d: трипланар с мип-режимом LOD во vertex-цепочке — по-прежнему
/// NodeKindForbidden: его входы по умолчанию — фрагментные varying'и
/// (in.world/in.normal), во входах vs-функции их нет — исключение
/// LOD-only к трипланару не применяется.
#[test]
fn sg46d_triplanar_lod_in_vertex_rejected() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "трипланар в вершине".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::TriplanarTexture {
                    path: String::new(),
                    clamp: false,
                    mip: SgMipMode::Lod,
                    sampler: None,
                },
            ),
            n(2, 0.0, 0.0, SgNodeKind::VertexOutput),
            n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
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
        render_state: SgRenderState::default(),
    };
    assert!(matches!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::NodeKindForbidden { node: 1, .. }
    ));
}

/// SG46e: Normal-текстура в vertex-цепочке — NodeKindForbidden даже с
/// мип-режимом LOD: нормаль тянет geom_n/in.tangent и data-слой материала,
/// во входах vs-функции их нет.
#[test]
fn sg46e_normal_in_vertex_rejected() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "normal в вершине".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::SampleTexture {
                    mip: SgMipMode::Lod,
                    ty: SgTexType::Normal,
                    space: SgNormalSpace::Tangent,
                },
            ),
            n(2, 0.0, 0.0, SgNodeKind::VertexOutput),
            n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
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
        render_state: SgRenderState::default(),
    };
    assert!(matches!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::NodeKindForbidden { node: 1, .. }
    ));
}
