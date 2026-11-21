use super::*;
use std::collections::{BTreeMap, HashMap};

const MESH_WGSL: &str = include_str!("../../../../shaders/mesh.wgsl");
const COMMON_WGSL: &str = include_str!("../../../../shaders/common.wgsl");

fn n(id: u64, x: f32, y: f32, kind: SgNodeKind) -> SgNode {
    SgNode::new(id, [x, y], kind)
}

fn e(from_node: u64, from_port: u32, to_node: u64, to_port: u32) -> SgEdge {
    SgEdge {
        from_node,
        from_port,
        to_node,
        to_port,
    }
}

/// Регрессия: дизер квантования нормали при записи GBuffer1. Без ±½ LSB
/// дизера ячейки кодирования прорисовываются на гладких поверхностях узким
/// лобом GGX полигональными ступенями («зеркальный блеск с градиентом»).
/// Запись — через общий pack_gbuffer1 (common.wgsl): кодировка и дизер
/// по режиму frame.normals.x. Правка обязана сохранить дизер и на
/// write-пути, и на debug-replace путях ensure.rs.
#[test]
fn gbuffer_normal_write_is_dithered() {
    assert!(
        MESH_WGSL.contains("out.gbuffer1 = pack_gbuffer1(n_view, rough, in.pos.xy);"),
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
    assert!(src.contains("let sg_emissive = sg36_0;"));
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
    assert_eq!(g2.params.len(), 1);
    assert_eq!(g2.params[0].name, "Tint");
    assert_eq!(
        g2.nodes[0]
            .defaults
            .get("custom_lighting")
            .map(String::as_str),
        Some("2.0")
    );
    // Цикл точечных: fold add, единственный аккумулятор.
    assert!(matches!(
        g2.nodes
            .iter()
            .find(|n| matches!(n.kind, SgNodeKind::Loop { .. }))
            .map(|n| &n.kind),
        Some(SgNodeKind::Loop {
            fold: SgFold::Add,
            accs: 1,
            breakable: false
        })
    ));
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
            n(2, 40.0, 160.0, SgNodeKind::SampleTexture { mip: Default::default(), ty: Default::default(), space: Default::default() }),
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    // textureSample попадает в блок, полосы — в roughness, константа —
    // чтение uniform-страницы (SG17a).
    assert!(src.contains("textureSample(material_tex, material_sampler, in.uv,"));
    assert!(src.contains("let sg_rough = sg7_0;"));
    assert!(src.contains("let sg5_0 = (sg13_0 * sg_params.data[32].x);"));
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert_eq!(src.matches("let sg3_0 = ").count(), 1);
    assert!(src.contains("let sg4_0 = (1.0 - sg3_0);"));
    // Константа в странице (SG17a) читается uniform в точке
    // использования, без собственного let.
    assert!(src.contains("let sg3_0 = (sg1_0 * vec3f(sg_params.data[32].x));"));
    assert!(!src.contains("let sg2_0"));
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg3_0 = (sg1_0 * vec3f(sg_params.data[32].x));"));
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let err = fragment_source(MESH_WGSL, Some(&g)).unwrap_err();
    assert_eq!(err, SgError::Cycle { node: 1 });
}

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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg2_0 = sqrt(sg1_0);"));
    assert!(src.contains("let sg6_0 = distance(sg5_0, sg5_1);"));
    assert!(src.contains("let sg10_0 = clamp(sg7_0, sg_params.data[32].x, sg_params.data[33].x);"));
    assert!(src.contains("let sg11_0 = atan2(sg7_0, sg10_0);"));
    assert!(src.contains(
        "let sg12_0 = (sg11_0 - sg_params.data[33].x * floor(sg11_0 / sg_params.data[33].x));"
    ));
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
            e(1, 0, 2, 0),  // rotate.uv = uv
            e(2, 0, 3, 0),  // tiling.uv = rotate
            e(3, 0, 4, 0),
            e(4, 0, 14, 1), // roughness = tiling.x
            e(1, 0, 5, 0),  // polar.uv = uv
            e(5, 0, 6, 0),
            e(6, 1, 14, 2), // metallic = polar.y
            e(1, 0, 7, 0),  // twirl.uv = uv
            e(7, 0, 8, 0),  // spherize.uv = twirl
            e(8, 0, 9, 0),
            e(9, 0, 14, 5), // custom_lighting = spherize.x
            e(1, 0, 10, 0), // flipbook.uv = uv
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg2_0 = refract(sg1_0, sg1_0, 0.5);"));
    assert!(src.contains("let sg3_0 = (sg1_0 != sg1_0);"));
    assert!(src.contains(
        "let sg8_0 = ((sg1_0 * 0.0 != vec3f(0.0)) & (sg1_0 == sg1_0));"
    ));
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg1_0 = (in.pos.xy * frame.viewport.zw);"));
    assert!(src.contains("let sg3_0 = normalize(frame.camera_pos.xyz - in.world);"));
    assert!(src.contains("let sg4_0 = in.tangent.w * normalize(cross(in.normal, in.tangent.xyz));"));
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    // Ключи отсортированы: чёрный → зелёный → синий; последний ключ
    // продублирован в 4-й сегмент (mix(x, x) = x).
    assert!(src.contains(
        "mix(vec4f(0.0, 0.0, 0.0, 1.0), vec4f(0.0, 1.0, 0.0, 1.0)"
    ));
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
            n(1, 0.0, 0.0, SgNodeKind::ParamTexture { name: "tex".into(), clamp: true, mip: Default::default() }),
            n(2, 0.0, 0.0, SgNodeKind::Uv),
            n(3, 0.0, 0.0, SgNodeKind::BakedTexture { layer: 2, clamp: true, mip: Default::default() , sampler: None, ty: Default::default(), space: Default::default() }),
            n(4, 0.0, 0.0, SgNodeKind::BakedTexture { layer: 1, clamp: false, mip: Default::default() , sampler: None, ty: Default::default(), space: Default::default() }),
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("textureSample(material_tex, material_sampler_clamp, sg2_0, 2)"));
    assert!(src.contains("textureSample(material_tex, material_sampler, sg2_0, 1)"));
    // ParamTexture с clamp: сэмплер clamp в обеих ветках select'а массива.
    // UV текстурного параметра идёт через трансформ-строку страницы
    // (Tiling/Offset): (uv * data[16].xy + data[16].zw).
    assert!(src.contains("material_tex, material_sampler_clamp, (sg2_0 * sg_params.data[16].xy + sg_params.data[16].zw),"));
    assert!(src.contains("material_data_tex, material_sampler_clamp, (sg2_0 * sg_params.data[16].xy + sg_params.data[16].zw),"));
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
            n(2, 0.0, 0.0, SgNodeKind::SampleTexture { mip: SgMipMode::default(), ty: Default::default(), space: Default::default() }),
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
                n(10, 0.0, 0.0, SgNodeKind::BakedTexture { layer: 2, clamp: false, mip , sampler: None, ty: Default::default(), space: Default::default() }),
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
            n(2, 0.0, 0.0, SgNodeKind::SampleTexture { mip: SgMipMode::default(), ty: Default::default(), space: Default::default() }),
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
        render_state: SgRenderState::default(),
    };
    let err = fragment_source(MESH_WGSL, Some(&g)).unwrap_err();
    let msg = err.to_string();
    assert!(
        matches!(err, SgError::NodeKindForbidden { node: 1, .. }),
        "ожидался NodeKindForbidden, получено: {msg}"
    );
    assert!(msg.contains("валидные"), "в ошибке нет списка валидных: {msg}");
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
            n(2, 0.0, 0.0, SgNodeKind::SampleTexture { mip: SgMipMode::default(), ty: Default::default(), space: Default::default() }),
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
            n(1, 0.0, 0.0, SgNodeKind::ParamTexture { name: "tex".into(), clamp: false, mip: Default::default() }),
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let err = fragment_source(POST_WGSL, Some(&g)).unwrap_err();
    assert!(
        matches!(err, SgError::NodeKindForbidden { node: 2, .. }),
        "ожидался NodeKindForbidden, получено: {err}"
    );
}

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
            n(1, 0.0, 0.0, SgNodeKind::SampleTexture { mip: SgMipMode::Lod, ty: Default::default(), space: Default::default() }),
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
    let want = "textureSampleLevel(material_tex, material_sampler, in.uv, i32(object.info.w + 0.5), 0.0)";
    assert_eq!(src.matches(want).count(), 12, "LOD-выборка должна быть в обеих vs-функциях (по разу на выходной пин)");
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
    g.nodes.push(n(2, 0.0, 0.0, SgNodeKind::SampleTexture { mip: SgMipMode::Lod, ty: Default::default(), space: Default::default() }));
    g.edges.push(e(1, 0, 2, 1));
    let s = g.to_gsg_string().unwrap();
    assert!(s.contains("kind: sampler-state"), "нет тега sampler-state:\n{s}");
    assert!(s.contains("mip: lod"), "нет mip: lod:\n{s}");
    assert!(!s.contains("mip: standard"), "standard не должен сериализоваться:\n{s}");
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
    let missing = super::bake_textures(
        &mut baked,
        &mut |_| None,
        &mut |_| None,
        &mut |p| if p == "a.exr" { Some(3) } else { None },
    );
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
        render_state: SgRenderState::default(),
        probe: None,
        ..g.clone()
    };
    assert!(matches!(
        fragment_source(GLASS_WGSL, Some(&glass)).unwrap_err(),
        SgError::NodeKindForbidden { node: 1, .. }
    ));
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg2_0 = (sg1_0 != sg1_0);"));
    assert!(src.contains("let sg3_0 = any(sg2_0);"));
    assert!(src.contains("let sg4_0 = select(sg1_0, sg_params.data[32].rgb, sg3_0);"));
    assert!(src.contains("let sg9_0 = (sg7_0 < sg_params.data[33].x);"));
    assert!(src.contains("let sg12_0 = (sg9_0 || sg10_0);"));
    assert!(
        src.contains("let sg15_0 = select(sg_params.data[35].x, sg_params.data[36].x, sg12_0);")
    );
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    assert!(matches!(
        fragment_source(MESH_WGSL, Some(&g)),
        Err(SgError::TypeMismatch { node: 4, port, .. }) if port == "x"
    ));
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg2_0 = sg1_0.zyx;"));
    // Константы в странице (SG17a) — чтения без let в точке
    // использования.
    assert!(src.contains("sg_params.data[32].xy.y"));
    assert!(src.contains(
        "let sg10_0 = vec4f(sg_params.data[33].x, sg_params.data[34].x, \
             sg_params.data[35].x, sg_params.data[36].x);"
    ));
    assert!(src.contains("let sg14_0 = vec2f(sg12_0, sg_params.data[37].x);"));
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(post, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(
            src.contains(
                "let sg3_0 = textureSampleLevel(scene_color, linear_sampler, sg1_0, sg_params.data[32].x).rgb;"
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&surface)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg2_0 = hash12(sg1_0);"));
    assert!(src.contains("let sg5_0 = fresnel_schlick(sg_params.data[32].x, sg3_0);"));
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg2_0 = dpdx(sg1_0);"));
    assert!(src.contains("let sg3_0 = dot(sg2_0, vec3f(0.2126, 0.7152, 0.0722));"));
    assert!(src.contains("let sg6_0 = fwidth(sg8_0);"));
}

/// Две выходных ноды — ошибка конфигурации.
#[test]
fn multiple_outputs_rejected() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "двойной".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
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
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::OutputCount { found: 2 }
    );
}

