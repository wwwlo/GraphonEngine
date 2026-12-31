//! Доменные тесты (бой/навигация): дефы живут в graphon_app, тикают на
//! фейковом хосте ядра (graphon_behavior::testutil::FakeHost).

use crate::behavior_graph::combat::ChaseState;
use crate::behavior_graph::nav::MoveToRetry;
use crate::behavior_graph::{
    bg_registry, BehaviorGraph, BgEdge, BgEvent, BgNode, BgParamValue, BgRayHit, BgRuntime,
    BgValue, BgVar, MoveToPathState, WeaponState, EV_DAMAGE, EV_DEATH,
};
use graphon_behavior::testutil::compile_core;
use graphon_behavior::testutil::{e, n, out_of, plan_of, tick_fake, FakeHost, FakeInput, IDLE};
use std::collections::BTreeMap;
use std::sync::Arc;

#[test]
fn registry_core_plus_domain_count() {
    let core = graphon_behavior::core_registry();
    assert_eq!(core.all().count(), 161, "состав реестра ядра");
    // Four new typed component-field variable nodes are core nodes, not
    // app-domain copies. Keep the exact count and ensure each ID is present.
    for id in [
        "get-var-entity",
        "set-var-entity",
        "get-var-str",
        "set-var-str",
    ] {
        assert!(core.get(id).is_some(), "отсутствует узел ядра {id}");
        assert!(
            bg_registry().get(id).is_some(),
            "отсутствует узел приложения {id}"
        );
    }

    let domain_count = [
        super::combat_defs(),
        super::nav_defs(),
        super::perception_defs(),
        super::group_defs(),
        super::ui_defs(),
        super::sequence_nodes::sequence_defs(),
        super::interaction_nodes::interaction_defs(),
        super::camera_nodes::camera_defs(),
        super::actor_nodes::actor_defs(),
        super::deformable_nodes::deformable_defs(),
        super::alife_nodes::alife_defs(),
        super::gameplay_nodes::gameplay_defs(),
        super::inventory_nodes::inventory_defs(),
    ]
    .iter()
    .map(Vec::len)
    .sum::<usize>();
    assert_eq!(
        bg_registry().all().count(),
        core.all().count() + domain_count,
        "доменные узлы зарегистрированы без перекрытий"
    );
}

/// Компиляция на ПОЛНОМ реестре app (ядро + домен): боевые/навигационные
/// виды не в core_registry.
fn compile_app(g: &BehaviorGraph) -> graphon_behavior::BgPlan {
    g.compile(&bg_registry()).unwrap()
}

fn plan_of_app(nodes: Vec<BgNode>, edges: Vec<BgEdge>) -> graphon_behavior::BgPlan {
    let mut g = BehaviorGraph::new("домен");
    g.nodes = nodes;
    g.edges = edges;
    compile_app(&g)
}

#[test]
fn combat_damage_posts_damage_and_death_with_default_hp_var() {
    // «var» НЕ в параметрах: каноника v2 опускает дефолт — деф обязан
    // подставить «hp» сам (мост-ловушка skip-if-default).
    let plan = plan_of_app(
        vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(2, "damage", 10.0, 0.0, &[]),
            n(
                3,
                "constant-scalar",
                20.0,
                0.0,
                &[("value", BgParamValue::F32(30.0))],
            ),
        ],
        vec![e(1, 0, 2, 0), e(3, 0, 2, 1)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.vars
        .insert(7, BTreeMap::from([("hp".to_string(), 40.0)]));
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.vars[&7]["hp"], 10.0, "урон 30 вычтен из «hp»");
    assert_eq!(
        host.posted,
        vec![BgEvent::new(
            EV_DAMAGE,
            7,
            7,
            [("amount", BgValue::F32(30.0))],
        )],
        "Damage при каждом попадании"
    );
    tick_fake(&mut host, 1.0 / 60.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.vars[&7]["hp"], 0.0, "10 − 30 → 0");
    assert!(
        matches!(&host.posted[2], ev if ev.name == EV_DEATH && ev.target == 7 && ev.sender == 7),
        "переход через 0 — Death после второго Damage"
    );
}

#[test]
fn combat_heal_and_set_health() {
    // Лечение: прибавка без событий шины.
    let plan = plan_of_app(
        vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(2, "heal", 10.0, 0.0, &[]),
            n(
                3,
                "constant-scalar",
                20.0,
                0.0,
                &[("value", BgParamValue::F32(10.0))],
            ),
        ],
        vec![e(1, 0, 2, 0), e(3, 0, 2, 1)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.vars
        .insert(7, BTreeMap::from([("hp".to_string(), 40.0)]));
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.vars[&7]["hp"], 50.0, "лечение прибавило");
    assert!(host.posted.is_empty(), "лечение без событий шины");

    // Задать здоровье 0 — смерть (killer 0 — среда).
    let plan = plan_of_app(
        vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(2, "set-health", 10.0, 0.0, &[]),
            n(
                3,
                "constant-scalar",
                20.0,
                0.0,
                &[("value", BgParamValue::F32(0.0))],
            ),
        ],
        vec![e(1, 0, 2, 0), e(3, 0, 2, 1)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.vars
        .insert(7, BTreeMap::from([("hp".to_string(), 40.0)]));
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.vars[&7]["hp"], 0.0);
    assert!(
        matches!(&host.posted[0], ev if ev.name == EV_DEATH && ev.target == 7 && ev.sender == 0),
        "прямой переход через 0 — Death от среды"
    );
}

#[test]
fn raycast_outputs_read_local_hit() {
    let plan = plan_of_app(
        vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(2, "raycast", 10.0, 0.0, &[]),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.ray = Some(BgRayHit {
        target: 500,
        dist: 12.5,
        point: glam::vec3(0.0, 0.0, -12.5),
        normal: glam::vec3(0.0, 0.0, 1.0),
    });
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(500));
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 2), BgValue::F32(12.5));
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 3),
        BgValue::Vec3([0.0, 0.0, -12.5])
    );
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 4),
        BgValue::Vec3([0.0, 0.0, 1.0])
    );
    // Мимо: скрэтч сброшен следующим тиком без попадания.
    host.ray = None;
    tick_fake(&mut host, 1.0 / 60.0, &IDLE, &plan, &mut rt);
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(0));
}

