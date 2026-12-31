//! Яровые встроенные ноды: события кадра, поток, переменные, константы,
//! ввод по именам, математика. Мира не трогают — только рантайм и кадр;
//! доменные ноды (анимация/бой/звук/теги/навигация) живут в graphon_app.
//! Таблицы портов — байт-паритет с ports.rs graphon_app (v1-графы,
//! конвертированные в v2, собираются против этих дефов без изменения
//! поведения).

use crate::cx::{own_or, EvalCx, ExecCx};
use crate::host::{
    BgEvent, EV_ANIM, EV_COLLISION_START, EV_DAMAGE, EV_DEATH, EV_MACHINE_ANIM_EVENT,
    EV_MACHINE_FINISHED, EV_MACHINE_MARKER,
};
use crate::model::{
    data_in, data_out, exec_port, BgNode, BgParamDefault, BgParamOptions, BgParamSpec, BgParamType,
    BgPort, BgType, BgValue, BOOL_VAL, ENTITY_VAL, EXEC_NEXT, F32_VAL, NEXT_OUT, VEC3_VAL,
};
use crate::registry::{BgNodeAccess, BgNodeCategory, BgNodeDef, BgNodeRegistry};
use crate::runtime::{BgForFrame, BgRuntime, BgTraceEventKind, LoopControl, BG_STEP_LIMIT};
use std::any::Any;
use std::sync::Arc;

// ─── Таблицы портов (паритет ports.rs) ───────────────────────────────────

const NONE_IN: &[BgPort] = &[];
const BRANCH_IN: &[BgPort] = &[EXEC_IN_PORT, data_in("условие", BgValue::Bool(false))];
const ONE_IN: &[BgPort] = &[EXEC_IN_PORT];
const SET_VAR_IN: &[BgPort] = &[EXEC_IN_PORT, data_in("значение", BgValue::F32(0.0))];
const SET_VEC3_VAR_IN: &[BgPort] = &[EXEC_IN_PORT, data_in("значение", BgValue::Vec3([0.0; 3]))];
const SEND_EVENT_IN: &[BgPort] = &[
    EXEC_IN_PORT,
    data_in("число", BgValue::F32(0.0)),
    data_in("флаг", BgValue::Bool(false)),
    data_in("вектор", BgValue::Vec3([0.0; 3])),
    data_in("сущность", BgValue::Entity(0)),
    data_in("кому", BgValue::Entity(0)),
];
const AB_F32_IN: &[BgPort] = &[
    data_in("a", BgValue::F32(0.0)),
    data_in("b", BgValue::F32(0.0)),
];
const LERP_IN: &[BgPort] = &[
    data_in("a", BgValue::F32(0.0)),
    data_in("b", BgValue::F32(0.0)),
    data_in("t", BgValue::F32(0.0)),
];
const NOT_IN: &[BgPort] = &[data_in("a", BgValue::Bool(false))];
const AND_IN: &[BgPort] = &[
    data_in("a", BgValue::Bool(false)),
    data_in("b", BgValue::Bool(false)),
];
const XYZ_IN: &[BgPort] = &[
    data_in("a", BgValue::F32(0.0)),
    data_in("y", BgValue::F32(0.0)),
    data_in("z", BgValue::F32(0.0)),
];
const VEC3_IN: &[BgPort] = &[data_in("вектор", BgValue::Vec3([0.0; 3]))];
const AB_VEC3_IN: &[BgPort] = &[
    data_in("a", BgValue::Vec3([0.0; 3])),
    data_in("b", BgValue::Vec3([0.0; 3])),
];
const SCALE_IN: &[BgPort] = &[
    data_in("вектор", BgValue::Vec3([0.0; 3])),
    data_in("множитель", BgValue::F32(1.0)),
];
const CLAMP_VEC3_LENGTH_IN: &[BgPort] = &[
    data_in("вектор", BgValue::Vec3([0.0; 3])),
    data_in("макс. длина", BgValue::F32(1.0)),
];
const MOVE_TOWARD_VEC3_IN: &[BgPort] = &[
    data_in("текущее", BgValue::Vec3([0.0; 3])),
    data_in("цель", BgValue::Vec3([0.0; 3])),
    data_in("макс. дельта", BgValue::F32(0.0)),
];
const A_F32_IN: &[BgPort] = &[data_in("a", BgValue::F32(0.0))];
const CLAMP_IN: &[BgPort] = &[
    data_in("a", BgValue::F32(0.0)),
    data_in("мин", BgValue::F32(0.0)),
    data_in("макс", BgValue::F32(1.0)),
];
const CAN_STAND_IN: &[BgPort] = &[
    data_in("у кого", BgValue::Entity(0)),
    data_in("радиус", BgValue::F32(0.4)),
    data_in("текущая полувысота", BgValue::F32(0.25)),
    data_in("стоячая полувысота", BgValue::F32(0.5)),
];
const IS_GROUNDED_IN: &[BgPort] = &[data_in("у кого", BgValue::Entity(0))];

/// v1 EXEC_IN назван «пуск» — локальный синоним, чтобы не таскать `use`
/// супер-имён в каждый деф.
const EXEC_IN_PORT: BgPort = exec_port("пуск");

const BRANCH_OUT: &[BgPort] = &[exec_port("да"), exec_port("нет")];
const SEQ_OUT: &[BgPort] = &[exec_port("1"), exec_port("2")];
// While: exec «тело» (порт 0, каждый круг) и «конец» (порт 1, условие
// легло); data-вход «пока» (порт 1).
const WHILE_OUT: &[BgPort] = &[exec_port("тело"), exec_port("конец")];
const FOR_IN: &[BgPort] = &[
    EXEC_IN_PORT,
    data_in("начало", BgValue::F32(0.0)),
    data_in("конец (искл.)", BgValue::F32(10.0)),
    data_in("шаг", BgValue::F32(1.0)),
];
const FOR_OUT: &[BgPort] = &[
    exec_port("тело"),
    exec_port("конец"),
    data_out("индекс", BgType::F32),
];
const DELAY_OUT: &[BgPort] = &[exec_port("после")];
const F32_RES: &[BgPort] = &[data_out("результат", BgType::F32)];
const BOOL_RES: &[BgPort] = &[data_out("результат", BgType::Bool)];
const XYZ_OUT: &[BgPort] = &[
    data_out("x", BgType::F32),
    data_out("y", BgType::F32),
    data_out("z", BgType::F32),
];
// Получение урона: exec + источник/величина (порты 1/2 — rt.events.damage).
const DAMAGE_TAKEN_OUT: &[BgPort] = &[
    EXEC_NEXT,
    data_out("источник", BgType::Entity),
    data_out("величина", BgType::F32),
];
// Пользовательское событие: exec + отправитель и четыре слота payload
// (порты 1..5 — payload ноды кадра).
const EVENT_OUT: &[BgPort] = &[
    EXEC_NEXT,
    data_out("отправитель", BgType::Entity),
    data_out("число", BgType::F32),
    data_out("флаг", BgType::Bool),
    data_out("вектор", BgType::Vec3),
    data_out("сущность", BgType::Entity),
];

// ─── События ─────────────────────────────────────────────────────────────

/// Активация один раз при входе в Play (до первого update).
pub struct OnStart;

impl BgNodeDef for OnStart {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "on-start"
    }
    fn title(&self) -> &'static str {
        "При старте"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn is_event(&self) -> bool {
        true
    }
    fn activates_on_start(&self, _node: &BgNode) -> bool {
        true
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
}

/// Активация каждый кадр Play.
pub struct OnUpdate;

