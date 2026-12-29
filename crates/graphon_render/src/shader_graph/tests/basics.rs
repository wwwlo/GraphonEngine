use super::*;

/// Регрессия: дизер квантования нормали при записи GBuffer1. Без ±½ LSB
/// дизера ячейки кодирования прорисовываются на гладких поверхностях узким
/// лобом GGX полигональными ступенями («зеркальный блеск с градиентом»).
/// Запись — через общий pack_gbuffer1 (common.wgsl): кодировка и дизер
/// по режиму frame.normals.x. Правка обязана сохранить дизер и на
/// write-пути, и на debug-replace путях ensure.rs.
#[test]
fn gbuffer_normal_write_is_dithered() {
    assert!(
        MESH_WGSL.contains(
            "out.gbuffer1 = pack_gbuffer1(dither_guide_normal(surface.n_view), rough, in.pos.xy);"
        ),
        "запись gbuffer1 вне pack_gbuffer1 (кодировка+дизер квантования)"
    );
    assert!(
        COMMON_WGSL.contains("fn pack_gbuffer1("),
        "pack_gbuffer1 живёт в common.wgsl"
    );
    assert!(
        COMMON_WGSL.contains("hash12(pix + vec2f(17.0, 29.0))"),
        "дизер нормали: второй независимый хэш обязателен (иначе x/y коррелированы)"
    );
}

/// Без графа источник возвращается байт-в-байт (дефолтный путь не трогаем).
#[test]
fn no_graph_returns_source_verbatim() {
    assert_eq!(fragment_source(MESH_WGSL, None).unwrap(), MESH_WGSL);
}

/// Пустой граф (один выход без связей) генерирует валидный блок:
/// дефолты портов выхода воспроизводят дефолтную поверхность.
#[test]
fn empty_graph_generates_valid_default_surface() {
    let g = ShaderGraph::new_surface("пустой");
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg_albedo = object.albedo.rgb;"));
    assert!(src.contains("let sg_rough = object.params.x;"));
    assert!(src.contains("let sg_emissive = sg_albedo * object.params.z;"));
    assert!(!src.contains(SG_BEGIN) && !src.contains(SG_END));
}

/// Пресет «Unlit» (SG12): цвет слота × Tint идёт и в albedo, и в
/// emissive; shading model = 2 — light-пасс пропускает и прямой свет,
/// и GI. Полный модуль парсится и валидируется.
#[test]
fn unlit_preset_generates_valid_surface() {
    let g = ShaderGraph::new_unlit("unlit");
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg_shading_model = 2.0;"));
    assert!(src.contains("let sg_albedo = sg3_0;"));
    assert!(src.contains("let sg_emissive = sg3_0;"));
}

/// Пресет «Custom Lighting» (аналог Unity Shader Graph Custom Lighting):
/// ламберт от солнца × тень атласа + ambient + цикл точечных огней
/// считаются в графе, итог идёт в emissive при shading model = 2.
/// Полный модуль парсится и валидируется.
#[test]
fn custom_lighting_preset_generates_valid_surface() {
    let g = ShaderGraph::new_custom_lighting("custom lighting");
    let src = fragment_source(MESH_WGSL, Some(&g))
        .unwrap_or_else(|e| panic!("кодоген отверг пресет: {e}"));
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg_shading_model = 2.0;"));
    assert!(src.contains("let sg_albedo = sg4_0;"));
    assert!(src.contains("let sg_custom_diffuse = sg36_0;"));
    // Свет считается в графе: тень атласа и цикл точечных присутствуют.
    assert!(src.contains("sg_custom_shadow"));
    assert!(src.contains("for ("));
}