/// Две ноды Raycast в одном графе не перекрываются: результат каждой —
/// в local её ноды (общий слот давал бы второй ноде затирать первую).
#[test]
fn two_raycasts_keep_own_results() {
    let hit_a = BgRayHit {
        target: 500,
        dist: 12.5,
        point: glam::vec3(0.0, 0.0, -12.5),
        normal: glam::vec3(0.0, 0.0, 1.0),
    };
    let hit_b = BgRayHit {
        target: 700,
        dist: 3.0,
        point: glam::vec3(1.0, 0.0, -3.0),
        normal: glam::vec3(0.0, 1.0, 0.0),
    };
    let plan = plan_of_app(
        vec![
            // Луч A — однократно на старте; луч B — каждый тик.
            n(1, "on-start", 0.0, 0.0, &[]),
            n(2, "raycast", 10.0, 0.0, &[]),
            n(3, "on-update", 20.0, 0.0, &[]),
            n(4, "raycast", 30.0, 0.0, &[]),
        ],
        vec![e(1, 0, 2, 0), e(3, 0, 4, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.ray = Some(hit_a);
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    // Тик 2: перезапущен только on-update-луч — с другим ответом.
    host.ray = Some(hit_b);
    tick_fake(&mut host, 1.0 / 60.0, &IDLE, &plan, &mut rt);
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 1),
        BgValue::Entity(500),
        "луч A сохранил свой результат"
    );
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 2), BgValue::F32(12.5));
    assert_eq!(
        out_of(&plan, &mut rt, &host, 4, 1),
        BgValue::Entity(700),
        "луч B получил свой"
    );
    assert_eq!(out_of(&plan, &mut rt, &host, 4, 2), BgValue::F32(3.0));
}

/// Пустой ввод.

#[test]
fn weapon_full_cycle_fire_cooldown_autoreload() {
    let plan = plan_of_app(
        vec![
            n(
                1,
                "on-key",
                0.0,
                0.0,
                &[("action", BgParamValue::Str("огонь".into()))],
            ),
            n(
                2,
                "weapon",
                10.0,
                0.0,
                &[
                    ("damage", BgParamValue::F32(10.0)),
                    ("rpm", BgParamValue::F32(60.0)),
                    ("magazine", BgParamValue::F32(3.0)),
                    ("reserve", BgParamValue::F32(9.0)),
                    ("reload_time", BgParamValue::F32(1.0)),
                    ("spread_deg", BgParamValue::F32(0.0)),
                    ("tracer", BgParamValue::Bool(true)),
                    // fx.* и var опущены — дефолты дефа («hp», «Трейсер»…)
                ],
            ),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.ray = Some(BgRayHit {
        target: 500,
        dist: 10.0,
        point: glam::vec3(0.0, 0.0, -10.0),
        normal: glam::Vec3::Z,
    });
    host.vars
        .insert(500, BTreeMap::from([("hp".to_string(), 100.0)]));
    let fire = FakeInput {
        down: true,
        pressed: true,
    };

    // Выстрел 1 (t=0): магазин 3→2, урон, трейсер+вспышка, декаль.
    tick_fake(&mut host, 0.0, &fire, &plan, &mut rt);
    assert!(rt.payload_ref::<bool>(2).copied().unwrap_or(false));
    let st = rt.local_ref::<WeaponState>(2).unwrap();
    assert_eq!((st.in_mag, st.reserve), (2.0, 9.0));
    assert_eq!(host.vars[&500]["hp"], 90.0, "урон 10 по цели луча");
    assert_eq!(host.fx, 2, "трейсер и вспышка заспавнены");
    assert_eq!(host.decals, 1, "декаль попадания");
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 6), BgValue::F32(2.0));

    // Выстрел 2 сразу (t=1/60): кулдаун rpm=60 (1 c) не вышел.
    tick_fake(&mut host, 1.0 / 60.0, &fire, &plan, &mut rt);
    assert!(
        !rt.payload_ref::<bool>(2).copied().unwrap_or(false),
        "кулдаун"
    );
    let st = rt.local_ref::<WeaponState>(2).unwrap();
    assert_eq!((st.in_mag, st.reserve), (2.0, 9.0));

    // Дожимаем магазин (t=2, t=3); t=4 — пустой магазин сам стартует
    // перезарядку до t=5.
    tick_fake(&mut host, 2.0, &fire, &plan, &mut rt);
    tick_fake(&mut host, 3.0, &fire, &plan, &mut rt);
    tick_fake(&mut host, 4.0, &fire, &plan, &mut rt);
    let st = rt.local_ref::<WeaponState>(2).unwrap();
    assert_eq!((st.in_mag, st.reserve), (0.0, 9.0));
    assert!((st.reload_until - 5.0).abs() < 1e-4, "перезарядка до t=5");
    assert!(
        !rt.payload_ref::<bool>(2).copied().unwrap_or(false),
        "перезарядка — не выстрел"
    );

    // t=6: ленивое завершение перезарядки + выстрел (3 в магазин,
    // запас 9→6, затем −1).
    tick_fake(&mut host, 6.0, &fire, &plan, &mut rt);
    let st = rt.local_ref::<WeaponState>(2).unwrap();
    assert_eq!((st.in_mag, st.reserve), (2.0, 6.0), "дозарядка + выстрел");
    assert!(rt.payload_ref::<bool>(2).copied().unwrap_or(false));
}