impl BgNodeDef for OnUpdate {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "on-update"
    }
    fn title(&self) -> &'static str {
        "Каждый кадр"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn is_event(&self) -> bool {
        true
    }
    fn update_schedule(&self) -> Option<crate::registry::BgSchedule> {
        Some(crate::registry::BgSchedule::Frame)
    }
    fn activates_frame(
        &self,
        _node: &BgNode,
        _frame: &crate::host::BgFrame,
        _self_id: u64,
        _rt: &mut BgRuntime,
    ) -> bool {
        true
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
}

/// Активация на каждом фиксированном шаге физики (1/60).
pub struct OnFixedUpdate;

impl BgNodeDef for OnFixedUpdate {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "on-fixed-update"
    }
    fn title(&self) -> &'static str {
        "Фиксированный шаг"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn is_event(&self) -> bool {
        true
    }
    fn update_schedule(&self) -> Option<crate::registry::BgSchedule> {
        Some(crate::registry::BgSchedule::Fixed)
    }
    fn activates_frame(
        &self,
        _node: &BgNode,
        _frame: &crate::host::BgFrame,
        _self_id: u64,
        _rt: &mut BgRuntime,
    ) -> bool {
        true
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
}

/// Контроллеры физических сил/колёс: Fixed до phys.step, без лагов шага.
pub struct OnPrePhysics;
impl BgNodeDef for OnPrePhysics {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "on-pre-physics"
    }
    fn title(&self) -> &'static str {
        "Перед шагом физики"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn is_event(&self) -> bool {
        true
    }
    fn update_schedule(&self) -> Option<crate::registry::BgSchedule> {
        Some(crate::registry::BgSchedule::FixedPre)
    }
    fn activates_frame(
        &self,
        _node: &BgNode,
        _frame: &crate::host::BgFrame,
        _self_id: u64,
        _rt: &mut BgRuntime,
    ) -> bool {
        true
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
}

/// Нажатие действия (грань «не зажато → зажато»; авто-повтор не тикает).
pub struct OnKey;

impl BgNodeDef for OnKey {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "on-key"
    }
    fn title(&self) -> &'static str {
        "При нажатии действия"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn is_event(&self) -> bool {
        true
    }
    fn activates_frame(
        &self,
        node: &BgNode,
        frame: &crate::host::BgFrame,
        _self_id: u64,
        _rt: &mut BgRuntime,
    ) -> bool {
        frame.input.action_pressed(node.param_str("action"))
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required_with_options(
            "action",
            BgParamType::Str,
            BgParamOptions::SRC_ACTIONS,
        )
        .with_label("действие")];
        P
    }
}

/// Начало столкновения физики с участием сущности; второй участник —
/// нода «Другая сущность».
pub struct OnCollision;

impl BgNodeDef for OnCollision {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "on-collision"
    }
    fn title(&self) -> &'static str {
        "При столкновении"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn is_event(&self) -> bool {
        true
    }
    fn activates_frame(
        &self,
        _node: &BgNode,
        frame: &crate::host::BgFrame,
        self_id: u64,
        _rt: &mut BgRuntime,
    ) -> bool {
        frame.events.iter().any(|ev| {
            ev.name == EV_COLLISION_START
                && (ev.entity_of("a") == self_id || ev.entity_of("b") == self_id)
        })
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
}

/// Сущность умерла: переменная здоровья дошла до нуля (урон нодой
/// «Урон»/оружием/Chase). Событие видно в кадр смерти; деспавн — только
/// явный: цепочка OnDeath → Destroy в графе.
pub struct OnDeath;

impl BgNodeDef for OnDeath {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "on-death"
    }
    fn title(&self) -> &'static str {
        "При смерти"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn is_event(&self) -> bool {
        true
    }
    fn activates_frame(
        &self,
        _node: &BgNode,
        frame: &crate::host::BgFrame,
        self_id: u64,
        _rt: &mut BgRuntime,
    ) -> bool {
        frame
            .events
            .iter()
            .any(|ev| ev.name == EV_DEATH && ev.target == self_id)
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
}

/// Сущность получила урон: каждое попадание по переменной здоровья (не
/// только смерть). Дата-выходы: источник урона и величина.
pub struct OnDamageTaken;

impl BgNodeDef for OnDamageTaken {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "on-damage-taken"
    }
    fn title(&self) -> &'static str {
        "При уроне"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn is_event(&self) -> bool {
        true
    }
    fn activates_frame(
        &self,
        node: &BgNode,
        frame: &crate::host::BgFrame,
        self_id: u64,
        rt: &mut BgRuntime,
    ) -> bool {
        // Первый урон по своей сущности за кадр — payload per-node.
        match BgEvent::first(frame.events, EV_DAMAGE, self_id) {
            Some(ev) => {
                rt.payload_set(node.id, ev.clone());
                true
            }
            None => false,
        }
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        DAMAGE_TAKEN_OUT
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let Some(ev) = cx.payload::<BgEvent>() else {
            return Some(match port {
                1 => BgValue::Entity(0),
                _ => BgValue::F32(0.0),
            });
        };
        Some(match port {
            1 => BgValue::Entity(ev.sender),
            _ => BgValue::F32(ev.f32_of("amount")),
        })
    }
}

/// Пользовательское событие (связь .geb): ловит события ноды «Отправить
/// событие» по имени (пусто — любое) и адресу (кому 0 — всем). Дата-выходы:
/// отправитель и четыре слота payload.
pub struct OnEvent;

impl BgNodeDef for OnEvent {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "on-event"
    }
    fn title(&self) -> &'static str {
        "При событии"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn is_event(&self) -> bool {
        true
    }
    fn activates_frame(
        &self,
        node: &BgNode,
        frame: &crate::host::BgFrame,
        self_id: u64,
        rt: &mut BgRuntime,
    ) -> bool {
        let filter = node.param_str("event");
        for ev in frame.events {
            // Фильтр по имени (пусто — любое; ловятся и доменные события
            // шины: "damage", "machine-marker"…) и адресу (0 — всем).
            if !filter.is_empty() && filter != ev.name {
                continue;
            }
            if ev.target != 0 && ev.target != self_id {
                continue;
            }
            // Payload — per-node: две ноды «При событии» с разными
            // фильтрами в одном кадре не перекрывают данные друг друга.
            rt.payload_set(node.id, ev.clone());
            return true;
        }
        false
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        EVENT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::with_default(
            "event",
            BgParamType::Str,
            BgParamDefault::Str(""),
        )];
        P
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let Some(d) = cx.payload::<BgEvent>() else {
            return Some(match port {
                1 => BgValue::Entity(0),
                2 => BgValue::F32(0.0),
                3 => BgValue::Bool(false),
                4 => BgValue::Vec3([0.0; 3]),
                _ => BgValue::Entity(0),
            });
        };
        Some(match port {
            1 => BgValue::Entity(d.sender),
            2 => BgValue::F32(d.f32_of("f32")),
            3 => BgValue::Bool(matches!(d.data.get("flag"), Some(BgValue::Bool(true)))),
            4 => BgValue::Vec3(d.vec3_of("vec3")),
            _ => BgValue::Entity(d.entity_of("entity")),
        })
    }
}

/// Сработало анимационное событие шины. Параметр — индекс клипа
/// (4294967295 — любой); фильтр по слою — Branch на выходах позже.
pub struct OnAnimEvent;

