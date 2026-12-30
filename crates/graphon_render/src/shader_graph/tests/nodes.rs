use super::*;

/// SG13a: арифметическое ядро — clamp/sqrt/mod/distance/atan2 эмитятся
/// встроенными функциями; полиморфные унары наследуют ширину входа
/// (sqrt(vec3) → vec3), Distance даёт скаляр из vec2-входов.
#[test]
fn sg13a_math_nodes_codegen_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "sg13a".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(2, 0.0, 0.0, SgNodeKind::Sqrt),
            n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            n(4, 0.0, 0.0, SgNodeKind::Uv),
            n(5, 0.0, 0.0, SgNodeKind::SplitVec2),
            n(6, 0.0, 0.0, SgNodeKind::Distance),
            n(7, 0.0, 0.0, SgNodeKind::Time),
            n(8, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.0 }),
            n(9, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.8 }),
            n(10, 0.0, 0.0, SgNodeKind::Clamp),
            n(11, 0.0, 0.0, SgNodeKind::Atan2),
            n(12, 0.0, 0.0, SgNodeKind::Mod),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(2, 0, 3, 0), // base_color = sqrt(albedo)
            e(4, 0, 5, 0),
            e(5, 0, 6, 0), // a = uv.x
            e(5, 1, 6, 1), // b = uv.y
            e(6, 0, 3, 1), // roughness = distance(uv.x, uv.y)
            e(7, 0, 10, 0),
            e(8, 0, 10, 1),
            e(9, 0, 10, 2),
            e(10, 0, 3, 2), // metallic = clamp(time, 0, 0.8)
            e(7, 0, 11, 0),
            e(10, 0, 11, 1),
            e(11, 0, 12, 0),
            e(9, 0, 12, 1),
            e(12, 0, 3, 5), // custom_lighting = mod(atan2(t, c), 0.8)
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
    assert!(src.contains("let sg2_0 = sqrt(sg1_0);"));
    assert!(src.contains("let sg6_0 = distance(sg5_0, sg5_1);"));
    assert!(src.contains(&format!(
        "let sg10_0 = clamp(sg7_0, sg_params.data[{c0}].x, sg_params.data[{c1}].x);",
        c0 = SG_CONST_BASE,
        c1 = SG_CONST_BASE + 1
    )));
    assert!(src.contains("let sg11_0 = atan2(sg7_0, sg10_0);"));
    assert!(src.contains(&format!(
        "let sg12_0 = (sg11_0 - sg_params.data[{c1}].x * floor(sg11_0 / sg_params.data[{c1}].x));",
        c1 = SG_CONST_BASE + 1
    )));
}

/// SG26a: UV-трансформы — rotate/tiling/polar/twirl/spherize/flipbook
/// эмитятся выражениями над vec2; матрица поворота y-down (положительный
/// угол — от +x к +y), флипбук — GLSL-mod + select инверсии ряда.
#[test]
fn sg26a_uv_nodes_codegen_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "sg26a".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::Uv),
            n(2, 0.0, 0.0, SgNodeKind::Rotate),
            n(3, 0.0, 0.0, SgNodeKind::TilingAndOffset),
            n(4, 0.0, 0.0, SgNodeKind::SplitVec2),
            n(5, 0.0, 0.0, SgNodeKind::PolarCoordinates),
            n(6, 0.0, 0.0, SgNodeKind::SplitVec2),
            n(7, 0.0, 0.0, SgNodeKind::Twirl),
            n(8, 0.0, 0.0, SgNodeKind::Spherize),
            n(9, 0.0, 0.0, SgNodeKind::SplitVec2),
            n(10, 0.0, 0.0, SgNodeKind::Flipbook),
            n(11, 0.0, 0.0, SgNodeKind::SplitVec2),
            n(13, 0.0, 0.0, SgNodeKind::Time),
            n(14, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0), // rotate.uv = uv
            e(2, 0, 3, 0), // tiling.uv = rotate
            e(3, 0, 4, 0),
            e(4, 0, 14, 1), // roughness = tiling.x
            e(1, 0, 5, 0),  // polar.uv = uv
            e(5, 0, 6, 0),
            e(6, 1, 14, 2), // metallic = polar.y
            e(1, 0, 7, 0),  // twirl.uv = uv
            e(7, 0, 8, 0),  // spherize.uv = twirl
            e(8, 0, 9, 0),
            e(9, 0, 14, 5),  // custom_lighting = spherize.x
            e(1, 0, 10, 0),  // flipbook.uv = uv
            e(13, 0, 10, 2), // flipbook.frame = time
            e(10, 0, 11, 0),
            e(11, 1, 14, 6), // alpha = flipbook.y
            e(13, 0, 14, 7), // translucency = time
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
    assert!(src.contains("mat2x2f(cos(0.0), -sin(0.0), sin(0.0), cos(0.0))"));
    assert!(src.contains("let sg3_0 = (sg2_0 * vec2f(1.0) + vec2f(0.0));"));
    assert!(src.contains("atan2((sg1_0 - vec2f(0.5)).y, (sg1_0 - vec2f(0.5)).x)"));
    assert!(src.contains("cos(10.0 * length(sg1_0 - vec2f(0.5)))"));
    assert!(src.contains("sqrt(max(0.0, 1.0 - dot("));
    assert!(src.contains("select(floor("));
}

/// SG26c: прочие узлы — refract, детекторы NaN/∞ (bool-ширина = ширине
/// входа), случайность на hash12 без sin, волны fract/step/abs.
#[test]
fn sg26c_misc_nodes_codegen_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "sg26c".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::Normal),
            n(2, 0.0, 0.0, SgNodeKind::Refract),
            n(3, 0.0, 0.0, SgNodeKind::IsNaN),
            n(4, 0.0, 0.0, SgNodeKind::Any),
            n(5, 0.0, 0.0, SgNodeKind::Select),
            n(6, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
            n(7, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.0 }),
            n(8, 0.0, 0.0, SgNodeKind::IsInfinite),
            n(9, 0.0, 0.0, SgNodeKind::All),
            n(10, 0.0, 0.0, SgNodeKind::Not),
            n(11, 0.0, 0.0, SgNodeKind::Select),
            n(13, 0.0, 0.0, SgNodeKind::RandomRange),
            n(14, 0.0, 0.0, SgNodeKind::Uv),
            n(15, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.2 }),
            n(16, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.8 }),
            n(17, 0.0, 0.0, SgNodeKind::SplitVec4),
            n(18, 0.0, 0.0, SgNodeKind::Time),
            n(19, 0.0, 0.0, SgNodeKind::SawtoothWave),
            n(20, 0.0, 0.0, SgNodeKind::SquareWave),
            n(21, 0.0, 0.0, SgNodeKind::TriangleWave),
            n(22, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(1, 0, 2, 1), // refract(i, n) = normal, eta — дефолт 0.5
            e(1, 0, 3, 0), // isnan.x = normal (vec3 → bool vec3)
            e(3, 0, 4, 0),
            e(6, 0, 5, 0),
            e(7, 0, 5, 1),
            e(4, 0, 5, 2), // select1: any(isnan) ? 0 : 1
            e(1, 0, 8, 0), // isinf.x = normal
            e(8, 0, 9, 0),
            e(9, 0, 10, 0),
            e(7, 0, 11, 0),
            e(6, 0, 11, 1),
            e(10, 0, 11, 2), // select2: not(all(isinf)) ? 1 : 0
            e(14, 0, 13, 0), // random.seed = uv
            e(15, 0, 13, 1),
            e(16, 0, 13, 2),
            e(13, 0, 17, 0),
            e(17, 0, 20, 0), // square(random.x)
            e(18, 0, 19, 0),
            e(18, 0, 21, 0),
            e(2, 0, 22, 0),  // base_color = refract
            e(5, 0, 22, 1),  // roughness = select1
            e(11, 0, 22, 2), // metallic = select2
            e(19, 0, 22, 5), // custom_lighting = sawtooth(time)
            e(20, 0, 22, 6), // alpha = square(random.x)
            e(21, 0, 22, 7), // translucency = triangle(time)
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
    assert!(src.contains("let sg2_0 = refract(sg1_0, sg1_0, 0.5);"));
    assert!(src.contains("let sg3_0 = (sg1_0 != sg1_0);"));
    assert!(src.contains("let sg8_0 = ((sg1_0 * 0.0 != vec3f(0.0)) & (sg1_0 == sg1_0));"));
    assert!(src.contains("hash12(sg14_0)"));
    assert!(src.contains("let sg19_0 = fract(sg18_0);"));
    assert!(src.contains("let sg20_0 = step(fract(sg17_0), 0.5);"));
    assert!(src.contains("let sg21_0 = abs(2.0 * fract(sg18_0) - 1.0);"));
}

/// SG26b: экранная геометрия — ScreenPosition нормализует in.pos через
/// frame.viewport.zw (новое поле Frame, 880 Б), ViewDirection/BitangentWorld
/// читают frame/in.* — все три фрагментные (в vertex-цепочку не пускаются).
#[test]
fn sg26b_screen_geometry_nodes_codegen_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "sg26b".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ScreenPosition),
            n(2, 0.0, 0.0, SgNodeKind::SplitVec2),
            n(3, 0.0, 0.0, SgNodeKind::ViewDirection),
            n(4, 0.0, 0.0, SgNodeKind::BitangentWorld),
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(2, 0, 5, 1), // roughness = screen_uv.x
            e(3, 0, 5, 0), // base_color = view_dir
            e(4, 0, 5, 3), // emissive = bitangent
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
    assert!(src.contains("let sg1_0 = (in.pos.xy * frame.viewport.zw);"));
    assert!(src.contains("let sg3_0 = normalize(frame.camera_pos.xyz - in.world);"));
    assert!(src.contains("let sg4_0 = sg_frame.b;"));
    // Фрагментные: в vertex-цепочку не входят.
    assert!(!SgNodeKind::ScreenPosition.vertex_allowed());
    assert!(!SgNodeKind::ViewDirection.vertex_allowed());
    assert!(!SgNodeKind::BitangentWorld.vertex_allowed());
}

/// SG26d: градиент — ключи сортируются по t (в файле — вразнобой),
/// добиваются до 4 повтором последнего; развёртка — вложенные select над
/// mix, знаменатель клампится от совпадающих позиций. <2 ключей — отказ.
#[test]
fn sg26d_gradient_codegen_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "sg26d".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::Gradient {
                    // Вразнобой: синий t=1, чёрный t=0, зелёный t=0.5.
                    keys: vec![
                        [0.0, 0.0, 1.0, 1.0, 1.0],
                        [0.0, 0.0, 0.0, 1.0, 0.0],
                        [0.0, 1.0, 0.0, 1.0, 0.5],
                    ],
                },
            ),
            n(2, 0.0, 0.0, SgNodeKind::Uv),
            n(3, 0.0, 0.0, SgNodeKind::SplitVec2),
            n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(2, 0, 3, 0),
            e(3, 0, 1, 0), // t = uv.x
            e(1, 0, 4, 0), // base_color = gradient (vec4 → vec3 coerce)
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
    // Ключи отсортированы: чёрный → зелёный → синий; последний ключ
    // продублирован в 4-й сегмент (mix(x, x) = x).
    assert!(src.contains("mix(vec4f(0.0, 0.0, 0.0, 1.0), vec4f(0.0, 1.0, 0.0, 1.0)"));
    assert!(src.contains("vec4f(0.0, 0.0, 1.0, 1.0)"));
    assert!(src.contains("clamp(sg3_0, 0.0, 1.0)"));
    assert!(src.contains("max(0.5 - 0.0, 1e-5)"));
    assert!(src.contains("max(1.0 - 0.5, 1e-5)"));
    // Меньше двух ключей — BadConstant.
    let mut bad = g.clone();
    bad.nodes[0].kind = SgNodeKind::Gradient {
        keys: vec![[1.0, 1.0, 1.0, 1.0, 0.0]],
    };
    assert!(fragment_source(MESH_WGSL, Some(&bad)).is_err());
}

/// SG13b: логика — векторное сравнение → any → select (NaN-guard
/// `any(p != p)`), скалярное сравнение → ИЛИ → select; булевы значения
/// не сплатятся к float.
#[test]
fn sg13b_logic_nodes_codegen_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "sg13b".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::Compare {
                    op: SgCmp::NotEqual,
                },
            ),
            n(3, 0.0, 0.0, SgNodeKind::Any),
            n(4, 0.0, 0.0, SgNodeKind::Select),
            n(5, 0.0, 0.0, SgNodeKind::ConstantColor { value: [0.05; 3] }),
            n(6, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            n(7, 0.0, 0.0, SgNodeKind::Time),
            n(8, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.5 }),
            n(9, 0.0, 0.0, SgNodeKind::Compare { op: SgCmp::Less }),
            n(10, 0.0, 0.0, SgNodeKind::Compare { op: SgCmp::Greater }),
            n(11, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.2 }),
            n(12, 0.0, 0.0, SgNodeKind::Or),
            n(13, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.0 }),
            n(14, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
            n(15, 0.0, 0.0, SgNodeKind::Select),
        ],
        edges: vec![
            e(1, 0, 2, 0), // a = albedo
            e(1, 0, 2, 1), // b = albedo (ромб — NaN-guard x != x)
            e(2, 0, 3, 0), // any(vec3<bool>)
            e(1, 0, 4, 0), // a = albedo
            e(5, 0, 4, 1), // b = константа
            e(3, 0, 4, 2), // cond
            e(4, 0, 6, 0), // base_color
            e(7, 0, 9, 0),
            e(8, 0, 9, 1), // time < 0.5
            e(7, 0, 10, 0),
            e(11, 0, 10, 1), // time > 0.2
            e(9, 0, 12, 0),
            e(10, 0, 12, 1), // (a || b)
            e(13, 0, 15, 0),
            e(14, 0, 15, 1),
            e(12, 0, 15, 2),
            e(15, 0, 6, 1), // roughness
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
    assert!(src.contains("let sg2_0 = (sg1_0 != sg1_0);"));
    assert!(src.contains("let sg3_0 = any(sg2_0);"));
    assert!(src.contains(&format!(
        "let sg4_0 = select(sg1_0, sg_params.data[{c0}].rgb, sg3_0);",
        c0 = SG_CONST_BASE
    )));
    assert!(src.contains(&format!(
        "let sg9_0 = (sg7_0 < sg_params.data[{c1}].x);",
        c1 = SG_CONST_BASE + 1
    )));
    assert!(src.contains("let sg12_0 = (sg9_0 || sg10_0);"));
    assert!(src.contains(&format!(
        "let sg15_0 = select(sg_params.data[{c3}].x, sg_params.data[{c4}].x, sg12_0);",
        c3 = SG_CONST_BASE + 3,
        c4 = SG_CONST_BASE + 4
    )));
}

