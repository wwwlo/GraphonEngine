//! Отряды для ИИ: групповой blackboard (переменные по тегу группы) и
//! занятие слотов вокруг цели. Домен app — хранилище за методами
//! [`graphon_behavior::BgHost`] (мир Play / фейк в тестах).

use glam::Vec3;
use graphon_behavior::cx::{own_or, EvalCx, ExecCx};
use graphon_behavior::model::{
    data_in, data_out, exec_port, BgNode, BgParamDefault, BgParamOptions, BgParamSpec, BgParamType,
    BgPort, BgType, BgValue,
};
use graphon_behavior::registry::{BgNodeCategory, BgNodeDef};

// ─── Групповые переменные ────────────────────────────────────────────────

const GROUP_GET_F32_OUT: &[BgPort] = &[data_out("значение", BgType::F32)];
const GROUP_GET_ENTITY_OUT: &[BgPort] = &[
    data_out("значение", BgType::Entity),
    data_out("есть", BgType::Bool),
];
const GROUP_SET_IN: &[BgPort] = &[exec_port("пуск"), data_in("значение", BgValue::F32(0.0))];
const GROUP_SET_ENTITY_IN: &[BgPort] =
    &[exec_port("пуск"), data_in("значение", BgValue::Entity(0))];
const GROUP_SET_OUT: &[BgPort] = &[exec_port("далее")];

/// Параметры групповой переменной: тег группы + ключ.
fn group_params() -> &'static [BgParamSpec] {
    const P: &[BgParamSpec] = &[
        BgParamSpec::required_with_options("tag", BgParamType::Str, BgParamOptions::SRC_TAGS)
            .with_label("группа")
            .with_hint("тег отряда: переменную видят все сущности с этим тегом"),
        BgParamSpec::required("var", BgParamType::Str).with_label("ключ"),
    ];
    P
}

/// Групповая f32-переменная: «тревога», номер волны, общий счётчик.
pub struct GetGroupVar;

impl BgNodeDef for GetGroupVar {
    fn kind_id(&self) -> &'static str {
        "get-group-var"
    }
    fn title(&self) -> &'static str {
        "Отряд: перем."
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        &[]
    }
    fn outputs(&self) -> &'static [BgPort] {
        GROUP_GET_F32_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        group_params()
    }
    fn eval_out(&self, node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        Some(
            match cx
                .host
                .group_var(node.param_str("tag"), node.param_str("var"))
            {
                Some(v @ BgValue::F32(_)) => v,
                _ => BgValue::F32(0.0),
            },
        )
    }
}

/// Запись групповой f32-переменной (видна всем графам тега).
pub struct SetGroupVar;

impl BgNodeDef for SetGroupVar {
    fn kind_id(&self) -> &'static str {
        "set-group-var"
    }
    fn title(&self) -> &'static str {
        "Отряд: перем. ←"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        GROUP_SET_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        GROUP_SET_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        group_params()
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let value = cx.eval_in_f32(1);
        cx.host.set_group_var(
            node.param_str("tag"),
            node.param_str("var"),
            BgValue::F32(value),
        );
        cx.next();
    }
}

/// Групповая переменная-сущность: общая цель отряда.
pub struct GetGroupEntity;

impl BgNodeDef for GetGroupEntity {
    fn kind_id(&self) -> &'static str {
        "get-group-entity"
    }
    fn title(&self) -> &'static str {
        "Отряд: цель"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        &[]
    }
    fn outputs(&self) -> &'static [BgPort] {
        GROUP_GET_ENTITY_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        group_params()
    }
    fn eval_out(&self, node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let value = cx
            .host
            .group_var(node.param_str("tag"), node.param_str("var"));
        // Удалённая/выключенная сущность не возвращается как живая цель:
        // потребители через own_or не должны стрелять/идти к пустоте.
        let value = match value {
            Some(BgValue::Entity(id)) if id != 0 && !cx.host.entity_targetable(id) => {
                Some(BgValue::Entity(0))
            }
            other => other,
        };
        Some(match (port, value) {
            (0, Some(v @ BgValue::Entity(_))) => v,
            // Порт «есть»: 0 у потребителей (own_or) означает свою
            // сущность — граф должен уметь отличить «цель не назначена».
            (1, Some(BgValue::Entity(id))) => BgValue::Bool(id != 0),
            (1, _) => BgValue::Bool(false),
            _ => BgValue::Entity(0),
        })
    }
}