#[test]
fn reload_starts_and_weapon_busy_during() {
    let plan = plan_of_app(
        vec![
            n(
                1,
                "on-key",
                0.0,
                0.0,
                &[("action", BgParamValue::Str("огонь".into()))],
            ),
            n(
                2,
                "weapon",
                10.0,
                0.0,
                &[
                    ("damage", BgParamValue::F32(1.0)),
                    ("rpm", BgParamValue::F32(600.0)),
                    ("magazine", BgParamValue::F32(3.0)),
                    ("reserve", BgParamValue::F32(9.0)),
                    ("reload_time", BgParamValue::F32(1.0)),
                    ("spread_deg", BgParamValue::F32(0.0)),
                    ("tracer", BgParamValue::Bool(false)),
                ],
            ),
            // Ручная перезарядка: on-start → delay 0.5 c → reload (пишет
            // в состояние ТОЙ ЖЕ weapon-ноды — поиск по виду в плане).
            n(3, "on-start", 20.0, 0.0, &[]),
            n(
                4,
                "delay",
                30.0,
                0.0,
                &[("seconds", BgParamValue::F32(0.5))],
            ),
            n(5, "reload", 40.0, 0.0, &[]),
        ],
        vec![e(1, 0, 2, 0), e(3, 0, 4, 0), e(4, 0, 5, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    let fire = FakeInput {
        down: true,
        pressed: true,
    };
    // Выстрел: магазин 3→2 (t=0).
    tick_fake(&mut host, 0.0, &fire, &plan, &mut rt);
    // t=0.5: delay созрел — reload стартует перезарядку до t=1.5.
    tick_fake(&mut host, 0.5, &fire, &plan, &mut rt);
    let st = rt.local_ref::<WeaponState>(2).unwrap();
    assert!((st.reload_until - 1.5).abs() < 1e-4, "старт перезарядки");
    // Во время перезарядки выстрела нет (t=1 < 1.5).
    tick_fake(&mut host, 1.0, &fire, &plan, &mut rt);
    assert!(
        !rt.payload_ref::<bool>(2).copied().unwrap_or(false),
        "перезарядка занята"
    );
    let st = rt.local_ref::<WeaponState>(2).unwrap();
    assert_eq!((st.in_mag, st.reserve), (2.0, 9.0));
    // После дозарядки (t=2 ≥ 1.5): магазин полон, запас 8, выстрел.
    tick_fake(&mut host, 2.0, &fire, &plan, &mut rt);
    let st = rt.local_ref::<WeaponState>(2).unwrap();
    assert_eq!((st.in_mag, st.reserve), (2.0, 8.0), "дозарядка → выстрел");
    assert!(rt.payload_ref::<bool>(2).copied().unwrap_or(false));
}

#[test]
fn chase_moves_then_attacks_with_cooldown() {
    let plan = plan_of_app(
        vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(
                2,
                "chase",
                10.0,
                0.0,
                &[
                    ("target_tag", BgParamValue::Str("enemy".into())),
                    ("speed", BgParamValue::F32(2.0)),
                    ("attack_range", BgParamValue::F32(1.0)),
                    ("attack_damage", BgParamValue::F32(5.0)),
                    ("attack_rate", BgParamValue::F32(1.0)),
                    ("radius", BgParamValue::F32(0.4)),
                    ("half_height", BgParamValue::F32(0.5)),
                ],
            ),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.positions.insert(7, glam::Vec3::ZERO);
    host.positions.insert(9, glam::vec3(5.0, 0.0, 0.0));
    host.tags.insert(9, vec!["enemy".to_string()]);
    host.vars
        .insert(9, BTreeMap::from([("hp".to_string(), 10.0)]));

    // Далеко: шаг к цели (капсула), урона нет.
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert!(host.journal_has("шаг:"), "движение к цели");
    assert!(host.posted.is_empty(), "вне радиуса урона нет");
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(9));
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 3), BgValue::Bool(true));
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 6), BgValue::Bool(false));

    // В радиусе: удар + кулдаун.
    host.positions.insert(9, glam::vec3(0.5, 0.0, 0.0));
    tick_fake(&mut host, 1.0 / 60.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.vars[&9]["hp"], 5.0, "удар 5 по «hp» цели");
    assert!(matches!(&host.posted[0], ev if ev.name == EV_DAMAGE && ev.target == 9));
    assert!(matches!(
        out_of(&plan, &mut rt, &host, 2, 2),
        BgValue::F32(v) if (v - (0.5 - 2.0 / 60.0)).abs() < 1e-5
    ));
    assert_eq!(out_of(&plan, &mut rt, &host, 2, 6), BgValue::Bool(true));
    assert!(matches!(
        out_of(&plan, &mut rt, &host, 2, 5),
        BgValue::F32(v) if v > 0.9
    ));

    // Кулдаун: следующий кадр — без второго удара.
    tick_fake(&mut host, 2.0 / 60.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.vars[&9]["hp"], 5.0, "кулдаун attack_rate");

    // Кулдаун вышел: второй удар → смерть цели.
    tick_fake(&mut host, 1.1, &IDLE, &plan, &mut rt);
    assert_eq!(host.vars[&9]["hp"], 0.0);
    assert!(matches!(
        &host.posted.last(),
        Some(ev) if ev.name == EV_DEATH && ev.target == 9
    ));
}