/// Пресет «Custom Lighting» переживает запись .gsg без потерь.
#[test]
fn custom_lighting_preset_roundtrip_gsg() {
    let g = ShaderGraph::new_custom_lighting("custom lighting");
    let s = g.to_gsg_string().unwrap();
    let g2 = ShaderGraph::from_gsg_str(&s).unwrap();
    assert_eq!(g2.to_gsg_string().unwrap(), s);
    // Параметры: Tint и шероховатость наружу (оверрайдится в .gmat/.gsm).
    assert_eq!(g2.params.len(), 2);
    assert_eq!(g2.params[0].name, "Tint");
    assert_eq!(g2.params[1].name, "roughness");
    assert_eq!(g2.params[1].default, SgParamValue::Scalar(0.9));
    assert_eq!(g2.params[1].range, Some([0.0, 1.0]));
    assert_eq!(
        g2.nodes[0]
            .defaults
            .get("custom_lighting")
            .map(String::as_str),
        Some("2.0")
    );
    // Цикл точечных: Repeat-пара и явное сложение State + вклад огня.
    let input = g2
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::RepeatInput { .. }))
        .expect("Repeat Input");
    assert_eq!(input.kind.repeat_shape(), Some((input.id, 1, false)));
    assert!(g2.nodes.iter().any(|n| {
        matches!(n.kind, SgNodeKind::RepeatOutput { .. }) && n.kind.repeat_zone() == Some(input.id)
    }));
    assert!(g2.nodes.iter().any(|n| matches!(n.kind, SgNodeKind::Add)));
    assert!(!g2
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::RepeatCore { .. })));
}

/// Пресет «Unlit» переживает запись .gsg без потерь: каноническая
/// сериализация идентична после кругового преобразования, параметр
/// Tint на месте.
#[test]
fn unlit_preset_roundtrip_gsg() {
    let g = ShaderGraph::new_unlit("unlit");
    let s = g.to_gsg_string().unwrap();
    let g2 = ShaderGraph::from_gsg_str(&s).unwrap();
    assert_eq!(g2.to_gsg_string().unwrap(), s);
    assert_eq!(g2.params.len(), 1);
    assert_eq!(g2.params[0].name, "Tint");
    assert_eq!(
        g2.params[0].default,
        SgParamValue::Color([1.0, 1.0, 1.0, 1.0])
    );
    assert_eq!(
        g2.nodes[0]
            .defaults
            .get("custom_lighting")
            .map(String::as_str),
        Some("2.0")
    );
}

/// Демо-граф: альбедо = цвет × текстура, roughness = полосы по uv.x,
/// emissive = пульс времени. Полный модуль парсится и валидируется.
#[test]
fn demo_graph_codegen_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "демо".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 40.0, 40.0, SgNodeKind::ObjectAlbedo),
            n(
                2,
                40.0,
                160.0,
                SgNodeKind::SampleTexture {
                    mip: Default::default(),
                    ty: Default::default(),
                    space: Default::default(),
                },
            ),
            n(3, 260.0, 90.0, SgNodeKind::Multiply),
            n(4, 40.0, 300.0, SgNodeKind::Uv),
            n(13, 200.0, 300.0, SgNodeKind::SplitVec2),
            n(5, 340.0, 300.0, SgNodeKind::Multiply),
            n(6, 200.0, 380.0, SgNodeKind::ConstantScalar { value: 8.0 }),
            n(7, 480.0, 300.0, SgNodeKind::Fract),
            n(8, 620.0, 160.0, SgNodeKind::SurfaceOutput),
            n(9, 40.0, 470.0, SgNodeKind::Time),
            n(10, 200.0, 470.0, SgNodeKind::Sin),
            n(11, 340.0, 470.0, SgNodeKind::Abs),
        ],
        edges: vec![
            e(1, 0, 3, 0),
            e(2, 0, 3, 1), // texture.rgb → multiply.b
            e(4, 0, 13, 0),
            e(13, 0, 5, 0), // uv.x
            e(6, 0, 5, 1),
            e(5, 0, 7, 0),
            e(3, 0, 8, 0), // base_color
            e(7, 0, 8, 1), // roughness
            e(9, 0, 10, 0),
            e(10, 0, 11, 0),
            e(11, 0, 8, 3), // emissive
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
    // textureSample попадает в блок, полосы — в roughness, константа —
    // чтение uniform-страницы (SG17a).
    assert!(src.contains("textureSample(material_tex, material_sampler, in.uv,"));
    assert!(src.contains("let sg_rough = sg7_0;"));
    assert!(src.contains(&format!(
        "let sg5_0 = (sg13_0 * sg_params.data[{c0}].x);",
        c0 = SG_CONST_BASE
    )));
    assert!(src.contains("let sg7_0 = fract(sg5_0);"));
}

