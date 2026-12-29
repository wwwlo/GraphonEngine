//! Тесты реверс-импорта .wgsl->граф (этап R4: механический вынос без изменения логики).

// ─── Тесты ───────────────────────────────────────────────────────────────

use super::*;
use crate::shader_graph::fragment_source_export;

/// Приёмка SG23: рукописный «вода» (пример SG16 с vec3f-константами и
/// битовым хэшем) импортируется целиком; кодоген поверхности с его
/// функциями проходит naga-валидацию.
#[test]
fn sg23_handwritten_water_surface_imports() {
    let src = include_str!("../../../../assets/shader_graphs/examples/example_water_surface.wgsl");
    let (g, fns) =
        handwritten_to_graph(src, "water").expect("пример «вода» обязан импортироваться (SG23b/c)");
    // SG23b: vec3f-константы — именованные, не инлайн.
    for expect in ["WATER_DEEP", "WATER_SHALLOW"] {
        assert!(
            g.consts.iter().any(|c| c.name == expect),
            "нет именованной константы {expect}: {:?}",
            g.consts
        );
    }
    // SG23c: битовый хэш выразился нодами.
    let bit_nodes = fns
        .iter()
        .flat_map(|f| f.nodes.iter())
        .filter(|n| {
            matches!(
                n.kind,
                SgNodeKind::BitXor
                    | SgNodeKind::ShiftRight
                    | SgNodeKind::BitAnd
                    | SgNodeKind::Cast { .. }
            )
        })
        .count();
    assert!(bit_nodes >= 5, "битовые операции hash21 не выразились");
    // Функции: hash21, value_noise, wave_height, wave_normal.
    assert_eq!(fns.len(), 4, "не все модульные fn стали графами");
    // Кодоген поверхности (с FunctionCall на .gsf-тела) валиден.
    let mut map = std::collections::HashMap::new();
    for fg in &fns {
        map.insert((0u64, format!("fn:{}", fg.name)), fg.clone());
    }
    let (tpl, _) = crate::shader_graph::template_for(g.kind).unwrap();
    let src_out = crate::shader_graph::fragment_source_with(
        tpl,
        &g,
        &std::collections::BTreeMap::new(),
        &crate::shader_graph::FnMap(map),
        &crate::shader_graph::SgCustomParams::default(),
    )
    .expect("кодоген «воды»");
    crate::shader_graph::validate_wgsl(&src_out).expect("WGSL «воды» не проходит naga-валидацию");
}

/// Та же нормализация, что в verify (множество строк).
fn sorted_norm(s: &str) -> Vec<String> {
    let mut v: Vec<String> = normalize(s).lines().map(str::to_string).collect();
    v.sort();
    v
}

/// Vertex-стадия (SG18c): цикл граф ↔ код сохраняет вершинную цепочку.
/// Волна (позиция+время) + общая нода Time, кормящая ОБЕ стадии, —
/// импорт восстанавливает VertexOutput с рёбрами, регенерация совпадает.
#[test]
fn vertex_stage_roundtrip() {
    let n = |id: u64, kind: SgNodeKind| crate::shader_graph::SgNode {
        id,
        pos: [0.0, 0.0],
        kind,
        defaults: Default::default(),
        collapsed: false,
        preview_hidden: None,
    };
    let e =
        |from_node: u64, from_port: u32, to_node: u64, to_port: u32| crate::shader_graph::SgEdge {
            from_node,
            from_port,
            to_node,
            to_port,
        };
    let g = crate::shader_graph::ShaderGraph {
        version: crate::shader_graph::SG_VERSION,
        kind: SgKind::Surface,
        name: "волна".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, SgNodeKind::VertexPosition),
            n(2, SgNodeKind::Time),
            n(3, SgNodeKind::Add),
            n(4, SgNodeKind::Sin),
            n(5, SgNodeKind::VertexOutput),
            n(6, SgNodeKind::SurfaceOutput),
            n(7, SgNodeKind::ObjectAlbedo),
        ],
        edges: vec![
            e(1, 0, 3, 0),
            e(2, 0, 3, 1), // Time кормит и вершину...
            e(3, 0, 4, 0),
            e(4, 0, 5, 0),
            e(7, 0, 6, 0), // ...и фрагмент
            e(2, 0, 6, 1),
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
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source_export(
        crate::shader_graph::MESH_WGSL,
        &g,
        &shader_graph::NoFnSource,
    )
    .unwrap();
    let back = wgsl_to_graph(&src).unwrap();
    let vout = back
        .nodes
        .iter()
        .find(|x| matches!(x.kind, SgNodeKind::VertexOutput))
        .expect("VertexOutput восстановлен");
    // Волна приехала в пин position, остальные пины свободны.
    assert!(back
        .edges
        .iter()
        .any(|x| x.to_node == vout.id && x.to_port == 0));
    assert!(!back
        .edges
        .iter()
        .any(|x| x.to_node == vout.id && x.to_port != 0));
    // Полная регенерация — то же множество строк, что у исходника.
    let regenerated = fragment_source_export(
        crate::shader_graph::MESH_WGSL,
        &back,
        &shader_graph::NoFnSource,
    )
    .unwrap();
    assert_eq!(
        sorted_norm(&src),
        sorted_norm(&regenerated),
        "регенерация импортированного разошлась"
    );
}

/// Граф без vertex-стадии: импортёр не создаёт VertexOutput из пустых
/// маркеров (главный round-trip репозитория это уже накрывает, здесь —
/// явный минимальный случай).
#[test]
fn no_vertex_markers_no_vertex_output() {
    let g = crate::shader_graph::ShaderGraph::new_surface("без вершины");
    let src = fragment_source_export(
        crate::shader_graph::MESH_WGSL,
        &g,
        &shader_graph::NoFnSource,
    )
    .unwrap();
    let back = wgsl_to_graph(&src).unwrap();
    assert!(!back
        .nodes
        .iter()
        .any(|x| matches!(x.kind, SgNodeKind::VertexOutput)));
}

/// SG26f: equirect-окружение проходит обратный импортёр — вызов
/// sg_env_sample(dir, СЛОЙ) восстанавливается в запечённую ноду (путь в
/// WGSL не живёт), слой 0 — в сериализуемую SampleCubemap с пустым
/// путём; декларации SG_ENV_DECLS (в т.ч. вместе с SHADOW) срезаются
/// префикс-матчем; регенерация сходится с исходником.
/// Шапка констант графа (SG22e/i) парсится по формату wgsl_decl:
/// векторная база (vec4f — как «низ» из sky_demo) и целая/половинная/
/// булева (суффиксы u/h, true/false). Первой строкой не из шапки —
/// конец разбора.
#[test]
fn header_consts_parse_back() {
    let src = "enable f16;\n\nconst низ: vec4f = vec4f(0.66611695, 0.32972905, 0.09626612, 1.0);\nconst шаг: u32 = 4u;\nconst флаг: bool = true;\nstruct SgParams { data: array<vec4f, 32>, }\n";
    let consts = parse_header_consts(src).unwrap();
    assert_eq!(consts.len(), 3);
    assert_eq!(consts[0].name, "низ");
    assert_eq!(consts[0].ty, SgParamType::Color);
    assert!(
        matches!(consts[0].value, SgParamValue::Color(c) if c == [0.66611695, 0.32972905, 0.09626612, 1.0])
    );
    assert_eq!(consts[1].ty, SgParamType::U32);
    assert!(matches!(consts[1].value, SgParamValue::Scalar(v) if v == 4.0));
    assert_eq!(consts[2].ty, SgParamType::Bool);
    assert!(matches!(consts[2].value, SgParamValue::Bool(true)));
}