#[test]
fn ragdoll_reports_success() {
    let plan = plan_of_app(
        vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(2, "ragdoll", 10.0, 0.0, &[]),
        ],
        vec![e(1, 0, 2, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert!(
        host.journal_has("ragdoll:true@7"),
        "кукла включена (фейк даёт 1 тело)"
    );
}

#[test]
fn move_to_walks_path_and_reports() {
    // Путь есть: шагает до последней точки → «прибыл» (set-var done=1).
    let mut g = BehaviorGraph::new("домен");
    g.vars = vec![
        BgVar {
            name: "done".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "fail".into(),
            value: BgValue::F32(0.0),
        },
    ];
    g.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
        n(
            2,
            "move-to",
            10.0,
            0.0,
            &[
                ("radius", BgParamValue::F32(0.4)),
                ("half_height", BgParamValue::F32(0.5)),
                ("arrive", BgParamValue::F32(0.3)),
            ],
        ),
        n(
            3,
            "set-var",
            20.0,
            0.0,
            &[("var", BgParamValue::Str("done".into()))],
        ),
        n(
            4,
            "constant-scalar",
            25.0,
            0.0,
            &[("value", BgParamValue::F32(1.0))],
        ),
        n(
            5,
            "set-var",
            30.0,
            0.0,
            &[("var", BgParamValue::Str("fail".into()))],
        ),
        n(
            6,
            "constant-scalar",
            35.0,
            0.0,
            &[("value", BgParamValue::F32(1.0))],
        ),
    ];
    g.edges = vec![
        e(1, 0, 2, 0),
        e(2, 0, 3, 0), // «прибыл»
        e(4, 0, 3, 1), // значение 1
        e(2, 1, 5, 0), // «не удалось»
        e(6, 0, 5, 1), // значение 1
    ];
    let plan = compile_app(&g);
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.positions.insert(7, glam::Vec3::ZERO);
    host.nav = Some(vec![glam::Vec3::ZERO, glam::vec3(2.0, 0.0, 0.0)]);
    // Скорость — дефолт входа 1.0: шаг ~0.0167 м за тик, 2 м за ~130
    // тиков. Тикаем до ПЕРВОГО прибытия и останавливаемся: следующее
    // on-update перепланировало бы путь (состояние снова живо).
    let mut arrived_at = None;
    for i in 0..300 {
        tick_fake(&mut host, i as f32 / 60.0, &IDLE, &plan, &mut rt);
        if rt.vars[0] == BgValue::F32(1.0) {
            arrived_at = Some(i);
            break;
        }
    }
    let i = arrived_at.expect("«прибыл» дошёл до set-var");
    assert!(i < 290, "дошёл за разумное число тиков (тик {i})");
    assert_eq!(rt.vars[1], BgValue::F32(0.0), "«не удалось» не брался");
    assert!(!rt.local.contains_key(&2), "состояние пути снято");
    assert_eq!(
        out_of(&plan, &mut rt, &host, 2, 2),
        BgValue::Bool(false),
        "«идёт» — ложь сразу после прибытия"
    );

    // Пути нет: «не удалось» сразу.
    let mut g2 = BehaviorGraph::new("домен");
    g2.vars = vec![BgVar {
        name: "fail".into(),
        value: BgValue::F32(0.0),
    }];
    g2.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
        n(2, "move-to", 10.0, 0.0, &[]),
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
    g2.edges = vec![e(1, 0, 2, 0), e(2, 1, 3, 0), e(4, 0, 3, 1)];
    let plan2 = compile_app(&g2);
    let mut rt2 = BgRuntime::from_graph(&plan2.graph);
    let mut host2 = FakeHost::default();
    tick_fake(&mut host2, 0.0, &IDLE, &plan2, &mut rt2);
    assert_eq!(rt2.vars[0], BgValue::F32(1.0), "«не удалось» дошёл");
}

#[test]
fn move_to_pending_replan_does_not_arrive_at_old_target() {
    let mut g = BehaviorGraph::new("домен");
    g.vars = vec![
        BgVar {
            name: "done".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "goal".into(),
            value: BgValue::Vec3([1.0, 0.0, 0.0]),
        },
    ];
    g.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
        n(2, "move-to", 10.0, 0.0, &[]),
        n(
            3,
            "set-var",
            20.0,
            0.0,
            &[("var", BgParamValue::Str("done".into()))],
        ),
        n(
            4,
            "constant-scalar",
            30.0,
            0.0,
            &[("value", BgParamValue::F32(1.0))],
        ),
        n(
            5,
            "get-var-vec3",
            40.0,
            0.0,
            &[("var", BgParamValue::Str("goal".into()))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(2, 0, 3, 0), e(4, 0, 3, 1), e(5, 0, 2, 1)];
    let plan = compile_app(&g);
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.positions.insert(7, glam::Vec3::ZERO);
    host.nav_partial = Some((vec![glam::Vec3::ZERO, glam::vec3(1.0, 0.0, 0.0)], true));
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    rt.vars[1] = BgValue::Vec3([5.0, 0.0, 0.0]);
    host.nav_pending = usize::MAX;
    rt.local_mut::<MoveToPathState>(2).unwrap().last_plan = -100.0;
    for i in 1..100 {
        tick_fake(&mut host, i as f32 / 60.0, &IDLE, &plan, &mut rt);
    }
    assert_eq!(rt.vars[0], BgValue::F32(0.0), "старый конец — не прибытие");
    assert!(rt.local_ref::<MoveToPathState>(2).is_some());
    assert!(host.positions[&7].x < 1.01, "ждём новый путь у старой цели");

    // Даже Ready к старой цели не означает прибытие к актуальной.
    host.nav_pending = 0;
    host.nav_detailed = Some(graphon_behavior::BgDetailedNavPath {
        requested_to: glam::vec3(1.0, 0.0, 0.0),
        points: vec![glam::Vec3::ZERO, glam::vec3(1.0, 0.0, 0.0)],
        complete: true,
        traversals: Vec::new(),
    });
    host.positions.insert(7, glam::vec3(1.0, 0.0, 0.0));
    tick_fake(&mut host, 2.0, &IDLE, &plan, &mut rt);
    assert_eq!(rt.vars[0], BgValue::F32(0.0), "stale Ready — не прибытие");
    assert!(rt.local_ref::<MoveToPathState>(2).is_some());

    // Гейт не одноразовый: до следующего реплана старый конец по-прежнему
    // не является текущей целью.
    tick_fake(&mut host, 2.0 + 1.0 / 60.0, &IDLE, &plan, &mut rt);
    assert_eq!(rt.vars[0], BgValue::F32(0.0));
    assert!(rt.local_ref::<MoveToPathState>(2).is_some());
}

#[test]
fn chase_pending_replan_waits_instead_of_direct_lunge() {
    let plan = chase_plan();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = chase_host(glam::vec3(2.0, 0.0, 0.0));
    host.nav_partial = Some((vec![glam::Vec3::ZERO, glam::vec3(2.0, 0.0, 0.0)], true));
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);

    // Цель ушла дальше, новый путь постоянно Pending. Старый конец в 2 м
    // не должен превращаться в прямую добёжку к актуальной цели.
    host.positions.insert(9, glam::vec3(6.0, 0.0, 0.0));
    host.nav_pending = usize::MAX;
    rt.local_mut::<ChaseState>(2).unwrap().last_plan = -100.0;
    for i in 1..120 {
        tick_fake(&mut host, i as f32 / 60.0, &IDLE, &plan, &mut rt);
    }
    let pos = host.positions[&7];
    assert!(
        pos.x <= 2.05,
        "нет прямого рывка после старого конца: {pos:?}"
    );
    assert!(
        rt.local_ref::<ChaseState>(2)
            .and_then(|st| st.path.as_ref())
            .is_some(),
        "Pending сохраняет прежний путь до готового ответа"
    );

    host.nav_pending = 0;
    host.nav_detailed = Some(graphon_behavior::BgDetailedNavPath {
        requested_to: glam::vec3(2.0, 0.0, 0.0),
        points: vec![glam::Vec3::ZERO, glam::vec3(2.0, 0.0, 0.0)],
        complete: true,
        traversals: Vec::new(),
    });
    host.positions.insert(7, glam::vec3(2.0, 0.0, 0.0));
    tick_fake(&mut host, 3.0, &IDLE, &plan, &mut rt);
    assert!(
        rt.local_ref::<ChaseState>(2)
            .and_then(|st| st.path.as_ref())
            .is_some(),
        "stale Ready тоже не сбрасывает путь в прямую добёжку"
    );
    tick_fake(&mut host, 3.0 + 1.0 / 60.0, &IDLE, &plan, &mut rt);
    assert_eq!(
        host.positions[&7],
        glam::vec3(2.0, 0.0, 0.0),
        "следующий тик тоже не запускает прямую добёжку"
    );
    assert!(rt
        .local_ref::<ChaseState>(2)
        .and_then(|st| st.path.as_ref())
        .is_some());
}

// ─── P3: частичный путь, watchdog, расталкивание ────────────────────────

/// MoveTo → «не удалось» (порт 1) → fail = 1.
fn move_to_fail_plan() -> graphon_behavior::BgPlan {
    let mut g = BehaviorGraph::new("домен");
    g.vars = vec![BgVar {
        name: "fail".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
        n(2, "move-to", 10.0, 0.0, &[]),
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
    compile_app(&g)
}

#[test]
fn move_to_partial_path_approaches_then_reports_failure() {
    let plan = move_to_fail_plan();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.positions.insert(7, glam::Vec3::ZERO);
    // Цель недостижима: путь кончается в 1 м, complete=false.
    host.nav_partial = Some((vec![glam::Vec3::ZERO, glam::vec3(1.0, 0.0, 0.0)], false));
    let mut done_at = None;
    for i in 0..200 {
        tick_fake(&mut host, i as f32 / 60.0, &IDLE, &plan, &mut rt);
        if rt.vars[0] == BgValue::F32(1.0) {
            done_at = Some(i);
            break;
        }
    }
    assert!(done_at.is_some(), "частичный путь → «не удалось»");
    let p = host.positions[&7];
    assert!(p.x > 0.6, "агент приблизился к недостижимой цели: {p:?}");
    assert_eq!(host.nav_partial_calls, 1, "без лишних репланов");
    assert!(
        rt.local_ref::<MoveToPathState>(2).is_none(),
        "состояние пути снято"
    );
    assert!(
        rt.local_ref::<MoveToRetry>(2).is_some(),
        "маркер паузы ретрая после «не удалось»"
    );
}

#[test]
fn move_to_stuck_replans_then_reports_failure() {
    let plan = move_to_fail_plan();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.positions.insert(7, glam::Vec3::ZERO);
    host.nav_partial = Some((vec![glam::Vec3::ZERO, glam::vec3(5.0, 0.0, 0.0)], true));
    // Стена: контроллер не двигает позицию, watchdog должен репланить.
    host.move_blocked = true;
    let mut failed = false;
    for i in 0..400 {
        tick_fake(&mut host, i as f32 / 60.0, &IDLE, &plan, &mut rt);
        if rt.vars[0] == BgValue::F32(1.0) {
            failed = true;
            break;
        }
    }
    assert!(failed, "после N неудач — «не удалось», а не вечный шаг");
    assert!(
        host.nav_partial_calls >= 3,
        "watchdog перестроил путь перед сдачей (calls={})",
        host.nav_partial_calls
    );
    assert_eq!(host.positions[&7], glam::Vec3::ZERO, "стена не пройдена");
}

#[test]
fn chase_partial_path_does_not_push_into_wall() {
    let plan = chase_plan();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = chase_host(glam::vec3(10.0, 0.0, 0.0));
    // Частичный путь кончается в 3 м — цель всё ещё вне attack_range.
    host.nav_partial = Some((vec![glam::Vec3::ZERO, glam::vec3(3.0, 0.0, 0.0)], false));
    for i in 0..110 {
        tick_fake(&mut host, i as f32 / 60.0, &IDLE, &plan, &mut rt);
    }
    let p = host.positions[&7];
    assert!(p.x > 2.5, "дошёл до конца частичного пути: {p:?}");
    assert!(
        p.x <= 3.05,
        "не толкается сквозь стену за конец пути: {p:?}"
    );
    assert!(host.posted.is_empty(), "цель вне радиуса — без удара");
    assert_eq!(host.nav_partial_calls, 1, "до ретрая не перестраиваем");
}

// ─── Chase по навмешу (P0) ──────────────────────────────────────────────

fn chase_plan() -> graphon_behavior::BgPlan {
    plan_of_app(
        vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(
                2,
                "chase",
                10.0,
                0.0,
                &[
                    ("target_tag", BgParamValue::Str("enemy".into())),
                    ("speed", BgParamValue::F32(2.0)),
                    ("attack_range", BgParamValue::F32(1.0)),
                    ("attack_damage", BgParamValue::F32(5.0)),
                    ("attack_rate", BgParamValue::F32(1.0)),
                    ("radius", BgParamValue::F32(0.4)),
                    ("half_height", BgParamValue::F32(0.5)),
                ],
            ),
        ],
        vec![e(1, 0, 2, 0)],
    )
}

fn chase_host(target: glam::Vec3) -> FakeHost {
    let mut host = FakeHost::default();
    host.positions.insert(7, glam::Vec3::ZERO);
    host.positions.insert(9, target);
    host.tags.insert(9, vec!["enemy".to_string()]);
    host.vars
        .insert(9, BTreeMap::from([("hp".to_string(), 100.0)]));
    host
}

#[test]
fn chase_incompatible_capsule_warning_is_throttled() {
    let plan = chase_plan();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = chase_host(glam::vec3(10.0, 0.0, 0.0));
    host.capsule_supported = Some(false);
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    let first = rt.local_ref::<ChaseState>(2).unwrap();
    assert_eq!(first.nav_fails, 1);
    let retry_at = first.nav_retry_at;
    tick_fake(&mut host, 1.0 / 60.0, &IDLE, &plan, &mut rt);
    let second = rt.local_ref::<ChaseState>(2).unwrap();
    assert_eq!(
        second.nav_fails, 1,
        "пауза не наращивает ошибку каждый кадр"
    );
    assert_eq!(
        second.nav_retry_at, retry_at,
        "повтор не перезапускает backoff"
    );
    assert_eq!(host.positions[&7], glam::Vec3::ZERO);
}

#[test]
fn chase_follows_nav_path_around_corner() {
    let plan = chase_plan();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = chase_host(glam::vec3(0.0, 0.0, 5.0));
    // Как у настоящего nav_path, первый waypoint — поднятый старт
    // (совпадает с позицией); затем угол и цель.
    host.nav = Some(vec![
        glam::Vec3::ZERO,
        glam::vec3(5.0, 0.0, 0.0),
        glam::vec3(0.0, 0.0, 5.0),
    ]);

    // Тик 1: путь построен; точка под стартом пропущена в том же тике —
    // сразу шаг к первой недостигнутой, без траты кадра на смену idx.
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.nav_calls, 1, "путь запрошен один раз");
    let p = host.positions[&7];
    assert!(
        p.x > 0.0 && p.z.abs() < 1e-6,
        "шаг к первой недостигнутой точке сразу: {p:?}"
    );
    assert!(host.posted.is_empty(), "вне радиуса урона нет");

    // Тик 2: продолжаем вдоль первой ноги (+X), а не на цель.
    let p0 = p;
    tick_fake(&mut host, 1.0 / 60.0, &IDLE, &plan, &mut rt);
    let p = host.positions[&7];
    assert!(
        p.x > p0.x && p.z.abs() < 1e-6,
        "шаг по пути, а не по прямой: {p:?}"
    );
    assert!(host.posted.is_empty(), "ещё вне радиуса");

    // Идём до угла и дальше; удар — только в радиусе attack_range.
    let mut max_x: f32 = 0.0;
    let mut attacked = false;
    for i in 2..600 {
        tick_fake(&mut host, i as f32 / 60.0, &IDLE, &plan, &mut rt);
        let p = host.positions[&7];
        max_x = max_x.max(p.x);
        if !host.posted.is_empty() {
            let d = (p - glam::vec3(0.0, 0.0, 5.0)).length();
            assert!(d <= 1.0 + 1e-3, "удар только в радиусе (d={d})");
            attacked = true;
            break;
        }
    }
    assert!(attacked, "дошёл до цели и ударил");
    assert!(max_x > 4.0, "первая нога дошла до угла +X (max_x={max_x})");
    assert_eq!(host.nav_calls, 1, "цель не двигалась — реплана нет");
}

#[test]
fn chase_replans_when_target_moves() {
    let plan = chase_plan();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = chase_host(glam::vec3(0.0, 0.0, 5.0));
    host.nav = Some(vec![
        glam::Vec3::ZERO,
        glam::vec3(5.0, 0.0, 0.0),
        glam::vec3(0.0, 0.0, 5.0),
    ]);

    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.nav_calls, 1, "первый путь");

    // Цель сдвинулась >0.5 м сразу после плана — min replan interval
    // (0.1 c) ещё не вышел: A* в этом кадре не зовём.
    host.positions.insert(9, glam::vec3(0.0, 0.0, 6.0));
    tick_fake(&mut host, 1.0 / 60.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.nav_calls, 1, "min replan interval держит");

    // Интервал вышел — путь перестраивается по сдвигу цели.
    tick_fake(&mut host, 0.2, &IDLE, &plan, &mut rt);
    assert_eq!(host.nav_calls, 2, "сдвиг цели >0.5 м — реплан");

    // Без сдвига путь актуален — новых запросов нет.
    tick_fake(&mut host, 0.2 + 1.0 / 60.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.nav_calls, 2, "путь актуален");
}