/// Запись групповой переменной-сущности: 0 — «цели нет» (потребители
/// через `own_or` трактуют 0 как свою сущность; проверяйте выход «есть»
/// у `get-group-entity`).
pub struct SetGroupEntity;

impl BgNodeDef for SetGroupEntity {
    fn kind_id(&self) -> &'static str {
        "set-group-entity"
    }
    fn title(&self) -> &'static str {
        "Отряд: цель ←"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        GROUP_SET_ENTITY_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        GROUP_SET_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        group_params()
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let value = cx.eval_in_entity(1);
        cx.host.set_group_var(
            node.param_str("tag"),
            node.param_str("var"),
            BgValue::Entity(value),
        );
        cx.next();
    }
}

// ─── Слоты вокруг цели ───────────────────────────────────────────────────

const CLAIM_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("цель", BgValue::Entity(0)),
    data_in("слотов", BgValue::F32(4.0)),
    data_in("радиус", BgValue::F32(2.0)),
];
const CLAIM_OUT: &[BgPort] = &[
    exec_port("далее"),
    data_out("позиция", BgType::Vec3),
    data_out("получил", BgType::Bool),
];

/// Результат последней заявки: data-выходы читают до следующего пуска.
#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
struct ClaimSlotState {
    #[serde(default)]
    pos: [f32; 3],
    #[serde(default)]
    ok: bool,
}

/// Занять слот в кольце вокруг цели: агенты не сбегаются в одну точку.
/// Тот же агент при повторном вызове сохраняет слот (без дёрганья).
pub struct ClaimSlot;

impl BgNodeDef for ClaimSlot {
    fn kind_id(&self) -> &'static str {
        "claim-slot"
    }
    fn title(&self) -> &'static str {
        "Занять слот"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Combat
    }
    fn inputs(&self) -> &'static [BgPort] {
        CLAIM_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        CLAIM_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] =
            &[
                BgParamSpec::with_default("ttl", BgParamType::F32, BgParamDefault::F32(2.0))
                    .with_label("TTL")
                    .with_range(0.0, 30.0)
                    .with_hint("секунд без повторной заявки до освобождения слота"),
            ];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let target = own_or(cx.self_id, cx.eval_in_entity(1));
        // 0 слотов — «слота нет»: нормализацию решает claim_slot_in.
        let slots = cx.eval_in_f32(2).round().max(0.0) as u32;
        let radius = cx.eval_in_f32(3).max(0.0);
        let raw_ttl = node.param_f32("ttl", 2.0).max(0.0);
        // Frame-граф с ручным или дистанционным LOD тикается реже TTL:
        // заявка, протухшая между тиками, отдавала бы слот соседям. dt здесь —
        // фактический накопленный период тика, включая lod_interval. Fixed
        // тикает каждый кадр физики и не растягивается. ttl=0 — прежняя
        // семантика «на этот тик».
        let ttl = if raw_ttl > 0.0 && cx.plan.schedule == graphon_behavior::BgSchedule::Frame {
            raw_ttl.max(cx.plan.tick_interval.max(0.0).max(cx.frame.dt) * 1.5)
        } else {
            raw_ttl
        };
        let state = match cx.host.claim_slot(target, slots, radius, ttl, cx.self_id) {
            Some(pos) => ClaimSlotState {
                pos: pos.to_array(),
                ok: true,
            },
            None => ClaimSlotState::default(),
        };
        cx.rt.local_set(node.id, state);
        cx.next();
    }
    // Сейв-хуки (Э2): последняя позиция слота переживает загрузку.
    fn save_local(
        &self,
        _node: &BgNode,
        local: &dyn std::any::Any,
        _reg: &graphon_behavior::BgNodeRegistry,
    ) -> Option<serde_yaml_ng::Value> {
        let st = local.downcast_ref::<ClaimSlotState>()?;
        serde_yaml_ng::to_value(st).ok()
    }
    fn load_local(
        &self,
        _node: &BgNode,
        value: serde_yaml_ng::Value,
        _reg: &graphon_behavior::BgNodeRegistry,
        _host: &mut dyn graphon_behavior::BgHost,
    ) -> Option<Box<dyn std::any::Any + Send>> {
        let st: ClaimSlotState = serde_yaml_ng::from_value(value).ok()?;
        Some(Box::new(st))
    }
    fn eval_out(&self, node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let st = cx
            .rt
            .local_ref::<ClaimSlotState>(node.id)
            .copied()
            .unwrap_or_default();
        Some(match port {
            1 => BgValue::Vec3(st.pos),
            2 => BgValue::Bool(st.ok),
            _ => BgValue::Bool(false),
        })
    }
}