#[test]
fn sg26f_env_roundtrip() {
    let mk = |layer| {
        let kind = if layer == 0 {
            SgNodeKind::SampleCubemap {
                path: String::new(),
            }
        } else {
            SgNodeKind::BakedCubemap { layer }
        };
        ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "sg26f roundtrip".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::Normal),
                n(2, 0.0, 0.0, kind),
                n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 2, 0), e(2, 0, 3, 0)],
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
            render_state: crate::shader_graph::SgRenderState::default(),
            probe: None,
        }
    };
    for layer in [2u32, 0] {
        let g = mk(layer);
        let src = fragment_source_export(
            crate::shader_graph::MESH_WGSL,
            &g,
            &shader_graph::NoFnSource,
        )
        .unwrap();
        let back = wgsl_to_graph(&src).unwrap();
        // Нода восстановилась в ту же форму (слой 0 → SampleCubemap).
        let expect_sample = layer == 0;
        assert!(
            back.nodes.iter().any(|x| {
                if expect_sample {
                    matches!(&x.kind, SgNodeKind::SampleCubemap { path } if path.is_empty())
                } else {
                    matches!(x.kind, SgNodeKind::BakedCubemap { layer: l } if l == layer)
                }
            }),
            "слой {layer}: нода не восстановилась: {:?}",
            back.nodes.iter().map(|x| &x.kind).collect::<Vec<_>>()
        );
        let regenerated = fragment_source_export(
            crate::shader_graph::MESH_WGSL,
            &back,
            &shader_graph::NoFnSource,
        )
        .unwrap();
        assert_eq!(
            sorted_norm(&src),
            sorted_norm(&regenerated),
            "регенерация импортированного разошлась (слой {layer})"
        );
    }
}

/// SG25: shift-регистры проходят обратный импортёр — форма цикла
/// (2 канала, Set), prev-рёбра и финалы out_k восстанавливаются;
/// регенерация сходится с исходником.
#[test]
fn sg25_shift_register_roundtrip() {
    use crate::shader_graph::SG_VERSION;
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "sg25 roundtrip".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 3.0 }),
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
            n(3, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
            n(6, 0.0, 0.0, SgNodeKind::Add),
            n(8, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.25 }),
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0), // count
            e(3, 0, 2, 1), // init_0
            e(3, 0, 2, 3), // init_1
            e(2, 3, 6, 0), // prev_0 → тело
            e(8, 0, 6, 1),
            e(6, 0, 2, 2), // body_0
            e(2, 4, 2, 4), // body_1 = prev_1 (само-ребро, Set)
            e(2, 0, 5, 1), // out_0 → roughness
            e(2, 1, 5, 3), // out_1 → emissive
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
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source_export(
        crate::shader_graph::MESH_WGSL,
        &g,
        &shader_graph::NoFnSource,
    )
    .unwrap();
    let back = wgsl_to_graph(&src).unwrap();
    let loops: Vec<_> = back
        .nodes
        .iter()
        .filter(|x| {
            matches!(
                x.kind,
                SgNodeKind::RepeatInput {
                    accs: 2,
                    breakable: false,
                    ..
                }
            )
        })
        .collect();
    assert_eq!(loops.len(), 1, "форма цикла восстановлена: {src}");
    // State 0 (порт 1 Repeat Input) → Add.
    assert!(back.edges.iter().any(|x| {
        x.from_port == 1
            && back
                .nodes
                .iter()
                .any(|nd| nd.id == x.from_node && matches!(nd.kind, SgNodeKind::RepeatInput { .. }))
            && back
                .nodes
                .iter()
                .any(|nd| nd.id == x.to_node && matches!(nd.kind, SgNodeKind::Add))
    }));
    // Регенерация — тот же текст (нормированно).
    let regenerated = fragment_source_export(
        crate::shader_graph::MESH_WGSL,
        &back,
        &shader_graph::NoFnSource,
    )
    .unwrap();
    assert_eq!(
        sorted_norm(&src),
        sorted_norm(&regenerated),
        "регенерация импортированного разошлась"
    );
}

/// ГЛАВНЫЙ: round-trip всех ассетов репозитория — generate → import →
/// regenerate → байт-в-байт после нормализации (алиасы StaticSwitch и
/// комментарий-счётчик).
#[test]
fn round_trip_all_repo_gsg_assets() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join("assets/shader_graphs");
    let functions = repo_fn_map();
    let Ok(read) = std::fs::read_dir(&root) else {
        panic!("нет {} — прогони: cargo run --bin gsgdump", root.display());
    };
    let mut checked = 0;
    for entry in read.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("gsg") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let g = ShaderGraph::from_gsg_str(&text).unwrap();
        // 42a/42b: чтения буферов кастомных параметров — не грамматика
        // обратного импортера (SG14), demo_params*.gsg пропускаются.
        if g.nodes.iter().any(|n| {
            matches!(
                n.kind,
                shader_graph::SgNodeKind::SurfaceParameters { .. }
                    | shader_graph::SgNodeKind::MaterialParameters { .. }
            )
        }) {
            continue;
        }
        let (tpl, _) = shader_graph::template_for(g.kind).unwrap();
        let src = fragment_source_export(tpl, &g, &functions).unwrap();
        let (imported, bodies) = match wgsl_to_graph_full(&src) {
            Ok(g) => g,
            Err(e) => panic!(
                "{}: {e}
--- wgsl ---
{src}",
                path.display()
            ),
        };
        if src.starts_with(shader_graph::SG_EXPORT_HEADER) {
            // Metadata must retain the graph's wires, including inlined texture handles.
            assert_eq!(g.edges, imported.edges, "{}", path.display());
            assert_eq!(g.params, imported.params, "{}", path.display());
        }
        // A standalone export must regenerate without borrowing the original .gsf files.
        let recovered = shader_graph::FnMap(
            bodies
                .into_iter()
                .map(|g| ((0, format!("fn:{}", g.name)), g))
                .collect(),
        );
        let back = fragment_source_export(tpl, &imported, &recovered).unwrap();
        assert_eq!(
            sorted_norm(&src),
            sorted_norm(&back),
            "{}: регенерация импортированного разошлась",
            path.display()
        );
        checked += 1;
    }
    assert!(checked >= 5, "ожидались демо-ассеты, найдено {checked}");
}

/// Спот-форма (SpotAtten + все шесть выходов PointLightByIndex) —
/// round-trip через pl_ref/pl_dir/pl_kind/pl_cone.
#[test]
fn round_trip_spot_and_point_light_outputs() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "спот".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(0, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            n(1, 0.0, 0.0, SgNodeKind::PointLightByIndex),
            n(2, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
            n(3, 0.0, 0.0, SgNodeKind::SpotAtten),
            n(4, 0.0, 0.0, SgNodeKind::Normal),
            n(5, 0.0, 0.0, SgNodeKind::Multiply),
            n(6, 0.0, 0.0, SgNodeKind::CombineVec3),
            n(7, 0.0, 0.0, SgNodeKind::SplitVec2),
        ],
        edges: vec![
            e(2, 0, 1, 0),
            e(2, 0, 3, 0),
            e(1, 0, 3, 1), // l = pos огня
            e(3, 0, 5, 0),
            e(1, 2, 5, 1), // × color
            e(5, 0, 0, 3), // emissive
            e(1, 4, 6, 0), // spot → combine.x
            e(1, 5, 7, 0), // cone → split2
            e(7, 0, 6, 1), // cone.x → combine.y
            e(7, 1, 6, 2), // cone.y → combine.z
            e(6, 0, 0, 0), // base_color
            e(1, 3, 0, 4), // dir → normal
            e(1, 1, 0, 1), // radius → roughness
            e(2, 0, 0, 5), // custom_lighting = 1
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
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    };
    let (tpl, _) = shader_graph::template_for(SgKind::Surface).unwrap();
    let src = fragment_source_export(tpl, &g, &shader_graph::NoFnSource).unwrap();
    let imported = match wgsl_to_graph(&src) {
        Ok(g) => g,
        Err(e) => panic!(
            "{e}
--- wgsl ---
{src}"
        ),
    };
    let back = fragment_source_export(tpl, &imported, &shader_graph::NoFnSource).unwrap();
    assert_eq!(sorted_norm(&src), sorted_norm(&back));
}

