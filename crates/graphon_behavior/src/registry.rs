//! Реестр видов узлов: открытая архитектура вместо закрытого enum. Новая
//! нода — реализация [`BgNodeDef`] + одна регистрация; компиляция, тик и
//! панель подхватывают её сами (порты — статические таблицы, параметры —
//! схема [`crate::model::BgParamSpec`]).

use crate::cx::{EvalCx, ExecCx};
use crate::host::BgFrame;
use crate::model::{
    BgNode, BgParamOptions, BgParamSpec, BgParamType, BgParamValue, BgPort, BgValue, GraphSignature,
};
use crate::runtime::BgRuntime;
use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

/// Резолвер сигнатур .geb для портов, зависящих от параметров узла
/// («Вызвать граф» показывает пины вызываемого графа). По пути ассета
/// возвращает объявленные входы/выходы; читает только объявление —
/// рекурсия вызовов не страшна. `&mut` — резолвер может лениво загрузить
/// вызываемый граф (мир, редактор).
pub trait BgSignatureResolver {
    fn graph_signature(&mut self, path: &str) -> Option<GraphSignature>;
}

/// Заглушка: сигнатуры недоступны (`compile()` без мира, тесты) — узлы
/// живут со статическими таблицами портов.
pub struct NoSignatures;

impl BgSignatureResolver for NoSignatures {
    fn graph_signature(&mut self, _path: &str) -> Option<GraphSignature> {
        None
    }
}

/// Расписание корневого behavior-графа.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum BgSchedule {
    #[default]
    Frame,
    Fixed,
    /// Поведение ДО интеграции фиксированного physics step.
    FixedPre,
}

/// Категория вида узла (палитра редактора).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BgNodeCategory {
    /// События: источники активации, exec-входа не имеют.
    Events,
    /// Поток: развилки, последовательности, задержки.
    Flow,
    /// Действия: мутируют мир (трансформы, спавн, связь графов…).
    Actions,
    /// Навигация (MoveTo и прочее по навмешу).
    Navigation,
    /// Анимация: клипы, машины, NLA, секции, слои, наведение.
    Anim,
    /// Звук.
    Sound,
    /// Бой: урон/здоровье, оружие, преследование, ragdoll.
    Combat,
    /// Игровой UI: свойства элементов канваса (Этап 1, docs/ui.md).
    Ui,
    /// Данные: константы, чтение мира, ввод.
    Data,
    /// Математика.
    Math,
}

/// Resource domains. Unknown accesses conservatively use ALL.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BgWorldFields(u16);

impl BgWorldFields {
    pub const NONE: Self = Self(0);
    pub const POSITION: Self = Self(1 << 0);
    pub const TRANSFORM: Self = Self(1 << 1);
    pub const PARENT: Self = Self(1 << 2);
    pub const TAGS: Self = Self(1 << 3);
    pub const FOV: Self = Self(1 << 4);
    pub const CAMERA: Self = Self(1 << 5);
    pub const GRAVITY: Self = Self(1 << 6);
    pub const RUNTIME: Self = Self(1 << 7);
    pub const GROUP: Self = Self(1 << 8);
    pub const MACHINE: Self = Self(1 << 9);
    pub const SPLINE: Self = Self(1 << 10);
    pub const ALL: Self = Self(u16::MAX);
    pub const POSE: Self = Self::POSITION.union(Self::TRANSFORM).union(Self::CAMERA);
    pub const SERIAL_READS: Self = Self::RUNTIME.union(Self::GROUP).union(Self::MACHINE);

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// Декларация доступа ноды для планировщика. Дефолт намеренно
/// консервативный: сторонняя/неаудированная нода остаётся на main thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BgNodeAccess {
    pub reads_world: bool,
    pub writes_world: bool,
    /// Все объявленные world-записи этого access-класса адресуют только
    /// текущую сущность и могут быть отложены в command buffer.
    pub writes_self: bool,
    pub publishes_events: bool,
    pub main_thread_only: bool,
    pub barrier: bool,
    pub async_task: bool,
    pub read_fields: BgWorldFields,
    pub write_fields: BgWorldFields,
}

