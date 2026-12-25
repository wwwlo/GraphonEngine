//! Демо-шейдер-граф → assets/shader_graphs/demo.gsg.
//! Каноническая выгрузка (по образцу scenedump для demo.ges): файл в репо
//! обязан байт-в-байт совпадать с выводом (тест repo_demo_gsg_is_canonical).
//! Запуск из корня репо: cargo run --bin gsgdump -p graphon_render

use graphon_render::shader_graph::{
    SgEdge, SgFold, SgKind, SgNode, SgNodeKind, ShaderGraph, SG_VERSION,
};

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

fn demo() -> ShaderGraph {
    ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "Демо: текстура, полосы roughness, пульс свечения".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            // Альбедо: цвет материала × альбедо-текстура.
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
        render_state: graphon_render::shader_graph::SgRenderState::default(),
        probe: None,
    }
}

/// Демо glass-граф: лёгкий холодный tint (урок смоука SG3: tint = альбедо
/// гасил зеркальный блеск — стекло смотрится живее с константным оттенком).
fn demo_glass() -> ShaderGraph {
    ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Glass,
        name: "Демо-стекло: холодный tint".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(
                1,
                60.0,
                80.0,
                SgNodeKind::ConstantColor {
                    value: [0.92, 0.97, 1.0],
                },
            ),
            n(2, 340.0, 80.0, SgNodeKind::GlassOutput),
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
        render_state: graphon_render::shader_graph::SgRenderState::default(),
        probe: None,
    }
}

/// Демо пост-граф: пульс яркости экрана color × (0.7 + 0.3·|sin t|).
fn demo_post() -> ShaderGraph {
    ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Post,
        name: "Демо-пост: пульс яркости".into(),
        params: Vec::new(),
        consts: Vec::new(),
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
        render_state: graphon_render::shader_graph::SgRenderState::default(),
        probe: None,
    }
}

/// Демо-пост с циклом (кросс-класс SG12): кольцевая свёртка — Loop
/// суммирует 12 тапов scene_color на кольце вокруг пикселя, усредняет.
/// Тело цикла — uv + (cos,sin)(index·2π/12)·r → SceneColor.
fn demo_loop_post() -> ShaderGraph {
    ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Post,
        name: "Демо-пост: кольцевая свёртка (Loop)".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 60.0, 60.0, SgNodeKind::ConstantScalar { value: 12.0 }), // count
            n(
                2,
                60.0,
                300.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                3,
                60.0,
                460.0,
                SgNodeKind::ConstantColor {
                    value: [0.0, 0.0, 0.0],
                },
            ), // init
            // Тело: угол = index·(2π/12); смещение = (cos, sin)·r.
            n(4, 300.0, 300.0, SgNodeKind::Uv),
            n(
                5,
                300.0,
                60.0,
                SgNodeKind::ConstantScalar {
                    value: std::f32::consts::FRAC_PI_6,
                },
            ), // 2π/12
            n(6, 460.0, 180.0, SgNodeKind::Multiply),
            n(7, 620.0, 120.0, SgNodeKind::Cos),
            n(8, 620.0, 240.0, SgNodeKind::Sin),
            n(9, 780.0, 180.0, SgNodeKind::CombineVec2),
            n(10, 620.0, 40.0, SgNodeKind::ConstantScalar { value: 0.006 }), // r, uv
            n(11, 940.0, 180.0, SgNodeKind::Multiply),
            n(12, 1100.0, 300.0, SgNodeKind::Add),
            n(13, 1260.0, 180.0, SgNodeKind::SceneColor),
            // Усреднение суммы → выход.
            n(
                14,
                300.0,
                560.0,
                SgNodeKind::ConstantScalar { value: 0.083333336 },
            ), // 1/12
            n(15, 180.0, 420.0, SgNodeKind::Multiply),
            n(16, 180.0, 600.0, SgNodeKind::PostOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),  // count
            e(3, 0, 2, 1),  // init
            e(2, 1, 6, 0),  // index → угол
            e(5, 0, 6, 1),  // × 2π/12
            e(6, 0, 7, 0),  // cos
            e(6, 0, 8, 0),  // sin
            e(7, 0, 9, 0),  // dir.x
            e(8, 0, 9, 1),  // dir.y
            e(9, 0, 11, 0), // dir → смещение
            e(10, 0, 11, 1),
            e(4, 0, 12, 0), // uv + смещение
            e(11, 0, 12, 1),
            e(12, 0, 13, 0), // tap_uv → сэмпл
            e(13, 0, 2, 2),  // body
            e(2, 0, 15, 0),  // сумма → усреднение
            e(14, 0, 15, 1),
            e(15, 0, 16, 0), // sg_color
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
        render_state: graphon_render::shader_graph::SgRenderState::default(),
        probe: None,
    }
}