/// Shadow Attenuation — round-trip новой сигнатуры world + normal.
#[test]
fn round_trip_shadow_atten() {
    let mut g = ShaderGraph::new_surface("shadow-atten");
    g.nodes = vec![
        n(0, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        n(1, 0.0, 0.0, SgNodeKind::ShadowAtten),
        n(2, 0.0, 0.0, SgNodeKind::Normal),
        n(3, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
    ];
    g.edges = vec![e(2, 0, 1, 1), e(1, 0, 0, 3), e(3, 0, 0, 5)];
    let (tpl, _) = shader_graph::template_for(SgKind::Surface).unwrap();
    let src = fragment_source_export(tpl, &g, &shader_graph::NoFnSource).unwrap();
    assert!(src.contains("sg_custom_shadow(in.world, sg2_0)"));
    let imported = match wgsl_to_graph(&src) {
        Ok(g) => g,
        Err(e) => panic!(
            "{e}
--- wgsl ---
{src}"
        ),
    };
    assert!(imported
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::ShadowAtten)));
    let back = fragment_source_export(tpl, &imported, &shader_graph::NoFnSource).unwrap();
    assert_eq!(sorted_norm(&src), sorted_norm(&back));
    for old in [
        include_str!("legacy_shadow_shading_normal.wgsl"),
        include_str!("legacy_shadow_atten.wgsl"),
    ] {
        let legacy = src
            .replacen(SG_SHADOW_DECLS.trim(), old.trim(), 1)
            .replacen(shader_graph::SG_SHADOW_RECEIVER_INIT, "", 1);
        let migrated = wgsl_to_graph(&legacy).unwrap();
        let exported = fragment_source_export(tpl, &migrated, &shader_graph::NoFnSource).unwrap();
        assert_eq!(sorted_norm(&src), sorted_norm(&exported));
    }
    let edited = src.replacen(
        "sg_csm_input_normal = geom_n;",
        "sg_csm_input_normal = -geom_n;",
        1,
    );
    assert!(
        wgsl_to_graph(&edited).is_err(),
        "must not silently strip edited WGSL"
    );
}

/// Тень точечного (PointShadowAtten) — round-trip через pl_ref и
/// sg_point_shadow(..., material_sampler).
#[test]
fn round_trip_point_shadow_atten() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "тень-точечного".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(0, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            n(1, 0.0, 0.0, SgNodeKind::PointShadowAtten),
            n(2, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
            n(3, 0.0, 0.0, SgNodeKind::PointLightByIndex),
            n(4, 0.0, 0.0, SgNodeKind::Multiply),
        ],
        edges: vec![
            e(2, 0, 1, 0),
            e(2, 0, 3, 0),
            e(1, 0, 4, 0),
            e(3, 2, 4, 1), // × color
            e(4, 0, 0, 3), // emissive
            e(2, 0, 0, 5), // custom_lighting = 1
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
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    };
    let (tpl, _) = shader_graph::template_for(SgKind::Surface).unwrap();
    let src = fragment_source_export(tpl, &g, &shader_graph::NoFnSource).unwrap();
    let imported = match wgsl_to_graph(&src) {
        Ok(g) => g,
        Err(e) => panic!(
            "{e}
--- wgsl ---
{src}"
        ),
    };
    let back = fragment_source_export(tpl, &imported, &shader_graph::NoFnSource).unwrap();
    assert_eq!(sorted_norm(&src), sorted_norm(&back));
}

/// APV и reflection-пробы: оба инжект-блока срезаются префиксом, вызовы
/// восстанавливаются своими нодами, регенерация совпадает с исходником.
#[test]
fn round_trip_irradiance_and_reflection_probe() {
    let mut g = ShaderGraph::new_surface("пробы в графе");
    g.nodes = vec![
        n(0, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        n(1, 0.0, 0.0, SgNodeKind::SampleIrradiance),
        n(2, 0.0, 0.0, SgNodeKind::SampleReflectionProbe),
        n(3, 0.0, 0.0, SgNodeKind::Add),
        n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
    ];
    g.edges = vec![e(1, 0, 3, 0), e(2, 0, 3, 1), e(3, 0, 0, 3), e(4, 0, 0, 5)];
    let (tpl, _) = shader_graph::template_for(SgKind::Surface).unwrap();
    let src = fragment_source_export(tpl, &g, &shader_graph::NoFnSource).unwrap();
    let imported = match wgsl_to_graph(&src) {
        Ok(g) => g,
        Err(e) => panic!(
            "{e}
--- wgsl ---
{src}"
        ),
    };
    assert!(imported
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::SampleIrradiance)));
    assert!(imported
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::SampleReflectionProbe)));
    let back = fragment_source_export(tpl, &imported, &shader_graph::NoFnSource).unwrap();
    assert_eq!(sorted_norm(&src), sorted_norm(&back));
}

/// Экранные GI/SSR: экспорт (ранний вариант с заглушками) импортируется
/// обратно своими нодами, регенерация совпадает с исходником.
#[test]
fn round_trip_directional_gi_nodes() {
    use SgNodeKind::*;
    for kind in [
        SampleDirectionalGi,
        GiDominantDirection,
        GiDirectionality,
        GiConfidence,
        SampleApvGi,
    ] {
        let mut g = ShaderGraph::new_surface("Directional GI");
        g.nodes = vec![n(0, 0., 0., SurfaceOutput), n(1, 0., 0., kind.clone())];
        g.edges = vec![e(1, 0, 0, 3)];
        let (tpl, _) = shader_graph::template_for(SgKind::Surface).unwrap();
        let src = fragment_source_export(tpl, &g, &shader_graph::NoFnSource).unwrap();
        let imported = wgsl_to_graph(&src).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        assert!(imported.nodes.iter().any(|n| n.kind == kind));
        let back = fragment_source_export(tpl, &imported, &shader_graph::NoFnSource).unwrap();
        assert_eq!(sorted_norm(&src), sorted_norm(&back));
    }
}

#[test]
fn round_trip_screen_indirect_nodes() {
    let mut g = ShaderGraph::new_surface("экранный indirect");
    g.nodes = vec![
        n(0, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        n(1, 0.0, 0.0, SgNodeKind::SampleScreenGi),
        n(2, 0.0, 0.0, SgNodeKind::SampleSsr),
        n(3, 0.0, 0.0, SgNodeKind::Add),
        n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
    ];
    g.edges = vec![e(1, 0, 3, 0), e(2, 0, 3, 1), e(3, 0, 0, 3), e(4, 0, 0, 5)];
    let (tpl, _) = shader_graph::template_for(SgKind::Surface).unwrap();
    let src = fragment_source_export(tpl, &g, &shader_graph::NoFnSource).unwrap();
    let imported = match wgsl_to_graph(&src) {
        Ok(g) => g,
        Err(e) => panic!(
            "{e}
--- wgsl ---
{src}"
        ),
    };
    assert!(imported
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::SampleScreenGi)));
    assert!(imported
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::SampleSsr)));
    let back = fragment_source_export(tpl, &imported, &shader_graph::NoFnSource).unwrap();
    assert_eq!(sorted_norm(&src), sorted_norm(&back));
}

