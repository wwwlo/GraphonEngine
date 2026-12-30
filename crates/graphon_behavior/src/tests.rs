//! Тесты ядра: YAML v2 (round-trip, каноника, trap-строки), ошибки
//! компиляции (структура, параметры, переменные), интерпретатор на
//! фейковом хосте (поток, Delay, математика, лимит шагов, трейс).

use crate::compile::{BgError, BgPlan};
use crate::cx::{eval_out, ExecCx};
use crate::host::{BgCharacterMove, BgEvent, BgFrame, EV_DAMAGE, EV_DEATH};
use crate::model::*;
use crate::registry::{BgNodeCategory, BgNodeDef, BgNodeRegistry, BgSchedule};
use crate::runtime::{tick, BgRayHit, BgRuntime, BG_STEP_LIMIT};
use crate::testutil::compile_core;
use crate::testutil::{e, n, out_of, plan_of, tick_fake, FakeHost, FakeInput, IDLE};
use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Тик с фейковым хостом/вводом (без событий).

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
fn graph_tick_interval_round_trip_and_plan() {
    // Дефолт 0 в файл не пишется; ненулевой период — round-trip и BgPlan.
    let mut g = BehaviorGraph::new("тик");
    let text = g.to_geb_string().unwrap();
    assert!(
        !text.contains("tick_interval"),
        "дефолтный интервал не сериализуется: {text}"
    );
    g.tick_interval = 0.2;
    let text = g.to_geb_string().unwrap();
    assert!(text.contains("tick_interval: 0.2"), "{text}");
    let back = BehaviorGraph::from_geb_str(&text).unwrap();
    assert_eq!(back.tick_interval, 0.2);
    let plan = back.compile(&crate::core_registry()).unwrap();
    assert_eq!(plan.tick_interval, 0.2, "план несёт период тика");

    // Одна точка истины: inf/NaN → 0 (каждый кадр), верхний предел — 10 с.
    g.tick_interval = f32::INFINITY;
    assert_eq!(
        g.compile(&crate::core_registry()).unwrap().tick_interval,
        0.0,
        "inf не должен отключать тики навсегда"
    );
    g.tick_interval = 60.0;
    assert_eq!(
        g.compile(&crate::core_registry()).unwrap().tick_interval,
        BG_MAX_TICK_INTERVAL
    );
    let parsed = BehaviorGraph::from_geb_str("version: 2\nname: t\ntick_interval: 60.0\n").unwrap();
    assert_eq!(parsed.tick_interval, BG_MAX_TICK_INTERVAL, "чтение клампит");
}

#[test]
fn access_metadata_is_conservative_and_composable() {
    let mut local = BehaviorGraph::new("local");
    local.nodes.push(n(1, "on-update", 0.0, 0.0, &[]));
    let local_plan = local.compile(&crate::core_registry()).unwrap();
    assert!(local_plan.worker_local_only());
    assert!(local_plan.worker_read_only());

    let mut read = BehaviorGraph::new("read");
    read.nodes.push(n(1, "get-position", 0.0, 0.0, &[]));
    let read_plan = read.compile(&crate::core_registry()).unwrap();
    assert!(!read_plan.worker_local_only());
    assert!(read_plan.worker_read_only());
    assert!(read_plan.access.reads_world);

    let mut self_write = BehaviorGraph::new("self-write");
    self_write.nodes.push(n(1, "translate", 0.0, 0.0, &[]));
    let self_write_plan = self_write.compile(&crate::core_registry()).unwrap();
    assert!(!self_write_plan.worker_read_only());
    assert!(self_write_plan.worker_deferred_self_write());
    assert!(self_write_plan.access.writes_self);

    let mut dynamic_write = BehaviorGraph::new("dynamic-write");
    dynamic_write
        .nodes
        .push(n(1, "set-position", 0.0, 0.0, &[]));
    let dynamic_write_plan = dynamic_write.compile(&crate::core_registry()).unwrap();
    assert!(!dynamic_write_plan.worker_read_only());
    assert!(!dynamic_write_plan.worker_deferred_self_write());
    assert!(dynamic_write_plan.worker_deferred_write());
    assert!(!dynamic_write_plan.access.main_thread_only);
    assert!(!dynamic_write_plan.access.writes_self);
    dynamic_write.nodes.push(n(2, "translate", 0.0, 0.0, &[]));
    let mixed = dynamic_write.compile(&crate::core_registry()).unwrap();
    assert!(mixed.worker_deferred_write());
    assert!(!mixed.worker_deferred_self_write());
    dynamic_write
        .nodes
        .push(n(3, "get-position", 0.0, 0.0, &[]));
    let read_write = dynamic_write.compile(&crate::core_registry()).unwrap();
    assert!(!read_write.worker_deferred_write());
    for kind in ["get-health", "get-entity-var"] {
        let mut graph = BehaviorGraph::new("live runtime read");
        graph.nodes.push(n(
            1,
            kind,
            0.0,
            0.0,
            &[("var", BgParamValue::Str("hp".into()))],
        ));
        let plan = graph.compile(&crate::core_registry()).unwrap();
        assert!(!plan.worker_read_only());
    }
}

#[test]
fn runtime_perf_stats_record_each_tick() {
    let plan = plan_of(vec![n(1, "on-update", 0.0, 0.0, &[])], vec![]);
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    tick_fake(&mut host, 1.0 / 60.0, &IDLE, &plan, &mut rt);
    assert_eq!(rt.perf.ticks, 2);
    assert_eq!(rt.perf.last_steps, rt.steps);
    assert!(rt.perf.total_cpu_ns >= rt.perf.last_cpu_ns);
    assert!(rt.perf.max_steps >= rt.perf.last_steps);
}

#[test]
fn snapshot_host_reads_owned_world_and_buffers_writes() {
    use crate::host::{BgCommand, BgHost, BgSnapshotHost, BgWorldSnapshot};

    let mut snapshot = BgWorldSnapshot {
        entity_order: vec![7, 9],
        active_camera: 9,
        camera_yaw: 1.25,
        gravity_y: -9.81,
        camera_ray: Some((glam::Vec3::Y, glam::Vec3::NEG_Z)),
        ..Default::default()
    };
    snapshot.positions.insert(7, glam::vec3(1.0, 2.0, 3.0));
    snapshot.tags.insert(7, vec!["ai.enemy.ranged".into()]);
    snapshot
        .entity_vars
        .insert((7, "hp".into()), BgValue::F32(75.0));

    let mut host = BgSnapshotHost::new(Arc::new(snapshot));
    assert_eq!(host.entity_position(7), Some(glam::vec3(1.0, 2.0, 3.0)));
    assert!(host.has_tag(7, "ai.enemy", true));
    assert_eq!(host.find_by_tag("ai.enemy", true), vec![7]);
    assert_eq!(host.entity_var_f32(7, "hp"), Some(75.0));
    assert_eq!(host.active_camera(), 9);
    assert_eq!(host.gravity_y(), -9.81);

    host.translate(7, glam::Vec3::X);
    assert!(host.set_entity_var_f32(7, "hp", 50.0));
    host.post_event(BgEvent::new("worker", 7, 0, []));

    assert_eq!(
        host.commands(),
        &[
            BgCommand::Translate {
                id: 7,
                delta: glam::Vec3::X,
            },
            BgCommand::SetEntityVar {
                id: 7,
                name: "hp".into(),
                value: BgValue::F32(50.0),
            },
            BgCommand::PostEvent(BgEvent::new("worker", 7, 0, [])),
        ]
    );
    assert_eq!(host.violation(), None);
}