impl BgNodeAccess {
    /// Нода работает только с BgRuntime/BgFrame и не вызывает BgHost.
    pub const LOCAL: Self = Self {
        reads_world: false,
        writes_world: false,
        writes_self: false,
        publishes_events: false,
        main_thread_only: false,
        barrier: false,
        async_task: false,
        read_fields: BgWorldFields::NONE,
        write_fields: BgWorldFields::NONE,
    };

    /// Нода только читает immutable snapshot мира.
    pub const WORLD_READ: Self = Self {
        reads_world: true,
        read_fields: BgWorldFields::ALL,
        ..Self::LOCAL
    };

    /// Запись только текущей сущности через deferred command buffer.
    pub const SELF_WRITE: Self = Self {
        writes_world: true,
        writes_self: true,
        write_fields: BgWorldFields::ALL,
        ..Self::LOCAL
    };

    /// Audited write-only operations, including dynamic entity targets.
    /// No immediate world result may be consumed by the graph.
    pub const DEFERRED_WRITE: Self = Self {
        writes_world: true,
        write_fields: BgWorldFields::ALL,
        ..Self::LOCAL
    };

    /// Неаудированная или привязанная к владельцу подсистемы нода.
    pub const MAIN_THREAD: Self = Self {
        main_thread_only: true,
        barrier: true,
        ..Self::LOCAL
    };

    pub const ASYNC_TASK: Self = Self {
        async_task: true,
        ..Self::MAIN_THREAD
    };

    /// Публикация события меняет наблюдаемый порядок того же прохода.
    pub const EVENT_WRITE: Self = Self {
        publishes_events: true,
        barrier: true,
        ..Self::LOCAL
    };

    pub const fn world_read(fields: BgWorldFields) -> Self {
        Self {
            read_fields: fields,
            ..Self::WORLD_READ
        }
    }

    pub const fn deferred_write(fields: BgWorldFields) -> Self {
        Self {
            write_fields: fields,
            ..Self::DEFERRED_WRITE
        }
    }

    pub const fn self_write(fields: BgWorldFields) -> Self {
        Self {
            write_fields: fields,
            ..Self::SELF_WRITE
        }
    }

    pub const fn reads(self) -> BgWorldFields {
        if self.reads_world && self.read_fields.is_empty() {
            BgWorldFields::ALL
        } else {
            self.read_fields
        }
    }

    pub const fn writes(self) -> BgWorldFields {
        if self.writes_world && self.write_fields.is_empty() {
            BgWorldFields::ALL
        } else {
            self.write_fields
        }
    }

    pub const fn merge(self, other: Self) -> Self {
        Self {
            reads_world: self.reads_world || other.reads_world,
            writes_world: self.writes_world || other.writes_world,
            writes_self: (self.writes_self || other.writes_self)
                && (!self.writes_world || self.writes_self)
                && (!other.writes_world || other.writes_self),
            publishes_events: self.publishes_events || other.publishes_events,
            main_thread_only: self.main_thread_only || other.main_thread_only,
            barrier: self.barrier || other.barrier,
            async_task: self.async_task || other.async_task,
            read_fields: self.reads().union(other.reads()),
            write_fields: self.writes().union(other.writes()),
        }
    }

    pub const fn worker_local_only(self) -> bool {
        !self.reads_world
            && !self.writes_world
            && !self.publishes_events
            && !self.main_thread_only
            && !self.barrier
            && !self.async_task
    }

    /// Разрешён immutable snapshot мира, но запрещены любые записи,
    /// публикация событий и main-thread-only операции.
    pub const fn worker_read_only(self) -> bool {
        !self.reads().intersects(BgWorldFields::SERIAL_READS)
            && !self.writes_world
            && !self.publishes_events
            && !self.main_thread_only
            && !self.barrier
            && !self.async_task
    }