impl BgNodeDef for OnAnimEvent {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "on-anim-event"
    }
    fn title(&self) -> &'static str {
        "Событие анимации"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn is_event(&self) -> bool {
        true
    }
    fn activates_frame(
        &self,
        node: &BgNode,
        frame: &crate::host::BgFrame,
        self_id: u64,
        _rt: &mut BgRuntime,
    ) -> bool {
        // 4294967295 — любой клип (f32-каст один и тот же на обеих
        // сторонах конвертации — сравнение честное).
        let clip = node.param_i64("clip", u32::MAX as i64) as f32;
        frame.events.iter().any(|ev| {
            ev.name == EV_ANIM
                && ev.sender == self_id
                && (clip == u32::MAX as f32 || ev.f32_of("clip") == clip)
        })
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required("clip", BgParamType::Int)];
        P
    }
}

/// Запись анимационной машины доиграла до конца: не-луп дошёл до
/// последнего кадра — цепочки ударов без гадания по времени. Параметр —
/// имя записи (пусто — любая).
pub struct OnMachineEvent;

impl BgNodeDef for OnMachineEvent {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "on-machine-event"
    }
    fn title(&self) -> &'static str {
        "Машина: запись доиграла"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn is_event(&self) -> bool {
        true
    }
    fn activates_frame(
        &self,
        node: &BgNode,
        frame: &crate::host::BgFrame,
        self_id: u64,
        _rt: &mut BgRuntime,
    ) -> bool {
        let entry = node.param_str("entry");
        frame.events.iter().any(|ev| {
            ev.name == EV_MACHINE_FINISHED
                && ev.sender == self_id
                && (entry.is_empty() || ev.str_of("entry") == entry)
        })
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::with_default(
            "entry",
            BgParamType::Str,
            BgParamDefault::Str(""),
        )];
        P
    }
}

/// Событие клипа записи машины: маркер клипа (sidecar .anim.yaml) без
/// гадания по индексу. Фильтры по имени записи и события (пусто — любые).
pub struct OnMachineAnimEvent;

impl BgNodeDef for OnMachineAnimEvent {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "on-machine-anim-event"
    }
    fn title(&self) -> &'static str {
        "Машина: событие клипа"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn is_event(&self) -> bool {
        true
    }
    fn activates_frame(
        &self,
        node: &BgNode,
        frame: &crate::host::BgFrame,
        self_id: u64,
        _rt: &mut BgRuntime,
    ) -> bool {
        let entry = node.param_str("entry");
        let event = node.param_str("event");
        frame.events.iter().any(|ev| {
            ev.name == EV_MACHINE_ANIM_EVENT
                && ev.sender == self_id
                && (entry.is_empty() || ev.str_of("entry") == entry)
                && (event.is_empty() || ev.str_of("event") == event)
        })
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[
            BgParamSpec::with_default("entry", BgParamType::Str, BgParamDefault::Str("")),
            BgParamSpec::with_default("event", BgParamType::Str, BgParamDefault::Str(""))
                .with_label("событие")
                .with_hint("имя"),
        ];
        P
    }
}

/// Маркер записи машины: время записи пересекло маркер .geam
/// (footstep/hit-frame; у лупа — каждый круг). Фильтры по имени записи и
/// маркера (пусто — любые).
pub struct OnMachineMarker;

impl BgNodeDef for OnMachineMarker {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "on-machine-marker"
    }
    fn title(&self) -> &'static str {
        "Машина: маркер"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn is_event(&self) -> bool {
        true
    }
    fn activates_frame(
        &self,
        node: &BgNode,
        frame: &crate::host::BgFrame,
        self_id: u64,
        _rt: &mut BgRuntime,
    ) -> bool {
        let entry = node.param_str("entry");
        let marker = node.param_str("marker");
        frame.events.iter().any(|ev| {
            ev.name == EV_MACHINE_MARKER
                && ev.sender == self_id
                && (entry.is_empty() || ev.str_of("entry") == entry)
                && (marker.is_empty() || ev.str_of("marker") == marker)
        })
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[
            BgParamSpec::with_default("entry", BgParamType::Str, BgParamDefault::Str("")),
            BgParamSpec::with_default("marker", BgParamType::Str, BgParamDefault::Str("")),
        ];
        P
    }
}

// ─── Поток ───────────────────────────────────────────────────────────────

/// Развилка: cond → выход «да»/«нет».
pub struct Branch;

impl BgNodeDef for Branch {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "branch"
    }
    fn title(&self) -> &'static str {
        "Развилка"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Flow
    }
    fn inputs(&self) -> &'static [BgPort] {
        BRANCH_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        BRANCH_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let cond = cx.eval_in_bool(1);
        cx.walk_to(if cond { 0 } else { 1 });
    }
}

/// Последовательность: оба выхода по очереди.
pub struct Sequence;

impl BgNodeDef for Sequence {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "sequence"
    }
    fn title(&self) -> &'static str {
        "Последовательность"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Flow
    }
    fn inputs(&self) -> &'static [BgPort] {
        ONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        SEQ_OUT
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let node_id = node.id;
        cx.next();
        cx.walk_from(node_id, 1);
    }
}

/// Цикл «пока»: каждый круг — вычислить условие, исполнить рукав «тело»
/// (синхронно, как Sequence); условие легло — рукав «конец». Бесконечный
/// цикл без Delay оборван лимитом итераций (warn).
pub struct While;

impl BgNodeDef for While {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "while"
    }
    fn title(&self) -> &'static str {
        "Пока"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Flow
    }
    fn inputs(&self) -> &'static [BgPort] {
        BRANCH_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        WHILE_OUT
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        // cx.node перезаписывается вложенными exec — продолжаем от ЯВНОГО
        // id ноды (ловушка Sequence).
        let node_id = node.id;
        let mut guard = 0u32;
        loop {
            // Тело перезаписало cx.node — условие считаем от СВОЕЙ ноды.
            cx.node = node_id;
            if !cx.eval_in_bool(1) {
                cx.walk_from(node_id, 1);
                return;
            }
            guard += 1;
            if guard > BG_STEP_LIMIT {
                cx.rt.warn_once(
                    "while",
                    "«Пока»: лимит итераций — цикл оборван (Delay в теле?)",
                );
                return;
            }
            cx.rt.sync_loop_depth += 1;
            cx.walk_from(node_id, 0);
            cx.rt.sync_loop_depth -= 1;
            let control = cx.rt.loop_control.take();
            if cx.rt.suspend.is_some() {
                return;
            }
            if control == Some(LoopControl::Break) {
                cx.walk_from(node_id, 1);
                return;
            }
        }
    }
}

/// Integer range with an exclusive end; bounds are sampled once per entry.
pub struct For;

pub(crate) fn for_range(cx: &mut ExecCx, node: u64, stack_index: usize) -> Option<BgForFrame> {
    let (start, end, step) = (cx.eval_in_f32(1), cx.eval_in_f32(2), cx.eval_in_f32(3));
    let range = BgForFrame::new(node, stack_index, start, end, step);
    if range.is_none() {
        cx.rt.warn_once(
            "for-range",
            "For: требуется целочисленный диапазон F32 и ненулевой шаг",
        );
    }
    range
}

impl BgNodeDef for For {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "for"
    }
    fn title(&self) -> &'static str {
        "Цикл For"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Flow
    }
    fn inputs(&self) -> &'static [BgPort] {
        FOR_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        FOR_OUT
    }
    fn eval_out(&self, node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        (port == 2).then(|| BgValue::F32(cx.rt.continuation.for_index(node.id)))
    }
    // Ordinary graphs retain the synchronous execution model. The same range
    // and index semantics are used by the cooperative portable executor.
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let Some(mut range) = for_range(cx, node.id, usize::MAX) else {
            return;
        };
        let mut iterations = 0;
        while range.in_range() {
            if iterations >= BG_STEP_LIMIT || cx.rt.steps >= BG_STEP_LIMIT {
                cx.rt
                    .warn_once("for-limit", "For: лимит шагов синхронного графа");
                return;
            }
            iterations += 1;
            cx.rt.continuation.for_frames.push(range.clone());
            cx.rt.sync_loop_depth += 1;
            cx.walk_from(node.id, 0);
            cx.rt.sync_loop_depth -= 1;
            cx.rt.continuation.for_frames.pop();
            let control = cx.rt.loop_control.take();
            if cx.rt.suspend.is_some() {
                return;
            }
            if control == Some(LoopControl::Break) {
                break;
            }
            range.current += range.step;
        }
        cx.walk_from(node.id, 1);
    }
}