/// Irradiance — самостоятельный Vec3-источник: одиночный свизл `.z` после
/// импорта обязан остаться SplitVec3, а не деградировать в SplitVec4.
#[test]
fn round_trip_irradiance_preserves_vec3_output() {
    let mut g = ShaderGraph::new_surface("только irradiance");
    g.nodes = vec![
        n(0, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        n(1, 0.0, 0.0, SgNodeKind::SampleIrradiance),
        n(2, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
        n(3, 0.0, 0.0, SgNodeKind::SplitVec3),
    ];
    g.edges = vec![e(1, 0, 0, 3), e(1, 0, 3, 0), e(3, 2, 0, 1), e(2, 0, 0, 5)];
    let (tpl, _) = shader_graph::template_for(SgKind::Surface).unwrap();
    let src = fragment_source_export(tpl, &g, &shader_graph::NoFnSource).unwrap();
    let imported = wgsl_to_graph(&src).unwrap();
    assert!(imported
        .nodes
        .iter()
        .any(|node| matches!(node.kind, SgNodeKind::SplitVec3)));
    assert!(!imported
        .nodes
        .iter()
        .any(|node| matches!(node.kind, SgNodeKind::SplitVec4)));
    let back = fragment_source_export(tpl, &imported, &shader_graph::NoFnSource).unwrap();
    assert_eq!(sorted_norm(&src), sorted_norm(&back));
}

/// Синтетический пост-граф с узлами SG13b/c (логика, свизлы, параметры)
/// — то, чего нет в демо-ассетах.
#[test]
fn round_trip_synthetic_post_with_logic_and_vectors() {
    use crate::shader_graph::SgType;
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Post,
        name: "синтетика".into(),
        params: vec![SgParam {
            name: "amt".into(),
            default: SgParamValue::Scalar(0.5),
            is_static: false,
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,

            count: None,
            array_defaults: Vec::new(),
        }],
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::Uv),
            n(2, 0.0, 0.0, SgNodeKind::SceneColor),
            n(3, 0.0, 0.0, SgNodeKind::Swizzle { mask: "zyx".into() }),
            n(4, 0.0, 0.0, SgNodeKind::ParamScalar { name: "amt".into() }),
            n(5, 0.0, 0.0, SgNodeKind::Multiply),
            n(6, 0.0, 0.0, SgNodeKind::Saturate),
            n(7, 0.0, 0.0, SgNodeKind::Compare { op: SgCmp::Less }),
            n(8, 0.0, 0.0, SgNodeKind::Select),
            n(9, 0.0, 0.0, SgNodeKind::AcesTonemap),
            n(10, 0.0, 0.0, SgNodeKind::PostOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(2, 0, 3, 0),
            e(4, 0, 5, 0),
            e(2, 0, 5, 1),
            e(5, 0, 6, 0),
            e(6, 0, 7, 0),
            e(2, 0, 8, 0),
            e(3, 0, 8, 1),
            e(7, 0, 8, 2),
            e(8, 0, 9, 0),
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
        post_stage: Default::default(),
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    };
    let (tpl, _) = shader_graph::template_for(SgKind::Post).unwrap();
    let src = fragment_source_export(tpl, &g, &shader_graph::NoFnSource).unwrap();
    let imported = match wgsl_to_graph(&src) {
        Ok(g) => g,
        Err(e) => panic!(
            "{e}
--- wgsl ---
{src}"
        ),
    };
    let back = fragment_source_export(tpl, &imported, &shader_graph::NoFnSource).unwrap();
    assert_eq!(sorted_norm(&src), sorted_norm(&back));
    let _ = SgType::Scalar;
}

/// SG15b: compute-граф со всеми compute-нодами — generate → import →
/// regenerate (внутри wgsl_to_graph идёт самопроверка verify).
#[test]
fn round_trip_synthetic_compute_nodes() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Compute,
        name: "compute-синтетика".into(),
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
            e(4, 0, 5, 1),
            e(1, 0, 7, 0),
            e(3, 0, 8, 0),
            e(8, 0, 10, 0),
            e(8, 1, 10, 1),
            e(2, 0, 12, 0),
            e(5, 0, 12, 1),
            e(12, 0, 13, 0),
            e(6, 0, 13, 1),
            e(13, 0, 10, 2),
            e(9, 3, 10, 3),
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
        post_stage: Default::default(),
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    };
    let (tpl, _) = shader_graph::template_for(SgKind::Compute).unwrap();
    let src = fragment_source_export(tpl, &g, &shader_graph::NoFnSource).unwrap();
    let imported = match wgsl_to_graph(&src) {
        Ok(g) => g,
        Err(e) => panic!(
            "{e}
--- wgsl ---
{src}"
        ),
    };
    assert_eq!(imported.kind, SgKind::Compute);
    let kinds: Vec<String> = imported
        .nodes
        .iter()
        .map(|nd| format!("{:?}", nd.kind))
        .collect();
    for want in [
        "PixelCoord",
        "DepthLoad",
        "Gbuffer1Load",
        "PyramidLoad",
        "TextureLevels",
        "ChainLoad",
    ] {
        assert!(
            kinds.iter().any(|k| k.contains(want)),
            "нет {want} в импорте: {kinds:?}"
        );
    }
    let back = fragment_source_export(tpl, &imported, &shader_graph::NoFnSource).unwrap();
    assert_eq!(sorted_norm(&src), sorted_norm(&back));
}

/// Рукописный композит — не шаблон: NotTemplate.
#[test]
fn handwritten_composite_is_not_template() {
    let src = include_str!("../../../../shaders/composite.wgsl");
    assert_eq!(wgsl_to_graph(src).unwrap_err(), SgImportError::NotTemplate);
}

/// Шаблонная обёртка с чужой строкой внутри — UnsupportedConstruct
/// с номером строки блока.
#[test]
fn alien_line_is_unsupported_with_line_number() {
    let (tpl, _) = shader_graph::template_for(SgKind::Post).unwrap();
    let block = "    // Шейдер-граф «x»: 1 нод, 0 связей (сгенерировано).
    let sg_color = if (x > 0.5) { a } else { b };
";
    let src = tpl.replacen(
        crate::shader_graph::SG_BEGIN,
        &format!(
            "{}
{}",
            crate::shader_graph::SG_BEGIN,
            block
        ),
        1,
    );
    let err = wgsl_to_graph(&src).unwrap_err();
    assert!(matches!(
        err,
        SgImportError::UnsupportedConstruct { line: 2, .. }
    ));
}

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

/// Цикл граф↔код сохраняет переопределения дефолтов пинов («Детали»):
/// sidecar-комментарии восстанавливают их дословно — литералы, векторы
/// и семантику; регенерация байт-в-байт равна первому экспорту.
#[test]
fn defaults_survive_wgsl_roundtrip() {
    let mut g = crate::shader_graph::ShaderGraph::new_surface("цикл дефолтов");
    let mut out = g.nodes.remove(0);
    out.defaults.insert("roughness".into(), "0.75".into());
    out.defaults
        .insert("normal".into(), "vec3f(0.0, 1.0, 0.0)".into());
    out.defaults.insert("custom_lighting".into(), "2.0".into());
    g.nodes.push(out);

    let (tpl, _) = crate::shader_graph::template_for(g.kind).unwrap();
    let src = fragment_source_export(tpl, &g, &shader_graph::NoFnSource).unwrap();
    assert!(src.contains("// graphon-default: 1 roughness = 0.75"));

    let back = wgsl_to_graph(&src).unwrap();
    let out2 = back
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::SurfaceOutput))
        .expect("выход восстановлен");
    assert_eq!(
        out2.defaults.get("roughness").map(String::as_str),
        Some("0.75")
    );
    assert_eq!(
        out2.defaults.get("normal").map(String::as_str),
        Some("vec3f(0.0, 1.0, 0.0)")
    );
    assert_eq!(
        out2.defaults.get("custom_lighting").map(String::as_str),
        Some("2.0")
    );
    assert_eq!(out2.defaults.len(), 3);

    // Регенерация из восстановленного графа — байт-в-байт.
    let src2 = fragment_source_export(tpl, &back, &shader_graph::NoFnSource).unwrap();
    assert_eq!(src2, src);
}
// ── SG19: round-trip функций ─────────────────────────────────────────

/// .gsf «tint»: вход c (vec3f) × 2.0 → col (vec3f).
fn tint_fn() -> ShaderGraph {
    let n = |id: u64, kind: SgNodeKind| crate::shader_graph::SgNode {
        id,
        pos: [0.0, 0.0],
        kind,
        defaults: Default::default(),
        collapsed: false,
        preview_hidden: None,
    };
    let e =
        |from_node: u64, from_port: u32, to_node: u64, to_port: u32| crate::shader_graph::SgEdge {
            from_node,
            from_port,
            to_node,
            to_port,
        };
    let pin = |name: &str, ty: &str| crate::shader_graph::SgFnPin {
        name: name.into(),
        ty: ty.into(),
        default: String::new(),
    };
    ShaderGraph {
        version: shader_graph::SG_VERSION,
        kind: SgKind::Function,
        name: "tint".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                SgNodeKind::FunctionInput {
                    name: "c".into(),
                    ty: "vec3f".into(),
                    default: "vec3f(1.0)".into(),
                },
            ),
            n(2, SgNodeKind::ConstantScalar { value: 2.0 }),
            n(3, SgNodeKind::Multiply),
            n(
                4,
                SgNodeKind::FunctionOutput {
                    outputs: vec![pin("col", "vec3f")],
                },
            ),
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
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    }
}

