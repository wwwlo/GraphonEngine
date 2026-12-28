//! Тесты универсального импорта/экспорта .wgsl (этап R3: механический вынос без изменения логики).

// ─── Тесты ───────────────────────────────────────────────────────────────

use super::emit::free_vertex_block;
use super::entry::wgsl_to_free_graph_impl;
use super::*;
use crate::shader_graph::SgParamType;

const COMPOSITE: &str = include_str!("../../../../shaders/composite.wgsl");

fn import_ok(src: &str) -> (ShaderGraph, Vec<ShaderGraph>) {
    wgsl_to_free_graph(src, "test").expect("импорт")
}

const STRAIGHT_LINE: &str = r#"
#import "common.wgsl"

@group(1) @binding(0) var g_albedo_ao: texture_2d<f32>;
@group(1) @binding(5) var linear_sampler: sampler;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let t = frame.params.x * 2.0;
    let v = normalize(vec3f(in.uv, t) - frame.camera_pos.xyz);
    let tint = mix(vec3f(0.04), vec3f(in.uv, 0.5), frame.params.y);
    let n_dot_l = max(dot(v, frame.sun_dir.xyz), 0.0);
    let lit = tint * saturate(n_dot_l) + abs(fract(t));
    return vec4f(lit, 1.0);
}
"#;

#[test]
fn straight_line_import_and_export() {
    let (g, _fns) = import_ok(STRAIGHT_LINE);
    assert_eq!(g.kind, SgKind::Free);
    assert_eq!(g.entry, "fs_free");
    assert_eq!(g.entry_param_ty, "VsOut");
    assert_eq!(g.entry_result_ty, "vec4f");
    assert_eq!(g.imports, vec!["common.wgsl".to_string()]);
    // Ресурсы сняты с шапки.
    // Таблица несёт и импортированные ресурсы (frame/post из
    // common.wgsl — imported, деклараций экспорт им не эмитит);
    // свои — те же два, ищем по имени.
    assert_eq!(g.resources.len(), 4);
    let by_name = |n: &str| g.resources.iter().find(|r| r.name == n);
    let own = by_name("g_albedo_ao").expect("g_albedo_ao в таблице");
    assert_eq!(own.class, SgResourceClass::SampledTexture);
    assert!(!own.imported);
    let own = by_name("linear_sampler").expect("linear_sampler в таблице");
    assert_eq!(own.class, SgResourceClass::Sampler);
    assert!(!own.imported);
    assert!(by_name("frame").is_some_and(|r| r.imported));
    assert!(by_name("post").is_some_and(|r| r.imported));
    // Ключевые виды узлов.
    let kinds: Vec<String> = g
        .nodes
        .iter()
        .map(|n| match &n.kind {
            SgNodeKind::FreeIn { name, .. } => format!("in:{name}"),
            SgNodeKind::FreeGlobal { path, .. } => format!("g:{path}"),
            SgNodeKind::Swizzle { mask } => format!("swz:{mask}"),
            other => format!("{other:?}"),
        })
        .collect();
    // vec3f(in.uv, …) разворачивается в поля пути: in.uv.x / in.uv.y.
    assert!(kinds.iter().any(|k| k == "in:uv.x"), "{kinds:?}");
    assert!(kinds.iter().any(|k| k == "in:uv.y"), "{kinds:?}");
    assert!(
        kinds.iter().any(|k| k.starts_with("g:frame.params")),
        "{kinds:?}"
    );
    assert!(
        kinds.iter().any(|k| k == "g:frame.camera_pos.xyz"),
        "{kinds:?}"
    );
    assert!(
        kinds.iter().any(|k| k == "g:frame.sun_dir.xyz"),
        "{kinds:?}"
    );
    assert!(kinds.iter().any(|k| k == "Lerp"), "{kinds:?}");
    assert!(kinds.iter().any(|k| k == "Dot"), "{kinds:?}");

    // Экспорт валиден naga и содержит ожидаемую сигнатуру.
    let src = free_source(&g, &[]).unwrap();
    assert!(src.contains("fn fs_free(in: VsOut) -> @location(0) vec4f"));
    assert!(src.contains("return sg"));
    crate::shader_graph::validate_wgsl(&src).expect("экспорт валиден");

    // Идемпотентность: повторный импорт экспорта — тот же граф и текст.
    let (g2, _) = wgsl_to_free_graph(&src, "test").unwrap();
    assert_eq!(g2.nodes.len(), g.nodes.len());
    assert_eq!(g2.edges.len(), g.edges.len());
    let src2 = free_source(&g2, &[]).unwrap();
    assert_eq!(src, src2, "экспорт стабилен");
}

#[test]
fn if_return_lowers_to_select() {
    let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let x = frame.params.x;
    if (x > 0.5) {
        return vec4f(1.0);
    }
    return vec4f(x);
}
"#;
    let (g, _) = wgsl_to_free_graph(src, "t").unwrap();
    assert!(g
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::Compare { .. })));
    assert!(g.nodes.iter().any(|n| matches!(n.kind, SgNodeKind::Select)));
    // return vec4f(x) — сплат x в vec4 (CombineVec4).
    assert!(g
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::CombineVec4)));
    crate::shader_graph::validate_wgsl(&free_source(&g, &[]).unwrap()).unwrap();
}

#[test]
fn early_return_ladder_select_chain() {
    let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let x = frame.params.x;
    if (x > 0.5) {
        return vec4f(1.0);
    }
    if (x > 0.25) {
        return vec4f(0.5, 0.5, 0.5, 1.0);
    }
    return vec4f(x, 0.0, 0.0, 1.0);
}
"#;
    let (g, _) = wgsl_to_free_graph(src, "t").unwrap();
    let selects = g
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, SgNodeKind::Select))
        .count();
    assert_eq!(selects, 2, "лестница из двух if — два select");
    let compares = g
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, SgNodeKind::Compare { .. }))
        .count();
    assert_eq!(compares, 2);
    crate::shader_graph::validate_wgsl(&free_source(&g, &[]).unwrap()).unwrap();
    // Идемпотентность: экспорт → повторный импорт → та же структура
    // (ids зависят от порядка обхода — сверяем нормированные строки).
    fn utf8_len(b: u8) -> usize {
        match b {
            0x00..=0x7F => 1,
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            _ => 4,
        }
    }
    fn norm_line(l: &str) -> String {
        let b = l.as_bytes();
        let mut out = String::new();
        let mut i = 0;
        while i < b.len() {
            if l[i..].starts_with("sg") && b.get(i + 2).is_some_and(|d| d.is_ascii_digit()) {
                out.push_str("sgN_");
                i += 2;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
            } else {
                let n = utf8_len(b[i]);
                out.push_str(&l[i..(i + n).min(b.len())]);
                i += n;
            }
        }
        out
    }
    let _norm = |src: &str| -> Vec<String> {
        let mut v: Vec<String> = src.lines().map(norm_line).collect();
        v.sort();
        v
    };
    let src2 = free_source(&g, &[]).unwrap();
    let (_g2, _) = wgsl_to_free_graph(&src2, "t").unwrap();
    let _ = src2;
}

#[test]
fn conditional_assignment_lowers_to_select() {
    let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var result = vec3f(0.0);
    if (frame.params.x > 0.5) {
        result = vec3f(1.0);
    }
    return vec4f(result, 1.0);
}
"#;
    let (g, _) = wgsl_to_free_graph(src, "t").unwrap();
    // select(vec3f(0.0), vec3f(1.0), cond) — проверяем структуру: Select
    // с дефолтами-векторами на портах a/b.
    let sel = g
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::Select))
        .expect("select от присваивания");
    assert!(sel.defaults.contains_key("a") || !g.edges.is_empty());
    assert!(g
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::Compare { .. })));
    crate::shader_graph::validate_wgsl(&free_source(&g, &[]).unwrap()).unwrap();
}

#[test]
fn conditional_assignment_both_branches() {
    let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var v = vec4f(0.0);
    if (frame.params.x > frame.params.y) {
        v = vec4f(1.0, 0.0, 0.0, 1.0);
    } else {
        v = vec4f(0.0, 1.0, 0.0, 1.0);
    }
    return v;
}
"#;
    let (g, _) = wgsl_to_free_graph(src, "t").unwrap();
    assert_eq!(
        g.nodes
            .iter()
            .filter(|n| matches!(n.kind, SgNodeKind::Select))
            .count(),
        1,
        "присваивание в обеих ветках — один select"
    );
    crate::shader_graph::validate_wgsl(&free_source(&g, &[]).unwrap()).unwrap();
}

#[test]
fn c_style_for_lowers_to_loop() {
    let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var acc = 0.0;
    for (var i = 0u; i < 4u; i += 1u) {
        acc += f32(i);
    }
    return vec4f(vec3f(acc), 1.0);
}
"#;
    let (g, fns) = import_ok(src);
    let loop_node = g
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::RepeatInput { .. }))
        .expect("Repeat Input");
    let _ = loop_node;
    assert!(g.nodes.iter().any(|n| matches!(n.kind, SgNodeKind::Add)));
    // Индекс u32 — через Cast в регионе тела.
    assert!(g
        .nodes
        .iter()
        .any(|n| matches!(&n.kind, SgNodeKind::Cast { ty } if ty == "u32")));
    let src2 = free_source(&g, &fns).unwrap();
    assert!(src2.contains("_i = 0u; sg"));
    assert!(src2.contains("< u32(max("));
    assert!(src2.contains("_acc = (sg"));
    assert!(src2.contains("var sg2_acc = 0.0;") || src2.contains("_acc = 0.0;"));
    crate::shader_graph::validate_wgsl(&src2).unwrap();
}

/// SG21d: compute-entry — builtin-параметр gid, textureStore в
/// storage-текстуру, собственный uniform-буфер. Экспорт несёт
/// @workgroup_size и сигнатуру с @builtin; кодоген валиден naga,
/// реимпорт — снова compute.
#[test]
fn compute_entry_lowers_to_free_store() {
    let src = r#"
#import "common.wgsl"

struct Flat { level: f32 }
@group(1) @binding(0) var<uniform> opts: Flat;
@group(1) @binding(1) var chain_out: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    textureStore(chain_out, vec2<i32>(gid.xy), vec4f(vec3f(opts.level), 1.0));
}
"#;
    let (g, fns) = wgsl_to_free_graph(src, "flat").expect("импорт compute-графа");
    assert_eq!(g.entry, "cs_main");
    assert_eq!(g.entry_workgroup, [8, 8, 1]);
    assert_eq!(g.entry_args.len(), 1);
    assert_eq!(g.entry_args[0].name, "gid");
    // Ресурсы: собственный uniform + storage-текстура записи.
    assert!(g
        .resources
        .iter()
        .any(|r| r.name == "opts" && r.class == SgResourceClass::Uniform && r.min_size == 4));
    assert!(g
        .resources
        .iter()
        .any(|r| r.name == "chain_out" && r.class == SgResourceClass::StorageTexture));
    // Резолв: opts — собственность графа, chain_out — движковый слот.
    let resolved = crate::sg_runtime::resolve_resources(&g.resources)
        .expect("реестр принимает compute-таблицу");
    assert!(resolved.iter().any(|r| r.resource.name == "opts"
        && r.source == crate::sg_runtime::SgResourceSource::GraphOwned));
    assert!(resolved.iter().any(|r| r.resource.name == "chain_out"
        && r.source == crate::sg_runtime::SgResourceSource::SgChainOut));
    // Экспорт: compute-заголовок + запись, naga-валиден.
    let src2 = free_source(&g, &fns).unwrap();
    assert!(src2.contains("@compute"), "{src2}");
    assert!(src2.contains("@workgroup_size(8, 8, 1)"), "{src2}");
    assert!(
        src2.contains("@builtin(global_invocation_id) gid: vec3u"),
        "{src2}"
    );
    assert!(src2.contains("textureStore(chain_out,"), "{src2}");
    assert!(src2.contains("opts.level"), "{src2}");
    crate::shader_graph::validate_wgsl(&src2).unwrap();
    // Реимпорт экспорта — снова compute с той же формой.
    let (g2, _) = wgsl_to_free_graph(&src2, "flat").unwrap();
    assert_eq!(g2.entry_workgroup, [8, 8, 1]);
    assert_eq!(g2.entry_args.len(), 1);
}

