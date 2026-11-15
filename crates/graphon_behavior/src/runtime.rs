//! Рантайм-состояние инстанса графа: переменные, отложенные Delay,
//! scratch-слоты интерпретатора, локальное состояние нод, трассировка
//! отладчика. Логика тика (активации/продолжения) — ниже в этом модуле.

use crate::compile::BgPlan;
use crate::cx::ExecCx;
use crate::host::{BgEvent, BgFrame, BgHost};
use crate::model::{BehaviorGraph, BgValue};
use std::any::Any;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;

/// Лимит exec-шагов на тик одной сущности (защита от цикла без Delay).
pub const BG_STEP_LIMIT: u32 = 1000;

/// Ёмкость кольца журнала трассировки на инстанс.
pub const BG_TRACE_EVENTS: usize = 256;

/// Результат хитскана живёт в [`crate::host`] (хост-тип); здесь путь —
/// для совместимости прежних импортов.
pub use crate::host::BgRayHit;

/// Инбокс событий кадра: пролог [`tick`] сканирует `frame.events` один
/// раз и складывает первый результат каждого вида — read-ноды читают из
/// структуры, рантайм не заводит поле под каждый вид события. Payload
/// пользовательских событий живёт per-node (`payloads`) — пишет сама
/// нода OnEvent в activates_frame.
#[derive(Debug, Default, Clone, Copy)]
pub struct BgFrameEvents {
    /// Второй участник первого столкновения кадра (OtherEntity читает;
    /// вне OnCollision — 0, читается как своя сущность).
    pub collision_other: u64,
    /// Импульс удара первого OnCollision кадра (CollisionImpulse; вне
    /// OnCollision — 0).
    pub collision_impulse: f32,
    /// Первый урон по своей сущности кадра (боевая система на переменных):
    /// (источник, величина); читает OnDamageTaken.
    pub damage: Option<(u64, f32)>,
}

/// Состояние исполнения графа на сущности: переменные, отложенные Delay,
/// флаг «OnStart уже активирован». Заводится в start_play, не сериализуется
/// и не клонируется (локальное состояние нод — `Box<dyn Any>`).
#[derive(Debug, Default)]
pub struct BgRuntime {
    /// Живые значения переменных (порядок — как в графе; тип каждой —
    /// тип её стартового значения).
    pub vars: Vec<BgValue>,
    /// Отложенные продолжения Delay: (игровое время продолжения, узел).
    pub pending: Vec<(f32, u64)>,
    /// OnStart отработал.
    pub started: bool,
    /// grounded последнего MoveCharacter сущности (IsGrounded читает;
    /// один контроллер на сущность — паритет). Единственный кросс-узловой
    /// скрэтч (пишет MoveCharacter, читает другая нода) — поэтому поле,
    /// а не local узла.
    pub last_grounded: bool,
    /// Инбокс событий кадра ([`BgFrameEvents`]); сбрасывается в начале
    /// tick и заново наполняется сканом frame.events.
    pub events: BgFrameEvents,
    /// Payload нод кадра: id ноды → результат её действия этого тика
    /// (выстрел Weapon, вызов RunGraph). Пишет и читает та же нода —
    /// две одноимённые ноды графа не перекрываются. Очищается в начале
    /// tick; персистентное состояние нод — `local`.
    pub payloads: HashMap<u64, Box<dyn Any + Send>>,
    /// Локальное состояние нод (боезапас Weapon, путь MoveTo, кулдауны
    /// Chase): id ноды → состояние своего вида. Заводится лениво дефом
    /// ([`BgRuntime::local_entry`]); ядро содержимое не интерпретирует.
    pub local: HashMap<u64, Box<dyn Any + Send>>,
    /// Шаги текущего тика (лимит [`BG_STEP_LIMIT`]).
    pub steps: u32,
    /// Раз предупреждённые сообщения (лимит шагов, нет переменной).
    warned: HashSet<&'static str>,
    /// Трассировка отладчика графов: пишется при BgFrame::trace.
    pub trace: BgTrace,
    /// Глубина вложенности подграфов (RunGraph персистентный +1 на
    /// уровень; защита от циклов вызовов).
    pub depth: u8,
}