// ── Vertex-стадия (SG18b) ──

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
    assert!(src.contains("var vs_pos = in.pos;"));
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
            n(1, 0.0, 0.0, SgNodeKind::SampleTexture { mip: Default::default(), ty: Default::default(), space: Default::default() }),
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

/// Golden (R6a): полный WGSL-текст кодогена для минимальных surface-
/// и glass-графов — идентичен эталонам построчно. Поверх
/// сгенерированного текста живут structure_key/хеши вариантов и
/// naga-валидация: любой рефакторинг кодогена обязан сохранить вывод.
/// Сравнение с нормализацией CRLF/LF — шаблоны *.wgsl в репо под
/// eol=lf, рабочая копия может быть CRLF (content не меняется).
#[test]
fn codegen_wgsl_golden() {
    fn norm(s: &str) -> String {
        s.replace(
            "
", "
",
        )
        .replace('\u{0d}', "\n")
    }
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "golden".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(2, 0.0, 0.0, SgNodeKind::Time),
            n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 0, 3, 0), e(2, 0, 3, 1)],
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
        norm(&fragment_source(MESH_WGSL, Some(&g)).unwrap()),
        norm(include_str!("../../tests/golden/surface_min.wgsl"))
    );
    let gg = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Glass,
        name: "golden-glass".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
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
    assert_eq!(
        norm(&fragment_source(GLASS_WGSL, Some(&gg)).unwrap()),
        norm(include_str!("../../tests/golden/glass_min.wgsl"))
    );
    let gc = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Compute,
        name: "golden-compute".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![n(1, 0.0, 0.0, SgNodeKind::ComputeOutput)],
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
        norm(&fragment_source(COMPUTE_WGSL, Some(&gc)).unwrap()),
        norm(include_str!("../../tests/golden/compute_min.wgsl"))
    );
}

/// Golden пресета «Unlit»: полный WGSL-текст кодогена new_unlit —
/// эталон сгенерирован, руками не правится (см. codegen_wgsl_golden).
#[test]
fn codegen_wgsl_golden_unlit() {
    let g = ShaderGraph::new_unlit("unlit");
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    let norm = |s: &str| s.replace('\u{0d}', "\n");
    assert_eq!(
        norm(&src),
        norm(include_str!("../../tests/golden/surface_unlit.wgsl"))
    );
}

/// Golden пресета «Custom Lighting»: полный WGSL-текст кодогена
/// new_custom_lighting — эталон сгенерирован, руками не правится.
#[test]
fn codegen_wgsl_golden_custom_lighting() {
    let g = ShaderGraph::new_custom_lighting("custom lighting");
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    let norm = |s: &str| s.replace('\u{0d}', "\n");
    assert_eq!(
        norm(&src),
        norm(include_str!(
            "../../tests/golden/surface_custom_lighting.wgsl"
        ))
    );
}

/// Разовый bless эталона custom-lighting-пресета: cargo test -p
/// graphon_render zz_bless -- --ignored --nocapture (CWD = корень крейта).
#[test]
#[ignore]
fn zz_bless_custom_lighting_golden() {
    let g = ShaderGraph::new_custom_lighting("custom lighting");
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    std::fs::write("tests/golden/surface_custom_lighting.wgsl", src).unwrap();
}
/// Разовый bless эталона unlit-пресета: cargo test -p graphon_render
/// zz_bless -- --ignored --nocapture (CWD = корень крейта).
#[test]
#[ignore]
fn zz_bless_unlit_golden() {
    let g = ShaderGraph::new_unlit("unlit");
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    std::fs::write("tests/golden/surface_unlit.wgsl", src).unwrap();
}

/// Разовый bless минимальных эталонов (R6a): cargo test -p
/// graphon_render zz_bless_min -- --ignored --nocapture (CWD = корень
/// крейта). Графы те же, что в codegen_wgsl_golden.
#[test]
#[ignore]
fn zz_bless_min_goldens() {
    let surface = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "golden".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(2, 0.0, 0.0, SgNodeKind::Time),
            n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 0, 3, 0), e(2, 0, 3, 1)],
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
    std::fs::write(
        "tests/golden/surface_min.wgsl",
        fragment_source(MESH_WGSL, Some(&surface)).unwrap(),
    )
    .unwrap();
    let glass = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Glass,
        name: "golden-glass".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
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
    std::fs::write(
        "tests/golden/glass_min.wgsl",
        fragment_source(GLASS_WGSL, Some(&glass)).unwrap(),
    )
    .unwrap();
    let compute = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Compute,
        name: "golden-compute".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![n(1, 0.0, 0.0, SgNodeKind::ComputeOutput)],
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
    std::fs::write(
        "tests/golden/compute_min.wgsl",
        fragment_source(COMPUTE_WGSL, Some(&compute)).unwrap(),
    )
    .unwrap();
}

/// SG15a: пустой compute-граф валиден на шаблоне compute_graph.wgsl,
/// дефолт — vec4f(1.0); textureStore читает sg_color после блока.
#[test]
fn compute_graph_codegen_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Compute,
        name: "compute".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![n(1, 0.0, 0.0, SgNodeKind::ComputeOutput)],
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
    let src = fragment_source(COMPUTE_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg_color = vec4f(1.0);"));
    assert!(src.contains("textureStore(chain_out, vec2i(gid.xy), sg_color);"));
}

/// SG15a: фрагментные ноды в compute-графе — NodeKindForbidden
/// (не невнятная ошибка naga про отсутствующий in.uv).
#[test]
fn fragment_node_in_compute_is_forbidden() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Compute,
        name: "перепутал".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::SampleTexture { mip: Default::default(), ty: Default::default(), space: Default::default() }),
            n(2, 0.0, 0.0, SgNodeKind::ComputeOutput),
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
    assert_eq!(
        fragment_source(COMPUTE_WGSL, Some(&g)).unwrap_err(),
        SgError::NodeKindForbidden {
            node: 1,
            reason: "нода недоступна в compute-графе".into(),
        }
    );
}