#[test]
fn sg19_handwritten_triplanar_import() {
    use crate::shader_graph::{validate_wgsl, FnMap};
    let src =
        include_str!("../../../../assets/shader_graphs/examples/example_triplanar_surface.wgsl");
    let (g, fns) = handwritten_to_graph(src, "triplanar_demo").unwrap();
    // Трипланар: grid_factor + triplanar, вызов в fs.
    assert_eq!(
        fns.len(),
        2,
        "тела функций: {}",
        fns.iter()
            .map(|f| f.name.clone())
            .collect::<Vec<_>>()
            .join(", ")
    );
    assert!(fns.iter().any(|f| f.name == "grid_factor"));
    assert!(fns.iter().any(|f| f.name == "triplanar"));
    let call = g
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::FunctionCall { .. }))
        .expect("вызов triplanar восстановлен");
    match &call.kind {
        SgNodeKind::FunctionCall {
            name, args, rets, ..
        } => {
            assert_eq!(name, "triplanar");
            assert_eq!(args.len(), 3);
            assert_eq!(args[2].ty, "i32");
            assert_eq!(rets[0].ty, "vec3f");
        }
        _ => unreachable!(),
    }
    // Вложенный вызов: тело triplanar зовёт grid_factor.
    let tri = fns.iter().find(|f| f.name == "triplanar").unwrap();
    assert!(tri.nodes.iter().any(
        |n| matches!(&n.kind, SgNodeKind::FunctionCall { name, .. } if name == "grid_factor")
    ));
    // Сэмплы с явным слоем (аргумент функции).
    assert!(tri
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::SampleTextureLayer { .. })));
    // Генерация с телами валидна (naga).
    let mut map = FnMap(std::collections::HashMap::new());
    for f in &fns {
        map.0.insert((0, format!("fn:{}", f.name)), f.clone());
    }
    let src2 = fragment_source_export(crate::shader_graph::MESH_WGSL, &g, &map).unwrap();
    validate_wgsl(&src2).unwrap_or_else(|e| panic!("regen: {e}"));
}

#[test]
fn sg19_function_roundtrip() {
    use crate::shader_graph::{FnMap, SgFnPin};
    let g_src = ShaderGraph {
        version: shader_graph::SG_VERSION,
        kind: SgKind::Surface,
        name: "потребитель".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            crate::shader_graph::SgNode::new(10, [0.0, 0.0], SgNodeKind::WorldPos),
            crate::shader_graph::SgNode::new(
                11,
                [0.0, 0.0],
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
            ),
            crate::shader_graph::SgNode::new(1, [0.0, 0.0], SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            crate::shader_graph::SgEdge {
                from_node: 10,
                from_port: 0,
                to_node: 11,
                to_port: 0,
            },
            crate::shader_graph::SgEdge {
                from_node: 11,
                from_port: 0,
                to_node: 1,
                to_port: 0,
            },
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
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    };
    let mut map = FnMap(std::collections::HashMap::new());
    map.0.insert(
        (77, "shader_graphs/functions/tint.gsf".to_string()),
        tint_fn(),
    );
    let src = fragment_source_export(crate::shader_graph::MESH_WGSL, &g_src, &map).unwrap();
    assert!(src.contains("fn sg_fn_tint(c: vec3f) -> vec3f {"));

    // Импорт: вызов и тело функции восстанавливаются.
    let (back, fns) = wgsl_to_graph_full(&src).unwrap();
    assert_eq!(fns.len(), 1, "одно тело функции");
    assert_eq!(fns[0].kind, SgKind::Function);
    assert_eq!(fns[0].name, "tint");
    assert!(fns[0].nodes.iter().any(|n| matches!(
        n.kind,
        SgNodeKind::FunctionInput { ref name, .. } if name == "c"
    )));
    let call = back
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::FunctionCall { .. }))
        .expect("вызов функции восстановлен");
    match &call.kind {
        SgNodeKind::FunctionCall {
            name,
            uid,
            path,
            args,
            rets,
        } => {
            assert_eq!(name, "tint");
            assert_eq!(*uid, 0, "uid ставит прикладной слой");
            assert_eq!(path, "fn:tint");
            assert_eq!(args[0].name, "c");
            assert_eq!(args[0].ty, "vec3f");
            // Имя одиночного выхода в коде не живёт — при импорте «out».
            assert_eq!(rets[0].name, "out");
            assert_eq!(rets[0].ty, "vec3f");
        }
        _ => unreachable!(),
    }
    // Рёбра: WorldPos → вызов → альбедо выхода.
    assert!(back
        .edges
        .iter()
        .any(|e| e.from_node == 10 && e.to_node == call.id));
    let out = back
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::SurfaceOutput))
        .unwrap();
    assert!(back
        .edges
        .iter()
        .any(|e| e.from_node == call.id && e.to_node == out.id));
}

