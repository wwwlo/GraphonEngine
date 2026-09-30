//! Демо-шейдер-граф → assets/shader_graphs/demo.gsg.
//! Каноническая выгрузка (по образцу scenedump для demo.ges): файл в репо
//! обязан байт-в-байт совпадать с выводом (тест repo_demo_gsg_is_canonical).
//! Запуск из корня репо: cargo run --bin gsgdump -p graphon_render

use graphon_render::shader_graph::{SgEdge, SgKind, SgNode, SgNodeKind, ShaderGraph, SG_VERSION};

fn n(id: u64, x: f32, y: f32, kind: SgNodeKind) -> SgNode {
    SgNode { id, pos: [x, y], kind }
}

fn e(from_node: u64, from_port: u32, to_node: u64, to_port: u32) -> SgEdge {
    SgEdge { from_node, from_port, to_node, to_port }
}

fn demo() -> ShaderGraph {
    ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "Демо: текстура, полосы roughness, пульс свечения".into(),
        nodes: vec![
            // Альбедо: цвет материала × альбедо-текстура.
            n(1, 40.0, 40.0, SgNodeKind::ObjectAlbedo),
            n(2, 40.0, 160.0, SgNodeKind::SampleTexture),
            n(3, 260.0, 90.0, SgNodeKind::Multiply),
            // Шероховатость: mix(0.3, 0.9, fract(uv.x × 8)) — полосы без
            // зеркальных нулей (урок смоука SG2: голый fract давал блеск
            // солнца на всю грань).
            n(4, 40.0, 300.0, SgNodeKind::Uv),
            n(13, 200.0, 300.0, SgNodeKind::SplitVec2),
            n(5, 340.0, 300.0, SgNodeKind::Multiply),
            n(6, 200.0, 380.0, SgNodeKind::ConstantScalar { value: 8.0 }),
            n(7, 480.0, 300.0, SgNodeKind::Fract),
            n(15, 620.0, 300.0, SgNodeKind::Lerp),
            n(16, 560.0, 420.0, SgNodeKind::ConstantScalar { value: 0.3 }),
            n(17, 640.0, 420.0, SgNodeKind::ConstantScalar { value: 0.9 }),
            // Свечение: base_color × |sin(t)| × 0.1 — цветной мягкий пульс
            // (урок смоука SG2: серый 0.21 в лоб выжигал LightBuffer).
            n(9, 40.0, 470.0, SgNodeKind::Time),
            n(10, 200.0, 470.0, SgNodeKind::Sin),
            n(11, 340.0, 470.0, SgNodeKind::Abs),
            n(12, 480.0, 470.0, SgNodeKind::Multiply),
            n(14, 480.0, 550.0, SgNodeKind::ConstantScalar { value: 0.1 }),
            n(18, 480.0, 200.0, SgNodeKind::Multiply),
            n(8, 700.0, 160.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 3, 0),
            e(2, 0, 3, 1),
            e(4, 0, 13, 0),
            e(13, 0, 5, 0), // uv.x
            e(6, 0, 5, 1),
            e(5, 0, 7, 0),
            e(16, 0, 15, 0),
            e(17, 0, 15, 1),
            e(7, 0, 15, 2),
            e(15, 0, 8, 1), // roughness
            e(3, 0, 8, 0),  // base_color
            e(9, 0, 10, 0),
            e(10, 0, 11, 0),
            e(11, 0, 12, 0),
            e(14, 0, 12, 1),
            e(3, 0, 18, 0),
            e(12, 0, 18, 1),
            e(18, 0, 8, 3), // emissive
        ],
    }
}

/// Демо glass-граф: лёгкий холодный tint (урок смоука SG3: tint = альбедо
/// гасил зеркальный блеск — стекло смотрится живее с константным оттенком).
fn demo_glass() -> ShaderGraph {
    ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Glass,
        name: "Демо-стекло: холодный tint".into(),
        nodes: vec![
            n(1, 60.0, 80.0, SgNodeKind::ConstantColor { value: [0.92, 0.97, 1.0] }),
            n(2, 340.0, 80.0, SgNodeKind::GlassOutput),
        ],
        edges: vec![e(1, 0, 2, 0)],
    }
}

/// Демо пост-граф: пульс яркости экрана color × (0.7 + 0.3·|sin t|).
fn demo_post() -> ShaderGraph {
    ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Post,
        name: "Демо-пост: пульс яркости".into(),
        nodes: vec![
            n(1, 60.0, 60.0, SgNodeKind::SceneColor),
            n(2, 60.0, 200.0, SgNodeKind::Time),
            n(3, 200.0, 200.0, SgNodeKind::Sin),
            n(4, 340.0, 200.0, SgNodeKind::Abs),
            n(5, 480.0, 200.0, SgNodeKind::Multiply),
            n(6, 340.0, 320.0, SgNodeKind::ConstantScalar { value: 0.3 }),
            n(7, 620.0, 200.0, SgNodeKind::Add),
            n(8, 480.0, 320.0, SgNodeKind::ConstantScalar { value: 0.7 }),
            n(9, 760.0, 120.0, SgNodeKind::Multiply),
            n(10, 940.0, 120.0, SgNodeKind::PostOutput),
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
    }
}

fn main() {
    // GRAPHON_SG_WGSL=путь.gsg — напечатать сгенерированный WGSL графа
    // (отладка кодогенерации без запуска рендера) и выйти.
    if let Ok(rel) = std::env::var("GRAPHON_SG_WGSL") {
        let text = std::fs::read_to_string(&rel).expect("чтение .gsg");
        let g = ShaderGraph::from_gsg_str(&text).expect("разбор .gsg");
        let (template, _) = graphon_render::shader_graph::template_for(g.kind);
        let src = graphon_render::shader_graph::fragment_source(template, Some(&g))
            .expect("кодогенерация");
        println!("{src}");
        return;
    }
    let default_dir = std::path::Path::new("assets/shader_graphs");
    std::fs::create_dir_all(default_dir).expect("создание каталога ассетов");
    for (name, graph) in [
        ("demo.gsg", demo()),
        ("demo_glass.gsg", demo_glass()),
        ("demo_post.gsg", demo_post()),
    ] {
        let path = std::env::args()
            .nth(1)
            .unwrap_or_else(|| default_dir.join(name).to_string_lossy().into_owned());
        let text = graph.to_gsg_string().expect("сериализация демо-графа");
        std::fs::write(&path, &text).expect("запись демо-графа");
        println!("{path}: {} байт", text.len());
        if std::env::args().nth(1).is_some() {
            break; // явный путь — один файл
        }
    }
}