    /// Безопасная первая фаза parallel writes: вычисление не читает World,
    /// а все записи идут только в self и применяются позже по submission order.
    pub const fn worker_deferred_self_write(self) -> bool {
        self.writes_self && self.worker_deferred_write()
    }

    /// All audited writes are replayed in original submission order.
    pub const fn worker_deferred_write(self) -> bool {
        self.writes_world
            && !self.reads_world
            && !self.publishes_events
            && !self.main_thread_only
            && !self.barrier
            && !self.async_task
    }
}

impl Default for BgNodeAccess {
    fn default() -> Self {
        Self::MAIN_THREAD
    }
}

impl BgNodeCategory {
    /// Отображаемое имя категории (палитра).
    pub fn label(self) -> &'static str {
        match self {
            BgNodeCategory::Events => "События",
            BgNodeCategory::Flow => "Поток",
            BgNodeCategory::Actions => "Действия",
            BgNodeCategory::Navigation => "Навигация",
            BgNodeCategory::Anim => "Анимация",
            BgNodeCategory::Sound => "Звук",
            BgNodeCategory::Combat => "Бой",
            BgNodeCategory::Ui => "Интерфейс",
            BgNodeCategory::Data => "Данные",
            BgNodeCategory::Math => "Математика",
        }
    }

    /// Порядок категорий в палитре.
    pub const ALL: [BgNodeCategory; 10] = [
        BgNodeCategory::Events,
        BgNodeCategory::Flow,
        BgNodeCategory::Actions,
        BgNodeCategory::Navigation,
        BgNodeCategory::Anim,
        BgNodeCategory::Sound,
        BgNodeCategory::Combat,
        BgNodeCategory::Ui,
        BgNodeCategory::Data,
        BgNodeCategory::Math,
    ];
}

/// Вид узла: порты, параметры, активация, исполнение, вычисление.
/// Все методы получают инстанс узла (`node`) — параметры читаются из его
/// карты по схеме [`BgParamSpec`] (см. [`BgNode::param_f32`] и др.).
pub trait BgNodeDef: Send + Sync {
    /// Идентификатор вида в .geb и реестре (kebab-case).
    fn kind_id(&self) -> &str;
    /// Отображаемое имя (палитра, заголовок ноды).
    fn title(&self) -> &str;
    /// Заголовок размещённой ноды: деф может уточнять параметрами
    /// («Есть тег "orc"+»). Дефолт — статический [`Self::title`].
    fn title_of(&self, node: &BgNode) -> String {
        let _ = node;
        self.title().to_string()
    }
    /// Категория палитры.
    fn category(&self) -> BgNodeCategory;

