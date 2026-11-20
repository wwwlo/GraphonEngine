//! Доменные тесты (бой/навигация): дефы живут в graphon_app, тикают на
//! фейковом хосте ядра (graphon_behavior::testutil::FakeHost).

use crate::behavior_graph::{
    bg_registry, BehaviorGraph, BgEdge, BgEvent, BgNode, BgParamValue, BgRayHit, BgRuntime,
    BgValue, BgVar, WeaponState, EV_DAMAGE, EV_DEATH,
};
use graphon_behavior::testutil::compile_core;
use graphon_behavior::testutil::{e, n, out_of, plan_of, tick_fake, FakeHost, FakeInput, IDLE};
use std::collections::BTreeMap;
use std::sync::Arc;

#[test]
fn registry_core_plus_domain_count() {
    // Ядро 104 (64 generic+поток, 11 мир-чтений + entity-var, 4 звук,
    // 21 анимация, RunGraph, set-entity-var, load-scene Б6, quit-app,
    // list-saves) + домен app 27 (8 боевых + MoveTo + 18 UI: set/get
    // текст/число/флаг, set видимость/цвет, пункты списка, on-ui-change,
    // on-ui-click, play/stop анимации, set-cursor, cursor-captured).
    assert_eq!(bg_registry().all().count(), 131, "состав реестра app");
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

    // В радиусе: удар + кулдаун.
    host.positions.insert(9, glam::vec3(0.5, 0.0, 0.0));
    tick_fake(&mut host, 1.0 / 60.0, &IDLE, &plan, &mut rt);
    assert_eq!(host.vars[&9]["hp"], 5.0, "удар 5 по «hp» цели");
    assert!(matches!(&host.posted[0], ev if ev.name == EV_DAMAGE && ev.target == 9));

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