#[test]
fn graph_distance_lod_round_trip_and_thresholds() {
    let mut g = BehaviorGraph::new("дистанционный LOD");
    let default_text = g.to_geb_string().unwrap();
    assert!(!default_text.contains("lod_distance"));
    assert!(!default_text.contains("lod_interval"));

    g.tick_interval = 0.2;
    g.lod_distance = 50.0;
    g.lod_interval = 2.0;
    let text = g.to_geb_string().unwrap();
    assert!(text.contains("lod_distance: 50.0"), "{text}");
    assert!(text.contains("lod_interval: 2.0"), "{text}");
    let back = BehaviorGraph::from_geb_str(&text).unwrap();
    assert_eq!(back.tick_interval_at(10.0), 0.2);
    assert_eq!(back.tick_interval_at(50.0), 0.2, "граница ещё near");
    assert_eq!(back.tick_interval_at(51.0), 2.0);
    let plan = back.compile(&crate::core_registry()).unwrap();
    assert_eq!(plan.tick_interval_at(51.0), 2.0);

    // Дальний LOD не делает ручной редкий граф чаще.
    let mut manual = back.clone();
    manual.tick_interval = 3.0;
    assert_eq!(manual.tick_interval_at(51.0), 3.0);
    manual.lod_distance = 0.0;
    assert_eq!(manual.tick_interval_at(1000.0), 3.0);
    manual.lod_distance = f32::NAN;
    manual.lod_interval = f32::INFINITY;
    let normalized = BehaviorGraph::from_geb_str(&manual.to_geb_string().unwrap()).unwrap();
    assert_eq!(normalized.lod_distance, 0.0);
    assert_eq!(normalized.lod_interval, 0.0);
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
fn plan_indexes_nodes_and_event_positions() {
    let plan = plan_of(
        vec![
            n(7, "on-update", 0.0, 0.0, &[]),
            n(
                3,
                "log",
                0.0,
                0.0,
                &[("text", BgParamValue::Str("x".into()))],
            ),
            n(9, "on-start", 0.0, 0.0, &[]),
        ],
        Vec::new(),
    );
    assert_eq!(plan.node(3).map(|node| node.kind.as_str()), Some("log"));
    assert!(plan.node(99).is_none());
    assert_eq!(plan.event_nodes, vec![0, 2]);
    assert_eq!(plan.clone().node(7).unwrap().id, 7);

    let duplicate = plan_of(
        vec![
            n(
                7,
                "log",
                0.0,
                0.0,
                &[("text", BgParamValue::Str("first".into()))],
            ),
            n(
                7,
                "log",
                0.0,
                0.0,
                &[("text", BgParamValue::Str("second".into()))],
            ),
        ],
        Vec::new(),
    );
    assert_eq!(
        duplicate.node(7).and_then(|node| node.params.get("text")),
        Some(&BgParamValue::Str("first".into())),
        "lookup сохраняет first-wins исходного BehaviorGraph::node"
    );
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
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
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
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    // Не созрела — переменная ещё нулевая.
    assert_eq!(rt.get_var(&plan, "x"), 0.0);
    assert!(!rt.pending.is_empty());
    tick_fake(&mut host, 0.016, &IDLE, &plan, &mut rt);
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
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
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
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert!(rt.steps >= BG_STEP_LIMIT);
}

#[test]
fn trace_writes_journal_and_pins() {
    let g = graph_add_to_var();
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    let frame = BgFrame {
        dt: 1.0 / 60.0,
        play_time: 0.5,
        root_plan_uid: 0,
        input: &input,
        events: &[],
        trace: true,
        debug: None,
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

// ─── Отладчик: точки остановки, продолжения, стек ───────────────────────

use crate::runtime::{BgBreakpoint, BgDebugger, BgResumeMode};

/// Фрейм с определениями отладчика (точки остановки/watch).
fn frame_dbg<'a>(play_time: f32, input: &'a FakeInput, dbg: &'a BgDebugger) -> BgFrame<'a> {
    BgFrame {
        dt: 1.0 / 60.0,
        play_time,
        root_plan_uid: 0,
        input,
        events: &[],
        trace: false,
        debug: Some(dbg),
    }
}

#[test]
fn breakpoint_halts_before_node_and_resume_continues() {
    let g = graph_add_to_var();
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    // Точка на set-var (нода 2): on-start активируется, walk идёт к ней —
    // остановка ДО исполнения (x ещё 0).
    let dbg = BgDebugger {
        breakpoints: vec![BgBreakpoint {
            node: 2,
            var: String::new(),
            value: BgValue::F32(0.0),
        }],
    };
    tick(&mut host, 7, &plan, &mut rt, &frame_dbg(0.0, &input, &dbg));
    assert!(rt.suspend.is_some(), "точка остановки не сработала");
    assert_eq!(rt.get_var(&plan, "x"), 0.0, "остановка ДО исполнения");
    // Продолжение: тик исполняет сохранённое продолжение (активация on-start
    // → set-var → x=3), обычный проход не повторяется.
    tick(
        &mut host,
        7,
        &plan,
        &mut rt,
        &frame_dbg(1.0 / 60.0, &input, &dbg),
    );
    assert_eq!(rt.get_var(&plan, "x"), 3.0, "продолжение исполнило ветку");
    assert!(rt.suspend.is_none(), "suspend должен быть снят после тика");
}

#[test]
fn conditional_breakpoint_waits_for_value() {
    let g = graph_add_to_var();
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    // Условная точка на set-var: переменная x должна быть 0. На старте x=0 —
    // сработает; после set-var x=3 — повторная активация OnStart невозможна
    // (одноразовая), так что проверим лишь первое срабатывание и resume.
    let dbg = BgDebugger {
        breakpoints: vec![BgBreakpoint {
            node: 2,
            var: "x".to_string(),
            value: BgValue::F32(0.0),
        }],
    };
    tick(&mut host, 7, &plan, &mut rt, &frame_dbg(0.0, &input, &dbg));
    assert!(rt.suspend.is_some(), "условная точка (x==0) не сработала");
    // Меняем условие на невыполнимое (x==5) — продолжение не должно
    // остановиться снова на этом тике (suspend снят, обычный проход).
    let dbg2 = BgDebugger {
        breakpoints: vec![BgBreakpoint {
            node: 2,
            var: "x".to_string(),
            value: BgValue::F32(5.0),
        }],
    };
    tick(
        &mut host,
        7,
        &plan,
        &mut rt,
        &frame_dbg(1.0 / 60.0, &input, &dbg2),
    );
    assert_eq!(rt.get_var(&plan, "x"), 3.0);
    assert!(rt.suspend.is_none(), "условие x==5 не должно срабатывать");
}

#[test]
fn step_over_disables_breakpoint_for_one_tick() {
    // on-update: активация КАЖДЫЙ кадр — подавление проверяем по соседним
    // обычным тикам (у on-start ветка исполнилась бы один раз).
    let mut g = graph_add_to_var();
    g.nodes[0] = n(1, "on-update", 0.0, 0.0, &[]);
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    let dbg = BgDebugger {
        breakpoints: vec![BgBreakpoint {
            node: 2,
            var: String::new(),
            value: BgValue::F32(0.0),
        }],
    };
    // Тик 1: точка ловит set-var до исполнения — halt.
    tick(&mut host, 7, &plan, &mut rt, &frame_dbg(0.0, &input, &dbg));
    assert!(rt.suspend.is_some());
    // «Перешагнуть»: продолжение исполняется одним тиком, точка
    // подавляется на следующем обычном проходе.
    rt.suspend.as_mut().unwrap().mode = BgResumeMode::StepOver;
    tick(
        &mut host,
        7,
        &plan,
        &mut rt,
        &frame_dbg(1.0 / 60.0, &input, &dbg),
    );
    assert_eq!(rt.get_var(&plan, "x"), 3.0);
    assert!(rt.suspend.is_none());
    // Тик 3 (обычный): подавление ещё действует — проход мимо точки.
    tick(
        &mut host,
        7,
        &plan,
        &mut rt,
        &frame_dbg(2.0 / 60.0, &input, &dbg),
    );
    assert!(
        rt.suspend.is_none(),
        "точка должна быть подавлена ровно на один обычный тик"
    );
    // Тик 4: подавление кончилось — та же точка ловит снова.
    tick(
        &mut host,
        7,
        &plan,
        &mut rt,
        &frame_dbg(3.0 / 60.0, &input, &dbg),
    );
    assert!(rt.suspend.is_some(), "точка не вернулась после шага");
}

#[test]
fn breakpoint_on_rungraph_saves_call_sub_resume() {
    // Главный граф вызывает подграф через RunGraph; точка на RunGraph —
    // сохраняется CallSub, продолжение вызывает подграф и идёт дальше.
    let mut sub = BehaviorGraph::new("подграф");
    sub.vars = vec![BgVar {
        name: "y".into(),
        value: BgValue::F32(0.0),
    }];
    sub.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(
            2,
            "set-var",
            10.0,
            0.0,
            &[("var", BgParamValue::Str("y".into()))],
        ),
        n(
            3,
            "constant-scalar",
            20.0,
            0.0,
            &[("value", BgParamValue::F32(42.0))],
        ),
    ];
    sub.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let sub_plan = std::sync::Arc::new(compile_core(&sub).unwrap());

    let mut main = BehaviorGraph::new("главный");
    main.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(
            2,
            "run-graph",
            10.0,
            0.0,
            &[
                ("path", BgParamValue::Str("behaviors/sub.geb".into())),
                ("f32_var", BgParamValue::Str("y".into())),
            ],
        ),
    ];
    main.edges = vec![e(1, 0, 2, 0)];
    let plan = compile_core(&main).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.plans
        .insert("behaviors/sub.geb".to_string(), sub_plan.clone());
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    let dbg = BgDebugger {
        breakpoints: vec![BgBreakpoint {
            node: 2,
            var: String::new(),
            value: BgValue::F32(0.0),
        }],
    };
    tick(&mut host, 7, &plan, &mut rt, &frame_dbg(0.0, &input, &dbg));
    assert!(rt.suspend.is_some(), "точка на RunGraph не сработала");
    // Продолжение: вызываем подграф — его set-var исполнится, payload
    // сохранится.
    tick(
        &mut host,
        7,
        &plan,
        &mut rt,
        &frame_dbg(1.0 / 60.0, &input, &dbg),
    );
    assert!(rt.suspend.is_none());
    // Выход run-graph читает переменные payload-подрантайма.
    let v = out_of(&plan, &mut rt, &host, 2, 2);
    assert_eq!(
        v,
        BgValue::F32(42.0),
        "подграф исполнился после продолжения"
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
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.posted.len(), 1);
    match &host.posted[0] {
        ev => {
            assert_eq!(ev.name, "зона");
            assert_eq!(ev.sender, 7);
            assert_eq!(ev.f32_of("f32"), 0.0);
        }
    }
}

/// Две ноды «При событии» с разными фильтрами не перекрываются: payload —
/// per-node (общий слот давал бы обеим данные последней сработавшей).
#[test]
fn two_on_events_keep_own_payloads() {
    let mut g = BehaviorGraph::new("два-события");
    g.nodes = vec![
        n(
            1,
            "on-event",
            0.0,
            0.0,
            &[("event", BgParamValue::Str("а".into()))],
        ),
        n(
            2,
            "on-event",
            20.0,
            0.0,
            &[("event", BgParamValue::Str("б".into()))],
        ),
    ];
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    let input = FakeInput {
        down: false,
        pressed: false,
    };
    let events = [
        BgEvent::new("а", 11, 0, [("f32", BgValue::F32(1.0))]),
        BgEvent::new("б", 22, 0, [("f32", BgValue::F32(2.0))]),
    ];
    let frame = BgFrame {
        dt: 1.0 / 60.0,
        play_time: 0.0,
        root_plan_uid: 0,
        input: &input,
        events: &events,
        trace: false,
        debug: None,
    };
    tick(&mut host, 7, &plan, &mut rt, &frame);
    // Каждая нода читает СВОЙ payload: общий слот отдавал бы обеим 22/2.0.
    assert_eq!(
        out_of(&plan, &mut rt, &host, 1, 1),
        BgValue::Entity(11),
        "«а» — свой отправитель"
    );
    assert_eq!(out_of(&plan, &mut rt, &host, 1, 2), BgValue::F32(1.0));
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 1),
        BgValue::Entity(22),
        "«б» — свой отправитель"
    );
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 2), BgValue::F32(2.0));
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
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(rt.get_var(&plan, "x"), 0.0);
    let input = FakeInput {
        down: true,
        pressed: true,
    };
    tick_fake(&mut host, 0.016, &input, &plan, &mut rt);
    assert_eq!(rt.get_var(&plan, "x"), 42.0);
}

