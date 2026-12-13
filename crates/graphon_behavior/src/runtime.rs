//! Рантайм-состояние инстанса графа: переменные, отложенные Delay,
//! scratch-слоты интерпретатора, локальное состояние нод, трассировка
//! отладчика. Логика тика (активации/продолжения) — ниже в этом модуле.

use crate::compile::BgPlan;
use crate::cx::ExecCx;
use crate::host::{BgFrame, BgHost};
use crate::model::{BehaviorGraph, BgValue};
use serde::{Deserialize, Serialize};
use std::any::Any;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;

/// Лимит exec-шагов на тик одной сущности (защита от цикла без Delay).
pub const BG_STEP_LIMIT: u32 = 1000;

/// Cooperative slice size for transferable action graphs.
pub const BG_PORTABLE_SLICE: u32 = 32;

/// Inclusive integer range supported by the graph's F32 data ports.
const FOR_EXACT_LIMIT: i64 = 1 << 24;

/// A live For iteration. stack_index identifies its resume marker.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BgForFrame {
    pub node: u64,
    pub stack_index: usize,
    pub current: i64,
    pub end: i64,
    pub step: i64,
}
impl BgForFrame {
    pub(crate) fn new(
        node: u64,
        stack_index: usize,
        start: f32,
        end: f32,
        step: f32,
    ) -> Option<Self> {
        fn exact(value: f32) -> Option<i64> {
            (value.is_finite() && value.fract() == 0.0 && value.abs() <= FOR_EXACT_LIMIT as f32)
                .then(|| value as i64)
        }
        let frame = Self {
            node,
            stack_index,
            current: exact(start)?,
            end: exact(end)?,
            step: exact(step)?,
        };
        (frame.step != 0).then_some(frame)
    }
    pub(crate) fn in_range(&self) -> bool {
        if self.step > 0 {
            self.current < self.end
        } else {
            self.current > self.end
        }
    }
    pub(crate) fn valid(&self) -> bool {
        (-FOR_EXACT_LIMIT..=FOR_EXACT_LIMIT).contains(&self.current)
            && (-FOR_EXACT_LIMIT..=FOR_EXACT_LIMIT).contains(&self.end)
            && (-FOR_EXACT_LIMIT..=FOR_EXACT_LIMIT).contains(&self.step)
            && self.step != 0
            && self.in_range()
    }
}

/// A suspended delay, expressed in the shared fixed simulation clock.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BgWaitFrame {
    pub node: u64,
    pub wake_tick: u64,
    pub tick_micros: u64,
}

/// Transactional direct transform in canonical simulation coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BgPoseChange {
    pub base: [f32; 3],
    pub position: [f32; 3],
}
impl BgPoseChange {
    pub fn valid(&self) -> bool {
        self.base
            .iter()
            .chain(&self.position)
            .all(|v| v.is_finite())
    }
}

/// The active fresh call owns its independent variables and continuation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BgCallFrame {
    pub node: u64,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pose_before: Option<BgPoseChange>,
    pub runtime: Box<crate::BgRuntimeSave>,
}

/// Exact remaining work of a portable activation, in LIFO order.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BgContinuation {
    pub nodes: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub for_frames: Vec<BgForFrame>,
    /// (position of the recheck marker in nodes, While node ID).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub while_frames: Vec<(usize, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<BgWaitFrame>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<BgCallFrame>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub call_outputs: BTreeMap<u64, BTreeMap<u32, BgValue>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pose: Option<BgPoseChange>,
    pub advance: Option<u64>,
    pub work: String,
}
impl BgContinuation {
    pub fn is_active(&self) -> bool {
        !self.nodes.is_empty()
            || self.advance.is_some()
            || self.wait.is_some()
            || self.call.is_some()
    }
    pub fn is_empty(&self) -> bool {
        !self.is_active()
            && self.work.is_empty()
            && self.for_frames.is_empty()
            && self.while_frames.is_empty()
            && self.call_outputs.is_empty()
            && self.pose.is_none()
    }
    fn wait_frame(&self) -> Option<&BgWaitFrame> {
        self.wait.as_ref().or_else(|| {
            self.call
                .as_ref()
                .and_then(|c| c.runtime.continuation.wait_frame())
        })
    }
    fn wake_tick(&self) -> Option<u64> {
        self.wait_frame().map(|w| w.wake_tick)
    }
    pub(crate) fn for_index(&self, node: u64) -> f32 {
        self.for_frames
            .iter()
            .rev()
            .find(|frame| frame.node == node)
            .map_or(0.0, |frame| frame.current as f32)
    }
}

/// Ёмкость кольца журнала трассировки на инстанс.
pub const BG_TRACE_EVENTS: usize = 256;

/// Результат хитскана живёт в [`crate::host`] (хост-тип); здесь путь —
/// для совместимости прежних импортов.
pub use crate::host::BgRayHit;

/// Низкоуровневые CPU-метрики одного runtime-инстанса. Они не входят в
/// save-файл: это диагностическое состояние текущей Play-сессии.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BgPerfStats {
    pub ticks: u64,
    pub total_cpu_ns: u64,
    pub last_cpu_ns: u64,
    pub max_cpu_ns: u64,
    pub last_steps: u32,
    pub max_steps: u32,
}

impl BgPerfStats {
    fn record(&mut self, elapsed: std::time::Duration, steps: u32) {
        let ns = elapsed.as_nanos().min(u64::MAX as u128) as u64;
        self.ticks = self.ticks.saturating_add(1);
        self.total_cpu_ns = self.total_cpu_ns.saturating_add(ns);
        self.last_cpu_ns = ns;
        self.max_cpu_ns = self.max_cpu_ns.max(ns);
        self.last_steps = steps;
        self.max_steps = self.max_steps.max(steps);
    }

    pub fn last_ms(self) -> f64 {
        self.last_cpu_ns as f64 / 1_000_000.0
    }

    pub fn avg_ms(self) -> f64 {
        if self.ticks == 0 {
            0.0
        } else {
            self.total_cpu_ns as f64 / self.ticks as f64 / 1_000_000.0
        }
    }

    pub fn max_ms(self) -> f64 {
        self.max_cpu_ns as f64 / 1_000_000.0
    }
}