/// Ромб (две ноды читают один источник) — let источника один, ссылки оба.
#[test]
fn diamond_shares_source_let() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "ромб".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(2, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
            n(3, 0.0, 0.0, SgNodeKind::Multiply),
            n(4, 0.0, 0.0, SgNodeKind::OneMinus),
            n(5, 0.0, 0.0, SgNodeKind::Add),
            n(6, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 3, 0),
            e(2, 0, 3, 1),
            e(3, 0, 4, 0),
            e(3, 0, 5, 0),
            e(4, 0, 5, 1),
            e(5, 0, 6, 0),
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
    assert_eq!(src.matches("let sg3_0 = ").count(), 1);
    assert!(src.contains("let sg4_0 = (1.0 - sg3_0);"));
    // Константа в странице (SG17a) читается uniform в точке
    // использования, без собственного let.
    assert!(src.contains(&format!(
        "let sg3_0 = (sg1_0 * vec3f(sg_params.data[{c0}].x));",
        c0 = SG_CONST_BASE
    )));
    assert!(!src.contains("let sg2_0"));
}

#[test]
fn one_minus_yaml_roundtrip_and_scalar_vector_codegen() {
    let mut g = ShaderGraph::new_surface("One Minus");
    g.nodes.extend([
        n(2, 0.0, 0.0, SgNodeKind::OneMinus),
        n(3, 0.0, 0.0, SgNodeKind::OneMinus),
        n(4, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
        n(5, 0.0, 0.0, SgNodeKind::Time),
    ]);
    // Vec3 → Albedo и f32 → Roughness. Оба выхода должны дойти до шейдера.
    g.edges
        .extend([e(4, 0, 2, 0), e(5, 0, 3, 0), e(2, 0, 1, 0), e(3, 0, 1, 1)]);
    let yaml = g.to_gsg_string().unwrap();
    assert_eq!(yaml.matches("kind: one-minus").count(), 2);
    let restored = ShaderGraph::from_gsg_str(&yaml).unwrap();
    assert_eq!(restored.to_gsg_string().unwrap(), yaml);
    let src = fragment_source(MESH_WGSL, Some(&restored)).unwrap();
    assert!(src.contains("let sg2_0 = (1.0 - sg4_0);"));
    assert!(src.contains("let sg3_0 = (1.0 - sg5_0);"));
    assert!(src.contains("let sg_albedo = sg2_0;"));
    assert!(src.contains("let sg_rough = sg3_0;"));
    validate_wgsl(&src).unwrap();
}

/// Скаляр сплатится до vec3 при слиянии с вектором (WGSL сам не плюёт).
#[test]
fn scalar_is_splatted_to_dominant_vector() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "сплат".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(2, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.5 }),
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
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains(&format!(
        "let sg3_0 = (sg1_0 * vec3f(sg_params.data[{c0}].x));",
        c0 = SG_CONST_BASE
    )));
}

/// vec3 в скалярный вход roughness — ошибка типов, а не мусорный WGSL.
#[test]
fn vector_into_scalar_is_type_error() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "ошибка".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 0, 2, 1)],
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
    let err = fragment_source(MESH_WGSL, Some(&g)).unwrap_err();
    assert_eq!(
        err,
        SgError::TypeMismatch {
            node: 2,
            port: "roughness".into(),
            want: SgType::Scalar,
            got: SgType::Vec3
        }
    );
}

/// Цикл детектится, а не вешает генератор.
#[test]
fn cycle_is_detected() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "цикл".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::Multiply),
            n(2, 0.0, 0.0, SgNodeKind::Multiply),
            n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 0, 2, 0), e(2, 0, 1, 1), e(1, 0, 3, 0)],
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
    let err = fragment_source(MESH_WGSL, Some(&g)).unwrap_err();
    assert_eq!(err, SgError::Cycle { node: 1 });
}