#[test]
fn chase_falls_back_without_navmesh_and_throttles_retry() {
    let plan = chase_plan();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    // Цель далеко: за время проверки пауз агент до неё не дойдёт.
    let mut host = chase_host(glam::vec3(0.0, 0.0, 500.0));
    assert!(host.nav.is_none());

    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.nav_calls, 1, "навмеш спрошен один раз");
    let p = host.positions[&7];
    assert!(
        p.z > 0.0 && p.x.abs() < 1e-6,
        "без пути — прямая на цель: {p:?}"
    );
    assert!(host.journal_has("шаг:"), "движение есть");

    // Статичная недостижимая цель: A* не повторяется каждый кадр.
    for i in 1..20 {
        tick_fake(&mut host, i as f32 / 60.0, &IDLE, &plan, &mut rt);
    }
    assert_eq!(host.nav_calls, 1, "ретрай не чаще паузы");

    // Пауза ретрая вышла — один повторный запрос (backoff после второй
    // неудачи — ещё 2 c).
    tick_fake(&mut host, 1.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.nav_calls, 2, "ретрай по таймеру");

    // Цель сдвинулась >0.5 м, но пауза ретрая действует и на движущуюся
    // цель: до её конца A* не зовём.
    host.positions.insert(9, glam::vec3(0.0, 0.0, 500.6));
    tick_fake(&mut host, 1.01, &IDLE, &plan, &mut rt);
    assert_eq!(host.nav_calls, 2, "пауза ретрая для движущейся цели");
    tick_fake(&mut host, 3.01, &IDLE, &plan, &mut rt);
    assert_eq!(host.nav_calls, 3, "пауза вышла — ретрай по сдвигу");

    // Отсутствие навмеша — постоянный прямой fallback, а не шесть попыток
    // и вечная остановка после исчерпания backoff.
    let before = host.positions[&7];
    for i in 0..1200 {
        tick_fake(&mut host, 4.0 + i as f32 / 60.0, &IDLE, &plan, &mut rt);
    }
    assert!(
        host.positions[&7].z > before.z + 30.0,
        "без навмеша движение продолжается и после длинного backoff: {:?}",
        host.positions[&7]
    );
}