#[test]
fn clamp_vec3_length_preserves_short_and_limits_diagonal() {
    let plan = plan_of(
        vec![
            n(
                1,
                "constant-vec3",
                0.0,
                0.0,
                &[("value", BgParamValue::Vec3([0.25, 0.0, 0.0]))],
            ),
            n(2, "clamp-vec3-length", 200.0, 0.0, &[]),
            n(
                3,
                "constant-vec3",
                0.0,
                200.0,
                &[("value", BgParamValue::Vec3([1.0, 1.0, 0.0]))],
            ),
            n(4, "clamp-vec3-length", 200.0, 200.0, &[]),
            n(
                5,
                "constant-vec3",
                0.0,
                400.0,
                &[("value", BgParamValue::Vec3([0.0; 3]))],
            ),
            n(6, "clamp-vec3-length", 200.0, 400.0, &[]),
        ],
        vec![e(1, 0, 2, 0), e(3, 0, 4, 0), e(5, 0, 6, 0)],
    );
    let host = FakeHost::default();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 0),
        BgValue::Vec3([0.25, 0.0, 0.0])
    );
    let BgValue::Vec3(diagonal) = out_of(&plan, &mut rt, &host, 4, 0) else {
        panic!("clamp-vec3-length вернул не vec3");
    };
    let length = glam::Vec3::from_array(diagonal).length();
    assert!((length - 1.0).abs() < 1e-6, "длина диагонали: {length}");
    assert_eq!(out_of(&plan, &mut rt, &host, 6, 0), BgValue::Vec3([0.0; 3]));
}

#[test]
fn get_parent_reads_host_and_marks_root() {
    let plan = plan_of(vec![n(1, "get-parent", 0.0, 0.0, &[])], vec![]);
    let mut host = FakeHost::default();
    host.parents.insert(7, 42);
    let mut rt = BgRuntime::from_graph(&plan.graph);
    assert_eq!(out_of(&plan, &mut rt, &host, 1, 0), BgValue::Entity(42));
    assert_eq!(out_of(&plan, &mut rt, &host, 1, 1), BgValue::Bool(true));

    host.parents.remove(&7);
    assert_eq!(out_of(&plan, &mut rt, &host, 1, 0), BgValue::Entity(0));
    assert_eq!(out_of(&plan, &mut rt, &host, 1, 1), BgValue::Bool(false));
}