/// Structured control transfers target the nearest enclosing loop.
pub struct LoopTransfer {
    control: LoopControl,
}

impl BgNodeDef for LoopTransfer {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        match self.control {
            LoopControl::Break => "break",
            LoopControl::Continue => "continue",
        }
    }
    fn title(&self) -> &'static str {
        match self.control {
            LoopControl::Break => "Прервать цикл",
            LoopControl::Continue => "Следующая итерация",
        }
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Flow
    }
    fn inputs(&self) -> &'static [BgPort] {
        ONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        if cx.rt.sync_loop_depth == 0 {
            cx.rt
                .warn_once("loop-transfer", "Break/Continue вне активного цикла");
        } else {
            cx.rt.loop_control = Some(self.control);
        }
    }
}

/// Задержка (latent): продолжение через `seconds` игрового времени.
pub struct Delay;

impl BgNodeDef for Delay {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "delay"
    }
    fn title(&self) -> &'static str {
        "Задержка"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Flow
    }
    fn is_latent(&self) -> bool {
        true
    }
    fn inputs(&self) -> &'static [BgPort] {
        ONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        DELAY_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] =
            &[BgParamSpec::required("seconds", BgParamType::F32).with_label("сек:")];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let wait = node.param_f32("seconds", 0.0).max(0.0);
        cx.rt.pending.push((cx.frame.play_time + wait, node.id));
        if cx.frame.trace {
            cx.rt.trace.push(
                cx.frame.play_time,
                node.id,
                BgTraceEventKind::DelaySchedule(wait),
            );
        }
    }
}

/// Duration supplied by a graph data input instead of a fixed parameter.
pub struct Wait;
impl BgNodeDef for Wait {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "wait"
    }
    fn title(&self) -> &'static str {
        "Ожидать (сек.)"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Flow
    }
    fn is_latent(&self) -> bool {
        true
    }
    fn inputs(&self) -> &'static [BgPort] {
        const IN: &[BgPort] = &[EXEC_IN_PORT, data_in("секунды", BgValue::F32(1.0))];
        IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        DELAY_OUT
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let seconds = cx.eval_in_f32(1);
        let deadline = cx.frame.play_time + seconds.max(0.0);
        if !seconds.is_finite() || !deadline.is_finite() {
            cx.rt.warn_once("wait-duration", "Wait: invalid duration");
            return;
        }
        cx.rt.pending.push((deadline, node.id));
        if cx.frame.trace {
            cx.rt.trace.push(
                cx.frame.play_time,
                node.id,
                BgTraceEventKind::DelaySchedule(seconds.max(0.0)),
            );
        }
    }
}

/// Сообщение в лог (раз в кадр на ноду — дебаг-вывод).
pub struct Log;

impl BgNodeDef for Log {
    fn kind_id(&self) -> &'static str {
        "log"
    }
    fn title(&self) -> &'static str {
        "В лог"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Flow
    }
    fn inputs(&self) -> &'static [BgPort] {
        ONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required("text", BgParamType::Str)];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        log::info!("[скрипт] {}", node.param_str("text"));
        cx.next();
    }
}

// ─── Переменные и события (действия) ─────────────────────────────────────

/// Переменную графа ← значение.
pub struct SetVar;

impl BgNodeDef for SetVar {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "set-var"
    }
    fn title(&self) -> &'static str {
        "Переменной ←"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        SET_VAR_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required_with_options(
            "var",
            BgParamType::Str,
            BgParamOptions::GraphVarF32,
        )];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let value = cx.eval_in_f32(1);
        cx.rt
            .set_var(cx.plan, node.param_str("var"), BgValue::F32(value));
        cx.next();
    }
}

/// Vec3-переменную графа ← значение (тип переменной — Vec3).
pub struct SetVarVec3;

impl BgNodeDef for SetVarVec3 {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "set-var-vec3"
    }
    fn title(&self) -> &'static str {
        "Вектор-переменной ←"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        SET_VEC3_VAR_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required_with_options(
            "var",
            BgParamType::Str,
            BgParamOptions::GraphVarVec3,
        )];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let value = cx.eval_in_vec3(1);
        cx.rt
            .set_var(cx.plan, node.param_str("var"), BgValue::Vec3(value));
        cx.next();
    }
}

pub struct SetVarBool;

impl BgNodeDef for SetVarBool {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "set-var-bool"
    }
    fn title(&self) -> &'static str {
        "Записать флаг"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        const INPUTS: &[BgPort] = &[EXEC_IN_PORT, data_in("значение", BgValue::Bool(false))];
        INPUTS
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required_with_options(
            "var",
            BgParamType::Str,
            BgParamOptions::GraphVarBool,
        )];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let value = cx.eval_in_bool(1);
        cx.rt
            .set_var(cx.plan, node.param_str("var"), BgValue::Bool(value));
        cx.next();
    }
}

/// Отправить пользовательское событие (связь .geb): имя + четыре
/// типизированных слота + адресат («кому» 0 — всем). Событие живёт шину
/// кадра; «При событии» ловит по имени и адресу. Публикующий тикает
/// раньше читающего — порядок записей PlayBg важен.
pub struct SendEvent;

impl BgNodeDef for SendEvent {
    fn kind_id(&self) -> &'static str {
        "send-event"
    }
    fn title(&self) -> &'static str {
        "Отправить событие"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        SEND_EVENT_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[
            BgParamSpec::with_default("event", BgParamType::Str, BgParamDefault::Str("")),
            BgParamSpec::with_default(
                "require_target",
                BgParamType::Bool,
                BgParamDefault::Bool(false),
            ),
        ];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let f32v = cx.eval_in_f32(1);
        let flag = cx.eval_in_bool(2);
        let vec3 = cx.eval_in_vec3(3);
        let entity = cx.eval_in_entity(4);
        let target = cx.eval_in_entity(5);
        if target == 0 && node.param_bool("require_target", false) {
            cx.next();
            return;
        }
        cx.host.post_event(BgEvent::new(
            node.param_str("event"),
            cx.self_id,
            target,
            [
                ("f32", BgValue::F32(f32v)),
                ("flag", BgValue::Bool(flag)),
                ("vec3", BgValue::Vec3(vec3)),
                ("entity", BgValue::Entity(entity)),
            ],
        ));
        cx.next();
    }
}

/// Сохранить игру (Э2 сейв-системы): запрос на запись слота; хост пишет
/// `saves/<слот>.gesave` в конце тика (мир менять в середине исполнения
/// графа нельзя).
pub struct SaveGame;

impl BgNodeDef for SaveGame {
    fn kind_id(&self) -> &'static str {
        "save-game"
    }
    fn title(&self) -> &'static str {
        "Сохранить игру"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        ONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::with_default(
            "slot",
            BgParamType::Str,
            BgParamDefault::Str("quicksave"),
        )
        .with_label("слот")
        .with_hint("имя файла в saves/")];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        cx.host.save_game_request(node.param_str("slot"));
        cx.next();
    }
}