#[test]
fn chase_does_not_target_itself() {
    let plan = chase_plan();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = chase_host(glam::vec3(2.0, 0.0, 0.0));
    // Сами враги тоже носят enemy — Chase обязан пропустить себя.
    host.tags.insert(7, vec!["enemy".to_string()]);
    host.vars
        .insert(7, BTreeMap::from([("hp".to_string(), 10.0)]));

    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.vars[&7]["hp"], 10.0, "себе урона нет");
    let p = host.positions[&7];
    assert!(p.x > 0.0 && p.z.abs() < 1e-6, "идёт к другой цели: {p:?}");
}

#[test]
fn chase_local_save_round_trip_and_legacy() {
    let reg = bg_registry();
    let def = reg.get("chase").expect("деф chase");
    let node = n(2, "chase", 0.0, 0.0, &[]);
    let st = ChaseState {
        cooldown: 2.5,
        path: Some({
            let mut p = MoveToPathState::new(
                glam::vec3(0.0, 0.0, 5.0),
                vec![glam::Vec3::ZERO, glam::vec3(5.0, 0.0, 0.0)],
                true,
            );
            p.idx = 1;
            p
        }),
        ..Default::default()
    };
    let mut host = FakeHost::default();
    let value = def.save_local(&node, &st, &reg).expect("сейв Chase");
    let back = def
        .load_local(&node, value, &reg, &mut host)
        .expect("загрузка Chase");
    let back = back.downcast_ref::<ChaseState>().expect("ChaseState");
    assert_eq!(back.cooldown, 2.5);
    let p = back.path.as_ref().expect("путь сохранён");
    assert_eq!(p.target, glam::vec3(0.0, 0.0, 5.0));
    assert_eq!(
        p.waypoints,
        vec![glam::Vec3::ZERO, glam::vec3(5.0, 0.0, 0.0)]
    );
    assert_eq!(p.idx, 1);

    // Старый формат Э2 — голое число: local остаётся f32 (как ждут
    // сейв-тесты мира), первый тик мигрирует в ChaseState.
    let old = serde_yaml_ng::from_str::<serde_yaml_ng::Value>("3.5").unwrap();
    let back = def
        .load_local(&node, old, &reg, &mut host)
        .expect("старый сейв");
    assert_eq!(
        *back.downcast_ref::<f32>().expect("legacy f32"),
        3.5,
        "старый сейв — только кулдаун"
    );

    // Миграция при первом тике: кулдаун сохранён, путь строится заново.
    let plan = chase_plan();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    rt.local.insert(2, Box::new(3.5f32));
    let mut h2 = chase_host(glam::vec3(0.0, 0.0, 5.0));
    h2.nav = Some(vec![glam::Vec3::ZERO, glam::vec3(0.0, 0.0, 5.0)]);
    tick_fake(&mut h2, 0.0, &IDLE, &plan, &mut rt);
    let st = rt
        .local_ref::<ChaseState>(2)
        .expect("миграция в ChaseState");
    assert_eq!(st.cooldown, 3.5, "кулдаун старого сейва сохранён");
}

#[test]
fn broken_saved_path_is_dropped_not_panics() {
    // .gesave — редактируемый YAML: пустой путь/idx вне диапазона не
    // должны паниковать в Play на индексации waypoints.
    let reg = bg_registry();
    let chase = reg.get("chase").expect("деф chase");
    let move_to = reg.get("move-to").expect("деф move-to");
    let node = n(2, "chase", 0.0, 0.0, &[]);
    let mut host = FakeHost::default();
    for path in [
        "{target: [0.0, 0.0, 5.0], waypoints: [], idx: 0}",
        "{target: [0.0, 0.0, 5.0], waypoints: [[0.0, 0.0, 0.0]], idx: 5}",
    ] {
        let chase_text = format!("{{cooldown: 1.0, path: {path}}}");
        let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(&chase_text).unwrap();
        let back = chase
            .load_local(&node, value, &reg, &mut host)
            .expect("загрузка Chase терпима");
        let st = back.downcast_ref::<ChaseState>().expect("ChaseState");
        assert!(st.path.is_none(), "битый путь отброшен: {chase_text}");
        assert_eq!(st.cooldown, 1.0, "кулдаун сохранён");
        let move_value: serde_yaml_ng::Value = serde_yaml_ng::from_str(path).unwrap();
        assert!(
            move_to
                .load_local(&node, move_value, &reg, &mut host)
                .is_none(),
            "MoveTo не берёт битый путь: {path}"
        );
    }
}