/// Reflection-проба в свёрнутом подграфе общей .gsf с двумя родителями:
/// params6.w протягивается через DAG, а импорт не создаёт скрытый пин.
#[test]
fn reflection_probe_nested_dag_gsf_roundtrip() {
    use crate::shader_graph::{validate_wgsl, FnMap, SgFnPin};

    fn inputs() -> Vec<SgFnPin> {
        [
            ("world", "vec3f", "vec3f(0.0)"),
            ("normal", "vec3f", "vec3f(0.0, 1.0, 0.0)"),
            ("view", "vec3f", "vec3f(0.0, 0.0, 1.0)"),
            ("roughness", "f32", "0.5"),
        ]
        .into_iter()
        .map(|(name, ty, default)| SgFnPin {
            name: name.into(),
            ty: ty.into(),
            default: default.into(),
        })
        .collect()
    }
    fn output() -> SgFnPin {
        SgFnPin {
            name: "radiance".into(),
            ty: "vec3f".into(),
            default: String::new(),
        }
    }
    fn reflection_gsf(name: &str, inner: Option<(u64, &str)>) -> ShaderGraph {
        let pins = inputs();
        let mut g = ShaderGraph::new_function(name);
        g.nodes = pins
            .iter()
            .enumerate()
            .map(|(i, p)| {
                n(
                    i as u64 + 1,
                    0.0,
                    0.0,
                    SgNodeKind::FunctionInput {
                        name: p.name.clone(),
                        ty: p.ty.clone(),
                        default: p.default.clone(),
                    },
                )
            })
            .collect();
        let value_kind = match inner {
            Some((uid, inner_name)) => SgNodeKind::FunctionCall {
                name: inner_name.into(),
                uid,
                path: format!("shader_graphs/functions/{inner_name}.gsf"),
                args: pins,
                rets: vec![output()],
            },
            None => SgNodeKind::SampleReflectionProbe,
        };
        g.nodes.push(n(5, 0.0, 0.0, value_kind));
        g.nodes.push(n(
            6,
            0.0,
            0.0,
            SgNodeKind::FunctionOutput {
                outputs: vec![output()],
            },
        ));
        g.edges = (0..4u32).map(|p| e(u64::from(p) + 1, 0, 5, p)).collect();
        g.edges.push(e(5, 0, 6, 0));
        if inner.is_none() {
            shader_graph::collapse(&mut g, &[5], "probe").expect("probe сворачивается");
        }
        g
    }

    let mut root = ShaderGraph::new_surface("вложенная reflection-функция");
    root.nodes = vec![
        n(0, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        n(
            10,
            0.0,
            0.0,
            SgNodeKind::FunctionCall {
                name: "reflection_outer".into(),
                uid: 79,
                path: "shader_graphs/functions/reflection_outer.gsf".into(),
                args: inputs(),
                rets: vec![output()],
            },
        ),
        n(
            11,
            0.0,
            0.0,
            SgNodeKind::FunctionCall {
                name: "reflection_outer_b".into(),
                uid: 80,
                path: "shader_graphs/functions/reflection_outer_b.gsf".into(),
                args: inputs(),
                rets: vec![output()],
            },
        ),
        n(12, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
        n(13, 0.0, 0.0, SgNodeKind::Add),
        n(20, 0.0, 0.0, SgNodeKind::WorldPos),
        n(21, 0.0, 0.0, SgNodeKind::Normal),
        n(22, 0.0, 0.0, SgNodeKind::ViewDirection),
        n(23, 0.0, 0.0, SgNodeKind::ObjectRoughness),
    ];
    root.edges = vec![
        e(20, 0, 10, 0),
        e(21, 0, 10, 1),
        e(22, 0, 10, 2),
        e(23, 0, 10, 3),
        e(20, 0, 11, 0),
        e(21, 0, 11, 1),
        e(22, 0, 11, 2),
        e(23, 0, 11, 3),
        e(10, 0, 13, 0),
        e(11, 0, 13, 1),
        e(13, 0, 0, 3),
        e(12, 0, 0, 5),
    ];
    let mut map = FnMap(std::collections::HashMap::new());
    map.0.insert(
        (
            78,
            "shader_graphs/functions/reflection_inner.gsf".to_string(),
        ),
        reflection_gsf("reflection_inner", None),
    );
    map.0.insert(
        (
            79,
            "shader_graphs/functions/reflection_outer.gsf".to_string(),
        ),
        reflection_gsf("reflection_outer", Some((78, "reflection_inner"))),
    );
    map.0.insert(
        (
            80,
            "shader_graphs/functions/reflection_outer_b.gsf".to_string(),
        ),
        reflection_gsf("reflection_outer_b", Some((78, "reflection_inner"))),
    );
    let src = fragment_source_export(crate::shader_graph::MESH_WGSL, &root, &map).unwrap();
    validate_wgsl(&src).unwrap();
    assert_eq!(
        src.matches("sg_fn_reflection_inner(sg1_0, sg2_0, sg3_0, sg4_0, sg_object_params6w)")
            .count(),
        2,
        "оба родителя передают скрытый параметр общему helper"
    );
    assert!(
        src.contains("sg_fn_reflection_outer(sg20_0, sg21_0, sg22_0, sg23_0, object.params6.w)")
    );
    assert!(
        src.contains("sg_fn_reflection_outer_b(sg20_0, sg21_0, sg22_0, sg23_0, object.params6.w)")
    );

    let (back, fns) = wgsl_to_graph_full(&src).unwrap();
    assert_eq!(fns.len(), 3);
    for f in &fns {
        assert!(f.nodes.iter().all(|node| {
            !matches!(&node.kind, SgNodeKind::FunctionInput { name, .. }
                if name == shader_graph::SG_FN_OBJECT_PARAMS6W)
        }));
        assert!(f.nodes.iter().all(|node| {
            !matches!(&node.kind, SgNodeKind::FunctionCall { args, .. } if args.len() != 4)
        }));
    }
    let mut imported_map = FnMap(std::collections::HashMap::new());
    for f in fns {
        imported_map
            .0
            .insert((0, format!("fn:{}", f.name)), f.clone());
    }
    let regenerated =
        fragment_source_export(crate::shader_graph::MESH_WGSL, &back, &imported_map).unwrap();
    validate_wgsl(&regenerated).unwrap();
    assert_eq!(sorted_norm(&src), sorted_norm(&regenerated));
}

/// Экспорт .wgsl (SG14c) с вызовами функций: тела fn едут в экспорт
/// любого класса (post/compute), а не только surface; константы
/// инлайнятся литералами (сырой шейдер живёт без страницы sg_params);
/// модули валидны.
#[test]
fn sg19_export_post_compute_includes_fn_defs() {
    use crate::shader_graph::{FnMap, SgFnPin};
    let mut m = FnMap(std::collections::HashMap::new());
    m.0.insert(
        (77, "shader_graphs/functions/tint.gsf".to_string()),
        tint_fn(),
    );
    let call = crate::shader_graph::SgNode::new(
        12,
        [0.0, 0.0],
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
    );
    // Post: const → tint → PostOutput.
    let post = ShaderGraph {
        version: shader_graph::SG_VERSION,
        kind: SgKind::Post,
        name: "пост-экспорт".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            crate::shader_graph::SgNode::new(1, [0.0, 0.0], SgNodeKind::PostOutput),
            crate::shader_graph::SgNode::new(
                11,
                [0.0, 0.0],
                SgNodeKind::ConstantColor {
                    value: [0.4, 0.5, 0.6],
                },
            ),
            call,
        ],
        edges: vec![
            crate::shader_graph::SgEdge {
                from_node: 11,
                from_port: 0,
                to_node: 12,
                to_port: 0,
            },
            crate::shader_graph::SgEdge {
                from_node: 12,
                from_port: 0,
                to_node: 1,
                to_port: 0,
            },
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
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source_export(crate::shader_graph::POST_WGSL, &post, &m).unwrap();
    assert!(
        src.contains("fn sg_fn_tint(c: vec3f) -> vec3f {"),
        "тело fn в пост-экспорте: {src}"
    );
    assert!(
        src.contains("sg_fn_tint(vec3f("),
        "константа инлайнится в аргумент вызова: {src}"
    );
    crate::shader_graph::validate_wgsl(&src).unwrap();

    // Compute: const → tint → (xyz, 1) → ComputeOutput.
    let mut comp = post.clone();
    comp.kind = SgKind::Compute;
    comp.name = "compute-экспорт".into();
    comp.nodes[0].kind = SgNodeKind::ComputeOutput;
    comp.nodes.push(crate::shader_graph::SgNode::new(
        13,
        [0.0, 0.0],
        SgNodeKind::SplitVec3,
    ));
    comp.nodes.push(crate::shader_graph::SgNode::new(
        14,
        [0.0, 0.0],
        SgNodeKind::CombineVec4,
    ));
    comp.nodes.push(crate::shader_graph::SgNode::new(
        15,
        [0.0, 0.0],
        SgNodeKind::ConstantScalar { value: 1.0 },
    ));
    comp.edges = vec![
        crate::shader_graph::SgEdge {
            from_node: 11,
            from_port: 0,
            to_node: 12,
            to_port: 0,
        },
        crate::shader_graph::SgEdge {
            from_node: 12,
            from_port: 0,
            to_node: 13,
            to_port: 0,
        },
        crate::shader_graph::SgEdge {
            from_node: 13,
            from_port: 0,
            to_node: 14,
            to_port: 0,
        },
        crate::shader_graph::SgEdge {
            from_node: 13,
            from_port: 1,
            to_node: 14,
            to_port: 1,
        },
        crate::shader_graph::SgEdge {
            from_node: 13,
            from_port: 2,
            to_node: 14,
            to_port: 2,
        },
        crate::shader_graph::SgEdge {
            from_node: 15,
            from_port: 0,
            to_node: 14,
            to_port: 3,
        },
        crate::shader_graph::SgEdge {
            from_node: 14,
            from_port: 0,
            to_node: 1,
            to_port: 0,
        },
    ];
    let src = fragment_source_export(crate::shader_graph::COMPUTE_WGSL, &comp, &m).unwrap();
    assert!(
        src.contains("fn sg_fn_tint(c: vec3f) -> vec3f {"),
        "тело fn в compute-экспорте: {src}"
    );
    crate::shader_graph::validate_wgsl(&src).unwrap();
}

/// Roundtrip вложенности: цикл внутри тела .gsf экспортируется и
/// импортируется обратно Loop-нодой функции — паттерн «внутренний
/// цикл через функцию» восстанавливается, а не только эмитится.
#[test]
fn sg19_function_with_loop_roundtrip() {
    use crate::shader_graph::{FnMap, SgFnPin};
    // sum_to(n) = Σ index — внутренний цикл, count = аргумент fn.
    let f = ShaderGraph {
        version: shader_graph::SG_VERSION,
        kind: SgKind::Function,
        name: "sum_to".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            crate::shader_graph::SgNode::new(
                1,
                [0.0, 0.0],
                SgNodeKind::FunctionInput {
                    name: "n".into(),
                    ty: "f32".into(),
                    default: "0.0".into(),
                },
            ),
            crate::shader_graph::SgNode::new(
                2,
                [0.0, 0.0],
                SgNodeKind::RepeatCore {
                    fold: crate::shader_graph::SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            crate::shader_graph::SgNode::new(
                3,
                [0.0, 0.0],
                SgNodeKind::ConstantScalar { value: 0.0 },
            ),
            crate::shader_graph::SgNode::new(
                4,
                [0.0, 0.0],
                SgNodeKind::FunctionOutput {
                    outputs: vec![SgFnPin {
                        name: "s".into(),
                        ty: "f32".into(),
                        default: String::new(),
                    }],
                },
            ),
        ],
        edges: vec![
            crate::shader_graph::SgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            },
            crate::shader_graph::SgEdge {
                from_node: 3,
                from_port: 0,
                to_node: 2,
                to_port: 1,
            },
            crate::shader_graph::SgEdge {
                from_node: 2,
                from_port: 1,
                to_node: 2,
                to_port: 2,
            },
            crate::shader_graph::SgEdge {
                from_node: 2,
                from_port: 0,
                to_node: 4,
                to_port: 0,
            },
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
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    };
    // Потребитель: const → sum_to → emissive.
    let g = ShaderGraph {
        version: shader_graph::SG_VERSION,
        kind: SgKind::Surface,
        name: "потребитель".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            crate::shader_graph::SgNode::new(1, [0.0, 0.0], SgNodeKind::SurfaceOutput),
            crate::shader_graph::SgNode::new(
                11,
                [0.0, 0.0],
                SgNodeKind::ConstantScalar { value: 4.0 },
            ),
            crate::shader_graph::SgNode::new(
                12,
                [0.0, 0.0],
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
            ),
        ],
        edges: vec![
            crate::shader_graph::SgEdge {
                from_node: 11,
                from_port: 0,
                to_node: 12,
                to_port: 0,
            },
            crate::shader_graph::SgEdge {
                from_node: 12,
                from_port: 0,
                to_node: 1,
                to_port: 3,
            },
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
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    };
    let mut m = FnMap(std::collections::HashMap::new());
    m.0.insert((90, "shader_graphs/functions/sum_to.gsf".to_string()), f);
    let src = fragment_source_export(crate::shader_graph::MESH_WGSL, &g, &m).unwrap();
    assert_eq!(
        src.matches("for (var sg").count(),
        1,
        "внутренний for в теле fn: {src}"
    );
    // Импорт: тело fn восстанавливается с Loop-нодой.
    let (back, fns) = wgsl_to_graph_full(&src).unwrap();
    let rf = fns
        .iter()
        .find(|f| f.name == "sum_to")
        .expect("fn восстановлена");
    assert!(
        rf.nodes
            .iter()
            .any(|n| matches!(n.kind, SgNodeKind::RepeatInput { .. })),
        "цикл в теле восстановленной fn: {rf:?}"
    );
    assert!(
        rf.nodes
            .iter()
            .any(|n| matches!(n.kind, SgNodeKind::FunctionInput { .. })),
        "аргумент fn восстановлен: {rf:?}"
    );
    // Regen: повторный экспорт восстановленного графа валиден
    // (вызов импортёра ставит путь-заглушку «fn:sum_to», uid 0).
    let mut m2 = FnMap(std::collections::HashMap::new());
    m2.0.insert((0u64, "fn:sum_to".to_string()), rf.clone());
    let regen = fragment_source_export(crate::shader_graph::MESH_WGSL, &back, &m2).unwrap();
    crate::shader_graph::validate_wgsl(&regen).unwrap();
}

/// SG12-v2: прямая вложенность loop-in-loop в одном графе переживает
/// roundtrip экспорт→импорт: две Loop-ноды, out внутреннего — телом
/// внешнего (парсер тела цикла рекурсивен).
#[test]
fn sg12_v2_nested_loop_roundtrip() {
    let g = ShaderGraph {
        version: shader_graph::SG_VERSION,
        kind: SgKind::Surface,
        name: "вложенный roundtrip".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            crate::shader_graph::SgNode::new(
                1,
                [0.0, 0.0],
                SgNodeKind::ConstantScalar { value: 2.0 },
            ),
            crate::shader_graph::SgNode::new(
                2,
                [0.0, 0.0],
                SgNodeKind::RepeatCore {
                    fold: crate::shader_graph::SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            crate::shader_graph::SgNode::new(
                3,
                [0.0, 0.0],
                SgNodeKind::RepeatCore {
                    fold: crate::shader_graph::SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            crate::shader_graph::SgNode::new(
                4,
                [0.0, 0.0],
                SgNodeKind::ConstantColor {
                    value: [0.0, 0.0, 0.0],
                },
            ),
            crate::shader_graph::SgNode::new(5, [0.0, 0.0], SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            crate::shader_graph::SgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            },
            crate::shader_graph::SgEdge {
                from_node: 4,
                from_port: 0,
                to_node: 2,
                to_port: 1,
            },
            crate::shader_graph::SgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 3,
                to_port: 0,
            },
            crate::shader_graph::SgEdge {
                from_node: 4,
                from_port: 0,
                to_node: 3,
                to_port: 1,
            },
            crate::shader_graph::SgEdge {
                from_node: 4,
                from_port: 0,
                to_node: 3,
                to_port: 2,
            },
            crate::shader_graph::SgEdge {
                from_node: 3,
                from_port: 0,
                to_node: 2,
                to_port: 2,
            },
            crate::shader_graph::SgEdge {
                from_node: 2,
                from_port: 0,
                to_node: 5,
                to_port: 3,
            },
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
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    };
    let src = fragment_source_export(
        crate::shader_graph::MESH_WGSL,
        &g,
        &crate::shader_graph::FnMap(std::collections::HashMap::new()),
    )
    .unwrap();
    assert_eq!(
        src.matches("for (var sg").count(),
        2,
        "два for в экспорте: {src}"
    );
    crate::shader_graph::validate_wgsl(&src).unwrap();
    let (back, fns) = wgsl_to_graph_full(&src).unwrap();
    assert!(fns.is_empty(), "функций нет: {fns:?}");
    let loops: Vec<u64> = back
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, SgNodeKind::RepeatInput { .. }))
        .map(|n| n.id)
        .collect();
    assert_eq!(loops.len(), 2, "две Repeat-зоны восстановлены: {back:?}");
    let output_of = |zone| {
        back.nodes
            .iter()
            .find(|n| {
                matches!(n.kind, SgNodeKind::RepeatOutput { .. })
                    && n.kind.repeat_zone() == Some(zone)
            })
            .map(|n| n.id)
            .expect("Repeat Output")
    };
    let (inner, outer) = (output_of(3), output_of(2));
    let fold = back
        .nodes
        .iter()
        .find(|n| {
            matches!(n.kind, SgNodeKind::Add)
                && back
                    .edges
                    .iter()
                    .any(|e| e.from_node == inner && e.to_node == n.id && e.to_port == 1)
        })
        .map(|n| n.id)
        .expect("Result внутреннего идёт во внешний Add");
    assert!(back
        .edges
        .iter()
        .any(|e| e.from_node == fold && e.from_port == 0 && e.to_node == outer && e.to_port == 0));
    // Regen: повторный экспорт восстановленного графа валиден.
    let regen = fragment_source_export(
        crate::shader_graph::MESH_WGSL,
        &back,
        &crate::shader_graph::FnMap(std::collections::HashMap::new()),
    )
    .unwrap();
    assert_eq!(regen.matches("for (var sg").count(), 2, "regen: {regen}");
    crate::shader_graph::validate_wgsl(&regen).unwrap();
}

/// Резолвер функций из библиотеки репозитория (SG19, дублирует хелпер
/// shader_graph::tests — модули тестов изолированы).
fn repo_fn_map() -> crate::shader_graph::FnMap {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join("assets/shader_graphs/functions");
    let mut map = std::collections::HashMap::new();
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
            map.insert((0u64, format!("fn:{}", g.name)), g);
        }
    }
    crate::shader_graph::FnMap(map)
}

/// Ветвление (if/else): генераторный `var sg{id}_0` + if/else + присваивания
/// импортируется обратно в ноду Branch; регенерация байт-в-байт после
/// нормализации (вложенная форма — в общем repo-round-trip и asset-тесте).
#[test]
fn branch_surface_roundtrip() {
    use crate::shader_graph::{SgMipMode, SgNormalSpace, SgTexType};
    let mut g = ShaderGraph::new_surface("branch rt");
    g.nodes = vec![
        sgn(
            1,
            SgNodeKind::SampleTexture {
                mip: SgMipMode::Standard,
                ty: SgTexType::Default,
                space: SgNormalSpace::Tangent,
            },
        ),
        sgn(
            2,
            SgNodeKind::SampleTexture {
                mip: SgMipMode::Lod,
                ty: SgTexType::Default,
                space: SgNormalSpace::Tangent,
            },
        ),
        sgn(3, SgNodeKind::ConstantScalar { value: 0.0 }),
        sgn(4, SgNodeKind::Time),
        sgn(5, SgNodeKind::ConstantScalar { value: 0.5 }),
        sgn(6, SgNodeKind::Compare { op: SgCmp::Less }),
        sgn(7, SgNodeKind::Branch),
        sgn(8, SgNodeKind::SurfaceOutput),
    ];
    g.edges = vec![
        sge(1, 0, 7, 1),
        sge(2, 0, 7, 2),
        sge(3, 0, 2, 2),
        sge(4, 0, 6, 0),
        sge(5, 0, 6, 1),
        sge(6, 0, 7, 0),
        sge(7, 0, 8, 0),
    ];
    let (tpl, _) = shader_graph::template_for(SgKind::Surface).unwrap();
    let src = fragment_source_export(tpl, &g, &crate::shader_graph::NoFnSource).unwrap();
    let imported = wgsl_to_graph(&src).unwrap_or_else(|e| panic!("{e}\n{src}"));
    assert!(imported
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::Branch)));
    let back = fragment_source_export(tpl, &imported, &crate::shader_graph::NoFnSource).unwrap();
    assert_eq!(sorted_norm(&src), sorted_norm(&back));
}

fn sgn(id: u64, kind: SgNodeKind) -> SgNode {
    SgNode::new(id, [0.0, 0.0], kind)
}

fn sge(from_node: u64, from_port: u32, to_node: u64, to_port: u32) -> SgEdge {
    SgEdge {
        from_node,
        from_port,
        to_node,
        to_port,
    }
}

/// Ветвление внутри тела RepeatCore: parse_loop распознаёт
/// `var sg{id}_0: T;` и восстанавливает Branch; регенерация байт-в-байт.
#[test]
fn branch_inside_loop_roundtrip() {
    use crate::shader_graph::{SgFold, SgMipMode, SgNormalSpace, SgTexType};
    let mut g = ShaderGraph::new_surface("branch in loop rt");
    g.nodes = vec![
        sgn(1, SgNodeKind::Time),
        sgn(3, SgNodeKind::ConstantScalar { value: 0.5 }),
        sgn(4, SgNodeKind::Compare { op: SgCmp::Less }),
        sgn(
            5,
            SgNodeKind::SampleTexture {
                mip: SgMipMode::Standard,
                ty: SgTexType::Default,
                space: SgNormalSpace::Tangent,
            },
        ),
        sgn(
            6,
            SgNodeKind::ConstantColor {
                value: [0.0, 0.0, 1.0],
            },
        ),
        sgn(7, SgNodeKind::Branch),
        sgn(8, SgNodeKind::ConstantScalar { value: 3.0 }),
        sgn(
            30,
            SgNodeKind::ConstantColor {
                value: [0.0, 0.0, 0.0],
            },
        ),
        sgn(
            31,
            SgNodeKind::RepeatCore {
                fold: SgFold::Add,
                accs: 1,
                breakable: false,
            },
        ),
        sgn(9, SgNodeKind::SurfaceOutput),
    ];
    g.edges = vec![
        sge(1, 0, 4, 0),
        sge(3, 0, 4, 1),
        sge(4, 0, 7, 0),
        sge(5, 0, 7, 1),
        sge(6, 0, 7, 2),
        sge(8, 0, 31, 0),
        sge(30, 0, 31, 1),
        sge(7, 0, 31, 2),
        sge(31, 0, 9, 0),
    ];
    let (tpl, _) = shader_graph::template_for(SgKind::Surface).unwrap();
    let src = fragment_source_export(tpl, &g, &crate::shader_graph::NoFnSource).unwrap();
    let imported = wgsl_to_graph(&src).unwrap_or_else(|e| panic!("{e}\n{src}"));
    assert!(imported
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::Branch)));
    // Наружу RepeatCore не выходит: публичная форма — Repeat Input/Output.
    assert!(imported
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::RepeatInput { .. })));
    let back = fragment_source_export(tpl, &imported, &crate::shader_graph::NoFnSource).unwrap();
    assert_eq!(sorted_norm(&src), sorted_norm(&back));
}

