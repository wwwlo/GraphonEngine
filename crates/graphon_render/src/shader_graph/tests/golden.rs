use super::*;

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
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    assert_eq!(
        norm(&fragment_source(MESH_WGSL, Some(&g)).unwrap()),
        norm(include_str!("../../../tests/golden/surface_min.wgsl"))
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
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    assert_eq!(
        norm(&fragment_source(GLASS_WGSL, Some(&gg)).unwrap()),
        norm(include_str!("../../../tests/golden/glass_min.wgsl"))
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
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    assert_eq!(
        norm(&fragment_source(COMPUTE_WGSL, Some(&gc)).unwrap()),
        norm(include_str!("../../../tests/golden/compute_min.wgsl"))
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
        norm(include_str!("../../../tests/golden/surface_unlit.wgsl"))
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
            "../../../tests/golden/surface_custom_lighting.wgsl"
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
        post_stage: Default::default(),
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
        post_stage: Default::default(),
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
        post_stage: Default::default(),
        render_state: SgRenderState::default(),
        probe: None,
    };
    std::fs::write(
        "tests/golden/compute_min.wgsl",
        fragment_source(COMPUTE_WGSL, Some(&compute)).unwrap(),
    )
    .unwrap();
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
        post_stage: Default::default(),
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
    let norm = |s: &str| {
        s.replace(
            '\u{0d}', "
",
        )
    };
    assert_eq!(
        norm(&src),
        norm(include_str!("../../../tests/golden/sg_shadow_min.wgsl"))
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
        post_stage: Default::default(),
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