/// SG15b: compute-ноды эмитят textureLoad по фиксированным биндингам;
/// полный модуль валиден (naga). Одна общая нода PixelCoord кормит все
/// загрузки — pix-входы совпадают байт-в-байт.
#[test]
fn compute_nodes_codegen_and_validate() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Compute,
        name: "compute-ноды".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::PixelCoord),
            n(2, 0.0, 0.0, SgNodeKind::DepthLoad),
            n(3, 0.0, 0.0, SgNodeKind::Gbuffer1Load),
            n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
            n(5, 0.0, 0.0, SgNodeKind::PyramidLoad),
            n(6, 0.0, 0.0, SgNodeKind::TextureLevels),
            n(7, 0.0, 0.0, SgNodeKind::ChainLoad),
            n(8, 0.0, 0.0, SgNodeKind::SplitVec3),
            n(9, 0.0, 0.0, SgNodeKind::SplitVec4),
            n(10, 0.0, 0.0, SgNodeKind::CombineVec4),
            n(12, 0.0, 0.0, SgNodeKind::Multiply),
            n(13, 0.0, 0.0, SgNodeKind::Multiply),
            n(11, 0.0, 0.0, SgNodeKind::ComputeOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(1, 0, 3, 0),
            e(1, 0, 5, 0),
            e(4, 0, 5, 1), // level
            e(1, 0, 7, 0),
            e(3, 0, 8, 0),
            e(8, 0, 10, 0), // normal.x
            e(8, 1, 10, 1), // normal.y
            e(2, 0, 12, 0), // depth × пирамида × уровни — все в достижимые
            e(5, 0, 12, 1),
            e(12, 0, 13, 0),
            e(6, 0, 13, 1),
            e(13, 0, 10, 2),
            e(9, 3, 10, 3), // chain.w
            e(7, 0, 9, 0),
            e(10, 0, 11, 0),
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(COMPUTE_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg1_0 = vec2f(gid.xy);"));
    assert!(src.contains("let sg2_0 = textureLoad(g_depth, vec2i(sg1_0), 0);"));
    assert!(src.contains("let sg3_0 = textureLoad(g_normal_rough, vec2i(sg1_0), 0).xyz;"));
    assert!(src.contains("let sg3_1 = textureLoad(g_normal_rough, vec2i(sg1_0), 0).w;"));
    assert!(src.contains(
            "let sg5_0 = textureLoad(g_depth_pyramid, vec2i(sg1_0), u32(max(sg_params.data[32].x, 0.0))).x;"
        ));
    assert!(src.contains("let sg6_0 = f32(textureNumLevels(g_depth_pyramid));"));
    assert!(src.contains("let sg7_0 = textureLoad(chain_in, vec2i(sg1_0), 0);"));
    // ScreenSize в compute читает глубину, а не scene_color (SG15b).
    let mut g2 = g.clone();
    g2.nodes
        .push(n(14, 0.0, 0.0, SgNodeKind::TextureDimensions));
    g2.nodes.push(n(15, 0.0, 0.0, SgNodeKind::Multiply));
    g2.nodes.push(n(16, 0.0, 0.0, SgNodeKind::SplitVec2));
    g2.edges.push(e(14, 0, 15, 0));
    g2.edges.push(e(2, 0, 15, 1));
    g2.edges.push(e(15, 0, 16, 0));
    g2.edges.push(e(16, 0, 10, 0));
    g2.edges.remove(e_idx(&g2, 8, 0, 10, 0));
    let src2 = fragment_source(COMPUTE_WGSL, Some(&g2)).unwrap();
    validate_wgsl(&src2).unwrap();
    assert!(
        src2.contains("let sg14_0 = vec2f(textureDimensions(g_depth));"),
        "ScreenSize в compute должен читать g_depth"
    );
}

/// Индекс ребра в тестовом графе (для правки набора рёбер на месте).
fn e_idx(g: &ShaderGraph, from_node: u64, from_port: u32, to_node: u64, to_port: u32) -> usize {
    g.edges
        .iter()
        .position(|ed| {
            ed.from_node == from_node
                && ed.from_port == from_port
                && ed.to_node == to_node
                && ed.to_port == to_port
        })
        .unwrap()
}

/// SG15a: выход compute-графа во фрагментном классе не находится —
/// та же конфигурационная ошибка, что Surface-выход в post.
#[test]
fn compute_output_in_surface_is_output_count_error() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "перепутал".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![n(1, 0.0, 0.0, SgNodeKind::ComputeOutput)],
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
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::OutputCount { found: 0 }
    );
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

/// Стекло (SG3): пустой glass-граф валиден на шаблоне glass.wgsl,
/// дефолт — чистая смесь (sg_glass_color = mix(...) без tint).
#[test]
fn glass_graph_codegen_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Glass,
        name: "стекло".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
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
    let src = fragment_source(GLASS_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg_glass_color = sg1_0;"));
    // UV доступен и стеклу (этап SG3 добавил uv в VsIn).
    let mut g2 = g.clone();
    g2.nodes.push(n(3, 0.0, 0.0, SgNodeKind::SampleTexture { mip: Default::default(), ty: Default::default(), space: Default::default() }));
    g2.edges = vec![e(3, 0, 2, 0)];
    validate_wgsl(&fragment_source(GLASS_WGSL, Some(&g2)).unwrap()).unwrap();
}
/// Собиратель glass-графа для SG50/SG52-тестов: выход + список нод/рёбер,
/// настройка пробы (None — дефолты шаблона).
fn glass_graph_for(
    nodes: Vec<SgNode>,
    edges: Vec<SgEdge>,
    probe: Option<crate::shader_graph::SgProbe>,
) -> ShaderGraph {
    ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Glass,
        name: "стекло".into(),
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
        render_state: SgRenderState::default(),
        probe,
    }
}

/// SG52: альфа-пин GlassOutput — второй финал sg_glass_alpha, подключённое
/// ребро задаёт возврат fs_glass; неподключённая альфа — дефолт 1.0
/// (прежнее поведение бит-в-бит).
#[test]
fn glass_alpha_pin_emits_final() {
    let g = glass_graph_for(
        vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(2, 0.0, 0.0, SgNodeKind::Time),
            n(3, 0.0, 0.0, SgNodeKind::GlassOutput),
        ],
        vec![e(1, 0, 3, 0), e(2, 0, 3, 1)],
        None,
    );
    let src = fragment_source(GLASS_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg_glass_color = sg1_0;"));
    assert!(src.contains("let sg_glass_alpha = sg2_0;"));
    assert!(src.contains("return vec4f(sg_glass_color, sg_glass_alpha);"));
    let g2 = glass_graph_for(
        vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(3, 0.0, 0.0, SgNodeKind::GlassOutput),
        ],
        vec![e(1, 0, 3, 0)],
        None,
    );
    let src2 = fragment_source(GLASS_WGSL, Some(&g2)).unwrap();
    validate_wgsl(&src2).unwrap();
    assert!(src2.contains("let sg_glass_alpha = 1.0;"));
}

/// SG52: vertex-стадия стекла — смещения vs_pos/vs_nrm в vs_glass
/// (naga-валидация); пин tangent подключён — ошибка (атрибута у стекла нет).
#[test]
fn glass_vertex_stage_emits_offsets() {
    let g = glass_graph_for(
        vec![
            n(1, 0.0, 0.0, SgNodeKind::VertexPosition),
            n(2, 0.0, 0.0, SgNodeKind::VertexNormal),
            n(4, 0.0, 0.0, SgNodeKind::VertexOutput),
            n(5, 0.0, 0.0, SgNodeKind::GlassOutput),
        ],
        vec![e(1, 0, 4, 0), e(2, 0, 4, 1)],
        None,
    );
    let src = fragment_source(GLASS_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg1_0 = vs_pos;"));
    assert!(src.contains("vs_pos = vs_pos + sg1_0;"));
    assert!(src.contains("vs_nrm = vs_nrm + sg2_0;"));
    // Маркеры вырезаны и в vs_glass тоже.
    assert!(!src.contains("%SG_VS_BEGIN%"));
    let g2 = glass_graph_for(
        vec![
            n(1, 0.0, 0.0, SgNodeKind::VertexPosition),
            n(2, 0.0, 0.0, SgNodeKind::VertexTangent),
            n(4, 0.0, 0.0, SgNodeKind::VertexOutput),
            n(5, 0.0, 0.0, SgNodeKind::GlassOutput),
        ],
        vec![e(1, 0, 4, 0), e(2, 0, 4, 2)],
        None,
    );
    assert!(fragment_source(GLASS_WGSL, Some(&g2)).is_err());
}

/// SG50: настройки пробы подменяют константы SG_PROBE_* шаблона;
/// None — дефолтные значения (16/0.12/30.72).
#[test]
fn glass_probe_consts_from_settings() {
    let g = glass_graph_for(
        vec![n(3, 0.0, 0.0, SgNodeKind::GlassOutput)],
        vec![],
        Some(crate::shader_graph::SgProbe {
            steps: 9,
            step0: 0.3,
            max_t: 120.0,
        }),
    );
    let src = fragment_source(GLASS_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("const SG_PROBE_STEPS: u32 = 9u;"));
    assert!(src.contains("const SG_PROBE_STEP0: f32 = 0.3;"));
    assert!(src.contains("const SG_PROBE_MAX_T: f32 = 120;"));
    let g2 = glass_graph_for(vec![n(3, 0.0, 0.0, SgNodeKind::GlassOutput)], vec![], None);
    let src2 = fragment_source(GLASS_WGSL, Some(&g2)).unwrap();
    validate_wgsl(&src2).unwrap();
    assert!(src2.contains("const SG_PROBE_STEPS: u32 = 16u;"));
    assert!(src2.contains("const SG_PROBE_STEP0: f32 = 0.12;"));
    assert!(src2.contains("const SG_PROBE_MAX_T: f32 = 30.72;"));
}

/// SG52: ScreenProbe — uv-let до color-let (марш один на ноду); в
/// surface-графе нода запрещена (glass_only).
#[test]
fn screen_probe_node_emits_and_gated() {
    let g = glass_graph_for(
        vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::ScreenProbe {
                    mode: crate::shader_graph::SgProbeMode::Refract,
                },
            ),
            n(2, 0.0, 0.0, SgNodeKind::GlassOutput),
        ],
        vec![e(1, 0, 2, 0)],
        None,
    );
    let src = fragment_source(GLASS_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg1_1 = screen_probe(p_view, normalize((frame.view * vec4f(dielectric_refract(unit_rd, geom_n, 1.0 / ior), 0.0)).xyz));"));
    assert!(src.contains("let sg1_0 = select(textureSampleLevel(scene_color, linear_sampler, sg1_1, 0.0).rgb, miss_radiance(dielectric_refract(unit_rd, geom_n, 1.0 / ior)), sg1_1.x < 0.0);"));
    let g2 = glass_graph_for(
        vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::ScreenProbe {
                    mode: crate::shader_graph::SgProbeMode::Reflect,
                },
            ),
            n(2, 0.0, 0.0, SgNodeKind::GlassOutput),
        ],
        vec![e(1, 0, 2, 0)],
        None,
    );
    let src2 = fragment_source(GLASS_WGSL, Some(&g2)).unwrap();
    validate_wgsl(&src2).unwrap();
    assert!(src2.contains("reflect(unit_rd, geom_n)"));
    let mut g3 = glass_graph_for(
        vec![
            n(
                1,
                0.0,
                0.0,
                SgNodeKind::ScreenProbe {
                    mode: crate::shader_graph::SgProbeMode::Refract,
                },
            ),
            n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        vec![e(1, 0, 2, 0)],
        None,
    );
    g3.kind = SgKind::Surface;
    assert!(matches!(
        fragment_source(MESH_WGSL, Some(&g3)).unwrap_err(),
        SgError::NodeKindForbidden { .. }
    ));
}