/// SG13b: any/all на скалярном bool невозможен (WGSL требует вектор) —
/// ошибка типов, а не мусорный WGSL.
#[test]
fn sg13b_any_on_scalar_bool_is_error() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "any-scalar".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::Time),
            n(2, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.5 }),
            n(3, 0.0, 0.0, SgNodeKind::Compare { op: SgCmp::Less }),
            n(4, 0.0, 0.0, SgNodeKind::Any),
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 3, 0),
            e(2, 0, 3, 1),
            e(3, 0, 4, 0), // any(scalar bool)
            e(4, 0, 5, 1),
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
        fragment_source(MESH_WGSL, Some(&g)),
        Err(SgError::TypeMismatch { node: 4, port, .. }) if port == "x"
    ));
}

/// SG13c: векторы — свизл с повторной маской (hash12-стиль), vec2/vec4
/// константы инлайнятся, Combine/Split четвёртой ширины работают.
#[test]
fn sg13c_vector_nodes_codegen_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "sg13c".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(2, 0.0, 0.0, SgNodeKind::Swizzle { mask: "zyx".into() }),
            n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            n(4, 0.0, 0.0, SgNodeKind::ConstantVec2 { value: [0.5, 2.0] }),
            n(5, 0.0, 0.0, SgNodeKind::SplitVec2),
            n(6, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
            n(7, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
            n(8, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 3.0 }),
            n(9, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 4.0 }),
            n(10, 0.0, 0.0, SgNodeKind::CombineVec4),
            n(11, 0.0, 0.0, SgNodeKind::SplitVec4),
            n(12, 0.0, 0.0, SgNodeKind::Time),
            n(13, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 8.0 }),
            n(14, 0.0, 0.0, SgNodeKind::CombineVec2),
            n(15, 0.0, 0.0, SgNodeKind::SplitVec2),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(2, 0, 3, 0), // base_color = albedo.zyx
            e(4, 0, 5, 0),
            e(5, 1, 3, 1), // roughness = vec2(0.5, 2.0).y
            e(6, 0, 10, 0),
            e(7, 0, 10, 1),
            e(8, 0, 10, 2),
            e(9, 0, 10, 3),
            e(10, 0, 11, 0),
            e(11, 3, 3, 2), // metallic = vec4(1,2,3,4).w
            e(12, 0, 14, 0),
            e(13, 0, 14, 1),
            e(14, 0, 15, 0),
            e(15, 1, 3, 5), // custom_lighting = vec2(t, 8).y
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
    assert!(src.contains("let sg2_0 = sg1_0.zyx;"));
    // Константы в странице (SG17a) — чтения без let в точке
    // использования.
    assert!(src.contains(&format!("sg_params.data[{c0}].xy.y", c0 = SG_CONST_BASE)));
    assert!(src.contains(&format!(
        "let sg10_0 = vec4f(sg_params.data[{c1}].x, sg_params.data[{c2}].x, \
             sg_params.data[{c3}].x, sg_params.data[{c4}].x);",
        c1 = SG_CONST_BASE + 1,
        c2 = SG_CONST_BASE + 2,
        c3 = SG_CONST_BASE + 3,
        c4 = SG_CONST_BASE + 4
    )));
    assert!(src.contains(&format!(
        "let sg14_0 = vec2f(sg12_0, sg_params.data[{c5}].x);",
        c5 = SG_CONST_BASE + 5
    )));
}

/// SG13c: битая маска свизла — BadSwizzle (не мусорный WGSL):
/// неизвестный символ и компонента за шириной входа.
#[test]
fn sg13c_bad_swizzle_is_error() {
    let mk = |mask: &str| ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "swizzle".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::Uv),
            n(2, 0.0, 0.0, SgNodeKind::Swizzle { mask: mask.into() }),
            n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(2, 0, 3, 3), // emissive vec3… ширина маски проверит кодоген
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
        fragment_source(MESH_WGSL, Some(&mk("zza"))),
        Err(SgError::BadSwizzle { mask, .. }) if mask == "zza"
    ));
    assert!(matches!(
        fragment_source(MESH_WGSL, Some(&mk("z"))),
        Err(SgError::BadSwizzle { mask, .. }) if mask == "z"
    ));
}

/// SG13d: текстуры кадра в пост-графе — LOD-сэмпл scene_color, сырая
/// глубина (textureLoad без линейзации), размер кадра. Шаблон пост-графа
/// биндит scene_color/g_depth — только в нём эти ноды валидны.
#[test]
fn sg13d_frame_texture_nodes_codegen_validates() {
    let post = template_for(SgKind::Post).unwrap().0;
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Post,
        name: "sg13d".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::Uv),
            n(2, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
            n(3, 0.0, 0.0, SgNodeKind::SampleTextureLevel),
            n(4, 0.0, 0.0, SgNodeKind::TextureLoad),
            n(5, 0.0, 0.0, SgNodeKind::ConstantColor { value: [1.0; 3] }),
            n(6, 0.0, 0.0, SgNodeKind::Lerp),
            n(7, 0.0, 0.0, SgNodeKind::TextureDimensions),
            n(8, 0.0, 0.0, SgNodeKind::SplitVec2),
            n(9, 0.0, 0.0, SgNodeKind::Multiply),
            n(10, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.5 }),
            n(11, 0.0, 0.0, SgNodeKind::PostOutput),
        ],
        edges: vec![
            e(1, 0, 3, 0),
            e(2, 0, 3, 1), // сэмпл уровня 1
            e(1, 0, 4, 0),
            e(3, 0, 6, 0), // a = lod-сэмпл
            e(4, 0, 6, 1), // b = сырая глубина (сплат до vec3)
            e(10, 0, 9, 0),
            e(7, 0, 8, 0),
            e(8, 0, 9, 1),
            e(9, 0, 6, 2), // t = 0.5 * dims.x
            e(6, 0, 11, 0),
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
    let src = fragment_source(post, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(
            src.contains(&format!("let sg3_0 = textureSampleLevel(scene_color, linear_sampler, sg1_0, sg_params.data[{c0}].x).rgb;", c0 = SG_CONST_BASE)
            ),
            "сгенерированный блок:\n{src}"
        );
    // Сырая глубина — textureLoad БЕЗ linear_depth.
    assert!(src.contains(
        "let sg4_0 = textureLoad(g_depth, vec2i(sg1_0 * vec2f(textureDimensions(g_depth))), 0);"
    ));
    assert!(!src.contains("linear_depth"));
    assert!(src.contains("let sg7_0 = vec2f(textureDimensions(scene_color));"));
}

/// SG13e: хелперы движка — surface зовёт hash12/френель-Шлика, пост —
/// цепочку ACES → грейд → виньетка (те же функции, что у композита).
#[test]
fn sg13e_engine_helper_nodes_codegen_validates() {
    let surface = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "sg13e-surface".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::Uv),
            n(2, 0.0, 0.0, SgNodeKind::Hash12),
            n(3, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.5 }),
            n(5, 0.0, 0.0, SgNodeKind::FresnelSchlickVec),
            n(6, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            n(7, 0.0, 0.0, SgNodeKind::WorldFromDepth),
            n(8, 0.0, 0.0, SgNodeKind::Length),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(2, 0, 6, 1), // roughness = hash12(uv)
            e(3, 0, 5, 1), // f0 = albedo
            e(4, 0, 5, 0), // cosθ = 0.5
            e(5, 0, 6, 0), // base_color = fresnel_schlick(0.5, albedo)
            e(7, 0, 8, 0),
            e(8, 0, 6, 2), // metallic = length(world_pos(uv, 0.5))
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
    let src = fragment_source(MESH_WGSL, Some(&surface)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg2_0 = hash12(sg1_0);"));
    assert!(src.contains(&format!(
        "let sg5_0 = fresnel_schlick(sg_params.data[{c0}].x, sg3_0);",
        c0 = SG_CONST_BASE
    )));
    assert!(src.contains("let sg7_0 = world_pos(in.uv, 0.5);"));

    let post_tpl = template_for(SgKind::Post).unwrap().0;
    let post = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Post,
        name: "sg13e-post".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::SceneColor),
            n(2, 0.0, 0.0, SgNodeKind::AcesTonemap),
            n(3, 0.0, 0.0, SgNodeKind::Grade),
            n(4, 0.0, 0.0, SgNodeKind::Vignette),
            n(5, 0.0, 0.0, SgNodeKind::PostOutput),
        ],
        edges: vec![e(1, 0, 2, 0), e(2, 0, 3, 0), e(3, 0, 4, 0), e(4, 0, 5, 0)],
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
    let psrc = fragment_source(post_tpl, Some(&post)).unwrap();
    validate_wgsl(&psrc).unwrap();
    assert!(psrc.contains("let sg2_0 = tonemap_aces(sg1_0);"));
    assert!(psrc.contains("let sg3_0 = apply_grade(sg2_0);"));
    assert!(psrc.contains("let sg4_0 = apply_vignette(sg3_0, in.uv);"));
}

/// SG13f: производные и яркость — dpdx/fwidth полиморфны, luma —
/// dot по Rec.709.
#[test]
fn sg13f_derivative_and_luminance_codegen_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "sg13f".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(2, 0.0, 0.0, SgNodeKind::Dpdx),
            n(3, 0.0, 0.0, SgNodeKind::Luminance),
            n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            n(5, 0.0, 0.0, SgNodeKind::Uv),
            n(6, 0.0, 0.0, SgNodeKind::Fwidth),
            n(7, 0.0, 0.0, SgNodeKind::Abs),
            n(8, 0.0, 0.0, SgNodeKind::SplitVec2),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(2, 0, 3, 0),
            e(3, 0, 4, 1), // roughness = luma(dpdx(albedo))
            e(5, 0, 8, 0),
            e(8, 0, 6, 0),
            e(6, 0, 7, 0),
            e(7, 0, 4, 2), // metallic = abs(fwidth(uv.x))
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
    assert!(src.contains("let sg2_0 = dpdx(sg1_0);"));
    assert!(src.contains("let sg3_0 = dot(sg2_0, vec3f(0.2126, 0.7152, 0.0722));"));
    assert!(src.contains("let sg6_0 = fwidth(sg8_0);"));
}

/// SG46: нода «Трипланар» — хелпер sg_triplanar, rgb/alpha выходы;
/// «Позиция (локальная)» — varying in.local (объектная позиция во фрагменте).
/// Запекание: путь → слой (TriplanarBaked), мимо → слой «missing»; пустой
/// путь не запекается — эмиссия берёт альбедо-слой материала.
#[test]
fn sg46_triplanar_codegen_validates() {
    let mut g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "sg46".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            // Пустой путь: альбедо материала (как SampleTexture).
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::TriplanarTexture {
                    path: String::new(),
                    clamp: false,
                    mip: SgMipMode::default(),
                    sampler: None,
                },
            ),
            n(2, 0.0, 0.0, SgNodeKind::LocalPosition),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::TriplanarTexture {
                    path: "assets/textures/grid.png".into(),
                    clamp: false,
                    mip: SgMipMode::default(),
                    sampler: None,
                },
            ),
            n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(2, 0, 1, 0), // world = локальная позиция (объектный трипланар)
            e(1, 0, 4, 0), // albedo = трипланар (альбедо материала)
            e(3, 1, 4, 4), // normal = alpha трипланара (запечённой)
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
    let missing = bake_textures(
        &mut g,
        &mut |p| (p == "assets/textures/grid.png").then_some(7),
        &mut |_| None,
        &mut |_| None,
    );
    assert!(missing.is_empty());
    // Путь запёкся, пустой — нет.
    assert!(matches!(
        g.nodes[2].kind,
        SgNodeKind::TriplanarBaked { layer: 7, .. }
    ));
    assert!(matches!(
        g.nodes[0].kind,
        SgNodeKind::TriplanarTexture { .. }
    ));

    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    // Хелпер живёт в common.wgsl (includ'ится в шаблон).
    assert!(src.contains("sg_triplanar(material_tex"), "{src}");
    // Пустой путь — альбедо материала; запечённый — константа слоя.
    assert!(src.contains("i32(object.info.w + 0.5)"), "{src}");
    assert!(src.contains(", 7,"), "{src}");
    // Локальная позиция — объектный varying из VsOutGBuffer.
    assert!(src.contains("in.local"), "{src}");
}