impl BgRuntime {
    /// Начальное состояние под граф: переменные — стартовые значения.
    pub fn from_graph(g: &BehaviorGraph) -> Self {
        BgRuntime {
            vars: g.vars.iter().map(|v| v.value.clone()).collect(),
            ..Default::default()
        }
    }

    /// То же с per-instance оверрайдом стартовых значений (script_params
    /// в .ges). Неизвестное имя или чужой тип — warn, переменная
    /// остаётся со стартовым значением.
    pub fn from_graph_with(g: &BehaviorGraph, params: &BTreeMap<String, BgValue>) -> Self {
        let mut rt = Self::from_graph(g);
        for (name, value) in params {
            match g.vars.iter().position(|v| &v.name == name) {
                None => {
                    log::warn!(
                        "скрипт «{}»: параметр «{name}» — такой переменной нет",
                        g.name
                    )
                }
                Some(i) => {
                    if rt.vars[i].ty() == value.ty() {
                        rt.vars[i] = value.clone();
                    } else {
                        log::warn!(
                            "скрипт «{}»: параметр «{name}»: {:?} вместо {}",
                            g.name,
                            value,
                            rt.vars[i].ty()
                        );
                    }
                }
            }
        }
        rt
    }

    /// Индекс переменной по имени (порядок vars = порядок графа).
    pub fn var_index(plan: &BgPlan, name: &str) -> Option<usize> {
        plan.graph.vars.iter().position(|v| v.name == name)
    }

    /// Чтение f32-переменной. Нет или не тот тип — 0 + warn раз.
    pub fn get_var(&mut self, plan: &BgPlan, name: &str) -> f32 {
        let i = match Self::var_index(plan, name) {
            Some(i) => i,
            None => {
                self.warn_once("var-read", format!("переменная «{name}» не объявлена"));
                return 0.0;
            }
        };
        match self.vars.get(i) {
            Some(BgValue::F32(v)) => *v,
            Some(other) => {
                self.warn_once(
                    "var-read",
                    format!("переменная «{name}»: ждали f32, а она {}", other.ty()),
                );
                0.0
            }
            None => 0.0,
        }
    }

    /// Чтение Vec3-переменной. Нет или не тот тип — ноль + warn раз.
    pub fn get_var_vec3(&mut self, plan: &BgPlan, name: &str) -> [f32; 3] {
        let i = match Self::var_index(plan, name) {
            Some(i) => i,
            None => {
                self.warn_once("var-read", format!("переменная «{name}» не объявлена"));
                return [0.0; 3];
            }
        };
        match self.vars.get(i) {
            Some(BgValue::Vec3(v)) => *v,
            Some(other) => {
                self.warn_once(
                    "var-read",
                    format!("переменная «{name}»: ждали vec3, а она {}", other.ty()),
                );
                [0.0; 3]
            }
            None => [0.0; 3],
        }
    }

    /// Чтение строковой переменной. Нет или не тот тип — пустая + warn.
    pub fn get_var_str(&mut self, plan: &BgPlan, name: &str) -> String {
        let i = match Self::var_index(plan, name) {
            Some(i) => i,
            None => {
                self.warn_once("var-read", format!("переменная «{name}» не объявлена"));
                return String::new();
            }
        };
        match self.vars.get(i) {
            Some(BgValue::Str(v)) => v.clone(),
            Some(other) => {
                self.warn_once(
                    "var-read",
                    format!("переменная «{name}»: ждали строку, а она {}", other.ty()),
                );
                String::new()
            }
            None => String::new(),
        }
    }

    /// Запись переменной (тип значения должен совпадать с объявленным).
    pub fn set_var(&mut self, plan: &BgPlan, name: &str, value: BgValue) {
        let i = match Self::var_index(plan, name) {
            Some(i) => i,
            None => {
                self.warn_once("var-write", format!("переменная «{name}» не объявлена"));
                return;
            }
        };
        match self.vars.get_mut(i) {
            Some(slot) if slot.ty() == value.ty() => *slot = value,
            Some(_) => self.warn_once(
                "var-write",
                format!("переменная «{name}»: тип значения не совпал"),
            ),
            None => {}
        }
    }