/// Загрузить игру (Э2 сейв-системы): запрос на загрузку слота; хост
/// применяет сейв в конце тика — «далее» исполняется ещё на СТАРОМ
/// состоянии, следующий кадр тикает уже загруженный мир. Слот — параметр
/// «слот» либо data-пин «слот» (меню LOAD: выбор из «Перечислить сейвы»);
/// непустой пин побеждает параметр.
pub struct LoadGame;

impl BgNodeDef for LoadGame {
    fn kind_id(&self) -> &'static str {
        "load-game"
    }
    fn title(&self) -> &'static str {
        "Загрузить игру"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        const IN: &[BgPort] = &[
            exec_port("пуск"),
            data_in("слот", BgValue::Str(String::new())),
        ];
        IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::with_default(
            "slot",
            BgParamType::Str,
            BgParamDefault::Str("quicksave"),
        )
        .with_label("слот")
        .with_hint("имя файла в saves/")];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let pin = cx.eval_in_str(1);
        let slot = if pin.is_empty() {
            node.param_str("slot").to_string()
        } else {
            pin
        };
        cx.host.load_game_request(&slot);
        cx.next();
    }
}

/// Перечислить сейвы (меню LOAD): читающая нода с доступом по индексу —
/// типа «список» в BgValue нет. «число» и «есть» граничат цикл перебора;
/// свежайший сейв первым (как в секции «Сохранения» редактора).
pub struct ListSaves;

const LIST_SAVES_IN: &[BgPort] = &[data_in("индекс", BgValue::F32(0.0))];
const LIST_SAVES_OUT: &[BgPort] = &[
    data_out("слот", BgType::Str),
    data_out("дата", BgType::Str),
    data_out("число", BgType::F32),
    data_out("есть", BgType::Bool),
];

impl BgNodeDef for ListSaves {
    fn kind_id(&self) -> &'static str {
        "list-saves"
    }
    fn title(&self) -> &'static str {
        "Перечислить сейвы"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        LIST_SAVES_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        LIST_SAVES_OUT
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        // Скан saves/ дёшев — на каждом data-ребре перечитываем, кеш не нужен.
        let slots = cx.host.save_slots();
        let i = cx.eval_in_f32(0) as usize;
        Some(match port {
            0 => BgValue::Str(slots.get(i).map(|s| s.0.clone()).unwrap_or_default()),
            1 => BgValue::Str(slots.get(i).map(|s| s.1.clone()).unwrap_or_default()),
            2 => BgValue::F32(slots.len() as f32),
            _ => BgValue::Bool(i < slots.len()),
        })
    }
}

/// Загрузить сцену (Б6 build-pipeline): запрос на замену контента мира
/// другой сценой; хост применяет в конце тика — замена контента и заново
/// старт Play, «далее» исполняется ещё на СТАРОМ состоянии (как у
/// «Загрузить игру»). rel-путь .ges от assets/ — сборщик кладёт сцену в
/// билд через ссылки .geb (RefsIndex). Пин «фейд, с» >0 — хост темнит
/// экран, свопает на чёрной точке и проявляет новую сцену (11-20).
pub struct LoadScene;

impl BgNodeDef for LoadScene {
    fn kind_id(&self) -> &'static str {
        "load-scene"
    }
    fn title(&self) -> &'static str {
        "Загрузить сцену"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        const IN: &[BgPort] = &[exec_port("пуск"), data_in("фейд, с", BgValue::F32(0.0))];
        IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] =
            &[
                BgParamSpec::with_default("scene", BgParamType::Str, BgParamDefault::Str(""))
                    .with_label("сцена")
                    .with_hint("rel-путь .ges от assets/"),
            ];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        // Фейд (11-20): >0 — затемнение → своп на чёрной точке →
        // проявление за столько же; 0/не подключён — прежнее мгновенное.
        let fade_s = cx.eval_in_f32(1).max(0.0);
        cx.host.load_scene_request(node.param_str("scene"), fade_s);
        cx.next();
    }
}

/// Выйти из приложения (меню игры): плеер закрывается штатным путём
/// (autosave сейвов, синк настроек, Drop рендера), в редакторе из Play —
/// стоп Play (как Application.Quit в редакторе). Запрос дренирует main
/// после тика — флаг `World::quit_request`.
pub struct QuitApp;

impl BgNodeDef for QuitApp {
    fn kind_id(&self) -> &'static str {
        "quit-app"
    }
    fn title(&self) -> &'static str {
        "Выйти из приложения"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        ONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        cx.host.quit_app_request();
        cx.next();
    }
}

// ─── Данные ──────────────────────────────────────────────────────────────

/// Константа-число.
pub struct ConstantScalar;

impl BgNodeDef for ConstantScalar {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "constant-scalar"
    }
    fn title(&self) -> &'static str {
        "Число"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_VAL
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required("value", BgParamType::F32)];
        P
    }
    fn eval_out(&self, node: &BgNode, _port: u32, _cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::F32(node.param_f32("value", 0.0)))
    }
}

/// Строковая константа (имя/тег/путь по ребру).
pub struct ConstantStr;

impl BgNodeDef for ConstantStr {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "constant-str"
    }
    fn title(&self) -> &'static str {
        "Строка"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        const STR_VAL: &[BgPort] = &[data_out("значение", BgType::Str)];
        STR_VAL
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required("value", BgParamType::Str)];
        P
    }
    fn eval_out(&self, node: &BgNode, _port: u32, _cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::Str(node.param_str("value").to_string()))
    }
}

/// Константа-истина/ложь.
pub struct ConstantBool;

impl BgNodeDef for ConstantBool {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "constant-bool"
    }
    fn title(&self) -> &'static str {
        "Истина/ложь"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        BOOL_VAL
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required("value", BgParamType::Bool)];
        P
    }
    fn eval_out(&self, node: &BgNode, _port: u32, _cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::Bool(node.param_bool("value", false)))
    }
}

/// Константа-вектор.
pub struct ConstantVec3;

impl BgNodeDef for ConstantVec3 {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "constant-vec3"
    }
    fn title(&self) -> &'static str {
        "Вектор"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        VEC3_VAL
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required("value", BgParamType::Vec3)];
        P
    }
    fn eval_out(&self, node: &BgNode, _port: u32, _cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::Vec3(node.param_vec3("value", [0.0; 3])))
    }
}

/// Константа-сущность: id вшит в ноду (цели follow-камер). Параметр ноды,
/// а не BgValue: число в файле читалось бы как f32.
pub struct ConstantEntity;

impl BgNodeDef for ConstantEntity {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "constant-entity"
    }
    fn title(&self) -> &'static str {
        "Сущность (id)"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        ENTITY_VAL
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required("value", BgParamType::Int)];
        P
    }
    fn eval_out(&self, node: &BgNode, _port: u32, _cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::Entity(node.param_i64("value", 0) as u64))
    }
}

/// Чтение переменной графа (необъявленная — ошибка компиляции).
pub struct GetVar;

impl BgNodeDef for GetVar {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "get-var"
    }
    fn title(&self) -> &'static str {
        "Переменная"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_VAL
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required_with_options(
            "var",
            BgParamType::Str,
            BgParamOptions::GraphVarF32,
        )];
        P
    }
    fn eval_out(&self, node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::F32(cx.rt.get_var(cx.plan, node.param_str("var"))))
    }
}

/// Чтение Vec3-переменной графа (тип переменной — Vec3).
pub struct GetVarVec3;

impl BgNodeDef for GetVarVec3 {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "get-var-vec3"
    }
    fn title(&self) -> &'static str {
        "Вектор-переменная"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        VEC3_VAL
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required_with_options(
            "var",
            BgParamType::Str,
            BgParamOptions::GraphVarVec3,
        )];
        P
    }
    fn eval_out(&self, node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::Vec3(
            cx.rt.get_var_vec3(cx.plan, node.param_str("var")),
        ))
    }
}