/// SG46b: мип-режимы трипланара — порты хвостом после «sampler» (lod/bias —
/// один, gradient — два), хелпер выбирается по режиму: sg_triplanar{,_lod,
/// _bias,_grad}; неподключённые порты дают дефолты (0.0 / vec2f(0.0)).
/// mip сериализуется канонически (kebab, standard пропускается).
#[test]
fn sg46b_triplanar_mip_modes_emit_helpers() {
    for (mip, ports, want) in [
        (
            SgMipMode::Standard,
            5,
            "sg_triplanar(material_tex, material_sampler, i32(object.info.w + 0.5), in.world, in.normal, 1.0, 4.0)",
        ),
        (
            SgMipMode::Lod,
            6,
            "sg_triplanar_lod(material_tex, material_sampler, i32(object.info.w + 0.5), in.world, in.normal, 1.0, 4.0, 0.0)",
        ),
        (
            SgMipMode::Bias,
            6,
            "sg_triplanar_bias(material_tex, material_sampler, i32(object.info.w + 0.5), in.world, in.normal, 1.0, 4.0, 0.0)",
        ),
        (
            SgMipMode::Gradient,
            7,
            "sg_triplanar_grad(material_tex, material_sampler, i32(object.info.w + 0.5), in.world, in.normal, 1.0, 4.0, vec2f(0.0), vec2f(0.0))",
        ),
    ] {
        let kind = SgNodeKind::TriplanarTexture {
            path: String::new(),
            clamp: false,
            mip,
            sampler: None,
        };
        let inputs = kind.inputs();
        assert_eq!(inputs.len(), ports + 1, "{mip:?}: портов");
        assert_eq!(inputs[ports].ty, SgType::TextureAsset2D);
        assert_eq!(inputs[ports].name, "texture");
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "трипланар мип".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, kind),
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
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        let want_line = format!("let sg1_0 = {want}.rgb;");
        assert!(src.contains(&want_line), "{mip:?}: нет «{want_line}»");
    }
    // Серийный след: lod пишется, standard — нет.
    let mut g = ShaderGraph::new_surface("трипланар yaml");
    g.nodes.push(n(
        1,
        0.0,
        0.0,
        SgNodeKind::TriplanarTexture {
            path: String::new(),
            clamp: false,
            mip: SgMipMode::Lod,
            sampler: None,
        },
    ));
    let s = g.to_gsg_string().unwrap();
    assert!(
        s.contains("kind: triplanar-texture"),
        "нет тега трипланара:\n{s}"
    );
    assert!(s.contains("mip: lod"), "нет mip: lod:\n{s}");
    assert!(
        !s.contains("mip: standard"),
        "standard не должен сериализоваться:\n{s}"
    );
}

/// SG46c: выходы цветового текстурника — rgb, a, rgba, r, g, b (индексы
/// 0/1 исторические): каждый пин — let-привязка со своим суффиксом; rgba —
/// vec4 без суффикса. Скалярный канал (.r) подключается к roughness.
#[test]
fn sg46c_texture_channel_outputs() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "каналы".into(),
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
                    mip: SgMipMode::default(),
                    sampler: None,
                    ty: Default::default(),
                    space: Default::default(),
                },
            ),
            n(11, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(9, 0, 10, 0), e(10, 0, 11, 0), e(10, 3, 11, 1)],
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
    let sample = "textureSample(material_tex, material_sampler, sg9_0, 2)";
    for (out, suffix) in [
        (0, ".rgb"),
        (1, ".a"),
        (2, ""),
        (3, ".r"),
        (4, ".g"),
        (5, ".b"),
    ] {
        let want = format!("let sg10_{out} = {sample}{suffix};");
        assert!(src.contains(&want), "нет «{want}»");
    }
}

/// SG46e: Type/Space у текстурника (аналог Sample Texture 2D Unity).
/// Normal — выборка из material_data_tex + распаковка *2−1; Space —
/// Tangent как есть, World через sg_nrm_to_world (TBN вершинных
/// тангентов), View — ещё поворот frame.view, Object — через
/// object.normal_mat инстанса. Скалярные каналы при Normal — сырые.
/// mip/ty/space сериализуются канонически (kebab).
#[test]
fn sg46e_tex_type_space_codegen() {
    for (space, want) in [
        (
            SgNormalSpace::Tangent,
            "let sg10_0 = sg_material_normal(material_data_tex, 5, textureSample(material_data_tex, material_sampler, sg9_0, 5).rgb);",
        ),
        (
            SgNormalSpace::World,
            "let sg10_0 = surface_normal_to_world(sg_frame, sg_material_normal(material_data_tex, 5, textureSample(material_data_tex, material_sampler, sg9_0, 5).rgb));",
        ),
        (
            SgNormalSpace::View,
            "let sg10_0 = (frame.view * vec4f(surface_normal_to_world(sg_frame, sg_material_normal(material_data_tex, 5, textureSample(material_data_tex, material_sampler, sg9_0, 5).rgb)), 0.0)).xyz;",
        ),
        (
            SgNormalSpace::Object,
            "let sg10_0 = normalize((object.normal_mat * vec4f(sg_material_normal(material_data_tex, 5, textureSample(material_data_tex, material_sampler, sg9_0, 5).rgb), 0.0)).xyz);",
        ),
    ] {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "тип/пространство".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(9, 0.0, 0.0, SgNodeKind::Uv),
                n(10, 0.0, 0.0, SgNodeKind::BakedTexture {
                    layer: 5,
                    clamp: false,
                    mip: SgMipMode::default(),
                    sampler: None,
                    ty: SgTexType::Normal,
                    space,
                }),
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
        assert!(src.contains(want), "{space:?}: нет «{want}»");
        // Скалярный канал при Normal — сырой texel, без распаковки.
        let raw = "let sg10_3 = textureSample(material_data_tex, material_sampler, sg9_0, 5).r;";
        assert!(src.contains(raw), "{space:?}: нет «{raw}»");
    }
    // SampleTexture с Normal читает слот нормал-карты материала (params3.x).
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "слот нормали".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::SampleTexture {
                    mip: SgMipMode::default(),
                    ty: SgTexType::Normal,
                    space: SgNormalSpace::Tangent,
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
        probe: None,
        structs: Vec::new(),
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains(
        "textureSample(material_data_tex, material_sampler, in.uv, i32(object.params3.x + 0.5))"
    ));
    // Серийный след: non-default пишется, default — нет.
    let mut gy = ShaderGraph::new_surface("тип yaml");
    gy.nodes.push(n(
        1,
        0.0,
        0.0,
        SgNodeKind::SampleTexture {
            mip: SgMipMode::default(),
            ty: SgTexType::Normal,
            space: SgNormalSpace::World,
        },
    ));
    let s = gy.to_gsg_string().unwrap();
    assert!(s.contains("ty: normal"), "нет ty: normal:\n{s}");
    assert!(s.contains("space: world"), "нет space: world:\n{s}");
    assert!(
        !s.contains("ty: default"),
        "default не должен сериализоваться:\n{s}"
    );
    assert!(
        !s.contains("space: tangent"),
        "tangent не должен сериализоваться:\n{s}"
    );
}

/// SG46e: запекание Normal-текстуры идёт в DATA-библиотеку (линейный массив
/// карты нормалей), Default — в цветную; потеря в data-резолвере даёт
/// маджента-шахматку и путь в missing.
#[test]
fn sg46e_bake_normal_uses_data_library() {
    let mut g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "запекание normal".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::ConstantTexture {
                    path: "assets/textures/n.png".into(),
                    clamp: false,
                    mip: SgMipMode::default(),
                    sampler: None,
                    ty: SgTexType::Normal,
                    space: SgNormalSpace::Tangent,
                },
            ),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::ConstantTexture {
                    path: "assets/textures/c.png".into(),
                    clamp: false,
                    mip: SgMipMode::default(),
                    sampler: None,
                    ty: SgTexType::default(),
                    space: SgNormalSpace::Tangent,
                },
            ),
            n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 0, 3, 0), e(2, 0, 3, 0)],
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
    let missing = bake_textures(
        &mut g,
        &mut |p| (p == "assets/textures/c.png").then_some(3),
        &mut |p| (p == "assets/textures/n.png").then_some(9),
        &mut |_| None,
    );
    assert!(missing.is_empty());
    assert!(matches!(
        g.nodes[0].kind,
        SgNodeKind::BakedTexture {
            layer: 9,
            ty: SgTexType::Normal,
            ..
        }
    ));
    assert!(matches!(
        g.nodes[1].kind,
        SgNodeKind::BakedTexture {
            layer: 3,
            ty: SgTexType::Default,
            ..
        }
    ));
    // Потеря в data-библиотеке — шахматка + missing (цветный резолвер не
    // должен подставляться для Normal).
    let mut g2 = g.clone();
    g2.nodes[0].kind = SgNodeKind::ConstantTexture {
        path: "assets/textures/n.png".into(),
        clamp: false,
        mip: SgMipMode::default(),
        sampler: None,
        ty: SgTexType::Normal,
        space: SgNormalSpace::Tangent,
    };
    let missing = bake_textures(&mut g2, &mut |_| None, &mut |_| None, &mut |_| None);
    assert_eq!(missing, vec!["assets/textures/n.png".to_string()]);
    assert!(matches!(
        g2.nodes[0].kind,
        SgNodeKind::BakedTexture {
            layer: crate::textures::MISSING_TEXTURE_LAYER,
            ..
        }
    ));
}

/// SG7b: нода нормал-карты — линейный data-массив, слой нормали материала,
/// без sRGB-поправки; выход на порт normal выхода поверхности; эпилог TBN
/// попадает в блок.
#[test]
fn sample_normal_feeds_tbn_epilogue() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "рельеф".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::SampleNormal {
                    mip: Default::default(),
                },
            ),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 0, 2, 4)],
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
    assert!(src.contains(
        "sg_material_normal(material_data_tex, i32(object.params3.x + 0.5), textureSample(material_data_tex, material_sampler, in.uv, i32(object.params3.x + 0.5)).rgb)"
    ));
    assert!(
        !src.contains("0.4545"),
        "sRGB-поправка карты нормалей удалена"
    );
    assert!(src.contains("let sg_normal = sg1_0;"));
    assert!(src.contains("surface_normal_to_world(sg_frame, sg_normal)"));
    // Незапечённый ConstantTexture (панель до extract) валиден: белый слой.
    let mut g2 = g.clone();
    g2.nodes[0].kind = SgNodeKind::ConstantTexture {
        path: "x.png".into(),
        clamp: false,
        mip: Default::default(),
        sampler: None,
        ty: Default::default(),
        space: Default::default(),
    };
    validate_wgsl(&fragment_source(MESH_WGSL, Some(&g2)).unwrap()).unwrap();
}

/// SG7b: пустой граф определяет sg_normal по умолчанию — эпилог
/// возвращает геометрическую нормаль (select-ветка «карты нет»).
#[test]
fn empty_graph_default_normal_is_geometric() {
    let g = ShaderGraph::new_surface("пустой");
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg_normal = vec3f(0.0, 0.0, 1.0);"));
    assert!(src.contains("let n_view = (frame.view * vec4f(sg_n, 0.0)).xyz;"));
}

/// SG10a: математика — Dot даёт скаляр, Fresnel — формула Шлика,
/// Normalize полиморфен, Cross строго vec3.
#[test]
fn math_nodes_codegen() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "математика".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::Normal),
            n(2, 0.0, 0.0, SgNodeKind::Dot),
            n(3, 0.0, 0.0, SgNodeKind::Fresnel),
            n(4, 0.0, 0.0, SgNodeKind::Multiply),
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            n(6, 0.0, 0.0, SgNodeKind::Cross),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(1, 0, 2, 1), // dot(n, n)
            e(1, 0, 3, 0), // cosθ = n·v ≈ n (демо)
            e(2, 0, 4, 1),
            e(3, 0, 4, 0),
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
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg2_0 = dot(sg1_0, sg1_0);"));
    let fresnel_line = src
        .lines()
        .find(|l| l.contains("let sg3_0"))
        .expect("строка френеля")
        .to_string();
    assert!(
        fresnel_line.contains("pow(1.0 - saturate(sg1_0)") && fresnel_line.contains("5.0"),
        "френель: {fresnel_line}"
    );
    // Dot-выход скалярный: сплат до vec3 в multiply с vec3.
    assert!(src.contains("vec3f(sg2_0)"));
    // Cross со скаляром — ошибка типов (строгий vec3).
    let mut bad = ShaderGraph::new_surface("кросс");
    bad.nodes.push(n(9, 0.0, 0.0, SgNodeKind::Cross));
    bad.edges.push(e(9, 0, 1, 1));
    assert!(matches!(
        fragment_source(MESH_WGSL, Some(&bad)).unwrap_err(),
        SgError::TypeMismatch { .. }
    ));
}

/// SG10b: TBN-нода читает тот же базис, что и выход поверхности.
#[test]
fn tangent_normal_to_world_node() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "тбн".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::TangentNormalToWorld),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 0, 2, 4)],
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
    assert!(src.contains("let sg1_0 = surface_normal_to_world(sg_frame,"));
    assert!(src.contains("let sg_normal = sg1_0;"));
}

#[test]
fn glass_normal_to_world_uses_uv_fallback_without_a_tangent_varying() {
    let mut g = ShaderGraph::new_surface("basis");
    g.kind = SgKind::Glass;
    g.nodes[0].kind = SgNodeKind::GlassOutput;
    g.nodes
        .push(n(2, 0.0, 0.0, SgNodeKind::TangentNormalToWorld));
    g.edges.push(e(2, 0, g.nodes[0].id, 0));
    let src = fragment_source(GLASS_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("surface_tangent_frame(geom_n, in.normal, vec4f(0.0),"));
    assert!(src.contains("let sg2_0 = surface_normal_to_world(sg_frame,"));
}

/// SG11b: статический переключатель — мёртвая ветка не эмитится,
/// значение входит в structure_key (смена = перекомпиляция варианта),
/// подграф мёртвой ветки может быть даже невалидным.
#[test]
fn static_switch_dead_branch_not_emitted() {
    let mk = |strength: f32| ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "переключатель".into(),
        params: vec![SgParam {
            name: "detail".into(),
            default: SgParamValue::Scalar(strength),
            is_static: true,
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,

            count: None,
            array_defaults: Vec::new(),
        }],
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::Time),
            n(2, 0.0, 0.0, SgNodeKind::Sin),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::StaticSwitch {
                    name: "detail".into(),
                },
            ),
            n(4, 0.0, 0.0, SgNodeKind::ObjectRoughness),
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        consts: Vec::new(),
        edges: vec![
            e(1, 0, 2, 0),
            e(2, 0, 3, 0), // true-ветка: пульс
            e(4, 0, 3, 1), // false-ветка: константа материала
            e(3, 0, 5, 1), // roughness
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
    // Стат false (0.0): live-ветка — roughness материала; sin не эмитится.
    let off = mk(0.0);
    let src = fragment_source(MESH_WGSL, Some(&off)).unwrap();
    validate_wgsl(&src).unwrap();
    let line = src.lines().find(|l| l.contains("let sg3_0")).unwrap();
    assert!(
        line.contains("sg4_0"),
        "выбрана false-ветка (источник roughness), факт: {line}"
    );
    assert!(src.contains("let sg4_0 = object.params.x;"));
    assert!(!src.contains("sg2_0"), "мёртвая ветка (sin) не эмитится");
    // Стат true: live-ветка — пульс; структура изменилась.
    let on = mk(1.0);
    let src_on = fragment_source(MESH_WGSL, Some(&on)).unwrap();
    validate_wgsl(&src_on).unwrap();
    let line_on = src_on.lines().find(|l| l.contains("let sg3_0")).unwrap();
    assert!(
        line_on.contains("sg2_0"),
        "выбрана true-ветка, факт: {line_on}"
    );
    assert!(
        !src_on.contains("object.params.x"),
        "мёртвая ветка не читает материал"
    );
    // Значение стата — структура: ключи различаются, дефолтная динамика — нет.
    assert_ne!(on.structure_key(), off.structure_key());
    // Оверрайд стата через fragment_source_with: тот же граф, другой код.
    let mut over = std::collections::BTreeMap::new();
    over.insert("detail".to_string(), SgParamValue::Scalar(1.0));
    let src_over = fragment_source_with(
        MESH_WGSL,
        &off,
        &over,
        &NoFnSource,
        &SgCustomParams::default(),
    )
    .unwrap();
    assert!(
        src_over.contains("let sg3_0 = sg2_0;"),
        "оверрайд стата сработал"
    );
}