    /// Предупредить один раз на тик-сессию (лог не заливается).
    pub fn warn_once(&mut self, key: &'static str, msg: impl fmt::Display) {
        if self.warned.insert(key) {
            log::warn!("скрипт: {msg}");
        }
    }

    /// Локальное состояние ноды: чтение (None — ещё не заводилось).
    pub fn local_ref<T: Any + Send>(&self, node: u64) -> Option<&T> {
        self.local.get(&node)?.downcast_ref::<T>()
    }

    /// Локальное состояние ноды: мутабельное чтение.
    pub fn local_mut<T: Any + Send>(&mut self, node: u64) -> Option<&mut T> {
        self.local.get_mut(&node)?.downcast_mut::<T>()
    }

    /// Локальное состояние ноды: заводится лениво (`make` — при первом
    /// обращении). Повторный вызов с другим T на том же id — паника
    /// (вид ноды по id один).
    pub fn local_entry<T: Any + Send>(&mut self, node: u64, make: impl FnOnce() -> T) -> &mut T {
        self.local
            .entry(node)
            .or_insert_with(|| Box::new(make()))
            .downcast_mut::<T>()
            .expect("local: под одним id ноды два разных состояния")
    }

    /// Снять локальное состояние ноды (прибыл MoveTo, нода погашена).
    /// Возвращает, было ли что снимать.
    pub fn local_remove(&mut self, node: u64) -> bool {
        self.local.remove(&node).is_some()
    }

    /// Локальное состояние ноды: записать целиком (перезапись — например,
    /// перестроенный путь MoveTo).
    pub fn local_set<T: Any + Send>(&mut self, node: u64, value: T) {
        self.local.insert(node, Box::new(value));
    }

    /// Payload ноды кадра: чтение (None — нода в этом тике не писала).
    pub fn payload_ref<T: Any + Send>(&self, node: u64) -> Option<&T> {
        self.payloads.get(&node)?.downcast_ref::<T>()
    }

    /// Payload ноды кадра: записать целиком (перезапись — повторное
    /// действие той же ноды в тике).
    pub fn payload_set<T: Any + Send>(&mut self, node: u64, value: T) {
        self.payloads.insert(node, Box::new(value));
    }
}

// ─── Трассировка отладчика ───────────────────────────────────────────────

/// Вид события трассировки: одна запись журнала исполнения.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BgTraceEventKind {
    /// Событие кадра активировало ноду (OnStart/OnUpdate/OnKey/…).
    Activated,
    /// Нода исполнена по exec-ребру.
    Exec,
    /// Delay отложил продолжение (секунды до созревания).
    DelaySchedule(f32),
    /// Delay созрел, продолжение пошло дальше.
    DelayResume,
}

/// Запись журнала исполнения (кольцо [`BG_TRACE_EVENTS`] на инстанс).
#[derive(Clone, Copy, Debug)]
pub struct BgTraceEvent {
    /// Игровое время события (сек от старта Play).
    pub at: f32,
    /// id ноды (как в файле графа).
    pub node: u64,
    /// Вид события.
    pub kind: BgTraceEventKind,
}

/// «Нода исполнялась»: время последнего exec, тик и суммарный счётчик.
#[derive(Clone, Copy, Debug, Default)]
pub struct BgFiredInfo {
    /// Игровое время последнего исполнения.
    pub at: f32,
    /// Номер тика инстанса последнего исполнения.
    pub tick: u64,
    /// Сколько раз исполнялась за сессию Play.
    pub count: u64,
}

/// Трассировка отладчика графов: живёт в [`BgRuntime`] на сущность, пишется
/// только при включённом [`BgFrame::trace`]. Не сериализуется; при
/// выключенном флаге — стоимость одна проверка bool.
#[derive(Clone, Debug, Default)]
pub struct BgTrace {
    /// Счётчик тиков инстанса (инкремент на тик под трассировкой).
    pub tick: u64,
    /// id ноды → когда исполнялась в последний раз и сколько раз всего.
    pub fired: HashMap<u64, BgFiredInfo>,
    /// Последние вычисленные значения пинов: (нода, is_input, порт).
    /// Входы — значение на момент чтения («watch»), выходы — на момент
    /// вычисления; один подграф может перезаписаться за тик несколько раз.
    pub pin_values: HashMap<(u64, bool, u8), BgValue>,
    /// Журнал исполнения (кольцо).
    pub events: VecDeque<BgTraceEvent>,
}