pub struct GetVarBool;

impl BgNodeDef for GetVarBool {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "get-var-bool"
    }
    fn title(&self) -> &'static str {
        "Прочитать флаг"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        BOOL_VAL
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required_with_options(
            "var",
            BgParamType::Str,
            BgParamOptions::GraphVarBool,
        )];
        P
    }
    fn eval_out(&self, node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let slot = BgRuntime::var_index(cx.plan, node.param_str("var"))?;
        cx.rt.vars.get(slot).cloned()
    }
}

/// Своя сущность.
pub struct SelfEntity;

impl BgNodeDef for SelfEntity {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "self-entity"
    }
    fn title(&self) -> &'static str {
        "Своя сущность"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        ENTITY_VAL
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::Entity(cx.self_id))
    }
}

/// Второй участник столкновения (вне OnCollision — своя).
pub struct OtherEntity;

impl BgNodeDef for OtherEntity {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "other-entity"
    }
    fn title(&self) -> &'static str {
        "Другая сущность"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        ENTITY_VAL
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        // Второй участник первого столкновения кадра (нет — своя).
        let other = cx.frame.events.iter().find_map(|ev| {
            if ev.name != EV_COLLISION_START {
                return None;
            }
            let (a, b) = (ev.entity_of("a"), ev.entity_of("b"));
            if a == cx.self_id {
                Some(b)
            } else if b == cx.self_id {
                Some(a)
            } else {
                None
            }
        });
        Some(BgValue::Entity(other.unwrap_or(cx.self_id)))
    }
}

/// Нормальный импульс удара активации OnCollision текущего кадра (вне
/// OnCollision — 0). Практично для урона/звуков: урон ∝ импульсу, фильтр —
/// Branch на порог.
pub struct CollisionImpulse;

impl BgNodeDef for CollisionImpulse {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "collision-impulse"
    }
    fn title(&self) -> &'static str {
        "Импульс удара"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_VAL
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let imp = cx
            .frame
            .events
            .iter()
            .find(|ev| {
                ev.name == EV_COLLISION_START
                    && (ev.entity_of("a") == cx.self_id || ev.entity_of("b") == cx.self_id)
            })
            .map_or(0.0, |ev| ev.f32_of("impulse"));
        Some(BgValue::F32(imp))
    }
}

/// Дельта времени кадра (сек).
pub struct DeltaTime;

impl BgNodeDef for DeltaTime {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "delta-time"
    }
    fn title(&self) -> &'static str {
        "Дельта кадра"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_VAL
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::F32(cx.frame.dt))
    }
}

/// Игровое время Play (сек от старта).
pub struct Time;

impl BgNodeDef for Time {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "time"
    }
    fn title(&self) -> &'static str {
        "Время игры"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_VAL
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::F32(cx.frame.play_time))
    }
}

/// Стоит ли персонаж на земле (результат последнего MoveCharacter; вне
/// него — ложь).
pub struct IsGrounded;

impl BgNodeDef for IsGrounded {
    fn kind_id(&self) -> &'static str {
        "is-grounded"
    }
    fn title(&self) -> &'static str {
        "На земле"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        IS_GROUNDED_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        BOOL_VAL
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let who = own_or(cx.self_id, cx.eval_in_entity(0));
        Some(BgValue::Bool(
            cx.host.character_grounded(who).unwrap_or(false),
        ))
    }
}

/// Можно ли выпрямить капсулу без пересечения потолка. Без физического
/// контроллера возвращает true, сохраняя поведение старых графов.
pub struct CanStand;

impl BgNodeDef for CanStand {
    fn kind_id(&self) -> &'static str {
        "can-stand"
    }
    fn title(&self) -> &'static str {
        "Можно встать"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        CAN_STAND_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        BOOL_VAL
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let who = own_or(cx.self_id, cx.eval_in_entity(0));
        Some(BgValue::Bool(
            cx.host
                .character_can_stand(who, cx.eval_in_f32(1), cx.eval_in_f32(2), cx.eval_in_f32(3))
                .unwrap_or(true),
        ))
    }
}

/// Действие зажато: Bool для Branch — спринт/присед. Имя — строка из
/// карты ввода (.geim).
pub struct IsAction;

impl BgNodeDef for IsAction {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "is-action"
    }
    fn title(&self) -> &'static str {
        "Действие зажато"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        BOOL_VAL
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required_with_options(
            "action",
            BgParamType::Str,
            BgParamOptions::SRC_ACTIONS,
        )
        .with_label("действие")];
        P
    }
    fn eval_out(&self, node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::Bool(
            cx.frame.input.action_down(node.param_str("action")),
        ))
    }
}

/// Действие нажато в ЭТОМ кадре (грань; data-аналог события OnKey — можно
/// втащить в выражения, а не только в ветку).
pub struct ActionPressed;

impl BgNodeDef for ActionPressed {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "action-pressed"
    }
    fn title(&self) -> &'static str {
        "Действие нажато"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        BOOL_VAL
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required_with_options(
            "action",
            BgParamType::Str,
            BgParamOptions::SRC_ACTIONS,
        )
        .with_label("действие")];
        P
    }
    fn eval_out(&self, node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::Bool(
            cx.frame.input.action_pressed(node.param_str("action")),
        ))
    }
}

/// Ось карты ввода по имени (−1..1): общий случай MoveInput — любые оси,
/// заведённые в .geim (газ/руль/стрелялка по колесу).
pub struct AxisInput;

impl BgNodeDef for AxisInput {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "axis-input"
    }
    fn title(&self) -> &'static str {
        "Ось ввода"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_VAL
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required_with_options(
            "axis",
            BgParamType::Str,
            BgParamOptions::SRC_AXES,
        )
        .with_label("ось")];
        P
    }
    fn eval_out(&self, node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::F32(cx.frame.input.axis(node.param_str("axis"))))
    }
}

// ─── Математика ──────────────────────────────────────────────────────────

/// Сложение.
pub struct Add;

impl BgNodeDef for Add {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "add"
    }
    fn title(&self) -> &'static str {
        "Сложение"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        AB_F32_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_RES
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let (a, b) = (cx.eval_in_f32(0), cx.eval_in_f32(1));
        Some(BgValue::F32(a + b))
    }
}

/// Вычитание.
pub struct Subtract;

impl BgNodeDef for Subtract {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "subtract"
    }
    fn title(&self) -> &'static str {
        "Вычитание"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        AB_F32_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_RES
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let (a, b) = (cx.eval_in_f32(0), cx.eval_in_f32(1));
        Some(BgValue::F32(a - b))
    }
}

/// Умножение.
pub struct Multiply;

impl BgNodeDef for Multiply {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "multiply"
    }
    fn title(&self) -> &'static str {
        "Умножение"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        AB_F32_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_RES
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let (a, b) = (cx.eval_in_f32(0), cx.eval_in_f32(1));
        Some(BgValue::F32(a * b))
    }
}

/// Деление (на ноль — ноль).
pub struct Divide;

impl BgNodeDef for Divide {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "divide"
    }
    fn title(&self) -> &'static str {
        "Деление"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        AB_F32_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_RES
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let (a, b) = (cx.eval_in_f32(0), cx.eval_in_f32(1));
        Some(BgValue::F32(if b == 0.0 { 0.0 } else { a / b }))
    }
}

/// Интерполяция: a + (b − a)·t.
pub struct Lerp;

