use super::*;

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
        let canonical = g.to_gsg_string().unwrap();
        if text.starts_with("version: 3") {
            assert_eq!(canonical, text, "{} is not canonical", path.display());
        } else {
            // Legacy assets are migrated on load; the migrated form must be stable.
            assert_eq!(
                ShaderGraph::from_gsg_str(&canonical)
                    .unwrap()
                    .to_gsg_string()
                    .unwrap(),
                canonical
            );
        }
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

#[test]
fn triplanar_functions_compile_together_on_surface() {
    use SgNodeKind::*;
    let mut surface = ShaderGraph::new_surface("Triplanar");
    let output = surface.nodes[0].id;
    let mut functions = HashMap::new();
    for (id, name, role, port) in [
        (10, "Triplanar", SgTextureObj::MaterialColor, 0),
        (20, "TriplanarNormal", SgTextureObj::MaterialData, 4),
    ] {
        let path = format!("shader_graphs/functions/Mapping/{name}.gsf");
        let text = std::fs::read_to_string(format!(
            "{}/../../assets/{path}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let graph = ShaderGraph::from_gsg_str(&text).unwrap();
        let canonical = graph.to_gsg_string().unwrap();
        assert_eq!(
            ShaderGraph::from_gsg_str(&canonical)
                .unwrap()
                .to_gsg_string()
                .unwrap(),
            canonical
        );
        let mut args = Vec::new();
        let mut rets = Vec::new();
        let mut samples = 0;
        for node in &graph.nodes {
            match &node.kind {
                SampleTexture { ty, space, .. } => {
                    samples += 1;
                    assert_eq!(*ty == SgTexType::Normal, role == SgTextureObj::MaterialData);
                    assert_eq!(*space, SgNormalSpace::Tangent);
                }
                FunctionInput { name, ty, default } => args.push(SgFnPin {
                    name: name.clone(),
                    ty: ty.clone(),
                    default: default.clone(),
                }),
                FunctionOutput { outputs } => rets = outputs.clone(),
                CustomExpr { .. } | TriplanarTexture { .. } => panic!("expected plain nodes"),
                _ => {}
            }
        }
        assert_eq!(samples, 3);
        assert_eq!(rets[0].name, if port == 0 { "rgb" } else { "normalTS" });
        surface.nodes.push(n(
            id,
            0.,
            0.,
            BakedTextureAsset2D {
                layer: 2,
                generation: Some(1),
                role,
            },
        ));
        surface.nodes.push(n(
            id + 1,
            0.,
            0.,
            FunctionCall {
                name: graph.name.clone(),
                uid: 0,
                path: path.clone(),
                args,
                rets,
            },
        ));
        surface
            .edges
            .extend([e(id, 0, id + 1, 0), e(id + 1, 0, output, port)]);
        functions.insert((0, path), graph);
    }
    let source = fragment_source_with(
        MESH_WGSL,
        &surface,
        &BTreeMap::new(),
        &FnMap(functions),
        &SgCustomParams::default(),
    )
    .unwrap();

    validate_wgsl(&source).unwrap();
    assert!(source.contains("sg_resource_sample_grad(tex,"));
    assert!(source.contains("sg_material_normal(material_data_tex, i32(tex.x)"));
}
