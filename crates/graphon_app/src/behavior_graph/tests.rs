//! Тесты behavior-графов (.geb): парсинг, компиляция, исполнение, генераторы шаблонов (этап R1: механический вынос без изменения логики).

/// Шаблон assets/behaviors/patrol.geb (55): парсится каноникой,
/// компилируется (петля «прибыл» 2↔4) и гоняет агента туда-обратно
/// по навмешу — ping-пong между двумя точками.
#[test]
fn patrol_template_parses_and_ticks() {
    let text = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/behaviors/patrol.geb"
    ));
    let g = crate::behavior_graph::load_geb_str(text).expect("patrol.geb парсится");
    assert_eq!(g.name, "patrol");
    let plan = g
        .compile(&bg_registry())
        .expect("патрульная петля компилируется");
    assert_eq!(plan.graph.nodes.len(), 12, "шаблон патруля: 12 нод");

    // Ходка: пол 16×16, агент стартует у (-6,-6), патрулирует к
    // (6,6) и обратно. Две точки — обе проходимы.
    let floor = {
        let (a, b, c, d) = (
            glam::vec3(-8.0, 0.0, -8.0),
            glam::vec3(-8.0, 0.0, 8.0),
            glam::vec3(8.0, 0.0, 8.0),
            glam::vec3(8.0, 0.0, -8.0),
        );
        vec![[a, b, c], [a, c, d]]
    };
    let nav = crate::nav::bake(&floor, &crate::nav::NavBakeConfig::default()).unwrap();
    let from = glam::vec3(-6.0, 0.0, -6.0);
    let to = glam::vec3(6.0, 0.0, 6.0);
    let path = crate::nav::find_path(&nav, from, to).expect("путь A→B");
    assert!(path.len() >= 2);
    let back = crate::nav::find_path(&nav, to, from).expect("путь B→A");
    assert!(back.len() >= 2);
}
use super::*;
use crate::input::GameAction;

fn n(id: u64, x: f32, y: f32, kind: BgNodeKind) -> BgNode {
    node_from_kind(kind, id, [x, y])
}

fn raw(id: u64, x: f32, y: f32, kind: &str) -> BgNode {
    BgNode {
        id,
        pos: [x, y],
        kind: kind.to_string(),
        params: Default::default(),
    }
}

fn raw_params(id: u64, x: f32, y: f32, kind: &str, params: &[(&str, BgParamValue)]) -> BgNode {
    let mut node = raw(id, x, y, kind);
    node.params = params
        .iter()
        .map(|(key, value)| (key.to_string(), value.clone()))
        .collect();
    node
}

fn e(from: u64, fp: u32, to: u64, tp: u32) -> BgEdge {
    BgEdge {
        from_node: from,
        from_port: fp,
        to_node: to,
        to_port: tp,
    }
}

/// Демо-граф: OnUpdate → Branch(sin-подобное условие) → да: Rotate;
/// плюс переменная-счётчик через SetVar/Add/GetVar.
fn demo_graph() -> BehaviorGraph {
    let mut g = BehaviorGraph::new("вертушка");
    g.vars = vec![BgVar {
        name: "счётчик".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(2, 160.0, 40.0, BgNodeKind::Branch),
        n(
            3,
            340.0,
            0.0,
            BgNodeKind::Compare {
                op: CompareOp::Less,
            },
        ),
        n(4, 340.0, 160.0, BgNodeKind::ConstantScalar { value: 3.0 }),
        n(5, 340.0, 260.0, BgNodeKind::Time),
        n(6, 520.0, 20.0, BgNodeKind::Rotate),
        n(
            7,
            520.0,
            200.0,
            BgNodeKind::ConstantVec3 {
                value: [0.0, 67.5, 0.0],
            },
        ),
    ];
    g.edges = vec![
        e(1, 0, 2, 0), // OnUpdate → пуск Branch
        e(5, 0, 3, 0), // Time → a
        e(4, 0, 3, 1), // 3.0 → b
        e(3, 0, 2, 1), // Less → условие
        e(2, 0, 6, 0), // да → пуск Rotate
        e(7, 0, 6, 1), // [0, 67.5, 0] → градусы
    ];
    g
}

/// Канонический round-trip: строка → граф → строка, байт в байт.
#[test]
fn geb_round_trip_is_canonical() {
    let mut g = demo_graph();
    g.canonicalize();
    let s = g.to_geb_string().unwrap();
    let g2 = load_geb_str(&s).unwrap();
    assert_eq!(g2, g);
    assert_eq!(g2.to_geb_string().unwrap(), s);
}

/// Канонизация не зависит от порядка узлов/рёбер на входе.
#[test]
fn canonicalization_is_order_independent() {
    let mut g = demo_graph();
    g.nodes.reverse();
    g.edges.reverse();
    assert_eq!(
        g.to_geb_string().unwrap(),
        demo_graph().to_geb_string().unwrap()
    );
}

/// Trap-строки YAML («on», «1.10») в именах переменных не ломают тип.
#[test]
fn trap_strings_survive() {
    let mut g = BehaviorGraph::new("1.10");
    g.vars = vec![
        BgVar {
            name: "on".into(),
            value: BgValue::F32(1.0),
        },
        BgVar {
            name: "да".into(),
            value: BgValue::F32(-0.0),
        },
    ];
    let s = g.to_geb_string().unwrap();
    let g2 = load_geb_str(&s).unwrap();
    assert_eq!(g2.vars[0].name, "on");
    assert_eq!(g2.vars[1].name, "да");
    // -0.0 нормализуется при записи/чтении без расхождения канона.
    assert_eq!(g2.to_geb_string().unwrap(), g.to_geb_string().unwrap());
}

/// Демо-граф компилируется: порядок данных — зависимости раньше.
#[test]
fn demo_compiles_with_topo_order() {
    let plan = demo_graph().compile(&bg_registry()).unwrap();
    let pos = |id: u64| plan.data_order.iter().position(|&x| x == id).unwrap();
    // Compare зависит от Time и ConstantScalar, Rotate — ни от кого (exec).
    assert!(pos(5) < pos(3));
    assert!(pos(4) < pos(3));
    assert_eq!(plan.data_order.len(), plan.graph.nodes.len());
}

/// Пустой граф валиден (ничего не делает — легально).
#[test]
fn empty_graph_compiles() {
    BehaviorGraph::new("пустой")
        .compile(&bg_registry())
        .unwrap();
}

#[test]
fn bad_edge_is_rejected() {
    let mut g = demo_graph();
    g.edges.push(e(1, 0, 99, 0));
    assert!(matches!(
        g.compile(&bg_registry()),
        Err(BgError::BadEdge { edge }) if edge == e(1, 0, 99, 0)
    ));
    // Порт-выход за границей таблицы.
    let mut g = demo_graph();
    g.edges.push(e(1, 5, 2, 0));
    assert!(matches!(
        g.compile(&bg_registry()),
        Err(BgError::BadEdge { .. })
    ));
}

#[test]
fn type_mismatch_is_rejected() {
    let mut g = BehaviorGraph::new("типы");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(2, 160.0, 0.0, BgNodeKind::Translate),
        n(3, 160.0, 160.0, BgNodeKind::ConstantScalar { value: 1.0 }),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)]; // f32 → vec3
    assert!(matches!(
        g.compile(&bg_registry()),
        Err(BgError::TypeMismatch {
            want: BgType::Vec3,
            got: BgType::F32,
            ..
        })
    ));
}

/// Несколько data-рёбер в один вход запрещены; exec-вход принимает
/// сколько угодно рёбер (порядок = канонический порядок целей).
#[test]
fn data_fan_in_is_rejected_but_exec_multi_in_is_fine() {
    let mut g = BehaviorGraph::new("два значения");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::ConstantBool { value: true }),
        n(2, 160.0, 0.0, BgNodeKind::ConstantBool { value: false }),
        n(3, 320.0, 0.0, BgNodeKind::OnUpdate),
        n(4, 480.0, 0.0, BgNodeKind::Branch),
    ];
    g.edges = vec![e(1, 0, 4, 1), e(2, 0, 4, 1), e(3, 0, 4, 0)];
    assert!(matches!(
        g.compile(&bg_registry()),
        Err(BgError::FanIn { node: 4, .. })
    ));
    // Exec: OnStart и Delay.после оба ведут в Rotate.пуск — легально.
    let mut g = BehaviorGraph::new("петля");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(2, 160.0, 0.0, BgNodeKind::Delay { seconds: 0.5 }),
        n(3, 320.0, 0.0, BgNodeKind::Rotate),
    ];
    g.edges = vec![e(1, 0, 3, 0), e(3, 0, 2, 0), e(2, 0, 3, 0)];
    let plan = g.compile(&bg_registry()).unwrap();
    let nexts = &plan.exec_outs[&(3, 0)];
    assert_eq!(nexts.len(), 1);
    assert_eq!(nexts[0].to_node, 2);
}

/// Цикл в data-подграфе ловится (Add сам на себя); exec-цикл — легален.
#[test]
fn data_cycle_is_rejected_but_exec_cycle_is_fine() {
    let mut g = BehaviorGraph::new("цикл");
    g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(2, 160.0, 0.0, BgNodeKind::Delay { seconds: 1.0 }),
        n(3, 320.0, 0.0, BgNodeKind::Add),
        n(4, 320.0, 140.0, BgNodeKind::ConstantScalar { value: 1.0 }),
    ];
    // data-цикл: Add.a ← Add.результат
    g.edges = vec![e(3, 0, 3, 0)];
    assert!(matches!(
        g.compile(&bg_registry()),
        Err(BgError::Cycle { node: 3 })
    ));
    // Exec-цикл легален: вход Rotate кормят и OnStart, и Delay.после
    // (мульти-вход); цикл рвёт Delay, бесконечный ловит лимит шагов.
    let mut g = BehaviorGraph::new("пинг");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(2, 160.0, 0.0, BgNodeKind::Delay { seconds: 0.5 }),
        n(3, 320.0, 0.0, BgNodeKind::Rotate),
    ];
    g.edges = vec![e(1, 0, 3, 0), e(3, 0, 2, 0), e(2, 0, 3, 0)];
    g.compile(&bg_registry()).unwrap();
}

/// Get/SetVar на необъявленную переменную — ошибка; объявленную — ок.
#[test]
fn unknown_var_is_rejected() {
    let mut g = BehaviorGraph::new("мимо");
    g.nodes = vec![n(
        1,
        0.0,
        0.0,
        BgNodeKind::GetVar {
            var: "нет".into()
        },
    )];
    assert!(matches!(
        g.compile(&bg_registry()),
        Err(BgError::UnknownVar { var, .. }) if var == "нет"
    ));
    let mut g = BehaviorGraph::new("на месте");
    g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::SetVar { var: "x".into() }),
        n(2, 160.0, 0.0, BgNodeKind::GetVar { var: "x".into() }),
    ];
    g.compile(&bg_registry()).unwrap();
}

/// Дубликат переменной — ошибка; ключ OnKey сериализуется snake_case.
#[test]
fn duplicate_var_and_key_node() {
    let mut g = BehaviorGraph::new("дубль");
    g.vars = vec![
        BgVar {
            name: "x".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "x".into(),
            value: BgValue::F32(1.0),
        },
    ];
    assert!(matches!(g.compile(&bg_registry()), Err(BgError::DuplicateVar { var }) if var == "x"));
    // OnKey round-trip: action = "jump".
    let mut g = BehaviorGraph::new("прыжок");
    g.nodes = vec![n(
        1,
        0.0,
        0.0,
        BgNodeKind::OnKey {
            action: "jump".to_string(),
        },
    )];
    let s = g.to_geb_string().unwrap();
    assert!(s.contains("action: jump"), "OnKey в файле: {s}");
    assert_eq!(load_geb_str(&s).unwrap(), g);
}

/// Нода Ragdoll: round-trip с флагом active — выкл пишется, дефолт
/// (вкл) в файл не пишется.
#[test]
fn ragdoll_node_round_trip() {
    let mut g = BehaviorGraph::new("кукла");
    g.nodes = vec![n(1, 0.0, 0.0, BgNodeKind::Ragdoll { active: false })];
    let s = g.to_geb_string().unwrap();
    assert!(s.contains("kind: ragdoll"), "Ragdoll в файле: {s}");
    assert!(s.contains("active: false"), "выкл пишется: {s}");
    assert_eq!(load_geb_str(&s).unwrap(), g);
    // Дефолт (вкл) — без поля в файле.
    let mut g = BehaviorGraph::new("кукла");
    g.nodes = vec![n(1, 0.0, 0.0, BgNodeKind::Ragdoll { active: true })];
    let s = g.to_geb_string().unwrap();
    assert!(!s.contains("active"), "дефолт не пишется: {s}");
    assert_eq!(load_geb_str(&s).unwrap(), g);
    g.compile(&bg_registry()).unwrap();
}

/// Демо-ассет в репо каноничен и компилируется (Delay-петля: 90°/0.5с).
#[test]
fn repo_demo_geb_is_canonical_and_compiles() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/behaviors/demo.geb"
    );
    let text = std::fs::read_to_string(path).expect("демо .geb в репо");
    let g = load_geb_str(&text).expect("разбор");
    assert_eq!(
        g.to_geb_string().unwrap(),
        text,
        "каноническая форма байт-в-байт"
    );
    g.compile(&bg_registry()).expect("компиляция");
}

/// Шаблоны поведений (34e) в репо каноничны и компилируются. Это
/// «библиотека встроенных behaviors»: rotate/pingpong/fps_controller —
/// с переменными под per-instance оверрайд (script_params в .ges);
/// follow_player — камера за игроком test_play (id 40 вшит нодой).
#[test]
fn repo_template_gebs_are_canonical_and_compile() {
    for name in [
        "rotate",
        "pingpong",
        "hopper",
        "fps_controller",
        "follow_player",
        "shoot",
        "first_person",
        "fps_camera_polish",
        "chase",
        "spawn_wave",
        "target",
    ] {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/behaviors/").to_string()
            + name
            + ".geb";
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let g = load_geb_str(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(g.to_geb_string().unwrap(), text, "{name}: не канон");
        g.compile(&bg_registry())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

/// Генератор шаблонов (запуск вручную: `cargo test -p graphon_app
/// generate_template_gebs -- --ignored --nocapture`): пишет канонические
/// .geb в assets/behaviors/. Графы-эквиваленты встроенных behaviors.
#[test]
#[ignore]
fn generate_template_gebs() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/behaviors");

    // rotate.geb: каждый кадр поворот на speed·dt (градусы/сек).
    let mut rotate = BehaviorGraph::new("rotate");
    rotate.vars = vec![BgVar {
        name: "speed".into(),
        value: BgValue::Vec3([0.0, 90.0, 0.0]),
    }];
    rotate.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(2, 220.0, 0.0, BgNodeKind::Rotate),
        n(3, 220.0, 160.0, BgNodeKind::Vec3Scale),
        n(
            4,
            440.0,
            160.0,
            BgNodeKind::GetVarVec3 {
                var: "speed".into(),
            },
        ),
        n(5, 440.0, 320.0, BgNodeKind::DeltaTime),
    ];
    rotate.edges = vec![e(1, 0, 2, 0), e(4, 0, 3, 0), e(5, 0, 3, 1), e(3, 0, 2, 1)];

    // pingpong.geb: pos = base + normalize(axis)·sin(phase)·distance;
    // base ловится при старте, phase копится со скоростью speed.
    let mut pingpong = BehaviorGraph::new("pingpong");
    pingpong.vars = vec![
        BgVar {
            name: "axis".into(),
            value: BgValue::Vec3([1.0, 0.0, 0.0]),
        },
        BgVar {
            name: "distance".into(),
            value: BgValue::F32(1.0),
        },
        BgVar {
            name: "speed".into(),
            value: BgValue::F32(1.0),
        },
        BgVar {
            name: "phase".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "base".into(),
            value: BgValue::Vec3([0.0; 3]),
        },
    ];
    pingpong.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(2, 220.0, 0.0, BgNodeKind::SetVarVec3 { var: "base".into() }),
        n(3, 220.0, 160.0, BgNodeKind::GetPosition),
        n(4, 0.0, 340.0, BgNodeKind::OnUpdate),
        n(
            5,
            220.0,
            340.0,
            BgNodeKind::SetVar {
                var: "phase".into(),
            },
        ),
        n(6, 440.0, 340.0, BgNodeKind::Add),
        n(7, 640.0, 420.0, BgNodeKind::Multiply),
        n(8, 840.0, 480.0, BgNodeKind::DeltaTime),
        n(9, 220.0, 540.0, BgNodeKind::SetPosition),
        n(10, 440.0, 560.0, BgNodeKind::Vec3Add),
        n(11, 640.0, 620.0, BgNodeKind::Vec3Scale),
        n(12, 640.0, 780.0, BgNodeKind::Vec3Scale),
        n(13, 840.0, 840.0, BgNodeKind::NormalizeVec3),
        n(14, 840.0, 700.0, BgNodeKind::Sin),
        n(
            15,
            440.0,
            260.0,
            BgNodeKind::GetVar {
                var: "phase".into(),
            },
        ),
        n(
            16,
            1040.0,
            440.0,
            BgNodeKind::GetVar {
                var: "speed".into(),
            },
        ),
        n(
            17,
            440.0,
            480.0,
            BgNodeKind::GetVarVec3 { var: "base".into() },
        ),
        n(
            18,
            1040.0,
            860.0,
            BgNodeKind::GetVarVec3 { var: "axis".into() },
        ),
        n(
            19,
            840.0,
            560.0,
            BgNodeKind::GetVar {
                var: "distance".into(),
            },
        ),
    ];
    pingpong.edges = vec![
        e(1, 0, 2, 0),
        e(4, 0, 5, 0),
        e(5, 0, 9, 0),
        e(3, 0, 2, 1),
        e(15, 0, 6, 0),
        e(15, 0, 14, 0),
        e(16, 0, 7, 0),
        e(8, 0, 7, 1),
        e(7, 0, 6, 1),
        e(6, 0, 5, 1),
        e(17, 0, 10, 0),
        e(18, 0, 13, 0),
        e(13, 0, 12, 0),
        e(14, 0, 12, 1),
        e(12, 0, 11, 0),
        e(19, 0, 11, 1),
        e(11, 0, 10, 1),
        e(10, 0, 9, 1),
    ];

    // hopper.geb: траектория прыгающего куба демо-сцены (бывший хардкод
    // World::update; эталон формулы — parity-тест
    // hopper_geb_matches_moving_cube_trajectory в world.rs).
    // x = 2.2·sin(0.9t), z = 1.6·cos(0.9t), y = 0.85 + 0.65·|sin(2.2t)|,
    // yaw копится дельтами dt·57.2958° (1 рад/с).
    let mut hopper = BehaviorGraph::new("hopper");
    hopper.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(2, 220.0, 0.0, BgNodeKind::SetPosition),
        n(3, 220.0, 160.0, BgNodeKind::Rotate),
        n(4, 440.0, 0.0, BgNodeKind::Time),
        n(5, 660.0, -60.0, BgNodeKind::ConstantScalar { value: 0.9 }),
        n(6, 660.0, 20.0, BgNodeKind::Multiply),
        n(7, 880.0, -20.0, BgNodeKind::Sin),
        n(8, 1100.0, -80.0, BgNodeKind::ConstantScalar { value: 2.2 }),
        n(9, 1100.0, 0.0, BgNodeKind::Multiply),
        n(10, 880.0, 120.0, BgNodeKind::Cos),
        n(11, 1100.0, 100.0, BgNodeKind::ConstantScalar { value: 1.6 }),
        n(12, 1320.0, 120.0, BgNodeKind::Multiply),
        n(13, 440.0, 260.0, BgNodeKind::ConstantScalar { value: 2.2 }),
        n(14, 660.0, 260.0, BgNodeKind::Multiply),
        n(15, 880.0, 260.0, BgNodeKind::Sin),
        n(16, 1100.0, 260.0, BgNodeKind::Abs),
        n(
            17,
            1320.0,
            260.0,
            BgNodeKind::ConstantScalar { value: 0.65 },
        ),
        n(18, 1540.0, 260.0, BgNodeKind::Multiply),
        n(
            19,
            1540.0,
            400.0,
            BgNodeKind::ConstantScalar { value: 0.85 },
        ),
        n(20, 1760.0, 330.0, BgNodeKind::Add),
        n(21, 1980.0, 140.0, BgNodeKind::MakeVec3),
        n(22, 440.0, 560.0, BgNodeKind::DeltaTime),
        n(
            23,
            660.0,
            540.0,
            BgNodeKind::ConstantScalar { value: 57.29578 },
        ),
        n(24, 880.0, 560.0, BgNodeKind::Multiply),
        n(25, 990.0, 700.0, BgNodeKind::ConstantScalar { value: 0.0 }),
        n(26, 1210.0, 700.0, BgNodeKind::ConstantScalar { value: 0.0 }),
        n(27, 1100.0, 620.0, BgNodeKind::MakeVec3),
    ];
    hopper.edges = vec![
        e(1, 0, 2, 0),
        e(1, 0, 3, 0),
        e(4, 0, 6, 0),
        e(5, 0, 6, 1),
        e(6, 0, 7, 0),
        e(7, 0, 9, 0),
        e(8, 0, 9, 1),
        e(6, 0, 10, 0),
        e(10, 0, 12, 0),
        e(11, 0, 12, 1),
        e(4, 0, 14, 0),
        e(13, 0, 14, 1),
        e(14, 0, 15, 0),
        e(15, 0, 16, 0),
        e(16, 0, 18, 0),
        e(17, 0, 18, 1),
        e(18, 0, 20, 0),
        e(19, 0, 20, 1),
        e(9, 0, 21, 0),
        e(20, 0, 21, 1),
        e(12, 0, 21, 2),
        e(21, 0, 2, 1),
        e(22, 0, 24, 0),
        e(23, 0, 24, 1),
        e(25, 0, 27, 0),
        e(24, 0, 27, 1),
        e(26, 0, 27, 2),
        e(27, 0, 3, 1),
    ];

    // fps_controller.geb: fixed-step ходьба по MoveInput и yaw камеры,
    // acceleration/air-control, гравитация, coyote time и jump buffer.
    let mut fps = BehaviorGraph::new("fps_controller");
    fps.vars = vec![
        BgVar {
            name: "speed".into(),
            value: BgValue::F32(4.0),
        },
        BgVar {
            name: "jump_speed".into(),
            value: BgValue::F32(6.0),
        },
        BgVar {
            name: "vel_y".into(),
            value: BgValue::F32(0.0),
        },
        // Стойка (48): множитель скорости и полувысота капсулы.
        BgVar {
            name: "множитель".into(),
            value: BgValue::F32(1.0),
        },
        BgVar {
            name: "полувысота".into(),
            value: BgValue::F32(0.5),
        },
        BgVar {
            name: "crouch".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "radius".into(),
            value: BgValue::F32(0.4),
        },
        BgVar {
            name: "standing_half_height".into(),
            value: BgValue::F32(0.5),
        },
        BgVar {
            name: "crouched_half_height".into(),
            value: BgValue::F32(0.25),
        },
        BgVar {
            name: "velocity".into(),
            value: BgValue::Vec3([0.0; 3]),
        },
        BgVar {
            name: "acceleration".into(),
            value: BgValue::F32(30.0),
        },
        BgVar {
            name: "air_acceleration".into(),
            value: BgValue::F32(8.0),
        },
        BgVar {
            name: "coyote_time".into(),
            value: BgValue::F32(0.10),
        },
        BgVar {
            name: "jump_buffer_time".into(),
            value: BgValue::F32(0.12),
        },
        BgVar {
            name: "coyote".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "jump_buffer".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "horizontal_speed".into(),
            value: BgValue::F32(0.0),
        },
    ];
    fps.nodes = vec![
        raw(1, 0.0, 0.0, "on-fixed-update"),
        n(
            2,
            220.0,
            0.0,
            BgNodeKind::SetVar {
                var: "vel_y".into(),
            },
        ),
        n(3, 440.0, 0.0, BgNodeKind::Add),
        n(
            4,
            440.0,
            160.0,
            BgNodeKind::GetVar {
                var: "vel_y".into(),
            },
        ),
        n(5, 640.0, 160.0, BgNodeKind::Multiply),
        n(6, 840.0, 120.0, BgNodeKind::GetGravityY),
        n(7, 840.0, 260.0, BgNodeKind::DeltaTime),
        n(8, 220.0, 260.0, BgNodeKind::MoveCharacter),
        n(9, 440.0, 340.0, BgNodeKind::MakeVec3),
        n(10, 640.0, 400.0, BgNodeKind::Multiply),
        n(11, 1620.0, 240.0, BgNodeKind::GetCameraYaw),
        n(12, 1020.0, 480.0, BgNodeKind::Sin),
        n(13, 1020.0, 380.0, BgNodeKind::Cos),
        n(14, 1020.0, 580.0, BgNodeKind::MoveInput),
        n(15, 1220.0, 580.0, BgNodeKind::BreakVec3),
        n(16, 1220.0, 360.0, BgNodeKind::Multiply),
        n(17, 1220.0, 480.0, BgNodeKind::Multiply),
        n(18, 1420.0, 420.0, BgNodeKind::Subtract),
        n(19, 640.0, 300.0, BgNodeKind::MakeVec3),
        n(20, 1620.0, 120.0, BgNodeKind::Vec3Scale),
        n(
            21,
            1820.0,
            120.0,
            BgNodeKind::GetVar {
                var: "speed".into(),
            },
        ),
        n(22, 640.0, 540.0, BgNodeKind::Vec3Scale),
        n(23, 1420.0, 560.0, BgNodeKind::Add),
        n(24, 1220.0, 200.0, BgNodeKind::Multiply),
        n(25, 1220.0, 700.0, BgNodeKind::Multiply),
        n(27, 440.0, 500.0, BgNodeKind::Multiply),
        n(29, 440.0, 660.0, BgNodeKind::IsGrounded),
        // Стойка (48): присед ×0.5/0.25, спринт ×1.8, иначе 1.0/0.5.
        n(100, 0.0, 180.0, BgNodeKind::Branch),
        n(
            101,
            0.0,
            340.0,
            BgNodeKind::IsAction {
                action: "crouch".to_string(),
            },
        ),
        n(102, 220.0, 180.0, BgNodeKind::Branch),
        n(
            103,
            220.0,
            340.0,
            BgNodeKind::IsAction {
                action: "sprint".to_string(),
            },
        ),
        n(
            104,
            440.0,
            40.0,
            BgNodeKind::SetVar {
                var: "множитель".into(),
            },
        ),
        n(105, 440.0, 340.0, BgNodeKind::ConstantScalar { value: 0.5 }),
        n(
            106,
            620.0,
            40.0,
            BgNodeKind::SetVar {
                var: "полувысота".into(),
            },
        ),
        n(
            107,
            620.0,
            340.0,
            BgNodeKind::GetVar {
                var: "crouched_half_height".into(),
            },
        ),
        n(
            108,
            440.0,
            180.0,
            BgNodeKind::SetVar {
                var: "множитель".into(),
            },
        ),
        n(109, 440.0, 480.0, BgNodeKind::ConstantScalar { value: 1.8 }),
        n(
            110,
            620.0,
            180.0,
            BgNodeKind::SetVar {
                var: "полувысота".into(),
            },
        ),
        n(
            111,
            620.0,
            480.0,
            BgNodeKind::GetVar {
                var: "standing_half_height".into(),
            },
        ),
        n(
            112,
            440.0,
            520.0,
            BgNodeKind::SetVar {
                var: "множитель".into(),
            },
        ),
        n(113, 440.0, 620.0, BgNodeKind::ConstantScalar { value: 1.0 }),
        n(
            114,
            620.0,
            520.0,
            BgNodeKind::SetVar {
                var: "полувысота".into(),
            },
        ),
        n(115, 840.0, 300.0, BgNodeKind::Vec3Scale),
        n(
            116,
            840.0,
            480.0,
            BgNodeKind::GetVar {
                var: "множитель".into(),
            },
        ),
        n(
            117,
            40.0,
            420.0,
            BgNodeKind::GetVar {
                var: "radius".into(),
            },
        ),
        n(
            118,
            440.0,
            660.0,
            BgNodeKind::GetVar {
                var: "полувысота".into(),
            },
        ),
        n(30, 220.0, 500.0, BgNodeKind::Branch),
        n(
            31,
            440.0,
            760.0,
            BgNodeKind::SetVar {
                var: "vel_y".into(),
            },
        ),
        n(32, 640.0, 760.0, BgNodeKind::ConstantScalar { value: 0.0 }),
        raw_params(
            33,
            0.0,
            900.0,
            "action-pressed",
            &[("action", BgParamValue::Str("jump".into()))],
        ),
        n(
            36,
            640.0,
            900.0,
            BgNodeKind::GetVar {
                var: "jump_speed".into(),
            },
        ),
        n(119, 1220.0, 820.0, BgNodeKind::MakeVec3),
        raw(120, 1420.0, 820.0, "clamp-vec3-length"),
        n(121, 1620.0, 820.0, BgNodeKind::BreakVec3),
        n(
            122,
            220.0,
            40.0,
            BgNodeKind::SetVar {
                var: "crouch".into(),
            },
        ),
        n(123, 220.0, 220.0, BgNodeKind::ConstantScalar { value: 1.0 }),
        n(124, 220.0, 620.0, BgNodeKind::Branch),
        n(125, 420.0, 800.0, BgNodeKind::Branch),
        n(
            126,
            620.0,
            800.0,
            BgNodeKind::SetVar {
                var: "crouch".into(),
            },
        ),
        n(127, 620.0, 960.0, BgNodeKind::ConstantScalar { value: 0.0 }),
        raw(128, 220.0, 960.0, "can-stand"),
        n(
            130,
            0.0,
            620.0,
            BgNodeKind::GetVar {
                var: "crouch".into(),
            },
        ),
        n(
            131,
            0.0,
            800.0,
            BgNodeKind::Compare {
                op: CompareOp::Greater,
            },
        ),
        n(132, 0.0, 980.0, BgNodeKind::ConstantScalar { value: 0.5 }),
        n(133, 420.0, 1080.0, BgNodeKind::Branch),
        n(
            134,
            620.0,
            1080.0,
            BgNodeKind::SetVar {
                var: "vel_y".into(),
            },
        ),
        n(135, 40.0, 1120.0, BgNodeKind::ConstantScalar { value: 0.3 }),
        n(136, 40.0, 1240.0, BgNodeKind::ConstantBool { value: true }),
        n(
            137,
            40.0,
            1360.0,
            BgNodeKind::ConstantScalar { value: 0.35 },
        ),
        n(149, 1040.0, 1000.0, BgNodeKind::Branch),
        n(
            150,
            1240.0,
            900.0,
            BgNodeKind::SetVarVec3 {
                var: "velocity".into(),
            },
        ),
        raw(151, 1040.0, 900.0, "move-toward-vec3"),
        n(
            152,
            1240.0,
            1100.0,
            BgNodeKind::SetVarVec3 {
                var: "velocity".into(),
            },
        ),
        raw(153, 1040.0, 1100.0, "move-toward-vec3"),
        n(
            154,
            820.0,
            1000.0,
            BgNodeKind::GetVarVec3 {
                var: "velocity".into(),
            },
        ),
        n(155, 820.0, 900.0, BgNodeKind::Multiply),
        n(156, 820.0, 1100.0, BgNodeKind::Multiply),
        n(
            157,
            620.0,
            900.0,
            BgNodeKind::GetVar {
                var: "acceleration".into(),
            },
        ),
        n(
            158,
            620.0,
            1100.0,
            BgNodeKind::GetVar {
                var: "air_acceleration".into(),
            },
        ),
        n(160, 1820.0, 540.0, BgNodeKind::BreakVec3),
        n(
            161,
            220.0,
            1480.0,
            BgNodeKind::SetVar {
                var: "jump_buffer".into(),
            },
        ),
        n(
            162,
            220.0,
            1640.0,
            BgNodeKind::GetVar {
                var: "jump_buffer_time".into(),
            },
        ),
        n(
            163,
            0.0,
            1640.0,
            BgNodeKind::GetVar {
                var: "jump_buffer".into(),
            },
        ),
        n(164, 220.0, 1800.0, BgNodeKind::Subtract),
        n(165, 440.0, 1800.0, BgNodeKind::Clamp),
        n(
            166,
            220.0,
            1980.0,
            BgNodeKind::ConstantScalar { value: 1000.0 },
        ),
        n(
            167,
            220.0,
            1360.0,
            BgNodeKind::SetVar {
                var: "jump_buffer".into(),
            },
        ),
        n(168, 440.0, 1360.0, BgNodeKind::Branch),
        n(169, 1040.0, 1360.0, BgNodeKind::Branch),
        n(
            170,
            1240.0,
            1280.0,
            BgNodeKind::SetVar {
                var: "coyote".into(),
            },
        ),
        n(
            171,
            1040.0,
            1200.0,
            BgNodeKind::GetVar {
                var: "coyote_time".into(),
            },
        ),
        n(
            172,
            1240.0,
            1480.0,
            BgNodeKind::SetVar {
                var: "coyote".into(),
            },
        ),
        n(
            173,
            820.0,
            1440.0,
            BgNodeKind::GetVar {
                var: "coyote".into(),
            },
        ),
        n(174, 1040.0, 1560.0, BgNodeKind::Subtract),
        n(175, 1240.0, 1660.0, BgNodeKind::Clamp),
        n(176, 1460.0, 1360.0, BgNodeKind::Branch),
        n(
            177,
            1240.0,
            1840.0,
            BgNodeKind::GetVar {
                var: "jump_buffer".into(),
            },
        ),
        n(
            178,
            1240.0,
            1980.0,
            BgNodeKind::Compare {
                op: CompareOp::Greater,
            },
        ),
        n(
            179,
            1040.0,
            1980.0,
            BgNodeKind::ConstantScalar { value: 0.0 },
        ),
        n(180, 1660.0, 1280.0, BgNodeKind::Branch),
        n(
            181,
            1860.0,
            1360.0,
            BgNodeKind::SetVar {
                var: "vel_y".into(),
            },
        ),
        n(182, 1660.0, 1500.0, BgNodeKind::Branch),
        n(
            183,
            1460.0,
            1660.0,
            BgNodeKind::Compare {
                op: CompareOp::Greater,
            },
        ),
        n(
            184,
            2060.0,
            1360.0,
            BgNodeKind::SetVar {
                var: "jump_buffer".into(),
            },
        ),
        n(
            185,
            2260.0,
            1360.0,
            BgNodeKind::SetVar {
                var: "coyote".into(),
            },
        ),
        n(186, 620.0, 1180.0, BgNodeKind::Branch),
        raw_params(
            187,
            840.0,
            1180.0,
            "send-event",
            &[("event", BgParamValue::Str("fps.landed".into()))],
        ),
        n(188, 620.0, 1320.0, BgNodeKind::Abs),
        n(
            189,
            420.0,
            2160.0,
            BgNodeKind::SetVar {
                var: "horizontal_speed".into(),
            },
        ),
        raw(190, 220.0, 2160.0, "vec3-length"),
        n(191, 0.0, 2160.0, BgNodeKind::Divide),
        n(192, 0.0, 2300.0, BgNodeKind::ConstantScalar { value: 1.0 }),
        n(193, 220.0, 2300.0, BgNodeKind::Vec3Scale),
    ];
    fps.edges = vec![
        e(1, 0, 167, 0), // fixed: сначала decay jump buffer
        e(163, 0, 164, 0),
        e(7, 0, 164, 1),
        e(164, 0, 165, 0),
        e(127, 0, 165, 1),
        e(166, 0, 165, 2),
        e(165, 0, 167, 1),
        e(167, 0, 168, 0),
        e(33, 0, 168, 1),
        e(168, 0, 161, 0),
        e(162, 0, 161, 1),
        e(161, 0, 100, 0),
        e(168, 1, 100, 0),
        e(101, 0, 100, 1), // присед? — условие
        e(100, 0, 122, 0),
        e(123, 0, 122, 1), // crouch = 1
        e(122, 0, 104, 0),
        e(105, 0, 104, 1), // множитель приседа 0.5
        e(104, 0, 106, 0), // → присевшая полувысота
        e(107, 0, 106, 1),
        e(106, 0, 149, 0), // → ходовой блок
        e(100, 1, 124, 0), // не зажат: уже стоим или надо проверить потолок
        e(130, 0, 131, 0),
        e(132, 0, 131, 1),
        e(131, 0, 124, 1),
        e(124, 1, 102, 0), // crouch = 0: стойка уже разрешена
        e(124, 0, 125, 0),
        e(128, 0, 125, 1),
        e(117, 0, 128, 1),
        e(118, 0, 128, 2),
        e(111, 0, 128, 3),
        e(125, 1, 104, 0), // потолок: остаёмся в приседе
        e(125, 0, 126, 0),
        e(127, 0, 126, 1), // crouch = 0
        e(126, 0, 102, 0),
        e(103, 0, 102, 1),
        e(102, 0, 108, 0), // да: множитель 1.8
        e(109, 0, 108, 1),
        e(108, 0, 110, 0), // → стоячая полувысота
        e(111, 0, 110, 1),
        e(110, 0, 149, 0),
        e(102, 1, 112, 0), // нет: множитель 1.0
        e(113, 0, 112, 1),
        e(112, 0, 114, 0),
        e(111, 0, 114, 1),
        e(114, 0, 149, 0),
        e(29, 0, 149, 1),
        e(149, 0, 150, 0),
        e(151, 0, 150, 1),
        e(149, 1, 152, 0),
        e(153, 0, 152, 1),
        e(150, 0, 2, 0),
        e(152, 0, 2, 0),
        e(154, 0, 151, 0),
        e(115, 0, 151, 1),
        e(155, 0, 151, 2),
        e(154, 0, 153, 0),
        e(115, 0, 153, 1),
        e(156, 0, 153, 2),
        e(157, 0, 155, 0),
        e(7, 0, 155, 1),
        e(158, 0, 156, 0),
        e(7, 0, 156, 1),
        e(117, 0, 8, 2), // радиус капсулы
        e(118, 0, 8, 3), // полувысота — из переменной
        e(135, 0, 8, 5), // step-up 0.3 м
        e(136, 0, 8, 6), // stick-to-floor
        e(137, 0, 8, 7),
        e(2, 0, 8, 0),
        e(8, 0, 189, 0),
        e(192, 0, 191, 0),
        e(7, 0, 191, 1),
        e(8, 6, 193, 0),
        e(191, 0, 193, 1),
        e(193, 0, 190, 0),
        e(190, 0, 189, 1),
        e(189, 0, 133, 0),
        e(8, 3, 133, 1),
        e(133, 0, 134, 0),
        e(32, 0, 134, 1), // потолок гасит подъём
        e(134, 0, 30, 0),
        e(133, 1, 30, 0),
        e(30, 0, 186, 0),
        e(8, 2, 186, 1),
        e(186, 0, 187, 0),
        e(4, 0, 188, 0),
        e(188, 0, 187, 1), // impact speed до сброса vel_y
        e(187, 0, 31, 0),
        e(186, 1, 31, 0),
        e(31, 0, 169, 0),
        e(30, 1, 169, 0),
        e(8, 1, 169, 1),
        e(169, 0, 170, 0),
        e(171, 0, 170, 1),
        e(169, 1, 172, 0),
        e(173, 0, 174, 0),
        e(7, 0, 174, 1),
        e(174, 0, 175, 0),
        e(127, 0, 175, 1),
        e(166, 0, 175, 2),
        e(175, 0, 172, 1),
        e(170, 0, 176, 0),
        e(172, 0, 176, 0),
        e(177, 0, 178, 0),
        e(179, 0, 178, 1),
        e(178, 0, 176, 1),
        e(176, 0, 180, 0),
        e(8, 1, 180, 1),
        e(180, 1, 182, 0),
        e(173, 0, 183, 0),
        e(179, 0, 183, 1),
        e(183, 0, 182, 1),
        e(180, 0, 181, 0),
        e(182, 0, 181, 0),
        e(36, 0, 181, 1),
        e(181, 0, 184, 0),
        e(127, 0, 184, 1),
        e(184, 0, 185, 0),
        e(127, 0, 185, 1),
        e(4, 0, 3, 0),
        e(6, 0, 5, 0),
        e(7, 0, 5, 1),
        e(5, 0, 3, 1),
        e(3, 0, 2, 1),
        e(11, 0, 12, 0),
        e(11, 0, 13, 0),
        e(14, 0, 15, 0),
        e(15, 0, 119, 0),
        e(15, 1, 119, 1),
        e(119, 0, 120, 0),
        e(120, 0, 121, 0),
        e(13, 0, 16, 0),
        e(121, 0, 16, 1),
        e(12, 0, 17, 0),
        e(121, 1, 17, 1),
        e(16, 0, 18, 0),
        e(17, 0, 18, 1),
        e(19, 0, 20, 0),
        e(21, 0, 20, 1), // wish × speed
        e(18, 0, 19, 0),
        e(23, 0, 19, 2), // wish = (forward, 0, strafe)
        e(12, 0, 24, 0),
        e(121, 0, 24, 1),
        e(13, 0, 25, 0),
        e(121, 1, 25, 1),
        e(24, 0, 23, 0),
        e(25, 0, 23, 1),
        e(154, 0, 22, 0),
        e(7, 0, 22, 1), // velocity × dt
        e(4, 0, 27, 0),
        e(7, 0, 27, 1),
        e(20, 0, 115, 0), // целевая скорость × множитель стойки
        e(116, 0, 115, 1),
        e(22, 0, 160, 0),
        e(160, 0, 9, 0),
        e(27, 0, 9, 1),
        e(160, 2, 9, 2),
        e(9, 0, 8, 1),
        e(8, 1, 30, 1),
        e(32, 0, 31, 1),
    ];

    // follow_player.geb: камера за игроком (id 40 — test_play), взгляд
    // на него; offset — переменная под оверрайд.
    let mut follow = BehaviorGraph::new("follow_player");
    follow.vars = vec![BgVar {
        name: "offset".into(),
        value: BgValue::Vec3([0.0, 3.0, 6.0]),
    }];
    follow.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(2, 220.0, 0.0, BgNodeKind::CameraLookAt),
        n(3, 440.0, 0.0, BgNodeKind::Vec3Add),
        n(4, 640.0, 0.0, BgNodeKind::GetPosition),
        n(5, 640.0, 160.0, BgNodeKind::ConstantEntity { value: 40 }),
        n(
            6,
            440.0,
            160.0,
            BgNodeKind::GetVarVec3 {
                var: "offset".into(),
            },
        ),
    ];
    follow.edges = vec![
        e(1, 0, 2, 0),
        e(5, 0, 4, 0),
        e(4, 0, 3, 0),
        e(6, 0, 3, 1),
        e(3, 0, 2, 1),
        e(4, 0, 2, 2),
    ];

    for (name, g) in [
        ("rotate", rotate),
        ("pingpong", pingpong),
        ("hopper", hopper),
        ("fps_controller", fps),
        ("follow_player", follow),
    ] {
        let text = g.to_geb_string().expect(name);
        std::fs::write(format!("{dir}/{name}.geb"), &text).expect(name);
        println!("записан {name}.geb ({} байт)", text.len());
    }
}

/// Генератор демо-стрельбы (запуск вручную: `cargo test -p graphon_app
/// generate_shoot_geb -- --ignored --nocapture`): пишет канонический
/// assets/behaviors/shoot.geb — «стрелять от глаза»: OnKey Fire →
/// Raycast из CameraRay → попадание → Урон 34. Эталоны этапа 45.
#[test]
#[ignore]
fn generate_shoot_geb() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/behaviors");
    // shoot.geb (46): OnKey Fire → Weapon (хитскан с разбросом, магазин
    // 12+48, трейсер) ; OnKey Reload → Reload. Откуда/взгляд — CameraRay.
    let mut g = BehaviorGraph::new("shoot");
    g.nodes = vec![
        n(
            1,
            0.0,
            0.0,
            BgNodeKind::OnKey {
                action: "fire".to_string(),
            },
        ),
        n(
            2,
            220.0,
            0.0,
            BgNodeKind::Weapon {
                damage: 34.0,
                rpm: 400.0,
                magazine: 12.0,
                reserve: 48.0,
                reload_time: 1.2,
                spread_deg: 0.8,
                tracer: true,
                fx: Default::default(),
                var: "hp".into(),
            },
        ),
        n(3, 0.0, 220.0, BgNodeKind::CameraRay),
        n(4, 220.0, 380.0, BgNodeKind::ConstantScalar { value: 100.0 }),
        n(
            5,
            440.0,
            0.0,
            BgNodeKind::OnKey {
                action: "reload".to_string(),
            },
        ),
        n(6, 620.0, 0.0, BgNodeKind::Reload),
    ];
    g.edges = vec![
        e(1, 0, 2, 0), // Fire → пуск оружия
        e(3, 0, 2, 1), // откуда ← CameraRay
        e(3, 1, 2, 2), // взгляд ← CameraRay
        e(4, 0, 2, 3), // даль 100
        e(5, 0, 6, 0), // Reload-клавиша → перезарядить
    ];
    let text = g.to_geb_string().expect("shoot.geb");
    std::fs::write(format!("{dir}/shoot.geb"), &text).expect("запись");
    println!("записан shoot.geb ({} байт)", text.len());
}

/// Генератор камеры от первого лица (запуск вручную: `cargo test -p
/// graphon_app generate_first_person_geb -- --ignored --nocapture`):
/// канонический assets/behaviors/first_person.geb — вешается на
/// камеру-РЕБЁНКА игрока: каждый кадр камера (активная в Play) ставится
/// в точку «головы» родителя + offset с учётом его переменной crouch.
/// Мышь
/// ведёт только взгляд (yaw/pitch), позицию даёт ходьба игрока.
#[test]
#[ignore]
fn generate_first_person_geb() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/behaviors");
    let mut g = BehaviorGraph::new("first_person");
    g.vars = vec![
        BgVar {
            name: "offset".into(),
            value: BgValue::Vec3([0.0, 0.85, 0.0]),
        },
        BgVar {
            name: "crouch_drop".into(),
            value: BgValue::F32(0.25),
        },
    ];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(2, 220.0, 0.0, BgNodeKind::Branch),
        n(3, 440.0, 180.0, BgNodeKind::GetPosition),
        n(4, 1100.0, 180.0, BgNodeKind::Vec3Add),
        n(
            5,
            660.0,
            340.0,
            BgNodeKind::GetVarVec3 {
                var: "offset".into(),
            },
        ),
        raw(6, 0.0, 180.0, "get-parent"),
        n(7, 1320.0, 0.0, BgNodeKind::SetPosition),
        raw_params(
            8,
            440.0,
            520.0,
            "get-entity-var",
            &[("var", BgParamValue::Str("crouch".into()))],
        ),
        n(
            9,
            440.0,
            680.0,
            BgNodeKind::GetVar {
                var: "crouch_drop".into(),
            },
        ),
        n(10, 660.0, 520.0, BgNodeKind::Multiply),
        n(11, 880.0, 520.0, BgNodeKind::MakeVec3),
        n(12, 880.0, 340.0, BgNodeKind::Vec3Sub),
    ];
    g.edges = vec![
        e(1, 0, 2, 0),
        e(6, 1, 2, 1), // только у камеры-ребёнка
        e(2, 0, 7, 0),
        e(6, 0, 3, 0),
        e(6, 0, 8, 0),
        e(8, 0, 10, 0),
        e(9, 0, 10, 1),
        e(10, 0, 11, 1),
        e(5, 0, 12, 0),
        e(11, 0, 12, 1),
        e(3, 0, 4, 0),
        e(12, 0, 4, 1),
        e(4, 0, 7, 1), // куда = позиция родителя + offset с учётом приседа
    ];
    let text = g.to_geb_string().expect("first_person.geb");
    std::fs::write(format!("{dir}/first_person.geb"), &text).expect("запись");
    println!("записан first_person.geb ({} байт)", text.len());
}

/// Генератор FPS camera polish: bob/landing dip и плавный sprint FOV.
/// Назначается после first_person.geb, который каждый кадр восстанавливает
/// абсолютную позицию глаз — временные смещения не накапливаются.
#[test]
#[ignore]
fn generate_fps_camera_polish_geb() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/behaviors");
    let mut g = BehaviorGraph::new("fps_camera_polish");
    g.vars = vec![
        BgVar {
            name: "base_fov".into(),
            value: BgValue::F32(60.0),
        },
        BgVar {
            name: "sprint_fov".into(),
            value: BgValue::F32(66.0),
        },
        BgVar {
            name: "phase".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "activity".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "bob_amplitude".into(),
            value: BgValue::F32(0.025),
        },
        BgVar {
            name: "bob_rate".into(),
            value: BgValue::F32(10.0),
        },
        BgVar {
            name: "landing_dip".into(),
            value: BgValue::F32(0.0),
        },
    ];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(
            2,
            220.0,
            0.0,
            BgNodeKind::SetVar {
                var: "base_fov".into(),
            },
        ),
        n(10, 0.0, 200.0, BgNodeKind::OnUpdate),
        raw(11, 0.0, 400.0, "get-parent"),
        raw_params(
            12,
            220.0,
            400.0,
            "get-entity-var",
            &[("var", BgParamValue::Str("horizontal_speed".into()))],
        ),
        n(13, 440.0, 400.0, BgNodeKind::Divide),
        n(14, 220.0, 560.0, BgNodeKind::ConstantScalar { value: 4.0 }),
        n(15, 660.0, 400.0, BgNodeKind::Clamp),
        n(16, 220.0, 600.0, BgNodeKind::IsGrounded),
        n(20, 440.0, 200.0, BgNodeKind::Branch),
        n(
            21,
            660.0,
            160.0,
            BgNodeKind::SetVar {
                var: "activity".into(),
            },
        ),
        n(
            22,
            660.0,
            280.0,
            BgNodeKind::SetVar {
                var: "activity".into(),
            },
        ),
        n(
            23,
            880.0,
            200.0,
            BgNodeKind::SetVar {
                var: "phase".into(),
            },
        ),
        n(24, 660.0, 40.0, BgNodeKind::Add),
        n(25, 1100.0, 200.0, BgNodeKind::Translate),
        n(26, 880.0, 400.0, BgNodeKind::MakeVec3),
        n(
            27,
            1320.0,
            200.0,
            BgNodeKind::SetVar {
                var: "landing_dip".into(),
            },
        ),
        n(28, 1100.0, 400.0, BgNodeKind::Lerp),
        n(29, 1540.0, 200.0, BgNodeKind::Branch),
        raw(30, 1760.0, 120.0, "set-camera-fov"),
        raw(31, 1760.0, 280.0, "set-camera-fov"),
        n(
            32,
            440.0,
            0.0,
            BgNodeKind::GetVar {
                var: "phase".into(),
            },
        ),
        n(33, 440.0, 720.0, BgNodeKind::DeltaTime),
        n(
            34,
            440.0,
            840.0,
            BgNodeKind::GetVar {
                var: "bob_rate".into(),
            },
        ),
        n(35, 660.0, 720.0, BgNodeKind::Multiply),
        n(36, 660.0, 600.0, BgNodeKind::Multiply),
        n(37, 660.0, 960.0, BgNodeKind::Sin),
        n(
            38,
            440.0,
            960.0,
            BgNodeKind::GetVar {
                var: "bob_amplitude".into(),
            },
        ),
        n(39, 880.0, 960.0, BgNodeKind::Multiply),
        n(40, 880.0, 720.0, BgNodeKind::Multiply),
        n(
            41,
            880.0,
            1120.0,
            BgNodeKind::GetVar {
                var: "landing_dip".into(),
            },
        ),
        n(42, 880.0, 840.0, BgNodeKind::Subtract),
        n(43, 880.0, 1280.0, BgNodeKind::ConstantScalar { value: 0.0 }),
        n(44, 440.0, 1120.0, BgNodeKind::ConstantScalar { value: 8.0 }),
        n(45, 660.0, 1120.0, BgNodeKind::Multiply),
        n(46, 880.0, 1280.0, BgNodeKind::Clamp),
        raw(47, 0.0, 0.0, "get-camera-fov"),
        n(
            48,
            1320.0,
            40.0,
            BgNodeKind::GetVar {
                var: "base_fov".into(),
            },
        ),
        n(
            49,
            1320.0,
            800.0,
            BgNodeKind::GetVar {
                var: "sprint_fov".into(),
            },
        ),
        n(50, 1540.0, 40.0, BgNodeKind::Lerp),
        n(51, 1540.0, 360.0, BgNodeKind::Lerp),
        n(
            52,
            1320.0,
            600.0,
            BgNodeKind::IsAction {
                action: "sprint".into(),
            },
        ),
        n(53, 440.0, 1280.0, BgNodeKind::ConstantScalar { value: 1.0 }),
        n(
            54,
            440.0,
            1420.0,
            BgNodeKind::GetVar {
                var: "activity".into(),
            },
        ),
        raw_params(
            60,
            0.0,
            1440.0,
            "on-event",
            &[("event", BgParamValue::Str("fps.landed".into()))],
        ),
        n(
            61,
            220.0,
            1440.0,
            BgNodeKind::SetVar {
                var: "landing_dip".into(),
            },
        ),
        n(62, 220.0, 1600.0, BgNodeKind::Clamp),
        n(63, 0.0, 1600.0, BgNodeKind::Multiply),
        n(64, 0.0, 1740.0, BgNodeKind::ConstantScalar { value: 0.01 }),
        n(65, 0.0, 1880.0, BgNodeKind::ConstantScalar { value: 0.12 }),
    ];
    g.edges = vec![
        e(1, 0, 2, 0),
        e(47, 0, 2, 1),
        e(10, 0, 20, 0),
        e(16, 0, 20, 1),
        e(11, 0, 16, 0),
        e(11, 0, 12, 0),
        e(12, 0, 13, 0),
        e(14, 0, 13, 1),
        e(13, 0, 15, 0),
        e(43, 0, 15, 1),
        e(53, 0, 15, 2),
        e(15, 0, 21, 1),
        e(43, 0, 22, 1),
        e(20, 0, 21, 0),
        e(20, 1, 22, 0),
        e(21, 0, 23, 0),
        e(22, 0, 23, 0),
        e(32, 0, 24, 0),
        e(36, 0, 24, 1),
        e(24, 0, 23, 1),
        e(33, 0, 35, 0),
        e(34, 0, 35, 1),
        e(35, 0, 36, 0),
        e(54, 0, 36, 1),
        e(23, 0, 25, 0),
        e(26, 0, 25, 1),
        e(32, 0, 37, 0),
        e(37, 0, 39, 0),
        e(38, 0, 39, 1),
        e(39, 0, 40, 0),
        e(54, 0, 40, 1),
        e(40, 0, 42, 0),
        e(41, 0, 42, 1),
        e(42, 0, 26, 1),
        e(25, 0, 27, 0),
        e(28, 0, 27, 1),
        e(41, 0, 28, 0),
        e(43, 0, 28, 1),
        e(46, 0, 28, 2),
        e(33, 0, 45, 0),
        e(44, 0, 45, 1),
        e(45, 0, 46, 0),
        e(43, 0, 46, 1),
        e(53, 0, 46, 2),
        e(27, 0, 29, 0),
        e(52, 0, 29, 1),
        e(29, 0, 30, 0),
        e(29, 1, 31, 0),
        e(47, 0, 50, 0),
        e(49, 0, 50, 1),
        e(46, 0, 50, 2),
        e(50, 0, 30, 1),
        e(47, 0, 51, 0),
        e(48, 0, 51, 1),
        e(46, 0, 51, 2),
        e(51, 0, 31, 1),
        e(60, 0, 61, 0),
        e(60, 2, 63, 0),
        e(64, 0, 63, 1),
        e(63, 0, 62, 0),
        e(43, 0, 62, 1),
        e(65, 0, 62, 2),
        e(62, 0, 61, 1),
    ];
    g.compile(&bg_registry())
        .expect("fps_camera_polish компилируется");
    let text = g.to_geb_string().expect("fps_camera_polish.geb");
    std::fs::write(format!("{dir}/fps_camera_polish.geb"), &text).expect("запись");
    println!("записан fps_camera_polish.geb ({} байт)", text.len());
}

/// Генератор врага (запуск вручную: `cargo test -p graphon_app
/// generate_chase_geb -- --ignored --nocapture`): канонический
/// assets/behaviors/chase.geb — OnUpdate → Chase: идёт к ближайшему
/// с тегом «player», в радиусе бьёт 10 HP раз в секунду.
#[test]
#[ignore]
fn generate_chase_geb() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/behaviors");
    let mut g = BehaviorGraph::new("chase");
    // Здоровье врага — переменная графа (боевая система на .geb):
    // spawn_wave.geb подменяет стартовое значение через params.
    g.vars = vec![BgVar {
        name: "hp".into(),
        value: BgValue::F32(100.0),
    }];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(
            2,
            220.0,
            0.0,
            BgNodeKind::Chase {
                target_tag: "player".into(),
                include_children: false,
                speed: 2.2,
                attack_range: 1.7,
                attack_damage: 10.0,
                attack_rate: 1.0,
                radius: 0.4,
                half_height: 0.5,
                var: "hp".into(),
            },
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0)];
    let text = g.to_geb_string().expect("chase.geb");
    std::fs::write(format!("{dir}/chase.geb"), &text).expect("запись");
    println!("записан chase.geb ({} байт)", text.len());
}

/// Генератор спавнера волн (запуск вручную: `cargo test -p graphon_app
/// generate_spawn_wave_geb -- --ignored --nocapture`): канонический
/// assets/behaviors/spawn_wave.geb — петля Delay 3 c → SpawnObject:
/// враг-куб с chase-скриптом, стартовым «hp»=30 (params) и капсулой.
#[test]
#[ignore]
fn generate_spawn_wave_geb() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/behaviors");
    let mut g = BehaviorGraph::new("spawn_wave");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(2, 220.0, 0.0, BgNodeKind::Delay { seconds: 3.0 }),
        n(
            3,
            440.0,
            0.0,
            BgNodeKind::SpawnObject {
                mesh: "procedural:cube".into(),
                script: Some("behaviors/chase.geb".into()),
                params: [("hp".to_string(), BgValue::F32(30.0))]
                    .into_iter()
                    .collect(),
                collider: true,
            },
        ),
        n(
            4,
            440.0,
            200.0,
            BgNodeKind::ConstantVec3 {
                value: [0.0, 0.6, -8.0],
            },
        ),
    ];
    // Петля: спавн → снова Delay (латентная — легальна).
    g.edges = vec![e(1, 0, 2, 0), e(2, 0, 3, 0), e(3, 0, 2, 0), e(4, 0, 3, 1)];
    let text = g.to_geb_string().expect("spawn_wave.geb");
    std::fs::write(format!("{dir}/spawn_wave.geb"), &text).expect("запись");
    println!("записан spawn_wave.geb ({} байт)", text.len());
}

// ── Интерпретатор (23b-b) ──

use crate::input::InputState;
use crate::world::{MeshInstance, World};

/// Мир с одной подопытной сущностью в начале координат.
fn world_with_object() -> (World, u64) {
    let mut world = World::new();
    let id = 4242u64;
    world.instances.push(crate::world::WorldObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        id,
        name: "подопытный".into(),
        parent: None,
        tags: Vec::new(),
        layer: 0,
        local: glam::Mat4::IDENTITY,
        physics: None,
        ragdoll: false,
        behavior_graph: Vec::new(),
        script_params: BTreeMap::new(),
        enabled: true,
        instance: MeshInstance {
            lod_override: None,
            sg_params: BTreeMap::new(),
            material_params: BTreeMap::new(),
            material_asset: 0,
            mesh: graphon_render::mesh::MeshId::CUBE,
            transform: glam::Mat4::IDENTITY,
            prev_transform: glam::Mat4::IDENTITY,
            material: graphon_render::snapshot::MaterialSnapshot::default(),
            transparent: false,
            cast_shadows: true,
            surface_mats: std::collections::BTreeMap::new(),
            surface_params: std::collections::BTreeMap::new(),
            morph_weights: Vec::new(),
            reflection_probes: Default::default(),
            reflection_probe_anchor: 0,
        },

        canvas: None,
    });
    (world, id)
}

/// Скин-вешалка на подопытного (51b): трёхклипный скин (Run с тегом
/// «бег», Idle, Bounce) на сущности `id`; возвращает мир.
fn attach_mini_animator(mut world: World, id: u64) -> World {
    let rest = vec![graphon_render::anim::LocalTransform::default(); 2];
    let mk = |name: &str| graphon_render::anim::Clip {
        name: name.into(),
        duration: 1.0,
        channels: vec![],
        events: vec![],
        root_motion: false,
        curves: Vec::new(),
        sync_group: None,
    };
    let skin = graphon_render::mesh::SkinAsset {
        joints: vec![[0, 0, 0, 0]],
        weights: vec![[1.0; 4]],
        skeleton: std::sync::Arc::new(graphon_render::anim::Skeleton {
            name: "мини".into(),
            parents: vec![-1, 0],
            names: vec!["a".into(), "b".into()],
            rest_local: rest.clone(),
            inverse_binds: vec![glam::Mat4::IDENTITY; 2],
        }),
        clips: std::sync::Arc::new(vec![mk("Run"), mk("Idle"), mk("Bounce")]),
        modifiers: Vec::new(),
        blend_spaces: Vec::new(),
        sections: Vec::new(),
        clip_tags: vec![vec!["бег".into()], Vec::new(), Vec::new()],
    };
    let meshes = std::sync::Arc::make_mut(&mut world.meshes);
    let mesh = meshes.push_skinned("мини".into(), graphon_render::mesh::cube(), skin);
    let obj_idx = world
        .instances
        .iter()
        .position(|o| o.id == id)
        .expect("сущность в мире");
    world.instances[obj_idx].instance.mesh = mesh;
    world.animators.push(crate::world::Animator {
        instance: obj_idx,
        mesh,
        controller: graphon_render::anim::LayeredAnimator::new(rest),
        nla: None,
        machine: None,
        skeleton_asset: None,
    });
    world
}

/// Тик с дефолтным вводом и пустой шиной событий.
fn run(
    world: &mut World,
    id: u64,
    plan: &BgPlan,
    rt: &mut BgRuntime,
    input: &InputState,
    events: &[BgEvent],
    dt: f32,
    t: f32,
) {
    let ctx = BgFrame {
        dt,
        play_time: t,
        root_plan_uid: plan.plan_uid,
        input,
        events,
        trace: false,
        debug: None,
    };
    tick(world, id, plan, rt, &ctx);
}

/// Звуковые ноды (37b): round-trip через .geb бит-в-бит, граф
/// компилируется, кебаб-имена устойчивы.
#[test]
fn sound_nodes_round_trip_and_compile() {
    let mut g = BehaviorGraph::new("озвучка");
    g.nodes = vec![
        node_from_kind(BgNodeKind::OnStart, 1, [0.0, 0.0]),
        node_from_kind(
            BgNodeKind::PlaySound {
                buffer: "assets/sounds/step.wav".into(),
                bus: "SFX".into(),
                trim_start: 0.0,
                trim_end: 0.0,
            },
            2,
            [160.0, 0.0],
        ),
        node_from_kind(
            BgNodeKind::PlaySoundLoop {
                buffer: "procedural:hum".into(),
                bus: String::new(),
                trim_start: 0.0,
                trim_end: 0.0,
            },
            3,
            [160.0, 160.0],
        ),
        node_from_kind(BgNodeKind::SetVolume, 4, [320.0, 160.0]),
        node_from_kind(BgNodeKind::StopSound, 5, [480.0, 160.0]),
    ];
    g.edges = vec![
        BgEdge {
            from_node: 1,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        },
        BgEdge {
            from_node: 1,
            from_port: 0,
            to_node: 3,
            to_port: 0,
        },
        BgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 4,
            to_port: 0,
        },
        BgEdge {
            from_node: 4,
            from_port: 0,
            to_node: 5,
            to_port: 0,
        },
    ];
    assert!(
        g.compile(&bg_registry()).is_ok(),
        "граф звука компилируется"
    );
    let text = g.to_geb_string().unwrap();
    assert!(
        text.contains("kind: play-sound"),
        "кебаб-имя one-shot: {text}"
    );
    assert!(text.contains("kind: play-sound-loop"), "кебаб-имя лупа");
    let back = load_geb_str(&text).unwrap();
    assert_eq!(back, g, "ноды звука бит-в-бит");
}

/// Трим-регион (waveform-трим): пишется в .geb кебаб-полями, ходит
/// туда-обратно бит-в-бит.
#[test]
fn sound_trim_round_trip() {
    let mut g = BehaviorGraph::new("трим");
    g.nodes = vec![
        n(
            1,
            0.0,
            0.0,
            BgNodeKind::PlaySound {
                buffer: "assets/sounds/step.wav".into(),
                bus: "музыка".into(),
                trim_start: 0.25,
                trim_end: 1.5,
            },
        ),
        n(
            2,
            0.0,
            160.0,
            BgNodeKind::PlaySoundLoop {
                buffer: "procedural:hum".into(),
                bus: String::new(),
                trim_start: 0.0,
                trim_end: 0.0,
            },
        ),
    ];
    let text = g.to_geb_string().unwrap();
    assert!(text.contains("trim_start: 0.25"), "поле тримa: {text}");
    assert!(text.contains("bus: музыка"), "шина пишется: {text}");
    let back = load_geb_str(&text).unwrap();
    assert_eq!(back, g, "трим бит-в-бит");
}

/// Старые .geb без трим-полей (37b) грузятся с дефолтом «целиком»;
/// без поля bus — с дефолтом «мастер».
#[test]
fn sound_trim_defaults_for_old_geb() {
    let old = "version: 1\nname: озвучка\nnodes:\n  - id: 1\n    pos: [0.0, 0.0]\n    kind: play-sound\n    buffer: assets/sounds/step.wav\nedges: []\nvars: []\n";
    let g = load_geb_str(old).expect("старый .geb парсится");
    let node = g.nodes.iter().find(|n| n.id == 1).unwrap();
    let kind = kind_of(node).expect("вид восстанавливается");
    match &kind {
        BgNodeKind::PlaySound {
            buffer,
            bus,
            trim_start,
            trim_end,
        } => {
            assert_eq!(buffer, "assets/sounds/step.wav");
            assert!(bus.is_empty(), "старый .geb — мастер-дефолт");
            assert_eq!(*trim_start, 0.0);
            assert_eq!(*trim_end, 0.0);
        }
        other => panic!("ожидался PlaySound, получен {other:?}"),
    }
}

/// OnUpdate → Translate: действие тикает каждый кадр, дельта из константы.
#[test]
fn translate_runs_every_update() {
    let (mut world, id) = world_with_object();
    let mut g = BehaviorGraph::new("едет");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(2, 160.0, 0.0, BgNodeKind::Translate),
        n(
            3,
            320.0,
            0.0,
            BgNodeKind::ConstantVec3 {
                value: [1.0, 0.0, 0.0],
            },
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();
    for i in 1..=3 {
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            i as f32 / 60.0,
        );
    }
    let pos = world.bg_self_pos(id).unwrap();
    assert!((pos.x - 3.0).abs() < 1e-4, "сдвиг за 3 кадра, было {pos:?}");
}

/// Branch берёт ровно одну ветку по условию.
#[test]
fn branch_takes_one_pin() {
    let (mut world, id) = world_with_object();
    let mut g = BehaviorGraph::new("развилка");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(2, 160.0, 40.0, BgNodeKind::Branch),
        n(3, 160.0, 200.0, BgNodeKind::ConstantBool { value: true }),
        n(4, 360.0, 0.0, BgNodeKind::Translate),
        n(
            6,
            360.0,
            200.0,
            BgNodeKind::ConstantVec3 {
                value: [1.0, 0.0, 0.0],
            },
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(2, 0, 4, 0), e(6, 0, 4, 1)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        1.0 / 60.0,
    );
    let pos = world.bg_self_pos(id).unwrap();
    assert!((pos.x - 1.0).abs() < 1e-4);
    // Одноразовость OnStart: второй тик ничего не меняет.
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        2.0 / 60.0,
    );
    assert!((world.bg_self_pos(id).unwrap().x - 1.0).abs() < 1e-4);
}

/// OnAnimEvent активируется событием шины; PlayAnim на сущности без
/// аниматора — безопасный no-op, exec доходит дальше.
#[test]
fn anim_event_activates_and_playanim_noop() {
    let (mut world, id) = world_with_object();
    let mut g = BehaviorGraph::new("анимация");
    g.vars = vec![BgVar {
        name: "флаг".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnAnimEvent { clip: u32::MAX }),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::PlayAnim {
                clip: String::new(),
            },
        ),
        n(
            3,
            320.0,
            0.0,
            BgNodeKind::SetVar {
                var: "флаг".into()
            },
        ),
        n(4, 320.0, 120.0, BgNodeKind::ConstantScalar { value: 1.0 }),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(2, 0, 3, 0), e(4, 0, 3, 1)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();

    // Чужая сущность в событии — активации нет.
    let events = [BgEvent::new(
        EV_ANIM,
        999,
        0,
        [
            ("layer", BgValue::F32(0 as f32)),
            ("clip", BgValue::F32(0 as f32)),
        ],
    )];
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &events,
        1.0 / 60.0,
        1.0 / 60.0,
    );
    assert_eq!(rt.vars[0], BgValue::F32(0.0), "чужое событие не активирует");

    // Своё событие: PlayAnim без аниматора — no-op, но exec дошёл.
    let events = [BgEvent::new(
        EV_ANIM,
        id,
        0,
        [
            ("layer", BgValue::F32(1 as f32)),
            ("clip", BgValue::F32(2 as f32)),
        ],
    )];
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &events,
        1.0 / 60.0,
        2.0 / 60.0,
    );
    assert_eq!(
        rt.vars[0],
        BgValue::F32(1.0),
        "своё событие активирует, SetVar сработал"
    );
}

/// Машина (ноды «Машина: играть/остановить»): компилируются, на
/// сущности без привязанной машины — безопасный no-op, exec доходит.
#[test]
fn machine_nodes_compile_and_noop_without_binding() {
    let (mut world, id) = world_with_object();
    let mut g = BehaviorGraph::new("машина");
    g.vars = vec![BgVar {
        name: "флаг".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::PlayMachineAnim {
                entry: "idle".into(),
            },
        ),
        n(
            3,
            320.0,
            0.0,
            BgNodeKind::StopMachineAnim {
                entry: "walk".into(),
            },
        ),
        n(
            4,
            480.0,
            0.0,
            BgNodeKind::SetVar {
                var: "флаг".into()
            },
        ),
        n(5, 480.0, 120.0, BgNodeKind::ConstantScalar { value: 1.0 }),
        // Этап C: глобальный темп фейдов — исполняется без привязки.
        n(6, 640.0, 0.0, BgNodeKind::SetMachineFade { scale: 2.0 }),
        // Этап D: сеттер параметра графа состояний — исполняется без
        // привязки (playback'а нет — значение просто некуда писать;
        // главное, что exec дошёл и не упал).
        n(
            7,
            640.0,
            120.0,
            BgNodeKind::SetMachineParamF32 {
                param: "speed".to_string(),
            },
        ),
        n(8, 800.0, 120.0, BgNodeKind::ConstantScalar { value: 3.0 }),
    ];
    g.edges = vec![
        e(1, 0, 2, 0),
        e(2, 0, 3, 0),
        e(3, 0, 4, 0),
        e(5, 0, 4, 1),
        e(1, 0, 6, 0),
        e(1, 0, 7, 0),
        e(8, 0, 7, 1),
    ];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        1.0 / 60.0,
    );
    assert_eq!(
        rt.vars[0],
        BgValue::F32(1.0),
        "машины нет — no-op, но exec дошёл до SetVar"
    );
    assert_eq!(
        world.machine_fade_scale, 2.0,
        "SetMachineFade поставил глобальный темп фейдов"
    );
}

/// Сквозной тракт нод машины: SetMachine назначает .geam с диска,
/// «Машина: играть» по idle, после входа — «Машина: играть» по run:
/// idle гаснет по СВОЕЙ кривой fade_out (1 c), run входит по своей
/// fade_in (1 c) — на середине веса равны. Два графа = две «клавиши».
#[test]
fn machine_set_bind_and_play_entries_end_to_end() {
    let (mut world, id) = world_with_object();
    let mut world = attach_mini_animator(world, id);
    // Временный .geam рядом с CWD-assets (как тест NLA): ensure_uid
    // пишет .meta — вычищаем в конце.
    let cwd_asset =
        std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join("anims/__machine_test.geam");
    std::fs::create_dir_all(cwd_asset.parent().unwrap()).unwrap();
    std::fs::write(
            &cwd_asset,
            "version: 1\nskeleton: мини\nentries:\n  - name: idle\n    clip: Idle\n    looped: true\n    fade_in: 1.0\n    fade_in_curve: [[0.0, 0.0], [1.0, 1.0]]\n    fade_out: 1.0\n    fade_out_curve: [[0.0, 0.0], [1.0, 1.0]]\n  - name: run\n    clip: Run\n    looped: true\n    fade_in: 1.0\n    fade_in_curve: [[0.0, 0.0], [1.0, 1.0]]\n    fade_out: 0.5\n    fade_out_curve: [[0.0, 0.0], [1.0, 1.0]]\n",
        )
        .unwrap();

    // «Клавиша 1»: назначить машину + играть idle.
    let mut g1 = BehaviorGraph::new("машина-idle");
    g1.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::SetMachine {
                path: "anims/__machine_test.geam".into(),
            },
        ),
        n(
            3,
            320.0,
            0.0,
            BgNodeKind::PlayMachineAnim {
                entry: "idle".into(),
            },
        ),
    ];
    g1.edges = vec![e(1, 0, 2, 0), e(2, 0, 3, 0)];
    let plan1 = g1.compile(&bg_registry()).unwrap();
    let mut rt1 = BgRuntime::from_graph(&g1);
    // «Клавиша 2»: играть run.
    let mut g2 = BehaviorGraph::new("машина-run");
    g2.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::PlayMachineAnim {
                entry: "run".into(),
            },
        ),
    ];
    g2.edges = vec![e(1, 0, 2, 0)];
    let plan2 = g2.compile(&bg_registry()).unwrap();
    let mut rt2 = BgRuntime::from_graph(&g2);
    let input = InputState::default();

    run(
        &mut world,
        id,
        &plan1,
        &mut rt1,
        &input,
        &[],
        1.0 / 60.0,
        1.0 / 60.0,
    );
    assert!(
        world.animators[0].machine.is_some(),
        "SetMachine привязал ассет к аниматору"
    );
    world.update(1.0); // idle вошёл полностью (fade_in 1 c)
    run(
        &mut world,
        id,
        &plan2,
        &mut rt2,
        &input,
        &[],
        1.0 / 60.0,
        2.0 / 60.0,
    );
    // Полкадра? Нет: оба фейда по 1 c линейно; после 0.5 c веса равны.
    world.update(0.5);
    let active = &world.animators[0].controller.layers()[0].controller;
    let w = |name: &str| {
        active
            .active_clips()
            .iter()
            .find(|a| {
                world
                    .meshes
                    .skin_of(world.instances[0].instance.mesh)
                    .unwrap()
                    .clips[a.clip]
                    .name
                    == name
            })
            .map(|a| a.weight)
    };
    assert!(
        (w("Idle").unwrap() - 0.5).abs() < 1e-4,
        "idle по своей кривой выхода"
    );
    assert!(
        (w("Run").unwrap() - 0.5).abs() < 1e-4,
        "run по своей кривой входа"
    );

    let _ = std::fs::remove_file(&cwd_asset);
    let _ = std::fs::remove_file(crate::asset_ids::meta_path_of(&cwd_asset));
}

/// Секции-монтаж (51a): ноды компилируются, .geb-имена кебаб-кейса
/// устойчивы; PlaySection/JumpSection на сущности без аниматора —
/// безопасный no-op с продолжением exec.
#[test]
fn section_nodes_compile_and_noop() {
    let mut g = BehaviorGraph::new("монтаж");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(2, 160.0, 0.0, BgNodeKind::PlaySection),
        n(3, 320.0, 0.0, BgNodeKind::JumpSection),
        n(
            4,
            480.0,
            0.0,
            BgNodeKind::Log {
                text: "exec дошёл".into(),
            },
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(2, 0, 3, 0), e(3, 0, 4, 0)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let (mut world, id) = world_with_object();
    let input = InputState::default();
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        1.0 / 60.0,
    );
    // Кебаб-имена сохранения устойчивы (round-trip .geb).
    let mut g2 = BehaviorGraph::new("монтаж");
    g2.nodes = vec![
        n(2, 0.0, 0.0, BgNodeKind::PlaySection),
        n(3, 0.0, 0.0, BgNodeKind::JumpSection),
    ];
    let s = g2.to_geb_string().unwrap();
    assert!(
        s.contains("play-section") && s.contains("jump-section"),
        "{s}"
    );
    assert_eq!(load_geb_str(&s).unwrap(), g2);
}

/// Строковые клипы (51b): имя/тег резолвятся в индекс по скин-ассету,
/// числовая строка — legacy-индекс (графы 30c), старый .geb без поля
/// читается пустой строкой. Нет скина — no-op без паники.
#[test]
fn playanim_strings_resolve_and_legacy_compat() {
    // Старый .geb: нода без поля клипа — пустая строка, компилируется.
    let legacy =
        "version: 1\nnodes:\n  - { id: 1, pos: [0, 0], kind: play-anim }\nedges: []\nvars: []\n";
    let g = load_geb_str(legacy).unwrap();
    assert_eq!(
        kind_of(&g.nodes[0]),
        Some(BgNodeKind::PlayAnim {
            clip: String::new()
        })
    );
    assert!(
        g.compile(&bg_registry()).is_ok(),
        "старый граф компилируется"
    );

    // Мини-Манекин: тег «бег» и имя «Idle» резолвятся, пустая строка и
    // неизвестность — no-op.
    let (world0, id) = world_with_object();
    let mut world = attach_mini_animator(world0, id);
    let mut g = BehaviorGraph::new("играть");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::PlayAnim {
                clip: "бег".into()
            },
        ),
        n(
            3,
            320.0,
            0.0,
            BgNodeKind::PlayAnim {
                clip: "Idle".into(),
            },
        ),
        n(4, 480.0, 0.0, BgNodeKind::PlayAnim { clip: "  ".into() }),
        n(5, 640.0, 0.0, BgNodeKind::PlayAnim { clip: "2".into() }),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(2, 0, 3, 0), e(3, 0, 4, 0), e(4, 0, 5, 0)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &InputState::default(),
        &[],
        1.0 / 60.0,
        1.0 / 60.0,
    );
    let idx = world
        .instances
        .iter()
        .position(|o| o.id == id)
        .expect("в мире");
    let animator = world.animators.iter().find(|a| a.instance == idx).unwrap();
    let playing: Vec<usize> = animator
        .controller
        .layers()
        .first()
        .unwrap()
        .controller
        .active_clips()
        .iter()
        .map(|a| a.clip)
        .collect();
    assert!(
        playing.contains(&0) && playing.contains(&1) && playing.contains(&2),
        "тег «бег», имя «Idle» и числовая строка «2» резолвятся: {playing:?}"
    );
}

/// Фильтр клипа: событие чужого клипа не активирует узкую ноду.
#[test]
fn anim_event_clip_filter() {
    let (mut world, id) = world_with_object();
    let mut g = BehaviorGraph::new("фильтр");
    g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnAnimEvent { clip: 3 }),
        n(2, 160.0, 0.0, BgNodeKind::SetVar { var: "x".into() }),
        n(3, 160.0, 120.0, BgNodeKind::ConstantScalar { value: 1.0 }),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();
    let events = [BgEvent::new(
        EV_ANIM,
        id,
        0,
        [
            ("layer", BgValue::F32(0 as f32)),
            ("clip", BgValue::F32(4 as f32)),
        ],
    )];
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &events,
        1.0 / 60.0,
        1.0 / 60.0,
    );
    assert_eq!(rt.vars[0], BgValue::F32(0.0), "клип 4 ≠ 3 — нет активации");
    let events = [BgEvent::new(
        EV_ANIM,
        id,
        0,
        [
            ("layer", BgValue::F32(0 as f32)),
            ("clip", BgValue::F32(3 as f32)),
        ],
    )];
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &events,
        1.0 / 60.0,
        2.0 / 60.0,
    );
    assert_eq!(rt.vars[0], BgValue::F32(1.0), "фильтр пропустил свой клип");
}

/// Трансформ подопытного (он в хвосте instances — демо-сцена впереди).
fn obj_transform(world: &World, id: u64) -> glam::Mat4 {
    world
        .instances
        .iter()
        .find(|o| o.id == id)
        .unwrap()
        .instance
        .transform
}

/// SetPosition телепортирует сущность; CameraLookAt ставит позу
/// игровой камеры (34b).
#[test]
fn set_position_and_camera_look_at() {
    let (mut world, id) = world_with_object();
    let mut g = BehaviorGraph::new("телепорт");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(2, 160.0, 0.0, BgNodeKind::SetPosition),
        n(
            3,
            160.0,
            160.0,
            BgNodeKind::ConstantVec3 {
                value: [1.0, 2.0, 3.0],
            },
        ),
        n(4, 360.0, 0.0, BgNodeKind::CameraLookAt),
        n(
            5,
            360.0,
            160.0,
            BgNodeKind::ConstantVec3 {
                value: [0.0, 3.0, -5.0],
            },
        ),
        n(
            6,
            360.0,
            300.0,
            BgNodeKind::ConstantVec3 {
                value: [0.0, 0.0, 0.0],
            },
        ),
    ];
    g.edges = vec![
        e(1, 0, 2, 0),
        e(3, 0, 2, 1),
        e(2, 0, 4, 0),
        e(5, 0, 4, 1), // откуда
        e(6, 0, 4, 2), // на что
    ];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        1.0 / 60.0,
    );
    assert_eq!(world.bg_self_pos(id).unwrap(), glam::vec3(1.0, 2.0, 3.0));
    // Камера из (0,3,-5) смотрит в начало координат.
    assert_eq!(world.play_cam.pos, glam::vec3(0.0, 3.0, -5.0));
    let dir = (glam::Vec3::ZERO - glam::vec3(0.0, 3.0, -5.0)).normalize_or_zero();
    assert!(
        (world.play_cam.yaw - dir.z.atan2(dir.x)).abs() < 1e-5,
        "yaw"
    );
    assert!(
        (world.play_cam.pitch - dir.y.clamp(-1.0, 1.0).asin()).abs() < 1e-5,
        "pitch"
    );
    // Одноразовость OnStart: второй тик ничего не меняет.
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        2.0 / 60.0,
    );
    assert_eq!(world.bg_self_pos(id).unwrap(), glam::vec3(1.0, 2.0, 3.0));
}

/// Мир с полом-статикой (верх y=0) и персонажем без тела на высоте 3;
/// play запущен (физика заведена полом).
fn world_with_floor_and_character() -> (World, u64) {
    let mut world = World::new();
    let floor_m = crate::world::trs(
        glam::vec3(0.0, -0.5, 0.0),
        glam::Vec3::ZERO,
        glam::vec3(40.0, 1.0, 40.0),
    );
    world.instances.push(crate::world::WorldObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        id: 100,
        name: "Пол".into(),
        parent: None,
        tags: Vec::new(),
        layer: 0,
        local: floor_m,
        physics: Some(graphon_physics::BodyParams::default()),
        ragdoll: false,
        behavior_graph: Vec::new(),
        script_params: BTreeMap::new(),
        enabled: true,
        instance: MeshInstance {
            lod_override: None,
            sg_params: BTreeMap::new(),
            material_params: BTreeMap::new(),
            material_asset: 0,
            mesh: graphon_render::mesh::MeshId::CUBE,
            transform: floor_m,
            prev_transform: glam::Mat4::IDENTITY,
            material: graphon_render::snapshot::MaterialSnapshot::default(),
            transparent: false,
            cast_shadows: true,
            surface_mats: std::collections::BTreeMap::new(),
            surface_params: std::collections::BTreeMap::new(),
            morph_weights: Vec::new(),
            reflection_probes: Default::default(),
            reflection_probe_anchor: 0,
        },

        canvas: None,
    });
    let char_m = crate::world::trs(glam::vec3(0.0, 3.0, 0.0), glam::Vec3::ZERO, glam::Vec3::ONE);
    world.instances.push(crate::world::WorldObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        id: 4242,
        name: "персонаж".into(),
        parent: None,
        tags: Vec::new(),
        layer: 0,
        local: char_m,
        physics: None,
        ragdoll: false,
        behavior_graph: Vec::new(),
        script_params: BTreeMap::new(),
        enabled: true,
        instance: MeshInstance {
            lod_override: None,
            sg_params: BTreeMap::new(),
            material_params: BTreeMap::new(),
            material_asset: 0,
            mesh: graphon_render::mesh::MeshId::CUBE,
            transform: char_m,
            prev_transform: glam::Mat4::IDENTITY,
            material: graphon_render::snapshot::MaterialSnapshot::default(),
            transparent: false,
            cast_shadows: true,
            surface_mats: std::collections::BTreeMap::new(),
            surface_params: std::collections::BTreeMap::new(),
            morph_weights: Vec::new(),
            reflection_probes: Default::default(),
            reflection_probe_anchor: 0,
        },

        canvas: None,
    });
    world.start_play();
    (world, 4242)
}

/// Set up a dynamic vehicle using the scene API, without reaching into
/// World::play_physics (which deliberately remains private).
fn dynamic_body_for_behavior_test(world: &mut World, id: u64) {
    use graphon_physics::{BodyKind, BodyParams, ColliderKind};

    world.stop_play();
    world
        .instances
        .iter_mut()
        .find(|o| o.id == id)
        .expect("test entity")
        .physics = Some(BodyParams {
        kind: BodyKind::Dynamic,
        collider: ColliderKind::Box,
        ..Default::default()
    });
    world.start_play();
}

/// Load the real test-course assets, verify controllers, possession and axis map,
/// a dynamic car, and compile the vehicle PrePhysics graph.
/// Two chassis can use exactly the same Behavior graph and wheel tags:
/// wheel mesh lookup is scoped to the current chassis, not global entity IDs.
#[test]
fn vehicle_wheel_mesh_tags_bind_independently_on_two_cars() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/scenes/vehicle_character_test.ges");
    let source = std::fs::read_to_string(path).unwrap();
    let mut doc: crate::scene::GesDocument = serde_yaml_ng::from_str(&source).unwrap();
    let mut second = doc.nodes.iter().find(|node| node.id == 40).unwrap().clone();
    second.id = 50;
    second.name = "Вторая тестовая машина".to_string();
    second.transform.pos[0] += 20.0;
    for child in &mut second.children {
        child.id += 10;
    }
    doc.nodes.push(second);
    let cloned_yaml = serde_yaml_ng::to_string(&doc).unwrap();
    let scene = crate::scene::SceneData::from_ges_str(
        &cloned_yaml,
        &crate::asset_ids::AssetRegistry::empty(),
    )
    .unwrap();
    let world = World::from_scene(&scene);
    for (i, (first, second)) in [(900, 910), (902, 912), (901, 911), (903, 913)]
        .iter()
        .copied()
        .enumerate()
    {
        assert_eq!(
            graphon_behavior::BgHost::vehicle_wheel_mesh(&world, 40, i),
            first
        );
        assert_eq!(
            graphon_behavior::BgHost::vehicle_wheel_mesh(&world, 50, i),
            second
        );
    }
}

#[test]
fn vehicle_character_test_scene_loads_and_compiles() {
    let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let ges = std::fs::read_to_string(assets.join("scenes/vehicle_character_test.ges")).unwrap();
    let scene: crate::scene::GesDocument = serde_yaml_ng::from_str(&ges).unwrap();
    let player = scene
        .nodes
        .iter()
        .find(|n| n.id == 10)
        .expect("FPS character");
    assert!(player
        .behavior_graph
        .iter()
        .any(|b| b.path == "behaviors/fps_controller.geb"));
    assert!(player
        .children
        .iter()
        .any(|c| c.camera.as_ref().is_some_and(|cam| cam.active)));
    let car = scene.nodes.iter().find(|n| n.id == 40).expect("vehicle");
    assert!(
        car.physics.is_some()
            && car
                .behavior_graph
                .iter()
                .any(|b| b.path == "behaviors/vehicle_controller.geb")
    );
    assert_eq!(
        car.children
            .iter()
            .filter(
                |n| n.mesh.is_some() && n.tags.iter().any(|tag| tag.starts_with("vehicle.wheel."))
            )
            .count(),
        4,
        "four tagged wheel meshes; equipment meshes are not wheels"
    );
    for tag in [
        "vehicle.wheel.lf",
        "vehicle.wheel.rf",
        "vehicle.wheel.lr",
        "vehicle.wheel.rr",
    ] {
        assert!(
            car.children
                .iter()
                .any(|child| child.tags.iter().any(|t| t == tag)),
            "wheel auto-binding tag absent: {tag}"
        );
    }
    assert!(scene.nodes.iter().filter(|n| n.physics.is_some()).count() >= 20);

    let input = std::fs::read_to_string(assets.join("input/vehicle_test.geim")).unwrap();
    let map = crate::input_map::InputMapAsset::from_geim_str(&input).unwrap();
    assert!(map.axis("vehicle_throttle").is_some());
    assert!(map.axis("vehicle_steer").is_some());
    assert!(map.axis("vehicle_camera_orbit_x").is_some());
    assert!(map.axis("vehicle_camera_orbit_y").is_some());
    assert!(map.axis("vehicle_brake").is_some());
    assert!(map.axis("move_forward").is_some());
    assert!(map.action("jump").is_some());
    assert!(map.action("vehicle_exit").is_some());
    for name in [
        "vehicle_handbrake",
        "vehicle_shift_up",
        "vehicle_shift_down",
    ] {
        assert!(map.action(name).is_some(), "missing action {name}");
    }
    let mut manager = crate::input_map::InputManager::new(map);
    manager.set_pad_axis(gilrs::Axis::RightZ, 0.7);
    manager.set_pad_axis(gilrs::Axis::LeftZ, 0.45);
    manager.set_pad_axis(gilrs::Axis::LeftStickX, -0.65);
    assert!((manager.state().axis("vehicle_throttle") - 0.7).abs() < 1e-4);
    assert!((manager.state().axis("vehicle_brake") - 0.45).abs() < 1e-4);
    assert!((manager.state().axis("vehicle_steer") + 0.65).abs() < 1e-4);
    manager.set_key(winit::keyboard::KeyCode::KeyD, true);
    assert!((manager.state().axis("vehicle_steer") - 0.35).abs() < 1e-4);
    manager.set_key(winit::keyboard::KeyCode::KeyD, false);
    for path in ["vehicle_possession.geb", "vehicle_chase_camera.geb"] {
        let source = std::fs::read_to_string(assets.join("behaviors").join(path)).unwrap();
        let graph = BehaviorGraph::from_geb_str(&source).unwrap();
        let plan = graph.compile(&bg_registry()).unwrap();
        if path == "vehicle_chase_camera.geb" {
            assert_eq!(
                plan.schedule,
                crate::behavior_graph::BgSchedule::Frame,
                "vehicle camera/visual update must stay out of FixedPre physics"
            );
        }
    }

    let geb = std::fs::read_to_string(assets.join("behaviors/vehicle_controller.geb")).unwrap();
    let graph = BehaviorGraph::from_geb_str(&geb).unwrap();
    let vehicle_node = graph
        .nodes
        .iter()
        .find(|node| node.kind == "vehicle-controller")
        .expect("vehicle controller node");
    assert_eq!(
        vehicle_node.params.len(),
        6,
        "graph has only asset path, input and idle settings"
    );
    assert_eq!(
        vehicle_node.param_str("config.asset"),
        "vehicle_configs/vehicle_test.gevc"
    );
    for key in [
        "input.use_actions",
        "input.deadzone",
        "input.response_curve",
        "input.smoothing",
    ] {
        assert!(
            vehicle_node.params.contains_key(key),
            "missing input setting {key}"
        );
    }
    let source = std::fs::read_to_string(assets.join("vehicle_configs/vehicle_test.gevc")).unwrap();
    let config = graphon_behavior::vehicle_config::VehicleConfig::parse(&source).unwrap();
    assert_eq!(config.mass_kg, 25.0);
    assert_eq!(config.parameters.len(), 105);
    for key in [
        "tire.friction",
        "tire.peak_slip_ratio",
        "tire.peak_slip_angle",
        "tire.sliding_grip",
        "tire.rolling_resistance",
        "tire.wheel_inertia_factor",
        "tire.reference_speed",
        "tire.max_angular_speed",
        "assist.traction_control",
        "assist.stability_assist",
        "steering.max_angle_deg",
        "steering.min_angle_deg",
        "steering.speed_reference",
        "steering.input_rate",
        "steering.return_rate",
        "engine.peak_torque_nm",
        "engine.idle_rpm",
        "engine.peak_torque_rpm",
        "engine.redline_rpm",
        "engine.throttle_response",
        "engine.clutch_response",
        "gearbox.ratio_1",
        "gearbox.ratio_2",
        "gearbox.ratio_3",
        "gearbox.ratio_4",
        "gearbox.ratio_5",
        "gearbox.reverse_ratio",
        "gearbox.final_drive",
        "gearbox.efficiency",
        "gearbox.upshift_rpm",
        "gearbox.downshift_rpm",
        "gearbox.shift_duration",
        "gearbox.direction_change_speed",
        "aero.air_density",
        "aero.drag_coefficient",
        "aero.frontal_area",
        "aero.downforce_coefficient",
        "aero.downforce_area",
        "aero.center_local",
        "chassis.center_of_mass_offset",
        "chassis.inertia_scale",
        "suspension.front_anti_roll_rate",
        "suspension.rear_anti_roll_rate",
        "brakes.front_bias",
        "brakes.handbrake_force",
        "brakes.handbrake_axle",
        "assist.abs_enabled",
        "assist.tcs_enabled",
        "assist.esc_enabled",
        "differential.mode",
        "differential.lsd_bias",
        "drivetrain.layout",
    ] {
        assert!(
            config.parameters.contains_key(key),
            "missing VehicleConfig setting {key}"
        );
        assert!(
            !vehicle_node.params.contains_key(key),
            "physical tuning leaked into graph: {key}"
        );
    }
    let combined = config.applied_to(vehicle_node);
    let params = &combined.params;
    let mounts: [[f32; 3]; 4] = std::array::from_fn(|i| {
        let key = [
            "wheel_lf.local_position",
            "wheel_rf.local_position",
            "wheel_lr.local_position",
            "wheel_rr.local_position",
        ][i];
        match params.get(key) {
            Some(BgParamValue::Vec3(value)) => *value,
            _ => panic!("missing wheel mount {key}"),
        }
    });
    config.check_wheel_geometry(mounts).unwrap();
    // One compiled graph supports two independent chassis configurations
    // using the existing per-entity .ges script_params override.
    let mut default_runtime = graphon_behavior::BgRuntime::from_graph(&graph);
    let config_var_plan = graph.compile(&bg_registry()).unwrap();
    assert_eq!(
        default_runtime.get_var_str(&config_var_plan, "vehicle_config"),
        "vehicle_configs/vehicle_test.gevc"
    );
    let sport_path = "vehicle_configs/vehicle_sport.gevc";
    let overrides = std::collections::BTreeMap::from([(
        "vehicle_config".to_string(),
        graphon_behavior::BgValue::Str(sport_path.into()),
    )]);
    let mut sport_runtime = graphon_behavior::BgRuntime::from_graph_with(&graph, &overrides);
    assert_eq!(
        sport_runtime.get_var_str(&config_var_plan, "vehicle_config"),
        sport_path
    );
    let sport_source = std::fs::read_to_string(assets.join(sport_path)).unwrap();
    let sport = graphon_behavior::vehicle_config::VehicleConfig::parse(&sport_source).unwrap();
    assert_eq!(sport.mass_kg, 38.0);
    assert_eq!(sport.wheelbase, config.wheelbase);
    assert_eq!(sport.parameters.len(), config.parameters.len());
    assert_ne!(
        sport.parameters.get("engine.peak_torque_nm"),
        config.parameters.get("engine.peak_torque_nm")
    );

    for prefix in ["wheel_lf", "wheel_rf", "wheel_lr", "wheel_rr"] {
        for setting in [
            "local_position",
            "radius",
            "suspension_rest_length",
            "max_compression",
            "max_droop",
            "spring_rate",
            "damper_rate",
            "steer",
            "driven",
            "brake",
        ] {
            assert!(config
                .parameters
                .contains_key(&format!("{prefix}.{setting}")));
        }
    }
    let plan = graph.compile(&bg_registry()).unwrap();
    assert_eq!(plan.schedule, crate::behavior_graph::BgSchedule::FixedPre);
    assert!(graph
        .nodes
        .iter()
        .any(|n| n.kind.as_str() == "vehicle-controller"));
    assert!(
        graph.edges.iter().any(|edge| {
            edge.from_node == 1 && edge.from_port == 0 && edge.to_node == 7 && edge.to_port == 0
        }),
        "suspension must run every FixedPre even when nobody is driving"
    );
    assert!(
        graph.edges.iter().any(|edge| {
            edge.from_node == 2 && edge.from_port == 0 && edge.to_node == 7 && edge.to_port == 5
        }),
        "occupancy must gate driver input, not suspension physics"
    );
    assert!(
        !graph.nodes.iter().any(|n| matches!(
            n.kind.as_str(),
            "physics-apply-force"
                | "physics-apply-torque"
                | "physics-force-at-point"
                | "physics-apply-force-at-point"
        )),
        "vehicle graph must not bypass the four contact-patch controller"
    );
}

/// Full Play smoke: the vehicle asset is attached to a simulated Rigidbody,
/// reads ArrowUp through an input map and moves along its forward axis.
#[test]
fn vehicle_character_test_drive_moves_chassis_in_play() {
    use crate::behavior_graph::BgHost;
    use crate::input_map::{InputManager, InputMapAsset};
    use winit::keyboard::KeyCode;

    let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let ges = std::fs::read_to_string(assets.join("scenes/vehicle_character_test.ges")).unwrap();
    let scene =
        crate::scene::SceneData::from_ges_str(&ges, &crate::asset_ids::AssetRegistry::empty())
            .expect("convert test-course scene");
    let graph_src =
        std::fs::read_to_string(assets.join("behaviors/vehicle_controller.geb")).unwrap();
    let graph = BehaviorGraph::from_geb_str(&graph_src).unwrap();
    let map_src = std::fs::read_to_string(assets.join("input/vehicle_test.geim")).unwrap();
    let map = InputMapAsset::from_geim_str(&map_src).unwrap();
    let mut world = World::from_scene(&scene);
    let vehicle_id = 40;
    let graph_uid = 8100465171032472;
    world.behavior_graphs.insert(graph_uid, graph);
    let vehicle = world
        .instances
        .iter_mut()
        .find(|o| o.id == vehicle_id)
        .unwrap();
    vehicle.behavior_graph.clear();
    vehicle.behavior_graph.push(graph_uid);
    world.start_play();
    assert!(world.play_bg.iter().any(|b| b.entity == vehicle_id
        && b.plan.schedule == crate::behavior_graph::BgSchedule::FixedPre));
    assert!(world.add_tag(vehicle_id, "vehicle.occupied"));
    let before_state = BgHost::physics_body_state(&world, vehicle_id).unwrap();
    let before = before_state.position;
    assert!((before_state.forward.length() - 1.0).abs() < 1e-4);
    let ground = BgHost::physics_raycast(
        &mut world,
        before,
        glam::Vec3::NEG_Y,
        2.0,
        u16::MAX,
        vehicle_id,
    );
    assert!(
        ground.is_some(),
        "road must be visible to suspension contact ray"
    );

    let mut input = InputManager::new(map);
    input.set_key(KeyCode::ArrowUp, true);
    assert_eq!(input.state().axis("vehicle_throttle"), 1.0);
    for _ in 0..90 {
        world.play_update(input.state(), 1.0 / 60.0);
        world.update(1.0 / 60.0);
        input.end_frame();
    }
    let after = BgHost::physics_body_state(&world, vehicle_id).unwrap();
    assert!(after.position.is_finite() && after.linear_velocity.is_finite());
    assert!(
        after.position.z < before.z - 0.3,
        "vehicle did not accelerate toward -Z; before={before:?}, after={:?}, vel={:?}",
        after.position,
        after.linear_velocity
    );
    world.stop_play();
}

/// Real Play physics: the unoccupied chassis still runs its four suspension
/// rays and settles on the test track instead of relying on the drive gate.
#[test]
fn vehicle_character_test_idle_suspension_remains_stable() {
    use crate::behavior_graph::BgHost;
    use crate::input_map::{InputManager, InputMapAsset};

    let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let ges = std::fs::read_to_string(assets.join("scenes/vehicle_character_test.ges")).unwrap();
    let scene =
        crate::scene::SceneData::from_ges_str(&ges, &crate::asset_ids::AssetRegistry::empty())
            .expect("vehicle track scene");
    let graph_src =
        std::fs::read_to_string(assets.join("behaviors/vehicle_controller.geb")).unwrap();
    let graph = BehaviorGraph::from_geb_str(&graph_src).unwrap();
    let map_src = std::fs::read_to_string(assets.join("input/vehicle_test.geim")).unwrap();
    let input = InputManager::new(InputMapAsset::from_geim_str(&map_src).unwrap());
    let mut world = World::from_scene(&scene);
    let vehicle_id = 40_u64;
    let graph_uid = 8100465171032472_u64;
    world.behavior_graphs.insert(graph_uid, graph);
    let vehicle = world
        .instances
        .iter_mut()
        .find(|o| o.id == vehicle_id)
        .unwrap();
    vehicle.behavior_graph.clear();
    vehicle.behavior_graph.push(graph_uid);
    world.start_play();
    assert!(world.play_bg.iter().any(|b| {
        b.entity == vehicle_id && b.plan.schedule == crate::behavior_graph::BgSchedule::FixedPre
    }));
    // No "vehicle.occupied" tag: only drive, steering and braking are gated.
    let mut settled_heights = Vec::new();
    for frame in 0..360 {
        world.play_update(input.state(), 1.0 / 60.0);
        world.update(1.0 / 60.0);
        let state = BgHost::physics_body_state(&world, vehicle_id).unwrap();
        assert!(state.position.is_finite() && state.linear_velocity.is_finite());
        assert!(state.position.y > -1.0 && state.position.y < 4.0);
        if frame >= 300 {
            settled_heights.push(state.position.y);
        }
    }
    let lowest = settled_heights
        .iter()
        .copied()
        .fold(f32::INFINITY, f32::min);
    let highest = settled_heights
        .iter()
        .copied()
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(
        highest - lowest < 0.25,
        "idle suspension must damp vertical oscillation: {lowest}..{highest}"
    );
    world.stop_play();
}

/// Bridge test: Behavior sees the actual PhysicsWorld, not an interpolated
/// render transform or worker snapshot. PrePhysics forces affect the next step.
#[test]
fn behavior_physics_bridge_force_at_point_and_masked_raycast() {
    use crate::behavior_graph::BgHost;

    let (mut world, vehicle) = world_with_floor_and_character();
    dynamic_body_for_behavior_test(&mut world, vehicle);
    let initial = BgHost::physics_body_state(&world, vehicle).unwrap();
    assert!(initial.mass > 0.0);
    assert_eq!(initial.linear_velocity, glam::Vec3::ZERO);
    assert!(initial.forward.is_finite() && initial.right.is_finite());
    assert!((initial.forward.length() - 1.0).abs() < 1e-4);
    assert!((initial.right.length() - 1.0).abs() < 1e-4);
    assert!(initial.forward.dot(initial.right).abs() < 1e-4);
    let point = initial.position + glam::Vec3::X;
    assert_eq!(
        BgHost::physics_velocity_at_point(&world, vehicle, point),
        Some(glam::Vec3::ZERO)
    );
    assert!(!BgHost::physics_apply_force(&mut world, 100, glam::Vec3::Y));
    assert!(!BgHost::physics_apply_force_at_point(
        &mut world,
        vehicle,
        glam::Vec3::NAN,
        point
    ));
    assert!(BgHost::physics_apply_force_at_point(
        &mut world,
        vehicle,
        glam::Vec3::Y * 180.0,
        point,
    ));
    world.play_physics_step(1.0 / 60.0);
    let after = BgHost::physics_body_state(&world, vehicle).unwrap();
    assert!(after.linear_velocity.y > 0.0 && after.angular_velocity.z > 0.0);
    assert!(
        BgHost::physics_velocity_at_point(&world, vehicle, point)
            .unwrap()
            .y
            > after.linear_velocity.y
    );

    let hit = BgHost::physics_raycast(
        &mut world,
        glam::vec3(5.0, 4.0, 0.0),
        glam::Vec3::NEG_Y,
        10.0,
        u16::MAX,
        vehicle,
    )
    .expect("floor under vehicle");
    assert_eq!(hit.target, 100, "exclude body and hit only ground");
    assert!((hit.point.y - 0.0).abs() < 0.05);
    assert!(BgHost::physics_raycast(
        &mut world,
        glam::Vec3::ZERO,
        glam::Vec3::ZERO,
        10.0,
        u16::MAX,
        vehicle,
    )
    .is_none());
}

#[test]
fn vehicle_public_behavior_api_covers_full_wheel_solver_surface() {
    use crate::behavior_graph::{BgHost, BgPhysicsRayQuery, BG_PHYSICS_BATCH_RAYS};
    use crate::world::BehaviorDebugPrimitiveKind;

    let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let ges = std::fs::read_to_string(assets.join("scenes/vehicle_character_test.ges")).unwrap();
    let scene =
        crate::scene::SceneData::from_ges_str(&ges, &crate::asset_ids::AssetRegistry::empty())
            .expect("vehicle test scene");
    let mut world = World::from_scene(&scene);
    world.start_play();

    let vehicle = 40_u64;
    let wheel = 900_u64;
    let state = BgHost::physics_body_state(&world, vehicle).expect("vehicle physics");
    let mass = BgHost::physics_mass_properties(&world, vehicle).expect("mass properties");
    assert!(mass.mass > 0.0);
    assert!(
        mass.local_inertia.min_element() > 0.0,
        "dynamic chassis inertia must be exposed: {:?}",
        mass.local_inertia
    );

    let local_point = glam::vec3(0.35, -0.2, 0.8);
    let world_point =
        BgHost::local_to_world_point(&world, vehicle, local_point).expect("local -> world point");
    let roundtrip =
        BgHost::world_to_local_point(&world, vehicle, world_point).expect("world -> local point");
    assert!((roundtrip - local_point).length() < 1e-4);

    let local_dir = glam::vec3(0.2, 0.0, -1.0);
    let world_dir =
        BgHost::local_to_world_direction(&world, vehicle, local_dir).expect("direction to world");
    let dir_roundtrip =
        BgHost::world_to_local_direction(&world, vehicle, world_dir).expect("direction to local");
    assert!((dir_roundtrip - local_dir).length() < 1e-4);
    assert!(
        (world_dir.length() - local_dir.length()).abs() < 1e-4,
        "direction transform must ignore the chassis non-uniform scale"
    );

    let wheel_local_before =
        BgHost::entity_local_transform(&world, wheel).expect("visual wheel local transform");
    let wheel_local_after =
        glam::Mat4::from_translation(glam::vec3(0.0, 0.05, 0.0)) * wheel_local_before;
    assert!(BgHost::set_entity_local_transform(
        &mut world,
        wheel,
        wheel_local_after
    ));
    let wheel_local_readback =
        BgHost::entity_local_transform(&world, wheel).expect("wheel local readback");
    assert!(
        (wheel_local_readback.w_axis.truncate() - wheel_local_after.w_axis.truncate()).length()
            < 1e-5
    );

    let offsets = [
        (-0.65_f32, 0.75_f32),
        (0.65, 0.75),
        (-0.65, -0.75),
        (0.65, -0.75),
    ];
    let queries: [BgPhysicsRayQuery; BG_PHYSICS_BATCH_RAYS] =
        std::array::from_fn(|i| BgPhysicsRayQuery {
            origin: state.position
                + state.right * offsets[i].0
                + state.forward * offsets[i].1
                + state.up * 0.4,
            dir: -state.up,
            max_dist: 3.0,
            mask: u16::MAX,
            exclude: vehicle,
        });
    let hits = BgHost::physics_raycast_batch(&mut world, queries);
    assert!(
        hits.iter().all(Option::is_some),
        "all four wheel rays hit track"
    );
    for hit in hits.into_iter().flatten() {
        assert!(hit.normal.is_finite() && hit.normal.length() > 0.9);
        assert!(hit.surface.friction > 0.0, "surface friction is public");
        let expected_material = world
            .instances
            .iter()
            .find(|object| object.id == hit.target)
            .map_or(0, |object| object.instance.material_asset);
        assert_eq!(hit.surface.material, expected_material);
    }

    BgHost::debug_draw_ray(
        &mut world,
        state.position,
        -state.up,
        1.0,
        glam::Vec3::ONE,
        0.5,
    );
    BgHost::debug_draw_force(
        &mut world,
        state.position,
        state.forward * 100.0,
        0.01,
        glam::Vec3::ONE,
        0.5,
    );
    BgHost::debug_draw_contact(
        &mut world,
        state.position,
        state.up,
        0.25,
        glam::Vec3::ONE,
        0.5,
    );
    assert_eq!(world.behavior_debug_draw.len(), 3);
    assert_eq!(
        world.behavior_debug_draw[0].kind,
        BehaviorDebugPrimitiveKind::Ray
    );
    assert_eq!(
        world.behavior_debug_draw[1].kind,
        BehaviorDebugPrimitiveKind::Force
    );
    assert_eq!(
        world.behavior_debug_draw[2].kind,
        BehaviorDebugPrimitiveKind::Contact
    );

    world.stop_play();
}

#[test]
fn behavior_debug_draw_zero_duration_survives_first_viewport_frame() {
    use crate::behavior_graph::BgHost;

    let mut world = World::from_scene(&crate::scene::SceneData::empty());
    world.start_play();
    BgHost::debug_draw_ray(
        &mut world,
        glam::Vec3::ZERO,
        glam::Vec3::NEG_Z,
        1.0,
        glam::Vec3::ONE,
        0.0,
    );
    assert_eq!(world.behavior_debug_draw.len(), 1);
    world.update(1.0 / 60.0);
    assert_eq!(
        world.behavior_debug_draw.len(),
        1,
        "duration=0 is a one-frame debug primitive"
    );
    world.update(1.0 / 60.0);
    assert!(
        world.behavior_debug_draw.is_empty(),
        "one-frame debug primitive expires on the next update"
    );
    world.stop_play();
}

/// End-to-end: a physical force emitted by a PrePhysics .geb graph affects
/// the SAME solver step, rather than being delayed until the next frame.
#[test]
fn behavior_prephysics_graph_applies_force_before_solver_step() {
    use crate::behavior_graph::BgHost;

    let (mut world, vehicle) = world_with_floor_and_character();
    dynamic_body_for_behavior_test(&mut world, vehicle);
    let mut graph = BehaviorGraph::new("pre-physics-force");
    graph.nodes = vec![
        raw(1, 0.0, 0.0, "on-pre-physics"),
        raw(2, 220.0, 0.0, "physics-apply-force"),
        raw_params(
            3,
            0.0,
            160.0,
            "constant-vec3",
            &[("value", BgParamValue::Vec3([0.0, 180.0, 0.0]))],
        ),
    ];
    graph.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let plan = graph
        .compile(&bg_registry())
        .expect("pre-physics graph compiles");
    assert_eq!(plan.schedule, crate::behavior_graph::BgSchedule::FixedPre);
    world.play_bg.push_back(crate::world::PlayBg {
        component_id: 0,
        entity: vehicle,
        graph_uid: 0,
        plan: std::sync::Arc::new(plan),
        rt: BgRuntime::from_graph(&graph),
        tick_accum: 0.0,
        pending_events: Vec::new(),
        skipped_frame: false,
    });
    let y_before = BgHost::physics_body_state(&world, vehicle)
        .unwrap()
        .position
        .y;
    world.play_physics_step(1.0 / 60.0);
    let state = BgHost::physics_body_state(&world, vehicle).unwrap();
    assert!(
        state.linear_velocity.y > 0.0,
        "PrePhysics force acts in this step"
    );
    assert!(
        state.position.y > y_before,
        "vehicle rises in this solver step"
    );
}

/// Regression: a pushing character transfers a horizontal impulse to a
/// dynamic body; collision-only movement leaves its velocity unchanged.
#[test]
fn move_character_push_force_reaches_dynamic_body_in_play() {
    use graphon_physics::{BodyKind, BodyParams, CharacterSettings, ColliderKind};

    fn impulse_velocity_x(push_force: f32) -> f32 {
        let (mut world, id) = world_with_floor_and_character();
        world.stop_play();

        // Start the capsule on the floor, just outside a dynamic 1 m box.
        let character_pose =
            crate::world::trs(glam::vec3(0.0, 0.9, 0.0), glam::Vec3::ZERO, glam::Vec3::ONE);
        let character = world.instances.iter_mut().find(|o| o.id == id).unwrap();
        character.local = character_pose;
        character.instance.transform = character_pose;
        character.instance.prev_transform = character_pose;

        let mut target = world.instances[0].clone();
        target.id = 800;
        target.name = "толкаемый ящик".into();
        target.physics = Some(BodyParams {
            kind: BodyKind::Dynamic,
            collider: ColliderKind::Box,
            ..Default::default()
        });
        let box_pose =
            crate::world::trs(glam::vec3(1.0, 0.5, 0.0), glam::Vec3::ZERO, glam::Vec3::ONE);
        target.local = box_pose;
        target.instance.transform = box_pose;
        target.instance.prev_transform = box_pose;
        world.instances.push(target);
        world.start_play();

        let _ = world.bg_move_character_push_ex(
            id,
            glam::vec3(0.2, 0.0, 0.0),
            0.4,
            0.5,
            1.0 / 60.0,
            &CharacterSettings::default(),
            push_force,
        );
        crate::behavior_graph::BgHost::physics_body_state(&world, 800)
            .expect("dynamic body")
            .linear_velocity
            .x
    }

    assert!(
        impulse_velocity_x(120.0) > 0.01,
        "moving character must push the dynamic box"
    );
    assert!(
        impulse_velocity_x(0.0).abs() < 1e-6,
        "zero force must preserve collision-only behavior"
    );
}

/// Контроллер нодами (34c): падение → посадка (vel_y копится из
/// GetGravityY, IsGrounded сбрасывает), ходьба, прыжок по OnKey.
#[test]
fn move_character_walks_and_jumps() {
    let (mut world, id) = world_with_floor_and_character();
    let mut g = BehaviorGraph::new("контроллер");
    g.vars = vec![BgVar {
        name: "vel_y".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::SetVar {
                var: "vel_y".into(),
            },
        ),
        n(3, 360.0, 0.0, BgNodeKind::Add),
        n(
            4,
            360.0,
            160.0,
            BgNodeKind::GetVar {
                var: "vel_y".into(),
            },
        ),
        n(5, 560.0, 160.0, BgNodeKind::Multiply),
        n(6, 560.0, 300.0, BgNodeKind::GetGravityY),
        n(7, 560.0, 420.0, BgNodeKind::DeltaTime),
        n(8, 160.0, 200.0, BgNodeKind::MoveCharacter),
        n(9, 400.0, 220.0, BgNodeKind::MakeVec3),
        n(10, 620.0, 220.0, BgNodeKind::Multiply),
        n(11, 620.0, 340.0, BgNodeKind::ConstantScalar { value: 2.0 }),
        n(12, 620.0, 80.0, BgNodeKind::Multiply),
        n(13, 620.0, -40.0, BgNodeKind::ConstantScalar { value: 0.0 }),
        n(15, 400.0, 400.0, BgNodeKind::IsGrounded),
        n(16, 160.0, 540.0, BgNodeKind::Branch),
        n(
            17,
            400.0,
            540.0,
            BgNodeKind::SetVar {
                var: "vel_y".into(),
            },
        ),
        n(18, 620.0, 540.0, BgNodeKind::ConstantScalar { value: 0.0 }),
        n(
            19,
            0.0,
            700.0,
            BgNodeKind::OnKey {
                action: "jump".to_string(),
            },
        ),
        n(20, 400.0, 700.0, BgNodeKind::Branch),
        n(
            21,
            620.0,
            700.0,
            BgNodeKind::SetVar {
                var: "vel_y".into(),
            },
        ),
        n(22, 820.0, 700.0, BgNodeKind::ConstantScalar { value: 4.5 }),
    ];
    g.edges = vec![
        // Exec: кадр → vel_y += g·dt → MoveCharacter → Branch: на
        // земле — сброс vel_y. Отдельно: OnKey(Jump) → Branch по
        // IsGrounded — прыжок.
        e(1, 0, 2, 0),
        e(2, 0, 8, 0),
        e(8, 0, 16, 0),
        e(16, 0, 17, 0),
        e(19, 0, 20, 0),
        e(20, 0, 21, 0),
        // Data: vel_y += g·dt
        e(4, 0, 3, 0),
        e(6, 0, 5, 0),
        e(7, 0, 5, 1),
        e(5, 0, 3, 1),
        e(3, 0, 2, 1),
        // Data: сдвиг = (dt·2; vel_y·dt; 0)
        e(7, 0, 10, 0),
        e(11, 0, 10, 1),
        e(10, 0, 9, 0),
        e(4, 0, 12, 0),
        e(7, 0, 12, 1),
        e(12, 0, 9, 1),
        e(13, 0, 9, 2),
        e(9, 0, 8, 1),
        // Data: g и условия ветвей
        e(15, 0, 16, 1),
        e(18, 0, 17, 1),
        e(15, 0, 20, 1),
        e(22, 0, 21, 1),
    ];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();
    // 2 с: падение с высоты 3 и посадка на пол (верх y=0, капсула 0.9).
    for i in 1..=120 {
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            i as f32 / 60.0,
        );
    }
    let y0 = world.bg_self_pos(id).unwrap().y;
    assert!(y0 < 1.5 && y0 > 0.7, "стоит на полу: {y0}");
    assert!(
        world.bg_grounded.get(&id).copied().unwrap_or(false),
        "IsGrounded после посадки (хост помнит)"
    );
    // Ходьба 0.5 с вдоль X (2 юнита/с в графе).
    let x0 = world.bg_self_pos(id).unwrap().x;
    for i in 121..=150 {
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            i as f32 / 60.0,
        );
    }
    let x1 = world.bg_self_pos(id).unwrap().x;
    assert!((x1 - x0 - 1.0).abs() < 0.3, "ходьба 2 юн/с: dx={}", x1 - x0);
    // Прыжок по грани клавиши.
    let mut jump = InputState::default();
    jump.set_action("jump", true);
    run(&mut world, id, &plan, &mut rt, &jump, &[], 1.0 / 60.0, 2.55);
    let mut y_peak = world.bg_self_pos(id).unwrap().y;
    for i in 154..=210 {
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            i as f32 / 60.0,
        );
        y_peak = y_peak.max(world.bg_self_pos(id).unwrap().y);
    }
    assert!(y_peak > y0 + 0.4, "прыжок поднял: пик {y_peak} против {y0}");
}

/// Delay откладывает продолжение на игровое время.
#[test]
fn delay_defers_continuation() {
    let (mut world, id) = world_with_object();
    let mut g = BehaviorGraph::new("таймер");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(2, 160.0, 0.0, BgNodeKind::Delay { seconds: 0.5 }),
        n(3, 340.0, 0.0, BgNodeKind::Rotate),
        n(
            4,
            340.0,
            160.0,
            BgNodeKind::ConstantVec3 {
                value: [0.0, 90.0, 0.0],
            },
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(2, 0, 3, 0), e(4, 0, 3, 1)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();
    let before = obj_transform(&world, id);
    run(&mut world, id, &plan, &mut rt, &input, &[], 0.25, 0.25);
    assert_eq!(obj_transform(&world, id), before, "до срока — не двигается");
    run(&mut world, id, &plan, &mut rt, &input, &[], 0.35, 0.6);
    assert_eq!(
        obj_transform(&world, id),
        before,
        "0.6 < 0.25+0.5 — ещё нет"
    );
    run(&mut world, id, &plan, &mut rt, &input, &[], 0.2, 0.8);
    let after = obj_transform(&world, id);
    assert_ne!(after, before, "после срока — повернулся");
    run(&mut world, id, &plan, &mut rt, &input, &[], 0.1, 0.9);
    assert_eq!(obj_transform(&world, id), after, "одноразово");
}

/// Переменные: SetVar/Add/GetVar копят счётчик.
#[test]
fn variables_accumulate() {
    let (mut world, id) = world_with_object();
    let mut g = BehaviorGraph::new("счётчик");
    g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(2, 160.0, 0.0, BgNodeKind::SetVar { var: "x".into() }),
        n(3, 340.0, 0.0, BgNodeKind::Add),
        n(4, 340.0, 140.0, BgNodeKind::GetVar { var: "x".into() }),
        n(5, 340.0, 260.0, BgNodeKind::ConstantScalar { value: 1.0 }),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(4, 0, 3, 0), e(5, 0, 3, 1), e(3, 0, 2, 1)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();
    for i in 1..=3 {
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            i as f32 / 60.0,
        );
    }
    assert_eq!(rt.vars[0], BgValue::F32(3.0));
}

/// Vec3-переменная: round-trip файла и накопление через SetVarVec3.
#[test]
fn vec3_var_round_trip_and_accumulate() {
    let mut g = BehaviorGraph::new("маятник");
    g.vars = vec![BgVar {
        name: "поз".into(),
        value: BgValue::Vec3([0.0; 3]),
    }];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::SetVarVec3 {
                var: "поз".into()
            },
        ),
        n(3, 340.0, 0.0, BgNodeKind::Vec3Add),
        n(
            4,
            340.0,
            160.0,
            BgNodeKind::GetVarVec3 {
                var: "поз".into()
            },
        ),
        n(
            5,
            340.0,
            300.0,
            BgNodeKind::ConstantVec3 {
                value: [1.0, 0.0, 0.0],
            },
        ),
    ];
    g.edges = vec![
        e(1, 0, 2, 0), // пуск
        e(4, 0, 3, 0), // старое значение → a
        e(5, 0, 3, 1), // +[1,0,0] → b
        e(3, 0, 2, 1), // сумма → значение
    ];
    // Vec3-переменная пишется списком и читается обратно.
    let mut g = g;
    g.canonicalize();
    let s = g.to_geb_string().unwrap();
    assert!(s.contains("- 0.0"), "vec3 value в файле списком: {s}");
    assert_eq!(load_geb_str(&s).unwrap(), g);
    // Старый формат (голое число) читается как f32-переменная.
    let legacy = "version: 1\nname: старый\nvars:\n- name: x\n  value: 2.5\nnodes: []\nedges: []\n";
    let g2 = load_geb_str(legacy).unwrap();
    assert_eq!(g2.vars[0].value, BgValue::F32(2.5));

    let (mut world, id) = world_with_object();
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();
    for i in 1..=3 {
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            i as f32 / 60.0,
        );
    }
    assert_eq!(rt.vars[0], BgValue::Vec3([3.0, 0.0, 0.0]));
}

/// f32-нода к vec3-переменной — ошибка компиляции с типами.
#[test]
fn var_type_mismatch_is_rejected() {
    let mut g = BehaviorGraph::new("не тот тип");
    g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![n(1, 0.0, 0.0, BgNodeKind::GetVarVec3 { var: "x".into() })];
    assert!(matches!(
        g.compile(&bg_registry()),
        Err(BgError::VarTypeMismatch {
            want: BgType::Vec3,
            got: BgType::F32,
            ..
        })
    ));
}

/// Read-ноды (34a): позиция сущности, yaw камеры, гравитация — из мира.
#[test]
fn read_nodes_see_world() {
    let (mut world, id) = world_with_object();
    world.physics_gravity = glam::vec3(0.0, -9.81, 0.0);
    world.play_cam.yaw = 1.25;
    world.bg_translate(id, glam::vec3(1.0, 2.0, 3.0));
    let mut g = BehaviorGraph::new("щупальца");
    g.vars = vec![
        BgVar {
            name: "поз".into(),
            value: BgValue::Vec3([0.0; 3]),
        },
        BgVar {
            name: "yaw".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "grav".into(),
            value: BgValue::F32(0.0),
        },
    ];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::SetVarVec3 {
                var: "поз".into()
            },
        ),
        n(3, 160.0, 160.0, BgNodeKind::GetPosition),
        n(4, 360.0, 0.0, BgNodeKind::SetVar { var: "yaw".into() }),
        n(5, 360.0, 160.0, BgNodeKind::GetCameraYaw),
        n(6, 560.0, 0.0, BgNodeKind::SetVar { var: "grav".into() }),
        n(7, 560.0, 160.0, BgNodeKind::GetGravityY),
    ];
    g.edges = vec![
        e(1, 0, 2, 0),
        e(3, 0, 2, 1),
        e(2, 0, 4, 0),
        e(5, 0, 4, 1),
        e(4, 0, 6, 0),
        e(7, 0, 6, 1),
    ];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        1.0 / 60.0,
    );
    assert_eq!(
        rt.vars[0],
        BgValue::Vec3([1.0, 2.0, 3.0]),
        "позиция из мира"
    );
    assert_eq!(rt.vars[1], BgValue::F32(1.25), "yaw камеры");
    assert_eq!(rt.vars[2], BgValue::F32(-9.81), "гравитация Y");
}

/// LookInput (dx/dy) и math-ноды: Sin, Clamp, MakeVec3/Vec3Scale/BreakVec3.
#[test]
fn look_input_and_math_nodes() {
    let (mut world, id) = world_with_object();
    let mut g = BehaviorGraph::new("математика");
    g.vars = vec![
        BgVar {
            name: "mx".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "my".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "sin".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "clamp".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "масштаб".into(),
            value: BgValue::Vec3([0.0; 3]),
        },
        BgVar {
            name: "bx".into(),
            value: BgValue::F32(0.0),
        },
    ];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(2, 160.0, 0.0, BgNodeKind::SetVar { var: "mx".into() }),
        n(3, 160.0, 160.0, BgNodeKind::LookInput),
        n(4, 360.0, 0.0, BgNodeKind::SetVar { var: "my".into() }),
        n(5, 560.0, 0.0, BgNodeKind::SetVar { var: "sin".into() }),
        n(6, 560.0, 160.0, BgNodeKind::Sin),
        n(
            7,
            560.0,
            300.0,
            BgNodeKind::ConstantScalar {
                value: std::f32::consts::FRAC_PI_2,
            },
        ),
        n(
            8,
            760.0,
            0.0,
            BgNodeKind::SetVar {
                var: "clamp".into(),
            },
        ),
        n(9, 760.0, 160.0, BgNodeKind::Clamp),
        n(10, 760.0, 300.0, BgNodeKind::ConstantScalar { value: 5.0 }),
        n(11, 760.0, 400.0, BgNodeKind::ConstantScalar { value: 0.0 }),
        n(12, 760.0, 500.0, BgNodeKind::ConstantScalar { value: 3.0 }),
        n(
            13,
            980.0,
            0.0,
            BgNodeKind::SetVarVec3 {
                var: "масштаб".into(),
            },
        ),
        n(14, 980.0, 160.0, BgNodeKind::MakeVec3),
        n(15, 980.0, 340.0, BgNodeKind::Vec3Scale),
        n(16, 980.0, 480.0, BgNodeKind::ConstantScalar { value: 2.0 }),
        n(17, 1200.0, 0.0, BgNodeKind::SetVar { var: "bx".into() }),
        n(18, 1200.0, 160.0, BgNodeKind::BreakVec3),
        n(20, 1200.0, 500.0, BgNodeKind::ConstantScalar { value: 7.0 }),
        n(21, 1200.0, 600.0, BgNodeKind::ConstantScalar { value: 8.0 }),
        n(22, 1200.0, 700.0, BgNodeKind::ConstantScalar { value: 9.0 }),
    ];
    g.edges = vec![
        e(1, 0, 2, 0),
        e(3, 0, 2, 1), // LookInput.dx → mx
        e(2, 0, 4, 0),
        e(3, 1, 4, 1), // LookInput.dy → my
        e(4, 0, 5, 0),
        e(7, 0, 6, 0), // π/2 → Sin
        e(6, 0, 5, 1), // 1.0 → sin
        e(5, 0, 8, 0),
        e(10, 0, 9, 0), // 5 → Clamp
        e(11, 0, 9, 1), // мин 0
        e(12, 0, 9, 2), // макс 3
        e(9, 0, 8, 1),  // 3.0 → clamp
        e(8, 0, 13, 0),
        e(20, 0, 14, 0), // x=7
        e(21, 0, 14, 1), // y=8
        e(22, 0, 14, 2), // z=9
        e(14, 0, 15, 0), // [7,8,9] → ×
        e(16, 0, 15, 1), // множитель 2
        e(15, 0, 13, 1), // [14,16,18] → масштаб
        e(13, 0, 17, 0),
        e(14, 0, 18, 0), // [7,8,9] → Break
        e(18, 0, 17, 1), // x=7 → bx
    ];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let mut input = InputState::default();
    input.look = (4.0, -2.0);
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        1.0 / 60.0,
    );
    assert_eq!(rt.vars[0], BgValue::F32(4.0), "LookInput.dx");
    assert_eq!(rt.vars[1], BgValue::F32(-2.0), "LookInput.dy");
    assert!((1.0 - f32_of(rt.vars[2].clone())).abs() < 1e-5, "Sin(π/2)");
    assert_eq!(rt.vars[3], BgValue::F32(3.0), "Clamp(5; 0; 3)");
    assert_eq!(rt.vars[4], BgValue::Vec3([14.0, 16.0, 18.0]), "Make×Scale");
    assert_eq!(rt.vars[5], BgValue::F32(7.0), "BreakVec3.x");
}

/// f32-значение переменной (хелпер ассертов).
fn f32_of(v: BgValue) -> f32 {
    match v {
        BgValue::F32(x) => x,
        _ => panic!("ожидали f32, было {v:?}"),
    }
}

/// from_graph_with (34d): оверрайд стартовых значений по имени;
/// неизвестное имя или чужой тип (warn) оставляют стартовое.
#[test]
fn from_graph_with_overrides_vars() {
    let mut g = BehaviorGraph::new("маятник");
    g.vars = vec![
        BgVar {
            name: "distance".into(),
            value: BgValue::F32(1.0),
        },
        BgVar {
            name: "axis".into(),
            value: BgValue::Vec3([0.0, 1.0, 0.0]),
        },
    ];
    let mut params = BTreeMap::new();
    params.insert("distance".to_string(), BgValue::F32(3.5));
    params.insert("axis".to_string(), BgValue::Vec3([1.0, 0.0, 0.0]));
    params.insert("нет".to_string(), BgValue::F32(9.0));
    let rt = BgRuntime::from_graph_with(&g, &params);
    assert_eq!(rt.vars[0], BgValue::F32(3.5), "f32-оверрайд");
    assert_eq!(rt.vars[1], BgValue::Vec3([1.0, 0.0, 0.0]), "vec3-оверрайд");
    // Чужой тип: axis объявлен vec3, приходит f32 — стартовое живо.
    let mut wrong = BTreeMap::new();
    wrong.insert("axis".to_string(), BgValue::F32(1.0));
    let rt = BgRuntime::from_graph_with(&g, &wrong);
    assert_eq!(
        rt.vars[1],
        BgValue::Vec3([0.0, 1.0, 0.0]),
        "чужой тип отклонён"
    );
}

/// OnCollision: активация по событию шины, OtherEntity — второй участник.
#[test]
fn collision_destroys_other() {
    let (mut world, id) = world_with_object();
    world.instances.push(crate::world::WorldObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        id: 777,
        name: "жертва".into(),
        parent: None,
        tags: Vec::new(),
        layer: 0,
        local: glam::Mat4::IDENTITY,
        physics: None,
        ragdoll: false,
        behavior_graph: Vec::new(),
        script_params: BTreeMap::new(),
        enabled: true,
        instance: MeshInstance {
            lod_override: None,
            sg_params: BTreeMap::new(),
            material_params: BTreeMap::new(),
            material_asset: 0,
            mesh: graphon_render::mesh::MeshId::CUBE,
            transform: glam::Mat4::IDENTITY,
            prev_transform: glam::Mat4::IDENTITY,
            material: graphon_render::snapshot::MaterialSnapshot::default(),
            transparent: false,
            cast_shadows: true,
            surface_mats: std::collections::BTreeMap::new(),
            surface_params: std::collections::BTreeMap::new(),
            morph_weights: Vec::new(),
            reflection_probes: Default::default(),
            reflection_probe_anchor: 0,
        },

        canvas: None,
    });
    let mut g = BehaviorGraph::new("кара");
    g.vars = vec![BgVar {
        name: "удар".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(2, 0.0, 0.0, BgNodeKind::OnCollision),
        n(3, 340.0, 0.0, BgNodeKind::Destroy),
        n(4, 340.0, 160.0, BgNodeKind::OtherEntity),
        n(
            5,
            340.0,
            320.0,
            BgNodeKind::SetVar {
                var: "удар".into()
            },
        ),
        n(6, 340.0, 480.0, BgNodeKind::CollisionImpulse),
    ];
    // OnCollision → Destroy(цель=OtherEntity) и SetVar(удар=CollisionImpulse).
    g.edges = vec![e(2, 0, 3, 0), e(4, 0, 3, 1), e(2, 0, 5, 0), e(6, 0, 5, 1)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();
    let events = [BgEvent::new(
        EV_COLLISION_START,
        0,
        0,
        [
            ("a", BgValue::Entity(id)),
            ("b", BgValue::Entity(777)),
            ("impulse", BgValue::F32(42.5)),
        ],
    )];
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &events,
        1.0 / 60.0,
        1.0 / 60.0,
    );
    assert!(world.instances.iter().any(|o| o.id == id), "своё живо");
    // Destroy отложен до конца тика (play_remove) — в run() очередь
    // не обрабатывается, удаление делает play_bg_tick.
    assert!(
        world.instances.iter().any(|o| o.id == 777),
        "другое ещё в мире до конца тика"
    );
    assert!(
        world.play_remove.contains(&777),
        "другое в очереди удаления"
    );
    world.playing = true;
    world.play_bg_tick(1.0 / 60.0);
    assert!(
        !world.instances.iter().any(|o| o.id == 777),
        "другое удалено по очереди"
    );
    assert_eq!(
        rt.vars[0],
        BgValue::F32(42.5),
        "CollisionImpulse — импульс удара в переменную"
    );
    // Кадр без событий: OnCollision молчит (тут уже нечего удалять,
    // проверяем отсутствие паники на пустой активации), импульс сброшен.
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        2.0 / 60.0,
    );
    // SetVar без активации не исполняется — переменная держит старое
    // значение; сбрасывается сам импульс ноды.
    // Инбокса у рантайма больше нет — CollisionImpulse вне события даёт 0 (скан кадра пуст).
}

/// OnKey: грань нажатия — одно исполнение на нажатие, удержание молчит.
#[test]
fn on_key_fires_on_press_edge() {
    let (mut world, id) = world_with_object();
    let mut g = BehaviorGraph::new("прыжок");
    g.nodes = vec![
        n(
            1,
            0.0,
            0.0,
            BgNodeKind::OnKey {
                action: "jump".to_string(),
            },
        ),
        n(2, 160.0, 0.0, BgNodeKind::Translate),
        n(
            3,
            340.0,
            0.0,
            BgNodeKind::ConstantVec3 {
                value: [0.0, 1.0, 0.0],
            },
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let mut input = InputState::default();
    input.set_action("jump", true);
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        1.0 / 60.0,
    );
    assert!((world.bg_self_pos(id).unwrap().y - 1.0).abs() < 1e-4);
    // Удержание: грань погашена end_frame'ом, второй кадр не двигает.
    input.end_frame();
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        2.0 / 60.0,
    );
    assert!((world.bg_self_pos(id).unwrap().y - 1.0).abs() < 1e-4);
    // Отпустили и нажали снова — новая грань.
    input.set_action("jump", false);
    input.set_action("jump", true);
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        3.0 / 60.0,
    );
    assert!((world.bg_self_pos(id).unwrap().y - 2.0).abs() < 1e-4);
}

/// Семейство «Действие»: IsAction (зажато), ActionPressed (грань кадра)
/// и AxisInput (ось по имени) читают снимок ввода напрямую.
#[test]
fn action_nodes_read_input_state() {
    let (world, _id) = world_with_object();
    let mut g = BehaviorGraph::new("ввод");
    g.nodes = vec![
        n(
            1,
            0.0,
            0.0,
            BgNodeKind::IsAction {
                action: "jump".to_string(),
            },
        ),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::ActionPressed {
                action: "jump".to_string(),
            },
        ),
        n(
            3,
            320.0,
            0.0,
            BgNodeKind::AxisInput {
                axis: "move_forward".to_string(),
            },
        ),
    ];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let mut input = InputState::default();
    input.set_action("jump", true);
    input.set_axis("move_forward", -1.0);
    let ctx = BgFrame {
        dt: 1.0 / 60.0,
        play_time: 0.0,
        root_plan_uid: 0,
        input: &input,
        events: &[],
        trace: false,
        debug: None,
    };
    assert_eq!(
        eval_out(&plan, &mut rt, &ctx, &world, 0, 1, 0),
        Some(BgValue::Bool(true))
    );
    assert_eq!(
        eval_out(&plan, &mut rt, &ctx, &world, 0, 2, 0),
        Some(BgValue::Bool(true)),
        "грань первого нажатия"
    );
    assert_eq!(
        eval_out(&plan, &mut rt, &ctx, &world, 0, 3, 0),
        Some(BgValue::F32(-1.0))
    );
    // end_frame: зажатое живёт, грань погашена.
    let mut next = input.clone();
    next.end_frame();
    let ctx = BgFrame {
        dt: 1.0 / 60.0,
        play_time: 1.0 / 60.0,
        root_plan_uid: 0,
        input: &next,
        events: &[],
        trace: false,
        debug: None,
    };
    assert_eq!(
        eval_out(&plan, &mut rt, &ctx, &world, 0, 1, 0),
        Some(BgValue::Bool(true)),
        "зажатое живёт после end_frame"
    );
    assert_eq!(
        eval_out(&plan, &mut rt, &ctx, &world, 0, 2, 0),
        Some(BgValue::Bool(false)),
        "грань — ровно один кадр"
    );
}

/// Обратная совместимость: поле action со старым enum-сериализатором
/// (`action: jump`) читается без миграции — строковое поле даёт тот же
/// текст, запись возвращает его же.
#[test]
fn legacy_action_field_reads_without_migration() {
    let yaml = "\
version: 1
name: прыжок
vars: []
nodes:
  - id: 1
    pos: [0.0, 0.0]
    kind: on-key
    action: jump
  - id: 2
    pos: [160.0, 0.0]
    kind: is-action
    action: fire
edges: []
";
    let g = load_geb_str(yaml).expect("старый .geb читается");
    assert_eq!(
        kind_of(&g.nodes[0]),
        Some(BgNodeKind::OnKey {
            action: "jump".to_string()
        })
    );
    assert_eq!(
        kind_of(&g.nodes[1]),
        Some(BgNodeKind::IsAction {
            action: "fire".to_string()
        })
    );
    let s = g.to_geb_string().unwrap();
    assert!(s.contains("action: jump"), "запись без миграции: {s}");
}

/// Цикл потока без Delay (Rotate сам в себя) рвётся лимитом шагов.
#[test]
fn runaway_loop_hits_step_limit() {
    let (mut world, id) = world_with_object();
    let mut g = BehaviorGraph::new("бесконечность");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(2, 160.0, 0.0, BgNodeKind::Rotate),
        n(
            3,
            340.0,
            0.0,
            BgNodeKind::ConstantVec3 {
                value: [360.0, 0.0, 0.0],
            },
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(2, 0, 2, 0)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        1.0 / 60.0,
    );
    assert_eq!(rt.steps, BG_STEP_LIMIT + 1, "обрыв на лимите");
}

// ── Боевой слой (этап 45): урон, теги, хитскан ──

/// Round-trip боевых нод через .geb: кебаб-имена и типы портов.
#[test]
fn combat_nodes_round_trip_and_compile() {
    let mut g = BehaviorGraph::new("стрельба");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnDeath),
        n(2, 160.0, 0.0, BgNodeKind::Damage { var: "hp".into() }),
        n(3, 160.0, 160.0, BgNodeKind::Raycast),
        n(4, 320.0, 0.0, BgNodeKind::GetHealth { var: "hp".into() }),
        n(
            5,
            320.0,
            160.0,
            BgNodeKind::HasTag {
                tag: "target".into(),
                include_children: false,
            },
        ),
        n(
            6,
            480.0,
            160.0,
            BgNodeKind::FindByTag {
                tag: "player".into(),
                include_children: false,
            },
        ),
        n(7, 640.0, 160.0, BgNodeKind::CameraRay),
    ];
    assert!(g.compile(&bg_registry()).is_ok());
    let text = g.to_geb_string().unwrap();
    for kind in [
        "kind: on-death",
        "kind: raycast",
        "kind: get-health",
        "kind: has-tag",
        "kind: find-by-tag",
        "kind: camera-ray",
    ] {
        assert!(text.contains(kind), "{kind} в файле: {text}");
    }
    assert_eq!(load_geb_str(&text).unwrap(), g);
}

/// Назначить граф сущности мира (запись PlayBg): переменные графа
/// доступны боевым нодам через bg_var_f32/bg_set_var_f32, события —
/// через шину мира при play_bg_tick.
fn attach_graph(world: &mut World, id: u64, g: &BehaviorGraph) {
    world.play_bg.push_back(crate::world::PlayBg {
        component_id: 0,
        entity: id,
        graph_uid: 0,
        plan: std::sync::Arc::new(g.compile(&bg_registry()).unwrap()),
        rt: BgRuntime::from_graph(g),
        tick_accum: 0.0,
        pending_events: Vec::new(),
        skipped_frame: false,
    });
}

/// Граф-«выстрел»: OnStart → action(сила=amount, цель=target).
fn one_shot(action: BgNodeKind, amount: f32, target: u64) -> BehaviorGraph {
    let mut g = BehaviorGraph::new("разовый удар");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(2, 160.0, 0.0, action),
        n(3, 320.0, 0.0, BgNodeKind::ConstantScalar { value: amount }),
        n(4, 480.0, 0.0, BgNodeKind::ConstantEntity { value: target }),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(4, 0, 2, 2)];
    g
}

/// Сквозной путь Этапа 3 (docs/ui.md): компонент Canvas на объекте →
/// клик по кнопке его .gui → EV_UI_CLICK адресован target'ом сущности-
/// носителя → граф на ней («При событии» по "ui-click") нодой ui-set-text
/// меняет текст label'а СВОЕГО канваса (маршрутизация по self_id через
/// префикс `#<id>/` мега-документа).
#[test]
fn canvas_click_through_graph_relabels() {
    let gui = r#"
version: 1
elements:
  - name: btn
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 100, 40] }
    components:
      - button: { text: "Пуск" }
  - name: label
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 60, 200, 90] }
    components:
      - text: { value: "до" }
"#;
    let (mut world, obj_id) = world_with_object();
    world.instances[0].canvas = Some(crate::scene::SceneCanvas {
        view_model: String::new(),
        item_templates: Vec::new(),
        doc: "ui/test_click.gui".into(),
        order: 0,
        bindings: Vec::new(),
    });
    world.apply_ui_source_str("ui/test_click.gui", gui).unwrap();
    world.playing = true;

    let mut g = BehaviorGraph::new("клик → текст");
    g.nodes = vec![
        BgNode {
            id: 1,
            pos: [0.0, 0.0],
            kind: "on-event".into(),
            params: std::collections::BTreeMap::from([(
                "event".to_string(),
                BgParamValue::Str("ui-click".to_string()),
            )]),
        },
        BgNode {
            id: 2,
            pos: [160.0, 0.0],
            kind: "ui-set-text".into(),
            params: std::collections::BTreeMap::from([(
                "path".to_string(),
                BgParamValue::Str("label.text.value".to_string()),
            )]),
        },
        BgNode {
            id: 3,
            pos: [320.0, 0.0],
            kind: "constant-str".into(),
            params: std::collections::BTreeMap::from([(
                "value".to_string(),
                BgParamValue::Str("после".to_string()),
            )]),
        },
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    attach_graph(&mut world, obj_id, &g);

    // Клик по кнопке канваса (оконные px; label выше кнопки не задет).
    {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        rt.set_viewport([800.0, 600.0]);
        rt.on_mouse_move(50.0, 20.0);
        rt.on_mouse_button(0, true, 50.0, 20.0);
        rt.on_mouse_button(0, false, 50.0, 20.0);
    }
    world.play_bg_tick(1.0 / 60.0);

    let ui = world.ui.borrow();
    let rt = ui.as_ref().unwrap();
    assert_eq!(
        rt.get_property(&format!("#{obj_id}/label.text.value")),
        Ok(graphon_ui::UiValue::Str("после".into())),
        "ui-set-text графа сущности пишет в канвас по префиксу #id"
    );
    // Глобального «label» нет — путь без префикса не резолвится.
    assert!(rt.get_property("label.text.value").is_err());
    drop(ui);

    // Этап 4: стоп Play сбрасывает мутации рантайма (пересбор из ui_src) —
    // label возвращается к исходному «до».
    world.stop_play();
    let ui = world.ui.borrow();
    let rt = ui.as_ref().unwrap();
    assert_eq!(
        rt.get_property(&format!("#{obj_id}/label.text.value")),
        Ok(graphon_ui::UiValue::Str("до".into())),
        "после стопа рантайм пересобран из ui_src — мутации графа сброшены"
    );
}

/// Канвас на пустышке (Этап 4): тот же сквозной путь, что у объекта —
/// клик по кнопке канваса группы ловит «При событии» графа на самой
/// пустышке (target = id группы), ui-set-text пишет в её канвас.
#[test]
fn canvas_click_through_group_relabels() {
    let gui = r#"
version: 1
elements:
  - name: btn
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 100, 40] }
    components:
      - button: { text: "Пуск" }
  - name: label
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 60, 200, 90] }
    components:
      - text: { value: "до" }
"#;
    let (mut world, _) = world_with_object();
    let gid = 7777u64;
    world.groups.push(crate::world::GroupNode {
        id: gid,
        name: "меню".into(),
        canvas: Some(crate::scene::SceneCanvas {
            view_model: String::new(),
            item_templates: Vec::new(),
            doc: "ui/test_group.gui".into(),
            order: 0,
            bindings: Vec::new(),
        }),
        ..Default::default()
    });
    world.apply_ui_source_str("ui/test_group.gui", gui).unwrap();
    world.playing = true;

    let mut g = BehaviorGraph::new("клик → текст (пустышка)");
    g.nodes = vec![
        BgNode {
            id: 1,
            pos: [0.0, 0.0],
            kind: "on-event".into(),
            params: std::collections::BTreeMap::from([(
                "event".to_string(),
                BgParamValue::Str("ui-click".to_string()),
            )]),
        },
        BgNode {
            id: 2,
            pos: [160.0, 0.0],
            kind: "ui-set-text".into(),
            params: std::collections::BTreeMap::from([(
                "path".to_string(),
                BgParamValue::Str("label.text.value".to_string()),
            )]),
        },
        BgNode {
            id: 3,
            pos: [320.0, 0.0],
            kind: "constant-str".into(),
            params: std::collections::BTreeMap::from([(
                "value".to_string(),
                BgParamValue::Str("после".to_string()),
            )]),
        },
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    attach_graph(&mut world, gid, &g);

    {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        rt.set_viewport([800.0, 600.0]);
        rt.on_mouse_move(50.0, 20.0);
        rt.on_mouse_button(0, true, 50.0, 20.0);
        rt.on_mouse_button(0, false, 50.0, 20.0);
    }
    world.play_bg_tick(1.0 / 60.0);

    let ui = world.ui.borrow();
    let rt = ui.as_ref().unwrap();
    assert_eq!(
        rt.get_property(&format!("#{gid}/label.text.value")),
        Ok(graphon_ui::UiValue::Str("после".into())),
        "ui-set-text графа пустышки пишет в её канвас"
    );
}

/// Порядок перекрытия канвасов (Этап 4): rebuild_ui мержит канвасы по
/// (order, id) — выше order выше в z (позже в векторе элементов).
#[test]
fn canvas_order_sorts_merged_document() {
    let gui = r#"
version: 1
elements:
  - name: mark
    components:
      - text: { value: "x" }
"#;
    let (mut world, obj_id) = world_with_object();
    // Второй объект с МЕНЬШИМ order (должен перекрывать первый).
    world.instances[0].canvas = Some(crate::scene::SceneCanvas {
        view_model: String::new(),
        item_templates: Vec::new(),
        doc: "ui/order_a.gui".into(),
        order: 5,
        bindings: Vec::new(),
    });
    let other = 8888u64;
    world.instances.push(crate::world::WorldObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        id: other,
        name: "верхний".into(),
        canvas: Some(crate::scene::SceneCanvas {
            view_model: String::new(),
            item_templates: Vec::new(),
            doc: "ui/order_b.gui".into(),
            order: -1,
            bindings: Vec::new(),
        }),
        ..world.instances[0].clone()
    });
    world.apply_ui_source_str("ui/order_a.gui", gui).unwrap();
    world.apply_ui_source_str("ui/order_b.gui", gui).unwrap();

    let ui = world.ui.borrow();
    let rt = ui.as_ref().unwrap();
    let doc = rt.doc();
    let low = doc
        .find(&format!("#{obj_id}/mark"))
        .expect("канвас order 5");
    let high = doc
        .find(&format!("#{other}/mark"))
        .expect("канвас order -1");
    assert!(
        high < low,
        "канвас с order -1 мержится раньше (ниже в z), order 5 — выше: {high} vs {low}"
    );
    // Synthetic root'ы в том же порядке.
    let root_low = doc.find(&format!("#{obj_id}")).unwrap();
    let root_high = doc.find(&format!("#{other}")).unwrap();
    assert!(root_high < root_low);
}

/// Data-binding (Этап 4, волна 4.2): переменная графа → свойство элемента
/// канваса без единой ноды ui-set-* — HP-бар декларативно. Синхронизатор
/// пишет значение в конце play_bg_tick (после тиков графов).
#[test]
fn canvas_binding_syncs_var_to_property() {
    let gui = r#"
version: 1
elements:
  - name: bar
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 200, 24] }
    components:
      - progress_bar: { value: 0.0 }
"#;
    let (mut world, obj_id) = world_with_object();
    world.instances[0].canvas = Some(crate::scene::SceneCanvas {
        view_model: String::new(),
        item_templates: Vec::new(),
        doc: "ui/bind.gui".into(),
        order: 0,
        bindings: vec![crate::scene::CanvasBinding {
            var: "hp".into(),
            path: "bar.progress_bar.value".into(),
            ..Default::default()
        }],
    });
    world.apply_ui_source_str("ui/bind.gui", gui).unwrap();
    world.playing = true;

    // Граф: переменная «hp»; OnStart пишет в неё 0.42.
    let mut g = BehaviorGraph::new("hp");
    g.vars = vec![BgVar {
        name: "hp".into(),
        value: BgValue::F32(1.0),
    }];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(2, 160.0, 0.0, BgNodeKind::SetVar { var: "hp".into() }),
        n(3, 320.0, 0.0, BgNodeKind::ConstantScalar { value: 0.42 }),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    attach_graph(&mut world, obj_id, &g);

    let read = |world: &World| -> f32 {
        let ui = world.ui.borrow();
        let rt = ui.as_ref().unwrap();
        match rt.get_property(&format!("#{obj_id}/bar.progress_bar.value")) {
            Ok(graphon_ui::UiValue::F32(v)) => v,
            other => panic!("progress.value: {other:?}"),
        }
    };
    assert_eq!(read(&world), 0.0, "до тика — исходное значение");
    world.play_bg_tick(1.0 / 60.0);
    assert!(
        (read(&world) - 0.42).abs() < 1e-6,
        "после тика биндинг перенёс переменную в progress_bar"
    );
    // Кеш: повторный тик без изменения переменной не трогает свойство.
    world.play_bg_tick(1.0 / 60.0);
    assert!((read(&world) - 0.42).abs() < 1e-6);
    // Стоп: рантайм пересобран — значение вернулось к исходному.
    world.stop_play();
    assert_eq!(read(&world), 0.0, "stop_play сбросил рантайм");
}

/// One source must update every compiled target independently.
#[test]
fn canvas_binding_updates_multiple_targets() {
    let gui = r#"
version: 1
elements:
  - name: first
    components:
      - progress_bar: {value: 0.0}
  - name: second
    components:
      - progress_bar: {value: 0.0}
"#;
    let (mut world, entity) = world_with_object();
    world.instances[0].canvas = Some(crate::scene::SceneCanvas {
        doc: "ui/multi_binding.gui".into(),
        order: 0,
        bindings: vec![
            crate::scene::CanvasBinding {
                var: "hp".into(),
                path: "first.progress_bar.value".into(),
                ..Default::default()
            },
            crate::scene::CanvasBinding {
                var: "hp".into(),
                path: "second.progress_bar.value".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    world
        .apply_ui_source_str("ui/multi_binding.gui", gui)
        .unwrap();
    world.playing = true;
    let mut graph = BehaviorGraph::new("multi");
    graph.vars = vec![BgVar {
        name: "hp".into(),
        value: BgValue::F32(0.35),
    }];
    attach_graph(&mut world, entity, &graph);
    world.play_bg_tick(1.0 / 60.0);
    for name in ["first", "second"] {
        assert_eq!(
            world
                .ui
                .borrow()
                .as_ref()
                .unwrap()
                .get_property(&format!("#{entity}/{name}.progress_bar.value")),
            Ok(graphon_ui::UiValue::F32(0.35))
        );
    }
    assert!(world.bg_set_var_f32(entity, "hp", 0.8));
    world.play_bg_tick(1.0 / 60.0);
    for name in ["first", "second"] {
        assert_eq!(
            world
                .ui
                .borrow()
                .as_ref()
                .unwrap()
                .get_property(&format!("#{entity}/{name}.progress_bar.value")),
            Ok(graphon_ui::UiValue::F32(0.8))
        );
    }
}

#[test]
fn canvas_two_way_property_changed_and_commit_triggers() {
    let gui = r#"
version: 1
elements:
  - name: live
    transform: {anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 200, 30]}
    components:
      - slider: {min: 0.0, max: 1.0, value: 0.0}
  - name: committed
    transform: {anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 40, 200, 70]}
    components:
      - slider: {min: 0.0, max: 1.0, value: 0.0}
"#;
    let (mut world, entity) = world_with_object();
    world.instances[0].canvas = Some(crate::scene::SceneCanvas {
        doc: "ui/two_way.gui".into(),
        order: 0,
        bindings: vec![
            crate::scene::CanvasBinding {
                var: "live_value".into(),
                path: "live.slider.value".into(),
                mode: graphon_ui::UiBindingMode::TwoWay,
                update_trigger: graphon_ui::UiBindingTrigger::PropertyChanged,
            },
            crate::scene::CanvasBinding {
                var: "committed_value".into(),
                path: "committed.slider.value".into(),
                mode: graphon_ui::UiBindingMode::TwoWay,
                update_trigger: graphon_ui::UiBindingTrigger::OnCommit,
            },
        ],
        ..Default::default()
    });
    world.apply_ui_source_str("ui/two_way.gui", gui).unwrap();
    world.playing = true;
    let mut graph = BehaviorGraph::new("two_way");
    graph.vars = vec![
        BgVar {
            name: "live_value".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "committed_value".into(),
            value: BgValue::F32(0.0),
        },
    ];
    attach_graph(&mut world, entity, &graph);
    world.play_bg_tick(1.0 / 60.0);
    {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        rt.set_viewport([800.0, 600.0]);
        rt.on_mouse_button(0, true, 100.0, 15.0);
    }
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(world.bg_var_f32(entity, "live_value"), Some(0.5));
    {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        rt.on_mouse_button(0, false, 100.0, 15.0);
        rt.on_mouse_button(0, true, 150.0, 55.0);
    }
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(
        world.bg_var_f32(entity, "committed_value"),
        Some(0.0),
        "OnCommit does not write during drag"
    );
    {
        let mut ui = world.ui.borrow_mut();
        ui.as_mut().unwrap().on_mouse_button(0, false, 150.0, 55.0);
    }
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(world.bg_var_f32(entity, "committed_value"), Some(0.75));
}

#[test]
fn canvas_declared_view_model_schema_is_loaded() {
    let gui = r#"
version: 1
elements:
  - name: volume
    components:
      - slider: {value: 0.0}
"#;
    let (mut world, entity) = world_with_object();
    world.instances[0].canvas = Some(crate::scene::SceneCanvas {
        doc: "ui/schema_binding.gui".into(),
        view_model: "ui/viewmodels/settings.guivm".into(),
        bindings: vec![crate::scene::CanvasBinding {
            var: "volume".into(),
            path: "volume.slider.value".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    world
        .apply_ui_source_str("ui/schema_binding.gui", gui)
        .unwrap();
    world.playing = true;
    let mut graph = BehaviorGraph::new("typed");
    graph.vars = vec![BgVar {
        name: "volume".into(),
        value: BgValue::F32(0.8),
    }];
    attach_graph(&mut world, entity, &graph);
    world.play_bg_tick(1.0 / 60.0);
    let ui = world.ui.borrow();
    let rt = ui.as_ref().unwrap();
    let model = rt.view_models().instance(entity).unwrap();
    assert_eq!(model.schema().name, "Settings");
    assert_eq!(
        model.get("volume"),
        Some(&graphon_ui::UiVmValue::Float(0.8))
    );
}

#[test]
fn canvas_two_way_without_behavior_uses_declared_view_model() {
    let gui = r#"
version: 1
elements:
  - name: volume
    transform: {anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 200, 30]}
    components:
      - slider: {min: 0.0, max: 1.0, value: 0.0}
"#;
    let (mut world, entity) = world_with_object();
    world.instances[0].canvas = Some(crate::scene::SceneCanvas {
        doc: "ui/standalone_vm.gui".into(),
        view_model: "ui/viewmodels/settings.guivm".into(),
        bindings: vec![crate::scene::CanvasBinding {
            var: "volume".into(),
            path: "volume.slider.value".into(),
            mode: graphon_ui::UiBindingMode::TwoWay,
            update_trigger: graphon_ui::UiBindingTrigger::PropertyChanged,
        }],
        ..Default::default()
    });
    world
        .apply_ui_source_str("ui/standalone_vm.gui", gui)
        .unwrap();
    world.playing = true;
    world.play_bg_tick(1.0 / 60.0);
    {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        assert_eq!(
            rt.get_property(&format!("#{entity}/volume.slider.value")),
            Ok(graphon_ui::UiValue::F32(0.65))
        );
        rt.set_viewport([800.0, 600.0]);
        rt.on_mouse_button(0, true, 100.0, 15.0);
    }
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(
        world
            .ui
            .borrow()
            .as_ref()
            .unwrap()
            .view_models()
            .instance(entity)
            .unwrap()
            .get("volume"),
        Some(&graphon_ui::UiVmValue::Float(0.5))
    );
}

#[test]
fn canvas_item_template_uses_stable_keys_and_behavior_collection_queue() {
    use graphon_behavior::BgHost;

    let (mut world, entity) = world_with_object();
    world.instances[0].canvas = Some(crate::scene::SceneCanvas {
        doc: "ui/inventory_canvas.gui".into(),
        view_model: "ui/viewmodels/inventory.guivm".into(),
        item_templates: vec![graphon_ui::UiItemTemplateMount {
            collection: "items".into(),
            host: "inventory".into(),
            template: "ui/templates/inventory_slot.guit".into(),
            row_step: 38.0,
        }],
        ..Default::default()
    });
    world.load_ui_source("ui/inventory_canvas.gui").unwrap();
    world.playing = true;
    world
        .ui_collection_command(
            entity,
            "items",
            "insert",
            100,
            0,
            "",
            "{name: 'Sword', count: 2, icon: ''}",
        )
        .unwrap();
    world.play_bg_tick(1.0 / 60.0);
    {
        let ui = world.ui.borrow();
        let runtime = ui.as_ref().unwrap();
        assert_eq!(
            runtime.get_property(&format!("#{entity}/inventory/@100/title.text.value")),
            Ok(graphon_ui::UiValue::Str("Sword".into()))
        );
        assert_eq!(
            runtime.get_property(&format!(
                "#{entity}/inventory/@100/nested0/badge.text.value"
            )),
            Ok(graphon_ui::UiValue::Str("2".into()))
        );
        let item = runtime
            .item_context_for_path(&format!("#{entity}/inventory/@100/title"))
            .unwrap();
        assert_eq!(item.item_key, graphon_ui::UiItemId(100));
        assert_eq!(item.collection, "items");
    }
    world
        .ui_collection_command(entity, "items", "update_field", 100, 0, "count", "5")
        .unwrap();
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(
        world.ui.borrow().as_ref().unwrap().get_property(&format!(
            "#{entity}/inventory/@100/nested0/badge.text.value"
        )),
        Ok(graphon_ui::UiValue::Str("5".into()))
    );
    world
        .ui_collection_command(
            entity,
            "items",
            "insert",
            101,
            0,
            "",
            "{name: 'Shield', count: 1, icon: ''}",
        )
        .unwrap();
    world.play_bg_tick(1.0 / 60.0);
    let ui = world.ui.borrow();
    let rt = ui.as_ref().unwrap();
    assert!(rt
        .doc()
        .find(&format!("#{entity}/inventory/@100/root"))
        .is_some());
    assert!(rt
        .doc()
        .find(&format!("#{entity}/inventory/@101/root"))
        .is_some());
    let collection = rt
        .view_models()
        .instance(entity)
        .unwrap()
        .collection("items")
        .unwrap();
    assert_eq!(
        collection
            .items()
            .iter()
            .map(|item| item.id.0)
            .collect::<Vec<_>>(),
        vec![101, 100]
    );
}

#[test]
fn native_list_and_grid_views_mount_and_track_behavior_items() {
    use graphon_behavior::BgHost;
    for (doc, kind) in [
        ("ui/inventory_list.gui", "list_view"),
        ("ui/inventory_grid.gui", "grid_view"),
    ] {
        let (mut world, entity) = world_with_object();
        world.instances[0].canvas = Some(crate::scene::SceneCanvas {
            doc: doc.into(),
            view_model: "ui/viewmodels/inventory.guivm".into(),
            ..Default::default()
        });
        // The native component declares its source/template itself. There is
        // intentionally no legacy SceneCanvas.item_templates entry.
        world.load_ui_source(doc).unwrap();
        world.playing = true;
        world
            .ui_collection_command(
                entity,
                "items",
                "insert",
                70,
                0,
                "",
                "{name: 'Sword', count: 2, icon: ''}",
            )
            .unwrap();
        world
            .ui_collection_command(
                entity,
                "items",
                "insert",
                71,
                1,
                "",
                "{name: 'Shield', count: 1, icon: ''}",
            )
            .unwrap();
        world.play_bg_tick(1.0 / 60.0);
        let ui = world.ui.borrow();
        let runtime = ui.as_ref().unwrap();
        let host = format!("#{entity}/inventory");
        let element = runtime.doc().find(&host).expect("native view host");
        let has_component =
            runtime.doc().elements[element]
                .components
                .iter()
                .any(|component| match (kind, component) {
                    ("list_view", graphon_ui::Component::ListView(_)) => true,
                    ("grid_view", graphon_ui::Component::GridView(_)) => true,
                    _ => false,
                });
        assert!(has_component, "{kind} must deserialize");
        assert_eq!(
            runtime.get_property(&format!("{host}/@70/title.text.value")),
            Ok(graphon_ui::UiValue::Str("Sword".into()))
        );
        assert_eq!(
            runtime.get_property(&format!("{host}/@71/title.text.value")),
            Ok(graphon_ui::UiValue::Str("Shield".into()))
        );
        assert!(runtime.doc().elements[element]
            .components
            .iter()
            .any(|component| matches!(component, graphon_ui::Component::ScrollView(_))));
    }
}

/// Image (Этап 4.7): rebuild_ui грузит PNG из assets в UI-атлас, квад печётся
/// со слотом UV; битый путь — квад молча пропускается (WARN разово).
#[test]
fn ui_image_loads_into_atlas_on_rebuild() {
    // Минимальный PNG 4×3 на диске (assets-root — абсолютный в тестах,
    // не зависит от cwd процесса), уникальное имя волны.
    let rel = "ui/__test_img47.png";
    let path = crate::world::ui::ui_assets_root().join(rel);
    {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, 4, 3);
        enc.set_color(png::ColorType::Rgba);
        let mut writer = enc.write_header().unwrap();
        writer.write_image_data(&vec![255u8; 4 * 3 * 4]).unwrap();
        writer.finish().unwrap();
        std::fs::write(&path, &out).unwrap();
    }
    let gui = r#"
version: 1
elements:
  - name: pic
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 40, 30] }
    components:
      - image: { texture: "ui/__test_img47.png" }
"#;
    let (mut world, obj_id) = world_with_object();
    world.instances[0].canvas = Some(crate::scene::SceneCanvas {
        view_model: String::new(),
        item_templates: Vec::new(),
        doc: "ui/img47.gui".into(),
        order: 0,
        bindings: Vec::new(),
    });
    world.apply_ui_source_str("ui/img47.gui", gui).unwrap();
    {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        assert!(
            rt.atlas()
                .uv(&graphon_ui::AtlasKey::Image("ui/__test_img47.png".into()))
                .is_some(),
            "rebuild_ui загрузил PNG в атлас"
        );
        // vp ставит рендер-путь; в тесте — руками (без vp bake пуст).
        rt.set_viewport([1920.0, 1080.0]);
        let frame = rt.bake();
        // Мир несёт и глобальный demo-документ — ищем квад по точным позициям
        // rect'а канвасной картинки (0,0)-(40,30) и UV внутри её слота.
        let uv = rt
            .atlas()
            .uv(&graphon_ui::AtlasKey::Image("ui/__test_img47.png".into()))
            .unwrap();
        let in_rect = |v: &graphon_ui::UiVertex| {
            (v.pos == [0.0, 0.0]
                || v.pos == [40.0, 0.0]
                || v.pos == [40.0, 30.0]
                || v.pos == [0.0, 30.0])
                && v.uv[0] >= uv[0]
                && v.uv[0] <= uv[2]
                && v.uv[1] >= uv[1]
                && v.uv[1] <= uv[3]
        };
        let n = frame.verts.iter().filter(|v| in_rect(v)).count();
        assert_eq!(n, 4, "один квад картинки канваса #{obj_id}");
    }
    // Битая картинка: рантайм пересобран (элемент канваса на месте), слот
    // не аллоцирован — квада картинки нет.
    let gui_bad = gui.replace("ui/__test_img47.png", "ui/__nope47.png");
    world.apply_ui_source_str("ui/img47.gui", &gui_bad).unwrap();
    let (pic_ok, n_bad) = {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        rt.set_viewport([1920.0, 1080.0]);
        let _ = rt.bake();
        (
            rt.doc().find(&format!("#{obj_id}/pic")).is_some(),
            rt.atlas()
                .uv(&graphon_ui::AtlasKey::Image("ui/__nope47.png".into()))
                .is_some(),
        )
    };
    assert!(pic_ok, "рантайм пересобран с элементом канваса");
    assert!(!n_bad, "битая картинка не аллоцировала слот");
    // png + подхваченный watcher'ом sidecar .meta (тест без редактора).
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(path.with_extension("png.meta"));
}

/// Локализация UI (Этап 4.8): rebuild_ui резолвит '@key' в Text/Button по
/// словарю assets/ui/loc/<ui_lang>.yaml; неизвестный ключ остаётся ключом.
#[test]
fn ui_loc_resolves_at_keys_on_rebuild() {
    // Словарь на диске (assets-root — абсолютный в тестах, не зависит от cwd).
    let dict_rel = "ui/loc/__test47.yaml";
    let dict_path = crate::world::ui::ui_assets_root().join(dict_rel);
    std::fs::create_dir_all(dict_path.parent().unwrap()).unwrap();
    std::fs::write(
        &dict_path,
        "start: Начать
quit: Выход
",
    )
    .unwrap();
    let gui = r#"
version: 1
elements:
  - name: t
    components:
      - text: { value: "@start" }
  - name: b
    components:
      - button: { text: "@quit" }
  - name: u
    components:
      - text: { value: "@missing" }
"#;
    let (mut world, _obj) = world_with_object();
    world.ui_doc = Some("ui/loc47.gui".into());
    world.ui_lang = "__test47".into();
    world.apply_ui_source_str("ui/loc47.gui", gui).unwrap();
    {
        let ui = world.ui.borrow();
        let rt = ui.as_ref().unwrap();
        assert_eq!(
            rt.get_property("t.text.value").unwrap(),
            graphon_ui::UiValue::Str("Начать".into())
        );
        assert_eq!(
            rt.get_property("b.button.text").unwrap(),
            graphon_ui::UiValue::Str("Выход".into())
        );
        assert_eq!(
            rt.get_property("u.text.value").unwrap(),
            graphon_ui::UiValue::Str("@missing".into()),
            "неизвестный ключ остаётся ключом"
        );
    }
    // Смена языка → пересбор с новым словарём.
    std::fs::write(
        &dict_path,
        "start: Start
quit: Quit
",
    )
    .unwrap();
    world.rebuild_ui();
    let ui = world.ui.borrow();
    let rt = ui.as_ref().unwrap();
    assert_eq!(
        rt.get_property("t.text.value").unwrap(),
        graphon_ui::UiValue::Str("Start".into())
    );
    drop(ui);
    let _ = std::fs::remove_file(&dict_path);
    let _ = std::fs::remove_file(dict_path.with_extension("yaml.meta"));
}

/// Мировой канвас (Этап 4.10): space=World уходит в ОТДЕЛЬНЫЙ рантайм
/// (не в мега-документ), печётся своим bake, события идут в шину с
/// Граф жертвы: переменная «hp» + запись полученного урона («got»)
/// через OnDamageTaken + деспавн через OnDeath → Destroy.
fn victim_graph(hp: f32) -> BehaviorGraph {
    let mut g = BehaviorGraph::new("жертва");
    g.vars = vec![
        BgVar {
            name: "hp".into(),
            value: BgValue::F32(hp),
        },
        BgVar {
            name: "got".into(),
            value: BgValue::F32(0.0),
        },
    ];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnDamageTaken),
        n(2, 160.0, 160.0, BgNodeKind::SetVar { var: "got".into() }),
        n(3, 320.0, 0.0, BgNodeKind::OnDeath),
        n(4, 480.0, 0.0, BgNodeKind::Destroy),
    ];
    g.edges = vec![
        e(1, 0, 2, 0),
        e(1, 2, 2, 1), // величина → значение
        e(3, 0, 4, 0),
    ];
    g
}

/// Урон по переменной «hp»: ранение копит урон, добивание даёт Death,
/// OnDamageTaken пишет «got», OnDeath → Destroy деспавнит в конце тика;
/// повторный урон мёртвой — no-op.
#[test]
fn damage_wounds_kills_and_despawns_via_graph() {
    let (mut world, attacker) = world_with_object();
    world.playing = true;
    let vic = 1001;
    world.instances.push(victim(vic, vec!["target".into()]));
    // Атакующий бьёт каждый кадр по 50 (100 → 50 → 0). Порядок attach
    // важен: публикующий тикает раньше читающего — событие кадра доходит
    // в тот же тик.
    let mut ag = BehaviorGraph::new("атака");
    ag.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(2, 160.0, 0.0, BgNodeKind::Damage { var: "hp".into() }),
        n(3, 320.0, 0.0, BgNodeKind::ConstantScalar { value: 50.0 }),
        n(4, 480.0, 0.0, BgNodeKind::ConstantEntity { value: vic }),
    ];
    ag.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(4, 0, 2, 2)];
    attach_graph(&mut world, attacker, &ag);
    attach_graph(&mut world, vic, &victim_graph(100.0));
    assert_eq!(world.find_by_tag("target", false), vec![1001]);
    assert!(world.has_tag(1001, "target", false));
    assert!(!world.has_tag(1001, "player", false));
    // Семантика префиксов: «ai.enemy» с флагом захватывает «ai.enemy.ranged».
    world
        .instances
        .push(victim(1002, vec!["ai.enemy.ranged".into()]));
    assert_eq!(world.find_by_tag("ai.enemy", false), Vec::<u64>::new());
    assert_eq!(world.find_by_tag("ai.enemy", true), vec![1002]);
    assert!(
        world.has_tag(1002, "ai.enemy", true),
        "иерархический has_tag"
    );
    assert!(
        !world.has_tag(1002, "ai.enemy2", true),
        "граница по точке: ai.enemy2 не матчится"
    );

    // Тик 1: 100 → 50, «got» = 50 (OnDamageTaken сработал).
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(world.bg_var_f32(1001, "hp"), Some(50.0));
    assert_eq!(world.bg_var_f32(1001, "got"), Some(50.0));
    assert!(world.instances.iter().any(|o| o.id == 1001), "жив");

    // Тик 2: 60 → 0 — Death, Destroy в очереди, в конце тика — деспавн.
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(world.bg_var_f32(1001, "hp"), Some(0.0));
    assert!(!world.instances.iter().any(|o| o.id == 1001), "деспавнут");

    // Тик 3: урон по удалённой сущности — тихий no-op, без паники.
    world.play_bg_tick(1.0 / 60.0);
    assert!(!world.instances.iter().any(|o| o.id == 1001));
}

/// Лечение прибавляет к переменной; SetHealth пишет напрямую; запись
/// нуля — смерть (Death) с деспавном.
#[test]
fn heal_and_set_health_drive_variable() {
    let (mut world, attacker) = world_with_object();
    world.playing = true;
    let vic = 1001;
    world.instances.push(victim(vic, Vec::new()));
    attach_graph(
        &mut world,
        attacker,
        &one_shot(BgNodeKind::Heal { var: "hp".into() }, 20.0, vic),
    );
    attach_graph(&mut world, vic, &victim_graph(50.0));
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(world.bg_var_f32(vic, "hp"), Some(70.0), "лечение +20");

    // Следующий удар: пересадить оба графа (атакующий — раньше жертвы,
    // чтобы Death доехал в кадре удара).
    world
        .play_bg
        .retain(|p| p.entity != attacker && p.entity != vic);
    attach_graph(
        &mut world,
        attacker,
        &one_shot(BgNodeKind::SetHealth { var: "hp".into() }, 0.0, vic),
    );
    attach_graph(&mut world, vic, &victim_graph(70.0));
    world.play_bg_tick(1.0 / 60.0);
    assert!(
        !world.instances.iter().any(|o| o.id == vic),
        "SetHealth(0) — смерть и деспавн"
    );
}

/// Цель 0 означает собственную сущность: запись идёт в рантайм, который
/// World на время тика вынул из play_bg, а не в отсутствующую host-запись.
#[test]
fn self_health_nodes_write_own_runtime_in_world() {
    let (mut world, id) = world_with_object();
    world.playing = true;
    let self_graph = |action: BgNodeKind, amount: f32, hp: f32| {
        let mut g = one_shot(action, amount, 0);
        g.vars = vec![BgVar {
            name: "hp".into(),
            value: BgValue::F32(hp),
        }];
        g
    };

    attach_graph(
        &mut world,
        id,
        &self_graph(BgNodeKind::Damage { var: "hp".into() }, 25.0, 50.0),
    );
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(world.bg_var_f32(id, "hp"), Some(25.0));

    world.play_bg.retain(|p| p.entity != id);
    attach_graph(
        &mut world,
        id,
        &self_graph(BgNodeKind::Heal { var: "hp".into() }, 20.0, 25.0),
    );
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(world.bg_var_f32(id, "hp"), Some(45.0));

    world.play_bg.retain(|p| p.entity != id);
    attach_graph(
        &mut world,
        id,
        &self_graph(BgNodeKind::SetHealth { var: "hp".into() }, 0.0, 45.0),
    );
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(world.bg_var_f32(id, "hp"), Some(0.0));
}

/// Нода Damage: урон по цели из data-входа; GetHealth читает переменную.
#[test]
fn damage_node_hurts_target() {
    let (mut world, attacker) = world_with_object();
    world.playing = true;
    let vic = 1001;
    world.instances.push(victim(vic, Vec::new()));
    let mut vg = victim_graph(80.0);
    vg.nodes
        .push(n(6, 640.0, 0.0, BgNodeKind::GetHealth { var: "hp".into() }));
    attach_graph(
        &mut world,
        attacker,
        &one_shot(BgNodeKind::Damage { var: "hp".into() }, 25.0, vic),
    );
    attach_graph(&mut world, vic, &vg);
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(world.bg_var_f32(vic, "hp"), Some(55.0));
    assert_eq!(world.bg_var_f32(vic, "got"), Some(25.0));
}

/// Хитскан (45): Raycast по статическому полу находит тело, Damage по
/// его цели наносит урон, нормаль/точка сходятся с геометрией.
#[test]
fn raycast_node_hits_physics_floor() {
    use graphon_physics::{BodyKind, BodyParams, ColliderKind};
    let floor_trs = glam::Mat4::from_scale(glam::vec3(20.0, 1.0, 20.0));
    let (mut world, id) = world_with_object();
    world.instances.push(crate::world::WorldObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        id: 500,
        name: "пол".into(),
        parent: None,
        tags: vec!["ground".into()],
        layer: 0,
        local: floor_trs,
        physics: Some(BodyParams {
            kind: BodyKind::Static,
            collider: ColliderKind::Box,
            mass: 1.0,
            ..Default::default()
        }),
        ragdoll: false,
        behavior_graph: Vec::new(),
        script_params: BTreeMap::new(),
        enabled: true,
        instance: MeshInstance {
            lod_override: None,
            sg_params: BTreeMap::new(),
            material_params: BTreeMap::new(),
            material_asset: 0,
            mesh: graphon_render::mesh::MeshId::CUBE,
            transform: floor_trs,
            prev_transform: floor_trs,
            material: graphon_render::snapshot::MaterialSnapshot::default(),
            transparent: false,
            cast_shadows: true,
            surface_mats: BTreeMap::new(),
            surface_params: std::collections::BTreeMap::new(),
            morph_weights: Vec::new(),
            reflection_probes: Default::default(),
            reflection_probe_anchor: 0,
        },

        canvas: None,
    });
    world.start_play();
    assert_eq!(world.find_by_tag("ground", false), vec![500]);
    // Боевой слой на переменных: у пола граф с переменной «hp».
    let mut fg = BehaviorGraph::new("пол");
    fg.vars = vec![BgVar {
        name: "hp".into(),
        value: BgValue::F32(50.0),
    }];
    attach_graph(&mut world, 500, &fg);

    // Граф: OnStart → Raycast(вниз из (0,5,0)) → Damage по цели луча.
    let mut g = BehaviorGraph::new("хитскан");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(2, 160.0, 0.0, BgNodeKind::Raycast),
        n(3, 160.0, 200.0, BgNodeKind::Damage { var: "hp".into() }),
        n(4, 0.0, 200.0, BgNodeKind::ConstantScalar { value: 20.0 }),
        n(
            5,
            0.0,
            340.0,
            BgNodeKind::ConstantVec3 {
                value: [0.0, 5.0, 0.0],
            },
        ),
        n(
            6,
            160.0,
            340.0,
            BgNodeKind::ConstantVec3 {
                value: [0.0, -1.0, 0.0],
            },
        ),
    ];
    g.edges = vec![
        e(1, 0, 2, 0), // пуск луча
        e(2, 0, 3, 0), // далее → Damage
        e(4, 0, 3, 1), // сила 20
        e(2, 1, 3, 2), // цель луча → цель урона
        e(5, 0, 2, 1), // откуда
        e(6, 0, 2, 2), // взгляд
    ];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        1.0 / 60.0,
    );
    // Пол: верх y=0.5, луч из y=5 → дистанция 4.5.
    let hit = rt
        .local_ref::<Option<crate::behavior_graph::BgRayHit>>(2)
        .copied()
        .flatten()
        .expect("луч попал в пол");
    let (dist, point, normal) = (hit.dist, hit.point, hit.normal);
    assert!((dist - 4.5).abs() < 1e-3, "дистанция {dist}");
    assert!(
        (point.y - 0.5).abs() < 1e-3,
        "точка на поверхности {point:?}"
    );
    assert!(normal.y > 0.99, "нормаль вверх {normal:?}");
    // Урон 20 по полу (hp 50): пол ранен, не убит.
    assert_eq!(world.bg_var_f32(500, "hp"), Some(30.0));
    assert!(world.instances.iter().any(|o| o.id == 500), "пол жив");
}

/// Луч изнутри собственного тела (П1): World-путь Raycast исключает
/// стрелка, иначе origin в коллайдере даёт hit target=себя, t=0.
#[test]
fn raycast_from_own_body_excludes_shooter() {
    use graphon_physics::{BodyKind, BodyParams, ColliderKind};
    let (mut world, shooter) = world_with_object();
    world.instances.push(physics_floor(500));
    // Стрелок — бокс 2×2×2 с центром (0,5,0): origin луча внутри него.
    if let Some(o) = world.instances.iter_mut().find(|o| o.id == shooter) {
        let trs = glam::Mat4::from_translation(glam::vec3(0.0, 5.0, 0.0))
            * glam::Mat4::from_scale(glam::vec3(2.0, 2.0, 2.0));
        o.local = trs;
        o.instance.transform = trs;
        o.physics = Some(BodyParams {
            kind: BodyKind::Static,
            collider: ColliderKind::Box,
            mass: 1.0,
            ..Default::default()
        });
    }
    world.start_play();

    let mut g = BehaviorGraph::new("луч из себя");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(2, 160.0, 0.0, BgNodeKind::Raycast),
        n(
            5,
            0.0,
            340.0,
            BgNodeKind::ConstantVec3 {
                value: [0.0, 5.0, 0.0],
            },
        ),
        n(
            6,
            160.0,
            340.0,
            BgNodeKind::ConstantVec3 {
                value: [0.0, -1.0, 0.0],
            },
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(5, 0, 2, 1), e(6, 0, 2, 2)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();
    run(
        &mut world,
        shooter,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        1.0 / 60.0,
    );
    let hit = rt
        .local_ref::<Option<crate::behavior_graph::BgRayHit>>(2)
        .copied()
        .flatten()
        .expect("луч дошёл до пола");
    assert_eq!(hit.target, 500, "не попадает в собственное тело");
    assert!(
        (hit.dist - 4.5).abs() < 1e-3,
        "дистанция до пола: {}",
        hit.dist
    );
}

/// CameraRay: «откуда» — поза play_cam, «взгляд» — её же направление.
#[test]
fn camera_ray_follows_play_cam() {
    let (mut world, id) = world_with_object();
    world.playing = true;
    world.play_cam = crate::world::PlayCamera {
        pos: glam::vec3(1.0, 2.0, 3.0),
        yaw: 0.7,
        pitch: -0.2,
        roll: 0.0,
    };
    // SetVarVec3 читает порт 0 CameraRay («откуда»).
    let mut g = BehaviorGraph::new("глаз");
    g.vars = vec![BgVar {
        name: "куда".into(),
        value: BgValue::Vec3([0.0; 3]),
    }];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(2, 160.0, 0.0, BgNodeKind::CameraRay),
        n(
            3,
            340.0,
            0.0,
            BgNodeKind::SetVarVec3 {
                var: "куда".into()
            },
        ),
    ];
    g.edges = vec![e(1, 0, 3, 0), e(2, 0, 3, 1)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        1.0 / 60.0,
    );
    let from = match &rt.vars[0] {
        BgValue::Vec3(v) => *v,
        other => panic!("переменная не vec3: {other:?}"),
    };
    assert!(
        (from[0] - 1.0).abs() < 1e-5 && (from[1] - 2.0).abs() < 1e-5,
        "откуда {from:?}"
    );
    // Взгляд (порт 1): сравнение с camera_dir той же позы.
    let expect = crate::world::camera_dir(0.7, -0.2).to_array();
    let ctx = BgFrame {
        dt: 1.0 / 60.0,
        play_time: 0.0,
        root_plan_uid: 0,
        input: &input,
        events: &[],
        trace: false,
        debug: None,
    };
    match eval_out(&plan, &mut rt, &ctx, &world, id, 2, 1) {
        Some(BgValue::Vec3(d)) => {
            for i in 0..3 {
                assert!(
                    (d[i] - expect[i]).abs() < 1e-4,
                    "взгляд {d:?} vs {expect:?}"
                );
            }
        }
        other => panic!("взгляд камеры не вычислен: {other:?}"),
    }
}

/// OnDeath: активируется событием смерти своей сущности — цель успевает
/// отработать ветку до деспавна (хвост тика).
#[test]
fn on_death_fires_for_dying_entity() {
    let (mut world, _) = world_with_object();
    world.instances.push(victim(3003, vec!["enemy".into()]));
    world.playing = true;
    let mut g = BehaviorGraph::new("предсмерть");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnDeath),
        n(2, 160.0, 0.0, BgNodeKind::Translate),
        n(
            3,
            320.0,
            0.0,
            BgNodeKind::ConstantVec3 {
                value: [0.0, 1.0, 0.0],
            },
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();
    // Смерть от рук 4242: событие видно тику жертвы.
    let events = [BgEvent::new(EV_DEATH, 4242, 3003, [])];
    run(
        &mut world,
        3003,
        &plan,
        &mut rt,
        &input,
        &events,
        1.0 / 60.0,
        1.0 / 60.0,
    );
    assert!(
        (world.bg_self_pos(3003).unwrap().y - 1.0).abs() < 1e-4,
        "OnDeath сработал до деспавна"
    );
    // Чужая смерть не активирует.
    run(
        &mut world,
        3003,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        2.0 / 60.0,
    );
    assert!((world.bg_self_pos(3003).unwrap().y - 1.0).abs() < 1e-4);
}

/// Этап B: OnMachineEvent активируется MachineFinished своей сущности;
/// фильтр по имени записи (пусто — любая запись).
#[test]
fn on_machine_event_fires_by_entry() {
    let (mut world, _) = world_with_object();
    world.instances.push(victim(3003, vec![]));
    world.playing = true;
    let mut g = BehaviorGraph::new("комбо");
    g.nodes = vec![
        n(
            1,
            0.0,
            0.0,
            BgNodeKind::OnMachineEvent {
                entry: "hit".into(),
            },
        ),
        n(2, 160.0, 0.0, BgNodeKind::Translate),
        n(
            3,
            320.0,
            0.0,
            BgNodeKind::ConstantVec3 {
                value: [0.0, 1.0, 0.0],
            },
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();
    // «hit» доиграл: ветка исполняется.
    let events = [BgEvent::new(
        EV_MACHINE_FINISHED,
        3003,
        0,
        [("entry", BgValue::Str("hit".into()))],
    )];
    run(
        &mut world,
        3003,
        &plan,
        &mut rt,
        &input,
        &events,
        1.0 / 60.0,
        1.0 / 60.0,
    );
    assert!(
        (world.bg_self_pos(3003).unwrap().y - 1.0).abs() < 1e-4,
        "OnMachineEvent{{hit}} сработал на «hit»"
    );
    // Другая запись — фильтр молчит.
    let events = [BgEvent::new(
        EV_MACHINE_FINISHED,
        3003,
        0,
        [("entry", BgValue::Str("walk".into()))],
    )];
    run(
        &mut world,
        3003,
        &plan,
        &mut rt,
        &input,
        &events,
        1.0 / 60.0,
        2.0 / 60.0,
    );
    assert!(
        (world.bg_self_pos(3003).unwrap().y - 1.0).abs() < 1e-4,
        "фильтр hit не пускает walk"
    );
    // Чужая сущность — молчит.
    let events = [BgEvent::new(
        EV_MACHINE_FINISHED,
        4242,
        0,
        [("entry", BgValue::Str("hit".into()))],
    )];
    run(
        &mut world,
        3003,
        &plan,
        &mut rt,
        &input,
        &events,
        1.0 / 60.0,
        3.0 / 60.0,
    );
    assert!(
        (world.bg_self_pos(3003).unwrap().y - 1.0).abs() < 1e-4,
        "чужая сущность не активирует"
    );
    // Пустой фильтр — любая запись.
    let mut g2 = BehaviorGraph::new("любая");
    g2.nodes = vec![
        n(
            1,
            0.0,
            0.0,
            BgNodeKind::OnMachineEvent {
                entry: String::new(),
            },
        ),
        n(2, 160.0, 0.0, BgNodeKind::Translate),
        n(
            3,
            320.0,
            0.0,
            BgNodeKind::ConstantVec3 {
                value: [0.0, 1.0, 0.0],
            },
        ),
    ];
    g2.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let plan2 = g2.compile(&bg_registry()).unwrap();
    let mut rt2 = BgRuntime::from_graph(&g2);
    let events = [BgEvent::new(
        EV_MACHINE_FINISHED,
        3003,
        0,
        [("entry", BgValue::Str("walk".into()))],
    )];
    run(
        &mut world,
        3003,
        &plan2,
        &mut rt2,
        &input,
        &events,
        1.0 / 60.0,
        4.0 / 60.0,
    );
    assert!(
        (world.bg_self_pos(3003).unwrap().y - 2.0).abs() < 1e-4,
        "пустой фильтр пускает любую запись"
    );
}

/// Этап E: OnMachineMarker активируется MachineMarker своей сущности;
/// фильтры по записи и маркеру (пусто — любые) — оба должны совпасть.
#[test]
fn on_machine_marker_fires_by_filters() {
    let (mut world, _) = world_with_object();
    world.instances.push(victim(3003, vec![]));
    world.playing = true;
    let plan_of = |entry: &str, marker: &str| {
        let mut g = BehaviorGraph::new("маркеры");
        g.nodes = vec![
            n(
                1,
                0.0,
                0.0,
                BgNodeKind::OnMachineMarker {
                    entry: entry.into(),
                    marker: marker.into(),
                },
            ),
            n(2, 160.0, 0.0, BgNodeKind::Translate),
            n(
                3,
                320.0,
                0.0,
                BgNodeKind::ConstantVec3 {
                    value: [0.0, 1.0, 0.0],
                },
            ),
        ];
        g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
        (
            g.compile(&bg_registry()).unwrap(),
            BgRuntime::from_graph(&g),
        )
    };
    let input = InputState::default();
    let (plan, mut rt) = plan_of("walk", "шаг");
    // Оба фильтра совпали — ветка исполняется.
    let events = [BgEvent::new(
        EV_MACHINE_MARKER,
        3003,
        0,
        [
            ("entry", BgValue::Str("walk".into())),
            ("marker", BgValue::Str("шаг".into())),
        ],
    )];
    run(
        &mut world,
        3003,
        &plan,
        &mut rt,
        &input,
        &events,
        1.0 / 60.0,
        1.0 / 60.0,
    );
    assert!(
        (world.bg_self_pos(3003).unwrap().y - 1.0).abs() < 1e-4,
        "OnMachineMarker{{walk, шаг}} сработал"
    );
    // Другой маркер той же записи — фильтр молчит.
    let events = [BgEvent::new(
        EV_MACHINE_MARKER,
        3003,
        0,
        [
            ("entry", BgValue::Str("walk".into())),
            ("marker", BgValue::Str("удар".into())),
        ],
    )];
    run(
        &mut world,
        3003,
        &plan,
        &mut rt,
        &input,
        &events,
        1.0 / 60.0,
        2.0 / 60.0,
    );
    assert!(
        (world.bg_self_pos(3003).unwrap().y - 1.0).abs() < 1e-4,
        "фильтр маркера не пускает «удар»"
    );
    // Пустые фильтры — любой маркер.
    let (plan2, mut rt2) = plan_of("", "");
    let events = [BgEvent::new(
        EV_MACHINE_MARKER,
        3003,
        0,
        [
            ("entry", BgValue::Str("run".into())),
            ("marker", BgValue::Str("шаг".into())),
        ],
    )];
    run(
        &mut world,
        3003,
        &plan2,
        &mut rt2,
        &input,
        &events,
        1.0 / 60.0,
        3.0 / 60.0,
    );
    assert!(
        (world.bg_self_pos(3003).unwrap().y - 2.0).abs() < 1e-4,
        "пустые фильтры пускают любой маркер"
    );
}

/// Пол с телом (хелпер): start_play заводит физический мир только при
/// непустом наборе тел — без пола спавн/chase остаются без симуляции.
fn physics_floor(id: u64) -> crate::world::WorldObject {
    let trs = glam::Mat4::from_scale(glam::vec3(20.0, 1.0, 20.0));
    crate::world::WorldObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        id,
        name: "пол".into(),
        parent: None,
        tags: Vec::new(),
        layer: 0,
        local: trs,
        physics: Some(graphon_physics::BodyParams {
            kind: graphon_physics::BodyKind::Static,
            collider: graphon_physics::ColliderKind::Box,
            mass: 1.0,
            ..Default::default()
        }),
        ragdoll: false,
        behavior_graph: Vec::new(),
        script_params: BTreeMap::new(),
        enabled: true,
        instance: MeshInstance {
            lod_override: None,
            sg_params: BTreeMap::new(),
            material_params: BTreeMap::new(),
            material_asset: 0,
            mesh: graphon_render::mesh::MeshId::CUBE,
            transform: trs,
            prev_transform: trs,
            material: graphon_render::snapshot::MaterialSnapshot::default(),
            transparent: false,
            cast_shadows: true,
            surface_mats: BTreeMap::new(),
            surface_params: std::collections::BTreeMap::new(),
            morph_weights: Vec::new(),
            reflection_probes: Default::default(),
            reflection_probe_anchor: 0,
        },

        canvas: None,
    }
}

/// Жертва с тегами (хелпер боевых тестов).
fn victim(id: u64, tags: Vec<String>) -> crate::world::WorldObject {
    crate::world::WorldObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        id,
        name: "жертва".into(),
        parent: None,
        tags,
        layer: 0,
        local: glam::Mat4::IDENTITY,
        physics: None,
        ragdoll: false,
        behavior_graph: Vec::new(),
        script_params: BTreeMap::new(),
        enabled: true,
        instance: MeshInstance {
            lod_override: None,
            sg_params: BTreeMap::new(),
            material_params: BTreeMap::new(),
            material_asset: 0,
            mesh: graphon_render::mesh::MeshId::CUBE,
            transform: glam::Mat4::IDENTITY,
            prev_transform: glam::Mat4::IDENTITY,
            material: graphon_render::snapshot::MaterialSnapshot::default(),
            transparent: false,
            cast_shadows: true,
            surface_mats: BTreeMap::new(),
            surface_params: std::collections::BTreeMap::new(),
            morph_weights: Vec::new(),
            reflection_probes: Default::default(),
            reflection_probe_anchor: 0,
        },

        canvas: None,
    }
}

// ── Оружие (этап 46): боезапас, кулдаун, перезарядка, FX ──

/// Round-trip нод оружия: параметры сериализуются, кебаб-имена.
#[test]
fn weapon_nodes_round_trip_and_compile() {
    let mut g = BehaviorGraph::new("винтовка");
    g.nodes = vec![
        n(
            1,
            0.0,
            0.0,
            BgNodeKind::OnKey {
                action: "fire".to_string(),
            },
        ),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::Weapon {
                damage: 34.0,
                rpm: 400.0,
                magazine: 12.0,
                reserve: 48.0,
                reload_time: 1.2,
                spread_deg: 1.0,
                tracer: true,
                fx: Default::default(),
                var: "hp".into(),
            },
        ),
        n(
            3,
            400.0,
            0.0,
            BgNodeKind::OnKey {
                action: "reload".to_string(),
            },
        ),
        n(4, 560.0, 0.0, BgNodeKind::Reload),
    ];
    assert!(g.compile(&bg_registry()).is_ok());
    let text = g.to_geb_string().unwrap();
    for (kind, param) in [
        ("kind: weapon", "magazine: 12.0"),
        ("kind: reload", "tracer: true"),
    ] {
        assert!(text.contains(kind), "{kind}: {text}");
        assert!(text.contains(param), "{param}: {text}");
    }
    assert_eq!(load_geb_str(&text).unwrap(), g);
}

/// Обратная совместимость .geb: граф, записанный до появления блока fx
/// (поля Weapon без fx), читается с дефолтами — прежними литералами
/// exec-ветки (имена «Трейсер»/«Вспышка», толщина 0.012 и т.д.).
#[test]
fn weapon_fx_old_geb_without_fx_block_loads_former_literals() {
    let kind: BgNodeKind = serde_yaml_ng::from_str(
        "kind: weapon\n\
             damage: 34.0\n\
             rpm: 400.0\n\
             magazine: 12.0\n\
             reserve: 48.0\n\
             reload_time: 1.2\n\
             spread_deg: 0.8\n\
             tracer: true\n",
    )
    .unwrap();
    let BgNodeKind::Weapon { fx, .. } = kind else {
        panic!("kind weapon")
    };
    assert_eq!(fx, WeaponFx::default());
    assert_eq!(fx.tracer_name, "Трейсер");
    assert_eq!(fx.flash_name, "Вспышка");
    assert_eq!(fx.tracer_mesh, "procedural:cube");
    assert_eq!(fx.tracer_thickness, 0.012);
    assert_eq!(fx.tracer_lifetime, 0.05);
    assert_eq!(fx.flash_lifetime, 0.03);
    assert_eq!(fx.muzzle_right, 0.12);
    assert_eq!(fx.muzzle_down, 0.08);
}

/// Кастомные поля fx ноды Weapon доезжают до спавна: выстрел спавнит
/// объекты с заданными именами (а не дефолтными «Трейсер»/«Вспышка»).
#[test]
fn weapon_fx_custom_names_reach_spawned_objects() {
    let (mut world, id) = world_with_object();
    world.instances.push(physics_floor(500));
    world.start_play();

    let mut g = BehaviorGraph::new("кастом-fx");
    g.nodes = vec![
        n(
            1,
            0.0,
            0.0,
            BgNodeKind::OnKey {
                action: "fire".to_string(),
            },
        ),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::Weapon {
                damage: 30.0,
                rpm: 60.0,
                magazine: 3.0,
                reserve: 9.0,
                reload_time: 1.0,
                spread_deg: 0.0,
                tracer: true,
                fx: WeaponFx {
                    tracer_name: "тест-трейсер".into(),
                    flash_name: "тест-вспышка".into(),
                    ..Default::default()
                },
                var: "hp".into(),
            },
        ),
        n(
            3,
            0.0,
            200.0,
            BgNodeKind::ConstantVec3 {
                value: [0.0, 5.0, 0.0],
            },
        ),
        n(
            4,
            160.0,
            200.0,
            BgNodeKind::ConstantVec3 {
                value: [0.0, -1.0, 0.0],
            },
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(4, 0, 2, 2)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let mut input = InputState::default();
    input.set_action("fire", true);
    run(&mut world, id, &plan, &mut rt, &input, &[], 1.0 / 60.0, 0.0);
    assert!(
        rt.payload_ref::<bool>(2).copied().unwrap_or(false),
        "выстрел прошёл"
    );
    assert!(
        world.instances.iter().any(|o| o.name == "тест-трейсер"),
        "трейсер заспавнен с кастомным именем"
    );
    assert!(
        world.instances.iter().any(|o| o.name == "тест-вспышка"),
        "вспышка заспавнена с кастомным именем"
    );
}

/// Выстрел по полу: урон наносится, магазин пустеет, HUD-дисплей
/// обновляется у тега «player»; кулдаун rpm глушит второй выстрел
/// в том же кадре времени.
#[test]
fn weapon_shoots_consumes_ammo_and_respects_rpm() {
    use graphon_physics::{BodyKind, BodyParams, ColliderKind};
    let floor_trs = glam::Mat4::from_scale(glam::vec3(20.0, 1.0, 20.0));
    let (mut world, id) = world_with_object();
    world.instances.push(crate::world::WorldObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        id: 500,
        name: "пол".into(),
        parent: None,
        tags: Vec::new(),
        layer: 0,
        local: floor_trs,
        physics: Some(BodyParams {
            kind: BodyKind::Static,
            collider: ColliderKind::Box,
            mass: 1.0,
            ..Default::default()
        }),
        ragdoll: false,
        behavior_graph: Vec::new(),
        script_params: BTreeMap::new(),
        enabled: true,
        instance: MeshInstance {
            lod_override: None,
            sg_params: BTreeMap::new(),
            material_params: BTreeMap::new(),
            material_asset: 0,
            mesh: graphon_render::mesh::MeshId::CUBE,
            transform: floor_trs,
            prev_transform: floor_trs,
            material: graphon_render::snapshot::MaterialSnapshot::default(),
            transparent: false,
            cast_shadows: true,
            surface_mats: BTreeMap::new(),
            surface_params: std::collections::BTreeMap::new(),
            morph_weights: Vec::new(),
            reflection_probes: Default::default(),
            reflection_probe_anchor: 0,
        },

        canvas: None,
    });
    world.start_play();
    let mut fg = BehaviorGraph::new("пол");
    fg.vars = vec![BgVar {
        name: "hp".into(),
        value: BgValue::F32(100.0),
    }];
    attach_graph(&mut world, 500, &fg);

    let mut g = BehaviorGraph::new("пистолет");
    g.nodes = vec![
        n(
            1,
            0.0,
            0.0,
            BgNodeKind::OnKey {
                action: "fire".to_string(),
            },
        ),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::Weapon {
                damage: 30.0,
                rpm: 60.0, // 1 выстрел/сек — кулдаун больше тестовой паузы
                magazine: 3.0,
                reserve: 9.0,
                reload_time: 1.0,
                spread_deg: 0.0,
                tracer: true,
                fx: Default::default(),
                var: "hp".into(),
            },
        ),
        n(
            3,
            0.0,
            200.0,
            BgNodeKind::ConstantVec3 {
                value: [0.0, 5.0, 0.0],
            },
        ),
        n(
            4,
            160.0,
            200.0,
            BgNodeKind::ConstantVec3 {
                value: [0.0, -1.0, 0.0],
            },
        ),
    ];
    g.edges = vec![
        e(1, 0, 2, 0),
        e(3, 0, 2, 1), // откуда
        e(4, 0, 2, 2), // взгляд вниз
    ];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);

    // Выстрел 1 (t=0): попадание в пол, магазин 3→2, урон 30.
    let mut input = InputState::default();
    input.set_action("fire", true);
    run(&mut world, id, &plan, &mut rt, &input, &[], 1.0 / 60.0, 0.0);
    assert!(
        rt.payload_ref::<bool>(2).copied().unwrap_or(false),
        "первый выстрел прошёл"
    );
    assert_eq!(world.bg_var_f32(500, "hp"), Some(70.0));
    assert_eq!(
        (
            rt.local_ref::<WeaponState>(2).unwrap().in_mag,
            rt.local_ref::<WeaponState>(2).unwrap().reserve
        ),
        (2.0, 9.0),
        "магазин 3→2, запас цел"
    );
    assert!(!world.play_fx.is_empty(), "трейсер и вспышка заспавнены");

    // Выстрел 2 сразу (t+1/60): кулдаун rpm=60 (1 c) не вышел — мимо.
    input.set_action("fire", false);
    input.end_frame();
    input.set_action("fire", true);
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        1.0 / 60.0,
    );
    assert!(
        !rt.payload_ref::<bool>(2).copied().unwrap_or(false),
        "кулдаун держит"
    );
    assert_eq!(world.bg_var_f32(500, "hp"), Some(70.0));

    // Через секунду — выстрел проходит (t=1.1).
    input.set_action("fire", false);
    input.end_frame();
    input.set_action("fire", true);
    run(&mut world, id, &plan, &mut rt, &input, &[], 1.0 / 60.0, 1.1);
    assert!(
        rt.payload_ref::<bool>(2).copied().unwrap_or(false),
        "после кулдауна стреляет"
    );
    assert_eq!(world.bg_var_f32(500, "hp"), Some(40.0));
    assert_eq!(
        rt.local_ref::<WeaponState>(2).unwrap().in_mag,
        1.0,
        "магазин 2→1"
    );
}

/// Пустой магазин: выстрел не проходит, перезарядка стартует сама
/// (или по R), лениво завершается следующим exec — боезапас перекидывается.
#[test]
fn weapon_reloads_from_reserve() {
    let (mut world, id) = world_with_object();
    world.start_play();
    let mut g = BehaviorGraph::new("магазин");
    g.nodes = vec![
        n(
            1,
            0.0,
            0.0,
            BgNodeKind::OnKey {
                action: "fire".to_string(),
            },
        ),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::Weapon {
                damage: 1.0,
                rpm: 6000.0,
                magazine: 1.0,
                reserve: 5.0,
                reload_time: 0.5,
                spread_deg: 0.0,
                tracer: false,
                fx: Default::default(),
                var: "hp".into(),
            },
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let mut input = InputState::default();

    // Выстрел 1: единственный патрон уходит.
    input.set_action("fire", true);
    run(&mut world, id, &plan, &mut rt, &input, &[], 1.0 / 60.0, 0.0);
    assert!(rt.payload_ref::<bool>(2).copied().unwrap_or(false));
    assert_eq!(
        (
            rt.local_ref::<WeaponState>(2).unwrap().in_mag,
            rt.local_ref::<WeaponState>(2).unwrap().reserve
        ),
        (0.0, 5.0),
        "единственный патрон ушёл"
    );

    // Выстрел 2: магазин пуст — сама перезарядка (0.5 c), выстрела нет.
    input.set_action("fire", false);
    input.end_frame();
    input.set_action("fire", true);
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        1.0 / 60.0,
    );
    assert!(
        !rt.payload_ref::<bool>(2).copied().unwrap_or(false),
        "перезарядка идёт — не стреляет"
    );
    let reloading = rt.local_ref::<WeaponState>(2).unwrap().reload_until;
    assert!(reloading > 1.0 / 60.0, "таймер перезарядки заведён");

    // Выстрел 3 ПОСЛЕ перезарядки: ленивое завершение докинуло патрон
    // из запаса (5→4), выстрел проходит.
    input.set_action("fire", false);
    input.end_frame();
    input.set_action("fire", true);
    run(&mut world, id, &plan, &mut rt, &input, &[], 1.0 / 60.0, 1.0);
    assert!(
        rt.payload_ref::<bool>(2).copied().unwrap_or(false),
        "после перезарядки стреляет"
    );
    assert_eq!(
        (
            rt.local_ref::<WeaponState>(2).unwrap().in_mag,
            rt.local_ref::<WeaponState>(2).unwrap().reserve
        ),
        (0.0, 4.0),
        "5-1 выстрел-1 в стволе"
    );
}

/// Нода Reload (R): начинается перезарядка неполного магазина; полный
/// или без запаса — нет.
#[test]
fn reload_node_starts_manual_reload() {
    let (mut world, id) = world_with_object();
    world.start_play();
    let mut g = BehaviorGraph::new("перезарядка");
    g.nodes = vec![
        n(
            1,
            0.0,
            0.0,
            BgNodeKind::OnKey {
                action: "reload".to_string(),
            },
        ),
        n(2, 160.0, 0.0, BgNodeKind::Reload),
        n(
            3,
            320.0,
            0.0,
            BgNodeKind::Weapon {
                damage: 1.0,
                rpm: 6000.0,
                magazine: 10.0,
                reserve: 4.0,
                reload_time: 1.0,
                spread_deg: 0.0,
                tracer: false,
                fx: Default::default(),
                var: "hp".into(),
            },
        ),
        n(
            4,
            0.0,
            200.0,
            BgNodeKind::OnKey {
                action: "fire".to_string(),
            },
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(4, 0, 3, 0)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let mut input = InputState::default();

    // Один выстрел: магазин 9/10 — неполный.
    input.set_action("fire", true);
    run(&mut world, id, &plan, &mut rt, &input, &[], 1.0 / 60.0, 0.0);
    assert_eq!(rt.local_ref::<WeaponState>(3).unwrap().in_mag, 9.0);

    // R: перезарядка стартует (неполный магазин + есть запас).
    input.end_frame();
    input.set_action("reload", true);
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        1.0 / 60.0,
    );
    assert!(
        rt.local_ref::<WeaponState>(3).unwrap().reload_until > 1.0 / 60.0,
        "R начал перезарядку"
    );
    // Докидывается минимум из (пустое место, запас): 1 патрон, 4→3.
    rt.local_mut::<WeaponState>(3).unwrap().reload_until = 0.0; // время вышло
    input.set_action("fire", false);
    input.end_frame();
    input.set_action("fire", true);
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        2.0 / 60.0,
    );
    let st = rt.local_ref::<WeaponState>(3).unwrap();
    // Ленивое завершение докинуло 1 (9→10) и exec тут же выстрелил
    // (10→9): наблюдаемое — запас 4→3.
    assert_eq!(st.in_mag, 9.0, "докинуто и тут же выстрелено");
    assert_eq!(st.reserve, 3.0, "из запаса взят 1");
}

/// FX (46): spawn_fx_object вне Play — no-op; в Play — деспавн по
/// истечении lifetime.
#[test]
fn fx_objects_expire_by_lifetime() {
    let (mut world, _) = world_with_object();
    let trs = glam::Mat4::IDENTITY;
    assert!(
        world
            .spawn_fx_object("мимо", "procedural:cube", trs, 0.1)
            .is_none(),
        "вне Play"
    );
    world.start_play();
    let id = world
        .spawn_fx_object("вспышка", "procedural:cube", trs, 0.1)
        .unwrap();
    assert!(world.instances.iter().any(|o| o.id == id));
    let fx = world.instances.iter().find(|o| o.id == id).unwrap();
    assert!(fx.instance.material.emissive_intensity > 0.0, "FX светится");
    assert!(!fx.instance.cast_shadows, "FX без теней");
    // Тики за горизонт lifetime (0.1 c) — объект исчез.
    for _ in 0..20 {
        world.update(1.0 / 60.0);
    }
    assert!(!world.instances.iter().any(|o| o.id == id), "FX истёк");
}

// ── Враги и AI (этап 47): Chase, спавн актёров, смерть игрока ──

/// Round-trip Chase и расширенного SpawnObject; старый файл SpawnObject
/// без новых полей читается дефолтами.
#[test]
fn chase_and_spawn_round_trip() {
    let mut g = BehaviorGraph::new("волна");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::Chase {
                target_tag: "player".into(),
                include_children: false,
                speed: 2.2,
                attack_range: 1.7,
                attack_damage: 10.0,
                attack_rate: 1.0,
                radius: 0.4,
                half_height: 0.5,
                var: "hp".into(),
            },
        ),
        n(
            3,
            160.0,
            220.0,
            BgNodeKind::SpawnObject {
                mesh: "procedural:cube".into(),
                script: Some("behaviors/chase.geb".into()),
                params: [("hp".to_string(), BgValue::F32(30.0))]
                    .into_iter()
                    .collect(),
                collider: true,
            },
        ),
    ];
    assert!(g.compile(&bg_registry()).is_ok());
    let text = g.to_geb_string().unwrap();
    assert!(text.contains("kind: chase"), "кебаб chase: {text}");
    assert!(
        text.contains("target_tag: player"),
        "тег-параметр (поле snake_case)"
    );
    assert_eq!(load_geb_str(&text).unwrap(), g);
    // Старый файл (этап 23b) без script/params/collider — дефолты.
    let legacy = "version: 1\nname: старый\nnodes:\n- id: 1\n  pos: [0.0, 0.0]\n  kind: spawn-object\n  mesh: procedural:cube\n";
    let back = load_geb_str(legacy).expect("старый читается");
    let kind = kind_of(&back.nodes[0]).expect("вид восстанавливается");
    match &kind {
        BgNodeKind::SpawnObject {
            mesh,
            script,
            params,
            collider,
        } => {
            assert_eq!(mesh, "procedural:cube");
            assert!(script.is_none() && params.is_empty() && !collider);
        }
        other => panic!("не SpawnObject: {other:?}"),
    }
}

/// Семантика префиксов: старые .geb без include_children читаются как
/// точный режим и переписываются без нового поля (canonical), включённый
/// флаг пишется и читается обратно.
#[test]
fn include_children_serde_compat() {
    // Этап 45: поля include_children ещё не было — дефолт = точный режим.
    let legacy = "version: 1\nname: старый\nnodes:\n- id: 1\n  pos: [0.0, 0.0]\n  kind: has-tag\n  tag: ai.enemy\n- id: 2\n  pos: [0.0, 200.0]\n  kind: find-by-tag\n  tag: ai.enemy\n- id: 3\n  pos: [0.0, 400.0]\n  kind: chase\n  target_tag: player\n  speed: 2.0\n  attack_range: 1.5\n  attack_damage: 10.0\n  attack_rate: 1.0\n  radius: 0.3\n  half_height: 0.9\n";
    let g = load_geb_str(legacy).expect("старый .geb читается");
    let kind = kind_of(&g.nodes[0]).expect("вид восстанавливается");
    match &kind {
        BgNodeKind::HasTag {
            tag,
            include_children,
        } => {
            assert_eq!(tag, "ai.enemy");
            assert!(!include_children, "старый файл — точный режим");
        }
        other => panic!("не HasTag: {other:?}"),
    }
    let kind = kind_of(&g.nodes[2]).expect("вид восстанавливается");
    match &kind {
        BgNodeKind::Chase {
            include_children, ..
        } => assert!(!include_children),
        other => panic!("не Chase: {other:?}"),
    }
    let text = g.to_geb_string().unwrap();
    assert!(
        !text.contains("include_children"),
        "выключенный флаг не пишется (canonical): {text}"
    );
    // Включённый флаг пишется и читается обратно.
    let mut g2 = g.clone();
    g2.nodes[0] = node_from_kind(
        BgNodeKind::HasTag {
            tag: "ai.enemy".into(),
            include_children: true,
        },
        g2.nodes[0].id,
        g2.nodes[0].pos,
    );
    let text2 = g2.to_geb_string().unwrap();
    assert!(
        text2.contains("include_children: true"),
        "включённый флаг пишется: {text2}"
    );
    assert_eq!(load_geb_str(&text2).unwrap(), g2, "round-trip с флагом");
}

/// Динамические теги: OnStart → AddTag(себе) → RemoveTag(цели) —
/// теги мира меняются в исполнении и сразу видны запросам.
#[test]
fn add_remove_tag_nodes_exec() {
    let (mut world, id) = world_with_object();
    world.instances.push(victim(900, vec!["marked".into()]));
    let mut g = BehaviorGraph::new("теги");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::AddTag {
                tag: "burning".into(),
            },
        ),
        n(
            3,
            320.0,
            0.0,
            BgNodeKind::RemoveTag {
                tag: "marked".into(),
            },
        ),
        n(4, 320.0, 200.0, BgNodeKind::ConstantEntity { value: 900 }),
    ];
    // AddTag без «цели» на входе = себе; RemoveTag получает 900.
    g.edges = vec![e(1, 0, 2, 0), e(2, 0, 3, 0), e(4, 0, 3, 1)];
    let plan = g.compile(&bg_registry()).unwrap();
    let text = g.to_geb_string().unwrap();
    assert!(text.contains("kind: add-tag"), "кебаб: {text}");
    assert!(text.contains("kind: remove-tag"), "кебаб: {text}");
    assert_eq!(load_geb_str(&text).unwrap(), g, "round-trip");
    let mut rt = BgRuntime::from_graph(&g);
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &InputState::default(),
        &[],
        1.0 / 60.0,
        1.0 / 60.0,
    );
    assert!(world.has_tag(id, "burning", false), "AddTag дал тег себе");
    assert!(
        !world.has_tag(900, "marked", false),
        "RemoveTag снял тег цели"
    );
}

/// Кэш find_by_tag: после каждой мутации тегового слоя (дать/снять/
/// деспавн) кэшированный запрос совпадает со свежим сканом.
#[test]
fn dynamic_tags_cache_tracks_mutations() {
    let (mut world, _) = world_with_object();
    world.instances.push(victim(1002, vec!["ai.enemy".into()]));
    world
        .instances
        .push(victim(1003, vec!["ai.enemy.ranged".into()]));
    let assert_consistent = |w: &mut World, t: &str| {
        for inc in [false, true] {
            assert_eq!(
                w.find_by_tag_cached(t, inc),
                w.find_by_tag(t, inc),
                "кэш протух: «{t}» include_children={inc}"
            );
        }
    };
    // Прогрев кэша обоими режимами.
    assert_consistent(&mut world, "ai.enemy");
    assert_consistent(&mut world, "ai");
    // Дать тег: свежий тег сразу виден; дубль — неизменность.
    assert!(world.add_tag(1002, "burning"));
    assert!(!world.add_tag(1002, "burning"), "дубль не добавляет");
    assert_consistent(&mut world, "burning");
    assert_consistent(&mut world, "ai.enemy");
    // Снять тег; повторный снять — false.
    assert!(world.remove_tag(1002, "ai.enemy"));
    assert!(!world.remove_tag(1002, "ai.enemy"), "повторный снять");
    assert_consistent(&mut world, "ai.enemy");
    // Деспавн убирает сущность из запросов — кэш инвалидируется.
    assert!(world.remove_gameplay_object(1003));
    assert_consistent(&mut world, "ai");
    assert_consistent(&mut world, "ai.enemy.ranged");
}

/// Chase: враг идёт к ближайшему «player» и бьёт в радиусе с кулдауном.
#[test]
fn chase_moves_then_attacks_with_cooldown() {
    let (mut world, _) = world_with_object();
    // Физика обязательна: chase идёт через bg_move_character.
    world.instances.push(physics_floor(600));
    world.start_play();
    // Игрок на (0,1.2,3), HP 100 (переменная графа — боевая система).
    world.instances.push(victim(700, vec!["player".into()]));
    if let Some(o) = world.instances.iter_mut().find(|o| o.id == 700) {
        o.instance.transform = glam::Mat4::from_translation(glam::vec3(0.0, 1.2, 3.0));
        o.local = o.instance.transform;
    }
    let mut pg = BehaviorGraph::new("игрок");
    pg.vars = vec![BgVar {
        name: "hp".into(),
        value: BgValue::F32(100.0),
    }];
    attach_graph(&mut world, 700, &pg);
    // Враг в 2 м по X.
    let enemy = 701u64;
    world.instances.push(victim(enemy, vec!["enemy".into()]));
    if let Some(o) = world.instances.iter_mut().find(|o| o.id == enemy) {
        o.instance.transform = glam::Mat4::from_translation(glam::vec3(2.0, 1.2, 3.0));
        o.local = o.instance.transform;
    }

    let mut g = BehaviorGraph::new("зомби");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::Chase {
                target_tag: "player".into(),
                include_children: false,
                speed: 2.0,
                attack_range: 1.7,
                attack_damage: 10.0,
                attack_rate: 1.0,
                radius: 0.4,
                half_height: 0.5,
                var: "hp".into(),
            },
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();

    // Кадр 1: дистанция 2.0 > 1.7 — шаг к игроку (2.0*dt = 0.033).
    run(
        &mut world,
        enemy,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        1.0 / 60.0,
    );
    let pos = world.bg_self_pos(enemy).unwrap();
    assert!(pos.x < 1.99, "враг сблизился: {pos:?}");
    assert_eq!(
        world.bg_var_f32(700, "hp"),
        Some(100.0),
        "дальше радиуса — без удара"
    );

    // Телепорт вплотную: удар 10 HP, повторный в тот же миг — кулдаун.
    world.bg_set_position(enemy, glam::vec3(0.5, 1.2, 3.0));
    run(
        &mut world,
        enemy,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        2.0 / 60.0,
    );
    assert_eq!(world.bg_var_f32(700, "hp"), Some(90.0), "первый удар");
    run(
        &mut world,
        enemy,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        3.0 / 60.0,
    );
    assert_eq!(world.bg_var_f32(700, "hp"), Some(90.0), "кулдаун держит");
    // Секунда спустя — снова бьёт.
    run(
        &mut world,
        enemy,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        1.2,
    );
    assert_eq!(world.bg_var_f32(700, "hp"), Some(80.0), "кулдаун вышел");
}

/// Спавн актёра: скрипт компилируется немедленно (тикается), HP в
/// боевом пуле, капсула-коллайдер ловит хитскан.
#[test]
fn spawn_object_attaches_script_health_collider() {
    use graphon_physics::BodyKind;
    let (mut world, id) = world_with_object();
    world.instances.push(physics_floor(600));
    world.start_play();
    let mut g = BehaviorGraph::new("вызов");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::SpawnObject {
                mesh: "procedural:cube".into(),
                // Абсолютный путь от манифеста крейта: cwd у процесса
                // один, параллельные cwd-тесты уводят относительные пути.
                script: Some(
                    concat!(
                        env!("CARGO_MANIFEST_DIR"),
                        "/../../assets/behaviors/chase.geb"
                    )
                    .into(),
                ),
                params: [("hp".to_string(), BgValue::F32(25.0))]
                    .into_iter()
                    .collect(),
                collider: true,
            },
        ),
        // Спавн над полом: капсула актёра не пересекается с его телом.
        n(
            3,
            0.0,
            200.0,
            BgNodeKind::ConstantVec3 {
                value: [0.0, 1.5, 0.0],
            },
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();
    run(
        &mut world,
        id,
        &plan,
        &mut rt,
        &input,
        &[],
        1.0 / 60.0,
        1.0 / 60.0,
    );

    let spawned = world
        .instances
        .iter()
        .find(|o| o.name == "Скрипт: procedural:cube")
        .map(|o| o.id)
        .expect("актёр заспавнен");
    assert_eq!(
        world.bg_var_f32(spawned, "hp"),
        Some(25.0),
        "HP из params в переменной графа"
    );
    assert!(
        world.has_behavior(spawned),
        "chase-скрипт скомпилирован и тикается"
    );
    // Коллайдер: луч в капсулу попадает, тело кинематическое, форма капсула.
    let pos = world.bg_self_pos(spawned).unwrap();
    assert!((pos.y - 1.5).abs() < 1e-4, "спавн по пину позиции: {pos:?}");
    let hit = world.cast_ray(pos + glam::vec3(3.0, 0.0, 0.0), glam::Vec3::NEG_X, 10.0);
    let (hit_id, _, _) = hit.expect("капсула ловит луч");
    assert_eq!(hit_id, spawned);
    assert_eq!(
        world.body_kind(hit_id),
        Some(BodyKind::Kinematic),
        "тело актёра кинематическое"
    );
    assert!(world.collider_is_capsule(hit_id), "коллайдер — капсула");
}

/// Сущность без графа/переменной «hp» вне боевой системы: урон по ней —
/// тихий no-op (не паника, не события).
#[test]
fn entity_without_hp_var_is_out_of_combat() {
    let (mut world, attacker) = world_with_object();
    world.playing = true;
    let vic = 1001;
    world.instances.push(victim(vic, Vec::new()));
    attach_graph(
        &mut world,
        attacker,
        &one_shot(BgNodeKind::Damage { var: "hp".into() }, 5.0, vic),
    );
    world.play_bg_tick(1.0 / 60.0);
    assert!(
        world.instances.iter().any(|o| o.id == vic),
        "без «hp» сущность бессмертна"
    );
    assert_eq!(world.bg_var_f32(vic, "hp"), None, "переменной нет");
}

// ── Связь графов: пользовательские события и вызов подграфов ──

/// Round-trip нод связи через .geb: кебаб-имена, compile, обратное чтение.
#[test]
fn custom_event_nodes_round_trip_and_compile() {
    let mut g = BehaviorGraph::new("связь");
    g.nodes = vec![
        n(
            1,
            0.0,
            0.0,
            BgNodeKind::OnEvent {
                event: "сигнал".into(),
            },
        ),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::SendEvent {
                event: "сигнал".into(),
            },
        ),
        n(
            3,
            320.0,
            0.0,
            BgNodeKind::RunGraph {
                path: "behaviors/x.geb".into(),
                f32_var: "x".into(),
                bool_var: String::new(),
                vec3_var: String::new(),
                entity_var: String::new(),
            },
        ),
    ];
    assert!(g.compile(&bg_registry()).is_ok());
    let text = g.to_geb_string().unwrap();
    for kind in ["kind: on-event", "kind: send-event", "kind: run-graph"] {
        assert!(text.contains(kind), "{kind} в файле: {text}");
    }
    assert_eq!(load_geb_str(&text).unwrap(), g);
}

/// Отправитель публикует «удар» с числом 7: адресат ловит по имени,
/// broadcast (кому 0) доходит до всех, чужое имя мимо. Порядок attach:
/// публикующий раньше читающего — иначе событие читается следующим тиком
/// (шина кадра стирается в его конце).
#[test]
fn send_event_delivers_payload_by_name_and_target() {
    let (mut world, sender) = world_with_object();
    world.playing = true;
    // Три слушателя: адресная «удар», broadcast «удар» и «иное»
    // (последний доказывает имя-фильтр: «удар» до него НЕ доходит).
    let addressed = 1001;
    let broadcast = 1002;
    let other_name = 1003;
    for id in [addressed, broadcast, other_name] {
        world.instances.push(victim(id, Vec::new()));
    }
    let listener = |event: &str| {
        let mut g = BehaviorGraph::new("слушатель");
        g.vars = vec![BgVar {
            name: "got".into(),
            value: BgValue::F32(0.0),
        }];
        g.nodes = vec![
            n(
                1,
                0.0,
                0.0,
                BgNodeKind::OnEvent {
                    event: event.into(),
                },
            ),
            n(2, 160.0, 160.0, BgNodeKind::SetVar { var: "got".into() }),
        ];
        // got ← число (порт 2 события).
        g.edges = vec![e(1, 0, 2, 0), e(1, 2, 2, 1)];
        g
    };
    // Отправитель: три события в одном тике (Sequence).
    let mut g = BehaviorGraph::new("шлюза");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(2, 160.0, 0.0, BgNodeKind::Sequence),
        n(
            3,
            320.0,
            0.0,
            BgNodeKind::SendEvent {
                event: "удар".into(),
            },
        ),
        n(4, 320.0, 120.0, BgNodeKind::ConstantScalar { value: 7.0 }),
        n(
            5,
            480.0,
            120.0,
            BgNodeKind::ConstantEntity { value: addressed },
        ),
        n(
            6,
            320.0,
            240.0,
            BgNodeKind::SendEvent {
                event: "удар".into(),
            },
        ),
        n(7, 480.0, 240.0, BgNodeKind::ConstantScalar { value: 9.0 }),
        n(
            8,
            320.0,
            360.0,
            BgNodeKind::SendEvent {
                event: "иное".into(),
            },
        ),
        n(9, 480.0, 360.0, BgNodeKind::ConstantScalar { value: 5.0 }),
    ];
    g.edges = vec![
        e(1, 0, 2, 0),
        e(2, 0, 3, 0), // 1: адресный «удар» = 7
        e(4, 0, 3, 1),
        e(5, 0, 3, 5), // кому = addressed
        e(2, 1, 6, 0), // 2: broadcast «удар» = 9
        e(7, 0, 6, 1),
        e(2, 1, 8, 0), // 3: broadcast «иное» = 5 (имя не то)
        e(9, 0, 8, 1),
    ];
    attach_graph(&mut world, sender, &g);
    attach_graph(&mut world, addressed, &listener("удар"));
    attach_graph(&mut world, broadcast, &listener("удар"));
    attach_graph(&mut world, other_name, &listener("иное"));
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(world.bg_var_f32(addressed, "got"), Some(7.0), "адресный");
    assert_eq!(world.bg_var_f32(broadcast, "got"), Some(9.0), "broadcast");
    assert_eq!(
        world.bg_var_f32(other_name, "got"),
        Some(5.0),
        "свой фильтр «иное» поймал только «иное»"
    );
}

/// Слушатель читает vec3-слот события (BreakVec3.x в переменную).
#[test]
fn on_event_exposes_vec3_slot() {
    let (mut world, sender) = world_with_object();
    world.playing = true;
    let vic = 1001;
    world.instances.push(victim(vic, Vec::new()));
    // Слушатель: «сигнал» → got ← вектор.x (порт 4), who ← сущность (порт 5).
    let mut lg = BehaviorGraph::new("слушатель");
    lg.vars = vec![BgVar {
        name: "got".into(),
        value: BgValue::F32(0.0),
    }];
    lg.nodes = vec![
        n(
            1,
            0.0,
            0.0,
            BgNodeKind::OnEvent {
                event: "сигнал".into(),
            },
        ),
        n(2, 160.0, 0.0, BgNodeKind::BreakVec3),
        n(3, 340.0, 0.0, BgNodeKind::SetVar { var: "got".into() }),
    ];
    lg.edges = vec![e(1, 0, 3, 0), e(1, 4, 2, 0), e(2, 0, 3, 1)];
    let mut sg = BehaviorGraph::new("шлёт");
    sg.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::SendEvent {
                event: "сигнал".into(),
            },
        ),
        n(
            3,
            320.0,
            0.0,
            BgNodeKind::ConstantVec3 {
                value: [3.0, 4.0, 5.0],
            },
        ),
    ];
    sg.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 3)];
    attach_graph(&mut world, sender, &sg);
    attach_graph(&mut world, vic, &lg);
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(world.bg_var_f32(vic, "got"), Some(3.0), "vec3.x слота");
}

/// «Вызвать граф» — подграф как функция: 21 в переменную «x», подграб
/// удваивает x в себя, выход «число» ноды читает x после исполнения.
#[test]
fn run_graph_executes_subgraph_and_returns_variable() {
    let (mut world, host) = world_with_object();
    world.playing = true;
    // Подграб double.geb: x ← x*2.
    let mut sub = BehaviorGraph::new("double");
    sub.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    sub.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(2, 160.0, 0.0, BgNodeKind::SetVar { var: "x".into() }),
        n(3, 340.0, 0.0, BgNodeKind::GetVar { var: "x".into() }),
        n(4, 340.0, 120.0, BgNodeKind::ConstantScalar { value: 2.0 }),
        n(5, 160.0, 120.0, BgNodeKind::Multiply),
    ];
    sub.edges = vec![e(1, 0, 2, 0), e(3, 0, 5, 0), e(4, 0, 5, 1), e(5, 0, 2, 1)];
    let path = std::env::temp_dir().join(format!(
        "graphon_bg_double_{}_{}.geb",
        std::process::id(),
        "run_graph"
    ));
    std::fs::write(&path, sub.to_geb_string().unwrap()).unwrap();
    // Хозяин: OnStart → RunGraph(f32_var="x", число=21) → got ← выход «число».
    let mut g = BehaviorGraph::new("хозяин");
    g.vars = vec![BgVar {
        name: "got".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::RunGraph {
                path: path.to_string_lossy().into_owned(),
                f32_var: "x".into(),
                bool_var: String::new(),
                vec3_var: String::new(),
                entity_var: String::new(),
            },
        ),
        n(3, 340.0, 0.0, BgNodeKind::ConstantScalar { value: 21.0 }),
        n(4, 160.0, 160.0, BgNodeKind::SetVar { var: "got".into() }),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(2, 0, 4, 0), e(2, 2, 4, 1)];
    attach_graph(&mut world, host, &g);
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(
        world.bg_var_f32(host, "got"),
        Some(42.0),
        "21*2 из подграфа"
    );
    let _ = std::fs::remove_file(&path);
}

/// «Вызвать граф» с несуществующим путём: выход «не удалось», паники нет.
#[test]
fn run_graph_failure_exit_when_missing() {
    let (mut world, host) = world_with_object();
    world.playing = true;
    let mut g = BehaviorGraph::new("хозяин");
    g.vars = vec![BgVar {
        name: "failed".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnStart),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::RunGraph {
                path: "behaviors/нет_такого_графа.geb".into(),
                f32_var: String::new(),
                bool_var: String::new(),
                vec3_var: String::new(),
                entity_var: String::new(),
            },
        ),
        n(
            3,
            340.0,
            0.0,
            BgNodeKind::SetVar {
                var: "failed".into(),
            },
        ),
        n(4, 500.0, 0.0, BgNodeKind::ConstantScalar { value: 1.0 }),
    ];
    // «не удалось» (порт 1) → SetVar; «далее» (порт 0) никуда.
    g.edges = vec![e(1, 0, 2, 0), e(2, 1, 3, 0), e(4, 0, 3, 1)];
    attach_graph(&mut world, host, &g);
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(
        world.bg_var_f32(host, "failed"),
        Some(1.0),
        "не удалось сработал"
    );
}

// ── Полиш (этап 48): mesh-коллайдер, стойка, декали попаданий ──

/// Mesh-коллайдер (48): start_play строит TriMesh из CPU-меша ноды —
/// луч в наклонную грань попадает точно, add_body для Mesh без данных
/// не паникует.
#[test]
fn mesh_collider_hits_exact_geometry() {
    use graphon_physics::{BodyKind, BodyParams, ColliderKind};
    let (mut world, _) = world_with_object();
    let id = 800u64;
    world.instances.push(crate::world::WorldObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        id,
        name: "меш-уровень".into(),
        parent: None,
        tags: Vec::new(),
        layer: 0,
        local: glam::Mat4::from_scale(glam::vec3(2.0, 2.0, 2.0)),
        physics: Some(BodyParams {
            kind: BodyKind::Static,
            collider: ColliderKind::Mesh,
            mass: 1.0,
            ..Default::default()
        }),
        ragdoll: false,
        behavior_graph: Vec::new(),
        script_params: BTreeMap::new(),
        enabled: true,
        instance: MeshInstance {
            lod_override: None,
            sg_params: BTreeMap::new(),
            material_params: BTreeMap::new(),
            material_asset: 0,
            mesh: graphon_render::mesh::MeshId::CUBE,
            transform: glam::Mat4::from_scale(glam::vec3(2.0, 2.0, 2.0)),
            prev_transform: glam::Mat4::from_scale(glam::vec3(2.0, 2.0, 2.0)),
            material: graphon_render::snapshot::MaterialSnapshot::default(),
            transparent: false,
            cast_shadows: true,
            surface_mats: BTreeMap::new(),
            surface_params: std::collections::BTreeMap::new(),
            morph_weights: Vec::new(),
            reflection_probes: Default::default(),
            reflection_probe_anchor: 0,
        },

        canvas: None,
    });
    world.start_play();
    // Куб scale 2: грань на x=1. Луч параллельно земле (y=0 — внутри
    // куба по Y, грани X ловят).
    let hit = world.cast_ray(glam::vec3(5.0, 0.0, 0.0), glam::Vec3::NEG_X, 20.0);
    let (hit_id, t, normal) = hit.expect("меш ловит луч");
    assert_eq!(hit_id, id);
    assert!((t - 4.0).abs() < 1e-3, "грань x=1 с масштабом 2: t={t}");
    assert!(normal.x > 0.99, "нормаль наружу +X: {normal:?}");
    // Мимо меша — промах (тело одно).
    assert!(
        world
            .cast_ray(glam::vec3(5.0, 5.0, 0.0), glam::Vec3::NEG_X, 20.0)
            .is_none(),
        "выше куба — промах"
    );
}

/// Стойка (48): пины радиуса/полувысоты MoveCharacter доходят до
/// контроллера (присед меняет капсулу на лету).
#[test]
fn move_character_pins_change_capsule() {
    use graphon_physics::{BodyKind, BodyParams, ColliderKind};
    let (mut world, id) = world_with_object();
    // Узкий лаз: пол-блок сверху с зазором 0.9 — стоящая капсула
    // (полувысота 0.5) не пролезает, присевшая (0.25) — да.
    let ceil_trs = glam::Mat4::from_translation(glam::vec3(0.0, 1.4, 0.0))
        * glam::Mat4::from_scale(glam::vec3(4.0, 1.0, 4.0));
    world.instances.push(crate::world::WorldObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        id: 900,
        name: "потолок".into(),
        parent: None,
        tags: Vec::new(),
        layer: 0,
        local: ceil_trs,
        physics: Some(BodyParams {
            kind: BodyKind::Static,
            collider: ColliderKind::Box,
            mass: 1.0,
            ..Default::default()
        }),
        ragdoll: false,
        behavior_graph: Vec::new(),
        script_params: BTreeMap::new(),
        enabled: true,
        instance: MeshInstance {
            lod_override: None,
            sg_params: BTreeMap::new(),
            material_params: BTreeMap::new(),
            material_asset: 0,
            mesh: graphon_render::mesh::MeshId::CUBE,
            transform: ceil_trs,
            prev_transform: ceil_trs,
            material: graphon_render::snapshot::MaterialSnapshot::default(),
            transparent: false,
            cast_shadows: true,
            surface_mats: BTreeMap::new(),
            surface_params: std::collections::BTreeMap::new(),
            morph_weights: Vec::new(),
            reflection_probes: Default::default(),
            reflection_probe_anchor: 0,
        },

        canvas: None,
    });
    world.start_play();
    let mut g = BehaviorGraph::new("присед");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(2, 160.0, 0.0, BgNodeKind::MoveCharacter),
        n(
            3,
            0.0,
            160.0,
            BgNodeKind::ConstantVec3 {
                value: [0.03, 0.0, 0.0],
            },
        ),
        n(4, 160.0, 160.0, BgNodeKind::ConstantScalar { value: 0.2 }),
        n(5, 320.0, 160.0, BgNodeKind::ConstantScalar { value: 0.15 }),
    ];
    // Сдвиг по X под потолок с зазором: полувысота 0.15 → капсула
    // проходит; дефолт 0.5 — остановился бы потолком.
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(4, 0, 2, 2), e(5, 0, 2, 3)];
    let plan = g.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&g);
    let input = InputState::default();
    for i in 1..=30 {
        run(
            &mut world,
            id,
            &plan,
            &mut rt,
            &input,
            &[],
            1.0 / 60.0,
            i as f32 / 60.0,
        );
    }
    let pos = world.bg_self_pos(id).unwrap();
    assert!(
        pos.x > 0.5,
        "присевшая капсула (0.2/0.15) прошла под потолком: x={pos:?}"
    );
}

/// Декали попаданий (48): выстрел по полу оставляет декаль в точке
/// хита, ось Y — по нормали; лимит 64 не даёт копиться бесконечно.
#[test]
fn weapon_leaves_hit_decal() {
    use graphon_physics::{BodyKind, BodyParams, ColliderKind};
    let floor_trs = glam::Mat4::from_scale(glam::vec3(20.0, 1.0, 20.0));
    let (mut world, _id) = world_with_object();
    world.instances.push(physics_floor(600));
    world.instances.push(crate::world::WorldObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        id: 601,
        name: "стена".into(),
        parent: None,
        tags: Vec::new(),
        layer: 0,
        local: floor_trs,
        physics: Some(BodyParams {
            kind: BodyKind::Static,
            collider: ColliderKind::Box,
            mass: 1.0,
            ..Default::default()
        }),
        ragdoll: false,
        behavior_graph: Vec::new(),
        script_params: BTreeMap::new(),
        enabled: true,
        instance: MeshInstance {
            lod_override: None,
            sg_params: BTreeMap::new(),
            material_params: BTreeMap::new(),
            material_asset: 0,
            mesh: graphon_render::mesh::MeshId::CUBE,
            transform: floor_trs,
            prev_transform: floor_trs,
            material: graphon_render::snapshot::MaterialSnapshot::default(),
            transparent: false,
            cast_shadows: true,
            surface_mats: BTreeMap::new(),
            surface_params: std::collections::BTreeMap::new(),
            morph_weights: Vec::new(),
            reflection_probes: Default::default(),
            reflection_probe_anchor: 0,
        },

        canvas: None,
    });
    world.start_play();
    let before = world.decals.len();
    // Прямой вызов API (нода Weapon зовёт его на каждом хите).
    world.spawn_hit_decal(glam::vec3(1.0, 0.5, 0.0), glam::Vec3::Y);
    assert_eq!(world.decals.len(), before + 1);
    let d = world.decals.last().unwrap();
    // Ось Y базиса декали — нормаль попадания (столбец 1; масштаб
    // 0.12 сидит в длине — сравниваем направление).
    let axis = d.snapshot.model.y_axis.truncate().normalize_or_zero();
    assert!(axis.y > 0.99, "декаль смотрит по нормали: {axis:?}");
    // Лимит: расстрелять 300 раз — не больше капа рендера (50a, 256).
    for i in 0..300 {
        world.spawn_hit_decal(glam::vec3(i as f32 * 0.1, 0.5, 0.0), glam::Vec3::Y);
    }
    assert_eq!(
        world.decals.len(),
        graphon_render::snapshot::MAX_DECALS,
        "старые декали вытесняются"
    );
}

/// Анимация огней двумя вариантами: (1) .geb прямо на огне, (2) пустышка
/// спавнит свет нодой SpawnLight и анимирует его по выходу «свет».
/// Оба тикают в Play: огонь ходит по кругу вокруг точки старта.
#[test]
fn light_animation_orbit_and_spawner() {
    // Ассеты резолвятся от CWD (воркспейс у редактора) — тест живёт в
    // каталоге пакета, читаем по манифест-пути. Заодно меты создаются.
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/behaviors");
    let load = |name: &str| -> (u64, BehaviorGraph) {
        let file = base.join(name);
        crate::asset_ids::ensure_uid(&file, crate::asset_ids::MetaKind::BehaviorGraph)
            .expect("meta .geb");
        let text = std::fs::read_to_string(&file).unwrap();
        let g = load_geb_str(&text).unwrap();
        g.compile(&bg_registry()).expect("граф компилируется");
        let uid = crate::asset_ids::read_meta(&file).unwrap().uid;
        (uid, g)
    };

    // Вариант 1: скрипт на самом огне — орбита r=1.6 вокруг стартовой
    // позиции (свет в (0,0,0)).
    let mut world = World::new();
    world.lights.clear();
    let (uid, graph) = load("light_orbit.geb");
    world.behavior_graphs.insert(uid, graph);
    world.lights.push(crate::world::PointLight {
        behavior_graph: vec![uid],
        ..Default::default()
    });
    world.start_play();
    let p0 = world.lights[0].position();
    world.update(1.0 / 60.0);
    let p1 = world.lights[0].position();
    assert!(
        (p1 - p0).length() > 0.5,
        "огонь с .geb сдвинулся: {p0:?} → {p1:?}"
    );
    world.update(0.5);
    let p2 = world.lights[0].position();
    assert!(
        ((p2 - p0).length() - 1.6).abs() < 0.1,
        "орбита радиуса 1.6 вокруг старта: {p2:?}"
    );
    world.stop_play();

    // Вариант 2: пустышка с .geb спавнит свет и анимирует его.
    let mut world = World::new();
    world.lights.clear();
    world.groups.clear();
    let (uid, graph) = load("light_spawner.geb");
    world.behavior_graphs.insert(uid, graph);
    world.groups.push(crate::world::GroupNode {
        behavior_graph: vec![uid],
        ..Default::default()
    });
    world.start_play();
    assert_eq!(world.lights.len(), 0, "до первого тика спавна нет");
    let center = world.groups[0].transform.w_axis.truncate();
    world.update(1.0 / 60.0);
    assert_eq!(world.lights.len(), 1, "SpawnLight заспавнил свет");
    let spawned = world.lights[0].position();
    world.update(0.5);
    let moved = world.lights[0].position();
    assert!(
        (moved - spawned).length() > 0.3,
        "заспавненный огонь анимируется: {spawned:?} → {moved:?}"
    );
    assert!(
        ((moved - center).length() - 2.0).abs() < 0.1,
        "орбита радиуса 2.0 вокруг пустышки: {moved:?}"
    );
}

// ── Отладчик: трассировка исполнения ──

/// Граф отладчика: OnUpdate → Branch(Time < 3) → да: Delay(0.5) → Rotate.
fn trace_graph() -> BehaviorGraph {
    let mut g = BehaviorGraph::new("трассировка");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(2, 160.0, 40.0, BgNodeKind::Branch),
        n(
            3,
            340.0,
            0.0,
            BgNodeKind::Compare {
                op: CompareOp::Less,
            },
        ),
        n(4, 340.0, 160.0, BgNodeKind::ConstantScalar { value: 3.0 }),
        n(5, 340.0, 260.0, BgNodeKind::Time),
        n(6, 520.0, 20.0, BgNodeKind::Delay { seconds: 0.5 }),
        n(7, 700.0, 20.0, BgNodeKind::Rotate),
        n(
            8,
            520.0,
            200.0,
            BgNodeKind::ConstantVec3 {
                value: [0.0, 67.5, 0.0],
            },
        ),
    ];
    g.edges = vec![
        e(1, 0, 2, 0), // OnUpdate → пуск Branch
        e(5, 0, 3, 0), // Time → a
        e(4, 0, 3, 1), // 3.0 → b
        e(3, 0, 2, 1), // Less → условие
        e(2, 0, 6, 0), // да → Delay
        e(6, 0, 7, 0), // продолжение Delay → Rotate
        e(8, 0, 7, 1), // [0, 67.5, 0] → градусы
    ];
    g
}

/// Трассировка пишет fired/пин-значения/журнал под флагом и молчит
/// без него; Delay даёт DelaySchedule сейчас и DelayResume позже.
#[test]
fn trace_records_only_under_flag() {
    let (mut world, id) = world_with_object();
    let plan = trace_graph().compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let input = InputState::default();
    let ctx = |t: f32, trace: bool| BgFrame {
        dt: 1.0 / 60.0,
        play_time: t,
        root_plan_uid: plan.plan_uid,
        input: &input,
        events: &[],
        trace,
        debug: None,
    };

    tick(&mut world, id, &plan, &mut rt, &ctx(0.0, true));
    // Активация OnUpdate, exec Branch и Delay (exec_node пишет и для
    // latent-ноды), Rotate ждёт созревания.
    assert_eq!(rt.trace.tick, 1);
    let kinds: Vec<_> = rt.trace.events.iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        [
            BgTraceEventKind::Activated,
            BgTraceEventKind::Exec,
            BgTraceEventKind::Exec,
            BgTraceEventKind::DelaySchedule(0.5),
        ],
        "журнал первого тика: OnUpdate → Branch → Delay(Schedule)"
    );
    assert_eq!(rt.trace.fired[&2].count, 1, "Branch исполнился раз");
    assert_eq!(rt.trace.fired[&6].count, 1, "Delay исполнился раз");
    assert!(!rt.trace.fired.contains_key(&7), "Rotate ещё не тикал");
    // Значения: выход константы, условие Branch, вход градусов Rotate.
    assert_eq!(rt.trace.pin_values[&(4, false, 0)], BgValue::F32(3.0));
    assert_eq!(rt.trace.pin_values[&(2, true, 1)], BgValue::Bool(true));
    assert_eq!(rt.trace.fired[&2].tick, 1);
    // Rotate ещё не исполнялся — значение входа не записано.
    assert!(!rt.trace.pin_values.contains_key(&(7, true, 1)));

    // Тик без флага (на свежем рантайме — он всё равно исполнил бы граф
    // и спланировал ещё один Delay): трассировка молчит полностью.
    let mut rt2 = BgRuntime::from_graph(&plan.graph);
    tick(&mut world, id, &plan, &mut rt2, &ctx(0.1, false));
    assert!(
        rt2.trace.events.is_empty()
            && rt2.trace.fired.is_empty()
            && rt2.trace.pin_values.is_empty(),
        "без флага трассировка не пишется"
    );
    assert_eq!(
        rt2.pending.len(),
        1,
        "исполнение под выключенным флагом шло"
    );

    // Второй тик основного рантайма (0.6 с): созревший Delay идёт ДО
    // свежей активации OnUpdate — журнал: resume → Rotate, затем новый
    // виток OnUpdate → Branch → Delay.
    tick(&mut world, id, &plan, &mut rt, &ctx(0.6, true));
    assert_eq!(rt.trace.tick, 2);
    assert_eq!(rt.trace.fired[&7].count, 1, "Rotate дотикал по Delay");
    assert_eq!(rt.trace.fired[&7].at, 0.6);
    let kinds: Vec<_> = rt.trace.events.iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        [
            BgTraceEventKind::Activated,
            BgTraceEventKind::Exec,
            BgTraceEventKind::Exec,
            BgTraceEventKind::DelaySchedule(0.5),
            BgTraceEventKind::DelayResume,
            BgTraceEventKind::Exec,
            BgTraceEventKind::Activated,
            BgTraceEventKind::Exec,
            BgTraceEventKind::Exec,
            BgTraceEventKind::DelaySchedule(0.5),
        ],
        "тик 0.6с: resume → Rotate, затем свежий OnUpdate → Branch → Delay"
    );
    assert_eq!(
        rt.trace.pin_values[&(7, true, 1)],
        BgValue::Vec3([0.0, 67.5, 0.0]),
        "значение на входе градусов записалось"
    );
}

/// Короткие строки значений для подписей у пинов оверлея.
#[test]
fn format_bg_value_short() {
    assert_eq!(format_bg_value(&BgValue::F32(std::f32::consts::PI)), "3.14");
    assert_eq!(format_bg_value(&BgValue::Bool(true)), "✓");
    assert_eq!(format_bg_value(&BgValue::Bool(false)), "✗");
    assert_eq!(
        format_bg_value(&BgValue::Vec3([1.0, 2.25, -3.0])),
        "(1.0, 2.2, -3.0)"
    );
    assert_eq!(format_bg_value(&BgValue::Entity(42)), "#42");
}

/// UI-анимации (Этап 4.3) сквозняком: граф на сущности с канвасом —
/// OnStart → «UI: анимация» (fade_in); мировой update двигает часы,
/// ключи интерполируются в свойство элемента.
#[test]
fn ui_anim_plays_from_graph() {
    let gui = r#"
version: 1
elements:
  - name: bar
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 200, 24] }
    components:
      - progress_bar: { value: 0.0 }
animations:
  - name: fill
    duration: 1.0
    tracks:
      - path: bar.progress_bar.value
        keys:
          - { t: 0.0, value: 0.0 }
          - { t: 1.0, value: 1.0 }
"#;
    let (mut world, obj_id) = world_with_object();
    world.instances[0].canvas = Some(crate::scene::SceneCanvas {
        view_model: String::new(),
        item_templates: Vec::new(),
        doc: "ui/anim.gui".into(),
        order: 0,
        bindings: Vec::new(),
    });
    world.apply_ui_source_str("ui/anim.gui", gui).unwrap();
    world.playing = true;

    let mut g = BehaviorGraph::new("старт → анимация");
    g.nodes = vec![
        BgNode {
            id: 1,
            pos: [0.0, 0.0],
            kind: "on-start".into(),
            params: std::collections::BTreeMap::new(),
        },
        BgNode {
            id: 2,
            pos: [160.0, 0.0],
            kind: "ui-play-anim".into(),
            params: std::collections::BTreeMap::from([(
                "anim".to_string(),
                BgParamValue::Str("fill".to_string()),
            )]),
        },
    ];
    g.edges = vec![e(1, 0, 2, 0)];
    attach_graph(&mut world, obj_id, &g);

    let read = |world: &World| -> f32 {
        let ui = world.ui.borrow();
        let rt = ui.as_ref().unwrap();
        match rt.get_property(&format!("#{obj_id}/bar.progress_bar.value")) {
            Ok(graphon_ui::UiValue::F32(v)) => v,
            other => panic!("progress.value: {other:?}"),
        }
    };
    // Первый тик графов запускает анимацию (play_anim при OnStart).
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(read(&world), 0.0, "анимация на старте — первый ключ");
    // Мировые часы (World::update — то же место, что у аниматоров).
    world.update(0.5);
    let mid = read(&world);
    assert!(
        mid > 0.4 && mid < 0.6,
        "после update(0.5) значение по середине трека: {mid}"
    );
    world.update(0.6);
    assert!(
        (read(&world) - 1.0).abs() < 1e-6,
        "после update(0.6) анимация доиграла до финального ключа"
    );
}

/// Клавиатурная навигация (Этап 4.4) сквозняком: Tab ставит фокус на кнопку
/// канваса, Enter рождает Click — граф сущности ловит EV_UI_CLICK шиной и
/// меняет label. Тот же путь, что у мыши (события идентичны).
#[test]
fn keyboard_focus_click_reaches_graph() {
    let gui = r#"
version: 1
elements:
  - name: btn
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 100, 40] }
    components:
      - button: { text: "Пуск" }
  - name: label
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 60, 200, 90] }
    components:
      - text: { value: "до" }
"#;
    let (mut world, obj_id) = world_with_object();
    world.instances[0].canvas = Some(crate::scene::SceneCanvas {
        view_model: String::new(),
        item_templates: Vec::new(),
        doc: "ui/nav.gui".into(),
        order: 0,
        bindings: Vec::new(),
    });
    world.apply_ui_source_str("ui/nav.gui", gui).unwrap();
    world.playing = true;

    let mut g = BehaviorGraph::new("клик с клавиатуры");
    g.nodes = vec![
        BgNode {
            id: 1,
            pos: [0.0, 0.0],
            kind: "on-event".into(),
            params: std::collections::BTreeMap::from([(
                "event".to_string(),
                BgParamValue::Str("ui-click".to_string()),
            )]),
        },
        BgNode {
            id: 2,
            pos: [160.0, 0.0],
            kind: "ui-set-text".into(),
            params: std::collections::BTreeMap::from([(
                "path".to_string(),
                BgParamValue::Str("label.text.value".to_string()),
            )]),
        },
        BgNode {
            id: 3,
            pos: [320.0, 0.0],
            kind: "constant-str".into(),
            params: std::collections::BTreeMap::from([(
                "value".to_string(),
                BgParamValue::Str("с клавиатуры".to_string()),
            )]),
        },
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    attach_graph(&mut world, obj_id, &g);

    // Клавиатурный ввод: Tab → фокус на btn, Enter → Click.
    {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        rt.set_viewport([800.0, 600.0]);
        rt.on_key(graphon_ui::UiNavKey::Tab);
        rt.on_key(graphon_ui::UiNavKey::Enter);
    }
    world.play_bg_tick(1.0 / 60.0);

    let ui = world.ui.borrow();
    let rt = ui.as_ref().unwrap();
    assert_eq!(
        rt.get_property(&format!("#{obj_id}/label.text.value")),
        Ok(graphon_ui::UiValue::Str("с клавиатуры".into())),
        "клик с клавиатуры дошёл до графа через шину"
    );
}

/// Change CheckBox/Slider (волна 4.12) сквозняком: тогл чекбокса и drag
/// слайдера шлют EV_UI_CHANGE в шину — «При событии» на сущности-носителе
/// канваса ловит по имени и меняет label. Click чекбокса по имени
/// «ui-change» не ловится (фильтр точный).
#[test]
fn ui_change_event_reaches_graph() {
    let gui = r#"
version: 1
elements:
  - name: chk
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 120, 30] }
    components:
      - checkbox: { text: "Вкл" }
  - name: vol
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 40, 220, 70] }
    components:
      - slider: { value: 0.0, min: 0.0, max: 10.0 }
  - name: label
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 100, 200, 130] }
    components:
      - text: { value: "до" }
"#;
    let (mut world, obj_id) = world_with_object();
    world.instances[0].canvas = Some(crate::scene::SceneCanvas {
        view_model: String::new(),
        item_templates: Vec::new(),
        doc: "ui/change.gui".into(),
        order: 0,
        bindings: Vec::new(),
    });
    world.apply_ui_source_str("ui/change.gui", gui).unwrap();
    world.playing = true;

    let mut g = BehaviorGraph::new("change UI");
    g.nodes = vec![
        BgNode {
            id: 1,
            pos: [0.0, 0.0],
            kind: "on-event".into(),
            params: std::collections::BTreeMap::from([(
                "event".to_string(),
                BgParamValue::Str("ui-change".to_string()),
            )]),
        },
        BgNode {
            id: 2,
            pos: [160.0, 0.0],
            kind: "ui-set-text".into(),
            params: std::collections::BTreeMap::from([(
                "path".to_string(),
                BgParamValue::Str("label.text.value".to_string()),
            )]),
        },
        BgNode {
            id: 3,
            pos: [320.0, 0.0],
            kind: "constant-str".into(),
            params: std::collections::BTreeMap::from([(
                "value".to_string(),
                BgParamValue::Str("изменено".to_string()),
            )]),
        },
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    attach_graph(&mut world, obj_id, &g);

    // Клик по чекбоксу (Change + Click — граф ловит только Change).
    {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        rt.set_viewport([800.0, 600.0]);
        rt.on_mouse_move(10.0, 10.0);
        rt.on_mouse_button(0, true, 10.0, 10.0);
        rt.on_mouse_button(0, false, 10.0, 10.0);
    }
    world.play_bg_tick(1.0 / 60.0);
    {
        let ui = world.ui.borrow();
        let rt = ui.as_ref().unwrap();
        assert_eq!(
            rt.get_property(&format!("#{obj_id}/label.text.value")),
            Ok(graphon_ui::UiValue::Str("изменено".into())),
            "Change чекбокса дошёл до графа"
        );
    }
    // Сброс label для второй половины (граф не тронут).
    {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        rt.set_property(
            &format!("#{obj_id}/label.text.value"),
            graphon_ui::UiValue::Str("до".into()),
        )
        .unwrap();
    }
    // Drag слайдера (за правый край — зажим в max).
    {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        rt.on_mouse_button(0, true, 110.0, 55.0);
        rt.on_mouse_move(500.0, 55.0);
        rt.on_mouse_button(0, false, 500.0, 55.0);
    }
    world.play_bg_tick(1.0 / 60.0);
    let ui = world.ui.borrow();
    let rt = ui.as_ref().unwrap();
    assert_eq!(
        rt.get_property(&format!("#{obj_id}/label.text.value")),
        Ok(graphon_ui::UiValue::Str("изменено".into())),
        "Change слайдера дошёл до графа"
    );
    // Само значение заехало в рантайм.
    assert_eq!(
        rt.get_property(&format!("#{obj_id}/vol.slider.value")),
        Ok(graphon_ui::UiValue::F32(10.0)),
        "drag зажат в max"
    );
}

/// Новые виджеты (волна 11-18) сквозняком: Change Tabs и RadioButton
/// канваса доходят до графа; пути свойств scroll_view/radio/tabs работают
/// через префикс `#<id>/` мега-документа.
#[test]
fn ui_new_widgets_change_reaches_graph() {
    let gui = r#"
version: 1
elements:
  - name: tabs
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 300, 100] }
    components:
      - tabs: { labels: ["А", "Б", "В"], header_height: 30.0 }
  - name: r1
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 120, 120, 144] }
    components:
      - radio_button: { text: "Раз", group: "g" }
  - name: r2
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 150, 120, 174] }
    components:
      - radio_button: { text: "Два", group: "g", checked: true }
  - name: sv
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [200, 0, 400, 100] }
    components:
      - scroll_view: {}
  - name: filler
    parent: sv
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 50, 400] }
    components:
      - panel: {}
  - name: label
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 200, 200, 230] }
    components:
      - text: { value: "до" }
"#;
    let (mut world, obj_id) = world_with_object();
    world.instances[0].canvas = Some(crate::scene::SceneCanvas {
        view_model: String::new(),
        item_templates: Vec::new(),
        doc: "ui/widgets.gui".into(),
        order: 0,
        bindings: Vec::new(),
    });
    world.apply_ui_source_str("ui/widgets.gui", gui).unwrap();
    world.playing = true;

    let mut g = BehaviorGraph::new("widgets UI");
    g.nodes = vec![
        BgNode {
            id: 1,
            pos: [0.0, 0.0],
            kind: "on-event".into(),
            params: std::collections::BTreeMap::from([(
                "event".to_string(),
                BgParamValue::Str("ui-change".to_string()),
            )]),
        },
        BgNode {
            id: 2,
            pos: [160.0, 0.0],
            kind: "ui-set-text".into(),
            params: std::collections::BTreeMap::from([(
                "path".to_string(),
                BgParamValue::Str("label.text.value".to_string()),
            )]),
        },
        BgNode {
            id: 3,
            pos: [320.0, 0.0],
            kind: "constant-str".into(),
            params: std::collections::BTreeMap::from([(
                "value".to_string(),
                BgParamValue::Str("смена".to_string()),
            )]),
        },
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    attach_graph(&mut world, obj_id, &g);

    // Клик по второй вкладке (ширина 100, середина x=150, y=15 в полосе).
    {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        rt.set_viewport([800.0, 600.0]);
        rt.on_mouse_move(150.0, 15.0);
        rt.on_mouse_button(0, true, 150.0, 15.0);
        rt.on_mouse_button(0, false, 150.0, 15.0);
    }
    world.play_bg_tick(1.0 / 60.0);
    {
        let ui = world.ui.borrow();
        let rt = ui.as_ref().unwrap();
        assert_eq!(
            rt.get_property(&format!("#{obj_id}/label.text.value")),
            Ok(graphon_ui::UiValue::Str("смена".into())),
            "Change Tabs дошёл до графа"
        );
        assert_eq!(
            rt.get_property(&format!("#{obj_id}/tabs.tabs.active")),
            Ok(graphon_ui::UiValue::F32(1.0))
        );
    }
    // Радиогруппа: клик по r1 (y=132) снимает r2.
    {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        rt.set_property(
            &format!("#{obj_id}/label.text.value"),
            graphon_ui::UiValue::Str("до".into()),
        )
        .unwrap();
        rt.on_mouse_move(10.0, 132.0);
        rt.on_mouse_button(0, true, 10.0, 132.0);
        rt.on_mouse_button(0, false, 10.0, 132.0);
    }
    world.play_bg_tick(1.0 / 60.0);
    {
        let ui = world.ui.borrow();
        let rt = ui.as_ref().unwrap();
        assert_eq!(
            rt.get_property(&format!("#{obj_id}/label.text.value")),
            Ok(graphon_ui::UiValue::Str("смена".into())),
            "Change RadioButton дошёл до графа"
        );
        assert_eq!(
            rt.get_property(&format!("#{obj_id}/r1.radio_button.checked")),
            Ok(graphon_ui::UiValue::Bool(true))
        );
        assert_eq!(
            rt.get_property(&format!("#{obj_id}/r2.radio_button.checked")),
            Ok(graphon_ui::UiValue::Bool(false))
        );
    }
    // ScrollView: контент 400, вид 100 → max 300; колесо съедается зоной.
    {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        assert!(rt.on_mouse_wheel(0.0, -1.0, 250.0, 50.0));
        assert_eq!(
            rt.get_property(&format!("#{obj_id}/sv.scroll_view.scroll_y")),
            Ok(graphon_ui::UiValue::F32(40.0)),
            "колесо внутри ScrollView проскроллило"
        );
    }
}

/// Rumble (хвост волны 4.14): нода «Геймпад: вибрация» кладёт запрос в
/// очередь мира (BgHost::pad_rumble), main дренит её в gilrs ff. Здесь —
/// путь граф → очередь (дефолты пинов), зажим 0..1 в хосте, очистка
/// stop_play. Само устройство в тесте недоступно (fire — no-op по пустым
/// id, ошибки тихие).
#[test]
fn pad_rumble_node_queues_request() {
    use graphon_behavior::BgHost;
    let (mut world, obj_id) = world_with_object();
    world.playing = true;
    let mut g = BehaviorGraph::new("rumble");
    g.nodes = vec![
        BgNode {
            id: 1,
            pos: [0.0, 0.0],
            kind: "on-start".into(),
            params: std::collections::BTreeMap::new(),
        },
        BgNode {
            id: 2,
            pos: [160.0, 0.0],
            kind: "pad-rumble".into(),
            params: std::collections::BTreeMap::new(),
        },
    ];
    g.edges = vec![e(1, 0, 2, 0)];
    attach_graph(&mut world, obj_id, &g);

    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(
        world.pad_rumble_requests,
        vec![crate::world::PadRumbleRequest {
            strong: 0.8,
            weak: 0.4,
            seconds: 0.3
        }],
        "OnStart → pad-rumble, неподключённые пины — дефолты спеки"
    );
    // Зажим в хосте: 2.0 → 1.0, отрицательное → 0, длительность ≤ 10 с.
    world.pad_rumble_requests.clear();
    world.pad_rumble(2.0, -1.0, 99.0);
    assert_eq!(
        world.pad_rumble_requests,
        vec![crate::world::PadRumbleRequest {
            strong: 1.0,
            weak: 0.0,
            seconds: 10.0
        }]
    );
    // Stop гасит рантайм и запросы.
    world.stop_play();
    assert!(world.pad_rumble_requests.is_empty());
}

/// Клавиатурная навигация МИРОВОГО канваса (закрытие хвоста 4.15):
/// клик назначает канвас целью (world_ui_nav в app.rs), Tab/Enter идут в
/// ЕГО рантайм (ui_nav_dispatch с world_target) → Click → шина → граф

/// Клавиатурная навигация UI: Tab фокусирует кнопку экранного канваса,
/// Enter кликает → Click → шина → граф меняет label. Диспетчер без
/// рантайма — тихий no-op без паники.
#[test]
fn ui_nav_focus_clicks_screen_canvas() {
    let gui = r#"
version: 1
elements:
  - name: btn
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 200, 60] }
    components:
      - button: { text: "Ок" }
  - name: label
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 100, 300, 160] }
    components:
      - text: { value: "до" }
"#;
    let (mut world, obj_id) = world_with_object();
    world.instances[0].canvas = Some(crate::scene::SceneCanvas {
        view_model: String::new(),
        item_templates: Vec::new(),
        doc: "ui/nav.gui".into(),
        order: 0,
        bindings: Vec::new(),
    });
    world.apply_ui_source_str("ui/nav.gui", gui).unwrap();
    world.playing = true;

    let mut g = BehaviorGraph::new("nav UI");
    g.nodes = vec![
        BgNode {
            id: 1,
            pos: [0.0, 0.0],
            kind: "on-event".into(),
            params: std::collections::BTreeMap::from([(
                "event".to_string(),
                BgParamValue::Str("ui-click".to_string()),
            )]),
        },
        BgNode {
            id: 2,
            pos: [160.0, 0.0],
            kind: "ui-set-text".into(),
            params: std::collections::BTreeMap::from([(
                "path".to_string(),
                BgParamValue::Str("label.text.value".to_string()),
            )]),
        },
        BgNode {
            id: 3,
            pos: [320.0, 0.0],
            kind: "constant-str".into(),
            params: std::collections::BTreeMap::from([(
                "value".to_string(),
                BgParamValue::Str("по клавиатуре".to_string()),
            )]),
        },
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    attach_graph(&mut world, obj_id, &g);

    // Навигация без рантайма (UI не собран) — тихий no-op без паники.
    {
        let mut empty = world_with_object().0;
        assert!(!crate::app::ui_nav_dispatch(
            &mut empty,
            graphon_ui::UiNavKey::Tab
        ));
    }
    // Tab фокусирует кнопку канваса, Enter кликает.
    assert!(crate::app::ui_nav_dispatch(
        &mut world,
        graphon_ui::UiNavKey::Tab
    ));
    assert!(crate::app::ui_nav_dispatch(
        &mut world,
        graphon_ui::UiNavKey::Enter
    ));
    world.play_bg_tick(1.0 / 60.0);
    let ui = world.ui.borrow();
    let rt = ui.as_ref().unwrap();
    assert_eq!(
        rt.get_property(&format!("#{obj_id}/label.text.value")),
        Ok(graphon_ui::UiValue::Str("по клавиатуре".into())),
        "Enter по сфокусированной кнопке дошёл до графа"
    );
}

/// TextInput (волна 11-18, вторая часть) сквозняком: ввод текста в поле
/// канваса → Enter (коммит) → EV_UI_CHANGE доходит до графа; значение
/// доступно из графов по пути `input.text_input.value`.
#[test]
fn ui_text_input_change_reaches_graph() {
    let gui = r#"
version: 1
elements:
  - name: input
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 240, 32] }
    components:
      - text_input: {}
  - name: label
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 60, 240, 92] }
    components:
      - text: { value: "до" }
"#;
    let (mut world, obj_id) = world_with_object();
    world.instances[0].canvas = Some(crate::scene::SceneCanvas {
        view_model: String::new(),
        item_templates: Vec::new(),
        doc: "ui/input.gui".into(),
        order: 0,
        bindings: Vec::new(),
    });
    world.apply_ui_source_str("ui/input.gui", gui).unwrap();
    world.playing = true;

    let mut g = BehaviorGraph::new("input UI");
    g.nodes = vec![
        BgNode {
            id: 1,
            pos: [0.0, 0.0],
            kind: "on-event".into(),
            params: std::collections::BTreeMap::from([(
                "event".to_string(),
                BgParamValue::Str("ui-change".to_string()),
            )]),
        },
        BgNode {
            id: 2,
            pos: [160.0, 0.0],
            kind: "ui-set-text".into(),
            params: std::collections::BTreeMap::from([(
                "path".to_string(),
                BgParamValue::Str("label.text.value".to_string()),
            )]),
        },
        BgNode {
            id: 3,
            pos: [320.0, 0.0],
            kind: "constant-str".into(),
            params: std::collections::BTreeMap::from([(
                "value".to_string(),
                BgParamValue::Str("введено".to_string()),
            )]),
        },
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    attach_graph(&mut world, obj_id, &g);

    // Клик по полю → ввод (путь хоста — Ime Commit) → Enter коммитит.
    {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        rt.set_viewport([800.0, 600.0]);
        rt.on_mouse_move(20.0, 16.0);
        rt.on_mouse_button(0, true, 20.0, 16.0);
        rt.on_mouse_button(0, false, 20.0, 16.0);
        assert!(rt.has_text_edit());
        assert!(rt.on_text_input("Герой"));
        rt.on_key(graphon_ui::UiNavKey::Enter);
        assert!(!rt.has_text_edit());
    }
    world.play_bg_tick(1.0 / 60.0);
    {
        let ui = world.ui.borrow();
        let rt = ui.as_ref().unwrap();
        assert_eq!(
            rt.get_property(&format!("#{obj_id}/label.text.value")),
            Ok(graphon_ui::UiValue::Str("введено".into())),
            "Change TextInput дошёл до графа"
        );
        assert_eq!(
            rt.get_property(&format!("#{obj_id}/input.text_input.value")),
            Ok(graphon_ui::UiValue::Str("Герой".into()))
        );
    }
}

/// События оси UI-анимации (Этап 4.6) сквозняком: анимация канваса со
/// `events: [{t, name}]` стреляет EV_UI_ANIM_EVENT в шину — «При событии»
/// на сущности ловит по имени и меняет label.
#[test]
fn ui_anim_event_reaches_graph() {
    let gui = r#"
version: 1
elements:
  - name: bar
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 100, 40] }
    components:
      - progress_bar: { value: 0.0 }
  - name: label
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 60, 200, 90] }
    components:
      - text: { value: "до" }
animations:
  - name: fill
    duration: 1.0
    events: [{ t: 0.5, name: "half" }]
    tracks:
      - path: bar.progress_bar.value
        keys: [{ t: 0.0, value: 0.0 }, { t: 1.0, value: 1.0 }]
"#;
    let (mut world, obj_id) = world_with_object();
    world.instances[0].canvas = Some(crate::scene::SceneCanvas {
        view_model: String::new(),
        item_templates: Vec::new(),
        doc: "ui/anim_ev.gui".into(),
        order: 0,
        bindings: Vec::new(),
    });
    world.apply_ui_source_str("ui/anim_ev.gui", gui).unwrap();
    world.playing = true;

    let mut g = BehaviorGraph::new("событие оси");
    g.nodes = vec![
        BgNode {
            id: 1,
            pos: [0.0, 0.0],
            kind: "on-event".into(),
            params: std::collections::BTreeMap::from([(
                "event".to_string(),
                BgParamValue::Str("ui-anim-event".to_string()),
            )]),
        },
        BgNode {
            id: 2,
            pos: [160.0, 0.0],
            kind: "ui-set-text".into(),
            params: std::collections::BTreeMap::from([(
                "path".to_string(),
                BgParamValue::Str("label.text.value".to_string()),
            )]),
        },
        BgNode {
            id: 3,
            pos: [320.0, 0.0],
            kind: "constant-str".into(),
            params: std::collections::BTreeMap::from([(
                "value".to_string(),
                BgParamValue::Str("половина".to_string()),
            )]),
        },
        BgNode {
            id: 4,
            pos: [0.0, 160.0],
            kind: "on-start".into(),
            params: std::collections::BTreeMap::new(),
        },
        BgNode {
            id: 5,
            pos: [160.0, 160.0],
            kind: "ui-play-anim".into(),
            params: std::collections::BTreeMap::from([(
                "anim".to_string(),
                BgParamValue::Str("fill".to_string()),
            )]),
        },
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(4, 0, 5, 0)];
    attach_graph(&mut world, obj_id, &g);

    // Тик графов стартует анимацию; update(0.6) пересекает ось на t=0.5.
    world.play_bg_tick(1.0 / 60.0);
    world.update(0.6);
    world.play_bg_tick(1.0 / 60.0);

    let ui = world.ui.borrow();
    let rt = ui.as_ref().unwrap();
    assert_eq!(
        rt.get_property(&format!("#{obj_id}/label.text.value")),
        Ok(graphon_ui::UiValue::Str("половина".into())),
        "EV_UI_ANIM_EVENT дошёл до графа через шину"
    );
}

/// Волна виджетов 11-19 сквозняком: Change ScrollBar доходит до графа;
/// ui-set-visible/ui-set-color пишут (бул/цвет через мост BgValue↔UiValue),
/// ui-get-bool читает CheckBox через «Развилку».
#[test]
fn ui_wave1_widgets_and_nodes_end_to_end() {
    let gui = r#"
version: 1
elements:
  - name: sb
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 10, 160] }
    components:
      - scroll_bar: {}
  - name: chk
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 200, 120, 230] }
    components:
      - checkbox: { text: "Вкл", checked: true }
  - name: panel
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 260, 120, 320] }
    components:
      - panel: { color: [0.1, 0.1, 0.1, 1.0] }
  - name: label
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 340, 200, 370] }
    components:
      - text: { value: "до" }
"#;
    let (mut world, obj_id) = world_with_object();
    world.instances[0].canvas = Some(crate::scene::SceneCanvas {
        view_model: String::new(),
        item_templates: Vec::new(),
        doc: "ui/wave1.gui".into(),
        order: 0,
        bindings: Vec::new(),
    });
    world.apply_ui_source_str("ui/wave1.gui", gui).unwrap();
    world.playing = true;

    // OnStart: chk.visible=false, panel.color=красный (параллельные ветки).
    // OnUpdate: label «флаг:on»/«флаг:off» через ui-get-bool + Развилка
    // (chk.checked тест не трогает — true; видимость на чтение не влияет).
    let mut g = BehaviorGraph::new("wave1 UI");
    g.nodes = vec![
        BgNode {
            id: 1,
            pos: [0.0, 0.0],
            kind: "on-start".into(),
            params: std::collections::BTreeMap::new(),
        },
        BgNode {
            id: 2,
            pos: [160.0, 0.0],
            kind: "ui-set-visible".into(),
            params: std::collections::BTreeMap::from([(
                "path".to_string(),
                BgParamValue::Str("chk.visible".to_string()),
            )]),
        },
        BgNode {
            id: 3,
            pos: [160.0, 120.0],
            kind: "constant-bool".into(),
            params: std::collections::BTreeMap::from([(
                "value".to_string(),
                BgParamValue::Bool(false),
            )]),
        },
        BgNode {
            id: 4,
            pos: [320.0, 0.0],
            kind: "ui-set-color".into(),
            params: std::collections::BTreeMap::from([(
                "path".to_string(),
                BgParamValue::Str("panel.panel.color".to_string()),
            )]),
        },
        BgNode {
            id: 5,
            pos: [320.0, 120.0],
            kind: "constant-vec3".into(),
            params: std::collections::BTreeMap::from([(
                "value".to_string(),
                BgParamValue::Vec3([1.0, 0.0, 0.0]),
            )]),
        },
        BgNode {
            id: 6,
            pos: [0.0, 260.0],
            kind: "on-update".into(),
            params: std::collections::BTreeMap::new(),
        },
        BgNode {
            id: 7,
            pos: [160.0, 260.0],
            kind: "branch".into(),
            params: std::collections::BTreeMap::new(),
        },
        BgNode {
            id: 8,
            pos: [320.0, 260.0],
            kind: "ui-get-bool".into(),
            params: std::collections::BTreeMap::from([(
                "path".to_string(),
                BgParamValue::Str("chk.checkbox.checked".to_string()),
            )]),
        },
        BgNode {
            id: 9,
            pos: [480.0, 260.0],
            kind: "ui-set-text".into(),
            params: std::collections::BTreeMap::from([(
                "path".to_string(),
                BgParamValue::Str("label.text.value".to_string()),
            )]),
        },
        BgNode {
            id: 10,
            pos: [640.0, 260.0],
            kind: "constant-str".into(),
            params: std::collections::BTreeMap::from([(
                "value".to_string(),
                BgParamValue::Str("флаг:on".to_string()),
            )]),
        },
        BgNode {
            id: 11,
            pos: [480.0, 380.0],
            kind: "ui-set-text".into(),
            params: std::collections::BTreeMap::from([(
                "path".to_string(),
                BgParamValue::Str("label.text.value".to_string()),
            )]),
        },
        BgNode {
            id: 12,
            pos: [640.0, 380.0],
            kind: "constant-str".into(),
            params: std::collections::BTreeMap::from([(
                "value".to_string(),
                BgParamValue::Str("флаг:off".to_string()),
            )]),
        },
    ];
    g.edges = vec![
        e(1, 0, 2, 0),
        e(3, 0, 2, 1),
        e(1, 0, 4, 0),
        e(5, 0, 4, 1),
        e(6, 0, 7, 0),
        e(8, 0, 7, 1),
        e(7, 0, 9, 0),
        e(10, 0, 9, 1),
        e(7, 1, 11, 0),
        e(12, 0, 11, 1),
    ];
    attach_graph(&mut world, obj_id, &g);

    // OnStart: цвет и видимость записаны; OnUpdate: checked=true → «флаг:on».
    world.play_bg_tick(1.0 / 60.0);
    {
        let ui = world.ui.borrow();
        let rt = ui.as_ref().unwrap();
        assert_eq!(
            rt.get_property(&format!("#{obj_id}/panel.panel.color")),
            Ok(graphon_ui::UiValue::Color([1.0, 0.0, 0.0, 1.0])),
            "ui-set-color дошёл (RGB из vec3, альфа 1)"
        );
        assert_eq!(
            rt.get_property(&format!("#{obj_id}/chk.visible")),
            Ok(graphon_ui::UiValue::Bool(false)),
            "ui-set-visible записал атрибут элемента"
        );
        assert_eq!(
            rt.get_property(&format!("#{obj_id}/label.text.value")),
            Ok(graphon_ui::UiValue::Str("флаг:on".into())),
            "ui-get-bool → Развилка → ui-set-text"
        );
    }
    // Скроллбар: драг вниз → значение зажато в 1.
    {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        rt.on_mouse_button(0, true, 5.0, 80.0);
        rt.on_mouse_move(5.0, 160.0);
        rt.on_mouse_button(0, false, 5.0, 160.0);
    }
    {
        let ui = world.ui.borrow();
        let rt = ui.as_ref().unwrap();
        assert_eq!(
            rt.get_property(&format!("#{obj_id}/sb.scroll_bar.value")),
            Ok(graphon_ui::UiValue::F32(1.0)),
            "drag ScrollBar зажат в конец"
        );
    }
}

/// Меню LOAD сквозняком: «UI: пункты списка» наполняет Dropdown слотами
/// сейвов («слот — дата», свежайший первым); выбор пункта шлёт в граф
/// EV_UI_CHANGE — «UI: при изменении» даёт значение, «Перечислить сейвы»
/// по индексу маппит выбор обратно в слот (пин «слот» «Загрузить игру» —
/// см. load_game_node_slot_pin_overrides_param в core-тестах).
#[test]
fn load_menu_pipeline_saves_to_dropdown_and_selection_back() {
    // saves/ пишем во временный CWD под общим замком (cwd-тесты параллельны).
    let _lock = crate::content_browser::sg22i_material_files::CWD_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prev = std::env::current_dir().unwrap();
    let tmp = std::env::temp_dir().join(format!("graphon_load_menu_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    std::env::set_current_dir(&tmp).unwrap();
    struct CwdGuard(std::path::PathBuf);
    impl Drop for CwdGuard {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.0);
        }
    }
    let _cwd = CwdGuard(prev);
    // Содержимое не читается — только имя и mtime; «новый» свежее.
    std::fs::create_dir_all("saves").unwrap();
    std::fs::write(World::save_slot_path("старый"), b"version: 1\n").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(30));
    std::fs::write(World::save_slot_path("новый"), b"version: 1\n").unwrap();

    let gui = r#"
version: 1
elements:
  - name: dd
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 300, 26] }
    components:
      - dropdown: { options: ["пусто"], row_height: 26.0 }
  - name: sel_label
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 60, 400, 90] }
    components:
      - text: { value: "до" }
  - name: slot_label
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 100, 400, 130] }
    components:
      - text: { value: "до" }
"#;
    let (mut world, obj_id) = world_with_object();
    world.instances[0].canvas = Some(crate::scene::SceneCanvas {
        view_model: String::new(),
        item_templates: Vec::new(),
        doc: "ui/load_menu.gui".into(),
        order: 0,
        bindings: Vec::new(),
    });
    world.apply_ui_source_str("ui/load_menu.gui", gui).unwrap();
    world.playing = true;

    let mut g = BehaviorGraph::new("меню LOAD");
    g.nodes = vec![
        BgNode {
            id: 1,
            pos: [0.0, 0.0],
            kind: "on-start".into(),
            params: std::collections::BTreeMap::new(),
        },
        BgNode {
            id: 2,
            pos: [160.0, 0.0],
            kind: "ui-set-dropdown-options".into(),
            params: std::collections::BTreeMap::from([(
                "path".to_string(),
                BgParamValue::Str("dd".to_string()),
            )]),
        },
        BgNode {
            id: 3,
            pos: [0.0, 120.0],
            kind: "on-ui-change".into(),
            params: std::collections::BTreeMap::from([(
                "element".to_string(),
                BgParamValue::Str("dd".to_string()),
            )]),
        },
        BgNode {
            id: 4,
            pos: [160.0, 120.0],
            kind: "ui-set-text".into(),
            params: std::collections::BTreeMap::from([(
                "path".to_string(),
                BgParamValue::Str("sel_label.text.value".to_string()),
            )]),
        },
        BgNode {
            id: 5,
            pos: [320.0, 120.0],
            kind: "list-saves".into(),
            params: std::collections::BTreeMap::new(),
        },
        BgNode {
            id: 6,
            pos: [480.0, 120.0],
            kind: "ui-set-text".into(),
            params: std::collections::BTreeMap::from([(
                "path".to_string(),
                BgParamValue::Str("slot_label.text.value".to_string()),
            )]),
        },
    ];
    g.edges = vec![
        e(1, 0, 2, 0),
        e(3, 0, 4, 0),
        e(3, 1, 4, 1),
        e(3, 0, 6, 0),
        e(3, 2, 5, 0),
        e(5, 0, 6, 1),
    ];
    attach_graph(&mut world, obj_id, &g);

    let read = |world: &World, path: &str| -> String {
        let ui = world.ui.borrow();
        let rt = ui.as_ref().unwrap();
        match rt.get_property(&format!("#{obj_id}/{path}")) {
            Ok(graphon_ui::UiValue::Str(v)) => v,
            other => panic!("{path}: {other:?}"),
        }
    };

    // Первый тик: on-start наполнил список.
    world.play_bg_tick(1.0 / 60.0);
    // Выбор первого пункта открытого списка: клик открыть, клик по строке 0.
    {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        rt.set_viewport([800.0, 600.0]);
        rt.on_mouse_move(10.0, 10.0);
        rt.on_mouse_button(0, true, 10.0, 10.0);
        rt.on_mouse_button(0, false, 10.0, 10.0);
        rt.on_mouse_move(10.0, 39.0);
        rt.on_mouse_button(0, true, 10.0, 39.0);
        rt.on_mouse_button(0, false, 10.0, 39.0);
    }
    world.play_bg_tick(1.0 / 60.0);

    let sel = read(&world, "sel_label.text.value");
    assert!(
        sel.starts_with("новый — "),
        "пункт «слот — дата», свежайший первым: {sel:?}"
    );
    assert_eq!(
        read(&world, "slot_label.text.value"),
        "новый".to_string(),
        "индекс выбора → «Перечислить сейвы» → слот"
    );
}

/// Каркас «меню как в Сталкере» (11-20): три ассета из дерева читаются
/// и компилируются — .gui (UiDocument), .geb (полный реестр app),
/// .ges (камера несёт канвас и граф).
#[test]
fn main_menu_skeleton_assets_load_and_compile() {
    let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");

    let gui_src = std::fs::read_to_string(assets.join("ui/main_menu.gui")).unwrap();
    let doc: graphon_ui::UiDocument = serde_yaml_ng::from_str(&gui_src).unwrap();
    for el in [
        "dim",
        "menu",
        "btn_new",
        "btn_load",
        "btn_options",
        "btn_quit",
        "load_panel",
        "save_list",
        "load_back",
        "options_panel",
        "master_vol",
        "music_vol",
        "opt_back",
    ] {
        assert!(
            doc.find(el).is_some(),
            "элемент «{el}» есть в main_menu.gui"
        );
    }

    let geb_src = std::fs::read_to_string(assets.join("behaviors/main_menu.geb")).unwrap();
    let g = BehaviorGraph::from_geb_str(&geb_src).unwrap();
    g.compile(&bg_registry())
        .unwrap_or_else(|e| panic!("main_menu.geb компилируется: {e}"));

    let ges_src = std::fs::read_to_string(assets.join("scenes/main_menu.ges")).unwrap();
    let ges: crate::scene::GesDocument = serde_yaml_ng::from_str(&ges_src).unwrap();
    let cam = ges
        .nodes
        .iter()
        .find(|n| n.camera.is_some())
        .expect("камера меню есть");
    assert!(
        cam.canvas
            .as_ref()
            .is_some_and(|c| c.doc.path == "ui/main_menu.gui"),
        "у камеры канвас main_menu.gui"
    );
    assert!(
        cam.behavior_graph
            .iter()
            .any(|r| r.path == "behaviors/main_menu.geb"),
        "у камеры граф main_menu.geb"
    );
}

/// «UI: при клике» — фильтр по элементу для EV_UI_CLICK (generic
/// «При событии» payload UI-шины не читает). Клик по своей кнопке
/// срабатывает, по чужой — нет; «значение»/«путь» — из payload.
#[test]
fn on_ui_click_filters_element_and_exposes_payload() {
    let gui = r#"
version: 1
elements:
  - name: btn_a
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 120, 30] }
    components:
      - button: { text: "А" }
  - name: btn_b
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 40, 120, 70] }
    components:
      - button: { text: "Б" }
  - name: out
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 100, 300, 130] }
    components:
      - text: { value: "—" }
"#;
    let (mut world, obj_id) = world_with_object();
    world.instances[0].canvas = Some(crate::scene::SceneCanvas {
        view_model: String::new(),
        item_templates: Vec::new(),
        doc: "ui/click_menu.gui".into(),
        order: 0,
        bindings: Vec::new(),
    });
    world.apply_ui_source_str("ui/click_menu.gui", gui).unwrap();
    world.playing = true;

    let mut g = BehaviorGraph::new("клики меню");
    g.nodes = vec![
        BgNode {
            id: 1,
            pos: [0.0, 0.0],
            kind: "on-ui-click".into(),
            params: std::collections::BTreeMap::from([(
                "element".to_string(),
                BgParamValue::Str("btn_a".to_string()),
            )]),
        },
        BgNode {
            id: 2,
            pos: [160.0, 0.0],
            kind: "ui-set-text".into(),
            params: std::collections::BTreeMap::from([(
                "path".to_string(),
                BgParamValue::Str("out.text.value".to_string()),
            )]),
        },
    ];
    g.edges = vec![e(1, 0, 2, 0), e(1, 1, 2, 1)];
    attach_graph(&mut world, obj_id, &g);

    // Клик по btn_b — фильтр не пропускает.
    {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        rt.set_viewport([800.0, 600.0]);
        rt.on_mouse_move(10.0, 55.0);
        rt.on_mouse_button(0, true, 10.0, 55.0);
        rt.on_mouse_button(0, false, 10.0, 55.0);
    }
    world.play_bg_tick(1.0 / 60.0);
    let read = |world: &World| -> String {
        let ui = world.ui.borrow();
        let rt = ui.as_ref().unwrap();
        match rt.get_property(&format!("#{obj_id}/out.text.value")) {
            Ok(graphon_ui::UiValue::Str(v)) => v,
            other => panic!("out: {other:?}"),
        }
    };
    assert_eq!(read(&world), "—", "чужая кнопка не срабатывает");

    // Клик по btn_a — сработал, «значение» из payload (подпись кнопки).
    {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        rt.on_mouse_move(10.0, 15.0);
        rt.on_mouse_button(0, true, 10.0, 15.0);
        rt.on_mouse_button(0, false, 10.0, 15.0);
    }
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(
        read(&world),
        "А",
        "клик по своей кнопке → payload «значение»"
    );
}

/// ui-set-cursor / ui-cursor-captured пишут one-shot запросы мира
/// (CursorManager и захват дёргает main в конце кадра — здесь проверяем
/// только постановку запросов графом).
#[test]
fn ui_cursor_nodes_write_world_requests() {
    let (mut world, obj_id) = world_with_object();
    world.playing = true;

    let mut g = BehaviorGraph::new("курсор");
    g.nodes = vec![
        BgNode {
            id: 1,
            pos: [0.0, 0.0],
            kind: "on-start".into(),
            params: std::collections::BTreeMap::new(),
        },
        BgNode {
            id: 2,
            pos: [160.0, 0.0],
            kind: "ui-set-cursor".into(),
            params: std::collections::BTreeMap::from([
                (
                    "path".to_string(),
                    BgParamValue::Str("ui/cursor.png".to_string()),
                ),
                ("hotspot_x".to_string(), BgParamValue::Int(7)),
                ("hotspot_y".to_string(), BgParamValue::Int(3)),
            ]),
        },
        BgNode {
            id: 3,
            pos: [160.0, 120.0],
            kind: "ui-cursor-captured".into(),
            params: std::collections::BTreeMap::new(),
        },
        BgNode {
            id: 4,
            pos: [320.0, 120.0],
            kind: "constant-bool".into(),
            params: std::collections::BTreeMap::from([(
                "value".to_string(),
                BgParamValue::Bool(false),
            )]),
        },
    ];
    // Параллельные ветки от on-start: set-cursor (exec) и captured (bool=false).
    g.edges = vec![e(1, 0, 2, 0), e(1, 0, 3, 0), e(4, 0, 3, 1)];
    attach_graph(&mut world, obj_id, &g);

    world.play_bg_tick(1.0 / 60.0);
    let spec = world
        .cursor_request
        .take()
        .expect("запрос курсора поставлен");
    assert_eq!(spec.path, "ui/cursor.png");
    assert_eq!(spec.hotspot, (7, 3));
    assert_eq!(
        world.cursor_capture_request.take(),
        Some(false),
        "captured=false из константы"
    );
}

// ─── AI-LOD: tick_interval (P2) ─────────────────────────────────────────

/// Граф счёта тиков: n += 1, dt ← DeltaTime, got ← 1 по событию «шум».
fn interval_graph(interval: f32) -> BehaviorGraph {
    let mut g = BehaviorGraph::new("тик");
    g.tick_interval = interval;
    g.vars = vec![
        BgVar {
            name: "n".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "dt".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "got".into(),
            value: BgValue::F32(0.0),
        },
    ];
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(2, 200.0, 0.0, BgNodeKind::SetVar { var: "n".into() }),
        n(3, 400.0, 0.0, BgNodeKind::Add),
        n(4, 600.0, 0.0, BgNodeKind::GetVar { var: "n".into() }),
        n(5, 600.0, 80.0, BgNodeKind::ConstantScalar { value: 1.0 }),
        n(6, 200.0, 120.0, BgNodeKind::SetVar { var: "dt".into() }),
        n(7, 400.0, 120.0, BgNodeKind::DeltaTime),
        n(
            8,
            0.0,
            240.0,
            BgNodeKind::OnEvent {
                event: "шум".into(),
            },
        ),
        n(9, 200.0, 240.0, BgNodeKind::SetVar { var: "got".into() }),
        n(10, 400.0, 240.0, BgNodeKind::ConstantScalar { value: 1.0 }),
    ];
    g.edges = vec![
        e(1, 0, 2, 0),
        e(3, 0, 2, 1),
        e(4, 0, 3, 0),
        e(5, 0, 3, 1),
        e(1, 0, 6, 0),
        e(7, 0, 6, 1),
        e(8, 0, 9, 0),
        e(10, 0, 9, 1),
    ];
    g
}

fn fixed_interval_graph(interval: f32) -> BehaviorGraph {
    let mut g = interval_graph(interval);
    g.nodes[0] = raw(1, 0.0, 0.0, "on-fixed-update");
    g
}

/// Очередь событий throttled-графа на сущности (0 — не копилось).
fn pending_events_of(world: &World, entity: u64) -> usize {
    world
        .play_bg
        .iter()
        .filter(|p| {
            p.entity == entity && (p.plan.tick_interval > 0.0 || p.plan.graph.lod_interval > 0.0)
        })
        .map(|p| p.pending_events.len())
        .sum()
}

/// 0 — прежнее поведение: OnUpdate каждый render frame.
#[test]
fn graph_tick_interval_zero_ticks_every_frame() {
    let (mut world, id) = world_with_object();
    world.playing = true;
    attach_graph(&mut world, id, &interval_graph(0.0));
    for _ in 0..3 {
        world.play_bg_tick(1.0 / 60.0);
    }
    assert_eq!(world.bg_var_f32(id, "n"), Some(3.0));
}

#[test]
fn adaptive_small_local_batch_stays_inline() {
    let (mut world, first) = world_with_object();
    let mut second_object = world.instances[0].clone();
    let second = first + 1;
    second_object.id = second;
    world.instances.push(second_object);
    assert!(world.set_behavior_worker_threads(2));
    world.behavior_multithreading = true;
    assert!(!world.behavior_force_parallel);
    world.playing = true;
    attach_graph(&mut world, first, &interval_graph(0.0));
    attach_graph(&mut world, second, &interval_graph(0.0));
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(world.bg_var_f32(first, "n"), Some(1.0));
    assert_eq!(world.bg_var_f32(second, "n"), Some(1.0));
    assert_eq!(world.behavior_parallel_jobs, 0);
    assert!(world.behavior_serial_jobs >= 2);
}

#[test]
fn local_behavior_instances_run_on_persistent_worker_batch() {
    let (mut world, first) = world_with_object();
    let mut second_object = world.instances[0].clone();
    let second = first + 1;
    second_object.id = second;
    second_object.name = "подопытный-2".into();
    world.instances.push(second_object);

    assert!(world.set_behavior_worker_threads(2));
    world.behavior_multithreading = true;
    world.behavior_force_parallel = true;
    world.playing = true;
    attach_graph(&mut world, first, &interval_graph(0.0));
    attach_graph(&mut world, second, &interval_graph(0.0));

    world.play_bg_tick(1.0 / 60.0);

    assert_eq!(world.bg_var_f32(first, "n"), Some(1.0));
    assert_eq!(world.bg_var_f32(second, "n"), Some(1.0));
    assert!(
        world.behavior_parallel_jobs >= 2,
        "два LOCAL-инстанса должны попасть в worker batch"
    );
    assert!(
        world.behavior_parallel_batches >= 1,
        "scheduler должен создать хотя бы одну parallel batch"
    );
}

#[test]
fn deferred_write_then_world_read_has_raw_barrier() {
    let (mut world, id) = world_with_object();
    assert!(world.set_behavior_worker_threads(2));
    world.behavior_multithreading = true;
    world.behavior_force_parallel = true;
    world.playing = true;

    let mut writer = BehaviorGraph::new("writer");
    writer.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(2, 200.0, 0.0, BgNodeKind::Translate),
        n(
            3,
            400.0,
            0.0,
            BgNodeKind::ConstantVec3 {
                value: [2.0, 0.0, 0.0],
            },
        ),
    ];
    writer.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];

    let mut reader = BehaviorGraph::new("reader");
    reader.vars = vec![BgVar {
        name: "seen".into(),
        value: BgValue::Vec3([0.0; 3]),
    }];
    reader.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(2, 200.0, 0.0, BgNodeKind::SetVarVec3 { var: "seen".into() }),
        n(3, 400.0, 0.0, BgNodeKind::GetPosition),
    ];
    reader.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];

    attach_graph(&mut world, id, &writer);
    attach_graph(&mut world, id, &reader);
    world.play_bg_tick(1.0 / 60.0);

    let reader = world
        .play_bg
        .iter()
        .find(|entry| entry.plan.graph.name == "reader")
        .expect("reader runtime");
    let slot = reader
        .plan
        .graph
        .combined_var_names()
        .iter()
        .position(|name| name == "seen")
        .expect("seen slot");
    assert_eq!(
        reader.rt.vars[slot],
        BgValue::Vec3([2.0, 0.0, 0.0]),
        "world-read после deferred write обязан видеть запись того же прохода"
    );
    assert!(
        world.behavior_parallel_batches >= 2,
        "RAW dependency должна разделить worker batch барьером"
    );
}

#[test]
fn deferred_dynamic_write_then_read_preserves_submission_order() {
    let (mut world, writer_id) = world_with_object();
    let mut target_object = world.instances[0].clone();
    let target_id = writer_id + 1;
    target_object.id = target_id;
    target_object.name = "deferred-target".into();
    target_object.instance.transform.w_axis = glam::vec4(0.0, 0.0, 0.0, 1.0);
    world.instances.push(target_object);

    assert!(world.set_behavior_worker_threads(2));
    world.behavior_multithreading = true;
    world.behavior_force_parallel = true;
    world.playing = true;

    let mut writer = BehaviorGraph::new("dynamic-writer");
    writer.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(2, 200.0, 0.0, BgNodeKind::SetPosition),
        n(
            3,
            400.0,
            0.0,
            BgNodeKind::ConstantVec3 {
                value: [3.0, 0.0, 0.0],
            },
        ),
        n(
            4,
            400.0,
            100.0,
            BgNodeKind::ConstantEntity { value: target_id },
        ),
    ];
    writer.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(4, 0, 2, 2)];

    let mut reader = BehaviorGraph::new("dynamic-reader");
    reader.vars = vec![BgVar {
        name: "seen".into(),
        value: BgValue::Vec3([0.0; 3]),
    }];
    reader.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(2, 200.0, 0.0, BgNodeKind::SetVarVec3 { var: "seen".into() }),
        n(3, 400.0, 0.0, BgNodeKind::GetPosition),
    ];
    reader.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];

    attach_graph(&mut world, writer_id, &writer);
    attach_graph(&mut world, target_id, &reader);
    world.play_bg_tick(1.0 / 60.0);

    assert_eq!(
        world.bg_self_pos(target_id),
        Some(glam::vec3(3.0, 0.0, 0.0))
    );
    let reader = world
        .play_bg
        .iter()
        .find(|entry| entry.entity == target_id && entry.plan.graph.name == "dynamic-reader")
        .expect("reader runtime");
    let slot = reader
        .plan
        .graph
        .combined_var_names()
        .iter()
        .position(|name| name == "seen")
        .expect("seen slot");
    assert_eq!(
        reader.rt.vars[slot],
        BgValue::Vec3([3.0, 0.0, 0.0]),
        "WORLD_READ после dynamic deferred write должен видеть применённую команду"
    );
    assert!(
        world.behavior_parallel_batches >= 2,
        "write→read dependency должна разорвать batch"
    );
}

#[test]
fn deferred_self_write_matches_serial_transform() {
    fn graph() -> BehaviorGraph {
        let mut g = BehaviorGraph::new("deferred-self-write");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(2, 200.0, 0.0, BgNodeKind::Translate),
            n(
                3,
                400.0,
                0.0,
                BgNodeKind::ConstantVec3 {
                    value: [1.0, 0.0, 0.0],
                },
            ),
        ];
        g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
        g
    }

    let (mut parallel, id) = world_with_object();
    assert!(parallel.set_behavior_worker_threads(2));
    parallel.behavior_multithreading = true;
    parallel.behavior_force_parallel = true;
    parallel.playing = true;
    attach_graph(&mut parallel, id, &graph());

    let (mut serial, serial_id) = world_with_object();
    serial.behavior_multithreading = false;
    serial.playing = true;
    attach_graph(&mut serial, serial_id, &graph());

    parallel.play_bg_tick(1.0 / 60.0);
    serial.play_bg_tick(1.0 / 60.0);

    let parallel_pos = parallel.bg_self_pos(id).unwrap();
    let serial_pos = serial.bg_self_pos(serial_id).unwrap();
    assert_eq!(parallel_pos, serial_pos);
    assert_eq!(parallel_pos, glam::Vec3::X);
    assert!(
        parallel.behavior_parallel_jobs >= 1,
        "Translate должен исполняться через deferred self-write worker path"
    );
}

/// tick_interval режет частоту Frame-графа, dt копится и приходит разом.
#[test]
fn graph_tick_interval_throttles_and_accumulates_dt() {
    let (mut world, id) = world_with_object();
    world.playing = true;
    attach_graph(&mut world, id, &interval_graph(0.1));
    let dt = 1.0 / 60.0;
    for _ in 0..5 {
        world.play_bg_tick(dt);
    }
    assert_eq!(world.bg_var_f32(id, "n"), Some(0.0), "5 кадров < 0.1 c");
    world.play_bg_tick(dt);
    assert_eq!(world.bg_var_f32(id, "n"), Some(1.0), "6-й кадр — тик");
    let tick_dt = world.bg_var_f32(id, "dt").unwrap();
    assert!(
        (tick_dt - dt * 6.0).abs() < 1e-5,
        "dt накоплен за 6 кадров: {tick_dt}"
    );

    for _ in 0..5 {
        world.play_bg_tick(dt);
    }
    assert_eq!(world.bg_var_f32(id, "n"), Some(1.0));
    world.play_bg_tick(dt);
    assert_eq!(world.bg_var_f32(id, "n"), Some(2.0));
}

/// Готовый навигационный ответ будит throttled-граф до истечения интервала:
/// движущаяся цель не должна бесконечно устаревать к следующему LOD-тику.
#[test]
fn graph_tick_interval_wakes_for_ready_nav_path() {
    let (mut world, id) = world_with_object();
    world.playing = true;
    attach_graph(&mut world, id, &interval_graph(0.1));
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(world.bg_var_f32(id, "n"), Some(0.0));
    let uid = world.play_bg[0].plan.plan_uid;
    let expires_at = 0.1;
    world.nav_ready.insert(
        (id, uid, 2),
        crate::world::NavReady {
            to: glam::Vec3::ZERO,
            path: None,
            expires_at,
            woke: false,
        },
    );
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(
        world.bg_var_f32(id, "n"),
        Some(1.0),
        "ответ получен в первом кадре после расчёта, не через 0.1 с"
    );
    for _ in 0..10 {
        world.play_bg_tick(1.0 / 60.0);
    }
    assert!(
        world.nav_ready.is_empty(),
        "непрочитанный ответ не будит граф вечно"
    );
}

/// LOD-граф с tick_interval=2 c: готовый путь с TTL `NAV_READY_TTL`
/// доживает до тика и будит граф. Прежний TTL 0.1 с протухал раньше
/// LOD-тика (интервал может доходить до BG_MAX_TICK_INTERVAL = 10 c).
#[test]
fn graph_tick_interval_2s_ready_nav_path_survives_until_tick() {
    use graphon_behavior::BgHost;

    let floor = vec![
        [
            glam::vec3(0.0, 0.0, 0.0),
            glam::vec3(0.0, 0.0, 12.0),
            glam::vec3(12.0, 0.0, 12.0),
        ],
        [
            glam::vec3(0.0, 0.0, 0.0),
            glam::vec3(12.0, 0.0, 12.0),
            glam::vec3(12.0, 0.0, 0.0),
        ],
    ];
    let nav = crate::nav::bake(&floor, &crate::nav::NavBakeConfig::default()).unwrap();
    let (mut world, id) = world_with_object();
    world.navmesh = Some(std::sync::Arc::new(nav));
    world.playing = true;
    attach_graph(&mut world, id, &interval_graph(2.0));
    let uid = world.play_bg[0].plan.plan_uid;
    assert!(matches!(
        world.nav_path_request(
            id,
            uid,
            2,
            glam::vec3(1.0, 0.0, 1.0),
            glam::vec3(9.0, 0.0, 9.0)
        ),
        crate::behavior_graph::BgNavPathResult::Pending
    ));
    // Async A* не блокирует main thread: worker может закончить не в тот
    // же вызов tick. Нулевой dt не двигает игровое время. Ждём только
    // wall-clock scheduling worker'а, а не LOD-интервал игрового времени.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    while world.bg_var_f32(id, "n") != Some(1.0) && std::time::Instant::now() < deadline {
        world.play_bg_tick(0.0);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(
        world.bg_var_f32(id, "n"),
        Some(1.0),
        "готовый async-путь будит LOD-граф сразу после completion, без ожидания 2 c"
    );
    let ready = world
        .nav_ready
        .get(&(id, uid, 2))
        .expect("ответ ждёт потребления");
    assert!(
        ready.expires_at >= graphon_behavior::BG_MAX_TICK_INTERVAL,
        "оставшийся TTL перекрывает максимальный LOD-интервал"
    );
    // 1.5 c кадров: прежний TTL 0.1 c давно истёк бы. Ответ будит граф
    // ровно один раз, а не каждый кадр.
    for _ in 0..90 {
        world.play_bg_tick(1.0 / 60.0);
    }
    assert_eq!(
        world.bg_var_f32(id, "n"),
        Some(1.0),
        "непотреблённый ответ не форсирует покадровый тик"
    );
    assert!(
        world.nav_ready.contains_key(&(id, uid, 2)),
        "ответ доживает до LOD-тика, а не протухает за 0.1 c"
    );
    // Ещё 0.55 c — штатный LOD-тик через 2 c, ответ всё ещё ждёт ноду.
    for _ in 0..33 {
        world.play_bg_tick(1.0 / 60.0);
    }
    assert_eq!(world.bg_var_f32(id, "n"), Some(2.0), "LOD-тик через 2 c");
    assert!(world.nav_ready.contains_key(&(id, uid, 2)));
}

/// Дистанционный LOD разрежает только дальнюю сущность, копит dt и
/// возвращает граф на покадровый тик при приближении камеры.
#[test]
fn graph_distance_lod_switches_near_and_far() {
    let (mut world, id) = world_with_object();
    world.playing = true;
    let mut g = interval_graph(0.0);
    g.lod_distance = 10.0;
    g.lod_interval = 1.0;
    attach_graph(&mut world, id, &g);
    world.play_cam.pos = glam::Vec3::ZERO;
    world.play_bg_tick(0.1);
    assert_eq!(world.bg_var_f32(id, "n"), Some(1.0), "near — каждый кадр");

    world.play_cam.pos = glam::vec3(100.0, 0.0, 0.0);
    for _ in 0..5 {
        world.play_bg_tick(0.1);
    }
    assert_eq!(world.bg_var_f32(id, "n"), Some(1.0), "far — ещё нет 1 с");
    for _ in 0..5 {
        world.play_bg_tick(0.1);
    }
    assert_eq!(world.bg_var_f32(id, "n"), Some(2.0), "far — тик раз в 1 с");
    let far_dt = world.bg_var_f32(id, "dt").unwrap();
    assert!((far_dt - 1.0).abs() < 1e-5, "накопленный far dt: {far_dt}");

    world.play_cam.pos = glam::Vec3::ZERO;
    world.play_bg_tick(0.1);
    assert_eq!(
        world.bg_var_f32(id, "n"),
        Some(3.0),
        "near снова каждый кадр"
    );
    let near_dt = world.bg_var_f32(id, "dt").unwrap();
    assert!(
        (near_dt - 0.1).abs() < 1e-5,
        "near dt без far-остатка: {near_dt}"
    );
}

/// Событие, пришедшее в пропущенный кадр, не теряется — ждёт тика.
#[test]
fn graph_tick_interval_defers_events_to_tick() {
    let (mut world, id) = world_with_object();
    world.playing = true;
    attach_graph(&mut world, id, &interval_graph(0.1));
    world.play_events.push(crate::world::GameEvent::Custom {
        name: "шум".into(),
        sender: 0,
        target: id,
        f32: 0.0,
        flag: false,
        vec3: [0.0; 3],
        entity: 0,
    });
    for _ in 0..5 {
        world.play_bg_tick(1.0 / 60.0);
    }
    assert_eq!(world.bg_var_f32(id, "got"), Some(0.0), "событие ждёт тика");
    assert_eq!(
        pending_events_of(&world, id),
        1,
        "ровно одно событие в очереди, без дублей"
    );
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(
        world.bg_var_f32(id, "got"),
        Some(1.0),
        "событие доставлено на тике"
    );
    assert_eq!(pending_events_of(&world, id), 0, "очередь отдана и очищена");
}

/// Fixed-расписание интервал игнорирует: физика тикает каждый fixed-шаг.
#[test]
fn graph_tick_interval_ignored_for_fixed() {
    let (mut world, id) = world_with_object();
    world.instances.push(physics_floor(600));
    world.start_play();
    attach_graph(&mut world, id, &fixed_interval_graph(0.1));
    for _ in 0..6 {
        world.update(1.0 / 60.0);
    }
    let n = world.bg_var_f32(id, "n").unwrap();
    assert!(
        n >= 5.0,
        "fixed-граф тикается каждый шаг, интервал не режет: n={n}"
    );
}

/// Публикатор события (OnUpdate → SendEvent, broadcast).
fn event_publisher_graph(event: &str) -> BehaviorGraph {
    let mut g = BehaviorGraph::new("шум");
    g.nodes = vec![
        n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
        n(
            2,
            160.0,
            0.0,
            BgNodeKind::SendEvent {
                event: event.into(),
            },
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0)];
    g
}

/// Пропустивший кадр граф получает события, опубликованные ПОЗЖЕ его слота
/// в том же кадре (иначе событийный ИИ терял бы урон/шум).
#[test]
fn tick_interval_gets_events_from_later_graph() {
    let (mut world, id) = world_with_object();
    world.playing = true;
    // G (интервал) раньше публикатора в play_bg — его слот до события.
    attach_graph(&mut world, id, &interval_graph(0.1));
    attach_graph(&mut world, id, &event_publisher_graph("шум"));
    for _ in 0..5 {
        world.play_bg_tick(1.0 / 60.0);
    }
    assert_eq!(
        world.bg_var_f32(id, "got"),
        Some(0.0),
        "до тика приёмника событие ждёт"
    );
    assert_eq!(
        pending_events_of(&world, id),
        5,
        "по событию за каждый пропущенный кадр, без дублей"
    );
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(
        world.bg_var_f32(id, "got"),
        Some(1.0),
        "событие позднего графа дошло на тике"
    );
    assert_eq!(pending_events_of(&world, id), 0);
}

/// Камерный Frame-граф троттлится тем же механизмом и получает события
/// не-камерной фазы (camera pass / skip-индекс).
#[test]
fn camera_tick_interval_throttles_and_gets_events() {
    let (mut world, obj) = world_with_object();
    let cam = 9100u64;
    world.cameras.push(crate::world::CameraNode {
        tags: Vec::new(),
        id: cam,
        name: "тик-камера".into(),
        parent: None,
        local: glam::Mat4::IDENTITY,
        transform: glam::Mat4::IDENTITY,
        fov: 60.0,
        near: 0.1,
        far: 100.0,
        fly: true,
        speed: 6.0,
        sensitivity: 2.2,
        projection: crate::scene::CamProjection::Perspective,
        post_stack: Vec::new(),
        ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
        active: true,
        behavior_graph: Vec::new(),
        script_params: std::collections::BTreeMap::new(),
        canvas: None,
    });
    world.playing = true;
    attach_graph(&mut world, obj, &event_publisher_graph("шум"));
    attach_graph(&mut world, cam, &interval_graph(0.1));
    for _ in 0..5 {
        world.play_bg_tick(1.0 / 60.0);
    }
    assert_eq!(world.bg_var_f32(cam, "n"), Some(0.0), "5 кадров < 0.1 c");
    assert_eq!(world.bg_var_f32(cam, "got"), Some(0.0));
    assert_eq!(
        pending_events_of(&world, cam),
        5,
        "камера копит по событию за пропущенный кадр"
    );
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(world.bg_var_f32(cam, "n"), Some(1.0), "камера тикнула");
    assert_eq!(
        world.bg_var_f32(cam, "got"),
        Some(1.0),
        "события не-камерной фазы дошли"
    );
    assert_eq!(pending_events_of(&world, cam), 0);
}

/// Сохранение .geb сбрасывает кеш плана: новый tick_interval применяется
/// без перезапуска приложения/сцены.
#[test]
fn graph_store_invalidates_plan_cache_and_applies_interval() {
    let mut world = World::new();
    let dir = std::env::temp_dir().join(format!("graphon_tick_plan_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let rel = dir.join("tick.geb").to_string_lossy().to_string();
    let text =
        |interval: f32| format!("version: 2\nname: tick\ntick_interval: {interval}\nnodes: []\n");
    std::fs::write(&rel, text(0.2)).unwrap();
    let uid = world.store_behavior_graph(&rel, &text(0.2)).unwrap();
    assert_eq!(
        world.bg_plan(uid).expect("план").tick_interval,
        0.2,
        "первая компиляция"
    );
    std::fs::write(&rel, text(0.5)).unwrap();
    world.store_behavior_graph(&rel, &text(0.5)).unwrap();
    assert_eq!(
        world.bg_plan(uid).expect("перекомпиляция").tick_interval,
        0.5,
        "кеш не отдаёт старый интервал после сохранения"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Отряды: групповой blackboard общий для сущностей тега, слоты вокруг
/// цели не пересекаются, удалённый агент освобождает слот сразу.
#[test]
fn squad_blackboard_and_slots_in_world() {
    let (mut world, a) = world_with_object();
    let target = 1001u64;
    world.instances.push(victim(target, vec!["enemy".into()]));
    world.set_group_var("enemy", "target", BgValue::Entity(target));
    assert_eq!(
        world.group_var("enemy", "target"),
        Some(BgValue::Entity(target))
    );
    assert_eq!(world.group_var("friends", "target"), None, "чужая группа");

    let p1 = world
        .claim_slot(target, 2, 2.0, 5.0, a)
        .expect("слот агента");
    let p2 = world
        .claim_slot(target, 2, 2.0, 5.0, target)
        .expect("слот второго агента");
    assert_ne!(p1, p2, "агенты получают разные слоты");
    // Повторная заявка — тот же слот (TTL продлён, без дёрганья).
    assert_eq!(world.claim_slot(target, 2, 2.0, 5.0, a), Some(p1));
    // Удалённый из мира агент освобождает слот для нового.
    world.instances.retain(|o| o.id != a);
    assert_eq!(
        world.claim_slot(target, 2, 2.0, 5.0, 2002),
        Some(p1),
        "мёртвый агент слот не держит"
    );
}

/// Сквозной путь: пользовательское событие кнопки запускает .geseq,
/// а событие завершения передаёт координаты камеры в действие графа.
#[test]
fn gameplay_sequence_graph_moves_entity_on_finish() {
    let (mut world, entity) = world_with_object();
    world.playing = true;
    world.play_cam.pos = glam::Vec3::new(4.0, 5.0, 6.0);
    let rel = "sequences/button.geseq";
    let mut asset = crate::sequence::SequenceAsset::new_empty("button");
    asset.autoplay = false;
    asset.duration = 0.1;
    world.sequence_asset = Some(asset);
    world.sequence_rel = Some(rel.into());
    world.start_sequence_play();
    assert_eq!(world.sequence_playback(), None);

    let mut graph = BehaviorGraph::new("button sequence");
    graph.nodes = vec![
        raw_params(
            1,
            0.0,
            0.0,
            "on-event",
            &[("event", BgParamValue::Str("button-pressed".into()))],
        ),
        raw_params(
            2,
            150.0,
            0.0,
            "play-sequence",
            &[("sequence", BgParamValue::Str(rel.into()))],
        ),
        raw_params(
            3,
            0.0,
            150.0,
            "on-sequence-finished",
            &[("sequence", BgParamValue::Str(rel.into()))],
        ),
        raw(4, 150.0, 150.0, "set-position"),
    ];
    graph.edges = vec![e(1, 0, 2, 0), e(3, 0, 4, 0), e(3, 2, 4, 1)];
    let plan = graph.compile(&bg_registry()).unwrap();
    let mut runtime = BgRuntime::from_graph(&graph);
    let input = InputState::default();

    run(
        &mut world,
        entity,
        &plan,
        &mut runtime,
        &input,
        &[BgEvent::new("button-pressed", 0, entity, [])],
        1.0 / 60.0,
        0.0,
    );
    assert_eq!(world.sequence_playback(), Some((0.0, true, false)));
    for _ in 0..12 {
        world.sequence_update(1.0 / 60.0);
    }
    assert_eq!(world.sequence_playback(), Some((0.1, false, true)));
    let events: Vec<_> = world
        .drain_game_events()
        .iter()
        .map(crate::world::bg_event_of)
        .collect();
    run(
        &mut world,
        entity,
        &plan,
        &mut runtime,
        &input,
        &events,
        1.0 / 60.0,
        0.2,
    );
    assert_eq!(
        world.bg_self_pos(entity),
        Some(glam::Vec3::new(4.0, 5.0, 6.0))
    );
}

/// Только объект-адресат получает OnInteract и запускает Timeline.
#[test]
fn interactable_event_starts_sequence_on_target_only() {
    let (mut world, entity) = world_with_object();
    world.playing = true;
    let rel = "sequences/button.geseq";
    let mut asset = crate::sequence::SequenceAsset::new_empty("button");
    asset.autoplay = false;
    world.sequence_asset = Some(asset);
    world.sequence_rel = Some(rel.into());

    let mut graph = BehaviorGraph::new("button");
    graph.nodes = vec![
        raw(1, 0.0, 0.0, "on-interact"),
        raw_params(
            2,
            150.0,
            0.0,
            "play-sequence",
            &[("sequence", BgParamValue::Str(rel.into()))],
        ),
    ];
    graph.edges = vec![e(1, 0, 2, 0)];
    let plan = graph.compile(&bg_registry()).unwrap();
    let mut runtime = BgRuntime::from_graph(&graph);
    let input = InputState::default();
    run(
        &mut world,
        entity,
        &plan,
        &mut runtime,
        &input,
        &[BgEvent::new("interact", 0, entity + 1, [])],
        1.0 / 60.0,
        0.0,
    );
    assert_eq!(world.sequence_playback(), None);
    run(
        &mut world,
        entity,
        &plan,
        &mut runtime,
        &input,
        &[BgEvent::new("interact", 0, entity, [])],
        1.0 / 60.0,
        0.1,
    );
    assert_eq!(world.sequence_playback(), Some((0.0, true, false)));
}

/// Графы компилируют переключатели управления и получают живую позу
/// активной камеры через data-выход.
#[test]
fn camera_control_nodes_compile_and_toggle_player_input() {
    let (mut world, entity) = world_with_object();
    world.playing = true;
    world.play_cam.pos = glam::Vec3::new(4.0, 5.0, 6.0);
    let mut graph = BehaviorGraph::new("camera control");
    graph.nodes = vec![
        raw(1, 0.0, 0.0, "on-start"),
        raw(2, 150.0, 0.0, "set-player-control"),
        raw_params(
            3,
            0.0,
            150.0,
            "constant-bool",
            &[("value", BgParamValue::Bool(false))],
        ),
        raw(4, 300.0, 0.0, "set-position"),
        raw(5, 150.0, 150.0, "get-camera-transform"),
        raw(6, 450.0, 0.0, "get-control-state"),
        raw(7, 450.0, 150.0, "get-active-camera"),
        raw(8, 600.0, 0.0, "set-active-camera"),
        raw(9, 600.0, 150.0, "set-camera-control"),
    ];
    graph.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(2, 0, 4, 0), e(5, 0, 4, 1)];
    let plan = graph.compile(&bg_registry()).unwrap();
    let mut runtime = BgRuntime::from_graph(&graph);
    let input = InputState::default();
    run(
        &mut world,
        entity,
        &plan,
        &mut runtime,
        &input,
        &[],
        1.0 / 60.0,
        0.0,
    );
    assert!(!world.player_control_enabled());
    assert_eq!(
        world.bg_self_pos(entity),
        Some(glam::Vec3::new(4.0, 5.0, 6.0))
    );
}

#[test]
fn actor_marker_filters_actor_and_name() {
    let (mut world, entity) = world_with_object();
    let mut graph = BehaviorGraph::new("contact");
    graph.nodes = vec![
        raw_params(
            1,
            0.0,
            0.0,
            "on-actor-marker",
            &[
                ("marker", BgParamValue::Str("contact".into())),
                ("actor", BgParamValue::Int(123)),
            ],
        ),
        raw(2, 200.0, 0.0, "set-player-control"),
        raw_params(
            3,
            0.0,
            150.0,
            "constant-bool",
            &[("value", BgParamValue::Bool(false))],
        ),
    ];
    graph.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let plan = graph.compile(&bg_registry()).unwrap();
    let mut rt = BgRuntime::from_graph(&graph);
    world.playing = true;
    let input = InputState::default();
    for (name, sender) in [("anim-marker:other", 123), ("anim-marker:contact", 124)] {
        run(
            &mut world,
            entity,
            &plan,
            &mut rt,
            &input,
            &[BgEvent::new(name, sender, 0, [])],
            0.016,
            0.0,
        );
        assert!(world.player_control_enabled());
    }
    run(
        &mut world,
        entity,
        &plan,
        &mut rt,
        &input,
        &[BgEvent::new("anim-marker:contact", 123, 0, [])],
        0.016,
        0.1,
    );
    assert!(!world.player_control_enabled());
}

#[test]
fn behavior_async_hash_resumes_on_game_thread() {
    use graphon_behavior::async_task::BgAsyncResult;
    let (mut world, id) = world_with_object();
    world.playing = true;
    let mut g = BehaviorGraph::new("async");
    g.nodes = vec![raw(1, 0.0, 0.0, "on-start"), raw(2, 0.0, 0.0, "async-hash")];
    g.edges = vec![e(1, 0, 2, 0)];
    attach_graph(&mut world, id, &g);
    world.play_bg_tick(0.0);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        world.play_bg_tick(0.0);
        let rt = &world.play_bg.front().unwrap().rt;
        if let Some(result) = rt.payload_ref::<BgAsyncResult>(2) {
            assert_eq!(result, &Ok(BgValue::Str("cbf29ce484222325".into())));
            assert_eq!(rt.async_pending_count(), 0);
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "async completion missing"
        );
        std::thread::yield_now();
    }
}

#[test]
fn behavior_async_fixed_schedule_rejected() {
    let mut g = BehaviorGraph::new("fixed-async");
    g.nodes = vec![
        raw(1, 0.0, 0.0, "on-fixed-update"),
        raw(2, 0.0, 0.0, "async-hash"),
    ];
    g.edges = vec![e(1, 0, 2, 0)];
    assert!(g.compile(&bg_registry()).is_err());
}

#[test]
fn fixed_behavior_worker_matches_serial() {
    fn run(parallel: bool) -> (f32, usize) {
        let (mut world, id) = world_with_object();
        world.instances.push(physics_floor(600));
        assert!(world.set_behavior_worker_threads(2));
        world.start_play();
        world.behavior_multithreading = parallel;
        world.behavior_force_parallel = parallel;
        attach_graph(&mut world, id, &fixed_interval_graph(0.0));
        let mut jobs = 0;
        for _ in 0..16 {
            world.update(1.0 / 60.0);
            jobs += world.behavior_parallel_jobs;
        }
        (world.bg_var_f32(id, "n").unwrap(), jobs)
    }
    let serial = run(false);
    let parallel = run(true);
    assert!(serial.0 > 0.0);
    assert_eq!(serial.0, parallel.0);
    assert_eq!(serial.1, 0);
    assert!(parallel.1 > 0);
}

#[cfg(target_os = "linux")]
fn behavior_rss_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let kb = status
        .lines()
        .find(|line| line.starts_with("VmRSS:"))?
        .split_whitespace()
        .nth(1)?
        .parse::<u64>()
        .ok()?;
    Some(kb * 1024)
}

#[cfg(windows)]
fn behavior_rss_bytes() -> Option<u64> {
    let command = format!("(Get-Process -Id {}).WorkingSet64", std::process::id());
    let output = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", &command])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn behavior_rss_bytes() -> Option<u64> {
    None
}

/// Run in release mode, one test process, with --ignored --nocapture.
/// RSS is process-wide; allocator retention can affect later samples.
#[test]
#[ignore = "explicit 100k-instance release stress benchmark"]
fn behavior_serial_parallel_stress() {
    fn run(count: usize, parallel: bool) -> (u64, f64) {
        let (mut world, first) = world_with_object();
        let template = world
            .instances
            .iter()
            .find(|x| x.id == first)
            .unwrap()
            .clone();
        world.instances.clear();
        assert!(world.set_behavior_worker_threads(4));
        world.playing = true;
        world.behavior_multithreading = parallel;
        let graph = interval_graph(0.0);
        let plan = std::sync::Arc::new(graph.compile(&bg_registry()).unwrap());
        let rss_before = behavior_rss_bytes();
        world.instances.reserve(count);
        world.play_bg.reserve(count);
        for i in 0..count {
            let entity = first + i as u64;
            let mut object = template.clone();
            object.id = entity;
            world.instances.push(object);
            world.play_bg.push_back(crate::world::PlayBg {
                component_id: 0,
                entity,
                graph_uid: 0,
                plan: std::sync::Arc::clone(&plan),
                rt: BgRuntime::from_graph(&graph),
                tick_accum: 0.0,
                pending_events: Vec::new(),
                skipped_frame: false,
            });
        }
        for _ in 0..3 {
            world.play_bg_tick(1.0 / 60.0);
        }
        let mut timings = Vec::with_capacity(10);
        let mut jobs = 0;
        for _ in 0..10 {
            let start = std::time::Instant::now();
            world.play_bg_tick(1.0 / 60.0);
            timings.push(start.elapsed().as_secs_f64() * 1000.0);
            jobs += world.behavior_parallel_jobs;
        }
        timings.sort_by(f64::total_cmp);
        let p50 = (timings[4] + timings[5]) * 0.5;
        let p95 = timings[9];
        let rss_after = behavior_rss_bytes();
        let mut hash = 0xcbf29ce484222325u64;
        assert_eq!(world.play_bg.len(), count);
        for entry in &world.play_bg {
            hash = (hash ^ entry.entity).wrapping_mul(0x100000001b3);
            assert_eq!(entry.rt.vars.first(), Some(&BgValue::F32(13.0)));
            for value in &entry.rt.vars {
                if let BgValue::F32(v) = value {
                    hash = (hash ^ u64::from(v.to_bits())).wrapping_mul(0x100000001b3);
                }
            }
        }
        if parallel {
            assert!(jobs > 0);
        } else {
            assert_eq!(jobs, 0);
        }
        println!("instances={count},parallel={parallel},p50_ms={p50:.3},p95_ms={p95:.3},rss_before={rss_before:?},rss_after={rss_after:?},jobs={jobs},hash={hash:016x}");
        (hash, p50)
    }
    for count in [100, 1_000, 10_000, 100_000] {
        let serial = run(count, false);
        let parallel = run(count, true);
        assert_eq!(serial.0, parallel.0, "determinism at {count} instances");
        println!("instances={count},speedup={:.3}", serial.1 / parallel.1);
    }
}

#[test]
fn vehicle_fleet_fixed_scheduler_scaling() {
    use glam::Vec3;
    use winit::keyboard::KeyCode;
    fn run(count: usize, parallel: bool) -> Vec<Vec3> {
        use crate::behavior_graph::BgHost;
        use crate::input_map::{InputManager, InputMapAsset};

        const GRAPH: u64 = 8100465171032472;
        let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        let text =
            std::fs::read_to_string(assets.join("scenes/vehicle_character_test.ges")).unwrap();
        let scene =
            crate::scene::SceneData::from_ges_str(&text, &crate::asset_ids::AssetRegistry::empty())
                .unwrap();
        let graph = BehaviorGraph::from_geb_str(
            &std::fs::read_to_string(assets.join("behaviors/vehicle_controller.geb")).unwrap(),
        )
        .unwrap();
        let mut world = World::from_scene(&scene);
        let chassis = world.instances.iter().find(|o| o.id == 40).unwrap().clone();
        let wheels: Vec<_> = world
            .instances
            .iter()
            .filter(|o| o.parent == Some(40))
            .cloned()
            .collect();
        let mut floor = world.instances.iter().find(|o| o.id == 2).unwrap().clone();
        floor.local = glam::Mat4::from_scale_rotation_translation(
            Vec3::new(220.0, 0.2, 220.0),
            glam::Quat::IDENTITY,
            Vec3::new(0.0, -0.1, 0.0),
        );
        floor.instance.transform = floor.local;
        world.instances = vec![floor];
        world.behavior_graphs.insert(GRAPH, graph);
        let ids: Vec<_> = (0..count).map(|i| 10_000 + i as u64 * 8).collect();
        for (i, &id) in ids.iter().enumerate() {
            let mut car = chassis.clone();
            car.id = id;
            car.behavior_graph = vec![GRAPH];
            car.local.w_axis.x = (i % 16) as f32 * 7.0 - 52.0;
            car.local.w_axis.z = (i / 16) as f32 * 7.0 - 52.0;
            car.instance.transform = car.local;
            world.instances.push(car);
            for (wheel_index, wheel) in wheels.iter().enumerate() {
                let mut wheel = wheel.clone();
                wheel.id = id + wheel_index as u64 + 1;
                wheel.parent = Some(id);
                world.instances.push(wheel);
            }
        }
        assert!(world.set_behavior_worker_threads(4));
        world.start_play();
        world.behavior_multithreading = parallel;
        world.behavior_force_parallel = parallel;
        // A worker-eligible Fixed graph shares the same scheduler and tick.
        for &id in &ids {
            attach_graph(&mut world, id, &fixed_interval_graph(0.0));
            assert!(world.add_tag(id, "vehicle.occupied"));
        }
        let mut input = InputManager::new(InputMapAsset::default_map());
        let tick = |world: &mut World, input: &InputManager| {
            world.play_update(input.state(), 1.0 / 60.0);
            world.update(1.0 / 60.0);
        };
        let measure = |world: &mut World, input: &InputManager| {
            let mut samples = [0.0_f64; 32];
            let mut serial = [0.0_f32; 32];
            for (sample, serial_sample) in samples.iter_mut().zip(&mut serial) {
                let start = std::time::Instant::now();
                tick(world, input);
                *sample = start.elapsed().as_secs_f64() * 1000.0;
                *serial_sample = world.behavior_serial_wall_ms;
            }
            samples.sort_by(f64::total_cmp);
            serial.sort_by(f32::total_cmp);
            (samples[16], serial[16])
        };
        for _ in 0..120 {
            tick(&mut world, &input);
        }
        let active = measure(&mut world, &input);
        assert!(ids
            .iter()
            .all(|id| world.vehicle_telemetry[id].grounded_wheels == 4));
        assert_eq!(world.behavior_parallel_jobs > 0, parallel);
        for &id in &ids {
            assert!(world.remove_tag(id, "vehicle.occupied"));
        }
        for _ in 0..160 {
            tick(&mut world, &input);
        }
        assert!(ids
            .iter()
            .all(|&id| BgHost::vehicle_body_sleeping(&world, id)));
        world.vehicle_telemetry.clear();
        let parked = measure(&mut world, &input);
        assert!(
            world.vehicle_telemetry.is_empty(),
            "parked cars ran the full controller"
        );

        let driver = ids[0];
        let before = BgHost::physics_body_state(&world, driver).unwrap().position;
        assert!(world.add_tag(driver, "vehicle.occupied"));
        input.set_key(KeyCode::KeyW, true);
        for _ in 0..45 {
            tick(&mut world, &input);
        }
        assert!(!BgHost::vehicle_body_sleeping(&world, driver));
        assert!(
            BgHost::physics_body_state(&world, driver)
                .unwrap()
                .position
                .z
                < before.z - 0.1
        );
        assert!(ids[1..]
            .iter()
            .all(|&id| BgHost::vehicle_body_sleeping(&world, id)));
        let poses = ids
            .iter()
            .map(|&id| BgHost::physics_body_state(&world, id).unwrap().position)
            .collect();
        if count == 16 && !parallel {
            BgHost::destroy_entity(&mut world, 2);
            for _ in 0..45 {
                tick(&mut world, &input);
            }
            assert!(!BgHost::vehicle_body_sleeping(&world, ids[1]));
        }
        println!(
            "cars={count} wheels={} workers={parallel} active_play_ms={:.3} parked_play_ms={:.3} active_serial_behavior_ms={:.3} parked_serial_behavior_ms={:.3}",
            4 * count, active.0, parked.0, active.1, parked.1,
        );
        poses
    }
    for count in [16, 64, 256] {
        let serial = run(count, false);
        let parallel = run(count, true);
        assert_eq!(serial, parallel);
    }
}