/// Демо toon-графа (SG12): кастомное освещение поверх сэмпла Unigine «Loop».
/// Солнце — трёхполосный cel через Step по NdotL × тень атласа; точечные
/// огни — цикл-свёртка (per-light toon-полоса × квадратичный фаллофф);
/// ambient — плоская подложка. custom_lighting = 2: light-пасс и GI
/// пропускают эти пиксели (материал сам себе свет).
fn demo_toon() -> ShaderGraph {
    ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "Демо-toon: cel-полосы, тень атласа, цикл точечных (SG12)".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            // ── Солнце: band = step(0.15)·0.6 + step(0.55)·0.4 ──
            n(1, 40.0, 40.0, SgNodeKind::Normal),
            n(2, 40.0, 160.0, SgNodeKind::SunDirection),
            n(3, 220.0, 90.0, SgNodeKind::Dot),
            n(4, 220.0, 220.0, SgNodeKind::ConstantScalar { value: 0.15 }),
            n(5, 380.0, 60.0, SgNodeKind::Step),
            n(6, 220.0, 300.0, SgNodeKind::ConstantScalar { value: 0.55 }),
            n(7, 380.0, 260.0, SgNodeKind::Step),
            n(8, 380.0, 360.0, SgNodeKind::ConstantScalar { value: 0.6 }),
            n(9, 520.0, 60.0, SgNodeKind::Multiply),
            n(10, 380.0, 440.0, SgNodeKind::ConstantScalar { value: 0.4 }),
            n(11, 520.0, 260.0, SgNodeKind::Multiply),
            n(12, 660.0, 160.0, SgNodeKind::Add),
            // Тень атласа × радианс солнца.
            n(13, 660.0, 360.0, SgNodeKind::ShadowAtten),
            n(14, 800.0, 260.0, SgNodeKind::Multiply),
            n(15, 800.0, 380.0, SgNodeKind::SunColor),
            n(16, 940.0, 320.0, SgNodeKind::Multiply),
            // ── Точечные: цикл-свёртка (тело — toon-полоса × фаллофф) ──
            n(20, 40.0, 560.0, SgNodeKind::NumPointLights),
            n(
                21,
                1180.0,
                300.0,
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            n(
                22,
                940.0,
                560.0,
                SgNodeKind::ConstantColor {
                    value: [0.0, 0.0, 0.0],
                },
            ),
            n(23, 1180.0, 520.0, SgNodeKind::PointLightByIndex),
            // Тело цикла: дубли нормали/позиции — узлы тела не делятся с
            // внешним графом (валидация LoopBodyLeak).
            n(24, 900.0, 660.0, SgNodeKind::WorldPos),
            n(25, 1360.0, 620.0, SgNodeKind::Subtract),
            n(27, 1520.0, 620.0, SgNodeKind::Divide),
            n(28, 1680.0, 620.0, SgNodeKind::Dot),
            n(29, 1840.0, 620.0, SgNodeKind::OneMinus),
            n(30, 2000.0, 620.0, SgNodeKind::Multiply),
            n(31, 1840.0, 740.0, SgNodeKind::Max),
            n(32, 1680.0, 820.0, SgNodeKind::ConstantScalar { value: 0.0 }),
            n(
                33,
                1680.0,
                500.0,
                SgNodeKind::ConstantScalar { value: 0.35 },
            ),
            n(34, 1840.0, 460.0, SgNodeKind::Step),
            n(35, 2000.0, 520.0, SgNodeKind::Multiply),
            n(36, 2140.0, 460.0, SgNodeKind::Multiply),
            n(40, 900.0, 780.0, SgNodeKind::Normal),
            n(41, 1360.0, 740.0, SgNodeKind::Normalize),
            n(42, 1680.0, 700.0, SgNodeKind::Dot),
            // ── Сборка: солнце + цикл + ambient, ×albedo ×0.35 (урок
            // смоуков SG2: голый радианс выжигает LightBuffer), режим 2.
            n(43, 40.0, 940.0, SgNodeKind::ConstantScalar { value: 2.0 }),
            n(50, 1180.0, 60.0, SgNodeKind::AmbientSky),
            n(
                51,
                1180.0,
                180.0,
                SgNodeKind::ConstantScalar { value: 0.35 },
            ),
            n(52, 1340.0, 100.0, SgNodeKind::Multiply),
            n(53, 2320.0, 300.0, SgNodeKind::Add),
            n(54, 2460.0, 180.0, SgNodeKind::Add),
            n(56, 40.0, 1060.0, SgNodeKind::ObjectAlbedo),
            n(57, 2600.0, 300.0, SgNodeKind::Multiply),
            n(58, 40.0, 1180.0, SgNodeKind::ConstantScalar { value: 0.35 }),
            n(59, 2740.0, 240.0, SgNodeKind::Multiply),
            n(55, 2880.0, 180.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![
            e(1, 0, 3, 0),
            e(2, 0, 3, 1), // NdotL солнца
            e(4, 0, 5, 0),
            e(3, 0, 5, 1),
            e(6, 0, 7, 0),
            e(3, 0, 7, 1),
            e(5, 0, 9, 0),
            e(8, 0, 9, 1),
            e(7, 0, 11, 0),
            e(10, 0, 11, 1),
            e(9, 0, 12, 0),
            e(11, 0, 12, 1),
            e(12, 0, 14, 0),
            e(13, 0, 14, 1), // × тень
            e(14, 0, 16, 0),
            e(15, 0, 16, 1), // × радианс
            // Цикл: счётчик огней кадра, чёрный аккумулятор.
            e(20, 0, 21, 0),
            e(22, 0, 21, 1),
            e(21, 1, 23, 0), // index → огонь
            // Тело: to_light = pos − world; квадратичный фаллофф по (d/r)².
            e(23, 0, 25, 0),
            e(24, 0, 25, 1),
            e(25, 0, 27, 0),
            e(23, 1, 27, 1), // ÷ radius (сплат)
            e(27, 0, 28, 0),
            e(27, 0, 28, 1), // (d/r)²
            e(28, 0, 29, 0),
            e(29, 0, 30, 0),
            e(30, 0, 31, 0),
            e(32, 0, 31, 1), // max(x², 0)
            e(40, 0, 42, 0),
            e(25, 0, 41, 0),
            e(41, 0, 42, 1), // NdotL огня
            e(33, 0, 34, 0),
            e(42, 0, 34, 1),
            e(31, 0, 35, 0),
            e(34, 0, 35, 1),
            e(35, 0, 36, 0),
            e(23, 2, 36, 1), // × color огня
            e(36, 0, 21, 2), // → body
            // Сборка: солнце + цикл + ambient → ×albedo ×0.35 → emissive;
            // режим 2 (без GI).
            e(16, 0, 53, 0),
            e(21, 0, 53, 1),
            e(53, 0, 54, 0),
            e(52, 0, 54, 1),
            e(54, 0, 57, 0),
            e(56, 0, 57, 1), // × albedo материала
            e(57, 0, 59, 0),
            e(58, 0, 59, 1), // × 0.35 — калибровка яркости
            e(59, 0, 55, 3), // emissive
            e(43, 0, 55, 5), // custom_lighting = 2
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
        render_state: graphon_render::shader_graph::SgRenderState::default(),
        probe: None,
    }
}

/// Демо compute-граф (SG15): пульс серого по всему экрану — дымовая
/// проверка стека (кадр реально пересчитывается каждый тик).
fn demo_compute() -> ShaderGraph {
    ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Compute,
        name: "Демо-compute: пульс серого".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 60.0, 60.0, SgNodeKind::Time),
            n(2, 220.0, 60.0, SgNodeKind::Sin),
            n(3, 380.0, 60.0, SgNodeKind::Abs),
            n(4, 540.0, 60.0, SgNodeKind::Multiply),
            n(5, 540.0, 200.0, SgNodeKind::ConstantScalar { value: 0.5 }),
            n(6, 720.0, 60.0, SgNodeKind::ComputeOutput),
        ],
        edges: vec![
            e(1, 0, 2, 0),
            e(2, 0, 3, 0),
            e(3, 0, 4, 0),
            e(5, 0, 4, 1),
            e(4, 0, 6, 0),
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
        render_state: graphon_render::shader_graph::SgRenderState::default(),
        probe: None,
    }
}