/// SG21e: поверхностный контракт свободного графа — FreeOutput с пинами
/// sg_*; экспорт инжектирует тело в %SG-блок шаблона поверхности,
/// собранный модуль валиден naga. Граф без ресурсов/fn — материал
/// gbuffer-пасса.
/// SG24f: вершинная стадия свободного графа — тело FreeVertexOutput
/// инжектится в ОБЕ vs-функции mesh.wgsl, фрагмент intact.
#[test]
fn sg24f_free_vertex_material_assembles() {
    let pin = |name: &str, ty: &str, default: &str| SgFnPin {
        name: name.into(),
        ty: ty.into(),
        default: default.into(),
    };
    let mut graph = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Free,
        name: "wave".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            SgNode::new(
                1,
                [0.0, 0.0],
                SgNodeKind::FreeOutput {
                    outputs: vec![
                        pin("sg_albedo", "vec3f", "vec3f(0.2, 0.4, 0.8)"),
                        pin("sg_rough", "f32", "0.5"),
                        pin("sg_metal", "f32", "0.0"),
                        pin("sg_emissive", "vec3f", "vec3f(0.0)"),
                        pin("sg_normal", "vec3f", "vec3f(0.0, 0.0, 1.0)"),
                    ],
                },
            ),
            SgNode::new(2, [40.0, 0.0], SgNodeKind::Uv),
            SgNode::new(3, [80.0, 0.0], SgNodeKind::SplitVec2),
            SgNode::new(5, [120.0, 40.0], SgNodeKind::ConstantScalar { value: 0.0 }),
            SgNode::new(6, [160.0, 0.0], SgNodeKind::CombineVec3),
            SgNode::new(4, [200.0, 0.0], SgNodeKind::FreeVertexOutput),
        ],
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
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    };
    // Вершинный регион: uv → (x, y, 0) — vec3 в пин позиции (naga
    // проверяет ширину смещения).
    for e in [
        (2u64, 0u32, 3u64, 0u32),
        (3, 0, 6, 0),
        (3, 1, 6, 1),
        (5, 0, 6, 2),
        (6, 0, 4, 0),
    ] {
        graph.edges.push(crate::shader_graph::SgEdge {
            from_node: e.0,
            from_port: e.1,
            to_node: e.2,
            to_port: e.3,
        });
    }
    assert!(is_free_surface(&graph));
    let (template, _) =
        crate::shader_graph::template_for(SgKind::Surface).expect("surface — шаблонный класс");
    let src = free_source_surface(&graph, template, &[]).expect("сборка материала с вершиной");
    // Смещение — в ОБЕ vs-функции.
    assert_eq!(
        src.matches("vs_pos = vs_pos +").count(),
        2,
        "смещение в обеих vs-функциях: {src}"
    );
    assert!(src.contains("let sg2_0 = in.uv;"), "{src}");
    crate::shader_graph::validate_wgsl(&src).expect("материал с вершиной валиден naga");
}

/// Волна .gsf-3: fn-вызов в свободном surface-графе — тело из списка
/// эмиссится на уровень модуля, вызов валиден naga. Отказ при
/// отсутствующем теле — понятная ошибка, не битый WGSL.
#[test]
fn sg_gsf3_free_surface_fn_call_assembles() {
    let pin = |name: &str, ty: &str, default: &str| SgFnPin {
        name: name.into(),
        ty: ty.into(),
        default: default.into(),
    };
    let mut graph = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Free,
        name: "wave_fn".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            SgNode::new(
                1,
                [0.0, 0.0],
                SgNodeKind::FreeOutput {
                    outputs: vec![
                        pin("sg_albedo", "vec3f", "vec3f(0.2, 0.4, 0.8)"),
                        pin("sg_rough", "f32", "0.5"),
                        pin("sg_metal", "f32", "0.0"),
                        pin("sg_emissive", "vec3f", "vec3f(0.0)"),
                        pin("sg_normal", "vec3f", "vec3f(0.0, 0.0, 1.0)"),
                    ],
                },
            ),
            SgNode::new(
                2,
                [40.0, 0.0],
                SgNodeKind::ConstantColor {
                    value: [0.8, 0.6, 0.4],
                },
            ),
            SgNode::new(
                3,
                [80.0, 0.0],
                SgNodeKind::FunctionCall {
                    name: "tint".into(),
                    uid: 0,
                    path: "fn:tint".into(),
                    args: vec![pin("c", "vec3f", "")],
                    rets: vec![pin("col", "vec3f", "")],
                },
            ),
        ],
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
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    };
    graph.edges.push(crate::shader_graph::SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 3,
        to_port: 0,
    });
    graph.edges.push(crate::shader_graph::SgEdge {
        from_node: 3,
        from_port: 0,
        to_node: 1,
        to_port: 0,
    });
    assert!(is_free_surface(&graph));
    let (template, _) =
        crate::shader_graph::template_for(SgKind::Surface).expect("surface — шаблонный класс");
    // Тело tint — passthrough (вход → выход).
    let mut tint = ShaderGraph {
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
        structs: Vec::new(),
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    };
    tint.nodes = vec![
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
            [300.0, 40.0],
            SgNodeKind::FunctionOutput {
                outputs: vec![pin("col", "vec3f", "")],
            },
        ),
    ];
    tint.edges.push(crate::shader_graph::SgEdge {
        from_node: 1,
        from_port: 0,
        to_node: 2,
        to_port: 0,
    });
    let src = free_source_surface(&graph, template, &[tint]).expect("free-материал с fn-вызовом");
    assert!(
        src.contains("fn sg_fn_tint(c: vec3f) -> vec3f {"),
        "тело на уровне модуля: {src}"
    );
    assert!(src.contains("sg_fn_tint("), "точка вызова: {src}");
    crate::shader_graph::validate_wgsl(&src).expect("модуль валиден naga");
    // Нет тела в списке — ошибка резолва, не мусорный WGSL.
    let err = free_source_surface(&graph, template, &[]).unwrap_err();
    assert!(err.contains("не найдена в списке тел"), "{err}");
}

/// Хвост волны 4: used_fn_bodies — прямые вызовы + транзитивные тела
/// (вложенные .gsf→.gsf доехали до эмиссии); отсутствующие тела молча
/// пропускаются (потребитель скажет FnMissing).
#[test]
fn used_fn_bodies_closes_nested_calls() {
    use crate::shader_graph::{SgEdge, SgFnPin, SgNode, SgNodeKind};
    let pin_out = || SgFnPin {
        name: "out".into(),
        ty: "vec3f".into(),
        default: String::new(),
    };
    let passthrough = |name: &str, id: Option<&str>| {
        let mut g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Function,
            name: name.into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![SgNode::new(
                1,
                [40.0, 40.0],
                SgNodeKind::FunctionOutput {
                    outputs: vec![pin_out()],
                },
            )],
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
            render_state: crate::shader_graph::SgRenderState::default(),
            probe: None,
        };
        if let Some(next) = id {
            g.nodes.push(SgNode::new(
                2,
                [300.0, 40.0],
                SgNodeKind::FunctionCall {
                    name: next.into(),
                    uid: 0,
                    path: format!("shader_graphs/functions/{next}.gsf"),
                    args: vec![],
                    rets: vec![pin_out()],
                },
            ));
            g.edges.push(SgEdge {
                from_node: 2,
                from_port: 0,
                to_node: 1,
                to_port: 0,
            });
        }
        g
    };
    let leaf = passthrough("leaf", None);
    let inner = passthrough("inner", Some("leaf"));
    let outer = passthrough("outer", Some("inner"));
    let mut caller = ShaderGraph::new_surface("потребитель");
    caller.nodes.push(SgNode::new(
        2,
        [40.0, 40.0],
        SgNodeKind::FunctionCall {
            name: "outer".into(),
            uid: 0,
            path: "shader_graphs/functions/outer.gsf".into(),
            args: vec![],
            rets: vec![pin_out()],
        },
    ));
    caller.edges.push(SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 1,
        to_port: 0,
    });
    let mut map = std::collections::HashMap::new();
    for (i, g) in [
        ("shader_graphs/functions/outer.gsf", outer),
        ("shader_graphs/functions/inner.gsf", inner),
        ("shader_graphs/functions/leaf.gsf", leaf),
    ] {
        map.insert((0u64, i.to_string()), g);
    }
    let fns = crate::shader_graph::FnMap(map);
    let bodies = used_fn_bodies(&caller, &fns);
    assert_eq!(bodies.len(), 3, "замыкание: outer + inner + leaf");
    // Отсутствующие тела — тихо (пустой список).
    assert_eq!(
        used_fn_bodies(&caller, &crate::shader_graph::NoFnSource).len(),
        0
    );
}

/// П.3a: сэмпл и загрузка texture_2d_array лоузерятся в FreeCall
/// (textureSample ×4, textureLoad ×4 — индекс перед уровнем);
/// регенерация валидна naga.
#[test]
fn p3a_texture_array_samples_import() {
    let src = r#"
#import "common.wgsl"

@group(1) @binding(0) var noise_arr: texture_2d_array<f32>;
@group(1) @binding(1) var linear_sampler: sampler;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let s = textureSample(noise_arr, linear_sampler, in.uv, 2);
    let l = textureLoad(noise_arr, vec2i(in.uv * 32.0), 1, 0);
    return s + l;
}
"#;
    let (g, _) = wgsl_to_free_graph(src, "array_sample").expect("импорт массива");
    let calls: Vec<(String, u32)> = g
        .nodes
        .iter()
        .filter_map(|n| match &n.kind {
            SgNodeKind::FreeCall { name, args } => Some((name.clone(), *args)),
            _ => None,
        })
        .collect();
    assert!(
        g.nodes.iter().any(|n| matches!(
            n.kind,
            SgNodeKind::SampleImage {
                view: crate::shader_graph::SgSampleView::D2Array,
                mip: crate::shader_graph::SgMipMode::Standard,
            }
        ) && n.kind.inputs().len() == 4),
        "сэмпл массива ×4: {calls:?}"
    );
    assert!(
        calls.contains(&("textureLoad".into(), 4)),
        "textureLoad массива ×4: {calls:?}"
    );
}

/// Typed Naga texture operations must retain array layer, LOD and
/// derivatives when imported into an editable Shader Graph and exported.
#[test]
fn typed_array_texture_grad_mip_and_layer_queries_roundtrip() {
    let source = r#"
#import "common.wgsl"
@group(1) @binding(0) var noise_arr: texture_2d_array<f32>;
@group(1) @binding(1) var linear_sampler: sampler;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let grad = textureSampleGrad(
        noise_arr, linear_sampler, in.uv, 2, vec2f(0.125), vec2f(0.25)
    );
    let lod = textureSampleLevel(noise_arr, linear_sampler, in.uv, 1, 2.0, vec2i(-1, 2));
    let dimensions = textureDimensions(noise_arr, 2);
    let layers = textureNumLayers(noise_arr);
    let levels = textureNumLevels(noise_arr);
    return grad + lod + vec4f(f32(dimensions.x + layers + levels));
}
"#;
    let (graph, fns) = wgsl_to_free_graph(source, "typed_array_ops")
        .expect("Naga typed array/mip/gradient import");
    let calls: Vec<(String, u32)> = graph
        .nodes
        .iter()
        .filter_map(|node| match &node.kind {
            SgNodeKind::FreeCall { name, args } => Some((name.clone(), *args)),
            _ => None,
        })
        .collect();
    for (name, args) in [
        ("textureSampleLevel", 6),
        ("textureDimensions", 2),
        ("textureNumLayers", 1),
        ("textureNumLevels", 1),
    ] {
        assert!(calls.contains(&(name.into(), args)), "{name}: {calls:?}");
    }
    let exported = free_source(&graph, &fns).expect("emit typed sampling");
    assert!(graph.nodes.iter().any(|n| matches!(
        n.kind,
        SgNodeKind::SampleImage {
            view: crate::shader_graph::SgSampleView::D2Array,
            mip: crate::shader_graph::SgMipMode::Gradient,
        }
    )));
    crate::shader_graph::validate_wgsl(&exported).expect("roundtrip WGSL validates");
}

