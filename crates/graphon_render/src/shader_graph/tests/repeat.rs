use super::functions::fn_map;
use super::*;

fn repeat_node(id: u64, zone: u64, input: bool, accs: u32, breakable: bool) -> SgNode {
    let kind = if input {
        SgNodeKind::RepeatInput {
            zone,
            accs,
            breakable,
        }
    } else {
        SgNodeKind::RepeatOutput {
            zone,
            accs,
            breakable,
        }
    };
    n(id, 0.0, 0.0, kind)
}

fn two_state_graph() -> ShaderGraph {
    let mut g = ShaderGraph::new_surface("repeat-два-состояния");
    g.nodes = vec![
        n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 3.0 }),
        n(2, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
        n(3, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
        repeat_node(10, 10, true, 2, true),
        repeat_node(11, 10, false, 2, true),
        n(4, 0.0, 0.0, SgNodeKind::Add),
        n(12, 0.0, 0.0, SgNodeKind::SurfaceOutput),
    ];
    g.edges = vec![
        e(1, 0, 10, 0),  // Iterations
        e(2, 0, 10, 1),  // Initial 0
        e(3, 0, 10, 2),  // Initial 1
        e(10, 0, 4, 0),  // Index
        e(10, 1, 4, 1),  // State 0
        e(4, 0, 11, 0),  // Next 0
        e(10, 2, 11, 1), // Next 1 = State 1
        e(11, 0, 12, 3), // Result 0 → emissive
    ];
    g
}

#[test]
fn repeat_pair_lowers_to_set_loop_and_remapped_edges() {
    let lowered = lower_repeats(&two_state_graph()).expect("корректная Repeat-пара");
    assert_eq!(lowered.nodes.len(), 6);
    let loop_node = lowered
        .nodes
        .iter()
        .find(|node| node.id == 10)
        .expect("Loop на месте Repeat Input");
    assert!(matches!(
        loop_node.kind,
        SgNodeKind::RepeatCore {
            fold: SgFold::Set,
            accs: 2,
            breakable: true,
        }
    ));
    assert!(lowered
        .nodes
        .iter()
        .all(|node| node.kind.repeat_zone().is_none()));
    let edges: std::collections::BTreeSet<_> = lowered
        .edges
        .iter()
        .map(|edge| (edge.from_node, edge.from_port, edge.to_node, edge.to_port))
        .collect();
    for expected in [
        (1, 0, 10, 0),
        (2, 0, 10, 1),
        (3, 0, 10, 3),
        (10, 2, 4, 0),
        (10, 3, 4, 1),
        (4, 0, 10, 2),
        (10, 4, 10, 4),
        (10, 0, 12, 3),
    ] {
        assert!(
            edges.contains(&expected),
            "нет ребра {expected:?}: {edges:?}"
        );
    }
}

#[test]
fn repeat_pair_matches_its_lowered_wgsl() {
    let graph = two_state_graph();
    let lowered = lower_repeats(&graph).expect("понижение");
    let direct = fragment_source(MESH_WGSL, Some(&graph)).expect("WGSL из Repeat");
    let manual = fragment_source(MESH_WGSL, Some(&lowered)).expect("WGSL из Loop(Set)");
    assert_eq!(direct, manual);
    validate_wgsl(&direct).expect("naga принимает Repeat");
    assert!(direct.contains(&format!(
        "var sg10_acc1 = sg_params.data[{c2}].x;",
        c2 = SG_CONST_BASE + 2
    )));
    assert!(direct.contains("let sg10_prev0 = sg10_acc0;"));
    assert!(direct.contains("let sg10_out0 = sg10_acc0;"));
}

#[test]
fn repeat_nested_zones_generate_valid_wgsl() {
    let mut g = ShaderGraph::new_surface("repeat-вложенный");
    g.nodes = vec![
        repeat_node(10, 10, true, 1, false),
        repeat_node(11, 10, false, 1, false),
        repeat_node(20, 20, true, 1, false),
        repeat_node(21, 20, false, 1, false),
        n(30, 0.0, 0.0, SgNodeKind::SurfaceOutput),
    ];
    g.edges = vec![
        e(10, 1, 20, 1), // внешнее State → Initial внутренней зоны
        e(20, 1, 21, 0), // внутреннее State → Next
        e(21, 0, 11, 0), // внутренний Result → внешний Next
        e(11, 0, 30, 3), // внешний Result → emissive
    ];
    let src = fragment_source(MESH_WGSL, Some(&g)).expect("вложенные Repeat");
    validate_wgsl(&src).expect("naga принимает вложенные Repeat");
    let outer = src.find("for (var sg10_i").expect("внешний цикл");
    let inner = src.find("for (var sg20_i").expect("внутренний цикл");
    assert!(outer < inner);
}

#[test]
fn repeat_yaml_defaults_roundtrip() {
    let mut g = ShaderGraph::new_surface("repeat-yaml");
    g.nodes.push(repeat_node(10, 10, true, 1, false));
    g.nodes.push(repeat_node(11, 10, false, 1, false));
    let yaml = g.to_gsg_string().expect("YAML");
    assert!(yaml.contains("kind: repeat-input"));
    assert!(yaml.contains("kind: repeat-output"));
    assert!(!yaml.contains("accs:"));
    assert!(!yaml.contains("breakable:"));
    let read = ShaderGraph::from_gsg_str(&yaml).expect("round-trip");
    assert_eq!(read.nodes[1].kind.repeat_shape(), Some((10, 1, false)));
    assert_eq!(read.nodes[2].kind.repeat_shape(), Some((10, 1, false)));
    assert_eq!(read.to_gsg_string().unwrap(), yaml);
}

