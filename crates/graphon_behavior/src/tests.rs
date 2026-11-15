//! Тесты ядра: YAML v2 (round-trip, каноника, trap-строки), ошибки
//! компиляции (структура, параметры, переменные), интерпретатор на
//! фейковом хосте (поток, Delay, математика, лимит шагов, трейс).

use crate::compile::BgError;
use crate::cx::ExecCx;
use crate::host::{BgEvent, BgFrame, BgHost, BgInput};
use crate::model::*;
use crate::nodes::compile_core;
use crate::registry::{BgNodeCategory, BgNodeDef, BgNodeRegistry};
use crate::runtime::{tick, BgRuntime, BG_STEP_LIMIT};
use std::any::Any;

// ─── Хелперы ─────────────────────────────────────────────────────────────

/// Узел с параметрами (позиция для различимости).
fn n(id: u64, kind: &str, x: f32, y: f32, params: &[(&str, BgParamValue)]) -> BgNode {
    BgNode {
        id,
        pos: [x, y],
        kind: kind.to_string(),
        params: params
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect(),
    }
}

fn e(from_node: u64, from_port: u32, to_node: u64, to_port: u32) -> BgEdge {
    BgEdge {
        from_node,
        from_port,
        to_node,
        to_port,
    }
}

/// Фейковый ввод: действия «огонь» (зажато/грань) и ось «газ».
struct FakeInput {
    down: bool,
    pressed: bool,
}

impl BgInput for FakeInput {
    fn action_down(&self, name: &str) -> bool {
        name == "огонь" && self.down
    }
    fn action_pressed(&self, name: &str) -> bool {
        name == "огонь" && self.pressed
    }
    fn axis(&self, name: &str) -> f32 {
        if name == "газ" {
            0.5
        } else {
            0.0
        }
    }
}

/// Фейковый хост: собирает опубликованные события и translate-вызовы,
/// мира нет.
struct FakeHost {
    posted: Vec<BgEvent>,
    translated: Option<(u64, glam::Vec3)>,
}