/// SG52: водный пример assets/shader_graphs/water.gsg — читается, кодоген
/// на glass-шаблоне валиден naga; пробы преломления/отражения со волновой
/// нормалью, Френель-смешение и волнистая вершина дошли до кода.
#[test]
fn water_gsg_asset_codegen_validates() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/shader_graphs/water.gsg"
    ))
    .expect("ассет на месте");
    let g = ShaderGraph::from_gsg_str(&text).unwrap();
    assert_eq!(g.kind, SgKind::Glass);
    assert_eq!(g.render_state.blend, SgBlend::Alpha);
    let src = fragment_source(GLASS_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    // Две экранные пробы со волновой нормалью (refract с ior 1.33, reflect)
    // и фолбэк промаха; Френель Шлика смешивает преломление (затонированное
    // WATER_DEEP) с отражением; альфа из константы графа.
    assert!(src.contains("let sg66_1 = screen_probe"));
    assert!(src.contains("let sg67_1 = screen_probe"));
    assert!(src.contains("dielectric_refract(unit_rd, sg60_0, 1.0 / sg_params.data[46].x)"));
    assert!(src.contains("reflect(unit_rd, sg60_0)"));
    assert!(src.contains("miss_radiance(dielectric_refract"));
    assert!(src.contains("let sg70_0 = mix(sg69_0, sg67_0, sg64_0);"));
    assert!(src.contains("let sg_glass_color = sg70_0;"));
    assert!(src.contains("let sg_glass_alpha = sg_params.data[47].x;"));
    // Проба не настроена — дефолтные константы шаблона.
    assert!(src.contains("const SG_PROBE_STEPS: u32 = 16u;"));
    // Граф со своими пробами не читает прелюдию (refr/refl/Шлик) — спан
    // вырезан целиком, а не отдан на откуп DCE драйвера; скоуп ноды
    // «Проба экрана» (unit_rd/p_view) на месте, маркеров в выводе нет.
    assert!(!src.contains("refr_color"));
    assert!(!src.contains("refl_color"));
    assert!(!src.contains("let f = schlick_reflectance"));
    assert!(!src.contains("//%SG_FIXED_PROBE_BEGIN%"));
    assert!(src.contains("let sg66_1 = screen_probe(p_view,"));
    assert!(src.contains("let p_view = (frame.view * vec4f(in.world, 1.0)).xyz;"));
    // Волнистая вершина: смещение позиции/нормали прибавляются к vs_*.
    assert!(src.contains("vs_pos = vs_pos + sg30_0;"));
    assert!(src.contains("vs_nrm = vs_nrm + sg31_0;"));
}

/// Гейт элизии прелюдии стекла: спан вырезается, только если блок графа
/// не читает её скоуп. Слово-границы: «f» ≠ «vec4f»/«f32»/«f0», «refr» ≠
/// «refr_uv» — ложные срабатывания режали бы прелюдию на любом графе.
/// Обращение к скоупу сегодня возможно только из кастомных фрагментов
/// (function-only) и импортов — ветка сохранения страхует их.
#[test]
fn fixed_probe_prelude_elision_gate() {
    use super::codegen::{contains_ident, elide_fixed_probe_prelude};
    let tpl = "head\n    //%SG_FIXED_PROBE_BEGIN%\n    let refr = 1.0;\n    let f = 2.0;\n    //%SG_FIXED_PROBE_END%\n    tail\n";
    // Блок без обращений (vec4f/f32 не считаются) — спан вырезан целиком.
    let out = elide_fixed_probe_prelude(tpl.to_string(), "let a = vec4f(1.0) + f32(2);");
    assert_eq!(out, "head\n    tail\n");
    // Блок читает f — спан сохранён, маркеров нет.
    let out = elide_fixed_probe_prelude(tpl.to_string(), "let a = mix(refr_color, refl_color, f);");
    assert_eq!(
        out,
        "head\n    let refr = 1.0;\n    let f = 2.0;\n    tail\n"
    );
    // Маркеров нет в шаблоне — текст проходит как есть.
    assert_eq!(elide_fixed_probe_prelude("plain".into(), ""), "plain");
    // Границы идентификаторов.
    assert!(contains_ident("vec3f(x)", "f") == false);
    assert!(contains_ident("let f0 = 1.0;", "f") == false);
    assert!(contains_ident("mix(f, b, t)", "f"));
    assert!(contains_ident("refr_uv.x", "refr") == false);
    assert!(contains_ident("(refr)", "refr"));
}


/// Surface-выход в glass-графе — не найден: ошибка конфигурации.
#[test]
fn wrong_output_kind_is_error() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Glass,
        name: "перепутал".into(),
        params: Vec::new(),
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    assert_eq!(
        fragment_source(GLASS_WGSL, Some(&g)).unwrap_err(),
        SgError::OutputCount { found: 0 }
    );
}