impl BgTrace {
    /// Запись в кольцо журнала (обрезка сверху капа).
    pub(crate) fn push(&mut self, at: f32, node: u64, kind: BgTraceEventKind) {
        if self.events.len() >= BG_TRACE_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(BgTraceEvent { at, node, kind });
    }

    /// Нода исполнена: свежесть, счётчик, журнал.
    pub(crate) fn exec(&mut self, at: f32, node: u64) {
        let e = self.fired.entry(node).or_default();
        e.at = at;
        e.tick = self.tick;
        e.count += 1;
        self.push(at, node, BgTraceEventKind::Exec);
    }
}

/// Короткая строка значения для оверлея отладчика (подпись у пина).
pub fn format_bg_value(v: &BgValue) -> String {
    match v {
        BgValue::F32(x) => format!("{x:.2}"),
        BgValue::Bool(b) => if *b { "✓" } else { "✗" }.to_string(),
        BgValue::Vec3(a) => format!("({:.1}, {:.1}, {:.1})", a[0], a[1], a[2]),
        BgValue::Entity(id) => format!("#{id}"),
        // Пин-подпись: длинные строки режем, чтобы не раздувать ноду.
        BgValue::Str(s) => {
            let t: String = s.chars().take(20).collect();
            if s.chars().count() > 20 {
                format!("«{t}…»")
            } else {
                format!("«{t}»")
            }
        }
    }
}

/// Снимок трассировки одного инстанса для оверлея отладчика: панель
/// клонирует его на кадр из world (viewer не держит ссылку на World).
#[derive(Clone, Debug, Default)]
pub struct BgInstanceSnapshot {
    /// Сущность-носитель скрипта.
    pub entity: u64,
    /// Имя сущности (объект/камера/свет/пустышка).
    pub name: String,
    /// Счётчик тиков инстанса.
    pub tick: u64,
    /// id ноды → когда исполнялась в последний раз и сколько раз всего.
    pub fired: HashMap<u64, BgFiredInfo>,
    /// Последние вычисленные значения пинов: (нода, is_input, порт).
    pub pin_values: HashMap<(u64, bool, u8), BgValue>,
    /// Журнал исполнения (копия кольца).
    pub events: Vec<BgTraceEvent>,
}

/// Снимок трассировки всех инстансов одного графа (оверлей отладчика).
#[derive(Clone, Debug, Default)]
pub struct BgDebugSnapshot {
    /// Игровое время Play (свежесть подсветки; на паузе заморожено).
    pub play_time: f32,
    /// Инстансы графа в мире (пусто — граф не назначен/не в Play).
    pub instances: Vec<BgInstanceSnapshot>,
}

// ─── Интерпретатор ───────────────────────────────────────────────────────
//
// Исполнение — тик из world.rs (play_bg_tick): активации событий кадра,
// возобновление созревших Delay, exec-проход от активации. Мир адресуется
// через [`BgHost`]; мутации — только ноды-действия, data-подграф чистый,
// КРОМЕ read-нод — они получают `&dyn BgHost` в момент вычисления.