// ─── Отладчик графов ─────────────────────────────────────────────────────

/// Точка остановки: стоит перед исполнением ноды и отдаёт управление
/// пользователю (пауза симуляции + закладка в watch).
#[derive(Clone, Debug, PartialEq)]
pub struct BgBreakpoint {
    /// id ноды (как в файле графа).
    pub node: u64,
    /// Опциональное условие: продолжать бесшумно, пока переменная с этим
    /// именем не станет равна `value`. Пусто — обычная безусловная точка.
    pub var: String,
    /// Сравниваемое значение условия.
    pub value: BgValue,
}

/// Одна запись watch-окна: имя переменной графа.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BgWatchEntry {
    /// Имя переменной (объявленная или неявный слот сигнатуры).
    pub name: String,
}

/// Вид продолжения exec-прохода, сохранённого при остановке. Агрегат не копит
/// — как только ловушка сработала, следующий тик выполняет сохранённое
/// продолжение один раз, вместо повторного прохода по активациям.
#[derive(Clone, Debug)]
pub enum BgResume {
    /// Продолжить с walk от (from_node, from_port) — как будто только что
    /// исполнили ноду-источник и идём по её exec-выходу. Источник —
    /// нода-активация (OnStart/OnUpdate/Delay), чей выход ведёт в ноду с
    /// точкой остановки.
    WalkFrom { from_node: u64, from_port: u32 },
    /// Продолжить с продолжения созревшего Delay (нода созрела, walk от неё).
    Delay(u64),
    /// Продолжить синхронный вызов подграфа (нода RunGraph).
    CallSub {
        /// Нода RunGraph — продолжение идёт от её выхода «далее».
        node: u64,
        /// Режим вызова: fresh — рантайм создан в payload кадра; persistent
        /// — подрантайм живёт в local ноды.
        persistent: bool,
        /// Путь .geb (идентификация плана на стороне хоста).
        path: String,
        /// Имя .geb (для watch-закладки).
        name: String,
        /// Стартовые значения переменных подграфа (аргументы вызова).
        params: BTreeMap<String, BgValue>,
    },
}

/// Точки остановки для одного инстанса графа. Watch-окно читает живой
/// runtime отдельно и не требует копирования своих записей в каждый тик.
/// Панель редактора владеет определениями (переживают кадры); мир на тик
/// прокидывает ссылку в ядро через [`BgFrame`].
#[derive(Clone, Debug, Default)]
pub struct BgDebugger {
    /// Точки остановки этого инстанса (главный граф).
    pub breakpoints: Vec<BgBreakpoint>,
}

/// Записанная закладка: точка остановки сработала — мир остановил симуляцию
/// и запомнил, что смотреть. Ключ — идентификатор графа (у .geb-ассета из
/// asset_db; None у графа, загруженного только в память — отладчик тогда
/// адресуется по экземпляру, но watch-закладка без ключа не строится).
#[derive(Clone, Debug)]
pub struct BgHalt {
    /// Идентификатор графа (.geb) — выбор закладки в панели.
    pub graph_uid: Option<u64>,
    /// Путь .geb (подпись закладки; у RunGraph — путь подграфа).
    pub rel: String,
    /// Имя .geb (заголовок закладки).
    pub name: String,
    /// Сработавшая точка остановки (нода + условие).
    pub breakpoint: BgBreakpoint,
    /// Снимок переменных графа на момент остановки.
    pub vars: Vec<(String, BgValue)>,
    /// Стек вызовов: внешний инстанс → … → текущий (корень первым).
    pub stack: Vec<BgStackFrame>,
}

/// Кадр стека вызовов отладчика (главный граф + вложенные RunGraph).
#[derive(Clone, Debug)]
pub struct BgStackFrame {
    /// Путь .geb (подпись; главный граф — его путь, подграф — его path).
    pub rel: String,
    /// Имя .geb (заголовок).
    pub name: String,
    /// Сущность-носитель скрипта.
    pub entity: u64,
    /// id ноды, на которой остановились (0 — рамка без ноды).
    pub node: u64,
}

/// Режим продолжения после остановки (команда пользователя из watch).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BgResumeMode {
    /// Продолжить исполнение (если безусловная точка остаётся — сработает
    /// снова на следующем тике; условная снимается достижением значения).
    Continue,
    /// Перешагнуть: отключить сработавшую точку на один тик, исполнить
    /// сохранённое продолжение, вернуть точку. Следующая точка по тому же
    /// рукаву сработает.
    StepOver,
}

/// Активная остановка: сохранённое продолжение + команда пользователя.
/// Живёт в [`BgRuntime`] инстанса, который ловит точку остановки.
#[derive(Clone, Debug)]
pub struct BgSuspend {
    /// Продолжение, которое заменит обычный проход на следующем тике.
    pub resume: BgResume,
    /// Команда: продолжить или перешагнуть.
    pub mode: BgResumeMode,
    /// Нода сработавшей точки (для «Перешагнуть» — что подавлять).
    pub bp_node: u64,
}