/// Пост-граф (SG4): пустой — identity-копия входа; с цепочкой узлов —
/// валидный модуль поверх шаблона post_graph.wgsl.
#[test]
fn post_graph_codegen_validates() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Post,
        name: "пост".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![n(1, 0.0, 0.0, SgNodeKind::PostOutput)],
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
    let src = fragment_source(POST_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains(
        "let sg_color = textureSampleLevel(scene_color, linear_sampler, in.uv, 0.0).rgb;"
    ));
    // Пульс яркости: color × (|sin(t)| × 0.3 + 0.7).
    let g2 = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Post,
        name: "пульс".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::SceneColor),
            n(2, 0.0, 0.0, SgNodeKind::Time),
            n(3, 0.0, 0.0, SgNodeKind::Sin),
            n(4, 0.0, 0.0, SgNodeKind::Abs),
            n(5, 0.0, 0.0, SgNodeKind::Multiply),
            n(6, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.3 }),
            n(7, 0.0, 0.0, SgNodeKind::Add),
            n(8, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.7 }),
            n(9, 0.0, 0.0, SgNodeKind::Multiply),
            n(10, 0.0, 0.0, SgNodeKind::PostOutput),
        ],
        edges: vec![
            e(1, 0, 9, 0),
            e(2, 0, 3, 0),
            e(3, 0, 4, 0),
            e(4, 0, 5, 0),
            e(6, 0, 5, 1),
            e(5, 0, 7, 0),
            e(8, 0, 7, 1),
            e(7, 0, 9, 1),
            e(9, 0, 10, 0),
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    validate_wgsl(&fragment_source(POST_WGSL, Some(&g2)).unwrap()).unwrap();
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
        SgNodeKind::BakedTexture { layer: 3, clamp: false, ..}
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
        render_state: SgRenderState::default(),
    };
    let missing = bake_textures(&mut g, &mut |p| {
        (p == "assets/textures/grid.png").then_some(7)
    }, &mut |_| None, &mut |_| None);
    assert!(missing.is_empty());
    // Путь запёкся, пустой — нет.
    assert!(matches!(
        g.nodes[2].kind,
        SgNodeKind::TriplanarBaked { layer: 7, .. }
    ));
    assert!(matches!(g.nodes[0].kind, SgNodeKind::TriplanarTexture { .. }));

    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    // Хелпер живёт в common.wgsl (includ'ится в шаблон).
    assert!(src.contains("sg_triplanar(material_tex"), "{src}");
    // Пустой путь — альбедо материала; запечённый — константа слоя.
    assert!(
        src.contains("i32(object.info.w + 0.5)"),
        "{src}"
    );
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
        assert_eq!(kind.inputs().len(), ports, "{mip:?}: портов");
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
    assert!(s.contains("kind: triplanar-texture"), "нет тега трипланара:\n{s}");
    assert!(s.contains("mip: lod"), "нет mip: lod:\n{s}");
    assert!(!s.contains("mip: standard"), "standard не должен сериализоваться:\n{s}");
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
            n(10, 0.0, 0.0, SgNodeKind::BakedTexture {
                layer: 2,
                clamp: false,
                mip: SgMipMode::default(),
                sampler: None,
                ty: Default::default(),
                space: Default::default(),
            }),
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
            "let sg10_0 = normalize(textureSample(material_data_tex, material_sampler, sg9_0, 5).rgb * 2.0 - vec3f(1.0));",
        ),
        (
            SgNormalSpace::World,
            "let sg10_0 = sg_nrm_to_world(normalize(textureSample(material_data_tex, material_sampler, sg9_0, 5).rgb * 2.0 - vec3f(1.0)), geom_n, in.tangent);",
        ),
        (
            SgNormalSpace::View,
            "let sg10_0 = (frame.view * vec4f(sg_nrm_to_world(normalize(textureSample(material_data_tex, material_sampler, sg9_0, 5).rgb * 2.0 - vec3f(1.0)), geom_n, in.tangent), 0.0)).xyz;",
        ),
        (
            SgNormalSpace::Object,
            "let sg10_0 = normalize((object.normal_mat * vec4f(normalize(textureSample(material_data_tex, material_sampler, sg9_0, 5).rgb * 2.0 - vec3f(1.0)), 0.0)).xyz);",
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
            n(1, 0.0, 0.0, SgNodeKind::SampleTexture {
                mip: SgMipMode::default(),
                ty: SgTexType::Normal,
                space: SgNormalSpace::Tangent,
            }),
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
        render_state: SgRenderState::default(),
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains(
        "textureSample(material_data_tex, material_sampler, in.uv, i32(object.params3.x + 0.5))"
    ));
    // Серийный след: non-default пишется, default — нет.
    let mut gy = ShaderGraph::new_surface("тип yaml");
    gy.nodes.push(n(1, 0.0, 0.0, SgNodeKind::SampleTexture {
        mip: SgMipMode::default(),
        ty: SgTexType::Normal,
        space: SgNormalSpace::World,
    }));
    let s = gy.to_gsg_string().unwrap();
    assert!(s.contains("ty: normal"), "нет ty: normal:\n{s}");
    assert!(s.contains("space: world"), "нет space: world:\n{s}");
    assert!(!s.contains("ty: default"), "default не должен сериализоваться:\n{s}");
    assert!(!s.contains("space: tangent"), "tangent не должен сериализоваться:\n{s}");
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
            n(1, 0.0, 0.0, SgNodeKind::ConstantTexture {
                path: "assets/textures/n.png".into(),
                clamp: false,
                mip: SgMipMode::default(),
                sampler: None,
                ty: SgTexType::Normal,
                space: SgNormalSpace::Tangent,
            }),
            n(2, 0.0, 0.0, SgNodeKind::ConstantTexture {
                path: "assets/textures/c.png".into(),
                clamp: false,
                mip: SgMipMode::default(),
                sampler: None,
                ty: SgTexType::default(),
                space: SgNormalSpace::Tangent,
            }),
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
        SgNodeKind::BakedTexture { layer: 9, ty: SgTexType::Normal, .. }
    ));
    assert!(matches!(
        g.nodes[1].kind,
        SgNodeKind::BakedTexture { layer: 3, ty: SgTexType::Default, .. }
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
        SgNodeKind::BakedTexture { layer: crate::textures::MISSING_TEXTURE_LAYER, .. }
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
            n(1, 0.0, 0.0, SgNodeKind::SampleTexture {
                mip: SgMipMode::Lod,
                ty: SgTexType::Normal,
                space: SgNormalSpace::Tangent,
            }),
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
            n(1, 0.0, 0.0, SgNodeKind::SampleNormal { mip: Default::default() }),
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains(
        "textureSample(material_data_tex, material_sampler, in.uv, i32(object.params3.x + 0.5)).rgb * 2.0 - vec3f(1.0)"
    ));
    assert!(!src.contains("0.4545"), "sRGB-поправка карты нормалей удалена");
    assert!(src.contains("let sg_normal = sg1_0;"));
    assert!(src.contains("select(geom_n, sg_n_world"));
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
    assert!(src.contains("i32(sg_params.data[1].x + 0.5)"));
    assert!(src.contains("textureSample(material_data_tex,"));
    assert!(src.contains("sg_params.data[1].y > 0.5"));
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
    d.nodes
        .push(n(3, 0.0, 0.0, SgNodeKind::BakedTexture { layer: 3, clamp: false, mip: Default::default() , sampler: None, ty: Default::default(), space: Default::default() }));
    let mut e5 = d.clone();
    e5.nodes.pop();
    e5.nodes
        .push(n(3, 0.0, 0.0, SgNodeKind::BakedTexture { layer: 5, clamp: false, mip: Default::default() , sampler: None, ty: Default::default(), space: Default::default() }));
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
    assert!(src.contains("let sg3_0 = (sg1_0 * vec3f(sg_params.data[32].x));"));
    assert!(src.contains("pow(sg3_0, vec3f(sg_params.data[33].x))"));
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    assert_eq!(g.buffered_consts().len(), MAX_SG_CONSTS);
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    // n1 в странице (базовый слот SG_CONST_BASE), n17 — последняя, за
    // лимитом → литерал; data[48] — за границей страницы (было бы без фолбэка).
    assert!(src.contains("sg_params.data[32].x"));
    assert!(src.contains("17"));
    assert!(!src.contains("sg_params.data[48]"));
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    assert!(g.params_use(), "константы требуют декларации sg_params");
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("var<uniform> sg_params"));
    assert!(src.contains("sg_params.data[32].rgb"));
    let exported = fragment_source_export(MESH_WGSL, &g, &NoFnSource).unwrap();
    validate_wgsl(&exported).unwrap();
    assert!(
        exported.contains("vec3f(0.2, 0.4, 0.6)"),
        "экспорт инлайнит литерал: {exported}"
    );
    assert!(!exported.contains("sg_params.data[32]"));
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
    assert!(src.contains("material_tex, sg_smp_point_clamp, (sg2_0 * sg_params.data[16].xy + sg_params.data[16].zw),"));
    assert!(src.contains("material_data_tex, sg_smp_point_clamp, (sg2_0 * sg_params.data[16].xy + sg_params.data[16].zw),"));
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
    assert!(src.contains("material_tex, sg_smp_trilinear_mirror,"));
    assert!(!src.contains("sg_smp_point_clamp,"), "хинт не применился");

    // Без хинта: clamp-флаг ноды по-прежнему material_sampler_clamp.
    let legacy = sg28_param_graph(None, true);
    let src = fragment_source(MESH_WGSL, Some(&legacy)).unwrap();
    assert!(src.contains("material_tex, material_sampler_clamp,"));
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
    if let SgNodeKind::ConstantTexture { clamp, ..} = &mut legacy.nodes[2].kind {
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
            SgCustomParam { name: "a".into(), kind: SgCustomKind::F32 },
            SgCustomParam { name: "b".into(), kind: SgCustomKind::I32 },
            SgCustomParam { name: "c".into(), kind: SgCustomKind::U32 },
        ],
        surface: Vec::new(),
        material: Vec::new(),
    };
    let mut g3 = ShaderGraph::new_surface("42e");
    g3.nodes.push(n(
        2,
        0.0,
        0.0,
        SgNodeKind::ParamGlobal { name: "b".into() },
    ));
    g3.nodes.push(n(
        3,
        0.0,
        0.0,
        SgNodeKind::ParamGlobal { name: "c".into() },
    ));
    g3.edges.push(e(2, 0, 1, 1));
    g3.edges.push(e(3, 0, 1, 0));
    let src = fragment_source_with(MESH_WGSL, &g3, &BTreeMap::new(), &NoFnSource, &custom3)
        .unwrap();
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let post_tpl = include_str!("../../../../shaders/post_graph.wgsl");
    let src =
        fragment_source_with(post_tpl, &gp, &BTreeMap::new(), &NoFnSource, &custom).unwrap();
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
        src.contains("let sg2_0 = sg_params.data[32].x;"),
        "Int: ≠0 → true-ветка"
    );
    assert!(
        !src.contains("sg_params.data[33]"),
        "мёртвая false-ветка Int не эмитится"
    );
    assert!(
        src.contains("let sg3_0 = sg_params.data[35].x;"),
        "Bool: false → false-ветка"
    );
    assert!(
        !src.contains("sg_params.data[34]"),
        "мёртвая true-ветка Bool не эмитится"
    );
    // Инверсии.
    let src2 = fragment_source(MESH_WGSL, Some(&mk(0, true))).unwrap();
    assert!(src2.contains("let sg2_0 = sg_params.data[33].x;"));
    assert!(src2.contains("let sg3_0 = sg_params.data[34].x;"));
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