impl BgNodeDef for Lerp {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "lerp"
    }
    fn title(&self) -> &'static str {
        "Интерполяция"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        LERP_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_RES
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let (a, b, t) = (cx.eval_in_f32(0), cx.eval_in_f32(1), cx.eval_in_f32(2));
        Some(BgValue::F32(a + (b - a) * t))
    }
}

/// Разобранная операция сравнения (bake-кеш ноды).
#[derive(Clone, Copy)]
struct CompareOp {
    greater: bool,
    equal: bool,
}

/// Сравнение: операция — параметр ноды (Less/Greater/Equal).
pub struct Compare;

impl BgNodeDef for Compare {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "compare"
    }
    fn title(&self) -> &'static str {
        "Сравнение"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        AB_F32_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        BOOL_RES
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[BgParamSpec::required_with_options(
            "op",
            BgParamType::Str,
            BgParamOptions::ENUM_COMPARE,
        )];
        P
    }
    /// Операция разбирается раз на компиляции (горячая нода — каждый кадр
    /// в demo-графах); пустая строка (старый файл) — Less.
    fn bake(&self, node: &BgNode) -> Result<Option<Arc<dyn Any + Send + Sync>>, String> {
        let op = match node.param_str_or("op", "Less") {
            "Greater" => CompareOp {
                greater: true,
                equal: false,
            },
            "Equal" => CompareOp {
                greater: false,
                equal: true,
            },
            "Less" => CompareOp {
                greater: false,
                equal: false,
            },
            other => return Err(format!("неизвестная операция «{other}»")),
        };
        Ok(Some(Arc::new(op)))
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let op = cx.baked::<CompareOp>().copied().unwrap_or(CompareOp {
            greater: false,
            equal: false,
        });
        let (a, b) = (cx.eval_in_f32(0), cx.eval_in_f32(1));
        Some(BgValue::Bool(if op.greater {
            a > b
        } else if op.equal {
            a == b
        } else {
            a < b
        }))
    }
}

/// Отрицание.
pub struct Not;

impl BgNodeDef for Not {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "not"
    }
    fn title(&self) -> &'static str {
        "Отрицание"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        NOT_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        BOOL_RES
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::Bool(!cx.eval_in_bool(0)))
    }
}

/// И.
pub struct And;

impl BgNodeDef for And {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "and"
    }
    fn title(&self) -> &'static str {
        "И"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        AND_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        BOOL_RES
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::Bool(cx.eval_in_bool(0) && cx.eval_in_bool(1)))
    }
}

/// Вектор из трёх чисел.
pub struct MakeVec3;

impl BgNodeDef for MakeVec3 {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "make-vec3"
    }
    fn title(&self) -> &'static str {
        "Вектор из x,y,z"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        XYZ_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        VEC3_VAL
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::Vec3([
            cx.eval_in_f32(0),
            cx.eval_in_f32(1),
            cx.eval_in_f32(2),
        ]))
    }
}

/// Разбор вектора на компоненты (выходы x/y/z).
pub struct BreakVec3;

impl BgNodeDef for BreakVec3 {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "break-vec3"
    }
    fn title(&self) -> &'static str {
        "Компоненты вектора"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        VEC3_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        XYZ_OUT
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let [x, y, z] = cx.eval_in_vec3(0);
        Some(BgValue::F32(match port {
            0 => x,
            1 => y,
            _ => z,
        }))
    }
}

/// Поэлементное сложение векторов.
pub struct Vec3Add;

impl BgNodeDef for Vec3Add {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "vec3-add"
    }
    fn title(&self) -> &'static str {
        "Сложение векторов"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        AB_VEC3_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        VEC3_VAL
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let (a, b) = (cx.eval_in_vec3(0), cx.eval_in_vec3(1));
        Some(BgValue::Vec3([a[0] + b[0], a[1] + b[1], a[2] + b[2]]))
    }
}

/// Поэлементная разность векторов.
pub struct Vec3Sub;

impl BgNodeDef for Vec3Sub {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "vec3-sub"
    }
    fn title(&self) -> &'static str {
        "Разность векторов"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        AB_VEC3_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        VEC3_VAL
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let (a, b) = (cx.eval_in_vec3(0), cx.eval_in_vec3(1));
        Some(BgValue::Vec3([a[0] - b[0], a[1] - b[1], a[2] - b[2]]))
    }
}

/// Вектор × число.
pub struct Vec3Scale;

impl BgNodeDef for Vec3Scale {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "vec3-scale"
    }
    fn title(&self) -> &'static str {
        "Вектор × число"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        SCALE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        VEC3_VAL
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let (a, s) = (cx.eval_in_vec3(0), cx.eval_in_f32(1));
        Some(BgValue::Vec3([a[0] * s, a[1] * s, a[2] * s]))
    }
}

/// Нормализация (нулевой вектор остаётся нулевым).
pub struct NormalizeVec3;

impl BgNodeDef for NormalizeVec3 {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "normalize-vec3"
    }
    fn title(&self) -> &'static str {
        "Нормализовать"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        VEC3_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        VEC3_VAL
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let v = glam::Vec3::from_array(cx.eval_in_vec3(0));
        Some(BgValue::Vec3(v.normalize_or_zero().to_array()))
    }
}

/// Ограничение длины вектора без изменения более коротких значений.
pub struct ClampVec3Length;

impl BgNodeDef for ClampVec3Length {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "clamp-vec3-length"
    }
    fn title(&self) -> &'static str {
        "Ограничить длину"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        CLAMP_VEC3_LENGTH_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        VEC3_VAL
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let v = glam::Vec3::from_array(cx.eval_in_vec3(0));
        let max = cx.eval_in_f32(1).max(0.0);
        Some(BgValue::Vec3(v.clamp_length_max(max).to_array()))
    }
}

/// Длина вектора.
pub struct Vec3Length;

impl BgNodeDef for Vec3Length {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "vec3-length"
    }
    fn title(&self) -> &'static str {
        "Длина вектора"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        VEC3_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_RES
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let v = glam::Vec3::from_array(cx.eval_in_vec3(0));
        Some(BgValue::F32(v.length()))
    }
}

/// Приближение вектора к цели не более чем на max_delta, без overshoot.
pub struct MoveTowardVec3;

impl BgNodeDef for MoveTowardVec3 {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "move-toward-vec3"
    }
    fn title(&self) -> &'static str {
        "Вектор к цели"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        MOVE_TOWARD_VEC3_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        VEC3_VAL
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let current = glam::Vec3::from_array(cx.eval_in_vec3(0));
        let target = glam::Vec3::from_array(cx.eval_in_vec3(1));
        let max_delta = cx.eval_in_f32(2).max(0.0);
        let delta = target - current;
        let distance = delta.length();
        let scale = if distance > 1e-6 {
            (max_delta / distance).min(1.0)
        } else {
            1.0
        };
        Some(BgValue::Vec3((current + delta * scale).to_array()))
    }
}

/// Синус (аргумент в радианах).
pub struct Sin;

impl BgNodeDef for Sin {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "sin"
    }
    fn title(&self) -> &'static str {
        "Синус"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        A_F32_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_RES
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::F32(cx.eval_in_f32(0).sin()))
    }
}

/// Косинус (аргумент в радианах).
pub struct Cos;

impl BgNodeDef for Cos {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "cos"
    }
    fn title(&self) -> &'static str {
        "Косинус"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        A_F32_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_RES
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::F32(cx.eval_in_f32(0).cos()))
    }
}

/// Зажим в диапазон [мин, макс].
pub struct Clamp;

impl BgNodeDef for Clamp {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "clamp"
    }
    fn title(&self) -> &'static str {
        "Зажим"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        CLAMP_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_RES
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let (a, min, max) = (cx.eval_in_f32(0), cx.eval_in_f32(1), cx.eval_in_f32(2));
        Some(BgValue::F32(a.clamp(min, max)))
    }
}

