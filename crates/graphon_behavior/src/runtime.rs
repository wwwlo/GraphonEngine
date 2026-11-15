//! Рантайм-состояние инстанса графа: переменные, отложенные Delay,
//! scratch-слоты интерпретатора, локальное состояние нод, трассировка
//! отладчика. Логика тика (активации/продолжения) — ниже в этом модуле.

use crate::compile::BgPlan;
use crate::cx::ExecCx;
use crate::host::{BgEvent, BgFrame, BgHost};
use crate::model::{BehaviorGraph, BgCustomData, BgValue};
use std::any::Any;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::Arc;

/// Лимит exec-шагов на тик одной сущности (защита от цикла без Delay).
pub const BG_STEP_LIMIT: u32 = 1000;

/// Ёмкость кольца журнала трассировки на инстанс.
pub const BG_TRACE_EVENTS: usize = 256;

/// Результат последнего Raycast: цель, дистанция, точка, нормаль.
#[derive(Clone, Copy, Debug)]
pub struct BgRayHit {
    pub target: u64,
    pub dist: f32,
    pub point: glam::Vec3,
    pub normal: glam::Vec3,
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
    /// Второй участник последнего столкновения кадра (OtherEntity читает;
    /// вне OnCollision — 0, читается как своя сущность).
    pub last_other: u64,
    /// grounded последнего MoveCharacter сущности (IsGrounded читает;
    /// один контроллер на сущность — паритет).
    pub last_grounded: bool,
    /// Импульс удара последнего OnCollision текущего кадра (нода
    /// CollisionImpulse; вне OnCollision — 0).
    pub last_impulse: f32,
    /// Результат последнего Raycast сущности: (цель, дистанция, точка,
    /// нормаль); None — ещё не пускали/мимо, читается как нули (цель 0).
    pub last_ray: Option<BgRayHit>,
    /// Последний урон по своей сущности в этом кадре (боевая система на
    /// переменных): (источник, величина); data-выходы ноды OnDamageTaken.
    /// Сбрасывается в начале tick, как last_impulse.
    pub last_damage: Option<(u64, f32)>,
    /// Последнее пользовательское событие кадра для своей сущности (связь
    /// .geb): data-выходы ноды «При событии» читают слоты. Сброс в начале
    /// tick, как last_damage.
    pub last_custom: Option<BgCustomData>,
    /// Рантайм и план последнего «Вызвать граф»: data-выходы ноды (порты
    /// 2..5) читают переменные подграфа ПОСЛЕ исполнения — вызов как
    /// функция: входы → переменные, выходы ← переменные. Box: иначе
    /// BgRuntime рекурсивен по размеру. Сброс в начале tick.
    pub last_run: Option<(Arc<BgPlan>, Box<BgRuntime>)>,
    /// id последнего SpawnLight ноды (выход «свет» читает); 0 — спавна
    /// не было.
    pub last_spawned: u64,
    /// Произошёл ли выстрел последнего exec ноды Weapon (data-выход
    /// «выстрел» читает).
    pub weapon_fired: bool,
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
}

impl BgRuntime {
    /// Начальное состояние под граф: переменные — стартовые значения.
    pub fn from_graph(g: &BehaviorGraph) -> Self {
        BgRuntime {
            vars: g.vars.iter().map(|v| v.value).collect(),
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
                        rt.vars[i] = *value;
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
    rt.steps = 0;
    if frame.trace {
        rt.trace.tick += 1;
    }
    // Scratch-слоты кадра: второй участник + импульс столкновения
    // (OnCollision/OtherEntity/CollisionImpulse), первый урон
    // (OnDamageTaken), payload события (OnEvent), вызов подграфа, выстрел.
    rt.last_impulse = 0.0;
    rt.last_other = 0;
    rt.last_damage = None;
    rt.last_custom = None;
    rt.last_run = None;
    rt.weapon_fired = false;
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
        rt.last_other = o;
        rt.last_impulse = *impulse;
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
            rt.last_damage = Some((*killer, *amount));
            break;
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
    let other = rt.last_other;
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