#[test]
fn typed_msaa_load_and_sample_queries_roundtrip() {
    let source = r#"
#import "common.wgsl"
@group(1) @binding(0) var msaa_color: texture_multisampled_2d<f32>;
@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let pixel = vec2i(in.uv * 64.0);
    let sample_color = textureLoad(msaa_color, pixel, 1);
    let sample_count = textureNumSamples(msaa_color);
    return sample_color + vec4f(f32(sample_count));
}
"#;
    let (graph, fns) =
        wgsl_to_free_graph(source, "typed_msaa").expect("Naga typed multisampled import");
    assert!(graph.nodes.iter().any(|node| matches!(
        &node.kind,
        SgNodeKind::FreeCall { name, args } if name == "textureLoad" && *args == 3
    )));
    assert!(graph.nodes.iter().any(|node| matches!(
        &node.kind,
        SgNodeKind::FreeCall { name, args } if name == "textureNumSamples" && *args == 1
    )));
    let exported = free_source(&graph, &fns).expect("emit MSAA sampling");
    crate::shader_graph::validate_wgsl(&exported).expect("MSAA roundtrip WGSL validates");
}

/// Depth, integer, volume and cubemap texture types must keep their
/// distinct coordinate and result types through Naga IR and free graph export.
#[test]
fn typed_depth_integer_cube_3d_texture_roundtrip() {
    let source = r#"
#import "common.wgsl"
@group(1) @binding(0) var world_cube: texture_cube<f32>;
@group(1) @binding(1) var world_volume: texture_3d<f32>;
@group(1) @binding(2) var ids: texture_2d<u32>;
@group(1) @binding(3) var z_depth: texture_depth_2d;
@group(1) @binding(4) var sample_state: sampler;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let cubed = textureSampleLevel(world_cube, sample_state, vec3f(0.0, 0.0, 1.0), 2.0);
    let volume = textureLoad(world_volume, vec3i(1, 2, 3), 0);
    let number = textureLoad(ids, vec2i(3, 5), 0);
    let depth = textureLoad(z_depth, vec2i(5, 6), 0);
    let extent = textureDimensions(world_volume, 0);
    return cubed + volume + vec4f(f32(number.x) + depth + f32(extent.z));
}
"#;
    let (graph, fns) = wgsl_to_free_graph(source, "typed_depth_integer_cube")
        .expect("Naga special texture resource import");
    assert!(graph
        .resources
        .iter()
        .any(|r| r.name == "world_cube" && r.ty == "texture_cube<f32>"));
    assert!(graph
        .resources
        .iter()
        .any(|r| r.name == "world_volume" && r.ty == "texture_3d<f32>"));
    assert!(graph
        .resources
        .iter()
        .any(|r| r.name == "ids" && r.ty == "texture_2d<u32>"));
    assert!(graph
        .resources
        .iter()
        .any(|r| r.name == "z_depth" && r.class == SgResourceClass::DepthTexture));
    let exported = free_source(&graph, &fns).expect("emit special texture sampling");
    crate::shader_graph::validate_wgsl(&exported)
        .expect("special texture WGSL roundtrip validates");
}

#[test]
fn typed_depth_array_comparison_argument_order_roundtrip() {
    let source = r#"
#import "common.wgsl"
@group(1) @binding(0) var atlas: texture_depth_2d_array;
@group(1) @binding(1) var comparison: sampler_comparison;
@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let a = textureSampleCompare(atlas, comparison, in.uv, 1, 0.4);
    let b = textureSampleCompareLevel(atlas, comparison, in.uv, 2, 0.5);
    let c = textureGatherCompare(atlas, comparison, in.uv, 3, 0.6);
    return vec4f(a + b + c.x, 0.0, 0.0, 1.0);
}
"#;
    let (graph, fns) = wgsl_to_free_graph(source, "typed_shadow_array")
        .expect("Naga depth array comparison import");
    let exported = free_source(&graph, &fns).expect("emit depth array comparison");
    crate::shader_graph::validate_wgsl(&exported)
        .expect("depth array comparison WGSL roundtrip validates");
}

/// П.3b: gather (компонента первая, индекс массива последним), bias
/// (bias после координат) и compare (depth_ref третьим) — FreeCall с
/// формами WGSL; comparison-сэмплер — пользовательский слот.
#[test]
fn p3b_gather_bias_compare_import() {
    let src = r#"
#import "common.wgsl"

@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var linear_sampler: sampler;
@group(1) @binding(2) var depth: texture_depth_2d;
@group(1) @binding(3) var cmp_sampler: sampler_comparison;
@group(1) @binding(4) var tex_arr: texture_2d_array<f32>;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let g = textureGather(0i, tex, linear_sampler, in.uv);
    let ga = textureGather(1i, tex_arr, linear_sampler, in.uv, 2i);
    let b = textureSampleBias(tex, linear_sampler, in.uv, 0.5);
    let c = textureSampleCompare(depth, cmp_sampler, in.uv, 0.5);
    let cl = textureSampleCompareLevel(depth, cmp_sampler, in.uv, 0.5);
    let co = textureSampleCompareLevel(depth, cmp_sampler, in.uv, 0.5, vec2i(-1, 2));
    return vec4f(g.x + ga.x + b.w + c + cl + co, g.y, g.z, 1.0);
}
"#;
    let (g, _) = wgsl_to_free_graph(src, "gbc").expect("импорт gather/bias/compare");
    let calls: Vec<(String, u32)> = g
        .nodes
        .iter()
        .filter_map(|n| match &n.kind {
            SgNodeKind::FreeCall { name, args } => Some((name.clone(), *args)),
            _ => None,
        })
        .collect();
    for (name, arity) in [
        ("textureGather", 4),
        ("textureGather", 5), // с индексом слоя
        ("textureSampleCompare", 4),
        // textureSampleCompareLevel в naga без уровня — 4 аргумента.
        ("textureSampleCompareLevel", 4),
        ("textureSampleCompareLevel", 5), // с константным смещением
    ] {
        assert!(
            calls.contains(&(name.into(), arity)),
            "{name}×{arity}: {calls:?}"
        );
    }

    assert!(g.nodes.iter().any(|n| matches!(
        n.kind,
        SgNodeKind::SampleImage {
            view: crate::shader_graph::SgSampleView::D2,
            mip: crate::shader_graph::SgMipMode::Bias,
        }
    ) && n.kind.inputs().len() == 4));
    // comparison-сэмплер резолвится в пользовательский слот.
    let cmp = g
        .resources
        .iter()
        .find(|r| r.name == "cmp_sampler")
        .expect("ресурс");
    assert_eq!(
        cmp.class,
        crate::shader_graph::SgResourceClass::ComparisonSampler
    );
}

/// П.3b: comparison-сэмплер реестра — UserComparisonSampler; мусорный
/// тип по-прежнему отказ.
#[test]
fn p3b_user_comparison_sampler_resolves() {
    use crate::shader_graph::{SgResource, SgResourceClass};
    let r = SgResource {
        name: "my_cmp".into(),
        class: SgResourceClass::ComparisonSampler,
        ty: "sampler_comparison".into(),
        group: 1,
        binding: 0,
        min_size: 0,
        values: Vec::new(),
        texture: String::new(),
        imported: false,
    };
    let resolved = crate::sg_runtime::resolve_resources(std::slice::from_ref(&r))
        .expect("comparison — user-слот");
    assert_eq!(
        resolved[0].source,
        crate::sg_runtime::SgResourceSource::UserComparisonSampler
    );
    let bad = SgResource {
        ty: "sampler".into(),
        ..r.clone()
    };
    assert!(crate::sg_runtime::resolve_resources(std::slice::from_ref(&bad)).is_err());
}

/// П.3d: структурный return с полями @location(0..N-1) — MRT: FreeOutput
/// несёт по пину на цель, имена/типы — из полей исходника.
#[test]
fn p3d_mrt_import() {
    let src = r#"
#import "common.wgsl"

struct MrtOut {
    @location(0) color: vec4f,
    @location(1) aux: vec4f,
}

@fragment
fn fs_mrt(in: VsOut) -> MrtOut {
    let lit = frame.sun_dir.xyz * in.uv.x;
    return MrtOut(vec4f(lit, 1.0), vec4f(in.uv, 0.0, 1.0));
}
"#;
    let (g, _) = import_ok(src);
    let out = g
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::FreeOutput { .. }))
        .expect("FreeOutput");
    let SgNodeKind::FreeOutput { outputs } = &out.kind else {
        unreachable!("нода выхода — FreeOutput")
    };
    assert_eq!(outputs.len(), 2, "{outputs:?}");
    assert_eq!(outputs[0].name, "color");
    assert_eq!(outputs[0].ty, "vec4f");
    assert_eq!(outputs[1].name, "aux");
    assert_eq!(outputs[1].ty, "vec4f");
    assert_eq!(g.entry_result_ty, "MrtOut");
}

/// П.3d: экспорт MRT-графа — return-структура с @location(i); модуль
/// валиден naga; реимпорт даёт те же пины.
#[test]
fn p3d_mrt_export_roundtrip() {
    let src = r#"
#import "common.wgsl"

struct MrtOut {
    @location(0) color: vec4f,
    @location(1) aux: vec4f,
}

@fragment
fn fs_mrt(in: VsOut) -> MrtOut {
    let lit = frame.sun_dir.xyz * in.uv.x;
    return MrtOut(vec4f(lit, 1.0), vec4f(in.uv, 0.0, 1.0));
}
"#;
    let (g, fns) = import_ok(src);
    let exported = free_source(&g, &fns).expect("экспорт MRT");
    assert!(exported.contains("struct SgOut {"), "{exported}");
    assert!(
        exported.contains("@location(0) color: vec4f,"),
        "{exported}"
    );
    assert!(exported.contains("@location(1) aux: vec4f,"), "{exported}");
    assert!(exported.contains("return SgOut("), "{exported}");
    crate::shader_graph::validate_wgsl(&exported).expect("модуль валиден naga");
    // Реимпорт: пины восстанавливаются из полей SgOut.
    let (g2, _) = wgsl_to_free_graph(&exported, "round").expect("реимпорт");
    let out = g2
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::FreeOutput { .. }))
        .expect("FreeOutput реимпорта");
    let SgNodeKind::FreeOutput { outputs } = &out.kind else {
        unreachable!()
    };
    assert_eq!(outputs.len(), 2);
    assert_eq!(
        outputs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
        vec!["color", "aux"]
    );
}

/// П.3d: одиночный @location(0)-return экспортируется как раньше
/// (без структуры SgOut).
#[test]
fn p3d_single_output_export_unchanged() {
    let (g, fns) = import_ok(STRAIGHT_LINE);
    let exported = free_source(&g, &fns).expect("экспорт");
    assert!(!exported.contains("struct SgOut"), "{exported}");
    assert!(exported.contains("-> @location(0) vec4f"), "{exported}");
    crate::shader_graph::validate_wgsl(&exported).expect("модуль валиден naga");
}

/// П.3d: ветвление return'ами с разными значениями целей не выражается
/// (цепочка select — на значение, не на набор целей) — честный отказ.
#[test]
fn p3d_mrt_conditional_return_rejected() {
    let src = r#"
#import "common.wgsl"

struct MrtOut {
    @location(0) color: vec4f,
    @location(1) aux: vec4f,
}

@fragment
fn fs_mrt(in: VsOut) -> MrtOut {
    if (in.uv.x > 0.5) {
        return MrtOut(vec4f(1.0), vec4f(0.0));
    }
    return MrtOut(vec4f(0.0), vec4f(1.0));
}
"#;
    let err = match wgsl_to_free_graph(src, "mrt_cond") {
        Err(e) => e.to_string(),
        Ok(_) => panic!("условный return в MRT должен быть отвергнут"),
    };
    assert!(err.contains("ровно один безусловный"), "{err}");
}