    /// Доступ к миру/потокам для статического планировщика. Новые ноды
    /// обязаны явно ослабить консервативный main-thread default после аудита.
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::MAIN_THREAD
    }

    /// Событийная ли нода (источник активации, exec-входа не имеет).
    fn is_event(&self) -> bool {
        false
    }

    /// Если это событие обновления — расписание всего корневого графа.
    fn update_schedule(&self) -> Option<BgSchedule> {
        None
    }

    /// Латентная ли нода: exec-активация может НЕ продолжить рукав
    /// немедленно (Delay планирует на будущее, MoveTo идёт по кадрам,
    /// Weapon молчит в кулдауне). «Вызвать граф» предупреждает о таких
    /// нодах в подграфе с одноразовым рантаймом.
    fn is_latent(&self) -> bool {
        false
    }

    /// Тик персистентного подграфа ноды (если он у неё есть — RunGraph
    /// «персистентный»). Ядро зовёт в прологе кадра для каждой ноды
    /// плана; подрантайм живёт в `rt.local` ноды. Глубина вложенности
    /// ограничена (BgRuntime::depth).
    #[allow(unused_variables)]
    fn tick_persistent(
        &self,
        node: &BgNode,
        host: &mut dyn crate::host::BgHost,
        self_id: u64,
        rt: &mut BgRuntime,
        frame: &BgFrame,
    ) {
    }

    /// Нода может тикаться в прологе кадра (см. [`Self::tick_persistent`]):
    /// компиляция собирает такие узлы в `BgPlan.persistent`, и ядро зовёт
    /// их `tick_persistent` каждый кадр. Флаг на ДЕФЕ (не на узле) —
    /// запускать или нет, деф решает сам по параметрам узла.
    fn has_persistent_tick(&self) -> bool {
        false
    }

    /// Активация на первом тике инстанса (семантика OnStart).
    fn activates_on_start(&self, _node: &BgNode) -> bool {
        false
    }

    /// Активация кадра: каждый кадр / шина событий / ввод. Побочные
    /// записи scratch-слотов рантайма (payload события) — здесь, как и
    /// раньше — в момент сопоставления, до walk.
    fn activates_frame(
        &self,
        _node: &BgNode,
        _frame: &BgFrame,
        _self_id: u64,
        _rt: &mut BgRuntime,
    ) -> bool {
        false
    }

    /// Таблица входных портов (статическая).
    fn inputs(&self) -> &'static [BgPort];
    /// Таблица выходных портов (статическая).
    fn outputs(&self) -> &'static [BgPort];

    /// Порты, зависящие от параметров узла: резолв сигнатуры вызываемого
    /// .geb (RunGraph). None — узел живёт со статическими таблицами
    /// [`Self::inputs`]/[`Self::outputs`] (не резолвился путь/нет
    /// резолвера/у вызываемого графа сигнатуры нет). Компиляция валидирует
    /// рёбра по нему, редактор рисует по нему пины.
    fn resolve_signature(
        &self,
        _node: &BgNode,
        _res: &mut dyn BgSignatureResolver,
    ) -> Option<GraphSignature> {
        None
    }

    /// Схема параметров (по умолчанию — узел без параметров).
    fn params(&self) -> &'static [BgParamSpec] {
        &[]
    }

    /// Префиксы открытых карт-параметров (ключи `prefix.<имя>`; значения —
    /// как script_params): компиляция не считает их неизвестными.
    fn param_map_prefixes(&self) -> &'static [&'static str] {
        &[]
    }

    /// Узел с параметрами по умолчанию: обязательные спеки — нулевые
    /// значения своего типа; опциональные НЕ пишутся (отсутствие = дефолт,
    /// каноника v2). Палитра редактора спавнит ноды через это.
    fn default_node(&self, id: u64, pos: [f32; 2]) -> BgNode {
        let mut params = std::collections::BTreeMap::new();
        for spec in self.params() {
            if spec.default.is_none() {
                // Enum-параметр (строка с допустимым списком) — первое
                // допустимое значение (пустая строка не компилируется).
                let v = match (spec.ty, spec.options) {
                    (BgParamType::Str, Some(BgParamOptions::Enum(allowed)))
                        if !allowed.is_empty() =>
                    {
                        BgParamValue::Str(allowed[0].to_string())
                    }
                    (BgParamType::F32, _) => BgParamValue::F32(0.0),
                    (BgParamType::Int, _) => BgParamValue::Int(0),
                    (BgParamType::Bool, _) => BgParamValue::Bool(false),
                    (BgParamType::Vec3, _) => BgParamValue::Vec3([0.0; 3]),
                    (BgParamType::Str, _) => BgParamValue::Str(String::new()),
                };
                params.insert(spec.name.to_string(), v);
            }
        }
        BgNode {
            id,
            pos,
            kind: self.kind_id().to_string(),
            params,
        }
    }

    /// Предрасчёт на компиляции (кеш на узел: разбор параметров в
    /// типизированную форму и т.п.). Результат деф забирает в exec/eval
    /// через [`ExecCx::baked`]/[`EvalCx::baked`]. Ошибка — ошибка
    /// компиляции графа.
    fn bake(&self, _node: &BgNode) -> Result<Option<Arc<dyn Any + Send + Sync>>, String> {
        Ok(None)
    }

    /// Исполнение по exec-активации (рукав ноды). Продолжение —
    /// [`ExecCx::next`]/[`ExecCx::walk_to`]; латентные ноды (Delay) не
    /// продолжают, а планируют.
    fn exec(&self, _node: &BgNode, _cx: &mut ExecCx) {}

    /// Вычисление data-выхода `port` (None — нода не data-источник для
    /// этого порта). Рекурсия по входам — [`EvalCx::eval_in`].
    fn eval_out(&self, _node: &BgNode, _port: u32, _cx: &mut EvalCx) -> Option<BgValue> {
        None
    }

    /// Сейв-хуки локального состояния (`BgRuntime::local`, Э2 сейв-системы):
    /// сохранение в YAML-значение и восстановление. Default — None: состояние
    /// ноды не переживает загрузку сейва (ядро предупреждает по обе стороны).
    /// `reg`/`host` — для видов, чьё состояние рекурсивно (персистентный
    /// RunGraph тикает вложенный рантайм).
    fn save_local(
        &self,
        _node: &BgNode,
        _local: &dyn std::any::Any,
        _reg: &BgNodeRegistry,
    ) -> Option<serde_yaml_ng::Value> {
        None
    }
    /// Nested runtimes derive depth from the owner, never from serialized data.
    fn load_local_at_depth(
        &self,
        node: &BgNode,
        value: serde_yaml_ng::Value,
        reg: &BgNodeRegistry,
        host: &mut dyn crate::host::BgHost,
        _owner_depth: u8,
    ) -> Option<Box<dyn std::any::Any + Send>> {
        self.load_local(node, value, reg, host)
    }
    fn load_local(
        &self,
        _node: &BgNode,
        _value: serde_yaml_ng::Value,
        _reg: &BgNodeRegistry,
        _host: &mut dyn crate::host::BgHost,
    ) -> Option<Box<dyn std::any::Any + Send>> {
        None
    }
}