impl BgHost for FakeHost {
    fn post_event(&mut self, ev: BgEvent) {
        self.posted.push(ev);
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    // Мир-операции: фейк фиксирует вызовы translate — тест trait-пути
    // декомпозиции; остальные — no-op.
    fn entity_position(&self, _id: u64) -> Option<glam::Vec3> {
        Some(glam::Vec3::ZERO)
    }
    fn translate(&mut self, id: u64, delta: glam::Vec3) {
        self.translated = Some((id, delta));
    }
    fn rotate_deg(&mut self, _id: u64, _delta_deg: glam::Vec3) {}
    fn set_enabled(&mut self, _id: u64, _on: bool) {}
    fn set_position(&mut self, _id: u64, _pos: glam::Vec3) {}
    fn camera_look_at(&mut self, _eye: glam::Vec3, _at: glam::Vec3) {}
    fn move_character(
        &mut self,
        _id: u64,
        _delta: glam::Vec3,
        _radius: f32,
        _half_height: f32,
        _dt: f32,
    ) -> Option<bool> {
        Some(true)
    }
    fn spawn_script_object(
        &mut self,
        _mesh: &str,
        _pos: glam::Vec3,
        _collider: bool,
        _script: Option<&str>,
        _params: &std::collections::BTreeMap<String, BgValue>,
    ) -> u64 {
        0
    }
    fn spawn_light(
        &mut self,
        _pos: glam::Vec3,
        _color: glam::Vec3,
        _intensity: f32,
        _radius: f32,
    ) -> u64 {
        0
    }
    fn destroy_entity(&mut self, _id: u64) {}
}

/// Тик с фейковым хостом/вводом (без событий).
fn tick_fake(
    host: &mut FakeHost,
    play_time: f32,
    input: &FakeInput,
    plan: &crate::compile::BgPlan,
    rt: &mut BgRuntime,
) {
    let frame = BgFrame {
        dt: 1.0 / 60.0,
        play_time,
        input,
        events: &[],
        trace: false,
    };
    tick(host, 7, plan, rt, &frame);
}

// ─── YAML v2 ─────────────────────────────────────────────────────────────

#[test]
fn geb_v2_round_trip_is_canonical() {
    let mut g = BehaviorGraph::new("тест");
    g.vars = vec![BgVar {
        name: "hp".into(),
        value: BgValue::F32(100.0),
    }];
    g.nodes = vec![
        n(3, "on-start", 0.0, 0.0, &[]),
        n(
            1,
            "delay",
            10.0,
            0.0,
            &[("seconds", BgParamValue::F32(0.01))],
        ),
    ];
    g.edges = vec![e(1, 0, 3, 0)];
    let text = g.to_geb_string().unwrap();
    // Каноника: узлы по возрастанию id — delay (1) раньше on-start (3).
    assert!(text.find("kind: delay").unwrap() < text.find("kind: on-start").unwrap());
    // Round-trip без потерь и byte-stable (запись канонизирует — сравнение
    // с канонизированной копией).
    let g2 = BehaviorGraph::from_geb_str(&text).unwrap();
    let mut expected = g.clone();
    expected.canonicalize();
    assert_eq!(g2.version, 2);
    assert_eq!(g2, expected);
    assert_eq!(g2.to_geb_string().unwrap(), text);
}

#[test]
fn geb_v2_trap_strings_survive_round_trip() {
    // YAML-ловушки: строка «on» (булев в YAML 1.1) и «1.10» (число)
    // обязаны остаться строками параметров.
    let mut g = BehaviorGraph::new("ловушки");
    g.nodes = vec![n(
        1,
        "log",
        0.0,
        0.0,
        &[
            ("text", BgParamValue::Str("on".into())),
            // log ждёт только text — лишний параметр отсечётся компиляцией,
            // но round-trip файла не должен его терять/перетипировать.
        ],
    )];
    g.nodes[0]
        .params
        .insert("note".into(), BgParamValue::Str("1.10".into()));
    let text = g.to_geb_string().unwrap();
    let g2 = BehaviorGraph::from_geb_str(&text).unwrap();
    assert_eq!(
        g2.nodes[0].params.get("text"),
        Some(&BgParamValue::Str("on".into()))
    );
    assert_eq!(
        g2.nodes[0].params.get("note"),
        Some(&BgParamValue::Str("1.10".into()))
    );
}

#[test]
fn from_geb_rejects_v1() {
    let err = BehaviorGraph::from_geb_str("version: 1\nname: старый\n").unwrap_err();
    assert!(err.contains("версии 1"), "{err}");
}

// ─── Компиляция: структура ───────────────────────────────────────────────

#[test]
fn compile_resolves_defs_and_tables() {
    let mut g = BehaviorGraph::new("структура");
    g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(
            2,
            "set-var",
            10.0,
            0.0,
            &[("var", BgParamValue::Str("x".into()))],
        ),
        n(3, "add", 20.0, 0.0, &[]),
        n(
            4,
            "constant-scalar",
            30.0,
            0.0,
            &[("value", BgParamValue::F32(1.0))],
        ),
        n(
            5,
            "constant-scalar",
            40.0,
            0.0,
            &[("value", BgParamValue::F32(2.0))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(4, 0, 3, 0), e(5, 0, 3, 1)];
    let plan = compile_core(&g).unwrap();
    assert_eq!(plan.node_defs.get(&3).unwrap().kind_id(), "add");
    // data-порядок: зависимости раньше потребителей.
    assert_eq!(plan.data_order, vec![1, 4, 5, 3, 2]);
    // exec-выход on-start ведёт в set-var.
    assert_eq!(plan.exec_outs.get(&(1, 0)).unwrap(), &vec![e(1, 0, 2, 0)]);
}

#[test]
fn compile_rejects_unknown_kind() {
    let mut g = BehaviorGraph::new("чужой вид");
    g.nodes = vec![n(1, "no-such-node", 0.0, 0.0, &[])];
    let err = compile_core(&g).unwrap_err();
    assert!(matches!(err, BgError::UnknownKind { node: 1, .. }));
}

#[test]
fn compile_rejects_bad_edge_and_type_mismatch() {
    let mut g = BehaviorGraph::new("рёбра");
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(
            2,
            "constant-bool",
            10.0,
            0.0,
            &[("value", BgParamValue::Bool(true))],
        ),
        n(
            3,
            "set-var",
            20.0,
            0.0,
            &[("var", BgParamValue::Str("x".into()))],
        ),
    ];
    // В узел-призрак.
    g.edges = vec![e(1, 0, 99, 0)];
    assert!(matches!(compile_core(&g), Err(BgError::BadEdge { .. })));
    // Порт вне таблицы.
    g.edges = vec![e(1, 5, 2, 0)];
    assert!(matches!(compile_core(&g), Err(BgError::BadEdge { .. })));
    // bool → f32-вход set-var.
    g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    g.edges = vec![e(1, 0, 3, 0), e(2, 0, 3, 1)];
    assert!(matches!(
        compile_core(&g),
        Err(BgError::TypeMismatch { .. })
    ));
}

#[test]
fn compile_rejects_data_fan_in() {
    let mut g = BehaviorGraph::new("fan-in");
    g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(
            2,
            "set-var",
            10.0,
            0.0,
            &[("var", BgParamValue::Str("x".into()))],
        ),
        n(
            3,
            "constant-scalar",
            20.0,
            0.0,
            &[("value", BgParamValue::F32(1.0))],
        ),
        n(
            4,
            "constant-scalar",
            30.0,
            0.0,
            &[("value", BgParamValue::F32(2.0))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(4, 0, 2, 1)];
    assert!(matches!(compile_core(&g), Err(BgError::FanIn { .. })));
}

#[test]
fn compile_rejects_data_cycle() {
    let mut g = BehaviorGraph::new("цикл");
    g.nodes = vec![n(1, "add", 0.0, 0.0, &[]), n(2, "add", 10.0, 0.0, &[])];
    // 1 ← 2 ← 1: каждый зависит от другого.
    g.edges = vec![e(2, 0, 1, 0), e(1, 0, 2, 0)];
    assert!(matches!(compile_core(&g), Err(BgError::Cycle { .. })));
}

// ─── Компиляция: параметры ───────────────────────────────────────────────

#[test]
fn compile_param_rules() {
    // Обязательный без значения.
    let mut g = BehaviorGraph::new("нет seconds");
    g.nodes = vec![n(1, "delay", 0.0, 0.0, &[])];
    assert!(matches!(
        compile_core(&g),
        Err(BgError::MissingParam {
            param: "seconds",
            ..
        })
    ));
    // Чужой тип (строка вместо f32).
    g.nodes = vec![n(
        1,
        "delay",
        0.0,
        0.0,
        &[("seconds", BgParamValue::Str("много".into()))],
    )];
    assert!(matches!(compile_core(&g), Err(BgError::ParamType { .. })));
    // Неизвестный параметр.
    g.nodes = vec![n(
        1,
        "delay",
        0.0,
        0.0,
        &[
            ("seconds", BgParamValue::F32(1.0)),
            ("шутка", BgParamValue::Bool(true)),
        ],
    )];
    assert!(matches!(
        compile_core(&g),
        Err(BgError::UnknownParam { param, .. }) if param == "шутка"
    ));
    // Int приводится к f32-спеке.
    g.nodes = vec![n(
        1,
        "delay",
        0.0,
        0.0,
        &[("seconds", BgParamValue::Int(1))],
    )];
    assert!(compile_core(&g).is_ok());
    // enum-опция: значение вне списка.
    g.nodes = vec![n(
        1,
        "compare",
        0.0,
        0.0,
        &[("op", BgParamValue::Str("less".into()))],
    )];
    assert!(matches!(
        compile_core(&g),
        Err(BgError::ParamValue { param: "op", .. })
    ));
    g.nodes = vec![n(
        1,
        "compare",
        0.0,
        0.0,
        &[("op", BgParamValue::Str("Equal".into()))],
    )];
    assert!(compile_core(&g).is_ok());
}

// ─── Компиляция: переменные ──────────────────────────────────────────────

#[test]
fn compile_var_rules() {
    // GetVar на необъявленную.
    let mut g = BehaviorGraph::new("чужая переменная");
    g.nodes = vec![n(
        1,
        "get-var",
        0.0,
        0.0,
        &[("var", BgParamValue::Str("hp".into()))],
    )];
    assert!(matches!(
        compile_core(&g),
        Err(BgError::UnknownVar { var, .. }) if var == "hp"
    ));
    // GetVar (f32) на vec3-переменную.
    g.vars = vec![BgVar {
        name: "pos".into(),
        value: BgValue::Vec3([0.0; 3]),
    }];
    g.nodes[0]
        .params
        .insert("var".into(), BgParamValue::Str("pos".into()));
    assert!(matches!(
        compile_core(&g),
        Err(BgError::VarTypeMismatch {
            want: BgType::F32,
            got: BgType::Vec3,
            ..
        })
    ));
    // Дубликат имени.
    g.vars = vec![
        BgVar {
            name: "hp".into(),
            value: BgValue::F32(1.0),
        },
        BgVar {
            name: "hp".into(),
            value: BgValue::F32(2.0),
        },
    ];
    g.nodes = vec![n(
        1,
        "get-var",
        0.0,
        0.0,
        &[("var", BgParamValue::Str("hp".into()))],
    )];
    assert!(matches!(
        compile_core(&g),
        Err(BgError::DuplicateVar { var, .. }) if var == "hp"
    ));
}

// ─── Интерпретатор ───────────────────────────────────────────────────────

/// Граф «on-start → сложение констант → set-var».
fn graph_add_to_var() -> BehaviorGraph {
    let mut g = BehaviorGraph::new("сложение");
    g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(
            2,
            "set-var",
            10.0,
            0.0,
            &[("var", BgParamValue::Str("x".into()))],
        ),
        n(3, "add", 20.0, 0.0, &[]),
        n(
            4,
            "constant-scalar",
            30.0,
            0.0,
            &[("value", BgParamValue::F32(1.0))],
        ),
        n(
            5,
            "constant-scalar",
            40.0,
            0.0,
            &[("value", BgParamValue::F32(2.0))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(4, 0, 3, 0), e(5, 0, 3, 1)];
    g
}

#[test]
fn tick_executes_on_start_and_math() {
    let g = graph_add_to_var();
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost {
        posted: vec![],
        translated: None,
    };
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    tick_fake(&mut host, 0.0, &input, &plan, &mut rt);
    assert_eq!(rt.get_var(&plan, "x"), 3.0);
}

#[test]
fn delay_resumes_when_due() {
    let mut g = BehaviorGraph::new("задержка");
    g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(
            2,
            "delay",
            10.0,
            0.0,
            &[("seconds", BgParamValue::F32(0.01))],
        ),
        n(
            3,
            "set-var",
            20.0,
            0.0,
            &[("var", BgParamValue::Str("x".into()))],
        ),
        n(
            4,
            "constant-scalar",
            30.0,
            0.0,
            &[("value", BgParamValue::F32(5.0))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(2, 0, 3, 0), e(4, 0, 3, 1)];
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost {
        posted: vec![],
        translated: None,
    };
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    tick_fake(&mut host, 0.0, &input, &plan, &mut rt);
    // Не созрела — переменная ещё нулевая.
    assert_eq!(rt.get_var(&plan, "x"), 0.0);
    assert!(!rt.pending.is_empty());
    tick_fake(&mut host, 0.016, &input, &plan, &mut rt);
    assert_eq!(rt.get_var(&plan, "x"), 5.0);
    assert!(rt.pending.is_empty());
}

#[test]
fn branch_walks_taken_side() {
    let mut g = BehaviorGraph::new("развилка");
    g.vars = vec![
        BgVar {
            name: "да".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "нет".into(),
            value: BgValue::F32(0.0),
        },
    ];
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(2, "branch", 10.0, 0.0, &[]),
        n(
            3,
            "constant-bool",
            20.0,
            0.0,
            &[("value", BgParamValue::Bool(true))],
        ),
        n(
            4,
            "set-var",
            30.0,
            0.0,
            &[("var", BgParamValue::Str("да".into()))],
        ),
        n(
            5,
            "set-var",
            40.0,
            0.0,
            &[("var", BgParamValue::Str("нет".into()))],
        ),
        n(
            6,
            "constant-scalar",
            50.0,
            0.0,
            &[("value", BgParamValue::F32(7.0))],
        ),
        n(
            7,
            "constant-scalar",
            60.0,
            0.0,
            &[("value", BgParamValue::F32(9.0))],
        ),
    ];
    g.edges = vec![
        e(1, 0, 2, 0),
        e(3, 0, 2, 1),
        e(2, 0, 4, 0),
        e(2, 1, 5, 0),
        e(6, 0, 4, 1),
        e(7, 0, 5, 1),
    ];
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost {
        posted: vec![],
        translated: None,
    };
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    tick_fake(&mut host, 0.0, &input, &plan, &mut rt);
    assert_eq!(rt.get_var(&plan, "да"), 7.0);
    assert_eq!(rt.get_var(&plan, "нет"), 0.0);
}

#[test]
fn step_limit_breaks_infinite_exec_loop() {
    let mut g = BehaviorGraph::new("моргальная петля");
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(2, "branch", 10.0, 0.0, &[]),
        n(
            3,
            "constant-bool",
            20.0,
            0.0,
            &[("value", BgParamValue::Bool(true))],
        ),
    ];
    // «да» ветка ведёт обратно в branch — цикл без Delay.
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(2, 0, 2, 0)];
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost {
        posted: vec![],
        translated: None,
    };
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    tick_fake(&mut host, 0.0, &input, &plan, &mut rt);
    assert!(rt.steps >= BG_STEP_LIMIT);
}

#[test]
fn trace_writes_journal_and_pins() {
    let g = graph_add_to_var();
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost {
        posted: vec![],
        translated: None,
    };
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    let frame = BgFrame {
        dt: 1.0 / 60.0,
        play_time: 0.5,
        input: &input,
        events: &[],
        trace: true,
    };
    tick(&mut host, 7, &plan, &mut rt, &frame);
    // Журнал: активация on-start + exec-шаги; значения пинов записаны.
    let kinds: Vec<_> = rt.trace.events.iter().map(|e| e.kind).collect();
    assert!(kinds
        .iter()
        .any(|k| matches!(k, crate::runtime::BgTraceEventKind::Activated)));
    assert!(kinds
        .iter()
        .any(|k| matches!(k, crate::runtime::BgTraceEventKind::Exec)));
    assert!(
        rt.trace.pin_values.contains_key(&(3, false, 0)), // выход «результат» ноды add
        "пин-значения не записаны"
    );
}

#[test]
fn send_event_posts_custom_event() {
    let mut g = BehaviorGraph::new("событие");
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(
            2,
            "send-event",
            10.0,
            0.0,
            &[("event", BgParamValue::Str("зона".into()))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0)];
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost {
        posted: vec![],
        translated: None,
    };
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    tick_fake(&mut host, 0.0, &input, &plan, &mut rt);
    assert_eq!(host.posted.len(), 1);
    match &host.posted[0] {
        BgEvent::Custom {
            name, sender, data, ..
        } => {
            assert_eq!(name, "зона");
            assert_eq!(*sender, 7);
            assert_eq!(data.f32, 0.0);
        }
        other => panic!("не Custom: {other:?}"),
    }
}

#[test]
fn on_key_activates_by_input_edge() {
    let mut g = BehaviorGraph::new("клавиша");
    g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(
            1,
            "on-key",
            0.0,
            0.0,
            &[("action", BgParamValue::Str("огонь".into()))],
        ),
        n(
            2,
            "set-var",
            10.0,
            0.0,
            &[("var", BgParamValue::Str("x".into()))],
        ),
        n(
            3,
            "constant-scalar",
            20.0,
            0.0,
            &[("value", BgParamValue::F32(42.0))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost {
        posted: vec![],
        translated: None,
    };
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    tick_fake(&mut host, 0.0, &input, &plan, &mut rt);
    assert_eq!(rt.get_var(&plan, "x"), 0.0);
    let input = FakeInput {
        down: true,
        pressed: true,
    };
    tick_fake(&mut host, 0.016, &input, &plan, &mut rt);
    assert_eq!(rt.get_var(&plan, "x"), 42.0);
}

// ─── Реестр ──────────────────────────────────────────────────────────────

#[test]
fn registry_exposes_categories() {
    let r = crate::nodes::core_registry();
    let math = r.by_category(BgNodeCategory::Math);
    assert_eq!(math.len(), 18);
    assert!(math.iter().any(|d| d.kind_id() == "add"));
    // Все яровые виды доступны по kind_id.
    assert!(r.get("on-start").is_some());
    assert!(r.get("get-var-vec3").is_some());
}

#[test]
fn registry_duplicate_kind_id_replaces_def() {
    struct Fake;
    impl BgNodeDef for Fake {
        fn kind_id(&self) -> &'static str {
            "add"
        }
        fn title(&self) -> &'static str {
            "Чужое сложение"
        }
        fn category(&self) -> BgNodeCategory {
            BgNodeCategory::Math
        }
        fn inputs(&self) -> &'static [BgPort] {
            &[]
        }
        fn outputs(&self) -> &'static [BgPort] {
            &[]
        }
    }
    let mut r = crate::nodes::core_registry();
    r.register(std::sync::Arc::new(Fake));
    assert_eq!(r.get("add").unwrap().title(), "Чужое сложение");
}