/// SG24a: template_for для классов без шаблона — ошибка, не паника
/// (класс приходит из ассета: Free/Function в .gsg — легальный ввод).
#[test]
fn sg24a_template_for_free_function_errs() {
    assert!(template_for(SgKind::Free).is_err());
    assert!(template_for(SgKind::Function).is_err());
    for kind in [
        SgKind::Surface,
        SgKind::Glass,
        SgKind::Post,
        SgKind::Compute,
    ] {
        assert!(template_for(kind).is_ok(), "{kind:?} — шаблонный класс");
    }
}

/// SG24b: классификатор свободных нод — палитра показывает «Свободные»
/// только Free-классу, смена класса блокируется по тем же нодам.
#[test]
fn sg24b_free_only_and_menu_category() {
    assert!(SgNodeKind::FreeIn {
        name: "uv".into(),
        ty: "vec2f".into()
    }
    .free_only());
    assert!(SgNodeKind::FreeGlobal {
        path: "frame".into(),
        ty: "vec3f".into()
    }
    .free_only());
    assert!(SgNodeKind::FreeOutput {
        outputs: Vec::new()
    }
    .free_only());
    assert!(SgNodeKind::FreeCall {
        name: "f".into(),
        args: 1
    }
    .free_only());
    assert!(SgNodeKind::FreeAccess {
        path: "a[{0}]".into()
    }
    .free_only());
    assert!(SgNodeKind::FreeStore {
        path: "data".into(),
        texture: false
    }
    .free_only());
    assert!(!SgNodeKind::Time.free_only());
    assert!(!SgNodeKind::SurfaceOutput.free_only());
    // Категория палитры «Свободные»: только свободные ноды.
    let cat = NODE_MENU
        .iter()
        .find(|(c, _)| *c == "Свободные")
        .expect("категория «Свободные»");
    assert!(!cat.1.is_empty());
    for make in cat.1 {
        let k = make();
        assert!(k.free_only(), "{:?} не free_only", k);
    }
}

/// SG24e: назначение текстуры пользовательского ресурса переживает
/// канонический .gsg (поле пусто — не пишется, как у values).
#[test]
fn sg24e_resource_texture_yaml_roundtrip() {
    let mut g = ShaderGraph::code_shell(SgKind::Free);
    g.resources.push(SgResource {
        name: "my_tex".into(),
        class: SgResourceClass::SampledTexture,
        ty: "texture_2d<f32>".into(),
        group: 1,
        binding: 0,
        min_size: 0,
        values: Vec::new(),
        texture: "assets/textures/x.png".into(),
        imported: false,
    });
    let text = g.to_gsg_string().unwrap();
    let back = ShaderGraph::from_gsg_str(&text).unwrap();
    assert_eq!(back.resources[0].texture, "assets/textures/x.png");
}

/// SG27a: заметка-стикер невидима для кодогена (WGSL ≡ без ноды), а её
/// содержимое (заголовок/текст/цвет) не входит в structure_key. В .gsg
/// содержимое сериализуется и переживает каноничный round-trip.
#[test]
fn sg27a_sticky_note_is_codegen_neutral() {
    let plain = ShaderGraph::new_surface("sg27a");
    let mut noted = ShaderGraph::new_surface("sg27a");
    let id = super::max_node_id(&noted) + 1;
    noted.nodes.push(n(
        id,
        400.0,
        50.0,
        SgNodeKind::StickyNote {
            title: "Черновик".into(),
            text: "подправить блик".into(),
            color: [200, 100, 50, 255],
        },
    ));
    let a = fragment_source(MESH_WGSL, Some(&plain)).unwrap();
    let b = fragment_source(MESH_WGSL, Some(&noted)).unwrap();
    assert_eq!(a, b, "заметка не меняет WGSL");
    // Содержимое заметки — не структура: ключ одинаков.
    let mut edited = noted.clone();
    for node in &mut edited.nodes {
        if let SgNodeKind::StickyNote { text, color, .. } = &mut node.kind {
            *text = "совсем другой текст".into();
            *color = [1, 2, 3, 255];
        }
    }
    assert_eq!(noted.structure_key(), edited.structure_key());
    // Сериализация содержимого жива: каноничный round-trip.
    let text = noted.to_gsg_string().unwrap();
    let back = ShaderGraph::from_gsg_str(&text).unwrap();
    assert_eq!(back.to_gsg_string().unwrap(), text);
    let note = back
        .nodes
        .iter()
        .find_map(|x| match &x.kind {
            SgNodeKind::StickyNote { title, text, color } => Some((title, text, color)),
            _ => None,
        })
        .expect("заметка пережила сериализацию");
    assert_eq!(note.0, "Черновик");
    assert_eq!(note.1, "подправить блик");
    assert_eq!(note.2, &[200, 100, 50, 255]);
}

/// SG27c: exposed/options параметра — редакторские флаги. В structure_key
/// не входят (как range), в YAML пишутся только при не-дефолте; старые
/// файлы без полей читаются serde-дефолтами (покрытие — round-trip всех
/// .gsg репозитория, они полей не имеют).
#[test]
fn sg27c_param_exposed_and_options_are_editorial() {
    let mut g = ShaderGraph::new_surface("sg27c");
    g.params.push(SgParam {
        name: "режим".into(),
        default: SgParamValue::Int(SgInt(1)),
        is_static: true,
        exposed: true,
        options: None,
        range: None,
        desc: None,
        sampler: None,

        count: None,
        array_defaults: Vec::new(),
    });
    let key_plain = g.structure_key();
    // Внутренний параметр с вариантами выбора — тот же structure_key:
    // семантику многовариантного переключателя несёт нода (SG27d), не флаг.
    g.params[0].exposed = false;
    g.params[0].options = Some(vec!["выкл".into(), "вкл".into()]);
    assert_eq!(
        key_plain,
        g.structure_key(),
        "exposed/options — редакторские, структуру не меняют"
    );
    let text = g.to_gsg_string().unwrap();
    let back = ShaderGraph::from_gsg_str(&text).unwrap();
    assert_eq!(back.params[0].exposed, false);
    assert_eq!(
        back.params[0].options,
        Some(vec!["выкл".to_string(), "вкл".to_string()])
    );
    let canon = back.to_gsg_string().unwrap();
    assert_eq!(canon, text, "каноничный round-trip с флагами");
    // Дефолтные флаги в YAML не пишутся (каноничность старых файлов).
    g.params[0].exposed = true;
    g.params[0].options = None;
    let text2 = g.to_gsg_string().unwrap();
    assert!(!text2.contains("exposed"), "exposed: true не пишется");
    assert!(!text2.contains("options"), "options: None не пишется");
}

/// SG27d: enum-кейворд — EnumSwitch выбирает вход по индексу статического
/// Int-параметра с options; мёртвые ветки не эмитятся; оверрайд статика —
/// другой код; индекс вне вариантов отклоняется кодогеном; round-trip.
#[test]
fn sg27d_enum_switch_variants_prune_and_validate() {
    let mut g = ShaderGraph::new_surface("sg27d");
    g.params.push(SgParam {
        name: "режим".into(),
        default: SgParamValue::Int(SgInt(1)),
        is_static: true,
        exposed: true,
        options: Some(vec!["r".into(), "g".into(), "b".into()]),
        range: None,
        desc: None,
        sampler: None,

        count: None,
        array_defaults: Vec::new(),
    });
    // Именованные константы (SG22e): выбор ветки виден по имени в let.
    g.consts.push(SgConst {
        name: "R".into(),
        value: SgParamValue::Scalar(0.5),
        ty: SgParamType::Scalar,
    });
    g.consts.push(SgConst {
        name: "G".into(),
        value: SgParamValue::Scalar(0.3),
        ty: SgParamType::Scalar,
    });
    g.consts.push(SgConst {
        name: "B".into(),
        value: SgParamValue::Scalar(0.7),
        ty: SgParamType::Scalar,
    });
    let base = super::max_node_id(&g);
    g.nodes.push(n(
        base + 1,
        0.0,
        0.0,
        SgNodeKind::NamedConst {
            name: "R".into(),
            ty: SgParamType::Scalar,
        },
    ));
    g.nodes.push(n(
        base + 2,
        0.0,
        0.0,
        SgNodeKind::NamedConst {
            name: "G".into(),
            ty: SgParamType::Scalar,
        },
    ));
    g.nodes.push(n(
        base + 3,
        0.0,
        0.0,
        SgNodeKind::NamedConst {
            name: "B".into(),
            ty: SgParamType::Scalar,
        },
    ));
    g.nodes.push(n(
        base + 4,
        0.0,
        0.0,
        SgNodeKind::EnumSwitch {
            name: "режим".into(),
            cases: vec!["r".into(), "g".into(), "b".into()],
        },
    ));
    g.edges.push(e(base + 1, 0, base + 4, 0));
    g.edges.push(e(base + 2, 0, base + 4, 1));
    g.edges.push(e(base + 3, 0, base + 4, 2));
    g.edges.push(e(base + 4, 0, base, 1)); // roughness = выбор (выход из new_surface)
                                           // Дефолт статика = 1 → ветка «G», остальные не эмитятся.
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg5_0 = G;"), "выбрана ветка «g»: {src}");
    assert!(!src.contains("let sg5_0 = R;"), "ветка «r» не эмитится");
    assert!(!src.contains("let sg5_0 = B;"), "ветка «b» не эмитится");
    // Оверрайд статика: индекс 2 → ветка «B».
    let mut over = std::collections::BTreeMap::new();
    over.insert("режим".to_string(), SgParamValue::Int(SgInt(2)));
    let src_b = fragment_source_with(
        MESH_WGSL,
        &g,
        &over,
        &NoFnSource,
        &SgCustomParams::default(),
    )
    .unwrap();
    validate_wgsl(&src_b).unwrap();
    assert!(src_b.contains("let sg5_0 = B;"), "оверрайд: ветка «b»");
    assert!(!src_b.contains("let sg5_0 = G;"), "ветка «g» мертва");
    // Значение статика — структура: ключи различаются.
    let mut g2 = g.clone();
    g2.params[0].default = SgParamValue::Int(SgInt(0));
    assert_ne!(g.structure_key(), g2.structure_key());
    // Индекс вне вариантов — ошибка кодогена.
    let mut bad = g.clone();
    bad.params[0].default = SgParamValue::Int(SgInt(7));
    assert!(
        fragment_source(MESH_WGSL, Some(&bad)).is_err(),
        "индекс 7 вне 0..3 — BadParams"
    );
    // Round-trip с подписями вариантов.
    let text = g.to_gsg_string().unwrap();
    let back = ShaderGraph::from_gsg_str(&text).unwrap();
    assert_eq!(back.to_gsg_string().unwrap(), text);
    let en = back
        .nodes
        .iter()
        .find_map(|x| match &x.kind {
            SgNodeKind::EnumSwitch { name, cases } => Some((name, cases)),
            _ => None,
        })
        .expect("EnumSwitch пережил сериализацию");
    assert_eq!(en.0, "режим");
    assert_eq!(
        en.1,
        &vec!["r".to_string(), "g".to_string(), "b".to_string()]
    );
}

/// SG27f: render_state графа — дефолт не пишется в YAML (каноничность
/// старых файлов), не-дефолт сериализуется, входит в structure_key
/// (смена состояния = пересборка варианта) и переживает round-trip.
#[test]
fn sg27f_render_state_round_trip_and_structure() {
    use crate::shader_graph::{SgBlend, SgCull, SgRenderState};
    let g = ShaderGraph::new_surface("sg27f");
    let text = g.to_gsg_string().unwrap();
    assert!(!text.contains("render_state"), "дефолт в YAML не пишется");
    assert_eq!(g.structure_key(), g.clone().structure_key());
    // Не-дефолт: пишется, меняет structure_key, round-trip каноничен.
    let mut g = ShaderGraph::new_surface("sg27f");
    g.render_state = SgRenderState {
        cull: SgCull::Back,
        zwrite: false,
        blend: SgBlend::Additive,
        ..Default::default()
    };
    let text = g.to_gsg_string().unwrap();
    assert!(text.contains("render_state"), "не-дефолт пишется: {text}");
    assert!(text.contains("back"), "cull сериализован");
    assert!(text.contains("additive"), "blend сериализован");
    assert_ne!(
        g.structure_key(),
        ShaderGraph::new_surface("sg27f").structure_key(),
        "смена состояния — другая структура варианта"
    );
    let back = ShaderGraph::from_gsg_str(&text).unwrap();
    assert_eq!(back.render_state, g.render_state);
}