/// Цвет вершины (vec4) в base_color (vec3) — неявная конвертация
/// float-векторов разной ширины, как в Blender: сужение срезает хвост,
/// расширение добивает нулями.
#[test]
fn vector_width_coercion_truncate_and_pad() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "конвертация-векторов".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::VertexColor),
            n(2, 0.0, 0.0, SgNodeKind::Swizzle { mask: "xy".into() }),
            n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 3, 0), // vec4 → vec3 (base_color): сужение
            e(2, 0, 3, 4), // vec2 → vec3 (normal): расширение нулями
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
    assert!(src.contains("let sg_albedo = sg1_0.xyz;"));
    assert!(src.contains("let sg_normal = vec3f(sg2_0, 0.0);"));
}

/// Рерут (точка перенаправления, аналог Blender Reroute): pass-through —
/// выход = вход дословно, тип наследует от источника (vec3 идёт без сплата
/// и конвертаций). Цепочка из двух рерутов и отключённый рерут (дефолт
/// порта) тоже работают.
#[test]
fn reroute_passes_value_through() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "рерут".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(2, 0.0, 0.0, SgNodeKind::Reroute),
            n(3, 0.0, 0.0, SgNodeKind::Reroute),
            n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            n(5, 0.0, 0.0, SgNodeKind::Reroute),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(2, 0, 3, 0),
            e(3, 0, 4, 0), // base_color = albedo через два рерута
            e(5, 0, 4, 1), // roughness = рерут без ребра → дефолт 0.0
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
    assert!(src.contains("let sg1_0 = object.albedo.rgb;"));
    assert!(src.contains("let sg2_0 = sg1_0;"));
    assert!(src.contains("let sg3_0 = sg2_0;"));
    assert!(src.contains("let sg_albedo = sg3_0;"));
    assert!(src.contains("let sg5_0 = 0.0;"));
    assert!(src.contains("let sg_rough = sg5_0;"));
}

/// Ребро в несуществующий узел/порт — BadEdge, не паника.
#[test]
fn dangling_edge_is_error() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "висячий".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput)],
        edges: vec![e(99, 0, 1, 0)],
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
    let err = fragment_source(MESH_WGSL, Some(&g)).unwrap_err();
    assert!(matches!(err, SgError::BadEdge { .. }));
}

/// NaN-константа отклоняется до генерации.
#[test]
fn nan_constant_is_error() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "nan".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: f32::NAN }),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 0, 2, 1)],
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
        SgError::BadConstant { node: 1 }
    );
}

/// Порядок узлов в файле не влияет на сгенерированный текст.
#[test]
fn generation_is_order_independent() {
    let mut g = ShaderGraph::new_surface("порядок");
    g.nodes = vec![
        n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        n(3, 0.0, 0.0, SgNodeKind::Time),
        n(2, 0.0, 0.0, SgNodeKind::Fract),
        n(1, 0.0, 0.0, SgNodeKind::Multiply),
    ];
    g.edges = vec![e(3, 0, 1, 0), e(1, 0, 2, 0), e(2, 0, 5, 1)];
    let mut h = g.clone();
    h.nodes.reverse();
    let a = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    let b = fragment_source(MESH_WGSL, Some(&h)).unwrap();
    assert_eq!(a, b);
    validate_wgsl(&a).unwrap();
}

/// Канонический round-trip .gsg: узлы/рёбра/позиции байт-в-байт.
#[test]
fn gsg_round_trip_is_canonical() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "round: trip".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                7,
                12.5,
                -3.0,
                SgNodeKind::ConstantColor {
                    value: [1.0, 0.5, 0.25],
                },
            ),
            n(2, 0.0, 0.0, SgNodeKind::CombineVec3),
            n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(2, 0, 1, 0)],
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
    let s = g.to_gsg_string().unwrap();
    let back = ShaderGraph::from_gsg_str(&s).unwrap();
    assert_eq!(back.version, SG_VERSION);
    assert_eq!(back.kind, SgKind::Surface);
    assert_eq!(back.nodes.len(), 3);
    assert_eq!(back.edges, g.edges);
    // Канонизация: узлы отсортированы по id.
    let ids: Vec<u64> = back.nodes.iter().map(|n| n.id).collect();
    assert_eq!(ids, vec![1, 2, 7]);
    // Повторная запись — байт-в-байт (стабильные диффы).
    assert_eq!(back.to_gsg_string().unwrap(), s);
}