impl BgResume {
    /// id ноды, с которой продолжится исполнение (0 — нет).
    pub fn node(&self) -> u64 {
        match self {
            BgResume::WalkFrom { from_node, .. } | BgResume::Delay(from_node) => *from_node,
            BgResume::CallSub { node, .. } => *node,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoopControl {
    Break,
    Continue,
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
    pub(crate) async_pending: Option<Box<BTreeMap<u64, crate::async_task::BgPendingTask>>>,
    /// OnStart отработал.
    pub started: bool,
    /// Portable executor state. The flag is enabled only for validated plans.
    pub continuation: BgContinuation,
    /// Last admitted root slice; retained across physical/logical handoff.
    pub portable_slice_tick: Option<u64>,
    pub(crate) resumable: bool,
    pub(crate) continuation_invalid: bool,
    pub(crate) sync_loop_depth: usize,
    pub(crate) loop_control: Option<LoopControl>,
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
    /// CPU-профиль этого инстанса за Play-сессию.
    pub perf: BgPerfStats,
    /// Раз предупреждённые сообщения (лимит шагов, нет переменной).
    warned: HashSet<&'static str>,
    /// Трассировка отладчика графов: пишется при BgFrame::trace.
    pub trace: BgTrace,
    /// Глубина вложенности подграфов (RunGraph персистентный +1 на
    /// уровень; защита от циклов вызовов).
    pub depth: u8,
    /// Активная остановка отладчика: следующий тик исполняет сохранённое
    /// продолжение один раз и обрабатывает команду (continue/step_over).
    /// None — исполнение идёт обычным проходом (активации/Delay).
    pub suspend: Option<BgSuspend>,
    /// Нода, чью точку остановки подавить на одном следующем обычном тике
    /// (команда «Перешагнуть»): продолжение уже исполнило её в кадре
    /// остановки — повторный halt на этом же проходе не нужен.
    pub skip_node: Option<u64>,
}

impl BgRuntime {
    pub fn enable_resumable(&mut self) {
        self.resumable = true;
    }
    pub fn disable_resumable(&mut self) {
        if self.resumable || self.continuation.is_active() {
            self.resumable = false;
            self.continuation = BgContinuation::default();
            self.portable_slice_tick = None;
            self.continuation_invalid = false;
            self.suspend = None;
        }
    }
    pub fn has_continuation(&self) -> bool {
        self.continuation.is_active()
    }
    pub fn is_resumable(&self) -> bool {
        self.resumable
    }
    pub(crate) fn portable_position(&mut self, host: &dyn BgHost, id: u64) -> Option<[f32; 3]> {
        let p = self
            .continuation
            .pose
            .map(|p| p.position)
            .or_else(|| host.alife_portable_position(id));
        if p.is_none_or(|p| p.iter().any(|v| !v.is_finite())) {
            self.continuation_invalid = true;
            None
        } else {
            p
        }
    }
    pub(crate) fn stage_portable_pose(
        &mut self,
        host: &dyn BgHost,
        id: u64,
        value: [f32; 3],
        relative: bool,
    ) -> bool {
        let Some(current) = self.portable_position(host, id) else {
            return false;
        };
        let base = self.continuation.pose.map_or(current, |p| p.base);
        let position = if relative {
            std::array::from_fn(|i| current[i] + value[i])
        } else {
            value
        };
        let change = BgPoseChange { base, position };
        if !change.valid() {
            self.continuation_invalid = true;
            return false;
        }
        self.continuation.pose = Some(change);
        true
    }
    pub fn portable_slice_ready(&self, now: u64) -> bool {
        self.portable_slice_tick.is_none_or(|last| last < now)
    }
    pub fn portable_wake_tick(&self) -> Option<u64> {
        self.continuation.wake_tick()
    }

    pub fn async_ready(&self, play_time: f32) -> bool {
        self.async_pending
            .as_ref()
            .is_some_and(|tasks| tasks.values().any(|task| task.is_ready(play_time)))
    }

    pub fn async_pending_count(&self) -> usize {
        self.async_pending.as_ref().map_or(0, |tasks| tasks.len())
    }

    pub fn cancel_async(&mut self, node: u64) -> bool {
        if let Some(task) = self
            .async_pending
            .as_mut()
            .and_then(|tasks| tasks.get_mut(&node))
        {
            task.cancel();
            true
        } else {
            false
        }
    }

    /// Начальное состояние под граф: переменные — стартовые значения,
    /// затем неявные слоты портов сигнатуры (нулевые значения своего
    /// типа; совпадающие по имени с объявленными — слот не дублируется).
    pub fn from_graph(g: &BehaviorGraph) -> Self {
        BgRuntime {
            vars: g.combined_var_defaults(),
            ..Default::default()
        }
    }

    /// То же с per-instance оверрайдом стартовых значений (script_params
    /// в .ges). Неизвестное имя или чужой тип — warn, переменная
    /// остаётся со стартовым значением.
    pub fn from_graph_with(g: &BehaviorGraph, params: &BTreeMap<String, BgValue>) -> Self {
        let mut rt = Self::from_graph(g);
        for (name, value) in params {
            match g.var_slot(name) {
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

    /// Индекс переменной по имени (объявленные + неявные слоты сигнатуры,
    /// тот же порядок, что у [`BgRuntime::from_graph`]).
    pub fn var_index(plan: &BgPlan, name: &str) -> Option<usize> {
        plan.graph.var_slot(name)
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
    /// CPU-профиль инстанса за Play-сессию.
    pub perf: BgPerfStats,
    /// id ноды → когда исполнялась в последний раз и сколько раз всего.
    pub fired: HashMap<u64, BgFiredInfo>,
    /// Последние вычисленные значения пинов: (нода, is_input, порт).
    pub pin_values: HashMap<(u64, bool, u8), BgValue>,
    /// Журнал исполнения (копия кольца).
    pub events: Vec<BgTraceEvent>,
    /// Текущие значения переменных графа (объявленные + неявные слоты
    /// сигнатуры, тот же порядок, что у [`BgRuntime::from_graph`]).
    pub vars: Vec<(String, BgValue)>,
    /// Точки остановки этого инстанса (копия из определений панели).
    pub breakpoints: Vec<BgBreakpoint>,
    /// Стек вызовов на момент остановки (пусто — не остановлен).
    pub stack: Vec<BgStackFrame>,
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
    let started = std::time::Instant::now();
    tick_inner(host, self_id, plan, rt, frame);
    let steps = rt.steps;
    rt.perf.record(started.elapsed(), steps);
}

fn tick_inner(
    host: &mut dyn BgHost,
    self_id: u64,
    plan: &BgPlan,
    rt: &mut BgRuntime,
    frame: &BgFrame,
) {
    if rt.depth > MAX_GRAPH_DEPTH {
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
    if rt.resumable {
        if let Some((now, quantum)) = host.alife_simulation_clock(self_id) {
            if quantum == 0 || !rt.portable_slice_ready(now) {
                return;
            }
            // Waiting is not a slice. Replaced work must still be admitted.
            if rt.continuation.work == host.alife_execution_state(self_id).2
                && rt
                    .continuation
                    .wait_frame()
                    .is_some_and(|wait| quantum == wait.tick_micros && now < wait.wake_tick)
            {
                return;
            }
            rt.portable_slice_tick = Some(now);
        }
        tick_resumable(host, self_id, plan, rt, frame, BG_PORTABLE_SLICE);
        return;
    }
    // Остановка отладчика: следующий тик исполняет сохранённое продолжение
    // один раз (вместо обычного прохода). Sequence/While/RunGraph вернулись
    // до сохранения точки, так что продолжение единственное источник истины
    // — повторять активации/Delay нельзя.
    if let Some(s) = rt.suspend.take() {
        let resume = s.resume.clone();
        let mode = s.mode;
        let bp_node = s.bp_node;
        // Продолжение исполняется одним проходом БЕЗ проверки точек остановки
        // (check_bp в walk смотрит frame.debug — здесь его отключаем, иначе
        // безусловная точка сработала бы снова на этом же тике, блокируя
        // исполнение). «Перешагнуть» дополнительно подавляет сработавшую
        // точку на следующем обычном тике (см. BgRuntime::skip_node).
        let frame = &BgFrame {
            dt: frame.dt,
            play_time: frame.play_time,
            root_plan_uid: frame.root_plan_uid,
            input: frame.input,
            events: frame.events,
            trace: frame.trace,
            debug: None,
        };
        match resume {
            BgResume::WalkFrom {
                from_node,
                from_port,
            } => {
                let mut cx = ExecCx {
                    host,
                    self_id,
                    plan,
                    rt,
                    frame,
                    node: 0,
                    skip_bp: None,
                };
                if frame.trace {
                    cx.rt
                        .trace
                        .push(frame.play_time, from_node, BgTraceEventKind::Activated);
                }
                walk(&mut cx, from_node, from_port);
            }
            BgResume::Delay(node) => {
                let mut cx = ExecCx {
                    host,
                    self_id,
                    plan,
                    rt,
                    frame,
                    node: 0,
                    skip_bp: None,
                };
                if frame.trace {
                    cx.rt
                        .trace
                        .push(frame.play_time, node, BgTraceEventKind::DelayResume);
                }
                walk(&mut cx, node, 0);
            }
            BgResume::CallSub {
                node,
                persistent: _,
                path,
                name,
                params,
            } => {
                // Вызываем подграф синхронно (без пролога персистентных —
                // он уже оттикал в кадре остановки).
                let Some(sub_plan) = host.behavior_plan(&path) else {
                    return;
                };
                let mut sub_rt = BgRuntime::from_graph_with(&sub_plan.graph, &params);
                sub_rt.depth = rt_depth_hint(rt);
                tick_sub_once(host, self_id, &sub_plan, &mut sub_rt, frame);
                // Результат вызова — в payload ноды кадра.
                let mut cx = ExecCx {
                    host,
                    self_id,
                    plan,
                    rt,
                    frame,
                    node,
                    skip_bp: None,
                };
                cx.set_payload((sub_plan, Box::new(sub_rt)));
                if frame.trace {
                    cx.rt.trace.exec(frame.play_time, node);
                }
                walk(&mut cx, node, 0);
                let _ = name;
            }
        }
        if mode == BgResumeMode::StepOver {
            rt.skip_node = Some(bp_node);
        }
        return;
    }
    // Scratch кадра: payload нод (выстрел, вызов подграфа) очищается
    // целиком; события кадра дефы сканируют сами (BgEvent::first).
    rt.payloads.clear();
    // Пролог: персистентные подграфы (RunGraph «persistent») тикаются
    // раз в кадр здесь — независимо от того, исполнится ли сама нода
    // вызова в этом кадре. Вложенность ограничена тем же depth-guard.
    for id in &plan.persistent {
        let (Some(def), Some(node)) = (plan.node_defs.get(id), plan.node(*id)) else {
            continue;
        };
        def.tick_persistent(node, host, self_id, rt, frame);
    }
    // Активации кадра.
    let mut activations: Vec<(u64, u32)> = Vec::new();
    if !rt.started {
        rt.started = true;
        for &node_index in &plan.event_nodes {
            let n = &plan.graph.nodes[node_index];
            let Some(def) = plan.node_defs.get(&n.id) else {
                continue;
            };
            if def.is_event() && def.activates_on_start(n) {
                activations.push((n.id, 0));
            }
        }
    }
    for &node_index in &plan.event_nodes {
        let n = &plan.graph.nodes[node_index];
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
    // Подавление «Перешагнуть» действует ровно на этот обычный тик.
    let skip_bp = rt.skip_node.take();
    let mut cx = ExecCx {
        host,
        self_id,
        plan,
        rt,
        frame,
        node: 0,
        skip_bp,
    };
    for node in due {
        if frame.trace {
            cx.rt
                .trace
                .push(frame.play_time, node, BgTraceEventKind::DelayResume);
        }
        // Точка остановки на ноде созревшего Delay: продолжение — walk от
        // неё же (как будто Delay только что созрел).
        if should_break(&mut cx, node, BgResume::Delay(node)) {
            return;
        }
        walk(&mut cx, node, 0);
        if cx.rt.suspend.is_some() {
            return;
        }
    }
    // Poll in node-id order. Work runs off-thread; continuation runs here.
    let ready: Vec<u64> = cx
        .rt
        .async_pending
        .as_ref()
        .map(|tasks| {
            tasks
                .iter()
                .filter(|(_, task)| task.is_ready(frame.play_time))
                .map(|(&id, _)| id)
                .collect()
        })
        .unwrap_or_default();
    for node in ready {
        let completed = cx
            .rt
            .async_pending
            .as_mut()
            .and_then(|tasks| tasks.get_mut(&node))
            .and_then(|task| task.poll(frame.play_time));
        if let Some((port, result)) = completed {
            if let Some(tasks) = cx.rt.async_pending.as_mut() {
                tasks.remove(&node);
            }
            cx.rt.payload_set(node, result);
            walk(&mut cx, node, port);
            if cx.rt.suspend.is_some() {
                return;
            }
        }
    }
    for (node, port) in activations {
        if frame.trace {
            cx.rt
                .trace
                .push(frame.play_time, node, BgTraceEventKind::Activated);
        }
        // Точка остановки на событийной ноде (OnStart/OnUpdate/…): продолжение
        // — её активация (exec ноды + walk от неё). Для не-событийных целей
        // walk проверяет точки сам (сохраняет (from_node, from_port)).
        if should_break(&mut cx, node, BgResume::Delay(node)) {
            return;
        }
        walk(&mut cx, node, port);
        if cx.rt.suspend.is_some() {
            return;
        }
    }
}

/// Portable nodes use the same definitions as the recursive interpreter, but
/// their continuations are queued instead of recursively calling each other.
/// The terminal action command is committed only after the activation drains.
fn tick_resumable(
    host: &mut dyn BgHost,
    self_id: u64,
    plan: &BgPlan,
    rt: &mut BgRuntime,
    frame: &BgFrame,
    budget: u32,
) {
    // All portable data reads use the integer simulation clock, never the
    // render-frame delta. A slice (including nested calls) observes one tick.
    let simulation_frame = host
        .alife_simulation_clock(self_id)
        .filter(|(_, quantum)| *quantum != 0)
        .map(|(now, quantum)| BgFrame {
            dt: (quantum as f64 / 1_000_000.0) as f32,
            play_time: (now as f64 * quantum as f64 / 1_000_000.0) as f32,
            root_plan_uid: frame.root_plan_uid,
            input: frame.input,
            events: frame.events,
            trace: frame.trace,
            debug: frame.debug,
        });
    let frame = simulation_frame.as_ref().unwrap_or(frame);
    let work = host.alife_execution_state(self_id).2;
    if rt.continuation.is_active() && rt.continuation.work != work {
        // A cancelled/replaced invocation must not execute stale commands.
        rt.continuation = BgContinuation::default();
        rt.suspend = None;
    }
    let skip_bp = rt.suspend.take().map(|s| s.bp_node).or(rt.skip_node.take());
    rt.payloads.clear();
    if !rt.continuation.is_active() {
        rt.continuation_invalid = false;
        rt.continuation.work = work;
        let mut activations = Vec::new();
        for &index in &plan.event_nodes {
            let node = &plan.graph.nodes[index];
            let Some(def) = plan.node_defs.get(&node.id) else {
                continue;
            };
            if (!rt.started && def.activates_on_start(node))
                || def.activates_frame(node, frame, self_id, rt)
            {
                activations.push(node.id);
            }
        }
        rt.started = true;
        activations.sort_unstable();
        rt.continuation.nodes.extend(activations.into_iter().rev());
    }
    let mut cx = ExecCx {
        host,
        self_id,
        plan,
        rt,
        frame,
        node: 0,
        skip_bp,
    };
    if let Some(wait) = cx.rt.continuation.wait.clone() {
        match cx.host.alife_simulation_clock(self_id) {
            Some((now, quantum)) if quantum == wait.tick_micros && quantum != 0 => {
                if now < wait.wake_tick {
                    return;
                }
                cx.rt.continuation.wait = None;
                if frame.trace {
                    cx.rt
                        .trace
                        .push(frame.play_time, wait.node, BgTraceEventKind::DelayResume);
                }
                walk(&mut cx, wait.node, 0);
            }
            _ => {
                cx.rt.continuation_invalid = true;
                cx.rt.continuation = BgContinuation::default();
                cx.rt.warn_once(
                    "portable-clock",
                    "portable wait: simulation clock unavailable or changed",
                );
                return;
            }
        }
    }
    while cx.rt.steps < budget {
        if cx.rt.continuation_invalid {
            break;
        }
        if cx.rt.continuation.call.is_some() {
            if !resume_portable_call(&mut cx, budget) {
                break;
            }
            continue;
        }
        if cx.rt.continuation.nodes.len() > 256 {
            cx.rt.continuation_invalid = true;
            break;
        }
        let queued = cx.rt.continuation.nodes.last().copied();
        let Some(node) = queued.or(cx.rt.continuation.advance) else {
            break;
        };
        let Some(def) = plan.node_defs.get(&node) else {
            cx.rt.continuation_invalid = true;
            break;
        };
        // Scheduling the terminal command is not executing it. Break only
        // when the real command will be dispatched, after all siblings.
        if queued.is_some() && def.kind_id() == "alife-advance-action" {
            cx.rt.continuation.nodes.pop();
            cx.rt.steps += 1;
            if cx.rt.continuation.advance.replace(node).is_some() {
                cx.rt.continuation_invalid = true;
                break;
            }
            continue;
        }
        // Retain the exact next node, including all siblings, at a breakpoint.
        if should_break(&mut cx, node, BgResume::Delay(node)) {
            return;
        }
        cx.skip_bp = None;
        if queued.is_some() {
            cx.rt.continuation.nodes.pop();
            match def.kind_id() {
                "run-graph" => {
                    cx.rt.steps += 1;
                    cx.node = node;
                    if frame.trace {
                        cx.rt.trace.exec(frame.play_time, node);
                    }
                    if !begin_portable_call(&mut cx, node) && !portable_call_failure(&mut cx, node)
                    {
                        break;
                    }
                    continue;
                }
                "delay" | "wait" => {
                    cx.rt.steps += 1;
                    cx.node = node;
                    let seconds = if def.kind_id() == "delay" {
                        plan.node(node).unwrap().param_f32("seconds", 0.0)
                    } else {
                        cx.eval_in_f32(1)
                    };
                    let deadline =
                        cx.host
                            .alife_simulation_clock(self_id)
                            .and_then(|(now, quantum)| {
                                if !seconds.is_finite() || quantum == 0 {
                                    return None;
                                }
                                let micros = (f64::from(seconds.max(0.0)) * 1_000_000.0).round();
                                if micros >= u64::MAX as f64 {
                                    return None;
                                }
                                let ticks = (micros as u64).div_ceil(quantum).max(1);
                                Some(BgWaitFrame {
                                    node,
                                    wake_tick: now.checked_add(ticks)?,
                                    tick_micros: quantum,
                                })
                            });
                    let Some(wait) = deadline else {
                        cx.rt.continuation_invalid = true;
                        cx.rt.warn_once(
                            "portable-clock",
                            "portable wait: invalid duration or clock",
                        );
                        break;
                    };
                    if frame.trace {
                        cx.rt.trace.exec(frame.play_time, node);
                        cx.rt.trace.push(
                            frame.play_time,
                            node,
                            BgTraceEventKind::DelaySchedule(seconds.max(0.0)),
                        );
                    }
                    // Suspend the entire activation, preserving sibling branches
                    // and loop markers. Never re-evaluate the duration on resume.
                    cx.rt.continuation.wait = Some(wait);
                    break;
                }
                "while" => {
                    cx.rt.steps += 1;
                    cx.node = node;
                    if frame.trace {
                        cx.rt.trace.exec(frame.play_time, node);
                    }
                    let pos = cx.rt.continuation.nodes.len();
                    if cx.rt.continuation.while_frames.last() == Some(&(pos, node)) {
                        cx.rt.continuation.while_frames.pop();
                    }
                    if cx.eval_in_bool(1) {
                        // Recheck only after the entire body (including nested loops).
                        cx.rt.continuation.while_frames.push((pos, node));
                        cx.rt.continuation.nodes.push(node);
                        walk(&mut cx, node, 0);
                    } else {
                        walk(&mut cx, node, 1);
                    }
                    continue;
                }
                "break" | "continue" => {
                    cx.rt.steps += 1;
                    if frame.trace {
                        cx.rt.trace.exec(frame.play_time, node);
                    }
                    let nearest_for = cx
                        .rt
                        .continuation
                        .for_frames
                        .last()
                        .map(|f| (f.stack_index, f.node));
                    let nearest_while = cx.rt.continuation.while_frames.last().copied();
                    let Some((pos, loop_node)) = nearest_for
                        .into_iter()
                        .chain(nearest_while)
                        .max_by_key(|f| f.0)
                    else {
                        cx.rt.continuation_invalid = true;
                        break;
                    };
                    if def.kind_id() == "break" {
                        // Remove only the innermost iteration and all its
                        // pending siblings, leaving outer scopes intact.
                        cx.rt.continuation.nodes.truncate(pos);
                        cx.rt
                            .continuation
                            .for_frames
                            .retain(|f| f.stack_index < pos);
                        cx.rt.continuation.while_frames.retain(|f| f.0 < pos);
                        walk(&mut cx, loop_node, 1);
                    } else {
                        // Leave the marker to increment For / recheck While.
                        cx.rt.continuation.nodes.truncate(pos + 1);
                    }
                    continue;
                }
                "for" => {
                    cx.rt.steps += 1;
                    cx.node = node;
                    if frame.trace {
                        cx.rt.trace.exec(frame.play_time, node);
                    }
                    let stack_index = cx.rt.continuation.nodes.len();
                    let resume = cx
                        .rt
                        .continuation
                        .for_frames
                        .last()
                        .is_some_and(|f| f.node == node && f.stack_index == stack_index);
                    let range = if resume {
                        let mut range = cx.rt.continuation.for_frames.pop().unwrap();
                        range.current += range.step;
                        Some(range)
                    } else {
                        crate::nodes::for_range(&mut cx, node, stack_index)
                    };
                    let Some(range) = range else {
                        cx.rt.continuation_invalid = true;
                        break;
                    };
                    if range.in_range() {
                        cx.rt.continuation.nodes.push(node);
                        cx.rt.continuation.for_frames.push(range);
                        walk(&mut cx, node, 0);
                    } else {
                        walk(&mut cx, node, 1);
                    }
                    continue;
                }
                "sequence" => {
                    cx.rt.steps += 1;
                    if frame.trace {
                        cx.rt.trace.exec(frame.play_time, node);
                    }
                    // LIFO: the complete first branch precedes the second.
                    walk(&mut cx, node, 1);
                    walk(&mut cx, node, 0);
                    continue;
                }
                _ if def.is_event() => {
                    cx.rt.steps += 1;
                    if frame.trace {
                        cx.rt
                            .trace
                            .push(frame.play_time, node, BgTraceEventKind::Activated);
                    }
                    walk(&mut cx, node, 0);
                    continue;
                }
                _ => {}
            }
        } else {
            cx.rt.continuation.advance = None;
            cx.rt.steps += 1;
            cx.node = node;
            let token = cx.eval_in_str(1);
            if cx.rt.continuation_invalid
                || !cx.host.alife_portable_advance_action(
                    self_id,
                    &token,
                    cx.rt.continuation.pose.as_ref(),
                )
            {
                cx.rt.continuation_invalid = true;
                break;
            }
            if frame.trace {
                cx.rt.trace.exec(frame.play_time, node);
            }
            cx.rt.continuation.pose = None;
            continue;
        }
        exec_node(&mut cx, node);
    }
    if cx.rt.continuation.nodes.len() > 256 {
        cx.rt.continuation_invalid = true;
    }
    if cx.rt.continuation_invalid {
        cx.rt.warn_once(
            "portable-continuation",
            "invalid portable graph continuation",
        );
        cx.rt.continuation = BgContinuation::default();
    } else if !cx.rt.continuation.is_active() {
        let pose = if cx.rt.depth > 0 {
            cx.rt.continuation.pose.take()
        } else {
            None
        };
        cx.rt.continuation = BgContinuation::default();
        cx.rt.continuation.pose = pose;
    }
}

/// Start a fresh invocation once. Arguments are evaluated in the caller's
/// scope and copied into the child's independent variable slots.
fn begin_portable_call(cx: &mut ExecCx, id: u64) -> bool {
    if cx.rt.depth as usize >= crate::portable_action::PORTABLE_CALL_DEPTH {
        return false;
    }
    let Some(node) = cx.plan.node(id) else {
        return false;
    };
    let path = node.param_str_or("path", "");
    let Some(plan) = cx.host.alife_portable_subgraph(cx.self_id, path) else {
        return false;
    };
    if cx.plan.dyn_ports.get(&id)
        != crate::nav_nodes::run_graph_signature(plan.graph.signature()).as_ref()
    {
        return false;
    }
    let mut args = BTreeMap::new();
    if let Some(sig) = cx.plan.dyn_ports.get(&id) {
        for (i, p) in sig.inputs.iter().enumerate().skip(1) {
            if cx.plan.incoming_data.contains_key(&(id, i as u32)) {
                args.insert(p.name.clone(), cx.eval_in(i as u32));
            }
        }
    } else {
        for (key, port) in [("f32_var", 1), ("bool_var", 2), ("vec3_var", 3)] {
            let name = node.param_str_or(key, "");
            if !name.is_empty() {
                args.insert(name.to_owned(), cx.eval_in(port));
            }
        }
    }
    if args.iter().any(|(name, v)| {
        !crate::portable_action::portable_value(v)
            || !plan
                .graph
                .var_slot(name)
                .and_then(|i| plan.graph.combined_var_defaults().get(i).map(BgValue::ty))
                .is_some_and(|ty| ty == v.ty())
    }) {
        return false;
    }
    let rt = BgRuntime::from_graph_with(&plan.graph, &args);
    cx.rt.continuation.call_outputs.remove(&id);
    cx.rt.continuation.call = Some(BgCallFrame {
        node: id,
        path: path.to_owned(),
        pose_before: cx.rt.continuation.pose,
        runtime: Box::new(crate::BgRuntimeSave {
            vars: rt.vars,
            pending: Vec::new(),
            started: false,
            portable_slice_tick: None,
            continuation: BgContinuation::default(),
            locals: Vec::new(),
        }),
    });
    true
}

/// Failed calls never expose stale outputs. An explicitly authored failure
/// branch can handle the error; otherwise fail the enclosing activation.
fn portable_call_failure(cx: &mut ExecCx, node: u64) -> bool {
    cx.rt.continuation.call_outputs.remove(&node);
    if cx.plan.exec_outs.contains_key(&(node, 1)) {
        walk(cx, node, 1);
        true
    } else {
        cx.rt.continuation_invalid = true;
        false
    }
}

/// Resume with the remaining budget of the caller; a child never receives
/// an additional independent slice. Nested waits therefore suspend the root.
fn resume_portable_call(cx: &mut ExecCx, budget: u32) -> bool {
    let Some(mut call) = cx.rt.continuation.call.take() else {
        return false;
    };
    let Some(plan) = cx.host.alife_portable_subgraph(cx.self_id, &call.path) else {
        cx.rt.continuation.pose = call.pose_before;
        return portable_call_failure(cx, call.node);
    };
    let mut child = BgRuntime::from_graph(&plan.graph);
    child.vars = std::mem::take(&mut call.runtime.vars);
    child.started = call.runtime.started;
    child.continuation = std::mem::take(&mut call.runtime.continuation);
    child.continuation.pose = cx.rt.continuation.pose;
    child.depth = cx.rt.depth + 1;
    child.enable_resumable();
    // Root debugger is not a child debugger: node IDs can overlap.
    let frame = BgFrame {
        dt: cx.frame.dt,
        play_time: cx.frame.play_time,
        root_plan_uid: cx.frame.root_plan_uid,
        input: cx.frame.input,
        events: cx.frame.events,
        trace: false,
        debug: None,
    };
    tick_resumable(
        cx.host,
        cx.self_id,
        &plan,
        &mut child,
        &frame,
        budget - cx.rt.steps,
    );
    cx.rt.steps += child.steps;
    if child.continuation_invalid
        || child
            .vars
            .iter()
            .any(|v| !crate::portable_action::portable_value(v))
    {
        cx.rt.continuation.pose = call.pose_before;
        return portable_call_failure(cx, call.node);
    }
    cx.rt.continuation.pose = child.continuation.pose.take();
    if child.has_continuation() {
        call.runtime.vars = child.vars;
        call.runtime.started = child.started;
        call.runtime.continuation = child.continuation;
        cx.rt.continuation.call = Some(call);
        return false;
    }
    let Some(outputs) =
        crate::portable_action::call_outputs(cx.plan, call.node, &plan, &child.vars)
    else {
        cx.rt.continuation.pose = call.pose_before;
        return portable_call_failure(cx, call.node);
    };
    cx.rt.continuation.call_outputs.insert(call.node, outputs);
    walk(cx, call.node, 0);
    true
}

/// Проверка точки остановки перед шагом ноды (вызывается из walk/exec_node).
/// Условие: переменная с заданным именем должна равняться значению;
/// безусловная — срабатывает всегда. При срабатывании ядро сохраняет
/// продолжение и возвращает true (проход прерывается до исполнения ноды).
fn should_break(cx: &mut ExecCx, node: u64, resume: BgResume) -> bool {
    let Some(dbg) = &cx.frame.debug else {
        return false;
    };
    // «Перешагнуть»: сработавшая точка отключена на этот обычный тик.
    if cx.skip_bp == Some(node) {
        return false;
    }
    let bp = match dbg.breakpoints.iter().find(|b| b.node == node) {
        Some(b) => b.clone(),
        None => return false,
    };
    if !bp.var.is_empty() {
        // Условная точка: переменная должна совпасть со значением.
        let idx = cx.plan.graph.var_slot(&bp.var);
        let cur = idx.and_then(|i| cx.rt.vars.get(i)).cloned();
        if cur.as_ref() != Some(&bp.value) {
            return false;
        }
    }
    // Сохраняем продолжение; мир при чтении halt ставит паузу. Режим
    // продолжения выставляется при возобновлении (watch Continue/StepOver).
    cx.rt.suspend = Some(BgSuspend {
        resume,
        mode: BgResumeMode::Continue,
        bp_node: node,
    });
    true
}

/// Тик подрантайма без пролога персистентных подграфов (уже оттикали в
/// кадре сохранения). Для точки остановки внутри синхронного RunGraph:
/// продолжение однократно исполняет подграф, затем родитель идёт дальше.
fn tick_sub_once(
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
    rt.payloads.clear();
    // Отложенные Delay подрантайма: не созрели — сброс (однократный тик).
    let due: Vec<u64> = rt
        .pending
        .iter()
        .filter(|(t, _)| *t <= frame.play_time)
        .map(|(_, n)| *n)
        .collect();
    rt.pending.retain(|(t, _)| *t > frame.play_time);
    let mut activations: Vec<(u64, u32)> = Vec::new();
    if !rt.started {
        rt.started = true;
        for &node_index in &plan.event_nodes {
            let n = &plan.graph.nodes[node_index];
            let Some(def) = plan.node_defs.get(&n.id) else {
                continue;
            };
            if def.is_event() && def.activates_on_start(n) {
                activations.push((n.id, 0));
            }
        }
    }
    for &node_index in &plan.event_nodes {
        let n = &plan.graph.nodes[node_index];
        let Some(def) = plan.node_defs.get(&n.id) else {
            continue;
        };
        if def.is_event() && def.activates_frame(n, frame, self_id, rt) {
            activations.push((n.id, 0));
        }
    }
    activations.sort_unstable();
    let mut cx = ExecCx {
        host,
        self_id,
        plan,
        rt,
        frame,
        node: 0,
        skip_bp: None,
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
/// Точки остановки проверяются только когда debug-проход активен (обычный
/// тик после остановки идёт без проверок — suspend снят, продолжение
/// исполняется один раз).
pub(crate) fn walk(cx: &mut ExecCx, from_node: u64, from_port: u32) {
    if cx.rt.loop_control.is_some() {
        return;
    }
    let plan = cx.plan;
    let Some(edges) = plan.exec_outs.get(&(from_node, from_port)) else {
        return;
    };
    if cx.rt.resumable {
        cx.rt
            .continuation
            .nodes
            .extend(edges.iter().rev().map(|edge| edge.to_node));
        return;
    }
    let check_bp = cx.frame.debug.is_some() && !matches!(from_port, u32::MAX);
    for edge in edges {
        // Точка остановки на цели: сохраняем (from_node, from_port) — при
        // возобновлении walk повторится с того же ребра. Точки на run-graph
        // здесь не проверяем (exec_node сохраняет CallSub) — иначе walk
        // сохранил бы WalkFrom и продолжение исполнило бы ноду напрямую,
        // минуя сохранённый вызов подграфа.
        if check_bp && edge.to_node != from_node {
            // Точки на run-graph здесь не проверяем: exec_node сохранит
            // CallSub (вызов подграфа целиком). WalkFrom для run-graph
            // исполнил бы ноду напрямую, минуя сохранённый вызов.
            let is_run_graph = plan
                .node_defs
                .get(&edge.to_node)
                .map_or(false, |d| d.kind_id() == "run-graph");
            if !is_run_graph
                && should_break(
                    cx,
                    edge.to_node,
                    BgResume::WalkFrom {
                        from_node,
                        from_port,
                    },
                )
            {
                return;
            }
        }
        exec_node(cx, edge.to_node);
        if cx.rt.suspend.is_some() || cx.rt.loop_control.is_some() {
            // Точка остановки внутри exec_node (run-graph): прерываем проход.
            return;
        }
    }
}

/// Исполнение ноды-цели: рукав дефа + переход по «далее» (деф сам).
/// Точки остановки проверяются в walk (для целей exec-рёбер) и здесь (для
/// run-graph — сохраняем вызов целиком).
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
    let Some(node) = plan.node(node_id) else {
        return;
    };
    if cx.frame.trace {
        cx.rt.trace.exec(cx.frame.play_time, node_id);
    }
    let Some(def) = plan.node_defs.get(&node_id) else {
        return;
    };
    if def.is_event() {
        // Событийная нода уже активирована (активация/Delay/resume) — здесь
        // лишь продолжение по выходу. Точки на событиях ловятся раньше.
        cx.node = node_id;
        def.exec(node, cx);
        return;
    }
    if def.kind_id() == "run-graph" && cx.frame.debug.is_some() && cx.rt.suspend.is_none() {
        // Точка остановки перед вызовом подграфа: сохраняем вызов целиком —
        // params на момент остановки, продолжение — выход «далее».
        if let Some(bp) = cx
            .frame
            .debug
            .as_ref()
            .unwrap()
            .breakpoints
            .iter()
            .find(|b| b.node == node_id)
            .cloned()
        {
            let cond_ok = bp.var.is_empty()
                || plan
                    .graph
                    .var_slot(&bp.var)
                    .and_then(|i| cx.rt.vars.get(i))
                    .cloned()
                    .as_ref()
                    == Some(&bp.value);
            if cond_ok {
                let path = node.param_str_or("path", "");
                let persistent = node.param_str_or("restart", "fresh") == "persistent";
                // Сигнатурный/legacy ввод: имя порта = имя переменной.
                let mut params: BTreeMap<String, BgValue> = BTreeMap::new();
                match cx.plan.dyn_ports.get(&node_id) {
                    Some(sig) => {
                        for (i, p) in sig.inputs.iter().enumerate().skip(1) {
                            if cx.plan.incoming_data.contains_key(&(node_id, i as u32)) {
                                params.insert(p.name.clone(), cx.eval_in(i as u32));
                            }
                        }
                    }
                    None => {
                        for (spec, port) in [
                            ("f32_var", 1u32),
                            ("bool_var", 2),
                            ("vec3_var", 3),
                            ("entity_var", 4),
                        ] {
                            let var = node.param_str_or(spec, "");
                            if var.is_empty() {
                                continue;
                            }
                            let value = match port {
                                1 => BgValue::F32(cx.eval_in_f32(port)),
                                2 => BgValue::Bool(cx.eval_in_bool(port)),
                                3 => BgValue::Vec3(cx.eval_in_vec3(port)),
                                _ => BgValue::Entity(cx.eval_in_entity(port)),
                            };
                            params.insert(var.to_string(), value);
                        }
                    }
                }
                cx.rt.suspend = Some(BgSuspend {
                    resume: BgResume::CallSub {
                        node: node_id,
                        persistent,
                        path: path.to_string(),
                        name: cx
                            .host
                            .behavior_plan(&path)
                            .map(|p| p.graph.name.clone())
                            .unwrap_or_default(),
                        params,
                    },
                    mode: BgResumeMode::Continue,
                    bp_node: node_id,
                });
                return;
            }
        }
    }
    cx.node = node_id;
    def.exec(node, cx);
}

pub(crate) const MAX_GRAPH_DEPTH: u8 = 8;

/// Глубина вложенности подграфа: +1 к текущей (защита от циклов вызовов).
fn rt_depth_hint(rt: &BgRuntime) -> u8 {
    rt.depth.saturating_add(1)
}