#[test]
fn move_character_ex_forwards_settings_and_exposes_result() {
    let plan = plan_of(
        vec![
            n(1, "on-start", 0.0, 0.0, &[]),
            n(2, "move-character", 200.0, 0.0, &[]),
            n(
                3,
                "constant-scalar",
                0.0,
                200.0,
                &[("value", BgParamValue::F32(35.0))],
            ),
            n(
                4,
                "constant-scalar",
                0.0,
                300.0,
                &[("value", BgParamValue::F32(0.3))],
            ),
            n(
                5,
                "constant-bool",
                0.0,
                400.0,
                &[("value", BgParamValue::Bool(true))],
            ),
            n(
                6,
                "constant-scalar",
                0.0,
                500.0,
                &[("value", BgParamValue::F32(0.45))],
            ),
            n(
                7,
                "constant-scalar",
                0.0,
                600.0,
                &[("value", BgParamValue::F32(120.0))],
            ),
        ],
        vec![
            e(1, 0, 2, 0),
            e(3, 0, 2, 4),
            e(4, 0, 2, 5),
            e(5, 0, 2, 6),
            e(6, 0, 2, 7),
            e(7, 0, 2, 8),
        ],
    );
    let mut host = FakeHost::default();
    host.character_move = Some(BgCharacterMove {
        delta: glam::vec3(0.1, 0.2, 0.3),
        grounded: true,
        landed: true,
        hit_ceiling: true,
        stepped: true,
        ground_normal: glam::Vec3::NEG_Y,
    });
    let mut rt = BgRuntime::from_graph(&plan.graph);
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    let settings = host.last_character_settings.expect("настройки дошли");
    assert!((settings.max_slope_angle.to_degrees() - 35.0).abs() < 1e-4);
    assert_eq!(settings.max_step_height, 0.3);
    assert!(settings.stick_to_floor);
    assert_eq!(settings.stick_distance, 0.45);
    assert_eq!(settings.push_force, 120.0);
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Bool(true));
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 2), BgValue::Bool(true));
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 3), BgValue::Bool(true));
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 4), BgValue::Bool(true));
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 5),
        BgValue::Vec3([0.0, -1.0, 0.0])
    );
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 6),
        BgValue::Vec3([0.1, 0.2, 0.3])
    );
}

#[test]
fn move_character_without_push_pin_preserves_zero_force() {
    let plan = plan_of(
        vec![
            n(1, "on-start", 0.0, 0.0, &[]),
            n(2, "move-character", 200.0, 0.0, &[]),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut host = FakeHost::default();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(
        host.last_character_settings
            .expect("character settings")
            .push_force,
        0.0,
    );
}

#[test]
fn can_stand_uses_host_and_fails_open_without_physics() {
    let plan = plan_of(vec![n(1, "can-stand", 0.0, 0.0, &[])], vec![]);
    let mut host = FakeHost::default();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    assert_eq!(out_of(&plan, &mut rt, &host, 1, 0), BgValue::Bool(true));
    host.can_stand = Some(false);
    assert_eq!(out_of(&plan, &mut rt, &host, 1, 0), BgValue::Bool(false));
    host.can_stand = Some(true);
    assert_eq!(out_of(&plan, &mut rt, &host, 1, 0), BgValue::Bool(true));
}

#[test]
fn move_toward_vec3_limits_step_without_overshoot() {
    let plan = plan_of(
        vec![
            n(
                1,
                "constant-vec3",
                0.0,
                0.0,
                &[("value", BgParamValue::Vec3([0.0; 3]))],
            ),
            n(
                2,
                "constant-vec3",
                0.0,
                100.0,
                &[("value", BgParamValue::Vec3([2.0, 0.0, 0.0]))],
            ),
            n(3, "move-toward-vec3", 200.0, 0.0, &[]),
            n(
                4,
                "constant-scalar",
                0.0,
                200.0,
                &[("value", BgParamValue::F32(0.5))],
            ),
            n(5, "vec3-length", 200.0, 100.0, &[]),
        ],
        vec![e(1, 0, 3, 0), e(2, 0, 3, 1), e(4, 0, 3, 2), e(2, 0, 5, 0)],
    );
    let host = FakeHost::default();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    assert_eq!(
        out_of(&plan, &mut rt, &host, 3, 0),
        BgValue::Vec3([0.5, 0.0, 0.0])
    );
    assert_eq!(out_of(&plan, &mut rt, &host, 5, 0), BgValue::F32(2.0));
    // Повторное приближение к уже достигнутой цели не проходит мимо.
    let near = plan_of(
        vec![
            n(
                1,
                "constant-vec3",
                0.0,
                0.0,
                &[("value", BgParamValue::Vec3([2.0, 0.0, 0.0]))],
            ),
            n(
                2,
                "constant-vec3",
                0.0,
                100.0,
                &[("value", BgParamValue::Vec3([2.0, 0.0, 0.0]))],
            ),
            n(3, "move-toward-vec3", 200.0, 0.0, &[]),
            n(
                4,
                "constant-scalar",
                0.0,
                200.0,
                &[("value", BgParamValue::F32(0.5))],
            ),
        ],
        vec![e(1, 0, 3, 0), e(2, 0, 3, 1), e(4, 0, 3, 2)],
    );
    let mut rt = BgRuntime::from_graph(&near.graph);
    assert_eq!(
        out_of(&near, &mut rt, &host, 3, 0),
        BgValue::Vec3([2.0, 0.0, 0.0])
    );
}

#[test]
fn prephysics_is_fixed_and_physics_nodes_are_serial() {
    let pre = plan_of(vec![n(1, "on-pre-physics", 0.0, 0.0, &[])], vec![]);
    assert_eq!(pre.schedule, BgSchedule::FixedPre);
    let registry = crate::core_registry();
    for kind in [
        "physics-body-state",
        "physics-point-velocity",
        "physics-velocity-at-point",
        "physics-apply-force",
        "physics-apply-torque",
        "physics-apply-impulse",
        "physics-force-at-point",
        "physics-apply-force-at-point",
        "physics-raycast",
        "physics-raycast-batch",
        "physics-mass-properties",
        "local-to-world-point",
        "world-to-local-point",
        "local-to-world-direction",
        "world-to-local-direction",
        "set-local-transform",
        "debug-draw-ray",
        "debug-draw-force",
        "debug-draw-contact",
        "vehicle-controller",
    ] {
        let def = registry.get(kind).expect("physics def registered");
        assert!(
            def.access().main_thread_only,
            "{kind} must not use a worker snapshot"
        );
    }
    let mut mixed = BehaviorGraph::new("смешанный fixed");
    mixed.nodes = vec![
        n(1, "on-pre-physics", 0.0, 0.0, &[]),
        n(2, "on-fixed-update", 200.0, 0.0, &[]),
    ];
    assert!(matches!(
        compile_core(&mixed),
        Err(BgError::MixedUpdateSchedule { .. })
    ));
}

#[test]
fn vehicle_stage2_public_api_graph_compiles() {
    let mut graph = BehaviorGraph::new("vehicle public api");
    graph.nodes = vec![
        n(1, "on-pre-physics", 0.0, 0.0, &[]),
        n(2, "physics-raycast-batch", 220.0, 0.0, &[]),
        n(3, "physics-mass-properties", 0.0, 160.0, &[]),
        n(4, "local-to-world-point", 220.0, 160.0, &[]),
        n(5, "world-to-local-point", 440.0, 160.0, &[]),
        n(6, "local-to-world-direction", 660.0, 160.0, &[]),
        n(7, "world-to-local-direction", 880.0, 160.0, &[]),
        n(8, "debug-draw-ray", 220.0, 320.0, &[]),
        n(9, "debug-draw-force", 440.0, 320.0, &[]),
        n(10, "debug-draw-contact", 660.0, 320.0, &[]),
    ];
    graph.edges = vec![e(1, 0, 2, 0)];
    let plan = compile_core(&graph).expect("extended public vehicle API compiles");
    assert_eq!(plan.schedule, BgSchedule::FixedPre);

    let mut visual = BehaviorGraph::new("vehicle wheel visuals");
    visual.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
        n(2, "set-local-transform", 220.0, 0.0, &[]),
    ];
    visual.edges = vec![e(1, 0, 2, 0)];
    let plan = compile_core(&visual).expect("child wheel local transform compiles");
    assert_eq!(plan.schedule, BgSchedule::Frame);
}

#[test]
fn fixed_update_selects_schedule_and_rejects_mixed_updates() {
    let fixed = plan_of(vec![n(1, "on-fixed-update", 0.0, 0.0, &[])], vec![]);
    assert_eq!(fixed.schedule, BgSchedule::Fixed);
    let frame = plan_of(vec![n(1, "on-update", 0.0, 0.0, &[])], vec![]);
    assert_eq!(frame.schedule, BgSchedule::Frame);

    let mut mixed = BehaviorGraph::new("смешанный");
    mixed.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
        n(2, "on-fixed-update", 200.0, 0.0, &[]),
    ];
    assert!(matches!(
        compile_core(&mixed),
        Err(BgError::MixedUpdateSchedule { node: 2 })
    ));
}