#[test]
fn repeat_rejects_missing_partner_and_shape_mismatch() {
    let mut missing = ShaderGraph::new_surface("repeat-сирота");
    missing.nodes.push(repeat_node(10, 10, true, 1, false));
    assert!(matches!(
        lower_repeats(&missing),
        Err(SgError::BadRepeat { node: 10, .. })
    ));

    let mut mismatch = two_state_graph();
    mismatch.nodes[4].kind = SgNodeKind::RepeatOutput {
        zone: 10,
        accs: 1,
        breakable: true,
    };
    assert!(matches!(
        lower_repeats(&mismatch),
        Err(SgError::BadRepeat { node: 11, .. })
    ));
}

#[test]
fn repeat_pair_collapse_preserves_wgsl_and_rejects_split() {
    let graph = two_state_graph();
    let before = fragment_source(MESH_WGSL, Some(&graph)).expect("исходный Repeat");
    let mut split = graph.clone();
    assert!(collapse(&mut split, &[10], "разделённая зона").is_err());

    let mut collapsed = graph;
    collapse(&mut collapsed, &[10, 11], "Repeat-зона").expect("пара сворачивается");
    let after = fragment_source(MESH_WGSL, Some(&collapsed)).expect("Repeat после flatten");
    assert_eq!(before, after);
}

#[test]
fn repeat_inside_gsf_compiles_into_function_body() {
    let pin = |name: &str| SgFnPin {
        name: name.into(),
        ty: "f32".into(),
        default: String::new(),
    };
    let mut function = ShaderGraph::new_function("repeat_fn");
    function.nodes = vec![
        n(
            1,
            0.0,
            0.0,
            SgNodeKind::FunctionInput {
                name: "n".into(),
                ty: "f32".into(),
                default: "1.0".into(),
            },
        ),
        repeat_node(10, 10, true, 1, false),
        repeat_node(11, 10, false, 1, false),
        n(
            12,
            0.0,
            0.0,
            SgNodeKind::FunctionOutput {
                outputs: vec![pin("result")],
            },
        ),
    ];
    function.edges = vec![
        e(1, 0, 10, 0),
        e(10, 0, 11, 0), // Next = Index
        e(11, 0, 12, 0),
    ];

    let mut surface = ShaderGraph::new_surface("repeat-вызов-функции");
    surface.nodes.push(n(
        20,
        0.0,
        0.0,
        SgNodeKind::FunctionCall {
            name: "repeat_fn".into(),
            uid: 90,
            path: "shader_graphs/functions/repeat_fn.gsf".into(),
            args: vec![pin("n")],
            rets: vec![pin("result")],
        },
    ));
    surface
        .nodes
        .push(n(21, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 4.0 }));
    surface.edges.push(e(21, 0, 20, 0));
    surface.edges.push(e(20, 0, 1, 3));
    let functions = fn_map(vec![(
        "shader_graphs/functions/repeat_fn.gsf",
        90,
        function,
    )]);
    let src = fragment_source_with(
        MESH_WGSL,
        &surface,
        &BTreeMap::new(),
        &functions,
        &SgCustomParams::default(),
    )
    .expect("Repeat внутри .gsf");
    validate_wgsl(&src).expect("naga принимает Repeat в .gsf");
    assert!(src.contains("fn sg_fn_repeat_fn"));
    assert!(src.contains("for (var sg10_i"));
}

#[test]
fn legacy_loop_yaml_migrates_to_repeat_pair_with_explicit_fold() {
    let yaml = r#"version: 2
kind: surface
name: legacy-loop
nodes:
- id: 1
  pos: [400.0, 40.0]
  kind: surface-output
- id: 2
  pos: [40.0, 40.0]
  kind: loop
  fold: add
edges:
- from_node: 2
  from_port: 0
  to_node: 1
  to_port: 3
"#;
    let graph = ShaderGraph::from_gsg_str(yaml).expect("старый Loop читается");
    assert!(graph
        .nodes
        .iter()
        .any(|node| matches!(node.kind, SgNodeKind::RepeatInput { zone: 2, .. })));
    assert!(graph
        .nodes
        .iter()
        .any(|node| matches!(node.kind, SgNodeKind::RepeatOutput { zone: 2, .. })));
    assert!(graph
        .nodes
        .iter()
        .any(|node| matches!(node.kind, SgNodeKind::Add)));
    assert!(!graph
        .nodes
        .iter()
        .any(|node| matches!(node.kind, SgNodeKind::RepeatCore { .. })));
    let canonical = graph.to_gsg_string().expect("Repeat YAML");
    assert!(!canonical.contains("kind: loop"));
    assert!(!canonical.contains("kind: repeat-core"));
    let mut core = ShaderGraph::new_surface("legacy-loop");
    core.nodes = vec![
        n(1, 400.0, 40.0, SgNodeKind::SurfaceOutput),
        n(
            2,
            40.0,
            40.0,
            SgNodeKind::RepeatCore {
                fold: SgFold::Add,
                accs: 1,
                breakable: false,
            },
        ),
    ];
    core.edges = vec![e(2, 0, 1, 3)];
    let expected = fragment_source(MESH_WGSL, Some(&core)).expect("исходный RepeatCore");
    let src = fragment_source(MESH_WGSL, Some(&graph)).expect("мигрированный Repeat");
    assert_eq!(src, expected, "неподключённый body сохраняет прежний WGSL");
    validate_wgsl(&src).expect("naga принимает мигрированный Repeat");
}