/// Дефы отрядов (домен app).
pub fn group_defs() -> Vec<std::sync::Arc<dyn BgNodeDef>> {
    vec![
        std::sync::Arc::new(GetGroupVar),
        std::sync::Arc::new(SetGroupVar),
        std::sync::Arc::new(GetGroupEntity),
        std::sync::Arc::new(SetGroupEntity),
        std::sync::Arc::new(ClaimSlot),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::behavior_graph::{bg_registry, BehaviorGraph, BgParamValue, BgRuntime};
    use graphon_behavior::testutil::{e, n, out_of, tick_fake, FakeHost, IDLE};
    use graphon_behavior::BgHost;

    const SELF: u64 = 7;

    fn app_plan(
        nodes: Vec<BgNode>,
        edges: Vec<graphon_behavior::BgEdge>,
    ) -> graphon_behavior::BgPlan {
        let mut g = BehaviorGraph::new("отряды");
        g.nodes = nodes;
        g.edges = edges;
        g.compile(&bg_registry()).unwrap()
    }

    fn run(host: &mut FakeHost, plan: &graphon_behavior::BgPlan) -> BgRuntime {
        let mut rt = BgRuntime::from_graph(&plan.graph);
        tick_fake(host, 0.0, &IDLE, plan, &mut rt);
        rt
    }

    /// Граф с tick_interval (AI-LOD): TTL слота должен перекрывать пропуски.
    fn app_plan_interval(
        nodes: Vec<BgNode>,
        edges: Vec<graphon_behavior::BgEdge>,
        interval: f32,
    ) -> graphon_behavior::BgPlan {
        let mut g = BehaviorGraph::new("отряды");
        g.tick_interval = interval;
        g.nodes = nodes;
        g.edges = edges;
        g.compile(&bg_registry()).unwrap()
    }

    #[test]
    fn set_and_get_group_var_shared_by_tag() {
        // Агент 7 пишет alert=1 в группу «enemy»; читает любой граф тега.
        let plan = app_plan(
            vec![
                n(1, "on-update", 0.0, 0.0, &[]),
                n(
                    2,
                    "set-group-var",
                    10.0,
                    0.0,
                    &[
                        ("tag", BgParamValue::Str("enemy".into())),
                        ("var", BgParamValue::Str("alert".into())),
                    ],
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
                    "get-group-var",
                    30.0,
                    0.0,
                    &[
                        ("tag", BgParamValue::Str("enemy".into())),
                        ("var", BgParamValue::Str("alert".into())),
                    ],
                ),
            ],
            vec![e(1, 0, 2, 0), e(3, 0, 2, 1)],
        );
        let mut host = FakeHost::default();
        host.group_vars
            .insert(("enemy".into(), "alert".into()), BgValue::F32(1.0));
        let mut rt = run(&mut host, &plan);
        assert_eq!(
            out_of(&plan, &mut rt, &host, 4, 0),
            BgValue::F32(1.0),
            "групповая переменная видна всем графам тега"
        );

        // Запись нодой обновляет групповое хранилище хоста.
        let plan2 = app_plan(
            vec![
                n(1, "on-update", 0.0, 0.0, &[]),
                n(
                    2,
                    "set-group-var",
                    10.0,
                    0.0,
                    &[
                        ("tag", BgParamValue::Str("enemy".into())),
                        ("var", BgParamValue::Str("wave".into())),
                    ],
                ),
                n(
                    3,
                    "constant-scalar",
                    20.0,
                    0.0,
                    &[("value", BgParamValue::F32(3.0))],
                ),
            ],
            vec![e(1, 0, 2, 0), e(3, 0, 2, 1)],
        );
        let _ = run(&mut host, &plan2);
        assert_eq!(
            host.group_vars
                .get(&("enemy".into(), "wave".into()))
                .cloned(),
            Some(BgValue::F32(3.0))
        );
    }

    #[test]
    fn group_entity_target_round_trip() {
        let plan = app_plan(
            vec![
                n(1, "on-update", 0.0, 0.0, &[]),
                n(
                    2,
                    "set-group-entity",
                    10.0,
                    0.0,
                    &[
                        ("tag", BgParamValue::Str("enemy".into())),
                        ("var", BgParamValue::Str("target".into())),
                    ],
                ),
                n(
                    3,
                    "constant-entity",
                    20.0,
                    0.0,
                    &[("value", BgParamValue::Int(42))],
                ),
                n(
                    4,
                    "get-group-entity",
                    30.0,
                    0.0,
                    &[
                        ("tag", BgParamValue::Str("enemy".into())),
                        ("var", BgParamValue::Str("target".into())),
                    ],
                ),
            ],
            vec![e(1, 0, 2, 0), e(3, 0, 2, 1)],
        );
        let mut host = FakeHost::default();
        let mut rt = run(&mut host, &plan);
        assert_eq!(
            out_of(&plan, &mut rt, &host, 4, 0),
            BgValue::Entity(42),
            "общая цель отряда"
        );
        assert_eq!(out_of(&plan, &mut rt, &host, 4, 1), BgValue::Bool(true));
        // Цель не назначена: значение 0, «есть» — false (иначе потребители
        // через own_or стреляли бы в себя).
        host.group_vars.clear();
        assert_eq!(out_of(&plan, &mut rt, &host, 4, 0), BgValue::Entity(0));
        assert_eq!(out_of(&plan, &mut rt, &host, 4, 1), BgValue::Bool(false));
    }

    #[test]
    fn claim_slot_returns_ring_position_and_keeps_own_slot() {
        let plan = app_plan(
            vec![
                n(1, "on-update", 0.0, 0.0, &[]),
                n(
                    2,
                    "claim-slot",
                    10.0,
                    0.0,
                    &[("ttl", BgParamValue::F32(5.0))],
                ),
                n(
                    3,
                    "constant-entity",
                    20.0,
                    0.0,
                    &[("value", BgParamValue::Int(100))],
                ),
            ],
            vec![e(1, 0, 2, 0), e(3, 0, 2, 1)],
        );
        let mut host = FakeHost::default();
        host.positions.insert(100, Vec3::ZERO);
        let mut rt = BgRuntime::from_graph(&plan.graph);
        tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
        let first = out_of(&plan, &mut rt, &host, 2, 1);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 2), BgValue::Bool(true));
        assert_eq!(first, BgValue::Vec3([2.0, 0.0, 0.0]), "слот на радиусе 2");

        // Повторная заявка того же агента — тот же слот.
        tick_fake(&mut host, 1.0, &IDLE, &plan, &mut rt);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), first);
        assert_eq!(host.slots.get(&100).map(Vec::len), Some(1));
    }

    #[test]
    fn claim_slot_ring_exhaustion_and_ttl_release() {
        let mut host = FakeHost::default();
        host.positions.insert(100, Vec3::ZERO);
        // Два слота: агенты 7 и 8 занимают разные точки.
        let a = host.claim_slot(100, 2, 3.0, 1.0, 7).expect("слот 7");
        let b = host.claim_slot(100, 2, 3.0, 1.0, 8).expect("слот 8");
        assert_ne!(a, b, "агенты получают разные слоты");
        assert!((a - Vec3::new(3.0, 0.0, 0.0)).length() < 1e-4);
        assert!((b - Vec3::new(-3.0, 0.0, 0.0)).length() < 1e-4);
        // Третий агент — мест нет; 0 слотов — слотов нет вообще.
        assert_eq!(host.claim_slot(100, 2, 3.0, 1.0, 9), None);
        assert_eq!(host.claim_slot(100, 0, 3.0, 1.0, 9), None);
        // TTL=0 не схлопывает заявки одного тика в один слот.
        let mut zero = FakeHost::default();
        zero.positions.insert(100, Vec3::ZERO);
        let z1 = zero.claim_slot(100, 2, 3.0, 0.0, 7).expect("слот 7");
        let z2 = zero.claim_slot(100, 2, 3.0, 0.0, 8).expect("слот 8");
        assert_ne!(z1, z2);

        // TTL вышел — слот №0 свободен для нового агента.
        host.now = 2.0;
        let c = host
            .claim_slot(100, 2, 3.0, 1.0, 9)
            .expect("слот после TTL");
        assert_eq!(c, a);
    }

    /// Удалённая (недоступная) сущность-цель отряда не возвращается как
    /// живая: значение 0 и «есть» = false.
    #[test]
    fn removed_group_target_is_not_alive() {
        let plan = app_plan(
            vec![n(
                4,
                "get-group-entity",
                0.0,
                0.0,
                &[
                    ("tag", BgParamValue::Str("enemy".into())),
                    ("var", BgParamValue::Str("target".into())),
                ],
            )],
            vec![],
        );
        let mut host = FakeHost::default();
        host.group_vars
            .insert(("enemy".into(), "target".into()), BgValue::Entity(42));
        let mut rt = BgRuntime::from_graph(&plan.graph);
        assert_eq!(out_of(&plan, &mut rt, &host, 4, 0), BgValue::Entity(42));
        assert_eq!(out_of(&plan, &mut rt, &host, 4, 1), BgValue::Bool(true));

        // 42 удалили из мира Play.
        host.untargetable.insert(42);
        assert_eq!(
            out_of(&plan, &mut rt, &host, 4, 0),
            BgValue::Entity(0),
            "удалённая цель не жива"
        );
        assert_eq!(out_of(&plan, &mut rt, &host, 4, 1), BgValue::Bool(false));
    }

    /// Граф с tick_interval 3 с: TTL=1 продлевается до 1.5 интервала
    /// (4.5 с), иначе заявка протухала бы между тиками.
    #[test]
    fn claim_slot_ttl_covers_tick_interval() {
        let plan = app_plan_interval(
            vec![
                n(1, "on-update", 0.0, 0.0, &[]),
                n(
                    2,
                    "claim-slot",
                    10.0,
                    0.0,
                    &[("ttl", BgParamValue::F32(1.0))],
                ),
                n(
                    3,
                    "constant-entity",
                    20.0,
                    0.0,
                    &[("value", BgParamValue::Int(100))],
                ),
            ],
            vec![e(1, 0, 2, 0), e(3, 0, 2, 1)],
            3.0,
        );
        let mut host = FakeHost::default();
        host.positions.insert(100, Vec3::ZERO);
        let _rt = run(&mut host, &plan);
        let expires = host.slots.get(&100).expect("заявка")[0].expires;
        assert!(
            (expires - 4.5).abs() < 1e-5,
            "TTL = max(1, tick_interval*1.5), получено {expires}"
        );
        // Следующий тик через 3 с — сосед не отбирает слот.
        host.now = 3.0;
        let mine = host.claim_slot(100, 2, 2.0, 4.5, 7).expect("свой слот");
        assert_eq!(mine, Vec3::new(2.0, 0.0, 0.0));
        let other = host.claim_slot(100, 2, 2.0, 4.5, 8).expect("сосед");
        assert_ne!(mine, other);
    }

    /// Дистанционный LOD при tick_interval=0 передаёт накопленный dt:
    /// TTL должен учитывать фактический период, а не только ручной интервал.
    #[test]
    fn claim_slot_ttl_covers_accumulated_distance_lod_dt() {
        let plan = app_plan_interval(
            vec![
                n(1, "on-update", 0.0, 0.0, &[]),
                n(
                    2,
                    "claim-slot",
                    10.0,
                    0.0,
                    &[("ttl", BgParamValue::F32(2.0))],
                ),
                n(
                    3,
                    "constant-entity",
                    20.0,
                    0.0,
                    &[("value", BgParamValue::Int(100))],
                ),
            ],
            vec![e(1, 0, 2, 0), e(3, 0, 2, 1)],
            0.0,
        );
        let mut host = FakeHost::default();
        host.now = 2.0;
        host.positions.insert(100, Vec3::ZERO);
        let mut rt = BgRuntime::from_graph(&plan.graph);
        let frame = graphon_behavior::BgFrame {
            dt: 2.0,
            play_time: 2.0,
            root_plan_uid: 0,
            input: &IDLE,
            events: &[],
            trace: false,
            debug: None,
        };
        graphon_behavior::runtime::tick(&mut host, SELF, &plan, &mut rt, &frame);
        let expires = host.slots.get(&100).expect("заявка")[0].expires;
        assert!(
            (expires - 5.0).abs() < 1e-5,
            "TTL = 2 + max(2, dt*1.5), получено {expires}"
        );
    }

    /// Fixed-граф: tick_interval не растягивает TTL.
    #[test]
    fn fixed_schedule_ttl_not_stretched() {
        let plan = app_plan_interval(
            vec![
                n(1, "on-fixed-update", 0.0, 0.0, &[]),
                n(
                    2,
                    "claim-slot",
                    10.0,
                    0.0,
                    &[("ttl", BgParamValue::F32(1.0))],
                ),
                n(
                    3,
                    "constant-entity",
                    20.0,
                    0.0,
                    &[("value", BgParamValue::Int(100))],
                ),
            ],
            vec![e(1, 0, 2, 0), e(3, 0, 2, 1)],
            3.0,
        );
        let mut host = FakeHost::default();
        host.positions.insert(100, Vec3::ZERO);
        let _rt = run(&mut host, &plan);
        let expires = host.slots.get(&100).expect("заявка")[0].expires;
        assert!(
            (expires - 1.0).abs() < 1e-5,
            "fixed: TTL остаётся 1 с, получено {expires}"
        );
    }

    /// ttl=0 остаётся заявкой на один тик даже при tick_interval > 0.
    #[test]
    fn zero_ttl_stays_one_tick_with_interval() {
        let plan = app_plan_interval(
            vec![
                n(1, "on-update", 0.0, 0.0, &[]),
                n(
                    2,
                    "claim-slot",
                    10.0,
                    0.0,
                    &[("ttl", BgParamValue::F32(0.0))],
                ),
                n(
                    3,
                    "constant-entity",
                    20.0,
                    0.0,
                    &[("value", BgParamValue::Int(100))],
                ),
            ],
            vec![e(1, 0, 2, 0), e(3, 0, 2, 1)],
            3.0,
        );
        let mut host = FakeHost::default();
        host.positions.insert(100, Vec3::ZERO);
        let _rt = run(&mut host, &plan);
        let expires = host.slots.get(&100).expect("заявка")[0].expires;
        assert!(expires <= 1e-3, "ttl=0 не растягивается: {expires}");
    }

    /// Локальное состояние claim-slot переживает сейв/загрузку.
    #[test]
    fn claim_slot_state_save_load() {
        let plan = app_plan(
            vec![
                n(1, "on-update", 0.0, 0.0, &[]),
                n(2, "claim-slot", 10.0, 0.0, &[]),
                n(
                    3,
                    "constant-entity",
                    20.0,
                    0.0,
                    &[("value", BgParamValue::Int(100))],
                ),
            ],
            vec![e(1, 0, 2, 0), e(3, 0, 2, 1)],
        );
        let mut host = FakeHost::default();
        host.positions.insert(100, Vec3::ZERO);
        let rt = run(&mut host, &plan);
        let reg = bg_registry();
        let save = graphon_behavior::save_runtime(&rt, &plan.graph, &reg, "отряды");
        assert_eq!(save.locals.len(), 1, "локаль claim-slot сохраняется");
        let mut rt2 = BgRuntime::from_graph(&plan.graph);
        graphon_behavior::apply_runtime_save(&mut rt2, &plan.graph, &reg, &mut host, &save, "тест");
        assert_eq!(out_of(&plan, &mut rt2, &host, 2, 2), BgValue::Bool(true));
        assert_eq!(
            out_of(&plan, &mut rt2, &host, 2, 1),
            BgValue::Vec3([2.0, 0.0, 0.0])
        );
    }
}