/// SG10b: TBN-нода — cotangent-фрейм в теле графа (surface-шаблон).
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("dpdx(in.world) * dpdy(in.uv).y"));
    assert!(src.contains("let sg_normal = sg1_0;"));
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg_shading_model = sg_params.data[32].x;"));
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
                SgNodeKind::Loop {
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("var sg2_acc = sg_params.data[32].rgb;"));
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
                SgNodeKind::Loop {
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("var sg2_acc = sg_params.data[33].x;"));
    assert!(src
        .contains("for (var sg2_i = 0u; sg2_i < u32(max(sg_params.data[32].x, 0.0)); sg2_i++) {"));
    assert!(src.contains("sg2_acc = min(sg2_acc, sg_params.data[34].x);"));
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
                SgNodeKind::Loop {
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
                SgNodeKind::Loop {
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
                SgNodeKind::Loop {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::Loop {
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
        render_state: SgRenderState::default(),
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("for (var sg2_i = 0u;"));
    // Внутренний for — внутри блока внешнего (отступ глубже).
    assert!(src.contains("        for (var sg3_i = 0u;"));
    let outer_for = src.find("for (var sg2_i").unwrap();
    let inner_for = src.find("for (var sg3_i").unwrap();
    assert!(outer_for < inner_for, "внутренний for внутри внешнего:\n{src}");
    // Свёртка внешнего цикла читает out внутреннего — после его блока.
    let fold = "        sg2_acc = (sg2_acc + sg3_0);";
    let fold_pos = src.find(fold).unwrap();
    assert!(inner_for < fold_pos, "свёртка после внутреннего блока:\n{src}");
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
                SgNodeKind::Loop {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::Loop {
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
                SgNodeKind::Loop {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::Loop {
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
        render_state: SgRenderState::default(),
    };
    assert_eq!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::LoopOutLeak { node: 5, loop_node: 2 }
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
                SgNodeKind::Loop {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::Loop {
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
        render_state: SgRenderState::default(),
    };
    assert_eq!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::LoopBodyLeak { node: 5, loop_node: 3 }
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
                SgNodeKind::Loop {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::Loop {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                4,
                0.0,
                0.0,
                SgNodeKind::Loop {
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
        render_state: SgRenderState::default(),
    };
    assert_eq!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::LoopBodyLeak { node: 5, loop_node: 3 }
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
                SgNodeKind::Loop {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::Loop {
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
                SgNodeKind::Loop {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::Loop {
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
        render_state: SgRenderState::default(),
    };
    assert_eq!(
        fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
        SgError::LoopBodyLeak { node: 5, loop_node: 3 }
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
                SgNodeKind::Loop {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::Loop {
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
                SgNodeKind::Loop {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::Loop {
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
                SgNodeKind::Loop {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: true,
                },
            ),
            n(
                3,
                0.0,
                0.0,
                SgNodeKind::Loop {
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
                SgNodeKind::Loop {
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
                SgNodeKind::Loop {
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
                SgNodeKind::Loop {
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
                SgNodeKind::Loop {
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
        render_state: SgRenderState::default(),
    };
    let src = fragment_source(post, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    // Константы по возрастанию id: 8.0 — строка 16, чёрный — строка 17.
    assert!(src.contains("var sg2_acc = sg_params.data[33].rgb;"));
    assert!(src
        .contains("for (var sg2_i = 0u; sg2_i < u32(max(sg_params.data[32].x, 0.0)); sg2_i++) {"));
    // Тело — внутри for-блока (let SceneColor ниже строки for).
    let for_pos = src.find("for (var sg2_i").unwrap();
    let body = "let sg4_0 = textureSampleLevel(scene_color, linear_sampler, in.uv, 0.0).rgb;";
    let body_pos = src.find(body).unwrap();
    assert!(for_pos < body_pos, "тело обязано эмититься внутри for-блока:\n{src}");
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
                SgNodeKind::Loop {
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
        render_state: SgRenderState::default(),
    };
    let src = fragment_source(COMPUTE_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    // Константы по возрастанию id: 8.0 — 16, init_0 — 17, init_1 — 18, 4.0 — 19.
    assert!(src.contains("var sg2_acc0 = sg_params.data[33].x;"));
    assert!(src.contains("var sg2_acc1 = sg_params.data[34].x;"));
    assert!(src
        .contains("for (var sg2_i = 0u; sg2_i < u32(max(sg_params.data[32].x, 0.0)); sg2_i++) {"));
    // prev-let — только канала 1 (канал 0 prev не читает).
    assert!(src.contains("let sg2_prev1 = sg2_acc1;"));
    assert!(!src.contains("sg2_prev0"), "prev0 не читается — let не нужен:\n{src}");
    // Тело из compute-нод — внутри for-блока.
    let for_pos = src.find("for (var sg2_i").unwrap();
    let body_pos = src.find("let sg6_0 = textureLoad(g_depth, vec2i(sg5_0), 0);").unwrap();
    assert!(for_pos < body_pos, "тело обязано эмититься внутри for-блока:\n{src}");
    assert!(src.contains("let sg5_0 = vec2f(gid.xy);"));
    assert!(src.contains("let sg7_0 = (1.0 - sg6_0);"));
    assert!(src.contains("let sg9_0 = (sg2_prev1 < sg_params.data[35].x);"));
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
                SgNodeKind::Loop {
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let legacy = mk(1, false).to_gsg_string().unwrap();
    assert!(!legacy.contains("accs"), "{legacy}");
    assert!(!legacy.contains("breakable"), "{legacy}");
    assert!(legacy.contains("fold: add"), "{legacy}");
    let shaped = mk(3, true).to_gsg_string().unwrap();
    assert!(shaped.contains("accs: 3"), "{shaped}");
    assert!(shaped.contains("breakable: true"), "{shaped}");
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg1_0 = sg_custom_shadow(in.world);"));
    assert!(src.contains("let sg_shading_model = sg_params.data[32].x;"));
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

/// Резолвер функций из библиотеки репозитория (SG19): все
/// assets/shader_graphs/functions/*.gsf под (0, rel).
fn repo_fn_map() -> FnMap {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join("assets/shader_graphs/functions");
    let mut map = HashMap::new();
    if let Ok(read) = std::fs::read_dir(&root) {
        for entry in read.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("gsf") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(g) = ShaderGraph::from_gsg_str(&text) else {
                continue;
            };
            let rel = path
                .strip_prefix(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .ancestors()
                        .nth(2)
                        .unwrap()
                        .join("assets/"),
                )
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            map.insert((0u64, rel), g.clone());
            // Плейсхолдеры реимпорта («fn:имя») — тот же граф.
            map.insert((0u64, format!("fn:{}", g.name)), g);
        }
    }
    FnMap(map)
}

/// Демо-ассеты в репо каноничны и генерируют валидные модули (все .gsg
/// дерева assets/shader_graphs).
/// Layout из снапшотов «Параметров поверхности» самого графа
/// (repo-тесты: каноничность не зависит от layout'а «Мира»).
fn repo_custom_of(g: &ShaderGraph) -> SgCustomParams {
    let convert = |pins: &[SgFnPin]| {
        pins.iter()
            .map(|p| SgCustomParam {
                name: p.name.clone(),
                kind: match p.ty.as_str() {
                    "i32" => SgCustomKind::I32,
                    "u32" => SgCustomKind::U32,
                    _ => SgCustomKind::F32,
                },
            })
            .collect::<Vec<SgCustomParam>>()
    };
    let mut custom = SgCustomParams::default();
    for n in &g.nodes {
        match &n.kind {
            SgNodeKind::SurfaceParameters { params } => {
                custom.surface.extend(convert(params));
            }
            SgNodeKind::MaterialParameters { params } => {
                custom.material.extend(convert(params));
            }
            _ => {}
        }
    }
    custom
}

#[test]
fn repo_demo_gsg_is_canonical_and_valid() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join("assets/shader_graphs");
    let mut checked = 0;
    let Ok(read) = std::fs::read_dir(&root) else {
        panic!("нет {} — прогони: cargo run --bin gsgdump", root.display());
    };
    for entry in read.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("gsg") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            panic!("нет {} — прогони: cargo run --bin gsgdump", path.display());
        };
        let g =
            ShaderGraph::from_gsg_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(
            g.to_gsg_string().unwrap(),
            text,
            "{} не каноничен",
            path.display()
        );
        let template = template_for(g.kind).unwrap().0;
        // 42a: layout — снапшоты самих repo-графов (каноничность не
        // зависит от layout'а «Мира»).
        let src = fragment_source_with(
            template,
            &g,
            &BTreeMap::new(),
            &repo_fn_map(),
            &repo_custom_of(&g),
        )
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        validate_wgsl(&src).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        checked += 1;
    }
    assert!(checked >= 3, "демо-ассеты .gsg пропали ({checked})");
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

/// Референс вложенных циклов (assets/shader_graphs/examples): внешний
/// Loop графа зовёт ring_blur.gsf, чьё тело содержит внутренний Loop.
/// Два for в одном модуле (в разных функциях), модуль валиден. Прямая
/// вложенность loop-in-loop в одном графе запрещена (loop-nested) —
/// этот пример — канонический обход через FunctionCall (SG12+SG19).
#[test]
fn repo_example_nested_loop_post_validates() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join("assets/shader_graphs");
    let text = std::fs::read_to_string(root.join("examples/example_nested_loop_post.gsg"))
        .expect("чтение примера");
    let g = ShaderGraph::from_gsg_str(&text).expect("разбор примера");
    let src = fragment_source_with(
        POST_WGSL,
        &g,
        &BTreeMap::new(),
        &repo_fn_map(),
        &SgCustomParams::default(),
    )
    .unwrap();
    assert_eq!(
        src.matches("for (var sg").count(),
        2,
        "внешний (граф) + внутренний (ring_blur.gsf) for: {src}"
    );
    assert!(
        src.contains("fn sg_fn_ring_blur("),
        "тело функции с внутренним циклом: {src}"
    );
    validate_wgsl(&src).unwrap();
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
fn caller_graph() -> ShaderGraph {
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

fn fn_map(pairs: Vec<(&str, u64, ShaderGraph)>) -> FnMap {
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
            SgNodeKind::SampleTextureLayer { mip: Default::default() },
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
    g.nodes
        .push(SgNode::new(10, [40.0, 200.0], SgNodeKind::Uv));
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
    assert!(src.contains("sg_smp_point_clamp"), "argv сэмплера — пресет: {src}");
    assert!(src.contains(", 2, sg_smp_point_clamp"), "слой — дефолт снапшота: {src}");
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
    assert!(
        err.to_string().contains("не является пином ноды"),
        "{err}"
    );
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
    assert!(src.contains("let t = sg1_0 * 2.0;"), "промежуточный let: {src}");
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
        fn_g.nodes.push(SgNode::new(2 + i, [0.0, 0.0], SgNodeKind::Multiply));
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
        SgNode::new(
            6,
            [560.0, 160.0],
            SgNodeKind::SampleObject,
        ),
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
    for (f, t, tp) in [(1, 6, 1), (2, 5, 0), (5, 6, 0), (3, 6, 3), (4, 6, 2), (6, 7, 0)] {
        fn_g.edges.push(SgEdge {
            from_node: f,
            from_port: 0,
            to_node: t,
            to_port: tp,
        });
    }
    let mut g = ShaderGraph::new_surface("потребитель");
    g.nodes
        .push(SgNode::new(10, [40.0, 200.0], SgNodeKind::Uv));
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
    f.nodes.push(SgNode::new(3, [440.0, 40.0], SgNodeKind::Multiply));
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
    g.nodes.push(SgNode::new(10, [40.0, 240.0], SgNodeKind::SplitVec2));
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
    f.nodes.push(SgNode::new(2, [240.0, 40.0], SgNodeKind::ChainLoad));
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
    let fns = || fn_map(vec![("shader_graphs/functions/frame_size.gsf", 80, f.clone())]);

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
    f.nodes.push(SgNode::new(2, [240.0, 40.0], SgNodeKind::SceneColor));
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
    f.nodes.push(SgNode::new(2, [240.0, 40.0], SgNodeKind::ChainLoad));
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
        SgNodeKind::Loop {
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
        SgNodeKind::Loop {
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
        src.contains("for (var sg12_i = 0u; sg12_i < u32(max(sg_params.data[32].x, 0.0)); sg12_i++) {"),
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
        SgNodeKind::Loop {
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
        SgNodeKind::Loop {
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
        src.contains("for (var sg12_i = 0u; sg12_i < u32(max(sg_params.data[32].x, 0.0)); sg12_i++) {"),
        "внешний for: {src}"
    );
    assert!(src.contains("fn sg_fn_sum_to(n: f32) -> f32 {"), "тело fn: {src}");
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
        SgNodeKind::Loop {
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
        SgNodeKind::Loop {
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
        src.contains("for (var sg12_i = 0u; sg12_i < u32(max(sg_params.data[32].x, 0.0)); sg12_i++) {"),
        "внешний for: {src}"
    );
    assert!(src.contains("fn sg_fn_sum_to(n: f32) -> f32 {"), "тело fn: {src}");
    assert!(src.contains("let sg_color = vec4f(sg12_0);"), "сплат: {src}");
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
        SgNodeKind::Loop {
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
        SgNodeKind::Loop {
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
    a.nodes.push(SgNode::new(7, [640.0, 100.0], SgNodeKind::Multiply));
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
    a.edges.push(e(1, 0, 2, 0));  // count = n
    a.edges.push(e(3, 0, 2, 1));  // init = 0
    a.edges.push(e(2, 1, 5, 0));  // index → sum_to
    a.edges.push(e(5, 0, 2, 2));  // вызов → body
    a.edges.push(e(2, 0, 7, 0));  // out цикла → ×2
    a.edges.push(e(6, 0, 7, 1));
    a.edges.push(e(7, 0, 8, 0));  // → возврат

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
        SgNodeKind::Loop {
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
    assert!(src.contains("fn sg_fn_sum_to(n: f32) -> f32 {"), "fn B: {src}");
    assert!(src.contains("fn sg_fn_double_sum(n: f32) -> f32 {"), "fn A: {src}");
    // Тела обеих fn — до точки вызова.
    let pos_a = src.find("fn sg_fn_double_sum").unwrap();
    let pos_b = src.find("fn sg_fn_sum_to").unwrap();
    let pos_call = src.find("sg_fn_double_sum(f32(sg12_i))").unwrap();
    assert!(pos_a < pos_call && pos_b < pos_call, "fn раньше вызова: {src}");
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
        SgNodeKind::Loop {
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
        SgNodeKind::Loop {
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
    f.nodes.push(SgNode::new(4, [440.0, 40.0], SgNodeKind::Multiply));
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
    let pos_fold = src.find("sg2_acc = (sg2_acc + sg4_0);").expect("свёртка тела");
    let pos_mul = src
        .find("let sg4_0 = (sg1_0 * f32(sg2_i));")
        .expect("тело читает поднятый аргумент по скоупу");
    let pos_fold = src.find("sg2_acc = (sg2_acc + sg4_0);").expect("свёртка тела");
    assert!(
        pos_let < pos_for && pos_for < pos_mul && pos_mul < pos_fold,
        "порядок: {src}"
    );
    validate_wgsl(&src).unwrap();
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let err = fragment_source(GLASS_WGSL, Some(&g))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("параметры поверхности доступны только surface-графам"),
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

/// Страж падения браузера (регресс SG21e): открытие
/// examples/example_depth_fade_compute.gsg вешало движок — заголовок
/// ноды FreeStore попадал в `unreachable!()` статики title() (динамические
/// ранние возвраты покрывали не все свободные виды). Заголовок, порты и
/// выходы обязаны вычисляться для КАЖДОЙ ноды любого ассета examples.
#[test]
fn titles_and_ports_render_for_examples() {
    const COMPUTE: &str =
        include_str!("../../../../assets/shader_graphs/examples/example_depth_fade_compute.gsg");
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

const SKY_WGSL: &str = include_str!("../../../../shaders/sky_graph.wgsl");

/// Пустой sky-граф: дефолт выхода — процедурное небо по направлению прелюда;
/// полный модуль (прелюд с sg_sky_dir + блок) валиден.
#[test]
fn sky_empty_graph_generates_procedural_default() {
    let g = ShaderGraph::new_sky("небо");
    let src = fragment_source(SKY_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(src.contains("let sg_sky_dir ="));
    assert!(src.contains("let sg_color = sky_radiance(sg_sky_dir, 1.0);"));
    assert!(!src.contains(SG_BEGIN) && !src.contains(SG_END));
}

/// Демо-ассет assets/shader_graphs/sky_demo.gsg: класс Sky, кодоген в
/// шаблоне бейка валиден, направление и солнце присутствуют.
#[test]
fn sky_demo_asset_codegen_validates() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/shader_graphs/sky_demo.gsg");
    let text = std::fs::read_to_string(&path).expect("демо-граф неба на месте");
    let g = ShaderGraph::from_gsg_str(&text).unwrap();
    assert_eq!(g.kind, SgKind::Sky);
    let src = fragment_source(SKY_WGSL, Some(&g))
        .unwrap_or_else(|e| panic!("кодоген отверг демо-небо: {e}"));
    validate_wgsl(&src).unwrap();
    // Солнце считается в графе: dot с направлением и цветом.
    assert!(src.contains("dot("));
    assert!(src.contains("let sg_color = sg13_0;"));
}

/// Нода «Направление неба» чужому классу запрещена кодогеном (прелюд
/// sg_sky_dir живёт только в шаблоне бейка).
#[test]
fn sky_dir_node_is_sky_only() {
    let mut g = ShaderGraph::new_sky("пост");
    g.kind = SgKind::Post;
    g.nodes[0].kind = SgNodeKind::PostOutput;
    g.nodes.push(n(2, 40.0, 40.0, SgNodeKind::SkyDir));
    g.edges.push(e(2, 0, 1, 0));
    let err = fragment_source(POST_WGSL, Some(&g)).unwrap_err();
    assert!(matches!(
        err,
        SgError::NodeKindForbidden { reason, .. } if reason.contains("sky-графам")
    ));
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
    let bv = mk(SgParamType::BVec4, SgParamValue::Color([1.0, 0.0, 2.0, 0.0]));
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
    let c = mk(SgParamType::Color, SgParamValue::Color([1.0, 0.0, 0.0, 1.0]));
    assert_eq!(c.wgsl_decl(), "const K: vec4f = vec4f(1.0, 0.0, 0.0, 1.0);");
}

/// SG22i: старые .gsg без поля `ty` грузятся — тип восстанавливается из
/// значения (фолбэк Deserialize).
#[test]
fn sg22i_const_deserialize_without_ty_falls_back_to_value() {
    let back: SgConst =
        serde_yaml_ng::from_str("name: BOOST\nvalue: [0.1, 0.2]").unwrap();
    assert_eq!(back.ty, SgParamType::Vec2);
    let back: SgConst = serde_yaml_ng::from_str("name: K\nvalue: 1.5").unwrap();
    assert_eq!(back.ty, SgParamType::Scalar);
    // Явное поле побеждает (новые файлы).
    let back: SgConst =
        serde_yaml_ng::from_str("name: K\nty: uvec2\nvalue: [1.0, 0.0]").unwrap();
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
            n(1, 0.0, 0.0, SgNodeKind::NamedConst { name: "K_U".into(), ty: SgParamType::U32 }),
            n(2, 0.0, 0.0, SgNodeKind::NamedConst { name: "K_H".into(), ty: SgParamType::F16 }),
            n(3, 0.0, 0.0, SgNodeKind::Add),
            n(4, 0.0, 0.0, SgNodeKind::NamedConst { name: "K_I2".into(), ty: SgParamType::IVec2 }),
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(POST_WGSL, Some(&g)).unwrap();
    assert!(src.starts_with("enable f16;\n"), "директива — первой строкой");
    assert!(src.contains("const K_U: u32 = 7u;"));
    assert!(src.contains("const K_H: f16 = 1.5h;"));
    assert!(src.contains("const K_I2: vec2i = vec2i(1, 2);"));
    assert!(src.contains("let sg3_0 = (f32(K_U) + f32(K_H));"), "{src}");
    assert!(src.contains("let sg5_0 = vec2f(K_I2).x;"), "{src}");
    validate_wgsl(&src).unwrap();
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
    assert_eq!(en.1, &vec!["r".to_string(), "g".to_string(), "b".to_string()]);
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
    bad.nodes.retain(|x| !matches!(x.kind, SgNodeKind::VaryingOut { .. }));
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
            n(1, 0.0, 0.0, SgNodeKind::VaryingIn {
                name: "tint".into(),
                ty: SgType::Vec3,
            }),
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
    assert!(fragment_source(GLASS_WGSL, Some(&g)).is_err());
    // И surface_only() у нод палитры.
    assert!(SgNodeKind::VaryingOut {
        name: "a".into(),
        ty: SgType::Scalar
    }
    .surface_only());
}


// ── Массивы параметров (42f) ──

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
    g.params.push(sg42f_array_param("w", 4, &[1.0, 2.0, 3.0, 4.0]));
    let mut ov = BTreeMap::new();
    ov.insert("w[2]".to_string(), SgParamValue::Scalar(9.0));
    let (page, _, _) = crate::shader_graph::params::params_page(&g, &mut |_| None, &ov);
    let row = |i: usize| {
        page[i * 4]
    };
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
    let (page2, _, _) = crate::shader_graph::params::params_page(&g2, &mut |_| None, &BTreeMap::new());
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
    g.params.push(sg42f_array_param("w", 4, &[1.0, 2.0, 3.0, 4.0]));
    g.nodes.push(n(2, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }));
    g.nodes.push(n(
        3,
        0.0,
        0.0,
        SgNodeKind::ParamArray { name: "w".into() },
    ));
    g.edges.push(e(2, 0, 3, 0));
    g.edges.push(e(3, 0, 1, 0));
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    assert!(
        src.contains("sg_params.data[0 + min(max(i32(sg_params.data[32].x), 0), 4 - 1)].x")
    );

    // ParamScalar на массиве — ошибка варианта.
    let mut bad = ShaderGraph::new_surface("42f_bad");
    bad.params.push(sg42f_array_param("w", 4, &[1.0, 2.0, 3.0, 4.0]));
    bad.nodes.push(n(2, 0.0, 0.0, SgNodeKind::ParamScalar { name: "w".into() }));
    bad.edges.push(e(2, 0, 1, 1));
    let err = fragment_source(MESH_WGSL, Some(&bad)).unwrap_err();
    assert!(err.to_string().contains("Элемент массива"), "{err}");

    // Валидация декларации: массив на Color и статический массив — ошибки.
    let mut bad2 = ShaderGraph::new_surface("42f_bad2");
    let mut p = sg42f_array_param("w", 4, &[1.0, 2.0, 3.0, 4.0]);
    p.default = SgParamValue::Color([0.0; 4]);
    bad2.params.push(p);
    bad2.nodes.push(n(2, 0.0, 0.0, SgNodeKind::ParamArray { name: "w".into() }));
    bad2.edges.push(e(2, 0, 1, 0));
    assert!(fragment_source(MESH_WGSL, Some(&bad2)).is_err());

    // Переполнение страницы: массив 8 + 9 скаляров = 17 строк > 16.
    let mut bad3 = ShaderGraph::new_surface("42f_bad3");
    bad3.params.push(sg42f_array_param("w", 8, &[0.0; 8]));
    for i in 0..9 {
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
    bad3.nodes.push(n(2, 0.0, 0.0, SgNodeKind::ParamArray { name: "w".into() }));
    bad3.nodes.push(n(3, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.0 }));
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
    g.params.push(sg42f_array_param("w", 4, &[1.0, 2.0, 3.0, 4.0]));
    g.nodes.push(n(2, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.0 }));
    g.nodes.push(n(3, 0.0, 0.0, SgNodeKind::ParamArray { name: "w".into() }));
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
    assert!(src.contains("normalize(vec3f((sg2_0).xy * sg_params.data[32].x, (sg2_0).z))"), "{src}");
    assert!(src.contains("(1.0 / (2.0 * max(0.01, 1e-5)))"), "{src}");
    // Strength: растяжение xy + renormalize.
    assert!(src.contains("normalize(vec3f((sg2_0).xy * sg_params.data[32].x, (sg2_0).z))"), "{src}");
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
            n(3, 0.0, 0.0, SgNodeKind::BlendColor { mode: SgColorBlendMode::Screen }),
            n(4, 0.0, 0.0, SgNodeKind::InvertColors),
            n(
                5,
                0.0,
                0.0,
                SgNodeKind::Dither,
            ),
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    // Screen: b + t − b·t; альфа выхода — от base.
    assert!(src.contains("(sg2_0.rgb + vec4f(1.0).rgb - sg2_0.rgb * vec4f(1.0).rgb)"), "{src}");
    assert!(src.contains("vec4f((sg2_0.rgb + vec4f(1.0).rgb - sg2_0.rgb * vec4f(1.0).rgb), sg2_0.a)"), "{src}");
    // InvertColors: mix(v, 1−v, range).
    assert!(src.contains("mix(sg3_0, (vec4f(1.0) - sg3_0), vec4f(1.0))"), "{src}");
    // Dither: hash12 по пикселям кадра (uv — let от ScreenPosition),
    // ± amount/2.
    assert!(src.contains("hash12((sg10_0) * frame.viewport.zw)"), "{src}");
    assert!(src.contains("- 0.5) * 0.004)"), "{src}");
    // Hue: Родригес вокруг серой оси, offset в градусах → радианы.
    assert!(src.contains("cross(vec3f(0.5773502691896258)"), "{src}");
    assert!(src.contains("(0.0 * 0.017453292519943295)"), "{src}");
    // Saturation: luma BT.709.
    assert!(src.contains("mix(vec3f(dot(sg7_0, vec3f(0.2126, 0.7152, 0.0722))), sg7_0, 1.0)"), "{src}");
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
        render_state: SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
    validate_wgsl(&src).unwrap();
    // Эллипс: нормированное расстояние с клампом радиусов, fwidth-край.
    assert!(src.contains(
        "length(((sg1_0) - vec2f(0.5)) / max(vec2f(0.5, 0.5), vec2f(1e-5)))"
    ), "{src}");
    assert!(src.contains("(1.0 - smoothstep(0.5 - max(fwidth(length(((sg1_0) - vec2f(0.5)) / max(vec2f(0.5, 0.5), vec2f(1e-5)))), 1e-5)"), "{src}");
    // Скруглённый прямоугольник: box-SDF, roundness ≤ min(w,h)/2.
    assert!(src.contains(
        "max(0.0, min(0.1, min(0.5, 0.5) * 0.5))"
    ), "{src}");
    assert!(src.contains("min(max((abs(((sg1_0) - vec2f(0.5)) * vec2f(0.5, 0.5)) - (vec2f(0.5, 0.5) * 0.5 - max(0.0, min(0.1, min(0.5, 0.5) * 0.5)))).x"), "{src}");
    // Многоугольник: SDF-хелпер common.wgsl.
    assert!(src.contains("sg_poly_sdf((sg1_0) - vec2f(0.5), 6.0, 0.4, 0.0)"), "{src}");
    // Шахматка: GLSL-mod суммы клеток.
    assert!(src.contains(
        "mix(vec4f(0.0, 0.0, 0.0, 1.0), vec4f(1.0), ((floor((sg1_0).x * (vec2f(1.0)).x) + floor((sg1_0).y * (vec2f(1.0)).y)) % 2.0 + 2.0) % 2.0)"
    ), "{src}");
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
    assert!(src.contains("let sg_alpha = sg3_0;"), "альфа из uv.x:\n{src}");
    assert!(
        src.contains("let sg_alpha_from_graph = true;"),
        "флаг графовой альфы:\n{src}"
    );
    assert!(!src.contains("sg4_0"), "Time-ветка (emissive) не эмитится:\n{src}");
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
    for m in ["//%SG_BEGIN%", "//%SG_END%", "//%SG_VS_BEGIN%", "//%SG_VS_END%", "//%SG_VSOUT_EXTRA%", "//%SG_VSOUT_INIT%"] {
        assert!(!src.contains(m), "маркер {m} не заменён:
{src}");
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

/// Golden теневой редукции: полный WGSL-текст shadow_fragment_source —
/// эталон сгенерирован, руками не правится. Ловит рефакторинг кодогена,
/// меняющий вывод (структурные ключи/хэши вариантов завязаны на текст).
#[test]
fn codegen_wgsl_golden_shadow() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "golden-shadow".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(2, 0.0, 0.0, SgNodeKind::Uv),
            n(3, 0.0, 0.0, SgNodeKind::SplitVec2),
            n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 4, 0),
            e(2, 0, 3, 0),
            e(3, 0, 4, 6), // alpha ← uv.x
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
        render_state: SgRenderState::default(),
    };
    let src = shadow_fragment_source(
        SG_SHADOW_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
    )
    .unwrap();
    let norm = |s: &str| s.replace('\u{0d}', "
");
    assert_eq!(
        norm(&src),
        norm(include_str!("../../tests/golden/sg_shadow_min.wgsl"))
    );
}

/// Разовый bless эталона теневой редукции: cargo test -p graphon_render
/// zz_bless -- --ignored --nocapture (CWD = корень крейта). Граф тот же, что
/// в codegen_wgsl_golden_shadow.
#[test]
#[ignore]
fn zz_bless_shadow_golden() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "golden-shadow".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(2, 0.0, 0.0, SgNodeKind::Uv),
            n(3, 0.0, 0.0, SgNodeKind::SplitVec2),
            n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 4, 0),
            e(2, 0, 3, 0),
            e(3, 0, 4, 6), // alpha ← uv.x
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
    std::fs::write("tests/golden/sg_shadow_min.wgsl", src).unwrap();
}