fn demo_particle_alpha() -> ShaderGraph {
    // Пустой particle output сохраняет общий textured/flipbook/flow-путь:
    // это эталон built-in ↔ Shader Graph, а не отдельный sampling-стек.
    ShaderGraph::new_particle("Демо Particle Alpha (textured)")
}

fn main() {
    // GRAPHON_SG_WGSL=путь.gsg — напечатать сгенерированный WGSL графа
    // (отладка кодогенерации без запуска рендера) и выйти.
    if let Ok(rel) = std::env::var("GRAPHON_SG_WGSL") {
        let text = std::fs::read_to_string(&rel).expect("чтение .gsg");
        let g = ShaderGraph::from_gsg_str(&text).expect("разбор .gsg");
        let (template, _) = graphon_render::shader_graph::template_for(g.kind)
            .expect("шаблонный класс (Free/Functiondump-веткой не поддерживаются)");
        let src = graphon_render::shader_graph::fragment_source(template, Some(&g))
            .expect("кодогенерация");
        println!("{src}");
        return;
    }
    // GRAPHON_SG_CANON=путь.gsg — перезаписать файл каноничной
    // сериализацией (починка «не каноничен» repo-теста без ручной правки
    // порядка рёбер/полей) и выйти.
    if let Ok(rel) = std::env::var("GRAPHON_SG_CANON") {
        let text = std::fs::read_to_string(&rel).expect("чтение .gsg");
        let g = ShaderGraph::from_gsg_str(&text).expect("разбор .gsg");
        let out = g.to_gsg_string().expect("сериализация .gsg");
        std::fs::write(&rel, &out).expect("запись .gsg");
        println!("{rel}: {} байт", out.len());
        return;
    }
    let default_dir = std::path::Path::new("assets/shader_graphs");
    std::fs::create_dir_all(default_dir).expect("создание каталога ассетов");
    let demos = [
        ("demo.gsg", demo()),
        ("demo_glass.gsg", demo_glass()),
        ("demo_post.gsg", demo_post()),
        ("demo_loop_post.gsg", demo_loop_post()),
        ("demo_toon.gsg", demo_toon()),
        ("demo_compute.gsg", demo_compute()),
        ("demo_particle_alpha.gsg", demo_particle_alpha()),
    ];
    match std::env::args().nth(1) {
        None => {
            for (name, graph) in &demos {
                let path = default_dir.join(name);
                let text = graph.to_gsg_string().expect("сериализация демо-графа");
                std::fs::write(&path, &text).expect("запись демо-графа");
                println!("{}: {} байт", path.display(), text.len());
            }
        }
        // Явный путь — один файл; имя файла выбирает демо (отладка WGSL:
        // GRAPHON_SG_WGSL=assets/shader_graphs/demo_toon.gsg).
        Some(arg) => {
            let want = std::path::Path::new(&arg)
                .file_name()
                .and_then(|s| s.to_str());
            let graph = demos
                .iter()
                .find(|(name, _)| Some(*name) == want)
                .map(|(_, g)| g)
                .unwrap_or(&demos[0].1);
            let text = graph.to_gsg_string().expect("сериализация демо-графа");
            std::fs::write(&arg, &text).expect("запись демо-графа");
            println!("{arg}: {} байт", text.len());
        }
    }
}