/// SG27g: кастомные интерполяторы — поле в struct VsOutGBuffer (location с
/// 8), записи в ОБЕИХ vs-функциях, чтение фрагментом in.sg_v_*; пустой
/// граф вырезает маркеры бит-в-бит; валидация пар/имён/бюджета.
#[test]
fn sg27g_custom_interpolators_codegen() {
    let mut g = ShaderGraph::new_surface("sg27g");
    let base = super::max_node_id(&g);
    g.nodes.push(n(
        base + 1,
        0.0,
        0.0,
        SgNodeKind::ConstantColor {
            value: [1.0, 0.0, 0.0],
        },
    ));
    g.nodes.push(n(
        base + 2,
        0.0,
        0.0,
        SgNodeKind::VaryingOut {
            name: "tint".into(),
            ty: SgType::Vec3,
        },
    ));
    g.nodes.push(n(
        base + 3,
        0.0,
        0.0,
        SgNodeKind::VaryingIn {
            name: "tint".into(),
            ty: SgType::Vec3,
        },
    ));
    g.edges.push(e(base + 1, 0, base + 2, 0));
    g.edges.push(e(base + 3, 0, base, 0)); // albedo = tint
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(
        src.contains("@location(9) sg_v_tint: vec3f,"),
        "поле varying'а в структуре (location 9 — слот 8 занят полем local, SG46)"
    );
    assert_eq!(
        src.matches("out.sg_v_tint = ").count(),
        2,
        "запись в обеих vs-функциях"
    );
    assert!(
        src.contains("= in.sg_v_tint;"),
        "фрагмент читает интерполятор"
    );
    // Round-trip с нодами.
    let text = g.to_gsg_string().unwrap();
    let back = ShaderGraph::from_gsg_str(&text).unwrap();
    assert_eq!(back.to_gsg_string().unwrap(), text);
    // Маркеры вырезаны в любом случае.
    assert!(!src.contains("SG_VSOUT"));
    // Без интерполяторов — бит-в-бит прежняя геометрия (маркеров нет).
    let plain = fragment_source(MESH_WGSL, Some(&ShaderGraph::new_surface("п"))).unwrap();
    assert!(!plain.contains("SG_VSOUT"));
    validate_wgsl(&plain).unwrap();
    // In без Out — UnknownVarying.
    let mut bad = g.clone();
    bad.nodes
        .retain(|x| !matches!(x.kind, SgNodeKind::VaryingOut { .. }));
    assert!(fragment_source(MESH_WGSL, Some(&bad)).is_err());
    // Расхождение типов пары — TypeMismatch.
    let mut mm = g.clone();
    for x in &mut mm.nodes {
        if let SgNodeKind::VaryingIn { ty, .. } = &mut x.kind {
            *ty = SgType::Scalar;
        }
    }
    assert!(fragment_source(MESH_WGSL, Some(&mm)).is_err());
    // Имя не-идентификатор — BadVaryingName.
    let mut bn = g.clone();
    for x in &mut bn.nodes {
        match &mut x.kind {
            SgNodeKind::VaryingOut { name, .. } | SgNodeKind::VaryingIn { name, .. } => {
                *name = "2bad".into();
            }
            _ => {}
        }
    }
    assert!(fragment_source(MESH_WGSL, Some(&bn)).is_err());
    // Бюджет слотов: 9 интерполяторов при 8 слотах.
    let mut many = ShaderGraph::new_surface("много");
    let base = super::max_node_id(&many);
    for i in 0..9u64 {
        many.nodes.push(n(
            base + 1 + i,
            0.0,
            0.0,
            SgNodeKind::VaryingOut {
                name: format!("v{i}"),
                ty: SgType::Scalar,
            },
        ));
    }
    assert!(fragment_source(MESH_WGSL, Some(&many)).is_err());
}

/// SG27g: интерполяторы вне surface-графов отклоняются кодогеном.
#[test]
fn sg27g_varyings_surface_only() {
    let mut g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Glass,
        name: "стекло".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::VaryingIn {
                    name: "tint".into(),
                    ty: SgType::Vec3,
                },
            ),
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
    assert!(fragment_source(GLASS_WGSL, Some(&g)).is_err());
    // И surface_only() у нод палитры.
    assert!(SgNodeKind::VaryingOut {
        name: "a".into(),
        ty: SgType::Scalar
    }
    .surface_only());
}

// ── Массивы параметров (42f) ──

#[test]
fn sg43_normal_family_codegen_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "sg43".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::Uv),
            n(
                2,
                0.0,
                0.0,
                SgNodeKind::NormalFromHeight {
                    mip: SgMipMode::default(),
                },
            ),
            n(3, 0.0, 0.0, SgNodeKind::NormalStrength),
            n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
            n(5, 0.0, 0.0, SgNodeKind::NormalBlend),
            n(6, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0), // height.uv = uv
            e(2, 0, 3, 0), // strength.normal = из высоты
            e(4, 0, 3, 1), // strength.strength = 2.0
            e(3, 0, 5, 0), // blend.base = strength
            e(5, 0, 6, 4), // normal выхода = blend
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
    // Тапы по data-слою нормал-карты (params3.x): сдвиги ±offset.
    assert!(src.contains("vec2f(0.01 * -1.0, 0.01 * 0.0)"), "{src}");
    assert!(src.contains("vec2f(0.01 * 1.0, 0.01 * 0.0)"), "{src}");
    assert!(src.contains("vec2f(0.01 * 0.0, 0.01 * -1.0)"), "{src}");
    assert!(src.contains("vec2f(0.01 * 0.0, 0.01 * 1.0)"), "{src}");
    // Знаменатель с клампом против деления на ноль (strength узла —
    assert!(
        src.contains(&format!(
            "normalize(vec3f((sg2_0).xy * sg_params.data[{c0}].x, (sg2_0).z))",
            c0 = SG_CONST_BASE
        )),
        "{src}"
    );
    assert!(src.contains("(1.0 / (2.0 * max(0.01, 1e-5)))"), "{src}");
    // Strength: растяжение xy + renormalize.
    assert!(
        src.contains(&format!(
            "normalize(vec3f((sg2_0).xy * sg_params.data[{c0}].x, (sg2_0).z))",
            c0 = SG_CONST_BASE
        )),
        "{src}"
    );
    // Whiteout: xy складываются, z перемножается (detail — дефолт).
    assert!(src.contains(
        "normalize(vec3f((sg3_0).xy + (vec3f(0.0, 0.0, 1.0)).xy, (sg3_0).z * (vec3f(0.0, 0.0, 1.0)).z))"
    ), "{src}");
}

/// SG44: цвет — BlendColor (формула режима на RGB, альфа от base), Hue
/// (Родригес вокруг серой оси), Saturation (BT.709-люма), InvertColors,
/// ColorMask (Чебышёв + fuzz), Dither (hash12 по экранным пикселям).
#[test]
fn sg44_color_family_codegen_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "sg44".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::Uv),
            n(2, 0.0, 0.0, SgNodeKind::Checkerboard),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::BlendColor {
                    mode: SgColorBlendMode::Screen,
                },
            ),
            n(4, 0.0, 0.0, SgNodeKind::InvertColors),
            n(5, 0.0, 0.0, SgNodeKind::Dither),
            n(6, 0.0, 0.0, SgNodeKind::ConstantColor { value: [0.5; 3] }),
            n(7, 0.0, 0.0, SgNodeKind::Hue),
            n(8, 0.0, 0.0, SgNodeKind::Saturation),
            n(9, 0.0, 0.0, SgNodeKind::ColorMask),
            n(10, 0.0, 0.0, SgNodeKind::ScreenPosition),
            n(11, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),  // checker.uv = uv
            e(2, 0, 3, 0),  // blend.base = шахматка
            e(3, 0, 4, 0),  // invert.in = blend
            e(4, 0, 5, 0),  // dither.in = invert
            e(10, 0, 5, 1), // dither.uv = экранные UV
            e(5, 0, 11, 0), // base_color = дизеринг
            e(6, 0, 7, 0),  // hue.in = константа
            e(7, 0, 8, 0),  // saturation.in = hue
            e(8, 0, 11, 3), // emissive = saturation
            e(2, 0, 9, 0),  // mask.in = шахматка (fan-out)
            e(9, 0, 11, 6), // alpha = маска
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
    // Screen: b + t − b·t; альфа выхода — от base.
    assert!(
        src.contains("(sg2_0.rgb + vec4f(1.0).rgb - sg2_0.rgb * vec4f(1.0).rgb)"),
        "{src}"
    );
    assert!(
        src.contains("vec4f((sg2_0.rgb + vec4f(1.0).rgb - sg2_0.rgb * vec4f(1.0).rgb), sg2_0.a)"),
        "{src}"
    );
    // InvertColors: mix(v, 1−v, range).
    assert!(
        src.contains("mix(sg3_0, (vec4f(1.0) - sg3_0), vec4f(1.0))"),
        "{src}"
    );
    // Dither: hash12 по пикселям кадра (uv — let от ScreenPosition),
    // ± amount/2.
    assert!(
        src.contains("hash12((sg10_0) * frame.viewport.zw)"),
        "{src}"
    );
    assert!(src.contains("- 0.5) * 0.004)"), "{src}");
    // Hue: Родригес вокруг серой оси, offset в градусах → радианы.
    assert!(src.contains("cross(vec3f(0.5773502691896258)"), "{src}");
    assert!(src.contains("(0.0 * 0.017453292519943295)"), "{src}");
    // Saturation: luma BT.709.
    assert!(
        src.contains("mix(vec3f(dot(sg7_0, vec3f(0.2126, 0.7152, 0.0722))), sg7_0, 1.0)"),
        "{src}"
    );
    // ColorMask: Чебышёв по каналам, край с fuzziness и клампом.
    assert!(src.contains(
        "(1.0 - smoothstep(0.0, (0.0) + max(0.1, 1e-5), max(max(abs(sg2_0 - vec4f(1.0)).x, abs(sg2_0 - vec4f(1.0)).y), max(abs(sg2_0 - vec4f(1.0)).z, abs(sg2_0 - vec4f(1.0)).w))))"
    ), "{src}");
}

/// SG45: процедурные формы — эллипс / скруглённый прямоугольник /
/// многоугольник (SDF + fwidth-антиалиасинг), шахматка (GLSL-mod).
#[test]
fn sg45_shape_family_codegen_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "sg45".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::Uv),
            n(2, 0.0, 0.0, SgNodeKind::Ellipse),
            n(3, 0.0, 0.0, SgNodeKind::RoundedRect),
            n(4, 0.0, 0.0, SgNodeKind::Polygon),
            n(5, 0.0, 0.0, SgNodeKind::Checkerboard),
            n(6, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0), // ellipse.uv
            e(2, 0, 6, 1), // roughness = эллипс
            e(1, 0, 3, 0), // rect.uv
            e(3, 0, 6, 2), // metallic = прямоугольник
            e(1, 0, 4, 0), // polygon.uv
            e(4, 0, 6, 5), // custom_lighting = полигон
            e(1, 0, 5, 0), // checker.uv
            e(5, 0, 6, 0), // base_color = шахматка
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
    // Эллипс: нормированное расстояние с клампом радиусов, fwidth-край.
    assert!(
        src.contains("length(((sg1_0) - vec2f(0.5)) / max(vec2f(0.5, 0.5), vec2f(1e-5)))"),
        "{src}"
    );
    assert!(src.contains("(1.0 - smoothstep(0.5 - max(fwidth(length(((sg1_0) - vec2f(0.5)) / max(vec2f(0.5, 0.5), vec2f(1e-5)))), 1e-5)"), "{src}");
    // Скруглённый прямоугольник: box-SDF, roundness ≤ min(w,h)/2.
    assert!(
        src.contains("max(0.0, min(0.1, min(0.5, 0.5) * 0.5))"),
        "{src}"
    );
    assert!(src.contains("min(max((abs(((sg1_0) - vec2f(0.5)) * vec2f(0.5, 0.5)) - (vec2f(0.5, 0.5) * 0.5 - max(0.0, min(0.1, min(0.5, 0.5) * 0.5)))).x"), "{src}");
    // Многоугольник: SDF-хелпер common.wgsl.
    assert!(
        src.contains("sg_poly_sdf((sg1_0) - vec2f(0.5), 6.0, 0.4, 0.0)"),
        "{src}"
    );
    // Шахматка: GLSL-mod суммы клеток.
    assert!(src.contains(
        "mix(vec4f(0.0, 0.0, 0.0, 1.0), vec4f(1.0), ((floor((sg1_0).x * (vec2f(1.0)).x) + floor((sg1_0).y * (vec2f(1.0)).y)) % 2.0 + 2.0) % 2.0)"
    ), "{src}");
}

/// Этап 9 доработки отражений: нода «Планарное отражение» в glass-графе —
/// декларации на b7/b8 (b4 — сэмплер, b5 — страница параметров, b6 —
/// gi_applied), вход «Смещение» искажает uv, выход «Вес» (0/1) для микса
/// с фолбэком в графе.
#[test]
fn sg9x_planar_reflection_glass_scope_codegen() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Glass,
        name: "sg9x_glass_planar".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantVec2 { value: [0.1, 0.2] }),
            n(2, 0.0, 0.0, SgNodeKind::PlanarReflection),
            n(3, 0.0, 0.0, SgNodeKind::GlassOutput),
        ],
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
    let src = fragment_source(GLASS_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    // Glass-слоты b7/b8 (не b4/b5 surface-группы).
    assert!(
        src.contains("@group(1) @binding(7) var<uniform> planar_params: PlanarParams;"),
        "{src}"
    );
    assert!(
        src.contains("@group(1) @binding(8) var planar_reflect_tex: texture_2d_array<f32>;"),
        "{src}"
    );
    // Смещение волн применяется до guard; константа glass-графа читается
    // из страницы параметров (vec2-выражение в позиции смещения).
    let uv_line = src
        .lines()
        .find(|l| l.contains("let sg2_uv ="))
        .expect("строка sg2_uv");
    assert!(
        uv_line.contains("sg2_p.xy / sg2_p.w * vec2f(0.5, -0.5) + vec2f(0.5) + "),
        "{uv_line}"
    );
    assert!(uv_line.contains("sg_params.data["), "{uv_line}");
    // Вес валидности и цвет — оба выхода.
    assert!(
        src.contains("let sg2_1 = select(0.0, 1.0, sg2_ok);"),
        "{src}"
    );
    assert!(
        src.contains(
            "let sg2_0 = select(vec3f(0.0), sg_planar_sample(object, sg2_uv, 0.0).rgb, sg2_ok);"
        ),
        "{src}"
    );
}