// ─── ExecCx/bake: кеш компиляции ─────────────────────────────────────────

#[test]
fn def_bake_result_reaches_exec_context() {
    struct BakingNode;
    struct Baked(u32);
    impl BgNodeDef for BakingNode {
        fn kind_id(&self) -> &'static str {
            "test-baking"
        }
        fn title(&self) -> &'static str {
            "Тест-bake"
        }
        fn category(&self) -> BgNodeCategory {
            BgNodeCategory::Data
        }
        fn inputs(&self) -> &'static [BgPort] {
            &[]
        }
        fn outputs(&self) -> &'static [BgPort] {
            const O: &[BgPort] = &[data_out("значение", BgType::F32)];
            O
        }
        fn bake(
            &self,
            _node: &BgNode,
        ) -> Result<Option<std::sync::Arc<dyn Any + Send + Sync>>, String> {
            Ok(Some(std::sync::Arc::new(Baked(41))))
        }
        fn eval_out(
            &self,
            _node: &BgNode,
            _port: u32,
            cx: &mut crate::cx::EvalCx,
        ) -> Option<BgValue> {
            Some(BgValue::F32(
                cx.baked::<Baked>().map(|b| b.0 as f32).unwrap_or(0.0),
            ))
        }
    }
    let mut r = crate::nodes::core_registry();
    r.register(std::sync::Arc::new(BakingNode));
    let mut g = BehaviorGraph::new("bake");
    g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(
            2,
            "set-var",
            10.0,
            0.0,
            &[("var", BgParamValue::Str("x".into()))],
        ),
        n(3, "test-baking", 20.0, 0.0, &[]),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let plan = g.compile(&r).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost {
        posted: vec![],
        translated: None,
    };
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    tick_fake(&mut host, 0.0, &input, &plan, &mut rt);
    assert_eq!(rt.get_var(&plan, "x"), 41.0);
}