/// Модуль числа.
pub struct Abs;

impl BgNodeDef for Abs {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "abs"
    }
    fn title(&self) -> &'static str {
        "Модуль"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Math
    }
    fn inputs(&self) -> &'static [BgPort] {
        A_F32_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        F32_RES
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::F32(cx.eval_in_f32(0).abs()))
    }
}

// ─── Ввод-составные (data) ───────────────────────────────────────────────

/// Дельта мыши за кадр, px: выходы dx/dy.
pub struct LookInput;

impl BgNodeDef for LookInput {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "look-input"
    }
    fn title(&self) -> &'static str {
        "Мышь"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        const O: &[BgPort] = &[data_out("dx", BgType::F32), data_out("dy", BgType::F32)];
        O
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let (dx, dy) = cx.frame.input.look();
        Some(BgValue::F32(if port == 0 { dx } else { dy }))
    }
}

/// Вибрация геймпада (rumble): моторы 0..1 на заданное число секунд.
/// Запрос уходит хосту (у графов нет выхода на устройство) — хост дренит
/// очередь к gilrs после update. Без геймпада/ff — тихий no-op.
pub struct PadRumble;

impl BgNodeDef for PadRumble {
    fn kind_id(&self) -> &'static str {
        "pad-rumble"
    }
    fn title(&self) -> &'static str {
        "Геймпад: вибрация"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        const P: &[BgPort] = &[
            exec_port("пуск"),
            data_in("сильный", BgValue::F32(0.8)),
            data_in("слабый", BgValue::F32(0.4)),
            data_in("секунды", BgValue::F32(0.3)),
        ];
        P
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        // E0499: пины вычисляем ДО заёма host (по образцу PlaySound).
        let strong = cx.eval_in_f32(1);
        let weak = cx.eval_in_f32(2);
        let seconds = cx.eval_in_f32(3);
        cx.host.pad_rumble(strong, weak, seconds);
        cx.next();
    }
}

/// Оси WASD (forward, strafe, up — по −1..1).
pub struct MoveInput;

impl BgNodeDef for MoveInput {
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn kind_id(&self) -> &'static str {
        "move-input"
    }
    fn title(&self) -> &'static str {
        "Оси WASD"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        NONE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        VEC3_VAL
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        Some(BgValue::Vec3(cx.frame.input.move_axes()))
    }
}

// ─── Реестр ──────────────────────────────────────────────────────────────

/// Все яровые дефы (для сборки смешанного реестра graphon_app; порядок —
/// регистрации, палитра сортирует по категориям сама).
pub fn core_defs() -> Vec<Arc<dyn BgNodeDef>> {
    let mut defs: Vec<Arc<dyn BgNodeDef>> = vec![
        // События
        Arc::new(OnStart),
        Arc::new(OnUpdate),
        Arc::new(OnFixedUpdate),
        Arc::new(OnPrePhysics),
        Arc::new(OnKey),
        Arc::new(OnCollision),
        Arc::new(OnDeath),
        Arc::new(OnDamageTaken),
        Arc::new(OnEvent),
        Arc::new(OnAnimEvent),
        Arc::new(OnMachineEvent),
        Arc::new(OnMachineAnimEvent),
        Arc::new(OnMachineMarker),
        // Поток
        Arc::new(Branch),
        Arc::new(Sequence),
        Arc::new(While),
        Arc::new(For),
        Arc::new(LoopTransfer {
            control: LoopControl::Break,
        }),
        Arc::new(LoopTransfer {
            control: LoopControl::Continue,
        }),
        Arc::new(Delay),
        Arc::new(Wait),
        Arc::new(crate::async_task::AsyncHash),
        Arc::new(crate::async_task::CancelAsync),
        Arc::new(Log),
        // Действия мир-независимые
        Arc::new(SetVar),
        Arc::new(SetVarVec3),
        Arc::new(SetVarBool),
        Arc::new(SendEvent),
        Arc::new(SaveGame),
        Arc::new(LoadGame),
        Arc::new(ListSaves),
        Arc::new(LoadScene),
        Arc::new(QuitApp),
        // Данные
        Arc::new(ConstantScalar),
        Arc::new(ConstantBool),
        Arc::new(ConstantVec3),
        Arc::new(ConstantStr),
        Arc::new(ConstantEntity),
        Arc::new(GetVar),
        Arc::new(GetVarVec3),
        Arc::new(GetVarBool),
        Arc::new(SelfEntity),
        Arc::new(OtherEntity),
        Arc::new(CollisionImpulse),
        Arc::new(DeltaTime),
        Arc::new(Time),
        Arc::new(IsGrounded),
        Arc::new(CanStand),
        Arc::new(IsAction),
        Arc::new(ActionPressed),
        Arc::new(AxisInput),
        Arc::new(LookInput),
        Arc::new(MoveInput),
        Arc::new(PadRumble),
        // Мир-ноды поверх BgHost (декомпозиция: trait-путь без downcast)
        Arc::new(crate::host_nodes::Translate),
        Arc::new(crate::host_nodes::Rotate),
        Arc::new(crate::host_nodes::SetEnabled),
        Arc::new(crate::host_nodes::SetPosition),
        Arc::new(crate::host_nodes::CameraLookAt),
        Arc::new(crate::host_nodes::SetCameraFov),
        Arc::new(crate::host_nodes::MoveCharacter),
        Arc::new(crate::host_nodes::SpawnObject),
        Arc::new(crate::host_nodes::SpawnLight),
        Arc::new(crate::host_nodes::Destroy),
        Arc::new(crate::host_nodes::SetEntityVar),
        // Математика
        Arc::new(Add),
        Arc::new(Subtract),
        Arc::new(Multiply),
        Arc::new(Divide),
        Arc::new(Lerp),
        Arc::new(Compare),
        Arc::new(Not),
        Arc::new(And),
        Arc::new(MakeVec3),
        Arc::new(BreakVec3),
        Arc::new(Vec3Add),
        Arc::new(Vec3Sub),
        Arc::new(Vec3Scale),
        Arc::new(NormalizeVec3),
        Arc::new(ClampVec3Length),
        Arc::new(Vec3Length),
        Arc::new(MoveTowardVec3),
        Arc::new(Sin),
        Arc::new(Cos),
        Arc::new(Clamp),
        Arc::new(Abs),
    ];
    // Мир-чтения и теги поверх BgHost (декомпозиция доменных видов)
    defs.extend(crate::time_nodes::definitions());
    defs.extend(crate::world_read_nodes::world_read_defs());
    defs.extend(crate::physics_nodes::physics_defs());
    defs.extend(crate::spline_nodes::spline_defs());
    defs.extend(crate::vehicle_api_nodes::vehicle_api_defs());
    defs.extend(crate::vehicle_nodes::vehicle_defs());
    defs.extend(crate::vehicle_camera::vehicle_camera_defs());
    // Звук и анимация поверх BgHost (декомпозиция доменных видов)
    defs.extend(crate::audio_nodes::audio_defs());
    defs.extend(crate::anim_nodes::anim_defs());
    // Связь графов поверх BgHost (бой/навигация — домен graphon_app)
    defs.extend(crate::nav_nodes::nav_defs());
    defs.extend(crate::variable_nodes::definitions());
    defs
}

/// Реестр только с яровыми нодами (тесты ядра; приложение смешивает с
/// доменными дефами graphon_app).
pub fn core_registry() -> BgNodeRegistry {
    let mut r = BgNodeRegistry::new();
    for def in core_defs() {
        r.register(def);
    }
    r
}