// ─── Этап 1: self-health, waypoint-прогресс, LOD dt, Chase ──────────────

/// Граф с объявленной собственной «hp» и одним боевым узлом.
fn self_hp_plan(kind: &str, value: f32, hp: f32) -> graphon_behavior::BgPlan {
    let mut g = BehaviorGraph::new("self-hp");
    g.vars = vec![BgVar {
        name: "hp".into(),
        value: BgValue::F32(hp),
    }];
    g.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
        n(2, kind, 10.0, 0.0, &[]),
        n(
            3,
            "constant-scalar",
            20.0,
            0.0,
            &[("value", BgParamValue::F32(value))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)];
    compile_app(&g)
}

#[test]
fn self_damage_writes_own_runtime_var_and_posts_events() {
    let plan = self_hp_plan("damage", 30.0, 40.0);
    let mut rt = BgRuntime::from_graph(&plan.graph);
    // Хост без vars — как World в тике: свой рантайм вынут из play_bg.
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(rt.vars[0], BgValue::F32(10.0), "своя hp уменьшена напрямую");
    assert!(
        !host.vars.contains_key(&7),
        "через BgHost своя hp не писалась"
    );
    assert_eq!(
        host.posted,
        vec![BgEvent::new(
            EV_DAMAGE,
            7,
            7,
            [("amount", BgValue::F32(30.0))],
        )],
        "события шины сохранены"
    );

    tick_fake(&mut host, 1.0 / 60.0, &IDLE, &plan, &mut rt);
    assert_eq!(rt.vars[0], BgValue::F32(0.0));
    assert!(
        matches!(&host.posted[2], ev if ev.name == EV_DEATH && ev.target == 7 && ev.sender == 7),
        "переход через 0 — Death"
    );
}

#[test]
fn self_heal_and_set_health_write_own_runtime_var() {
    // Лечение себя: своя hp 40 → 50, событий нет.
    let plan = self_hp_plan("heal", 10.0, 40.0);
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(rt.vars[0], BgValue::F32(50.0));
    assert!(host.posted.is_empty(), "лечение без событий");

    // SetHealth себя в 0: смерть от среды, hp в своём рантайме.
    let plan = self_hp_plan("set-health", 0.0, 40.0);
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(rt.vars[0], BgValue::F32(0.0));
    assert!(
        matches!(&host.posted[0], ev if ev.name == EV_DEATH && ev.target == 7 && ev.sender == 0),
        "прямой переход через 0 — Death от среды"
    );
}

#[test]
fn path_step_skips_reached_waypoints_without_spending_ticks() {
    // Точка под стартом и следующая уже в радиусе arrive — за один step
    // пропускаются обе, шаг сразу к первой недостигнутой.
    let mut st = MoveToPathState::new(
        glam::vec3(8.0, 0.0, 0.0),
        vec![
            glam::Vec3::ZERO,
            glam::vec3(0.2, 0.0, 0.0),
            glam::vec3(8.0, 0.0, 0.0),
        ],
        true,
    );
    let ps = st.step(glam::vec3(0.1, 0.0, 0.0), 0.3, 2.0, 0.5);
    assert_eq!(st.idx, 2, "все достигнутые точки пропущены в этом тике");
    let step = ps.step.expect("шаг к первой недостигнутой");
    assert!(step.x > 0.0 && step.z.abs() < 1e-6, "{step:?}");
    assert!((step.length() - 1.0).abs() < 1e-5, "dt=0.5 при 2 м/с");
    assert!(!ps.arrived);

    // Последняя точка уже в радиусе — прибытие в том же step.
    let mut st = MoveToPathState::new(
        glam::vec3(4.0, 0.0, 0.0),
        vec![glam::vec3(3.8, 0.0, 0.0), glam::vec3(4.0, 0.0, 0.0)],
        true,
    );
    let ps = st.step(glam::vec3(3.9, 0.0, 0.0), 0.3, 2.0, 1.0);
    assert!(ps.arrived && ps.step.is_none(), "прибытие без лишнего тика");
}

#[test]
fn path_step_large_lod_dt_moves_full_distance() {
    for dt in [0.5, 1.0] {
        let mut st = MoveToPathState::new(
            glam::vec3(10.0, 0.0, 0.0),
            vec![glam::Vec3::ZERO, glam::vec3(10.0, 0.0, 0.0)],
            true,
        );
        let ps = st.step(glam::Vec3::ZERO, 0.3, 2.0, dt);
        let step = ps.step.expect("шаг");
        assert!(
            (step.length() - 2.0 * dt).abs() < 1e-5,
            "накопленный dt={dt}: пройдено {:?}",
            step.length()
        );
        assert_eq!(st.idx, 1);
        assert!(!ps.arrived);
    }

    // Остаток до waypoint меньше speed*dt: шаг урезан до d — без
    // проскока и орбиты; следующий тик — прибытие.
    let mut st = MoveToPathState::new(
        glam::vec3(1.0, 0.0, 0.0),
        vec![glam::Vec3::ZERO, glam::vec3(1.0, 0.0, 0.0)],
        true,
    );
    let ps = st.step(glam::Vec3::ZERO, 0.3, 2.0, 1.0);
    let step = ps.step.expect("шаг");
    assert!(
        (step.length() - 1.0).abs() < 1e-5,
        "шаг не больше остатка: {:?}",
        step.length()
    );
    assert!(!ps.arrived);
    let ps = st.step(glam::vec3(1.0, 0.0, 0.0), 0.3, 2.0, 1.0);
    assert!(ps.arrived && ps.step.is_none(), "LOD-прибытие без орбиты");
}

/// Chase с явным entity-входом «цель».
fn chase_explicit_plan(target: u64) -> graphon_behavior::BgPlan {
    plan_of_app(
        vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(
                2,
                "chase",
                10.0,
                0.0,
                &[
                    ("target_tag", BgParamValue::Str("enemy".into())),
                    ("speed", BgParamValue::F32(2.0)),
                    ("attack_range", BgParamValue::F32(1.0)),
                    ("attack_damage", BgParamValue::F32(5.0)),
                    ("attack_rate", BgParamValue::F32(1.0)),
                    ("radius", BgParamValue::F32(0.4)),
                    ("half_height", BgParamValue::F32(0.5)),
                ],
            ),
            n(
                3,
                "constant-entity",
                20.0,
                0.0,
                &[("value", BgParamValue::Int(target as i64))],
            ),
        ],
        vec![e(1, 0, 2, 0), e(3, 0, 2, 1)],
    )
}