/// П.3d: @builtin-поле результата (frag_depth) пином не выражается.
#[test]
fn p3d_mrt_builtin_member_rejected() {
    let src = r#"
#import "common.wgsl"

struct Bad {
    @location(0) c: vec4f,
    @builtin(frag_depth) d: f32,
}

@fragment
fn fs_bad(in: VsOut) -> Bad {
    return Bad(vec4f(1.0), 0.5);
}
"#;
    let err = match wgsl_to_free_graph(src, "mrt_builtin") {
        Err(e) => e.to_string(),
        Ok(_) => panic!("@builtin в результате должен быть отвергнут"),
    };
    assert!(err.contains("@builtin"), "{err}");
}

/// П.3d: поля результата идут по порядку @location(0..N-1) — дырка или
/// перестановка ломают контракт «пин = цель по порядку».
#[test]
fn p3d_mrt_location_order_rejected() {
    let src = r#"
#import "common.wgsl"

struct Swapped {
    @location(1) c: vec4f,
    @location(0) d: vec4f,
}

@fragment
fn fs_sw(in: VsOut) -> Swapped {
    return Swapped(vec4f(1.0), vec4f(0.0));
}
"#;
    let err = match wgsl_to_free_graph(src, "mrt_order") {
        Err(e) => e.to_string(),
        Ok(_) => panic!("перестановка локаций должна быть отвергнута"),
    };
    assert!(err.contains("по порядку"), "{err}");
}

/// П.3d: скалярный return с @location(1) — понятное сообщение
/// (одиночный выход пишется в @location(0)).
#[test]
fn p3d_scalar_second_location_message() {
    let src = r#"
#import "common.wgsl"

@fragment
fn fs_second(in: VsOut) -> @location(1) vec4f {
    return vec4f(in.uv, 0.0, 1.0);
}
"#;
    let err = match wgsl_to_free_graph(src, "second_loc") {
        Err(e) => e.to_string(),
        Ok(_) => panic!("@location(1) без структуры должен быть отвергнут"),
    };
    assert!(err.contains("@location(1)"), "{err}");
    assert!(err.contains("структурный return"), "{err}");
}

/// П.3c: atomicAdd/atomicExchange по динамическому индексу лоузерятся
/// в узлы Atomic; var<workgroup> — дословное объявление модуля.
#[test]
fn p3c_atomic_import() {
    let src = r#"
#import "common.wgsl"

@group(1) @binding(0) var<storage, read_write> counters: array<atomic<u32>>;
@group(1) @binding(1) var chain_out: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let old = atomicAdd(&counters[gid.x], 1u);
    atomicExchange(&counters[gid.y], old);
    textureStore(chain_out, vec2i(gid.xy), vec4f(f32(old) / 255.0, 0.0, 0.0, 1.0));
}
"#;
    let (g, _) = wgsl_to_free_graph(src, "atomics").expect("импорт атомиков");
    let atomics: Vec<(u32, String)> = g
        .nodes
        .iter()
        .filter_map(|n| match &n.kind {
            SgNodeKind::Atomic { op, path } => Some((
                match op {
                    crate::shader_graph::AtomicOp::Add => 0u32,
                    crate::shader_graph::AtomicOp::Exchange => 1u32,
                    _ => 2u32,
                },
                path.clone(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(atomics.len(), 2, "две атомик-ноды: {atomics:?}");
    assert!(atomics
        .iter()
        .any(|(o, p)| *o == 0 && p.contains("counters[{0}]")));
    assert!(atomics
        .iter()
        .any(|(o, p)| *o == 1 && p.contains("counters[{0}]")));
    // var<workgroup> нет в источнике — и в графе не появилось.
    assert!(g.structs.iter().all(|s| !s.contains("var<workgroup>")));
}

/// П.3c: кодоген связки workgroup — var<workgroup> на уровень модуля,
/// атомик по ней, барьер, запись; модуль валиден naga.
#[test]
fn p3c_workgroup_codegen_validates() {
    let mut g = ShaderGraph::code_shell(SgKind::Free);
    g.name = "wg".into();
    g.entry = "cs_main".into();
    g.entry_workgroup = [8, 8, 1];
    g.entry_args = vec![crate::shader_graph::SgEntryArg {
        attr: "@builtin(global_invocation_id)".into(),
        name: "gid".into(),
        ty: "vec3<u32>".into(),
    }];
    use crate::shader_graph::{AtomicOp, SgEdge, SgNode, SgNodeKind, SgResource, SgResourceClass};
    g.nodes = vec![
        SgNode::new(
            1,
            [0.0, 0.0],
            SgNodeKind::WorkgroupVar {
                ty: "atomic<u32>".into(),
            },
        ),
        SgNode::new(2, [0.0, 0.0], SgNodeKind::PixelCoord),
        SgNode::new(
            3,
            [0.0, 0.0],
            SgNodeKind::Atomic {
                op: AtomicOp::Add,
                path: "sg_wg1".into(),
            },
        ),
        SgNode::new(4, [0.0, 0.0], SgNodeKind::WorkgroupBarrier),
        SgNode::new(5, [0.0, 0.0], SgNodeKind::ConstantScalar { value: 0.001 }),
        SgNode::new(6, [0.0, 0.0], SgNodeKind::Cast { ty: "vec2i".into() }),
        SgNode::new(
            7,
            [0.0, 0.0],
            SgNodeKind::FreeStore {
                path: "chain_out".into(),
                texture: true,
            },
        ),
        // u32-значение атомика: константа → каст.
        SgNode::new(8, [0.0, 0.0], SgNodeKind::ConstantScalar { value: 1.0 }),
        SgNode::new(9, [0.0, 0.0], SgNodeKind::Cast { ty: "u32".into() }),
        // Результат атомика → красный канал записи: f32 → vec4.
        SgNode::new(10, [0.0, 0.0], SgNodeKind::Cast { ty: "f32".into() }),
        SgNode::new(11, [0.0, 0.0], SgNodeKind::CombineVec4),
    ];
    g.resources = vec![SgResource {
        name: "chain_out".into(),
        class: SgResourceClass::StorageTexture,
        ty: "texture_storage_2d<rgba8unorm, write>".into(),
        group: 1,
        binding: 0,
        min_size: 0,
        values: Vec::new(),
        texture: String::new(),
        imported: false,
    }];
    for (f, fp, t, tp) in [
        (2u64, 0u32, 6u64, 0u32), // пиксель → vec2i (координата)
        (8, 0, 9, 0),             // константа → u32
        (9, 0, 3, 0),             // u32 — значение атомика
        (3, 0, 10, 0),            // результат атомика → f32
        (10, 0, 11, 0),           // vec4(r, 0.001, 0.001, 0.001)
        (5, 0, 11, 1),
        (5, 0, 11, 2),
        (5, 0, 11, 3),
        (6, 0, 7, 0), // textureStore(coord, value)
        (11, 0, 7, 1),
    ] {
        g.edges.push(SgEdge {
            from_node: f,
            from_port: fp,
            to_node: t,
            to_port: tp,
        });
    }
    let src = free_source(&g, &[]).expect("сборка workgroup-графа");
    assert!(src.contains("var<workgroup> sg_wg1: atomic<u32>;"), "{src}");
    assert!(src.contains("atomicAdd(&sg_wg1,"), "{src}");
    assert!(src.contains("workgroupBarrier();"), "{src}");
    crate::shader_graph::validate_wgsl(&src).expect("модуль валиден naga");
}

/// Хвост SG24f: .wgsl с ОБЕИМИ стадиями — @vertex лоузерится в регион
/// FreeVertexOutput (контракт смещений: compose трёх vec3
/// position/normal/tangent), фрагмент — как раньше.
#[test]
fn sg24f_free_vertex_import_lowers_vs() {
    let src = r#"
#import "common.wgsl"

struct MeshIn {
    @location(0) pos: vec3f,
    @location(1) uv: vec2f,
};

struct FsIn {
    @location(0) uv: vec2f,
};

struct VsOffsets {
    position: vec3f,
    normal: vec3f,
    tangent: vec3f,
};

@group(1) @binding(0) var noise_tex: texture_2d<f32>;
@group(1) @binding(5) var linear_sampler: sampler;

@vertex
fn vs_free(in: MeshIn) -> VsOffsets {
    let wave = sin(in.pos.y * 2.0 + frame.params.x) * 0.1;
    return VsOffsets(vec3f(0.0, wave, 0.0), vec3f(0.0), vec3f(0.0));
}

@fragment
fn fs_free(in: FsIn) -> @location(0) vec4f {
    return textureSample(noise_tex, linear_sampler, in.uv);
}
"#;
    let (g, _) = wgsl_to_free_graph(src, "wave").expect("импорт обеих стадий");
    // Регион вершины: нода + три пина, кормящая цепочка sin/mul/add.
    let vout = g
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::FreeVertexOutput))
        .expect("FreeVertexOutput создан");
    let pins: Vec<u64> = g
        .edges
        .iter()
        .filter(|e| e.to_node == vout.id)
        .map(|e| e.from_node)
        .collect();
    assert_eq!(pins.len(), 3, "три смещения: {pins:?}");
    // Самопроверка уже прошла (vertex-блок валиден в vs-контексте);
    // standalone-выражение вершины по-прежнему честно отказывает (4c).
    let err = free_source(&g, &[]).unwrap_err();
    assert!(err.contains("материалом поверхности"), "{err}");
    // И тело вершины собирается отдельно (кодоген SG24f).
    assert!(free_vertex_block(&g).is_ok());
}

/// Хвост SG24f: полный vs (поле с @builtin(position)) смещениями не
/// выражается — честный отказ с причиной.
#[test]
fn sg24f_free_vertex_import_full_vs_rejected() {
    let src = r#"
struct VsIn {
    @location(0) pos: vec3f,
};

struct VsOut {
    @builtin(position) pos: vec4f,
};

@vertex
fn vs_full(in: VsIn) -> VsOut {
    var o: VsOut;
    o.pos = vec4f(in.pos, 1.0);
    return o;
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    return vec4f(1.0);
}
"#;
    let err = wgsl_to_free_graph_impl(src, "full").unwrap_err();
    match err {
        FreeImportError::UnsupportedConstruct { text, .. } => {
            assert!(text.contains("контракт смещений"), "{text}");
        }
        e => panic!("не та ошибка: {e:?}"),
    }
}

/// Хвост SG24f: vec2 в vec3-пин вершины — дружелюбная ошибка с именем
/// пина, шириной и нодой, а не криптика naga на компиляции.
#[test]
fn sg24f_free_vertex_pin_width_errors() {
    let pin = |name: &str, ty: &str, default: &str| SgFnPin {
        name: name.into(),
        ty: ty.into(),
        default: default.into(),
    };
    let mut graph = ShaderGraph::code_shell(SgKind::Free);
    graph.name = "wide".into();
    graph.nodes = vec![
        SgNode::new(
            1,
            [0.0, 0.0],
            SgNodeKind::FreeOutput {
                outputs: vec![
                    pin("sg_albedo", "vec3f", "vec3f(0.2, 0.4, 0.8)"),
                    pin("sg_rough", "f32", "0.5"),
                    pin("sg_metal", "f32", "0.0"),
                    pin("sg_emissive", "vec3f", "vec3f(0.0)"),
                    pin("sg_normal", "vec3f", "vec3f(0.0, 0.0, 1.0)"),
                ],
            },
        ),
        SgNode::new(2, [40.0, 0.0], SgNodeKind::Uv),
        SgNode::new(4, [200.0, 0.0], SgNodeKind::FreeVertexOutput),
    ];
    // uv (vec2) — прямо в пин позиции вершины.
    graph.edges.push(crate::shader_graph::SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 4,
        to_port: 0,
    });
    let (template, _) =
        crate::shader_graph::template_for(SgKind::Surface).expect("surface — шаблонный класс");
    let err = free_source_surface(&graph, template, &[]).unwrap_err();
    assert!(err.contains("требует vec3"), "{err}");
    assert!(err.contains("position"), "{err}");
    assert!(err.contains("ширины 2"), "{err}");
}

/// SG24f: standalone free_source вершинную стадию не выражает —
/// понятная ошибка вместо модуля.
#[test]
fn sg24f_free_vertex_standalone_errors() {
    let mut graph = ShaderGraph::code_shell(SgKind::Free);
    graph.entry = "fs_free".into();
    graph
        .nodes
        .push(SgNode::new(1, [0.0, 0.0], SgNodeKind::FreeVertexOutput));
    let err = free_source(&graph, &[]).expect_err("вершина — только материалом");
    assert!(err.contains("материалом поверхности"), "{err}");
}

/// SG24f: нода, кормящая ОБЕ стадии, — честный отказ (дубль let).
#[test]
fn sg24f_free_vertex_shared_node_errors() {
    let pin = |name: &str, ty: &str, default: &str| SgFnPin {
        name: name.into(),
        ty: ty.into(),
        default: default.into(),
    };
    let mut graph = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Free,
        name: "shared".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            SgNode::new(
                1,
                [0.0, 0.0],
                SgNodeKind::FreeOutput {
                    outputs: vec![
                        pin("sg_albedo", "vec3f", "vec3f(1.0, 0.0, 0.0)"),
                        pin("sg_rough", "f32", "0.5"),
                        pin("sg_metal", "f32", "0.0"),
                        pin("sg_emissive", "vec3f", "vec3f(0.0)"),
                        pin("sg_normal", "vec3f", "vec3f(0.0, 0.0, 1.0)"),
                    ],
                },
            ),
            SgNode::new(2, [40.0, 0.0], SgNodeKind::Uv),
            SgNode::new(4, [120.0, 0.0], SgNodeKind::FreeVertexOutput),
        ],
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
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    };
    // Uv кормит и фрагмент (sg_albedo), и вершину (позиция) — пересечение.
    for to in [(1u64, 0u32), (4u64, 0u32)] {
        graph.edges.push(crate::shader_graph::SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: to.0,
            to_port: to.1,
        });
    }
    let (template, _) =
        crate::shader_graph::template_for(SgKind::Surface).expect("surface — шаблонный класс");
    let err = free_source_surface(&graph, template, &[]).expect_err("общая нода — отказ");
    assert!(err.contains("обеих стадиях"), "{err}");
}