/// YAML-ловушки (строки «on», «1.10», кавычки) не ломают round-trip.
#[test]
fn gsg_trap_strings_survive() {
    let mut g = ShaderGraph::new_surface("on");
    g.name = "1.10".into();
    let s = g.to_gsg_string().unwrap();
    let back = ShaderGraph::from_gsg_str(&s).unwrap();
    assert_eq!(back.name, "1.10");
}

/// Формат f32-литерала всегда содержит точку (WGSL требует).
#[test]
fn f32_literals_have_decimal_point() {
    assert_eq!(fmt_f32(3.0), "3.0");
    assert_eq!(fmt_f32(-0.25), "-0.25");
    assert_eq!(fmt_f32(0.0), "0.0");
}

/// SG7a: ConstantTexture запекается в BakedTexture — слой становится
/// константой WGSL (новых биндингов нет).
#[test]
fn constant_texture_bakes_to_layer_constant() {
    let mut g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "текстура".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::ConstantTexture {
                    path: "assets/textures/grid.png".into(),
                    clamp: false,
                    mip: Default::default(),
                    sampler: None,
                    ty: Default::default(),
                    space: Default::default(),
                },
            ),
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
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    let missing = bake_textures(
        &mut g,
        &mut |p| (p == "assets/textures/grid.png").then_some(3),
        &mut |_| None,
        &mut |_| None,
    );
    assert!(missing.is_empty());
    assert!(matches!(
        g.nodes[0].kind,
        SgNodeKind::BakedTexture {
            layer: 3,
            clamp: false,
            ..
        }
    ));
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("textureSample(material_tex, material_sampler, in.uv, 3).rgb"));
    // Запечённый слой входит в канонический текст (и значит в хэш
    // варианта — смена слоя перекомпилирует).
    assert!(g.to_gsg_string().unwrap().contains("layer: 3"));
}

/// SG7a: нет пути в библиотеке — слой «missing» (шахматка) + путь в отчёте.
#[test]
fn missing_texture_bakes_to_missing_layer() {
    let mut g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "мимо".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::ConstantTexture {
                    path: "assets/textures/нет.png".into(),
                    clamp: false,
                    mip: Default::default(),
                    sampler: None,
                    ty: Default::default(),
                    space: Default::default(),
                },
            ),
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
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    let missing = bake_textures(&mut g, &mut |_| None, &mut |_| None, &mut |_| None);
    assert_eq!(missing, vec!["assets/textures/нет.png".to_string()]);
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(
        src.contains(", in.uv, 1).rgb"),
        "потерянная текстура — слой «missing» (шахматка), не белый 0"
    );
}

/// Дефолты входов ноды: переопределение используется, когда ребра нет;
/// соседний порт без override берёт статический дефолт таблицы.
#[test]
fn node_input_default_override() {
    let mut g = ShaderGraph::new_surface("дефолты");
    let mut out = g.nodes.remove(0);
    out.defaults.insert("roughness".into(), "0.75".into());
    g.nodes.push(out);

    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg_rough = 0.75;"));
    // metallic без override — статический дефолт порта.
    assert!(src.contains("object.params.y"));
}

/// Карта дефолтов: пустая не пишется в .gsg (старые файлы читаются
/// как прежде), непустая переживает round-trip байт-в-байт.
#[test]
fn node_defaults_roundtrip() {
    let plain = ShaderGraph::new_surface("без дефолтов");
    let text = plain.to_gsg_string().unwrap();
    assert!(!text.contains("defaults"), "пустая карта не пишется");
    assert!(ShaderGraph::from_gsg_str(&text).unwrap().nodes[0]
        .defaults
        .is_empty());

    let mut with = ShaderGraph::new_surface("с дефолтами");
    let mut out = with.nodes.remove(0);
    out.defaults
        .insert("base_color".into(), "vec3f(1.0, 0.0, 0.0)".into());
    out.defaults.insert("custom_lighting".into(), "1.0".into());
    with.nodes.push(out);
    let text = with.to_gsg_string().unwrap();
    assert!(text.contains("defaults:"));
    let back = ShaderGraph::from_gsg_str(&text).unwrap();
    assert_eq!(back.to_gsg_string().unwrap(), text);
    assert_eq!(back.nodes[0].defaults.len(), 2);
}