/// Этап 9: surface-скоуп ноды — декларации на b4/b5 (geometry-sg группа),
/// неподключённое смещение даёт дефолт `vec2f(0.0)` (старые графы валидны).
#[test]
fn sg9x_planar_reflection_surface_scope_codegen() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "sg9x_surface_planar".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::PlanarReflection),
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
    // Current and pre-bounds generated exports must import strictly, both
    // with an embedded graph (SSR policy) and via structural reconstruction.
    for tagged in [false, true] {
        let mut g = g.clone();
        g.render_state.screen_space_reflections = !tagged;
        let current = fragment_source_export(MESH_WGSL, &g, &NoFnSource).unwrap().replace("\r\n", "\n");
        assert_eq!(current.starts_with(SG_EXPORT_HEADER), tagged);
        let old = current
            .replace(&include_str!("../planar_receiver.wgsl").replace("\r\n", "\n"), "")
            .replace("    bounds: array<mat2x4f, 4>,\n", "")
            .replace("mip_count: u32, bounded: u32,", "mip_count: u32, _pad: u32,")
            .replace("sg_planar_receiver_enabled(object, in.world)", "sg_planar_enabled(object)");
        let back = crate::shader_graph_import::wgsl_to_graph(&old).unwrap();
        assert!(back.nodes.iter().any(|n| matches!(n.kind, SgNodeKind::PlanarReflection)));
        let forged = old.replacen("sg_planar_enabled(object) > 0.5", "sg_planar_enabled(object) > 0.7", 1);
        assert!(crate::shader_graph_import::wgsl_to_graph(&forged).is_err());
    }
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(
        src.contains("@group(1) @binding(4) var<uniform> planar_params: PlanarParams;"),
        "{src}"
    );
    assert!(
        src.contains("@group(1) @binding(5) var planar_reflect_tex: texture_2d_array<f32>;"),
        "{src}"
    );
    assert!(
        src.contains(
            "let sg1_uv = sg1_p.xy / sg1_p.w * vec2f(0.5, -0.5) + vec2f(0.5) + vec2f(0.0);"
        ),
        "{src}"
    );
    assert!(
        src.contains("let sg1_1 = select(0.0, 1.0, sg1_ok);"),
        "{src}"
    );
}

/// Этап 9: roundtrip ноды «Планарное отражение» через обратный импортёр —
/// рукописный surface-шейдер по контракту SG16 (образец —
/// example_triplanar_surface: канонический хвост импортёра) с эмиссией
/// ноды (вход «Смещение» от живой ноды Multiply, строка веса sgN_1)
/// восстанавливается в граф: нода на месте, ребро offset восстановлено.
#[test]
fn sg9x_planar_reflection_import_roundtrip() {
    let base = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/shader_graphs/examples/example_triplanar_surface.wgsl"
    ))
    .expect("пример рядом с ассетами");
    let example = r#"    // Слой 0 («текстуры нет») — сетка показывает оси трипланара;
    // назначенный слой — честный трипланар по текстуре материала.
    var albedo = object.albedo.rgb * triplanar(in.world, n, layer);

    // Шероховатость — по доминирующей оси: грани «более плоские» глаже.
    let flatness = pow(max(abs(n.y), max(abs(n.x), abs(n.z))), 2.0);
    let roughness = mix(0.65, 0.35, flatness);"#;
    assert!(base.contains(example), "образец примера на месте");
    // Эмиссия ноды (фиксированная кодогеном) + источник смещения-ребра.
    let block = r#"    let sg91_0 = (vec2f(1.0, 0.0) * vec2f(0.3, 0.4));
    let sg92_p = planar_params.view_proj * vec4f(in.world, 1.0);
    let sg92_uv = sg92_p.xy / sg92_p.w * vec2f(0.5, -0.5) + vec2f(0.5) + sg91_0;
    let sg92_ok = planar_params.enabled > 0.5 && sg92_p.w > 0.0 && all(sg92_uv >= vec2f(0.0)) && all(sg92_uv <= vec2f(1.0));
    let sg92_1 = select(0.0, 1.0, sg92_ok);
    let sg92_0 = select(vec3f(0.0), textureSampleLevel(planar_reflect_tex, material_sampler, sg92_uv, 0.0).rgb, sg92_ok);
    let albedo = sg92_0;
    let roughness = sg92_1;"#;
    let src = base.replace(example, block);
    let (back, _fns) =
        crate::shader_graph_import::handwritten_to_graph(&src, "sg9x_roundtrip").unwrap();
    assert_eq!(back.kind, SgKind::Surface);
    let planar = back
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::PlanarReflection))
        .expect("нода «Планарное отражение» восстановлена");
    // Ребро offset восстановлено: от ноды умножения к offset-порту 0.
    let offset_edge = back
        .edges
        .iter()
        .find(|ed| ed.to_node == planar.id && ed.to_port == 0)
        .expect("ребро «Смещение» восстановлено");
    let mult = back
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::Multiply))
        .expect("нода-источник смещения (Multiply) восстановлена");
    assert_eq!(offset_edge.from_node, mult.id);
    // Цвет ноды заведён в альбедо поверхности (финал gbuffer0).
    assert!(
        back.edges
            .iter()
            .any(|ed| ed.from_node == planar.id && ed.from_port == 0),
        "выход 0 (цвет) кем-то потреблён"
    );
}

/// Э5 плана снятия ограничений: вход «Шероховатость» ноды «Планарное
/// отражение» — LOD-выборка мип-цепочки зеркала (размытие по гладкости).
/// Подключён — LOD = clamp(rough,0,1)·(textureNumLevels−1); неподключён —
/// строка бит-в-бит прежняя (паритет Э9, см. тест выше).
#[test]
fn sg9x_planar_reflection_roughness_codegen() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "sg9x_surface_planar_rough".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.7 }),
            n(2, 0.0, 0.0, SgNodeKind::PlanarReflection),
            n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 0, 2, 1), e(2, 0, 3, 0)],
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
    let final_line = src
        .lines()
        .find(|l| l.contains("let sg2_0 ="))
        .expect("финальная строка ноды");
    // Константа графа читается из страницы параметров в позиции roughness.
    assert!(
        final_line
            .contains("sg_planar_sample(object, sg2_uv, "),
        "{final_line}"
    );
    assert!(
        src.contains("min(capture.mip_count, textureNumLevels(planar_reflect_tex)) - 1u"),
        "{final_line}"
    );
}

/// Э5: roundtrip roughness-формы через обратный импортёр — ребро
/// «Шероховатость» (порт 1) восстанавливается из LOD-аргумента финальной
/// строки; прежняя форма (LOD 0.0) — без ребра (совместимость, тест выше).
#[test]
fn sg9x_planar_reflection_roughness_roundtrip() {
    let base = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/shader_graphs/examples/example_triplanar_surface.wgsl"
    ))
    .expect("пример рядом с ассетами");
    let example = r#"    // Слой 0 («текстуры нет») — сетка показывает оси трипланара;
    // назначенный слой — честный трипланар по текстуре материала.
    var albedo = object.albedo.rgb * triplanar(in.world, n, layer);

    // Шероховатость — по доминирующей оси: грани «более плоские» глаже.
    let flatness = pow(max(abs(n.y), max(abs(n.x), abs(n.z))), 2.0);
    let roughness = mix(0.65, 0.35, flatness);"#;
    assert!(base.contains(example), "образец примера на месте");
    // Эмиссия с roughness-входом: LOD-аргумент = clamp-форма от sg91.
    let block = r#"    let sg91 = 0.7;
    let sg92_p = planar_params.view_proj * vec4f(in.world, 1.0);
    let sg92_uv = sg92_p.xy / sg92_p.w * vec2f(0.5) + vec2f(0.5) + vec2f(0.0);
    let sg92_ok = planar_params.enabled > 0.5 && sg92_p.w > 0.0 && all(sg92_uv >= vec2f(0.0)) && all(sg92_uv <= vec2f(1.0));
    let sg92_1 = select(0.0, 1.0, sg92_ok);
    let sg92_0 = select(vec3f(0.0), textureSampleLevel(planar_reflect_tex, material_sampler, sg92_uv, clamp(sg91, 0.0, 1.0) * f32(textureNumLevels(planar_reflect_tex) - 1u)).rgb, sg92_ok);
    let albedo = sg92_0;
    let roughness = sg92_1;"#;
    let src = base.replace(example, block);
    // Current indexed form round-trips the same roughness edge as the legacy
    // scalar texture declarations below, without adding a user-facing slot pin.
    let indexed = src
        .replace("planar_params.view_proj * vec4f(in.world", "sg_planar_vp(object) * vec4f(in.world")
        .replace("planar_params.enabled > 0.5", "sg_planar_enabled(object) > 0.5")
        .replace("textureSampleLevel(planar_reflect_tex, material_sampler, sg92_uv, clamp(sg91, 0.0, 1.0) * f32(textureNumLevels(planar_reflect_tex) - 1u))", "sg_planar_sample(object, sg92_uv, sg91)");
    let finite = indexed.replace("sg_planar_enabled(object) > 0.5",
        "sg_planar_receiver_enabled(object, in.world) > 0.5");
    let (bounded_graph, _) = crate::shader_graph_import::handwritten_to_graph(&finite, "finite_planar").unwrap();
    assert!(bounded_graph.nodes.iter().any(|n| matches!(n.kind, SgNodeKind::PlanarReflection)));
    let (indexed_graph, _) = crate::shader_graph_import::handwritten_to_graph(&indexed, "indexed_planar").unwrap();
    let indexed_id = indexed_graph.nodes.iter().find(|n| matches!(n.kind,SgNodeKind::PlanarReflection)).unwrap().id;
    assert!(indexed_graph.edges.iter().any(|e|e.to_node == indexed_id && e.to_port == 1));
    let (back, _fns) =
        crate::shader_graph_import::handwritten_to_graph(&src, "sg9x_roundtrip_rough").unwrap();
    let planar = back
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::PlanarReflection))
        .expect("нода «Планарное отражение» восстановлена");
    // Ребро roughness восстановлено: от скалярной константы к порту 1.
    let rough_edge = back
        .edges
        .iter()
        .find(|ed| ed.to_node == planar.id && ed.to_port == 1)
        .expect("ребро «Шероховатость» восстановлено");
    let constant = back
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::ConstantScalar { value: 0.7 }))
        .expect("нода-источник шероховатости восстановлена");
    assert_eq!(rough_edge.from_node, constant.id);
}

#[test]
fn material_array_slice_is_independent_of_logical_texture_id() {
    let n = SgNodeKind::SampleTextureLayer {
        mip: SgMipMode::Lod,
    };
    let ports = n.inputs();
    assert_eq!(ports.last().unwrap().name, "slice");
    let expr = n.expr(
        &["uv", "asset_id", "s", "lod", "frame"].map(str::to_string),
        3,
        SgType::Scalar,
    );
    assert!(
        expr.contains(
            "sg_material_sample_slice_level(material_tex, s, uv, i32(asset_id), i32(frame), lod)"
        ),
        "{expr}"
    );
}

#[test]
fn material_array_slice_serialized_surface_uses_material_parameters() {
    let g = ShaderGraph::from_gsg_str(include_str!(
        "../../../../../assets/shader_graphs/examples/blue_noise_surface_stbn.gsg"
    ))
    .unwrap();
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("sg_material_sample_slice_level(material_tex,"));
}

#[test]
fn glass_sort_priority_defaults_to_zero_and_round_trips() {
    let source = "version: 3\nkind: glass\nname: Layer\nnodes: []\nedges: []\n";
    let mut glass = ShaderGraph::from_gsg_str(source).unwrap();
    let default_key = glass.structure_key();
    assert_eq!(glass.render_state.sort_priority, 0);
    assert!(!glass.to_gsg_string().unwrap().contains("sort_priority"));

    glass.render_state.sort_priority = -1;
    let yaml = glass.to_gsg_string().unwrap();
    assert!(yaml.contains("sort_priority: -1"));
    assert_ne!(default_key, glass.structure_key());
    let restored = ShaderGraph::from_gsg_str(&yaml).unwrap();
    assert_eq!(restored.render_state.sort_priority, -1);
    assert_eq!(restored.to_gsg_string().unwrap(), yaml);
}

#[test]
fn sample_texture_asset_pin_appends_after_existing_mip_ports() {
    for (mip, old) in [
        (SgMipMode::Standard, &["uv", "sampler"][..]),
        (SgMipMode::Lod, &["uv", "sampler", "lod"][..]),
        (SgMipMode::Gradient, &["uv", "sampler", "ddx", "ddy"][..]),
        (SgMipMode::Bias, &["uv", "sampler", "bias"][..]),
    ] {
        let kind = SgNodeKind::SampleTexture {
            mip,
            ty: SgTexType::Default,
            space: SgNormalSpace::Tangent,
        };
        let ports = kind.inputs();
        assert_eq!(
            &ports[..old.len()]
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>(),
            old
        );
        assert_eq!(
            ports.get(old.len()).map(|p| p.name.as_str()),
            Some("texture")
        );
    }
}

fn sample_texture_with_object(object_node: &str, ty: &str) -> ShaderGraph {
    ShaderGraph::from_gsg_str(&format!(
        r#"version: 3
kind: surface
name: Object sampling
params:
  - {{name: Map, default: {{path: textures/default.ktx2}}}}
nodes:
  - {{id: 1, kind: surface-output, pos: [0, 0]}}
  - {{id: 2, kind: sample-texture, pos: [0, 0], mip: lod, ty: {ty}, defaults: {{uv: 'vec2f(0.25, 0.25)', lod: '1.0'}}}}
  - {{id: 3, pos: [0, 0], {object_node}}}
  - {{id: 4, kind: reroute, pos: [0, 0]}}
edges:
  - {{from_node: 2, from_port: 0, to_node: 1, to_port: 0}}
  - {{from_node: 3, from_port: 0, to_node: 4, to_port: 0}}
  - {{from_node: 4, from_port: 0, to_node: 2, to_port: 3}}
"#
    )).unwrap()
}

