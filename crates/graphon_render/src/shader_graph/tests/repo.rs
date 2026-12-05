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