// ─── Реестр ──────────────────────────────────────────────────────────────

#[test]
fn registry_exposes_categories() {
    let r = crate::nodes::core_registry();
    let math = r.by_category(BgNodeCategory::Math);
    assert_eq!(math.len(), 21);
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
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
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
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(
        host.translated,
        Some((7, glam::vec3(1.0, 0.0, 2.0))),
        "деф ядра дошёл до хоста без downcast"
    );
}

// ─── Доменные дефы поверх BgHost (декомпозиция мир-зависимых групп) ──────

/// План из нод/рёбер (яровой реестр).

#[test]
fn tag_nodes_write_and_read_through_host() {
    // Дать тег себе (цель без входа — своя сущность).
    let plan = plan_of(
        vec![
            n(1, "on-start", 0.0, 0.0, &[]),
            n(
                2,
                "add-tag",
                10.0,
                0.0,
                &[("tag", BgParamValue::Str("boss".into()))],
            ),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert!(host.journal_has("тег+:boss@7"));
    assert!(host.tags[&7].contains(&"boss".to_string()));

    // Есть тег / найти по тегу (свой тег с 7 снят — мешал бы «первый»).
    host.tags.remove(&7);
    host.tags.insert(9, vec!["boss".to_string()]);
    let plan = plan_of(
        vec![
            n(
                1,
                "has-tag",
                0.0,
                0.0,
                &[("tag", BgParamValue::Str("boss".into()))],
            ),
            n(
                2,
                "find-by-tag",
                10.0,
                0.0,
                &[("tag", BgParamValue::Str("boss".into()))],
            ),
            n(
                3,
                "constant-entity",
                20.0,
                0.0,
                &[("value", BgParamValue::Int(9))],
            ),
        ],
        vec![e(3, 0, 1, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    assert_eq!(out_of(&plan, &mut rt, &host, 1, 0), BgValue::Bool(true));
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 0), BgValue::Entity(9));

    // Снять тег.
    let plan = plan_of(
        vec![
            n(1, "on-start", 0.0, 0.0, &[]),
            n(
                2,
                "remove-tag",
                10.0,
                0.0,
                &[("tag", BgParamValue::Str("boss".into()))],
            ),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert!(host.journal_has("тег-:boss@7"));
}

#[test]
fn audio_nodes_journal_through_host() {
    // Звук: разовый и луп (ключ стабилен — сущность+нода), стоп, громкость.
    let plan = plan_of(
        vec![
            n(1, "on-start", 0.0, 0.0, &[]),
            n(
                4,
                "play-sound",
                10.0,
                0.0,
                &[("buffer", BgParamValue::Str("выстрел".into()))],
            ),
            n(
                5,
                "play-sound-loop",
                20.0,
                0.0,
                &[("buffer", BgParamValue::Str("гул".into()))],
            ),
            n(6, "stop-sound", 30.0, 0.0, &[]),
            n(7, "set-volume", 40.0, 0.0, &[]),
            n(
                8,
                "constant-scalar",
                50.0,
                0.0,
                &[("value", BgParamValue::F32(0.5))],
            ),
        ],
        vec![
            e(1, 0, 4, 0),
            e(4, 0, 5, 0),
            e(5, 0, 6, 0),
            e(6, 0, 7, 0),
            e(8, 0, 7, 1),
        ],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert!(host.journal_has("звук:выстрел"));
    assert!(host.journal_has("луп:bg:7:5:гул"), "ключ лупа стабилен");
    assert!(host.journal_has("стоп-звук"));
    assert!(host.journal_has("громкость:0.5"));
}

#[test]
fn world_reads_through_host() {
    let plan = plan_of(
        vec![
            n(1, "get-camera-yaw", 0.0, 0.0, &[]),
            n(2, "get-gravity-y", 10.0, 0.0, &[]),
            n(
                3,
                "get-machine-param",
                20.0,
                0.0,
                &[("param", BgParamValue::Str("скорость".into()))],
            ),
            n(4, "camera-ray", 30.0, 0.0, &[]),
            n(5, "get-position", 40.0, 0.0, &[]),
        ],
        vec![],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.positions.insert(7, glam::vec3(1.0, 2.0, 3.0));
    assert_eq!(out_of(&plan, &mut rt, &host, 1, 0), BgValue::F32(1.25));
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 0), BgValue::F32(-18.0));
    assert_eq!(out_of(&plan, &mut rt, &host, 3, 0), BgValue::F32(3.5));
    assert_eq!(
        out_of(&plan, &mut rt, &host, 4, 0),
        BgValue::Vec3([0.0, 1.6, 0.0])
    );
    assert_eq!(
        out_of(&plan, &mut rt, &host, 4, 1),
        BgValue::Vec3([0.0, 0.0, -1.0])
    );
    assert_eq!(
        out_of(&plan, &mut rt, &host, 5, 0),
        BgValue::Vec3([1.0, 2.0, 3.0]),
        "своя позиция (вход без подключения)"
    );
}

#[test]
fn anim_nodes_journal_through_host() {
    let plan = plan_of(
        vec![
            n(1, "on-start", 0.0, 0.0, &[]),
            n(
                2,
                "play-anim",
                10.0,
                0.0,
                &[("clip", BgParamValue::Str("ходьба".into()))],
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
                "set-machine-param-f32",
                30.0,
                0.0,
                &[("param", BgParamValue::Str("скорость".into()))],
            ),
            n(5, "set-aim-target", 40.0, 0.0, &[]),
            n(
                6,
                "constant-entity",
                50.0,
                0.0,
                &[("value", BgParamValue::Int(5))],
            ),
        ],
        vec![
            e(1, 0, 2, 0),
            e(3, 0, 2, 1), // слой 1
            e(2, 0, 4, 0),
            e(3, 0, 4, 1), // значение
            e(4, 0, 5, 0),
            e(6, 0, 5, 2), // на кого 5
        ],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert!(host.journal_has("аним:ходьба@7:1:"), "клип на слой 1");
    assert!(host.journal_has("маш-параметр:скорость=1@7"));
    assert!(host.journal_has("цель-прицел@7->Some(5)"), "цель прицела");

    // Сброс цели: «вкл» = ложь.
    let plan = plan_of(
        vec![
            n(1, "on-start", 0.0, 0.0, &[]),
            n(2, "set-look-target", 10.0, 0.0, &[]),
            n(
                3,
                "constant-bool",
                20.0,
                0.0,
                &[("value", BgParamValue::Bool(false))],
            ),
        ],
        vec![e(1, 0, 2, 0), e(3, 0, 2, 1)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert!(
        host.journal_has("цель-взгляд@7->None"),
        "сброс — плавный отвод"
    );
}

#[test]
fn while_loops_until_condition_and_walks_end() {
    // i=0; while compare(i<5): тело i=i+1; конец: done=1.
    let mut g = BehaviorGraph::new("цикл");
    g.vars = vec![
        BgVar {
            name: "i".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "done".into(),
            value: BgValue::F32(0.0),
        },
    ];
    let plan = {
        g.nodes = vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(2, "while", 100.0, 0.0, &[]),
            n(
                3,
                "compare",
                260.0,
                -100.0,
                &[("op", BgParamValue::Str("Less".into()))],
            ),
            n(
                4,
                "get-var",
                260.0,
                -220.0,
                &[("var", BgParamValue::Str("i".into()))],
            ),
            n(
                5,
                "constant-scalar",
                420.0,
                -220.0,
                &[("value", BgParamValue::F32(5.0))],
            ),
            n(
                6,
                "set-var",
                260.0,
                120.0,
                &[("var", BgParamValue::Str("i".into()))],
            ),
            n(7, "add", 260.0, 260.0, &[]),
            n(
                8,
                "get-var",
                100.0,
                340.0,
                &[("var", BgParamValue::Str("i".into()))],
            ),
            n(
                9,
                "constant-scalar",
                420.0,
                340.0,
                &[("value", BgParamValue::F32(1.0))],
            ),
            n(
                10,
                "set-var",
                440.0,
                120.0,
                &[("var", BgParamValue::Str("done".into()))],
            ),
            n(
                11,
                "constant-scalar",
                600.0,
                120.0,
                &[("value", BgParamValue::F32(1.0))],
            ),
        ];
        g.edges = vec![
            e(1, 0, 2, 0),   // update → while
            e(3, 0, 2, 1),   // compare → «пока»
            e(4, 0, 3, 0),   // a ← var i
            e(5, 0, 3, 1),   // b ← 5
            e(2, 0, 6, 0),   // тело → set-var i
            e(7, 0, 6, 1),   // значение ← add
            e(8, 0, 7, 0),   // add.a ← var i
            e(9, 0, 7, 1),   // add.b ← 1
            e(2, 1, 10, 0),  // конец → set-var done
            e(11, 0, 10, 1), // значение ← 1
        ];
        compile_core(&g).unwrap()
    };
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(rt.get_var(&plan, "i"), 5.0, "цикл прошёл 5 кругов");
    assert_eq!(rt.get_var(&plan, "done"), 1.0, "рукав «конец» исполнен");
}

#[test]
fn persistent_run_graph_keeps_state_across_frames() {
    // Подграф: delay 0.5 → count=7 (латентная нода в подграфе).
    let mut sub_g = BehaviorGraph::new("под");
    sub_g.vars = vec![BgVar {
        name: "count".into(),
        value: BgValue::F32(0.0),
    }];
    sub_g.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
        n(
            2,
            "delay",
            10.0,
            0.0,
            &[("seconds", BgParamValue::F32(0.5))],
        ),
        n(
            3,
            "set-var",
            20.0,
            0.0,
            &[("var", BgParamValue::Str("count".into()))],
        ),
        n(
            4,
            "constant-scalar",
            30.0,
            0.0,
            &[("value", BgParamValue::F32(7.0))],
        ),
    ];
    sub_g.edges = vec![e(1, 0, 2, 0), e(2, 0, 3, 0), e(4, 0, 3, 1)];
    let sub_plan = Arc::new(compile_core(&sub_g).unwrap());

    // Основной граф: persistent-вызов подграфа.
    let plan = plan_of(
        vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(
                2,
                "run-graph",
                10.0,
                0.0,
                &[
                    ("path", BgParamValue::Str("sub.geb".into())),
                    ("restart", BgParamValue::Str("persistent".into())),
                    ("f32_var", BgParamValue::Str("count".into())),
                ],
            ),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.plans.insert("sub.geb".to_string(), sub_plan);

    // Кадр 1: вызов создаёт подрантайм, delay планирует (не завершается);
    // выход «флаг» читает переменную подграфа.
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 2),
        BgValue::F32(0.0),
        "delay подграфа ещё не дошёл"
    );

    // Кадр 2 (t=1.0): пролог тикает подграф — delay доигрывает, done=true;
    // состояние живёт между кадрами.
    tick_fake(&mut host, 1.0, &IDLE, &plan, &mut rt);
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 2),
        BgValue::F32(7.0),
        "отложенная нода подграфа доиграла через кадры"
    );
}

#[test]
fn persistent_subgraph_ticked_by_frame_prologue() {
    // Подграф: каждый свой тик — звук (наблюдаемое в журнале).
    let mut sub_g = BehaviorGraph::new("под");
    sub_g.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
        n(
            2,
            "play-sound",
            10.0,
            0.0,
            &[("buffer", BgParamValue::Str("б".into()))],
        ),
    ];
    sub_g.edges = vec![e(1, 0, 2, 0)];
    let sub_plan = Arc::new(compile_core(&sub_g).unwrap());

    // Основной граф: persistent-вызов ОДИН раз (on-start); в следующих
    // кадрах нода вызова не исполняется — тик подграфа даёт только
    // пролог кадра (tick_persistent).
    let plan = plan_of(
        vec![
            n(1, "on-start", 0.0, 0.0, &[]),
            n(
                2,
                "run-graph",
                10.0,
                0.0,
                &[
                    ("path", BgParamValue::Str("sub.geb".into())),
                    ("restart", BgParamValue::Str("persistent".into())),
                ],
            ),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.plans.insert("sub.geb".to_string(), sub_plan);

    let sounds = |h: &FakeHost| h.journal.iter().filter(|s| s.starts_with("звук:")).count();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(sounds(&host), 1, "кадр создания: подрантайм тикнут раз");
    tick_fake(&mut host, 1.0, &IDLE, &plan, &mut rt);
    tick_fake(&mut host, 2.0, &IDLE, &plan, &mut rt);
    assert_eq!(
        sounds(&host),
        3,
        "пролог тикает персистентный подграф каждый кадр"
    );
}

#[test]
fn run_graph_calls_subgraph_like_function() {
    // Подграф: переменная x, каждый тик пишет 99.
    let mut sub_g = BehaviorGraph::new("под");
    sub_g.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    sub_g.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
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
            &[("value", BgParamValue::F32(99.0))],
        ),
    ];
    sub_g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let sub_plan = Arc::new(compile_core(&sub_g).unwrap());

    // Основной граф: вызывает подграф с биндингом f32_var = «x».
    let plan = plan_of(
        vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(
                2,
                "run-graph",
                10.0,
                0.0,
                &[
                    ("path", BgParamValue::Str("sub.geb".into())),
                    ("f32_var", BgParamValue::Str("x".into())),
                ],
            ),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.plans.insert("sub.geb".to_string(), sub_plan);
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert!(
        rt.payload_ref::<(Arc<BgPlan>, Box<BgRuntime>)>(2).is_some(),
        "подграф исполнен"
    );
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 2),
        BgValue::F32(99.0),
        "выход ← переменная подграфа после исполнения"
    );

    // Граф не загрузился: «не удалось» (порт 1) + warn раз на сессию.
    let mut g = BehaviorGraph::new("домен");
    g.vars = vec![BgVar {
        name: "fail".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
        n(
            2,
            "run-graph",
            10.0,
            0.0,
            &[("path", BgParamValue::Str("нет".into()))],
        ),
        n(
            3,
            "set-var",
            20.0,
            0.0,
            &[("var", BgParamValue::Str("fail".into()))],
        ),
        n(
            4,
            "constant-scalar",
            30.0,
            0.0,
            &[("value", BgParamValue::F32(1.0))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(2, 1, 3, 0), e(4, 0, 3, 1)];
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(rt.vars[0], BgValue::F32(1.0), "«не удалось» дошёл");
    assert!(rt.payload_ref::<(Arc<BgPlan>, Box<BgRuntime>)>(2).is_none());
}

// ─── Сигнатуры подграфов ─────────────────────────────────────────────────

/// Резолвер из карты (тесты): путь → сырая сигнатура графа.
struct MapResolver(BTreeMap<String, GraphSignature>);

impl crate::registry::BgSignatureResolver for MapResolver {
    fn graph_signature(&mut self, path: &str) -> Option<GraphSignature> {
        self.0.get(path).cloned()
    }
}

#[test]
fn signature_validated_against_vars() {
    // Имя порта сигнатуры с объявленной переменной чужого типа — ошибка.
    let mut g = BehaviorGraph::new("сигнатурный");
    g.vars = vec![BgVar {
        name: "цель".into(),
        value: BgValue::F32(0.0),
    }];
    g.inputs = vec![BgSigPort {
        name: "цель".into(),
        ty: BgType::Entity,
    }];
    assert!(matches!(
        compile_core(&g),
        Err(BgError::SigTypeMismatch { .. })
    ));
    // Совпадение типа — ок.
    g.inputs[0].ty = BgType::F32;
    assert!(compile_core(&g).is_ok());
    // Необъявленное имя получает неявный слот переменной (Entity/Str —
    // стартовое значение в файле не нужно) — ок.
    let mut g2 = BehaviorGraph::new("неявный");
    g2.outputs = vec![BgSigPort {
        name: "готов".into(),
        ty: BgType::Str,
    }];
    assert!(compile_core(&g2).is_ok());
    // Дубль имени вход+выход — одно пространство имён переменных.
    let mut g3 = BehaviorGraph::new("дубль");
    g3.inputs = vec![BgSigPort {
        name: "x".into(),
        ty: BgType::F32,
    }];
    g3.outputs = vec![BgSigPort {
        name: "x".into(),
        ty: BgType::F32,
    }];
    assert!(matches!(
        compile_core(&g3),
        Err(BgError::SigDuplicate { .. })
    ));
}

#[test]
fn run_graph_with_signature_passes_inputs_reads_outputs() {
    // Вызываемый: вход a (f32), выход готов (f32) = a + 1. Сеттеры-ноды
    // пишут только f32/vec3 — bool-выход проверяется на чтении неявного
    // слота в signature_validated_against_vars.
    let mut sub_g = BehaviorGraph::new("под");
    sub_g.vars = vec![
        BgVar {
            name: "a".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "готов".into(),
            value: BgValue::F32(0.0),
        },
    ];
    sub_g.inputs = vec![BgSigPort {
        name: "a".into(),
        ty: BgType::F32,
    }];
    sub_g.outputs = vec![BgSigPort {
        name: "готов".into(),
        ty: BgType::F32,
    }];
    sub_g.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
        n(
            2,
            "set-var",
            10.0,
            0.0,
            &[("var", BgParamValue::Str("готов".into()))],
        ),
        n(
            3,
            "get-var",
            20.0,
            40.0,
            &[("var", BgParamValue::Str("a".into()))],
        ),
        n(4, "add", 30.0, 40.0, &[]),
        n(
            5,
            "constant-scalar",
            40.0,
            40.0,
            &[("value", BgParamValue::F32(1.0))],
        ),
    ];
    sub_g.edges = vec![e(1, 0, 2, 0), e(3, 0, 4, 0), e(5, 0, 4, 1), e(4, 0, 2, 1)];
    let sub_plan = Arc::new(compile_core(&sub_g).unwrap());

    // Вызывающий: 5 → первый сигнатурный вход (порт 1).
    let mut g = BehaviorGraph::new("домен");
    g.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
        n(
            2,
            "run-graph",
            10.0,
            0.0,
            &[("path", BgParamValue::Str("sub.geb".into()))],
        ),
        n(
            3,
            "constant-scalar",
            20.0,
            40.0,
            &[("value", BgParamValue::F32(5.0))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let mut res = MapResolver(BTreeMap::from([("sub.geb".to_string(), sub_g.signature())]));
    let plan = g.compile_with(&crate::core_registry(), &mut res).unwrap();
    assert!(
        plan.dyn_ports.contains_key(&2),
        "сигнатура резолвнута на компиляции"
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.plans
        .insert("sub.geb".to_string(), Arc::clone(&sub_plan));
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 2),
        BgValue::F32(6.0),
        "выход «готов» ← переменная подграфа (a=5, +1)"
    );

    // Ребро bool → сигнатурный вход f32 — ошибка компиляции.
    let mut bad = BehaviorGraph::new("домен");
    bad.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
        n(
            2,
            "run-graph",
            10.0,
            0.0,
            &[("path", BgParamValue::Str("sub.geb".into()))],
        ),
        n(
            3,
            "constant-bool",
            20.0,
            40.0,
            &[("value", BgParamValue::Bool(true))],
        ),
    ];
    bad.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    let mut res2 = MapResolver(BTreeMap::from([("sub.geb".to_string(), sub_g.signature())]));
    assert!(matches!(
        bad.compile_with(&crate::core_registry(), &mut res2),
        Err(BgError::TypeMismatch { .. })
    ));
}

#[test]
fn entity_var_nodes_read_and_write_through_host() {
    // set-entity-var пишет в хост-хранилище (цель 0 — своя), get-entity-var
    // читает оттуда же.
    let plan = plan_of(
        vec![
            n(1, "on-start", 0.0, 0.0, &[]),
            n(
                2,
                "set-entity-var",
                10.0,
                0.0,
                &[("var", BgParamValue::Str("патроны".into()))],
            ),
            n(
                3,
                "constant-scalar",
                20.0,
                20.0,
                &[("value", BgParamValue::F32(12.0))],
            ),
            n(
                4,
                "get-entity-var",
                30.0,
                40.0,
                &[("var", BgParamValue::Str("патроны".into()))],
            ),
        ],
        vec![e(1, 0, 2, 0), e(3, 0, 2, 1)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(
        host.vars.get(&7).and_then(|m| m.get("патроны")),
        Some(&12.0),
        "set-entity-var пишет в хост"
    );
    assert_eq!(
        out_of(&plan, &mut rt, &host, 4, 0),
        BgValue::F32(12.0),
        "get-entity-var читает свою сущность"
    );

    // Чужая сущность: чтение по «у кого» (constant-entity → вход).
    host.vars.entry(42).or_default().insert("hp".into(), 55.0);
    let plan2 = plan_of(
        vec![
            n(
                4,
                "get-entity-var",
                0.0,
                0.0,
                &[("var", BgParamValue::Str("hp".into()))],
            ),
            n(
                5,
                "constant-entity",
                20.0,
                20.0,
                &[("value", BgParamValue::Int(42))],
            ),
        ],
        vec![e(5, 0, 4, 0)],
    );
    let mut rt2 = BgRuntime::from_graph(&plan2.graph);
    assert_eq!(
        out_of(&plan2, &mut rt2, &host, 4, 0),
        BgValue::F32(55.0),
        "чужая сущность через «у кого»"
    );
}

/// Б6: нода «Загрузить сцену» — запрос хосту с rel-путём сцены.
#[test]
fn load_scene_node_records_request() {
    let plan = plan_of(
        vec![
            n(1, "on-start", 0.0, 0.0, &[]),
            n(
                2,
                "load-scene",
                20.0,
                0.0,
                &[("scene", BgParamValue::Str("scenes/level2.ges".into()))],
            ),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut host = FakeHost::default();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(
        host.scene_requests,
        vec!["scenes/level2.ges".to_string()],
        "запрос дошёл до хоста"
    );
}

/// Нода «Выйти из приложения» — запрос хосту (плеер закроется, редактор
/// остановит Play; решение — на стороне app по флагу World::quit_request).
#[test]
fn quit_app_node_records_request() {
    let plan = plan_of(
        vec![
            n(1, "on-start", 0.0, 0.0, &[]),
            n(2, "quit-app", 20.0, 0.0, &[]),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut host = FakeHost::default();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.quit_app_requests, 1, "запрос дошёл до хоста");
}

/// Меню LOAD: «Перечислить сейвы» — индексный доступ к слотам хоста
/// (типа «список» в BgValue нет): слот/дата по индексу, «число» и
/// граница «есть»; вне диапазона — пустые строки и «есть» = false.
#[test]
fn list_saves_node_outputs_by_index() {
    let mut host = FakeHost::default();
    host.saves = vec![
        ("новый".to_string(), "2026-11-20 10:00".to_string()),
        ("старый".to_string(), "2026-11-19 09:00".to_string()),
    ];
    // Индекс из пина — второй слот.
    let pinned = plan_of(
        vec![
            n(1, "list-saves", 0.0, 0.0, &[]),
            n(
                2,
                "constant-scalar",
                0.0,
                40.0,
                &[("value", BgParamValue::F32(1.0))],
            ),
        ],
        vec![e(2, 0, 1, 0)],
    );
    let mut rt = BgRuntime::from_graph(&pinned.graph);
    assert_eq!(
        out_of(&pinned, &mut rt, &host, 1, 0),
        BgValue::Str("старый".into()),
        "слот по индексу 1"
    );
    assert_eq!(
        out_of(&pinned, &mut rt, &host, 1, 1),
        BgValue::Str("2026-11-19 09:00".into()),
        "дата по индексу 1"
    );
    assert_eq!(
        out_of(&pinned, &mut rt, &host, 1, 2),
        BgValue::F32(2.0),
        "число слотов"
    );
    assert_eq!(
        out_of(&pinned, &mut rt, &host, 1, 3),
        BgValue::Bool(true),
        "индекс 1 в диапазоне"
    );
    // Вне диапазона.
    let over = plan_of(
        vec![
            n(1, "list-saves", 0.0, 0.0, &[]),
            n(
                2,
                "constant-scalar",
                0.0,
                40.0,
                &[("value", BgParamValue::F32(5.0))],
            ),
        ],
        vec![e(2, 0, 1, 0)],
    );
    let mut rt = BgRuntime::from_graph(&over.graph);
    assert_eq!(
        out_of(&over, &mut rt, &host, 1, 0),
        BgValue::Str(String::new()),
        "вне диапазона — пустой слот"
    );
    assert_eq!(
        out_of(&over, &mut rt, &host, 1, 3),
        BgValue::Bool(false),
        "вне диапазона — «есть» = false"
    );
    // Без ребра — дефолтный индекс 0.
    let plain = plan_of(vec![n(1, "list-saves", 0.0, 0.0, &[])], vec![]);
    let mut rt = BgRuntime::from_graph(&plain.graph);
    assert_eq!(
        out_of(&plain, &mut rt, &host, 1, 0),
        BgValue::Str("новый".into()),
        "индекс по умолчанию 0 — свежайший первым"
    );
}

/// Меню LOAD: «Загрузить игру» — непустой data-пин «слот» побеждает
/// параметр; пин без ребра (дефолт пустой) — грузится параметр (старые
/// графы без изменений).
#[test]
fn load_game_node_slot_pin_overrides_param() {
    let pinned = plan_of(
        vec![
            n(1, "on-start", 0.0, 0.0, &[]),
            n(
                2,
                "constant-str",
                0.0,
                40.0,
                &[("value", BgParamValue::Str("из-списка".into()))],
            ),
            n(
                3,
                "load-game",
                20.0,
                0.0,
                &[("slot", BgParamValue::Str("параметр".into()))],
            ),
        ],
        vec![e(1, 0, 3, 0), e(2, 0, 3, 1)],
    );
    let mut host = FakeHost::default();
    let mut rt = BgRuntime::from_graph(&pinned.graph);
    tick_fake(&mut host, 0.0, &IDLE, &pinned, &mut rt);
    assert_eq!(
        host.load_requests,
        vec!["из-списка".to_string()],
        "пин победил параметр"
    );

    let plain = plan_of(
        vec![
            n(1, "on-start", 0.0, 0.0, &[]),
            n(
                2,
                "load-game",
                20.0,
                0.0,
                &[("slot", BgParamValue::Str("параметр".into()))],
            ),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut host = FakeHost::default();
    let mut rt = BgRuntime::from_graph(&plain.graph);
    tick_fake(&mut host, 0.0, &IDLE, &plain, &mut rt);
    assert_eq!(
        host.load_requests,
        vec!["параметр".to_string()],
        "пустой пин — параметр"
    );
}

#[test]
fn local_host_buffers_ordered_dynamic_commands() {
    use crate::host::{BgCommand, BgHost, BgLocalHost};
    let mut host = BgLocalHost::new(1);
    host.set_position(2, glam::Vec3::X);
    host.set_enabled(2, false);
    host.add_tag(2, "test");
    host.remove_tag(2, "test");
    host.camera_look_at(glam::Vec3::Y, glam::Vec3::ZERO);
    assert_eq!(host.violation(), None);
    assert_eq!(
        host.into_commands(),
        vec![
            BgCommand::SetPosition {
                id: 2,
                pos: glam::Vec3::X
            },
            BgCommand::SetEnabled { id: 2, on: false },
            BgCommand::AddTag {
                id: 2,
                tag: "test".into()
            },
            BgCommand::RemoveTag {
                id: 2,
                tag: "test".into()
            },
            BgCommand::CameraLookAt {
                eye: glam::Vec3::Y,
                at: glam::Vec3::ZERO
            },
        ]
    );
}

#[test]
fn time_of_day_calendar_graph_receives_exact_timestamp_and_date() {
    let mut g = BehaviorGraph::new("Calendar listener");
    g.nodes = vec![
        n(1, "on-sunrise", 0.0, 0.0, &[]),
        n(2, "on-sunset", 0.0, 0.0, &[]),
        n(3, "on-season-changed", 0.0, 0.0, &[]),
    ];
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    let sample = BgEvent::new(
        "sunrise",
        0,
        0,
        [
            ("utc_micros", BgValue::Str("1710903600123456".into())),
            ("local_date", BgValue::Str("2024-03-20".into())),
        ],
    );
    let frame = BgFrame {
        dt: 1.0 / 60.0,
        play_time: 0.0,
        root_plan_uid: 0,
        input: &IDLE,
        events: &[
            BgEvent::new("sunset", 0, 0, [("value", BgValue::F32(1.))]),
            BgEvent::new("sunrise", 0, 0, [("value", BgValue::F32(2.))]),
            sample,
        ],
        trace: false,
        debug: None,
    };
    tick(&mut host, 7, &plan, &mut rt, &frame);
    assert_eq!(
        out_of(&plan, &mut rt, &host, 1, 1),
        BgValue::Str("1710903600123456".into())
    );
    assert_eq!(
        out_of(&plan, &mut rt, &host, 1, 2),
        BgValue::Str("2024-03-20".into())
    );
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 1),
        BgValue::Str(String::new())
    );
}

#[test]
fn bool_variables_validate_and_copy_between_slots() {
    let mut g = BehaviorGraph::new("flags");
    g.vars = vec![
        BgVar {
            name: "source".into(),
            value: BgValue::Bool(true),
        },
        BgVar {
            name: "result".into(),
            value: BgValue::Bool(false),
        },
    ];
    g.nodes = vec![
        n(1, "on-start", 0.0, 0.0, &[]),
        n(
            2,
            "get-var-bool",
            0.0,
            100.0,
            &[("var", BgParamValue::Str("source".into()))],
        ),
        n(
            3,
            "set-var-bool",
            200.0,
            0.0,
            &[("var", BgParamValue::Str("result".into()))],
        ),
    ];
    g.edges = vec![e(1, 0, 3, 0), e(2, 0, 3, 1)];
    let plan = compile_core(&g).unwrap();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    tick_fake(&mut FakeHost::default(), 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(rt.vars[1], BgValue::Bool(true));
    g.vars[0].value = BgValue::F32(0.0);
    assert!(compile_core(&g).is_err());
    g.vars[0].value = BgValue::Bool(true);
    g.vars.pop();
    assert!(matches!(compile_core(&g), Err(BgError::UnknownVar { .. })));
}