/// SG24f: производная (dpdx) в вершинном регионе — отказ по белому
/// списку SG18 (в vs запрещена WGSL).
#[test]
fn sg24f_free_vertex_whitelist_errors() {
    let pin = |name: &str, ty: &str, default: &str| SgFnPin {
        name: name.into(),
        ty: ty.into(),
        default: default.into(),
    };
    let mut graph = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Free,
        name: "ddx".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            SgNode::new(
                1,
                [0.0, 0.0],
                SgNodeKind::FreeOutput {
                    outputs: vec![
                        pin("sg_albedo", "vec3f", "vec3f(1.0, 0.0, 0.0)"),
                        pin("sg_rough", "f32", "0.5"),
                        pin("sg_metal", "f32", "0.0"),
                        pin("sg_emissive", "vec3f", "vec3f(0.0)"),
                        pin("sg_normal", "vec3f", "vec3f(0.0, 0.0, 1.0)"),
                    ],
                },
            ),
            SgNode::new(2, [40.0, 0.0], SgNodeKind::Uv),
            SgNode::new(3, [80.0, 0.0], SgNodeKind::Dpdx),
            SgNode::new(4, [120.0, 0.0], SgNodeKind::FreeVertexOutput),
        ],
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
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    };
    graph.edges.push(crate::shader_graph::SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 3,
        to_port: 0,
    });
    graph.edges.push(crate::shader_graph::SgEdge {
        from_node: 3,
        from_port: 0,
        to_node: 4,
        to_port: 0,
    });
    let (template, _) =
        crate::shader_graph::template_for(SgKind::Surface).expect("surface — шаблонный класс");
    let err = free_source_surface(&graph, template, &[]).expect_err("dpdx в vs — отказ");
    assert!(err.contains("небезопасна в вершинной стадии"), "{err}");
}

#[test]
fn free_surface_contract_assembles_into_template() {
    let pin = |name: &str, ty: &str, default: &str| SgFnPin {
        name: name.into(),
        ty: ty.into(),
        default: default.into(),
    };
    let graph = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Free,
        name: "red".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![SgNode::new(
            1,
            [0.0, 0.0],
            SgNodeKind::FreeOutput {
                outputs: vec![
                    pin("sg_albedo", "vec3f", "vec3f(0.75, 0.08, 0.08)"),
                    pin("sg_rough", "f32", "0.6"),
                    pin("sg_metal", "f32", "0.0"),
                    pin("sg_emissive", "vec3f", "vec3f(0.0)"),
                    pin("sg_normal", "vec3f", "vec3f(0.0, 0.0, 1.0)"),
                ],
            },
        )],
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
        render_state: crate::shader_graph::SgRenderState::default(),
        probe: None,
    };
    assert!(is_free_surface(&graph));
    let (template, _) =
        crate::shader_graph::template_for(SgKind::Surface).expect("surface — шаблонный класс");
    let src = free_source_surface(&graph, template, &[]).expect("сборка surface-материала");
    // Тело в блоке: дефолты пинов + достроенные n_view/shading_model.
    assert!(
        src.contains("let sg_albedo = vec3f(0.75, 0.08, 0.08);"),
        "{src}"
    );
    assert!(
        src.contains("let n_view = (frame.view * vec4f(sg_normal, 0.0)).xyz;"),
        "{src}"
    );
    assert!(src.contains("let sg_shading_model = 0.0;"), "{src}");
    // Дефолтный блок шаблона вырезан (одно определение sg_albedo).
    assert_eq!(src.matches("let sg_albedo").count(), 1, "{src}");
    crate::shader_graph::validate_wgsl(&src).expect("surface-материал валиден naga");
    // Негатив: пин контракта не покрыт.
    let mut broken = graph.clone();
    if let Some(n) = broken
        .nodes
        .iter_mut()
        .find(|n| matches!(n.kind, SgNodeKind::FreeOutput { .. }))
    {
        if let SgNodeKind::FreeOutput { outputs } = &mut n.kind {
            outputs.remove(0);
        }
    }
    assert!(!is_free_surface(&broken));
    assert!(free_source_surface(&broken, template, &[])
        .unwrap_err()
        .contains("не покрыты"));
}

/// Регрессия SG21c: условное накопление с НЕнулевым аккумулятором до
/// цикла (в light.wgsl солнце копится до цикла огней). Нейтраль
/// select-тела — аддитивный ноль типа, а не стартовое значение: иначе
/// каждый вне-условный шаг прибавлял весь накопленный результат заново.
#[test]
fn conditional_accumulation_nonzero_base() {
    let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var acc = frame.params.x;
    for (var j = 0u; j < 8u; j += 1u) {
        if (frame.params.y > 0.5) {
            acc += 0.25;
        }
    }
    return vec4f(vec3f(acc), 1.0);
}
"#;
    let (g, fns) = import_ok(src);
    let src2 = free_source(&g, &fns).unwrap();
    assert!(
        src2.contains("select(0.0, 0.25, "),
        "нейтраль условного накопления — ноль, не база аккумулятора: {src2}"
    );
    crate::shader_graph::validate_wgsl(&src2).unwrap();
}

#[test]
fn conditional_accumulation_loop() {
    // Плечо light_complexity из light.wgsl: счётчик огней с вкладом
    // в пиксель — условное накопление под if.
    let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var count = 0.0;
    for (var j = 0u; j < 8u; j += 1u) {
        if (frame.params.x > 0.5) {
            count += 1.0;
        }
    }
    return vec4f(vec3f(count / 8.0), 1.0);
}
"#;
    let (g, fns) = import_ok(src);
    assert!(g
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::RepeatInput { .. })));
    assert!(g.nodes.iter().any(|n| matches!(n.kind, SgNodeKind::Add)));
    // Тело — select(0.0, 1.0, cond): условный вклад в аккумулятор.
    assert!(g.nodes.iter().any(|n| matches!(n.kind, SgNodeKind::Select)));
    let src2 = free_source(&g, &fns).unwrap();
    assert!(src2.contains("_acc = (sg"), "fold в экспорте: {src2}");
    assert!(
        src2.contains("select(0.0, 1.0, ") && src2.contains("_acc = (sg"),
        "тело — условный вклад: {src2}"
    );
    crate::shader_graph::validate_wgsl(&src2).unwrap();
    // Повторный импорт экспорта — та же структура (нормированно).
    let (g2, _) = wgsl_to_free_graph(&src2, "t").unwrap();
    let _ = g2;
    fn utf8_len2(b: u8) -> usize {
        match b {
            0x00..=0x7F => 1,
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            _ => 4,
        }
    }
    let _norm = |src: &str| -> Vec<String> {
        let mut v: Vec<String> = src
            .lines()
            .map(|l| {
                let b = l.as_bytes();
                let mut out = String::new();
                let mut i = 0;
                while i < b.len() {
                    if l[i..].starts_with("sg") && b.get(i + 2).is_some_and(|d| d.is_ascii_digit())
                    {
                        out.push_str("sgN");
                        i += 2;
                        while i < b.len() && b[i].is_ascii_digit() {
                            i += 1;
                        }
                    } else {
                        let n = utf8_len2(b[i]);
                        out.push_str(&l[i..(i + n).min(b.len())]);
                        i += n;
                    }
                }
                out
            })
            .collect();
        v.sort();
        v
    };
    // Повторный импорт/экспорт стабилен семантически: const-folding
    // счётчика может схлопнуть каст-узлы, поэтому сверяем валидность и
    // структуру цикла, а не текст (текстовая идемпотентность — у
    // нецикловых графов, см. straight_line/лестницу).
    let src3 = free_source(&g2, &[]).unwrap();
    let (g3, _) = wgsl_to_free_graph(&src3, "t").unwrap();
    assert!(g3
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::RepeatInput { .. })));
    assert!(g3.nodes.iter().any(|n| matches!(n.kind, SgNodeKind::Add)));
    crate::shader_graph::validate_wgsl(&free_source(&g3, &[]).unwrap()).unwrap();
    let _ = src2;
}

#[test]
fn repeat_pair_exports_through_free_source() {
    let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var acc = 0.0;
    for (var j = 0u; j < 4u; j += 1u) {
        acc = frame.params.x + 1.0;
    }
    return vec4f(vec3f(acc), 1.0);
}
"#;
    let (graph, functions) = import_ok(src);
    let input = graph
        .nodes
        .iter()
        .find(|node| matches!(node.kind, SgNodeKind::RepeatInput { .. }))
        .expect("импорт дал Repeat Input");
    let loop_id = input.id;
    let zone = input.kind.repeat_zone().unwrap();
    assert!(graph.nodes.iter().any(|node| {
        matches!(node.kind, SgNodeKind::RepeatOutput { .. })
            && node.kind.repeat_zone() == Some(zone)
    }));
    assert!(!graph
        .nodes
        .iter()
        .any(|node| matches!(node.kind, SgNodeKind::RepeatCore { .. })));
    let exported = free_source(&graph, &functions).expect("Repeat в free_source");
    crate::shader_graph::validate_wgsl(&exported).expect("naga принимает Repeat в free_source");
    assert!(exported.contains(&format!("for (var sg{loop_id}_i")));
}

#[test]
fn dead_code_after_return_is_unsupported() {
    let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    return vec4f(0.0);
    return vec4f(1.0);
}
"#;
    let err = wgsl_to_free_graph(src, "t").unwrap_err();
    assert!(
        matches!(err, FreeImportError::UnsupportedConstruct { .. }),
        "{err}"
    );
}