#[test]
fn glass_accepts_checked_texture_2d_but_rejects_array_view() {
    let mut g = sample_texture_with_object(
        "kind: texture-asset-2d, path: textures/map.ktx2, role: material-data",
        "default",
    );
    g.kind = SgKind::Glass;
    g.nodes.iter_mut().find(|n| n.id == 1).unwrap().kind = SgNodeKind::GlassOutput;
    g.nodes.iter_mut().find(|n| n.id == 3).unwrap().kind = SgNodeKind::TextureAssetParameter {
        name: "Map".into(),
        legacy_clamp: Some(true),
    };
    let src = fragment_source(GLASS_WGSL, Some(&g)).unwrap();
    let line = src.lines().find(|l| l.contains("let sg2_0 =")).unwrap();
    assert!(line.contains("sg_resource_sample_level(sg_resource_parameter(sg_params.data[0], false), material_sampler_clamp,"), "{line}");
    validate_wgsl(&src).unwrap();

    g.nodes.iter_mut().find(|n| n.id == 2).unwrap().kind = SgNodeKind::SampleTextureArray {
        mip: SgMipMode::Lod,
    };
    g.nodes.iter_mut().find(|n| n.id == 3).unwrap().kind =
        SgNodeKind::TextureArrayParameter { name: "Map".into() };
    g.edges
        .iter_mut()
        .find(|edge| edge.to_node == 2)
        .unwrap()
        .to_port = 0;
    let err = fragment_source(GLASS_WGSL, Some(&g)).unwrap_err();
    assert!(
        matches!(&err, SgError::NodeKindForbidden { node: 2 | 3, reason } if reason.contains("Texture2DArray")),
        "{err:?}"
    );
}

#[test]
fn triplanar_texture_input_overrides_legacy_path_and_uses_typed_roles() {
    for (mip, helper, port) in [
        (SgMipMode::Standard, "sg_triplanar", 5),
        (SgMipMode::Lod, "sg_triplanar_lod", 6),
        (SgMipMode::Bias, "sg_triplanar_bias", 6),
        (SgMipMode::Gradient, "sg_triplanar_grad", 7),
    ] {
        let mut graph = sample_texture_with_object(
            "kind: texture-asset-2d, path: textures/map.ktx2, role: material-data",
            "default",
        );
        let node = graph.nodes.iter_mut().find(|node| node.id == 2).unwrap();
        node.kind = SgNodeKind::TriplanarTexture {
            path: "textures/fallback.png".into(),
            clamp: true,
            mip,
            sampler: None,
        };
        node.defaults.clear();
        node.defaults.insert("tiling".into(), "2.0".into());
        graph
            .edges
            .iter_mut()
            .find(|e| e.to_node == 2)
            .unwrap()
            .to_port = port;
        let yaml = graph.to_gsg_string().unwrap();
        let mut graph = ShaderGraph::from_gsg_str(&yaml).unwrap();
        bake_textures(&mut graph, &mut |_| Some(7), &mut |_| None, &mut |_| None);
        let mut static_asset = graph.clone();
        let missing =
            super::super::params::bake_texture_assets(&mut static_asset, &mut |_, _| Some(13));
        assert!(missing.is_empty());
        let generate = |graph: &ShaderGraph| {
            let code = fragment_source(MESH_WGSL, Some(graph)).unwrap();
            validate_wgsl(&code).unwrap();
            code
        };
        let src = generate(&static_asset);
        let primitive = if mip == SgMipMode::Lod {
            "sg_resource_sample_level"
        } else {
            "sg_resource_sample_grad"
        };
        let line = src
            .lines()
            .find(|line| line.contains("let sg2_0 ="))
            .unwrap();
        assert_eq!(
            line.matches(&format!(
                "{primitive}(sg_resource_ref_2d(13u, 1u), material_sampler_clamp,"
            ))
            .count(),
            3
        );
        assert!(line.contains("sg_resource_projection(") && line.contains("(in.world * 2.0).zy"));
        graph.nodes.iter_mut().find(|n| n.id == 3).unwrap().kind =
            SgNodeKind::TextureAssetParameter {
                name: "Map".into(),
                legacy_clamp: None,
            };
        let src = generate(&graph);
        let line = src
            .lines()
            .find(|line| line.contains("let sg2_0 ="))
            .unwrap();
        assert_eq!(line.matches(&format!("{primitive}(sg_resource_parameter(sg_params.data[0], false), material_sampler_clamp,")).count(), 3);
        graph.edges.retain(|e| e.to_node != 4);
        let disconnected = generate(&graph);
        assert!(disconnected.contains(&format!(
            "let sg2_0 = {helper}(material_tex, material_sampler_clamp, 7,"
        )));
    }
}

fn executable_wgsl(source: &str) -> Vec<&str> {
    // The generator includes serialized edge/node counts in a diagnostic
    // comment even when the extra nodes/edges do not emit any code.
    source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect()
}

#[test]
fn sample_texture_asset_2d_role_lod_legacy_and_wgsl() {
    let source_node = "kind: texture-asset-2d, path: textures/map.ktx2, role: material-data";
    let graph = sample_texture_with_object(source_node, "default");
    let round_trip = ShaderGraph::from_gsg_str(&graph.to_gsg_string().unwrap()).unwrap();
    assert_eq!(
        round_trip.to_gsg_string().unwrap(),
        graph.to_gsg_string().unwrap()
    );
    let mut baked = graph.clone();
    let missing = super::super::params::bake_texture_assets(&mut baked, &mut |path, role| {
        assert_eq!(path, "textures/map.ktx2");
        assert_eq!(role, SgTextureObj::MaterialData);
        Some(13)
    });
    assert!(missing.is_empty());
    let src = fragment_source(MESH_WGSL, Some(&baked)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(
        src.contains(
            "sg_resource_sample_level(sg_resource_ref_2d(13u, 1u), material_sampler, vec2f(0.25, 0.25), 1.0)"
        ),
        "{src}"
    );
    let missing = fragment_source(MESH_WGSL, Some(&graph)).unwrap();
    assert!(missing.contains("vec4f(1.0, 0.0, 1.0, 1.0)"));
    let mut legacy = graph;
    legacy.edges.retain(|e| e.to_node != 2);
    let direct = fragment_source(MESH_WGSL, Some(&legacy)).unwrap();
    validate_wgsl(&direct).unwrap();
    assert!(direct.contains("textureSampleLevel(material_tex, material_sampler, vec2f(0.25, 0.25), i32(object.info.w + 0.5), 1.0)"), "{direct}");
    // A disconnected object reference doesn't alter the old shader expression.
    legacy.nodes.retain(|n| n.id <= 2);
    legacy.edges.retain(|e| e.to_node <= 2);
    let without_disconnected = fragment_source(MESH_WGSL, Some(&legacy)).unwrap();
    assert_eq!(
        executable_wgsl(&direct),
        executable_wgsl(&without_disconnected)
    );
    let color_normal = sample_texture_with_object(
        "kind: texture-asset-2d, path: textures/map.ktx2, role: material-color",
        "normal",
    );
    let error = fragment_source(MESH_WGSL, Some(&color_normal)).unwrap_err();
    assert!(error.to_string().contains("Texture2D"), "{error}");
    let data_normal = sample_texture_with_object(source_node, "normal");
    let mut baked_normal = data_normal;
    assert!(
        super::super::params::bake_texture_assets(&mut baked_normal, &mut |_, _| Some(13))
            .is_empty()
    );
    let src_normal = fragment_source(MESH_WGSL, Some(&baked_normal)).unwrap();
    validate_wgsl(&src_normal).unwrap();
    assert_ne!(src_normal, src);
}

#[test]
fn sample_texture_asset_parameter_override_uses_same_graph_and_checks_shape() {
    use std::collections::BTreeMap;
    let g = sample_texture_with_object("kind: texture-asset-parameter, name: Map", "default");
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(
        src.contains("sg_resource_sample_level(sg_resource_parameter(sg_params.data[0], false), material_sampler,")
    );
    let mut lookup = |path: &str| match path {
        "textures/default.ktx2" => Some((3, false)),
        "textures/replaced.ktx2" => Some((8, true)),
        _ => None,
    };
    let default = super::super::params::params_page_with_texture_shapes(
        &g,
        &mut lookup,
        &BTreeMap::new(),
        &mut |_, _| true,
    );
    let overrides = BTreeMap::from([(
        "Map".into(),
        SgParamValue::Texture(SgTexture {
            path: "textures/replaced.ktx2".into(),
            ..Default::default()
        }),
    )]);
    let replaced = super::super::params::params_page_with_texture_shapes(
        &g,
        &mut lookup,
        &overrides,
        &mut |id, data| id == 8 && data,
    );
    let denied = super::super::params::params_page_with_texture_shapes(
        &g,
        &mut lookup,
        &overrides,
        &mut |_, _| false,
    );
    assert_eq!(&default.0[..3], &[3.0, 0.0, 0.0]);
    assert_eq!(&replaced.0[..3], &[8.0, 1.0, 0.0]);
    assert_eq!(denied.0[2], 1.0);
    assert!(!denied.1.is_empty());
    assert_ne!(default.2, replaced.2);
    assert_eq!(src, fragment_source(MESH_WGSL, Some(&g)).unwrap());
}

#[test]
fn sample_texture_asset_ignores_stale_value_wires_and_open_reroutes() {
    // VolumePosition would be rejected in a Surface graph if the now-valid
    // old number/gradient port accidentally made it reachable.
    let broken = sample_texture_with_object("kind: volume-position", "default");
    let mut disconnected = broken.clone();
    disconnected.edges.retain(|e| e.to_node != 2);
    let source = fragment_source(MESH_WGSL, Some(&disconnected)).unwrap();
    let stale = fragment_source(MESH_WGSL, Some(&broken)).unwrap();
    assert_eq!(executable_wgsl(&source), executable_wgsl(&stale));
    let mut orphan = broken;
    orphan.edges.retain(|e| e.to_node != 4);
    let open = fragment_source(MESH_WGSL, Some(&orphan)).unwrap();
    assert_eq!(executable_wgsl(&source), executable_wgsl(&open));
    let incorrect_resource =
        sample_texture_with_object("kind: texture-object, obj: material-color", "default");
    let error = fragment_source(MESH_WGSL, Some(&incorrect_resource)).unwrap_err();
    assert!(
        matches!(
            error,
            SgError::TypeMismatch {
                want: SgType::TextureAsset2D,
                got: SgType::Texture2DArray,
                ..
            }
        ),
        "{error}"
    );
}

#[test]
fn migrated_texture_property_preserves_legacy_sampler_and_missing_fallback() {
    fn sample_lines(src: &str) -> Vec<&str> {
        src.lines()
            .filter(|line| line.trim_start().starts_with("let sg2_"))
            .collect()
    }
    let upgraded = sample_texture_with_object(
        "kind: texture-asset-parameter, name: Map, legacy_clamp: true",
        "default",
    );
    let mut old = upgraded.clone();
    old.nodes.retain(|n| n.id <= 2);
    old.edges.retain(|e| e.to_node == 1);
    old.nodes.iter_mut().find(|n| n.id == 2).unwrap().kind = SgNodeKind::ParamTexture {
        name: "Map".into(),
        clamp: true,
        mip: SgMipMode::Lod,
    };
    let legacy_src = fragment_source(MESH_WGSL, Some(&old)).unwrap();
    let newer_src = fragment_source(MESH_WGSL, Some(&upgraded)).unwrap();
    validate_wgsl(&legacy_src).unwrap();
    validate_wgsl(&newer_src).unwrap();
    assert!(sample_lines(&legacy_src)
        .iter()
        .all(|l| l.contains("material_sampler_clamp")));
    assert!(sample_lines(&newer_src)
        .iter()
        .all(|l| l.contains("sg_resource_sample_level(sg_resource_parameter(")));
    assert_eq!(
        sample_lines(&legacy_src),
        sample_lines(&newer_src),
        "migration must keep legacy clamp priority and fallback for existing overrides"
    );
}

#[test]
fn legacy_texture_migration_preserves_surface_repo_graphs() {
    for (yaml, expected) in [
        (include_str!("fixtures/p1/tile_blend.gsg"), 6),
        (include_str!("fixtures/p1/example_foliage_surface.gsg"), 1),
    ] {
        let old = ShaderGraph::from_gsg_str(yaml).unwrap();
        let old_src = fragment_source(MESH_WGSL, Some(&old)).unwrap();
        validate_wgsl(&old_src).unwrap();
        let mut next = old.clone();
        assert_eq!(next.migrate_legacy_texture_properties(), expected);
        assert_eq!(next.params, old.params);
        for node in &old.nodes {
            let upgraded = next.nodes.iter().find(|n| n.id == node.id).unwrap();
            assert_eq!(node.pos, upgraded.pos);
            assert_eq!(node.defaults, upgraded.defaults);
        }
        assert!(old.edges.iter().all(|edge| next.edges.contains(edge)));
        let migrated_yaml = next.to_gsg_string().unwrap();
        let mut round_trip = ShaderGraph::from_gsg_str(&migrated_yaml).unwrap();
        assert_eq!(round_trip.migrate_legacy_texture_properties(), 0);
        assert_eq!(round_trip.to_gsg_string().unwrap(), migrated_yaml);
        let upgraded_src = fragment_source(MESH_WGSL, Some(&round_trip)).unwrap();
        validate_wgsl(&upgraded_src).unwrap();
        let lines = |source: &str| {
            let mut lines: Vec<_> = executable_wgsl(source)
                .into_iter()
                .map(str::to_string)
                .collect();
            // The six new semantic dependencies can reorder independent lets;
            // both modules validate and every emitted expression must match.
            lines.sort_unstable();
            lines
        };
        assert_eq!(lines(&old_src), lines(&upgraded_src));
    }
}

#[test]
fn legacy_texture_migration_handles_nested_graphs_and_stale_mip_wires() {
    let source = r#"version: 3
kind: surface
name: Nested texture
params:
  - {name: Map, default: {path: textures/selected.ktx2, tiling: [2, 3], offset: [0.25, 0.125]}}
  - {name: Value, default: 1.0}
nodes:
  - {id: 1, kind: surface-output, pos: [0, 0]}
  - {id: 2, kind: param-texture, pos: [100, 100], name: Map, mip: lod, clamp: true, defaults: {lod: '0.5'}}
  - {id: 3, kind: constant-scalar, pos: [0, 0], value: 1.0}
  - {id: 4, kind: param-texture, pos: [0, 0], name: Value}
edges:
  - {from_node: 2, from_port: 5, to_node: 1, to_port: 0}
  - {from_node: 3, from_port: 0, to_node: 2, to_port: 3}
subgraphs:
  - id: 80
    name: Inner
    nodes:
      - {id: 90, kind: param-texture, name: Map, mip: bias, pos: [50, 70]}
    edges: []
"#;
    let mut g = ShaderGraph::from_gsg_str(source).unwrap();
    let before = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    assert_eq!(g.migrate_legacy_texture_properties(), 2);
    assert!(matches!(g.nodes[3].kind, SgNodeKind::ParamTexture { .. }));
    let root_asset = g
        .nodes
        .iter()
        .find(|n| {
            matches!(
                &n.kind,
                SgNodeKind::TextureAssetParameter {
                    legacy_clamp: Some(true),
                    ..
                }
            )
        })
        .unwrap();
    assert!(root_asset.id > 90);
    let at_texture: Vec<_> = g
        .edges
        .iter()
        .filter(|e| e.to_node == 2 && e.to_port == 3)
        .collect();
    assert_eq!(at_texture.len(), 1);
    assert_eq!(at_texture[0].from_node, root_asset.id);
    let inner_asset = g.subgraphs[0].nodes.last().unwrap();
    assert_ne!(root_asset.id, inner_asset.id);
    assert_eq!(g.subgraphs[0].edges[0].from_node, inner_asset.id);
    assert_eq!(g.subgraphs[0].edges[0].to_node, 90);
    let after = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    assert_eq!(executable_wgsl(&before), executable_wgsl(&after));

    let mut unsupported = ShaderGraph::from_gsg_str(source).unwrap();
    unsupported.kind = SgKind::Glass;
    let before = unsupported.to_gsg_string().unwrap();
    assert_eq!(unsupported.migrate_legacy_texture_properties(), 0);
    assert_eq!(before, unsupported.to_gsg_string().unwrap());
}

#[test]
fn literal_constant_nodes_keep_value_type_and_round_trip_without_blackboard() {
    let source = r#"version: 3
kind: surface
name: Node constants
nodes:
  - {id: 1, kind: surface-output, pos: [0, 0]}
  - {id: 2, kind: literal-constant, pos: [0, 0], value: [0.2, 0.3, 0.4, 0.7]}
  - {id: 3, kind: literal-constant, pos: [0, 0], value: [0.1, 0.2, 0.3]}
  - {id: 4, kind: literal-constant, pos: [0, 0], value: true}
  - {id: 5, kind: branch, pos: [0, 0]}
edges:
  - {from_node: 3, from_port: 0, to_node: 1, to_port: 0}
  - {from_node: 2, from_port: 0, to_node: 5, to_port: 1}
  - {from_node: 2, from_port: 0, to_node: 5, to_port: 2}
  - {from_node: 4, from_port: 0, to_node: 5, to_port: 0}
  - {from_node: 5, from_port: 0, to_node: 1, to_port: 4}
"#;
    let graph = ShaderGraph::from_gsg_str(source).unwrap();
    assert!(graph.consts.is_empty());
    assert_eq!(graph.nodes[1].kind.outputs(), &[SgType::Vec4]);
    assert_eq!(graph.nodes[2].kind.outputs(), &[SgType::Vec3]);
    assert_eq!(graph.nodes[3].kind.outputs(), &[SgType::Bool]);
    let wgsl = fragment_source(MESH_WGSL, Some(&graph)).unwrap();
    validate_wgsl(&wgsl).unwrap();
    assert!(wgsl.contains("vec4f(0.2, 0.3, 0.4, 0.7)"));
    let yaml = graph.to_gsg_string().unwrap();
    assert!(!yaml.contains("consts:"));
    let reloaded = ShaderGraph::from_gsg_str(&yaml).unwrap();
    assert_eq!(reloaded.to_gsg_string().unwrap(), yaml);
}

#[test]
fn unified_sampler_height_uses_typed_input_in_every_mip_mode() {
    for &mip in SgMipMode::ALL {
        let n = SgNodeKind::NormalFromHeight { mip };
        let ports = n.inputs();
        assert_eq!(ports.last().unwrap().name, "texture", "{mip:?}");
        assert_eq!(ports.last().unwrap().ty, SgType::TextureAsset2D);
        assert_eq!(n.texture_asset_input(), Some(ports.len() - 1));
        assert_eq!(ports[3].name, "sampler");
    }
}

#[test]
fn unified_sampler_array_is_typed_and_index_is_not_material_layer() {
    let source = r#"version: 3
kind: surface
name: Array index
nodes:
  - {id: 1, kind: surface-output, pos: [0, 0]}
  - {id: 2, kind: sample-texture-array, mip: lod, pos: [0, 0], defaults: {index: '3.0', lod: '0.5'}}
  - {id: 3, kind: texture-array-asset, path: textures/noise.ktx2, pos: [0, 0]}
edges:
  - {from_node: 3, from_port: 0, to_node: 2, to_port: 0}
  - {from_node: 2, from_port: 0, to_node: 1, to_port: 0}
"#;
    let mut g = ShaderGraph::from_gsg_str(source).unwrap();
    let ports = g.nodes[1].kind.inputs();
    assert_eq!(
        ports.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
        ["texture", "uv", "index", "sampler", "lod"]
    );
    super::super::params::bake_texture_refs(&mut g, &mut |_, _| Some((81, Some(1234))));
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    assert!(src.contains("sg_resource_array_level("));
    assert!(src.contains("81u") && src.contains("1234u"));
    validate_wgsl(&src).unwrap();
}

#[test]
fn unified_sampler_blackboard_pins_full_generation_and_role_without_changing_page_size() {
    let g = sample_texture_with_object("kind: texture-asset-parameter, name: Map", "default");
    let run = |generation: u64| {
        super::super::params::params_page_with_texture_identities(
            &g,
            &mut |_| Some((17, true)),
            &Default::default(),
            &mut |id, data, array| (id == 17 && data && !array).then_some(generation),
        )
    };
    assert!(g.params_use());
    let a = run(0xff00_1122_aa00_0011);
    let b = run(0xaa00_1122_aa00_0011);
    assert_eq!(a.0[0], 17.0);
    assert_eq!(a.0[1], 1.25);
    assert_eq!(a.0[2].to_bits(), 0xaa00_0011);
    assert_eq!(a.0[3].to_bits(), 0xff00_1122);
    assert_ne!(a.2, b.2, "ABA must invalidate draw snapshot");
}

#[test]
fn spom_single_typed_trace_checked_generation_and_shadow_neutrality() {
    let mut g = ShaderGraph::new_surface("SPOM graph");
    g.nodes.extend([
        n(
            2,
            0.,
            0.,
            SgNodeKind::BakedTextureAsset2D {
                layer: 9,
                role: SgTextureObj::MaterialData,
                generation: Some(0x1234_5678_0000_0007),
            },
        ),
        n(3, 0., 0., SgNodeKind::Reroute),
        n(4, 0., 0., SgNodeKind::Spom),
    ]);
    // Keep two distinct outputs alive. Alpha forces evaluation in the shadow host.
    g.edges
        .extend([e(2, 0, 3, 0), e(3, 0, 4, 0), e(4, 4, 1, 1), e(4, 3, 1, 6)]);
    let source = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&source).unwrap();
    assert_eq!(source.matches(" = sg_spom_trace(").count(), 1);
    assert!(source.contains("sg_spom_trace(SgTexture2DRef(9u, 1u, 7u, 305419896u)"));
    assert!(source.contains("let sg4_4 = sg4_hit.visibility;"));
    let shadow = shadow_fragment_source(
        SG_SHADOW_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &Default::default(),
    )
    .unwrap();
    validate_wgsl(&shadow).unwrap();
    assert!(!shadow.contains("sg_spom_trace("));
    assert!(shadow.contains("let sg4_0 = in.uv;"));
    assert!(shadow.contains("let sg4_3 = 1.0;"));
    g.edges.retain(|e| e.to_node != 1);
    let unused = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    assert!(!unused.contains("sg_spom_trace("));
}