/// Реестр видов узлов: список дефов + индекс по kind_id. Один экземпляр
/// создаётся при старте приложения (яровые + доменные дефы) и делится
/// Arc'ом между миром (компиляция/тик) и панелью (палитра/тела нод).
#[derive(Default)]
pub struct BgNodeRegistry {
    defs: Vec<Arc<dyn BgNodeDef>>,
    index: HashMap<String, usize>,
}

impl fmt::Debug for BgNodeRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BgNodeRegistry({} видов)", self.defs.len())
    }
}

impl BgNodeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Зарегистрировать вид. Повторный kind_id заменяет прежний (warn) —
    /// подмена дефа на ходу не поддерживается.
    pub fn register(&mut self, def: Arc<dyn BgNodeDef>) {
        let id = def.kind_id().to_string();
        if let Some(&i) = self.index.get(&id) {
            log::warn!("реестр нод: вид «{id}» уже зарегистрирован — заменяю");
            self.defs[i] = def;
            return;
        }
        self.index.insert(id, self.defs.len());
        self.defs.push(def);
    }

    /// Деф по идентификатору вида.
    pub fn get(&self, kind_id: &str) -> Option<Arc<dyn BgNodeDef>> {
        self.index.get(kind_id).map(|&i| Arc::clone(&self.defs[i]))
    }

    /// Все виды в порядке регистрации.
    pub fn all(&self) -> impl Iterator<Item = Arc<dyn BgNodeDef>> + '_ {
        self.defs.iter().map(Arc::clone)
    }

    /// Виды категории (палитра; порядок регистрации).
    pub fn by_category(&self, category: BgNodeCategory) -> Vec<Arc<dyn BgNodeDef>> {
        self.defs
            .iter()
            .filter(|d| d.category() == category)
            .map(Arc::clone)
            .collect()
    }
}