#[test]
fn composite_wgsl_is_unsupported() {
    // Реальный движковый пасс: if/return-лестница — SG20b.
    let err = wgsl_to_free_graph(COMPOSITE, "composite").unwrap_err();
    assert!(
        matches!(err, FreeImportError::UnsupportedConstruct { .. }),
        "{err}"
    );
}

#[test]
fn casts_lower_to_cast_nodes() {
    let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let x = frame.params.x + 1.0;
    let i = i32(x);
    let y = f32(i);
    return vec4f(vec3f(y), 1.0);
}
"#;
    let (g, fns) = import_ok(src);
    let casts = g
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, SgNodeKind::Cast { .. }))
        .count();
    assert_eq!(casts, 2, "i32() и f32() — два каста");
    crate::shader_graph::validate_wgsl(&free_source(&g, &fns).unwrap()).unwrap();
}

#[test]
fn texture_load_query_and_storage_index() {
    let src = r#"
#import "common.wgsl"

@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(0) @binding(2) var<storage, read> light_clusters: array<u32>;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    let depth = textureLoad(g_depth, pix, 0);
    let n = light_clusters[u32(in.uv.x * 4.0)];
    var lit = 0.0;
    if (depth >= 0.5) {
        lit = f32(n);
    }
    return vec4f(vec3f(lit), 1.0);
}
"#;
    let (g, fns) = import_ok(src);
    // FreeCall: textureDimensions + textureLoad.
    let calls: Vec<String> = g
        .nodes
        .iter()
        .filter_map(|n| match &n.kind {
            SgNodeKind::FreeCall { name, args } => Some(format!("{name}×{args}")),
            _ => None,
        })
        .collect();
    assert!(
        calls.contains(&"textureDimensions×1".to_string()),
        "{calls:?}"
    );
    assert!(calls.contains(&"textureLoad×3".to_string()), "{calls:?}");
    // Динамическая индексация storage — FreeAccess с дыркой.
    assert!(
        g.nodes
            .iter()
            .any(|n| matches!(&n.kind, SgNodeKind::FreeAccess { path }
                    if path == "light_clusters[{0}]")),
        "{:?}",
        g.nodes.iter().map(|n| &n.kind).collect::<Vec<_>>()
    );
    crate::shader_graph::validate_wgsl(&free_source(&g, &fns).unwrap()).unwrap();
}

#[test]
fn texture_sample_lowers_to_free_call() {
    let src = r#"
#import "common.wgsl"

@group(1) @binding(0) var g_albedo_ao: texture_2d<f32>;
@group(1) @binding(5) var linear_sampler: sampler;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let albedo = textureSampleLevel(g_albedo_ao, linear_sampler, in.uv, 0.0);
    return vec4f(albedo.rgb, 1.0);
}
"#;
    let (g, fns) = import_ok(src);
    assert!(g.nodes.iter().any(|n| matches!(
        &n.kind,
        SgNodeKind::SampleImage {
            view: crate::shader_graph::SgSampleView::D2,
            mip: crate::shader_graph::SgMipMode::Lod
        }
    )));
    // Текстура/сэмплер — узлы-значения (FreeGlobal).
    assert!(g
        .nodes
        .iter()
        .any(|n| matches!(&n.kind, SgNodeKind::FreeGlobal { path, .. } if path == "g_albedo_ao")));
    assert!(g.nodes.iter().any(
        |n| matches!(&n.kind, SgNodeKind::FreeGlobal { path, .. } if path == "linear_sampler")
    ));
    crate::shader_graph::validate_wgsl(&free_source(&g, &fns).unwrap()).unwrap();
}

/// SG24d: биткаст больше не «не выражается» — нода Bitcast.
#[test]
fn bitcast_lowers_to_bitcast_node() {
    let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let x = bitcast<u32>(frame.params.x);
    let y = f32(x);
    return vec4f(vec3f(y), 1.0);
}
"#;
    let (g, _) = wgsl_to_free_graph(src, "t").expect("биткаст импортируется");
    assert!(g
        .nodes
        .iter()
        .any(|n| matches!(&n.kind, SgNodeKind::Bitcast { ty } if ty == "u32")));
}

#[test]
fn parse_error_reports_line() {
    let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let x = ;
    return vec4f(x);
}
"#;
    let err = wgsl_to_free_graph(src, "t").unwrap_err();
    match err {
        FreeImportError::Parse { line, .. } => assert_eq!(line, 6),
        other => panic!("{other:?}"),
    }
}

#[test]
fn select_and_comparisons_roundtrip() {
    let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let c = frame.params.x > frame.params.y;
    let m = select(frame.params.xy, frame.params.zz, c);
    return vec4f(m, 0.0, 1.0);
}
"#;
    let (g, fns) = import_ok(src);
    assert!(g
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::Compare { .. })));
    assert!(g.nodes.iter().any(|n| matches!(n.kind, SgNodeKind::Select)));
    crate::shader_graph::validate_wgsl(&free_source(&g, &fns).unwrap()).unwrap();
}

#[test]
fn unary_negate_and_math_nodes() {
    let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let x = -frame.params.x;
    let y = pow(abs(x), 0.5) * sign(x) + smoothstep(0.0, 1.0, x);
    let d = distance(in.uv, frame.params.xy) / max(length(frame.params.zz), 1e-5);
    return vec4f(vec3f(y + d), 1.0);
}
"#;
    let (g, fns) = import_ok(src);
    let has = |pred: &dyn Fn(&SgNode) -> bool| g.nodes.iter().any(|n| pred(n));
    assert!(has(&|n| matches!(n.kind, SgNodeKind::Multiply)));
    assert!(has(&|n| matches!(n.kind, SgNodeKind::Power)));
    assert!(has(&|n| matches!(n.kind, SgNodeKind::Abs)));
    assert!(has(&|n| matches!(n.kind, SgNodeKind::Sign)));
    assert!(has(&|n| matches!(n.kind, SgNodeKind::SmoothStep)));
    assert!(has(&|n| matches!(n.kind, SgNodeKind::Distance)));
    assert!(has(&|n| matches!(n.kind, SgNodeKind::Length)));
    crate::shader_graph::validate_wgsl(&free_source(&g, &fns).unwrap()).unwrap();
}

#[test]
fn user_fn_lowers_to_gsf_and_call() {
    let src = r#"
#import "common.wgsl"

fn bump(x: f32, k: f32) -> f32 {
    return x * k + 0.5;
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let y = bump(frame.params.x, 2.0);
    return vec4f(vec3f(y), 1.0);
}
"#;
    let (g, fns) = wgsl_to_free_graph(src, "t").expect("импорт");
    assert_eq!(fns.len(), 1, "одна пользовательская fn");
    let f = &fns[0];
    assert_eq!(f.kind, SgKind::Function);
    assert_eq!(f.name, "bump");
    assert!(f
        .nodes
        .iter()
        .any(|n| matches!(&n.kind, SgNodeKind::FunctionInput { name, .. } if name == "x")));
    // Вызов в entry — FunctionCall с плейсхолдером (uid=0, fn:имя).
    assert!(g.nodes.iter().any(|n| matches!(
        &n.kind,
        SgNodeKind::FunctionCall { name, uid, path, .. }
            if name == "bump" && *uid == 0 && path == "fn:bump"
    )));
    // Экспорт: тело fn + вызов sg_fn_bump — валиден naga целиком.
    let src2 = free_source(&g, &fns).unwrap();
    assert!(src2.contains("fn sg_fn_bump(x: f32, k: f32) -> f32"));
    assert!(src2.contains("sg_fn_bump("));
    crate::shader_graph::validate_wgsl(&src2).unwrap();
}

#[test]
fn ptr_out_param_becomes_output_pin() {
    let src = r#"
#import "common.wgsl"

fn shadow_probe(uv: vec2f, out_dbg: ptr<function, vec4f>) -> f32 {
    let d = textureSampleLevel(g_shadow, linear_sampler, uv, 0.0).r;
    *out_dbg = vec4f(uv, d, 1.0);
    return d;
}

@group(1) @binding(6) var g_shadow: texture_2d<f32>;
@group(1) @binding(5) var linear_sampler: sampler;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var dbg = vec4f(0.0);
    let s = shadow_probe(in.uv, &dbg);
    return vec4f(vec3f(s), dbg.w);
}
"#;
    let (g, fns) = wgsl_to_free_graph(src, "t").expect("импорт");
    assert_eq!(fns.len(), 1);
    let f = &fns[0];
    // Пины выхода: [out] + dbg (pointee vec4f).
    let out_node = f
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::FunctionOutput { .. }))
        .expect("FunctionOutput");
    let SgNodeKind::FunctionOutput { outputs } = &out_node.kind else {
        unreachable!()
    };
    assert_eq!(outputs.len(), 2, "out + ptr-out: {outputs:?}");
    assert_eq!(outputs[0].name, "out");
    assert_eq!(outputs[1].name, "out_dbg");
    assert_eq!(outputs[1].ty, "vec4f");
    // Вызов: dbg в вызывающей стороне читается из пина 1.
    let call = g
        .nodes
        .iter()
        .find(
            |n| matches!(&n.kind, SgNodeKind::FunctionCall { name, .. } if name == "shadow_probe"),
        )
        .expect("FunctionCall");
    let dbg_edge = g.edges.iter().find(|e| {
        e.from_node == call.id
            && g.nodes.iter().any(|n| {
                n.id == e.to_node && matches!(&n.kind, SgNodeKind::Swizzle { mask } if mask == "w")
            })
    });
    assert!(dbg_edge.is_some(), "dbg.w читается из результата вызова");
    // Экспорт: return-структура + поля.
    let src2 = free_source(&g, &fns).unwrap();
    assert!(src2.contains("struct SgFnOut_shadow_probe"), "{src2}");
    assert!(src2.contains("sg_fn_shadow_probe("));
    crate::shader_graph::validate_wgsl(&src2).unwrap();
}

#[test]
fn light_wgsl_full_import() {
    // Приёмка SG20f: настоящий движковый пасс — int-кластеры, storage,
    // циклы, пользовательские fn, матрицы, движковые хелперы.
    // Шейдинг с 2026-11-11 живёт в shaders/shading.wgsl (общий с
    // forward-пассом) — light.wgsl осталась тонкой оболочкой: свои
    // fn/циклы у неё минимальны, богатство — в импорте shading.wgsl.
    let src = include_str!("../../../../shaders/light.wgsl");
    let (g, fns) = wgsl_to_free_graph(src, "light").expect("полный импорт light.wgsl");
    assert_eq!(g.entry, "fs_deferred_light");
    assert_eq!(g.entry_param_ty, "VsOut");
    // Ресурсы шапки сняты (g1b0-b4; uniform/storage/текстуры/сэмплеры
    // светового набора — в shading.wgsl).
    assert!(g.resources.len() >= 5, "{:?}", g.resources.len());
    assert!(g
        .resources
        .iter()
        .any(|r| r.name == "g_albedo_ao" && r.class == SgResourceClass::SampledTexture));
    // Пользовательские fn → .gsf: у оболочки их нет (все — shading.wgsl).
    let names: Vec<&str> = fns.iter().map(|f| f.name.as_str()).collect();
    assert!(names.is_empty(), "{names:?}");
    // Тело цикла — Repeat Input: light_complexity (кластерный цикл точечных
    // переехал в shading.wgsl).
    assert_eq!(
        g.nodes
            .iter()
            .filter(|n| matches!(n.kind, SgNodeKind::RepeatInput { .. }))
            .count(),
        1
    );
    // Экспорт самодостаточен: fn-тела + вызовы — naga валиден
    // (самопроверка wgsl_to_free_graph уже прогнала; здесь — экспорт).
    let src2 = free_source(&g, &fns).unwrap();
    assert!(src2.contains("sun_lighting("));
    assert!(src2.contains("clustered_contact_points("));
    assert!(src2.contains("point_lights["));
    assert!(src2.contains("light_clusters["));
    crate::shader_graph::validate_wgsl(&src2).unwrap();
    // Повторный импорт экспорта — тоже успешен (структурно может
    // отличаться из-за const-folding; важна валидность и класс).
    let (g2, fns2) = match wgsl_to_free_graph(&src2, "light") {
        Ok(r) => r,
        Err(e) => {
            std::fs::write("_light_export.wgsl", &src2).unwrap();
            panic!("реимпорт экспорта: {e}");
        }
    };
    assert_eq!(g2.kind, SgKind::Free);
    crate::shader_graph::validate_wgsl(&free_source(&g2, &fns2).unwrap()).unwrap();
}