#[test]
fn chase_explicit_target_overrides_tag_search() {
    let plan = chase_explicit_plan(11);
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = chase_host(glam::vec3(5.0, 0.0, 0.0));
    // Явная цель без вражеского тега, ближе теговой — бьёт её.
    host.positions.insert(11, glam::vec3(0.5, 0.0, 0.0));
    host.vars
        .insert(11, BTreeMap::from([("hp".to_string(), 100.0)]));
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.vars[&11]["hp"], 95.0, "удар по явной цели");
    assert_eq!(host.vars[&9]["hp"], 100.0, "теговая цель не тронута");

    // Мёртвая явная цель — нет ни удара, ни автопоиска.
    host.vars
        .get_mut(&11)
        .unwrap()
        .insert("hp".to_string(), 0.0);
    let before = host.vars[&9]["hp"];
    tick_fake(&mut host, 1.1, &IDLE, &plan, &mut rt);
    assert_eq!(host.vars[&9]["hp"], before, "мёртвая явная цель — стоп");
}

#[test]
fn chase_require_los_blocks_attack_through_wall() {
    let plan = chase_plan();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = chase_host(glam::vec3(0.5, 0.0, 0.0));
    // Луч упирается в чужую сущность (стена) — удара нет.
    host.ray = Some(BgRayHit {
        target: 77,
        dist: 0.2,
        point: glam::vec3(0.2, 0.0, 0.0),
        normal: glam::Vec3::X,
    });
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.vars[&9]["hp"], 100.0, "за стеной не бьём");
    assert!(host.posted.is_empty());
    assert!(host.ray_calls > 0, "видимость проверялась лучом");

    // Луч видит цель — удар проходит.
    host.ray = Some(BgRayHit {
        target: 9,
        dist: 0.5,
        point: glam::vec3(0.5, 0.0, 0.0),
        normal: glam::Vec3::X,
    });
    tick_fake(&mut host, 1.0 / 60.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.vars[&9]["hp"], 95.0, "видимая цель уязвима");
}

#[test]
fn chase_skips_dead_target_by_alive_var() {
    let plan = chase_plan();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = chase_host(glam::vec3(0.5, 0.0, 0.0));
    host.vars.get_mut(&9).unwrap().insert("hp".to_string(), 0.0);
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert!(host.posted.is_empty(), "мёртвую цель не бьём");
    assert_eq!(host.positions[&7], glam::Vec3::ZERO, "и не идём к ней");
}

#[test]
fn move_to_failure_has_retry_cooldown() {
    let plan = move_to_fail_plan();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.positions.insert(7, glam::Vec3::ZERO);
    // Навмеша нет: первая же попытка — «не удалось» + пауза.
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(rt.vars[0], BgValue::F32(1.0));
    assert_eq!(host.nav_partial_calls, 1);
    assert!(rt.local_ref::<MoveToRetry>(2).is_some(), "маркер паузы");
    for i in 1..20 {
        tick_fake(&mut host, i as f32 / 60.0, &IDLE, &plan, &mut rt);
    }
    assert_eq!(host.nav_partial_calls, 1, "в паузе A* не зовём");
    tick_fake(&mut host, 0.6, &IDLE, &plan, &mut rt);
    assert_eq!(host.nav_partial_calls, 2, "пауза вышла — одна повторная");
}

#[test]
fn chase_limits_endless_nav_retries_until_target_moves() {
    let plan = chase_plan();
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = chase_host(glam::vec3(0.0, 0.0, 5.0));
    // Нет навмеша и движение заблокировано: цель статична и далека.
    host.move_blocked = true;
    for i in 0..600 {
        tick_fake(&mut host, i as f32 / 60.0, &IDLE, &plan, &mut rt);
    }
    assert!(
        host.nav_calls >= 2 && host.nav_calls <= 6,
        "A* ограничен, а не каждый кадр: {}",
        host.nav_calls
    );

    // Цель сдвинулась; пауза ретрая уже вышла — попытка возобновляется.
    host.positions.insert(9, glam::vec3(0.0, 0.0, 5.6));
    let before = host.nav_calls;
    tick_fake(&mut host, 11.01, &IDLE, &plan, &mut rt);
    assert_eq!(host.nav_calls, before + 1, "сдвиг цели — новая попытка");
}

#[test]
fn move_to_new_target_cancels_retry_pause() {
    let mut g = BehaviorGraph::new("move-retry");
    g.vars = vec![
        BgVar {
            name: "dest".into(),
            value: BgValue::Vec3([1.0, 0.0, 0.0]),
        },
        BgVar {
            name: "fail".into(),
            value: BgValue::F32(0.0),
        },
    ];
    g.nodes = vec![
        n(1, "on-update", 0.0, 0.0, &[]),
        n(2, "move-to", 10.0, 0.0, &[]),
        n(
            3,
            "get-var-vec3",
            15.0,
            0.0,
            &[("var", BgParamValue::Str("dest".into()))],
        ),
        n(
            4,
            "set-var",
            20.0,
            0.0,
            &[("var", BgParamValue::Str("fail".into()))],
        ),
        n(
            5,
            "constant-scalar",
            30.0,
            0.0,
            &[("value", BgParamValue::F32(1.0))],
        ),
    ];
    g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(2, 1, 4, 0), e(5, 0, 4, 1)];
    let plan = compile_app(&g);
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let mut host = FakeHost::default();
    host.positions.insert(7, glam::Vec3::ZERO);

    // Навмеша нет: цель A — «не удалось» и пауза.
    tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.nav_partial_calls, 1);
    tick_fake(&mut host, 0.1, &IDLE, &plan, &mut rt);
    assert_eq!(host.nav_partial_calls, 1, "та же цель — пауза держит");

    // Новая цель отменяет чужую паузу: A* зовётся сразу.
    rt.vars[0] = BgValue::Vec3([5.0, 0.0, 0.0]);
    tick_fake(&mut host, 0.2, &IDLE, &plan, &mut rt);
    assert_eq!(host.nav_partial_calls, 2, "новая цель — без паузы");
}

#[test]
fn move_to_partial_save_keeps_complete_false() {
    let reg = bg_registry();
    let def = reg.get("move-to").expect("деф move-to");
    let node = n(2, "move-to", 0.0, 0.0, &[]);
    let mut st = MoveToPathState::new(
        glam::vec3(5.0, 0.0, 0.0),
        vec![glam::Vec3::ZERO, glam::vec3(2.0, 0.0, 0.0)],
        false,
    );
    // Проверяем чтение старого сейва с курсором на первой точке.
    st.idx = 0;
    let mut host = FakeHost::default();
    let value = def.save_local(&node, &st, &reg).expect("сейв MoveTo");
    let back = def
        .load_local(&node, value, &reg, &mut host)
        .expect("загрузка MoveTo");
    let back = back
        .downcast_ref::<MoveToPathState>()
        .expect("MoveToPathState");
    assert!(!back.complete, "complete=false пережил сейв");
    assert_eq!(back.target, glam::vec3(5.0, 0.0, 0.0));
    assert_eq!(back.waypoints.len(), 2);
    assert_eq!(back.idx, 0);
}