/// Тик одного скрипта одной сущности (порядок аргументов — паритет v1:
/// контекст кадра последним). Порядок исполнения: возобновлённые Delay →
/// активации (OnStart — раз на инстанс, затем событийные дефы кадра);
/// активации — по возрастанию id нод (детерминизм от раскладки файла не
/// зависит).
pub fn tick(
    host: &mut dyn BgHost,
    self_id: u64,
    plan: &BgPlan,
    rt: &mut BgRuntime,
    frame: &BgFrame,
) {
    if rt.depth > 8 {
        rt.warn_once(
            "tick-depth",
            "слишком глубокая вложенность подграфов (цикл вызовов?) — тик пропущен",
        );
        return;
    }
    rt.steps = 0;
    if frame.trace {
        rt.trace.tick += 1;
    }
    // Scratch кадра: payload нод (выстрел, вызов подграфа) очищается
    // целиком; инбокс событий заново наполняется сканом ниже
    // (OnCollision/OnDamageTaken/OnEvent читают rt.events).
    rt.payloads.clear();
    rt.events = BgFrameEvents::default();
    for ev in frame.events {
        let BgEvent::CollisionStart { a, b, impulse } = ev else {
            continue;
        };
        let o = if *a == self_id {
            *b
        } else if *b == self_id {
            *a
        } else {
            continue;
        };
        rt.events.collision_other = o;
        rt.events.collision_impulse = *impulse;
        break;
    }
    // Первый урон по своей сущности за кадр — для OnDamageTaken.
    for ev in frame.events {
        let BgEvent::Damage {
            target,
            killer,
            amount,
        } = ev
        else {
            continue;
        };
        if *target == self_id {
            rt.events.damage = Some((*killer, *amount));
            break;
        }
    }
    // Персистентные подграфы (RunGraph «персистентный»): тик до активаций
    // основной графа — отложенные ноды подграфа доигрывают по кадрам.
    for n in &plan.graph.nodes {
        if let Some(def) = plan.node_defs.get(&n.id) {
            def.tick_persistent(n, host, self_id, rt, frame);
        }
    }
    // Активации кадра.
    let mut activations: Vec<(u64, u32)> = Vec::new();
    if !rt.started {
        rt.started = true;
        for n in &plan.graph.nodes {
            let Some(def) = plan.node_defs.get(&n.id) else {
                continue;
            };
            if def.is_event() && def.activates_on_start(n) {
                activations.push((n.id, 0));
            }
        }
    }
    for n in &plan.graph.nodes {
        let Some(def) = plan.node_defs.get(&n.id) else {
            continue;
        };
        if !def.is_event() {
            continue;
        }
        if def.activates_frame(n, frame, self_id, rt) {
            activations.push((n.id, 0));
        }
    }
    activations.sort_unstable();
    // Возобновление Delay — до свежих активаций (порядок кадра стабильный).
    let due: Vec<u64> = rt
        .pending
        .iter()
        .filter(|(t, _)| *t <= frame.play_time)
        .map(|(_, n)| *n)
        .collect();
    rt.pending.retain(|(t, _)| *t > frame.play_time);
    let other = rt.events.collision_other;
    let mut cx = ExecCx {
        host,
        self_id,
        other,
        plan,
        rt,
        frame,
        node: 0,
    };
    for node in due {
        if frame.trace {
            cx.rt
                .trace
                .push(frame.play_time, node, BgTraceEventKind::DelayResume);
        }
        walk(&mut cx, node, 0);
    }
    for (node, port) in activations {
        if frame.trace {
            cx.rt
                .trace
                .push(frame.play_time, node, BgTraceEventKind::Activated);
        }
        walk(&mut cx, node, port);
    }
}

/// Исполнение exec-выхода (узел, порт): продолжения по рёбрам.
pub(crate) fn walk(cx: &mut ExecCx, from_node: u64, from_port: u32) {
    let plan = cx.plan;
    let Some(edges) = plan.exec_outs.get(&(from_node, from_port)) else {
        return;
    };
    for edge in edges {
        exec_node(cx, edge.to_node);
    }
}

/// Исполнение ноды-цели: рукав дефа + переход по «далее» (деф сам).
pub(crate) fn exec_node(cx: &mut ExecCx, node_id: u64) {
    cx.rt.steps += 1;
    if cx.rt.steps > BG_STEP_LIMIT {
        cx.rt.warn_once(
            "steps",
            "лимит шагов скрипта — ветка оборвана (цикл без Delay?)",
        );
        return;
    }
    let plan = cx.plan;
    let Some(node) = plan.graph.node(node_id) else {
        return;
    };
    if cx.frame.trace {
        cx.rt.trace.exec(cx.frame.play_time, node_id);
    }
    let Some(def) = plan.node_defs.get(&node_id) else {
        return;
    };
    cx.node = node_id;
    def.exec(node, cx);
}