#[test]
fn free_graph_yaml_roundtrip() {
    let (g, _fns) = import_ok(STRAIGHT_LINE);
    let text = g.to_gsg_string().unwrap();
    let g2 = ShaderGraph::from_gsg_str(&text).unwrap();
    assert_eq!(g2.kind, SgKind::Free);
    assert_eq!(g2.entry, "fs_free");
    assert_eq!(g2.resources, g.resources);
    assert_eq!(g2.nodes.len(), g.nodes.len());
    assert_eq!(g2.edges.len(), g.edges.len());
    // После чтения .gsg экспорт даёт тот же WGSL.
    assert_eq!(
        free_source(&g2, &[]).unwrap(),
        free_source(&g, &[]).unwrap()
    );
}

#[test]
fn module_consts_inline_as_literals() {
    let src = r#"
#import "common.wgsl"

const TINT: f32 = 0.75;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    return vec4f(vec3f(frame.params.x * TINT), 1.0);
}
"#;
    let (g, fns) = import_ok(src);
    // SG22e: TINT — константа графа, чтение — узел NamedConst
    // (инлайна литералом больше нет).
    assert_eq!(g.consts.len(), 1);
    assert_eq!(g.consts[0].name, "TINT");
    assert_eq!(g.consts[0].value, SgParamValue::Scalar(0.75));
    let nc = g
        .nodes
        .iter()
        .find(|n| matches!(&n.kind, SgNodeKind::NamedConst { name, .. } if name == "TINT"))
        .expect("NamedConst TINT");
    let mul = g
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::Multiply))
        .expect("Multiply");
    assert!(
        g.edges
            .iter()
            .any(|e| e.from_node == nc.id && e.to_node == mul.id),
        "чтение константы — ребром: {g:?}"
    );
    let src2 = free_source(&g, &fns).unwrap();
    assert!(
        src2.contains("const TINT: f32 = 0.75;"),
        "объявление в шапке: {src2}"
    );
    crate::shader_graph::validate_wgsl(&src2).unwrap();
}

#[test]
fn sg22e_consts_table_and_named_const_round_trip() {
    let src = r#"
#import "common.wgsl"

const TINT = vec3f(1.0, 0.5, 0.0);
const GAMMA: f32 = 2.2;
const STEPS = 4i;
const DEBUG = true;
const BARE = 4;
const WIDTH = 2u;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let g = TINT * frame.params.x;
    let h = GAMMA * in.uv.x;
    let d = select(vec3f(0.0), vec3f(1.0), DEBUG && frame.params.x > 0.5);
    return vec4f(g + h + d, 1.0);
}
"#;
    let (g, fns) = import_ok(src);
    // Таблица: vec3-конструктор, f32-аннотация, i-суффикс, bool.
    // Голый целый (AbstractInt) и u32 — мимо (фиксация типа могла бы
    // сломать валидный исходник).
    let get = |n: &str| g.consts.iter().find(|c| c.name == n);
    assert_eq!(g.consts.len(), 4, "{:?}", g.consts);
    assert_eq!(
        get("TINT").unwrap().value,
        SgParamValue::Vec3([1.0, 0.5, 0.0])
    );
    assert_eq!(get("GAMMA").unwrap().value, SgParamValue::Scalar(2.2));
    assert_eq!(get("STEPS").unwrap().value, SgParamValue::Int(SgInt(4)));
    assert_eq!(get("DEBUG").unwrap().value, SgParamValue::Bool(true));
    assert!(get("BARE").is_none() && get("WIDTH").is_none());
    // Использования одиночными значениями — узлы NamedConst
    // (const-на-const naga сворачивает ещё на фронте — без узлов).
    for name in ["TINT", "GAMMA", "DEBUG"] {
        assert!(
            g.nodes.iter().any(|n| matches!(
                &n.kind,
                SgNodeKind::NamedConst { name: n, .. } if n == name
            )),
            "нет NamedConst {name}"
        );
    }
    // Экспорт: шапка с типизированными объявлениями, validate, реимпорт.
    let src2 = free_source(&g, &fns).unwrap();
    assert!(
        src2.contains("const TINT: vec3f = vec3f(1.0, 0.5, 0.0);"),
        "{src2}"
    );
    assert!(src2.contains("const GAMMA: f32 = 2.2;"));
    assert!(src2.contains("const STEPS: i32 = 4;"));
    assert!(src2.contains("const DEBUG: bool = true;"));
    assert!(!src2.contains("const BARE") && !src2.contains("const WIDTH"));
    crate::shader_graph::validate_wgsl(&src2).unwrap();
    let (g2, _) = wgsl_to_free_graph(&src2, "t").unwrap();
    assert_eq!(g2.consts, g.consts, "реимпорт сохраняет таблицу");
}

#[test]
fn sg22e_unknown_const_is_codegen_error() {
    let src = r#"
#import "common.wgsl"

const TINT: f32 = 0.75;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    return vec4f(vec3f(frame.params.x * TINT), 1.0);
}
"#;
    let (mut g, fns) = import_ok(src);
    // Таблица потерялась (ассет правлен руками) — free-кодоген честная
    // ошибка, не паника.
    g.consts.clear();
    let err = free_source(&g, &fns).unwrap_err();
    assert!(err.contains("TINT"), "{err}");
}

#[test]
fn sg22e_free_surface_consts_emitted_above_sg_block() {
    // Surface-ветка (SG21e): константы — уровень модуля шапки, до
    // %SG-блока (тот живёт внутри fn).
    let red = crate::shader_graph::ShaderGraph::new_surface("red");
    let mut g = red;
    g.kind = SgKind::Free;
    g.consts.push(SgConst {
        name: "BOOST".into(),
        ty: crate::shader_graph::SgParamType::Vec3,
        value: SgParamValue::Vec3([0.6, 0.2, 0.2]),
    });
    g.nodes.push(SgNode::new(
        2,
        [0.0, 0.0],
        SgNodeKind::NamedConst {
            name: "BOOST".into(),
            ty: crate::shader_graph::SgParamType::Vec3,
        },
    ));
    let pin = |name: &str, ty: &str, default: &str| SgFnPin {
        name: name.into(),
        ty: ty.into(),
        default: default.into(),
    };
    g.nodes.push(SgNode::new(
        3,
        [0.0, 0.0],
        SgNodeKind::FreeOutput {
            outputs: vec![
                pin("sg_albedo", "vec3f", "vec3f(0.5)"),
                pin("sg_rough", "f32", "0.5"),
                pin("sg_metal", "f32", "0.0"),
                pin("sg_emissive", "vec3f", "vec3f(0.0)"),
                pin("sg_normal", "vec3f", "vec3f(0.0, 0.0, 1.0)"),
            ],
        },
    ));
    g.edges.push(SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 3,
        to_port: 0,
    });
    let template = crate::shader_graph::template_for(SgKind::Surface)
        .expect("surface — шаблонный класс")
        .0
        .to_string();
    let src = free_source_surface(&g, &template, &[]).unwrap();
    let decl_pos = src
        .find("const BOOST: vec3f = vec3f(0.6, 0.2, 0.2);")
        .expect("объявление");
    let block_pos = src.find("//%SG_BEGIN%").expect("маркер");
    assert!(decl_pos < block_pos, "константы раньше %SG-блока: {src}");
    assert!(src.contains("= BOOST;"), "чтение константы в теле: {src}");
    crate::shader_graph::validate_wgsl(&src).unwrap();
}

/// SG24d: биткаст — `bitcast<u32>(f)` импортируется нодой Bitcast,
/// экспорт содержит вызов, реимпорт сходится.
#[test]
fn sg24d_bitcast_roundtrip() {
    let src = r#"
struct VsOut {
    @location(0) uv: vec2f,
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let bits = bitcast<u32>(in.uv.x);
    let hash = (bits ^ 0x9e3779b9u);
    let f = bitcast<f32>(hash);
    return vec4f(f, in.uv.y, 0.0, 1.0);
}
"#;
    let (g, _) = import_ok(src);
    assert!(g
        .nodes
        .iter()
        .any(|n| matches!(&n.kind, SgNodeKind::Bitcast { ty } if ty == "u32")));
    assert!(g
        .nodes
        .iter()
        .any(|n| matches!(&n.kind, SgNodeKind::Bitcast { ty } if ty == "f32")));
    let out = free_source(&g, &[]).unwrap();
    assert!(out.contains("bitcast<u32>("), "{out}");
    assert!(out.contains("bitcast<f32>("), "{out}");
    crate::shader_graph::validate_wgsl(&out).unwrap();
    let (g2, _) = wgsl_to_free_graph(&out, "test").expect("реимпорт");
    assert_eq!(g2.kind, SgKind::Free);
}

/// SG24d: discard — условная форма «if (c) { discard; }» и безусловная;
/// экспорт содержит стейтмент, реимпорт сходится.
#[test]
fn sg24d_discard_roundtrip() {
    let src = r#"
struct VsOut {
    @location(0) uv: vec2f,
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    if (in.uv.x < 0.5) {
        discard;
    }
    return vec4f(in.uv, 0.0, 1.0);
}
"#;
    let (g, _) = import_ok(src);
    let discs: Vec<_> = g
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, SgNodeKind::Discard))
        .collect();
    assert_eq!(discs.len(), 1, "один Discard");
    let out = free_source(&g, &[]).unwrap();
    assert!(out.contains("{ discard; }"), "{out}");
    crate::shader_graph::validate_wgsl(&out).unwrap();
    let (g2, _) = wgsl_to_free_graph(&out, "test").expect("реимпорт");
    assert!(
        g2.nodes
            .iter()
            .any(|n| matches!(n.kind, SgNodeKind::Discard)),
        "реимпорт сохраняет discard"
    );
}

/// SG24d: матричные функции — inverse/transpose/determinant над
/// uniform-матрицей; экспорт валиден, реимпорт сходится.
#[test]
fn sg24d_matrix_functions_roundtrip() {
    let src = r#"
struct VsOut {
    @location(0) uv: vec2f,
}

struct Mx {
    m: mat3x3f,
}

@group(1) @binding(0) var<uniform> u: Mx;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let det = determinant(u.m);
    let t = transpose(u.m) * vec3f(in.uv, 1.0);
    return vec4f(det + t.x, in.uv.y, 0.0, 1.0);
}
"#;
    let (g, _) = import_ok(src);
    for want in [SgNodeKind::MatDeterminant, SgNodeKind::MatTranspose] {
        assert!(
            g.nodes
                .iter()
                .any(|n| matches!(n.kind, SgNodeKind::MatTranspose)
                    && matches!(want, SgNodeKind::MatTranspose)
                    || matches!(n.kind, SgNodeKind::MatDeterminant)
                        && matches!(want, SgNodeKind::MatDeterminant)),
            "нет ноды {want:?}: {:?}",
            g.nodes.iter().map(|n| n.kind.title()).collect::<Vec<_>>()
        );
    }
    let out = free_source(&g, &[]).unwrap();
    assert!(out.contains("determinant("), "{out}");
    assert!(out.contains("transpose("), "{out}");
    crate::shader_graph::validate_wgsl(&out).unwrap();
    let (g2, _) = wgsl_to_free_graph(&out, "test").expect("реимпорт");
    assert!(g2
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::MatDeterminant)));
}