#[test]
fn spom_import_old_surface_preserves_neutral_optional_sockets() {
    let graph = ShaderGraph::new_surface("legacy surface");
    let (template, _) = shader_graph::template_for(graph.kind).unwrap();
    let source = fragment_source_export(template, &graph, &shader_graph::NoFnSource).unwrap();
    assert!(!source.starts_with(shader_graph::SG_EXPORT_HEADER));
    let imported = wgsl_to_graph(&source).unwrap();
    let out = imported.nodes.iter().find(|n| matches!(n.kind, SgNodeKind::SurfaceOutput)).unwrap();
    assert_eq!(out.kind.inputs().len(), 16);
    assert!(!out.defaults.keys().any(|name| name.starts_with("relief_")));
    assert!(!imported.edges.iter().any(|e| e.to_node == out.id && e.to_port >= 13));
    assert_eq!(source, fragment_source_export(template, &imported, &shader_graph::NoFnSource).unwrap());
}

#[test]
fn spom_tagged_export_reimports_relief_and_rejects_tampered_body() {
    let mut graph = ShaderGraph::from_gsg_str(r#"version: 3
kind: surface
name: SPOM roundtrip
nodes:
  - {id: 1, kind: surface-output, pos: [0, 0]}
  - {id: 2, kind: spom, pos: [0, 0], defaults: {height_channel: '3.0'}}
  - {id: 3, kind: texture-asset-2d, path: textures/test_height.png, role: material-data, pos: [0, 0]}
edges:
  - {from_node: 3, from_port: 0, to_node: 2, to_port: 0}
  - {from_node: 2, from_port: 2, to_node: 1, to_port: 13}
  - {from_node: 2, from_port: 3, to_node: 1, to_port: 14}
  - {from_node: 2, from_port: 4, to_node: 1, to_port: 15}
"#).unwrap();
    let (template, _) = shader_graph::template_for(graph.kind).unwrap();
    let export = |g: &ShaderGraph| fragment_source_export(template, g, &shader_graph::NoFnSource).unwrap();
    let source = export(&graph);
    assert!(source.starts_with(shader_graph::SG_EXPORT_HEADER));
    let imported = wgsl_to_graph(&source).unwrap();
    assert_eq!(graph.edges, imported.edges);
    assert_eq!(source, export(&imported));
    let tampered = source.replace("let sg_relief_visibility = sg2_4;", "let sg_relief_visibility = 1.0;");
    assert_ne!(source, tampered);
    assert!(wgsl_to_graph(&tampered).is_err());

    // Even non-SPOM graphs may wire a relief socket or edit its default.
    graph.nodes.truncate(1);
    graph.edges.clear();
    graph.nodes[0].defaults.insert("relief_depth_offset".into(), "0.025".into());
    let source = export(&graph);
    assert!(source.starts_with(shader_graph::SG_EXPORT_HEADER));
    let imported = wgsl_to_graph(&source).unwrap();
    assert_eq!(imported.nodes[0].defaults, graph.nodes[0].defaults);
    assert_eq!(source, export(&imported));
}