// Проверка контекста исполнения ExecCx напрямую (walk_to/eval_in) через
// минимальный граф с развилкой:
#[test]
fn exec_context_walks_to_chosen_port() {
    // Branch в exec решает порт по cond — покрывается branch_walks_taken_side;
    // здесь проверяем, что walk по exec-рёбрам к data-нодам безопасен
    // (data-нода exec-целью быть не может по типам — рёбра не скомпилируются).
    let mut g = BehaviorGraph::new("типизация exec");
    g.nodes = vec![n(1, "on-start", 0.0, 0.0, &[]), n(2, "add", 10.0, 0.0, &[])];
    g.edges = vec![e(1, 0, 2, 0)];
    // exec → data-вход: типы не совпадают, компиляция отвергает.
    assert!(matches!(
        compile_core(&g),
        Err(BgError::TypeMismatch { .. })
    ));
}

#[test]
fn world_ops_def_goes_through_host_trait() {
    let mut g = BehaviorGraph::new("trait-путь");
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(2, "translate", 10.0, 0.0, &[]),
        n(
            3,
            "constant-vec3",
            20.0,
            0.0,
            &[("value", BgParamValue::Vec3([1.0, 0.0, 2.0]))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost {
        posted: vec![],
        translated: None,
    };
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    tick_fake(&mut host, 0.0, &input, &plan, &mut rt);
    assert_eq!(
        host.translated,
        Some((7, glam::vec3(1.0, 0.0, 2.0))),
        "деф ядра дошёл до хоста без downcast"
    );
}