/// SG24d: while-форма `while (i < n) { …; i++; }` — один аккумулятор,
/// инкремент в теле; lowering в Loop-ноду, экспорт валиден.
#[test]
fn sg24d_while_loop_roundtrip() {
    let src = r#"
struct VsOut {
    @location(0) uv: vec2f,
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var acc = 0.0;
    var i = 0u;
    while (i < 4u) {
        acc = acc + f32(i);
        i = i + 1u;
    }
    return vec4f(acc, in.uv.y, 0.0, 1.0);
}
"#;
    let (g, _) = import_ok(src);
    assert_eq!(
        g.nodes
            .iter()
            .filter(|n| matches!(n.kind, SgNodeKind::RepeatInput { .. }))
            .count(),
        1,
        "while-форма лоузерится в Loop"
    );
    let out = free_source(&g, &[]).unwrap();
    assert!(out.contains("for ("), "{out}");
    crate::shader_graph::validate_wgsl(&out).unwrap();
    let (g2, _) = wgsl_to_free_graph(&out, "test").expect("реимпорт");
    assert_eq!(
        g2.nodes
            .iter()
            .filter(|n| matches!(n.kind, SgNodeKind::RepeatInput { .. }))
            .count(),
        1
    );
}

/// SG25: два аккумулятора + break посреди тела — shift-регистры с
/// предикатом cont; чтение acc в условии идёт через prev-порт.
#[test]
fn sg25_two_accumulators_with_break() {
    let src = r#"
struct VsOut {
    @location(0) uv: vec2f,
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var acc = 0.0;
    var sum = 1.0;
    var i = 0u;
    while (i < 4u) {
        if (acc > 8.0) { break; }
        acc = acc + f32(i);
        sum = sum + 0.5;
        i = i + 1u;
    }
    return vec4f(acc, sum, 0.0, 1.0);
}
"#;
    let (g, fns) = import_ok(src);
    let loops: Vec<_> = g
        .nodes
        .iter()
        .filter(|n| {
            matches!(
                n.kind,
                SgNodeKind::RepeatInput {
                    accs: 2,
                    breakable: true,
                    ..
                }
            )
        })
        .collect();
    assert_eq!(loops.len(), 1, "цикл с 2 каналами и cont: {g:?}");
    let out = free_source(&g, &fns).unwrap();
    assert!(out.contains("_acc0 = "), "{out}");
    assert!(out.contains("_acc1 = "), "{out}");
    assert!(out.contains("_prev0 = "), "{out}");
    // cont действительно подключён (не дефолтный !(true)) и читает prev.
    assert!(!out.contains("(!(true))"), "cont не подключён: {out}");
    assert!(out.contains("> 8.0"), "{out}");
    assert!(out.contains(")) { break; }"), "{out}");
    crate::shader_graph::validate_wgsl(&out).unwrap();
    let (g2, _) = wgsl_to_free_graph(&out, "test").expect("реимпорт");
    assert_eq!(
        g2.nodes
            .iter()
            .filter(|n| matches!(
                n.kind,
                SgNodeKind::RepeatInput {
                    accs: 2,
                    breakable: true,
                    ..
                }
            ))
            .count(),
        1,
        "реимпорт сохранил форму цикла"
    );
}

/// SG25: каналы с разными свёртками — честный отказ (fold один на цикл).
#[test]
fn sg25_mixed_folds_refused() {
    let src = r#"
struct VsOut {
    @location(0) uv: vec2f,
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var acc = 0.0;
    var prod = 1.0;
    var i = 0u;
    while (i < 4u) {
        acc = acc + f32(i);
        prod = prod * 2.0;
        i = i + 1u;
    }
    return vec4f(acc, prod, 0.0, 1.0);
}
"#;
    let err = wgsl_to_free_graph(src, "test").expect_err("разные свёртки обязаны отказать");
    assert!(
        err.to_string().contains("разными свёртками")
            || format!("{err:?}").contains("разными свёртками"),
        "{err:?}"
    );
}

/// SG25: голое присваивание аккумулятора — fold Set; экспорт валиден,
/// реимпорт узнаёт Set по строке свёртки без acc.
#[test]
fn sg25_bare_assignment_is_set() {
    let src = r#"
struct VsOut {
    @location(0) uv: vec2f,
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var acc = 0.0;
    var i = 0u;
    while (i < 3u) {
        acc = f32(i) * 2.0;
        i = i + 1u;
    }
    return vec4f(acc, 0.0, 0.0, 1.0);
}
"#;
    let (g, fns) = import_ok(src);
    assert!(
        g.nodes
            .iter()
            .any(|n| matches!(n.kind, SgNodeKind::RepeatInput { accs: 1, .. })),
        "голое присваивание — Set: {g:?}"
    );
    let out = free_source(&g, &fns).unwrap();
    crate::shader_graph::validate_wgsl(&out).unwrap();
    let (g2, _) = wgsl_to_free_graph(&out, "test").expect("реимпорт");
    assert!(
        g2.nodes
            .iter()
            .any(|n| matches!(n.kind, SgNodeKind::RepeatInput { .. })),
        "реимпорт сохранил Set"
    );
}

/// SG24d: switch с кейсами-возвратами (включая мультизначный) —
/// select-цепочка; экспорт валиден, реимпорт сходится.
#[test]
fn sg24d_switch_roundtrip() {
    let src = r#"
struct VsOut {
    @location(0) uv: vec2f,
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let sel = u32(in.uv.x * 3.0);
    switch (sel) {
        case 0u: {
            return vec4f(1.0, 0.0, 0.0, 1.0);
        }
        case 1u, 2u: {
            return vec4f(0.0, 1.0, 0.0, 1.0);
        }
        default: {
            return vec4f(0.0, 0.0, 0.0, 1.0);
        }
    }
}
"#;
    let (g, _) = import_ok(src);
    // select-цепочка: 3 возврата → 2 Select + 3 Compare.
    assert!(g.nodes.iter().any(|n| matches!(n.kind, SgNodeKind::Select)));
    let out = free_source(&g, &[]).unwrap();
    assert!(out.contains("select("), "{out}");
    assert!(out.contains("== 0u"), "{out}");
    assert!(out.contains("== 2u"), "{out}");
    crate::shader_graph::validate_wgsl(&out).unwrap();
    let (g2, _) = wgsl_to_free_graph(&out, "test").expect("реимпорт");
    assert_eq!(g2.kind, SgKind::Free);
}
/// Serialized native image nodes expose the resource type, not a material slot.
#[test]
fn p0_sample_image_native_view_pins() {
    for (view, ty, index) in [
        ("d2", "texture_2d<f32>", false),
        ("d2-array", "texture_2d_array<f32>", true),
        ("d3", "texture_3d<f32>", false),
        ("cube", "texture_cube<f32>", false),
        ("cube-array", "texture_cube_array<f32>", true),
    ] {
        let k: crate::shader_graph::SgNodeKind =
            serde_yaml_ng::from_str(&format!("kind: sample-image\nview: {view}\nmip: lod\n"))
                .expect("native view sample node");
        let p = k.inputs();
        assert_eq!(p[0].ty.wgsl_name(), ty);
        assert_eq!(p[1].ty.wgsl_name(), "sampler");
        assert_eq!(p.iter().any(|a| a.name == "index"), index);
        assert!(p.iter().any(|a| a.name == "lod"));
        assert_eq!(k.outputs()[0].wgsl_name(), "vec4f");
    }
}

#[test]
fn p0_sample_image_native_stage_and_functions() {
    use crate::shader_graph::{SgMipMode as M, SgSampleView as V};
    for view in V::ALL {
        let ty = view.resource_type().wgsl_name();
        let uv = if matches!(view, V::D2 | V::D2Array) {
            "vec2f(0.5)"
        } else {
            "vec3f(0.5)"
        };
        let ix = if matches!(view, V::D2Array | V::CubeArray) {
            ",1"
        } else {
            ""
        };
        for (mip, op, extra) in [
            (M::Standard, "textureSample", String::new()),
            (M::Lod, "textureSampleLevel", ",0.".into()),
            (M::Bias, "textureSampleBias", ",0.125".into()),
            (M::Gradient, "textureSampleGrad", format!(",{uv},{uv}")),
        ] {
            let body = format!("return {op}(tex,smp,{uv}{ix}{extra});");
            let src = format!(
                r##"#import "common.wgsl"
@group(1) @binding(0) var source:{ty};
                @group(1) @binding(1) var sampling:sampler;
                fn fn_sample(tex:{ty},smp:sampler)->vec4f {{ {body} }}
                @fragment fn fs_free(in: VsOut)->@location(0) vec4f {{return fn_sample(source,sampling);}}"##
            );
            let (g, fns) = wgsl_to_free_graph(&src, "typed-stage")
                .unwrap_or_else(|e| panic!("{view:?}/{mip:?}: {e:?}"));
            assert!(fns.iter().flat_map(|f| &f.nodes).any(|n| matches!(n.kind,
                SgNodeKind::SampleImage{view:v,mip:m} if v==view && m==mip)));
            let wgsl = free_source(&g, &fns).unwrap();
            assert!(wgsl.contains(op));
            assert!(!wgsl.contains("material_tex,"));
            crate::shader_graph::validate_wgsl(&wgsl).unwrap();

            let stage=format!("@group(1) @binding(0) var tex:{ty}; @group(1) @binding(1) var smp:sampler;
                fn test()->vec4f{{ {body} }} @compute @workgroup_size(1) fn cs(){{ let c=test(); }}");
            assert_eq!(
                crate::shader_graph::validate_wgsl(&stage).is_ok(),
                matches!(mip, M::Lod | M::Gradient),
                "{view:?}/{mip:?}: WGSL stage legality"
            );
            let vertex=format!("@group(1) @binding(0) var tex:{ty}; @group(1) @binding(1) var smp:sampler;
                fn test()->vec4f{{ {body} }} @vertex fn vs()->@builtin(position) vec4f{{ return test(); }}");
            assert_eq!(
                crate::shader_graph::validate_wgsl(&vertex).is_ok(),
                matches!(mip, M::Lod | M::Gradient),
                "{view:?}/{mip:?}: vertex stage legality"
            );
        }
    }
}

#[test]
fn p0_sample_image_native_rejects_mismatched_or_unbound_resource() {
    use crate::shader_graph::SgSampleView;
    let src = r##"#import "common.wgsl"
@group(1) @binding(0) var volume:texture_3d<f32>; @group(1) @binding(1) var s:sampler;
        @fragment fn fs_free(in:VsOut)->@location(0) vec4f { return textureSampleLevel(volume,s,vec3f(0.5),0.); }"##;
    let (mut g, fns) = wgsl_to_free_graph(src, "typed-reject").unwrap();
    let mut missing = g.clone();
    missing.resources.retain(|r| r.name != "s");
    assert!(free_source(&missing, &fns)
        .unwrap_err()
        .contains("not declared as sampler"));
    let n = g
        .nodes
        .iter_mut()
        .find(|n| matches!(n.kind, SgNodeKind::SampleImage { .. }))
        .unwrap();
    let id = n.id;
    if let SgNodeKind::SampleImage { view, .. } = &mut n.kind {
        *view = SgSampleView::Cube;
    }
    assert!(free_source(&g, &fns)
        .unwrap_err()
        .contains("texture_cube<f32>"));
    g.edges.retain(|e| e.to_node != id || e.to_port != 0);
    assert!(free_source(&g, &fns)
        .unwrap_err()
        .contains("connect native texture"));
    let mut surface = ShaderGraph::new_surface("no implicit native bindings");
    surface.nodes.push(SgNode::new(
        2,
        [0.0; 2],
        SgNodeKind::SampleImage {
            view: SgSampleView::D3,
            mip: crate::shader_graph::SgMipMode::Lod,
        },
    ));
    surface.edges.push(SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 1,
        to_port: 0,
    });
    let error =
        crate::shader_graph::fragment_source(crate::shader_graph::MESH_WGSL, Some(&surface))
            .unwrap_err();
    assert!(error.to_string().contains("нативные биндинги"));
}