/// Переопределённый дефолт — часть структуры варианта: ключ меняется
/// (компилтайм-выражение), в отличие от значений динамических параметров.
#[test]
fn node_defaults_are_structural() {
    let mut a = ShaderGraph::new_surface("структура");
    let mut out = a.nodes.remove(0);
    out.defaults.insert("roughness".into(), "0.5".into());
    a.nodes.push(out);
    let b = ShaderGraph::new_surface("структура");
    assert_ne!(a.structure_key(), b.structure_key());
}

// ── SG19: функции (.gsf) ─────────────────────────────────────────────

/// Страж падения браузера (регресс SG21e): открытие
/// examples/example_depth_fade_compute.gsg вешало движок — заголовок
/// ноды FreeStore попадал в `unreachable!()` статики title() (динамические
/// ранние возвраты покрывали не все свободные виды). Заголовок, порты и
/// выходы обязаны вычисляться для КАЖДОЙ ноды любого ассета examples.
#[test]
fn titles_and_ports_render_for_examples() {
    const COMPUTE: &str =
        include_str!("../../../../../assets/shader_graphs/examples/example_depth_fade_compute.gsg");
    let g = ShaderGraph::from_gsg_str(COMPUTE).expect("пример читается");
    assert!(g
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::FreeStore { .. })));
    for n in &g.nodes {
        let t = n.kind.title();
        assert!(!t.is_empty(), "пустой заголовок: {:?}", n.kind);
        assert!(
            !t.starts_with("Free"),
            "отладочный заголовок вместо человеческого: {t}"
        );
        let _ = n.kind.inputs().len();
        for p in 0..n.kind.outputs().len() as u32 {
            let _ = n.kind.outputs()[p as usize];
        }
    }
}

/// Сворачивание нод (Unreal-стиль): collapsed/preview_hidden переживают
/// канонический .gsg; дефолты (false) в файл не пишутся — старые .gsg
/// читаются и пишутся байт-в-байт.
#[test]
fn node_collapse_flags_yaml_roundtrip() {
    let mut n = SgNode::new(7, [0.0, 0.0], SgNodeKind::Uv);
    n.collapsed = true;
    n.preview_hidden = Some(true);
    let mut g = ShaderGraph::new_surface("флаги");
    g.nodes.push(n);
    let text = g.to_gsg_string().unwrap();
    assert!(text.contains("collapsed") && text.contains("preview_hidden"));
    let back = ShaderGraph::from_gsg_str(&text).unwrap();
    // canonicalize сортирует по id — ищем ноду 7, не nodes[0].
    let b = back.nodes.iter().find(|n| n.id == 7).unwrap();
    assert!(b.collapsed && b.preview_hidden == Some(true));

    // Чистая нода: полей нет.
    let mut clean = ShaderGraph::new_surface("чистый");
    clean.nodes.push(SgNode::new(7, [0.0, 0.0], SgNodeKind::Uv));
    let clean_text = clean.to_gsg_string().unwrap();
    assert!(!clean_text.contains("collapsed") && !clean_text.contains("preview_hidden"));
    let back2 = ShaderGraph::from_gsg_str(&clean_text).unwrap();
    let b2 = back2.nodes.iter().find(|n| n.id == 7).unwrap();
    assert!(!b2.collapsed && b2.preview_hidden.is_none());
}

// ─── Sky-графы: бейк неба ────────────────────────────────────────────────

const SKY_WGSL: &str = include_str!("../../../../../shaders/sky_graph.wgsl");

#[test]
fn sss_weight_is_independent_and_legacy_graphs_migrate() {
    let mut g = ShaderGraph::new_surface("sss");
    g.nodes[0]
        .defaults
        .insert("translucency".into(), "0.75".into());
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg_translucency = 0.75;"));
    assert!(src.contains("let sg_subsurface_weight = 0.0;"));
    g.version = 2;
    let legacy = ShaderGraph::from_gsg_str(&g.to_gsg_string().unwrap()).unwrap();
    assert_eq!(legacy.version, SG_VERSION);
    assert_eq!(
        legacy.nodes[0]
            .defaults
            .get("subsurface_weight")
            .map(String::as_str),
        Some("0.75")
    );
}