#[test]
fn spom_surface_socket_contract_and_missing_or_wrong_height_map() {
    let ports = SgNodeKind::SurfaceOutput.inputs();
    assert_eq!(ports[12].name, "custom_diffuse");
    assert_eq!(
        ports[13..]
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        [
            "relief_depth_offset",
            "relief_coverage",
            "relief_visibility"
        ]
    );
    let mut g = ShaderGraph::new_surface("missing height");
    g.nodes.push(n(2, 0., 0., SgNodeKind::Spom));
    g.edges.push(e(2, 1, 1, 1));
    assert!(matches!(
        fragment_source(MESH_WGSL, Some(&g)),
        Err(SgError::BadFunction { node: 2, .. })
    ));
    g.nodes.push(n(
        3,
        0.,
        0.,
        SgNodeKind::TextureArrayParameter {
            name: "Layers".into(),
        },
    ));
    g.edges.push(e(3, 0, 2, 0));
    assert!(matches!(
        fragment_source(MESH_WGSL, Some(&g)),
        Err(SgError::TypeMismatch { node: 2, .. })
    ));
}

#[test]
fn spom_typed_function_forwards_interpolants_and_surface_only_stage() {
    let pin = |name: &str, ty: &str| SgFnPin {
        name: name.into(),
        ty: ty.into(),
        default: String::new(),
    };
    let path = "shader_graphs/functions/spom_gsf_test.gsf";
    let mut f = ShaderGraph::new_function("spom_gsf_test");
    f.nodes = vec![
        n(
            1,
            0.,
            0.,
            SgNodeKind::FunctionInput {
                name: "tex".into(),
                ty: "Texture2D".into(),
                default: String::new(),
            },
        ),
        n(2, 0., 0., SgNodeKind::Spom),
        n(
            3,
            0.,
            0.,
            SgNodeKind::FunctionOutput {
                outputs: vec![pin("value", "f32")],
            },
        ),
    ];
    f.edges = vec![e(1, 0, 2, 0), e(2, 1, 3, 0)];
    let mut g = ShaderGraph::new_surface("function host");
    g.nodes.extend([
        n(
            10,
            0.,
            0.,
            SgNodeKind::BakedTextureAsset2D {
                layer: 2,
                role: SgTextureObj::MaterialData,
                generation: Some(91),
            },
        ),
        n(
            11,
            0.,
            0.,
            SgNodeKind::FunctionCall {
                name: "spom_gsf_test".into(),
                uid: 12,
                path: path.into(),
                args: vec![pin("tex", "Texture2D")],
                rets: vec![pin("value", "f32")],
            },
        ),
    ]);
    g.edges.extend([e(10, 0, 11, 0), e(11, 0, 1, 6)]);
    let fns = super::functions::fn_map(vec![(path, 12, f)]);
    let source =
        fragment_source_with(MESH_WGSL, &g, &BTreeMap::new(), &fns, &Default::default()).unwrap();
    validate_wgsl(&source).unwrap();
    assert!(source
        .contains("sg_fn_spom_gsf_test(SgTexture2DRef(2u, 1u, 91u, 0u), in.uv, in.world, geom_n)"));
    assert!(source.contains("sg_spom_trace(tex, material_sampler, sg_spom_uv"));
    let shadow = shadow_fragment_source(
        SG_SHADOW_WGSL,
        &g,
        &BTreeMap::new(),
        &fns,
        &Default::default(),
    )
    .unwrap();
    validate_wgsl(&shadow).unwrap();
    assert!(!shadow.contains("sg_spom_trace("));
    g.kind = SgKind::Glass;
    g.nodes[0].kind = SgNodeKind::GlassOutput;
    g.edges[1].to_port = 1;
    assert!(matches!(
        fragment_source_with(GLASS_WGSL, &g, &BTreeMap::new(), &fns, &Default::default()),
        Err(SgError::NodeKindForbidden { node: 2, .. })
    ));
}

#[test]
fn spom_authored_surface_defaults_opt_in_without_an_edge() {
    let mut g = ShaderGraph::new_surface("edited relief defaults");
    g.nodes[0]
        .defaults
        .insert("relief_visibility".into(), "1.00".into());
    let neutral = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    assert!(!neutral.contains("let sg_relief_visibility"));
    g.nodes[0]
        .defaults
        .insert("relief_visibility".into(), "0.375".into());
    let occluded = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    assert!(occluded.contains("let sg_relief_visibility = 0.375;"));
    assert!(occluded.contains("with_relief_visibility(out.sss_profile, surface.relief_visibility)"));
    validate_wgsl(&occluded).unwrap();
    let shadow = shadow_fragment_source(
        SG_SHADOW_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &Default::default(),
    )
    .unwrap();
    assert!(!shadow.contains("let sg_relief_visibility"));
}

#[test]
fn per_shader_screen_space_reflections_roundtrip_and_fill_marker() {
    let mut g = ShaderGraph::new_surface("SSR receiver");
    let original = g.structure_key();
    assert!(g.render_state.screen_space_reflections);
    assert!(!g
        .to_gsg_string()
        .unwrap()
        .contains("screen_space_reflections"));
    g.render_state.screen_space_reflections = false;
    let yaml = g.to_gsg_string().unwrap();
    assert_ne!(original, g.structure_key());
    assert!(
        !ShaderGraph::from_gsg_str(&yaml)
            .unwrap()
            .render_state
            .screen_space_reflections
    );
    let exported = fragment_source_export(MESH_WGSL, &g, &super::super::NoFnSource).unwrap();
    assert!(
        !crate::shader_graph_import::wgsl_to_graph(&exported)
            .unwrap()
            .render_state
            .screen_space_reflections
    );
    for base in [MESH_WGSL, crate::shader_graph::MESH_FORWARD_FILL_WGSL] {
        let source = fragment_source(base, Some(&g)).unwrap();
        validate_wgsl(&source).unwrap();
        assert!(source.contains("1.0, //%SG_SSR_RECEIVER%"));
    }
}
