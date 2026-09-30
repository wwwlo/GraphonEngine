//! Визуальные скрипты (этап 23b) — модель узлов поведения, формат `.geb`.
//!
//! Граф — событийный, с ДВУМЯ сортами линий: exec-рёбра (порядок действий,
//! как в Blueprint) и data-рёбра (значения). Активация — событие
//! ([`BgNodeKind::OnStart`]/[`BgNodeKind::OnUpdate`]/[`BgNodeKind::OnKey`]/
//! [`BgNodeKind::OnCollision`]); от его exec-выхода интерпретатор идёт по
//! exec-рёбрам, исполняя ноды-действия; data-входы вычисляются в
//! топопорядке (data-подграф ацикличен — проверяет [`BehaviorGraph::compile`],
//! циклы потока легальны — их ограничивает лимит шагов).
//!
//! Графы живут РЯДОМ с авторскими поведениями (`GesBehavior`, этап 23):
//! те же сущности, тот же play-слой, тот же ввод. Состояние исполнения
//! (переменные, отложенные Delay) — [`BgRuntime`], не сериализуется.
//!
//! Файл `.geb` — YAML (serde_yaml_ng, канонический писатель как у `.ges`/
//! `.gsg`): узел несёт `kind` (внутренний тег enum) + собственные параметры,
//! рёбра — ссылки (узел, порт). Порты нумеруются с 0.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;

/// Версия формата .geb (несовместимые правки модели — инкремент).
pub const BG_VERSION: u32 = 1;

/// Лимит exec-шагов на тик одной сущности: защита от цикла потока без
/// выхода (легален структурно). Превышение — warn раз и стоп ветки.
pub const BG_STEP_LIMIT: u32 = 10_000;

// ─── Типы и значения портов ──────────────────────────────────────────────

/// Тип значения на порту. Exec — линия потока исполнения, остальные —
/// типизированные данные. Строгая типизация (сплатов, как в шейдер-графах,
/// нет — у скриптов семантика другая).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BgType {
    Exec,
    F32,
    Bool,
    Vec3,
    Entity,
}

impl fmt::Display for BgType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            BgType::Exec => "exec",
            BgType::F32 => "f32",
            BgType::Bool => "bool",
            BgType::Vec3 => "vec3",
            BgType::Entity => "entity",
        })
    }
}

/// Значение data-порта (вход по умолчанию / переменная / вычисление).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum BgValue {
    F32(f32),
    Bool(bool),
    Vec3([f32; 3]),
    Entity(u64),
}

impl BgValue {
    /// Тип значения (для проверки рёбер и дефолтов).
    pub const fn ty(self) -> BgType {
        match self {
            BgValue::F32(_) => BgType::F32,
            BgValue::Bool(_) => BgType::Bool,
            BgValue::Vec3(_) => BgType::Vec3,
            BgValue::Entity(_) => BgType::Entity,
        }
    }
}

/// Порт: имя (для редактора), тип и значение входа без подключения
/// (у exec-портов и выходов — None).
#[derive(Clone, Copy, Debug)]
pub struct BgPort {
    pub name: &'static str,
    pub ty: BgType,
    pub default: Option<BgValue>,
}

const EXEC_IN: BgPort = BgPort { name: "пуск", ty: BgType::Exec, default: None };
const EXEC_NEXT: BgPort = BgPort { name: "далее", ty: BgType::Exec, default: None };

const fn data_in(name: &'static str, default: BgValue) -> BgPort {
    BgPort { name, ty: default.ty(), default: Some(default) }
}

const fn data_out(name: &'static str, ty: BgType) -> BgPort {
    BgPort { name, ty, default: None }
}

/// Операция сравнения ([`BgNodeKind::Compare`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum CompareOp {
    Less,
    Greater,
    Equal,
}

// ─── Модель узлов ────────────────────────────────────────────────────────

/// Вид ноды. Портовые таблицы — [`BgNodeKind::inputs`]/[`BgNodeKind::outputs`].
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum BgNodeKind {
    // ── События: exec-выход, data-входов нет ──
    /// Активация один раз при входе в Play (до первого update).
    OnStart,
    /// Активация каждый кадр Play.
    OnUpdate,
    /// Нажатие действия (грань «не зажато → зажато»; авто-повтор не тикает).
    OnKey {
        action: crate::input::GameAction,
    },
    /// Начало столкновения физики с участием сущности (EventBus, этап 23);
    /// второй участник — [`BgNodeKind::OtherEntity`].
    OnCollision,

    // ── Поток ──
    /// Развилка: cond → выход «да»/«нет».
    Branch,
    /// Последовательность: оба выхода по очереди.
    Sequence,
    /// Задержка (latent): продолжение через `seconds` игрового времени.
    Delay { seconds: f32 },

    // ── Действия (exec-вход «пуск», exec-выход «далее») ──
    /// Сдвиг сущности в мире (дельта к текущей позиции).
    Translate,
    /// Поворот сущности (дельта к Эйлеру YXZ, ГРАДУСЫ).
    Rotate,
    /// Включить/выключить сущность (глаз «Иерархии»; скрытая не тикается).
    SetEnabled,
    /// Заспавнить простой объект (процедурный меш; позиция без входа —
    /// позиция сущности).
    SpawnObject { mesh: String },
    /// Удалить сущность (цель без входа — своя).
    Destroy,
    /// Переменную графа ← значение.
    SetVar { var: String },
    /// Сообщение в лог (раз в кадр на ноду — дебаг-вывод).
    Log { text: String },

    // ── Данные ──
    ConstantScalar { value: f32 },
    ConstantBool { value: bool },
    ConstantVec3 { value: [f32; 3] },
    /// Чтение переменной графа (необъявленная — ошибка компиляции).
    GetVar { var: String },
    /// Своя сущность.
    SelfEntity,
    /// Второй участник столкновения (вне OnCollision — своя).
    OtherEntity,
    /// Дельта времени кадра (сек).
    DeltaTime,
    /// Игровое время Play (сек от старта).
    Time,
    /// Оси WASD (forward, strafe, up — по −1..1).
    MoveInput,

    // ── Математика f32 ──
    Add,
    Subtract,
    Multiply,
    Divide,
    Lerp,
    Compare { op: CompareOp },
    Not,
    And,
}

impl BgNodeKind {
    /// Отображаемое имя (палитра редактора).
    pub fn title(&self) -> &'static str {
        match self {
            BgNodeKind::OnStart => "При старте",
            BgNodeKind::OnUpdate => "Каждый кадр",
            BgNodeKind::OnKey { .. } => "По клавише",
            BgNodeKind::OnCollision => "При столкновении",
            BgNodeKind::Branch => "Развилка",
            BgNodeKind::Sequence => "Последовательность",
            BgNodeKind::Delay { .. } => "Задержка",
            BgNodeKind::Translate => "Сдвиг",
            BgNodeKind::Rotate => "Поворот",
            BgNodeKind::SetEnabled => "Включить/выключить",
            BgNodeKind::SpawnObject { .. } => "Заспавнить объект",
            BgNodeKind::Destroy => "Удалить",
            BgNodeKind::SetVar { .. } => "Переменной ←",
            BgNodeKind::Log { .. } => "В лог",
            BgNodeKind::ConstantScalar { .. } => "Число",
            BgNodeKind::ConstantBool { .. } => "Истина/ложь",
            BgNodeKind::ConstantVec3 { .. } => "Вектор",
            BgNodeKind::GetVar { .. } => "Переменная",
            BgNodeKind::SelfEntity => "Своя сущность",
            BgNodeKind::OtherEntity => "Другая сущность",
            BgNodeKind::DeltaTime => "Дельта кадра",
            BgNodeKind::Time => "Время игры",
            BgNodeKind::MoveInput => "Оси WASD",
            BgNodeKind::Add => "Сложение",
            BgNodeKind::Subtract => "Вычитание",
            BgNodeKind::Multiply => "Умножение",
            BgNodeKind::Divide => "Деление",
            BgNodeKind::Lerp => "Интерполяция",
            BgNodeKind::Compare { .. } => "Сравнение",
            BgNodeKind::Not => "Отрицание",
            BgNodeKind::And => "И",
        }
    }

    /// Входные порты: у событий пусто, у прочих первый — exec «пуск».
    pub fn inputs(&self) -> &'static [BgPort] {
        const NONE: &[BgPort] = &[];
        const ZERO: BgPort = data_in("a", BgValue::F32(0.0));
        const BRANCH: &[BgPort] = &[EXEC_IN, data_in("условие", BgValue::Bool(false))];
        const SEQ_DELAY: &[BgPort] = &[EXEC_IN];
        const TRANSLATE: &[BgPort] = &[EXEC_IN, data_in("дельта", BgValue::Vec3([0.0; 3]))];
        const ROTATE: &[BgPort] = &[EXEC_IN, data_in("градусы", BgValue::Vec3([0.0; 3]))];
        const SET_ENABLED: &[BgPort] = &[
            EXEC_IN,
            data_in("включить", BgValue::Bool(true)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const SPAWN: &[BgPort] = &[EXEC_IN, data_in("позиция", BgValue::Vec3([0.0; 3]))];
        const DESTROY: &[BgPort] = &[EXEC_IN, data_in("цель", BgValue::Entity(0))];
        const SET_VAR: &[BgPort] = &[EXEC_IN, data_in("значение", BgValue::F32(0.0))];
        const AB_F32: &[BgPort] = &[ZERO, data_in("b", BgValue::F32(0.0))];
        const LERP: &[BgPort] = &[
            data_in("a", BgValue::F32(0.0)),
            data_in("b", BgValue::F32(0.0)),
            data_in("t", BgValue::F32(0.0)),
        ];
        const NOT: &[BgPort] = &[data_in("a", BgValue::Bool(false))];
        const AND: &[BgPort] = &[
            data_in("a", BgValue::Bool(false)),
            data_in("b", BgValue::Bool(false)),
        ];
        match self {
            BgNodeKind::OnStart | BgNodeKind::OnUpdate | BgNodeKind::OnKey { .. }
            | BgNodeKind::OnCollision => NONE,
            BgNodeKind::Branch => BRANCH,
            BgNodeKind::Sequence | BgNodeKind::Delay { .. } | BgNodeKind::Log { .. } => SEQ_DELAY,
            BgNodeKind::Translate => TRANSLATE,
            BgNodeKind::Rotate => ROTATE,
            BgNodeKind::SetEnabled => SET_ENABLED,
            BgNodeKind::SpawnObject { .. } => SPAWN,
            BgNodeKind::Destroy => DESTROY,
            BgNodeKind::SetVar { .. } => SET_VAR,
            BgNodeKind::ConstantScalar { .. } | BgNodeKind::ConstantBool { .. }
            | BgNodeKind::ConstantVec3 { .. } | BgNodeKind::GetVar { .. }
            | BgNodeKind::SelfEntity | BgNodeKind::OtherEntity
            | BgNodeKind::DeltaTime | BgNodeKind::Time | BgNodeKind::MoveInput => NONE,
            BgNodeKind::Add | BgNodeKind::Subtract | BgNodeKind::Multiply
            | BgNodeKind::Divide | BgNodeKind::Compare { .. } => AB_F32,
            BgNodeKind::Lerp => LERP,
            BgNodeKind::Not => NOT,
            BgNodeKind::And => AND,
        }
    }

    /// Выходные порты (exec у событий/потока/действий, data у остальных).
    pub fn outputs(&self) -> &'static [BgPort] {
        const NEXT: &[BgPort] = &[EXEC_NEXT];
        const BRANCH: &[BgPort] = &[
            BgPort { name: "да", ty: BgType::Exec, default: None },
            BgPort { name: "нет", ty: BgType::Exec, default: None },
        ];
        const SEQ: &[BgPort] = &[
            BgPort { name: "1", ty: BgType::Exec, default: None },
            BgPort { name: "2", ty: BgType::Exec, default: None },
        ];
        const DELAY: &[BgPort] =
            &[BgPort { name: "после", ty: BgType::Exec, default: None }];
        const F32_VAL: &[BgPort] = &[data_out("значение", BgType::F32)];
        const BOOL_VAL: &[BgPort] = &[data_out("значение", BgType::Bool)];
        const VEC3_VAL: &[BgPort] = &[data_out("значение", BgType::Vec3)];
        const ENTITY_VAL: &[BgPort] = &[data_out("значение", BgType::Entity)];
        const F32_RES: &[BgPort] = &[data_out("результат", BgType::F32)];
        const BOOL_RES: &[BgPort] = &[data_out("результат", BgType::Bool)];
        match self {
            BgNodeKind::OnStart | BgNodeKind::OnUpdate | BgNodeKind::OnKey { .. }
            | BgNodeKind::OnCollision => NEXT,
            BgNodeKind::Branch => BRANCH,
            BgNodeKind::Sequence => SEQ,
            BgNodeKind::Delay { .. } => DELAY,
            BgNodeKind::Translate | BgNodeKind::Rotate | BgNodeKind::SetEnabled
            | BgNodeKind::SpawnObject { .. } | BgNodeKind::Destroy
            | BgNodeKind::SetVar { .. } | BgNodeKind::Log { .. } => NEXT,
            BgNodeKind::ConstantScalar { .. } | BgNodeKind::GetVar { .. }
            | BgNodeKind::DeltaTime | BgNodeKind::Time => F32_VAL,
            BgNodeKind::ConstantBool { .. } => BOOL_VAL,
            BgNodeKind::ConstantVec3 { .. } | BgNodeKind::MoveInput => VEC3_VAL,
            BgNodeKind::SelfEntity | BgNodeKind::OtherEntity => ENTITY_VAL,
            BgNodeKind::Add | BgNodeKind::Subtract | BgNodeKind::Multiply
            | BgNodeKind::Divide | BgNodeKind::Lerp => F32_RES,
            BgNodeKind::Compare { .. } | BgNodeKind::Not | BgNodeKind::And => BOOL_RES,
        }
    }

    /// Событие ли нода (источник активации, exec-входа не имеет).
    pub fn is_event(&self) -> bool {
        matches!(
            self,
            BgNodeKind::OnStart
                | BgNodeKind::OnUpdate
                | BgNodeKind::OnKey { .. }
                | BgNodeKind::OnCollision
        )
    }
}

/// Узел графа: стабильный id (рёбра и undo), позиция для редактора и вид.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct BgNode {
    pub id: u64,
    /// Позиция на канвасе редактора (в единицах графа).
    pub pos: [f32; 2],
    #[serde(flatten)]
    pub kind: BgNodeKind,
}

/// Ребро: выход (узел, порт) → вход (узел, порт). Data-вход — не более
/// одного ребра; exec-вход — сколько угодно (порядок — канонический).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BgEdge {
    pub from_node: u64,
    pub from_port: u32,
    pub to_node: u64,
    pub to_port: u32,
}

/// Переменная графа: имя + стартовое значение (f32 — весь состав v1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BgVar {
    pub name: String,
    #[serde(default)]
    pub value: f32,
}

/// Граф поведения как ассет `.geb`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct BehaviorGraph {
    pub version: u32,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub vars: Vec<BgVar>,
    #[serde(default)]
    pub nodes: Vec<BgNode>,
    #[serde(default)]
    pub edges: Vec<BgEdge>,
}

impl BehaviorGraph {
    /// Пустой граф (событийный: без нод ничего не делает — это валидно).
    pub fn new(name: &str) -> Self {
        BehaviorGraph {
            version: BG_VERSION,
            name: name.to_string(),
            vars: Vec::new(),
            nodes: Vec::new(),
            edges: Vec::new(),
        }
    }

    /// Каноническая запись .geb (узлы по id, рёбра по назначению) —
    /// byte-stable диффы в git, как у .ges/.gsg.
    pub fn to_geb_string(&self) -> Result<String, serde_yaml_ng::Error> {
        let mut g = self.clone();
        g.canonicalize();
        serde_yaml_ng::to_string(&g)
    }

    pub fn from_geb_str(s: &str) -> Result<Self, serde_yaml_ng::Error> {
        serde_yaml_ng::from_str(s)
    }

    /// Канонизация: узлы по возрастанию id, рёбра по (to_node, to_port).
    pub fn canonicalize(&mut self) {
        self.nodes.sort_by_key(|n| n.id);
        self.edges
            .sort_by_key(|e| (e.to_node, e.to_port, e.from_node, e.from_port));
    }

    /// Стабильный свободный id узла.
    pub fn free_node_id(&self) -> u64 {
        self.nodes.iter().map(|n| n.id).max().unwrap_or(0) + 1
    }

    fn node(&self, id: u64) -> Option<&BgNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    /// Компиляция: проверка структуры (рёбра в никуда, типы, несколько
    /// data-рёбер в один вход, циклы data-подграфа, необъявленные
    /// переменные) и подготовка таблиц исполнения. Успех → [`BgPlan`].
    /// Exec-вход, в отличие от data, принимает НЕСКОЛЬКО рёбер (паттерн
    /// «вход в цикл снаружи и изнутри»); порядок их исполнения —
    /// канонический порядок рёбер.
    pub fn compile(&self) -> Result<BgPlan, BgError> {
        // Рёбра: цель должна существовать, типы — совпадать, data-вход — один.
        let mut incoming_data: HashMap<(u64, u32), BgEdge> = HashMap::new();
        let mut exec_outs: HashMap<(u64, u32), Vec<BgEdge>> = HashMap::new();
        for e in &self.edges {
            let Some(from) = self.node(e.from_node) else {
                return Err(BgError::BadEdge { edge: *e });
            };
            let Some(to) = self.node(e.to_node) else {
                return Err(BgError::BadEdge { edge: *e });
            };
            let Some(out) = from.kind.outputs().get(e.from_port as usize) else {
                return Err(BgError::BadEdge { edge: *e });
            };
            let Some(inp) = to.kind.inputs().get(e.to_port as usize) else {
                return Err(BgError::BadEdge { edge: *e });
            };
            if out.ty != inp.ty {
                return Err(BgError::TypeMismatch {
                    node: e.to_node,
                    port: inp.name,
                    want: inp.ty,
                    got: out.ty,
                });
            }
            if out.ty == BgType::Exec {
                exec_outs.entry((e.from_node, e.from_port)).or_default().push(*e);
            } else if incoming_data.contains_key(&(e.to_node, e.to_port)) {
                return Err(BgError::FanIn { node: e.to_node, port: inp.name });
            } else {
                incoming_data.insert((e.to_node, e.to_port), *e);
            }
        }
        // Переменные: каждое имя объявлено ровно раз; Get/SetVar известны.
        let mut vars: HashMap<&str, f32> = HashMap::new();
        for v in &self.vars {
            if vars.insert(v.name.as_str(), v.value).is_some() {
                return Err(BgError::DuplicateVar { var: v.name.clone() });
            }
        }
        for n in &self.nodes {
            if let BgNodeKind::GetVar { var } | BgNodeKind::SetVar { var } = &n.kind {
                if !vars.contains_key(var.as_str()) {
                    return Err(BgError::UnknownVar { node: n.id, var: var.clone() });
                }
            }
        }
        // Топопорядок data-подграфа ( Kahn по data-рёбрам ): зависимости
        // раньше потребителей. Exec-рёбра в порядок не входят.
        let data_deps_of = |id: u64| -> Vec<u64> {
            self.edges
                .iter()
                .filter(|e| {
                    e.to_node == id
                        && self
                            .node(e.from_node)
                            .map(|f| f.kind.outputs().get(e.from_port as usize))
                            .flatten()
                            .map(|p| p.ty)
                            .unwrap_or(BgType::Exec)
                            != BgType::Exec
                })
                .map(|e| e.from_node)
                .collect()
        };
        let mut order: Vec<u64> = Vec::with_capacity(self.nodes.len());
        let mut emitted: std::collections::HashSet<u64> = std::collections::HashSet::new();
        // Итеративный Kahn: повторяем, пока находятся узлы с готовыми зависимостями.
        let mut remaining: Vec<u64> = self.nodes.iter().map(|n| n.id).collect();
        while !remaining.is_empty() {
            let mut progress = false;
            remaining.retain(|&id| {
                if data_deps_of(id).iter().all(|d| emitted.contains(d)) {
                    order.push(id);
                    emitted.insert(id);
                    progress = true;
                    false
                } else {
                    true
                }
            });
            if !progress {
                let node = *remaining.first().expect("непустой остаток");
                return Err(BgError::Cycle { node });
            }
        }
        Ok(BgPlan {
            graph: self.clone(),
            incoming_data,
            // Порядок исполнения нескольких рёбер одного exec-выхода —
            // канонический (по цели).
            exec_outs: exec_outs
                .into_iter()
                .map(|(k, mut v)| {
                    v.sort_by_key(|e| (e.to_node, e.to_port));
                    (k, v)
                })
                .collect(),
            data_order: order,
        })
    }
}

// ─── Ошибки ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub enum BgError {
    /// Ребро ссылается на несуществующий узел или порт.
    BadEdge { edge: BgEdge },
    /// Тип источника не совпадает с типом входа.
    TypeMismatch { node: u64, port: &'static str, want: BgType, got: BgType },
    /// Несколько data-рёбер в один вход (значение неоднозначно).
    FanIn { node: u64, port: &'static str },
    /// Цикл в data-подграфе — вычисление не сходится.
    Cycle { node: u64 },
    /// Get/SetVar на необъявленную переменную.
    UnknownVar { node: u64, var: String },
    /// Переменная объявлена дважды.
    DuplicateVar { var: String },
}

impl fmt::Display for BgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BgError::BadEdge { edge } => write!(
                f,
                "ребро {:#x}.{} → {:#x}.{} ведёт в никуда",
                edge.from_node, edge.from_port, edge.to_node, edge.to_port
            ),
            BgError::TypeMismatch { node, port, want, got } => {
                write!(f, "узел {node}, вход «{port}»: ожидается {want}, приходит {got}")
            }
            BgError::FanIn { node, port } => {
                write!(f, "узел {node}: во вход «{port}» ведут несколько data-рёбер")
            }
            BgError::Cycle { node } => write!(f, "цикл в data-подграфе через узел {node}"),
            BgError::UnknownVar { node, var } => {
                write!(f, "узел {node}: переменная «{var}» не объявлена в графе")
            }
            BgError::DuplicateVar { var } => write!(f, "переменная «{var}» объявлена дважды"),
        }
    }
}

impl std::error::Error for BgError {}

// ─── План исполнения ─────────────────────────────────────────────────────

/// Скомпилированный граф: таблицы для интерпретатора. Пересобирается при
/// загрузке ассета и после правки в редакторе; сам граф неизменен.
#[derive(Clone, Debug)]
pub struct BgPlan {
    pub graph: BehaviorGraph,
    /// data-вход: (узел, порт) → ребро-источник (exec-рёбра тут не живут).
    pub incoming_data: HashMap<(u64, u32), BgEdge>,
    /// exec-выход: (узел, порт) → рёбра-продолжения в порядке исполнения.
    pub exec_outs: HashMap<(u64, u32), Vec<BgEdge>>,
    /// Узлы в порядке вычисления data-подграфа (зависимости раньше).
    pub data_order: Vec<u64>,
}

// ─── Интерпретатор (исполнение — этап 23b-b; тикает из world.rs) ─────────

/// Состояние исполнения графа на сущности: переменные, отложенные Delay,
/// флаг «OnStart уже активирован». Заводится в start_play, не сериализуется.
#[derive(Clone, Debug, Default)]
pub struct BgRuntime {
    /// Живые значения переменных (порядок — как в графе).
    pub vars: Vec<f32>,
    /// Отложенные продолжения Delay: (игровое время продолжения, узел).
    pub pending: Vec<(f32, u64)>,
    /// OnStart отработал.
    pub started: bool,
    /// Лимит шагов на тик (превышение — warn раз и обрыв ветки).
    steps: u32,
    /// Раз предупреждённые сообщения (лимит шагов, нет переменной).
    warned: std::collections::HashSet<&'static str>,
}

// ─── Тесты ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::GameAction;

    fn n(id: u64, x: f32, y: f32, kind: BgNodeKind) -> BgNode {
        BgNode { id, pos: [x, y], kind }
    }

    fn e(from: u64, fp: u32, to: u64, tp: u32) -> BgEdge {
        BgEdge { from_node: from, from_port: fp, to_node: to, to_port: tp }
    }

    /// Демо-граф: OnUpdate → Branch(sin-подобное условие) → да: Rotate;
    /// плюс переменная-счётчик через SetVar/Add/GetVar.
    fn demo_graph() -> BehaviorGraph {
        let mut g = BehaviorGraph::new("вертушка");
        g.vars = vec![BgVar { name: "счётчик".into(), value: 0.0 }];
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(2, 160.0, 40.0, BgNodeKind::Branch),
            n(3, 340.0, 0.0, BgNodeKind::Compare { op: CompareOp::Less }),
            n(4, 340.0, 160.0, BgNodeKind::ConstantScalar { value: 3.0 }),
            n(5, 340.0, 260.0, BgNodeKind::Time),
            n(6, 520.0, 20.0, BgNodeKind::Rotate),
            n(7, 520.0, 200.0, BgNodeKind::ConstantVec3 { value: [0.0, 67.5, 0.0] }),
        ];
        g.edges = vec![
            e(1, 0, 2, 0), // OnUpdate → пуск Branch
            e(5, 0, 3, 0), // Time → a
            e(4, 0, 3, 1), // 3.0 → b
            e(3, 0, 2, 1), // Less → условие
            e(2, 0, 6, 0), // да → пуск Rotate
            e(7, 0, 6, 1), // [0, 67.5, 0] → градусы
        ];
        g
    }

    /// Канонический round-trip: строка → граф → строка, байт в байт.
    #[test]
    fn geb_round_trip_is_canonical() {
        let mut g = demo_graph();
        g.canonicalize();
        let s = g.to_geb_string().unwrap();
        let g2 = BehaviorGraph::from_geb_str(&s).unwrap();
        assert_eq!(g2, g);
        assert_eq!(g2.to_geb_string().unwrap(), s);
    }

    /// Канонизация не зависит от порядка узлов/рёбер на входе.
    #[test]
    fn canonicalization_is_order_independent() {
        let mut g = demo_graph();
        g.nodes.reverse();
        g.edges.reverse();
        assert_eq!(g.to_geb_string().unwrap(), demo_graph().to_geb_string().unwrap());
    }

    /// Trap-строки YAML («on», «1.10») в именах переменных не ломают тип.
    #[test]
    fn trap_strings_survive() {
        let mut g = BehaviorGraph::new("1.10");
        g.vars = vec![
            BgVar { name: "on".into(), value: 1.0 },
            BgVar { name: "да".into(), value: -0.0 },
        ];
        let s = g.to_geb_string().unwrap();
        let g2 = BehaviorGraph::from_geb_str(&s).unwrap();
        assert_eq!(g2.vars[0].name, "on");
        assert_eq!(g2.vars[1].name, "да");
        // -0.0 нормализуется при записи/чтении без расхождения канона.
        assert_eq!(g2.to_geb_string().unwrap(), g.to_geb_string().unwrap());
    }

    /// Демо-граф компилируется: порядок данных — зависимости раньше.
    #[test]
    fn demo_compiles_with_topo_order() {
        let plan = demo_graph().compile().unwrap();
        let pos = |id: u64| plan.data_order.iter().position(|&x| x == id).unwrap();
        // Compare зависит от Time и ConstantScalar, Rotate — ни от кого (exec).
        assert!(pos(5) < pos(3));
        assert!(pos(4) < pos(3));
        assert_eq!(plan.data_order.len(), plan.graph.nodes.len());
    }

    /// Пустой граф валиден (ничего не делает — легально).
    #[test]
    fn empty_graph_compiles() {
        BehaviorGraph::new("пустой").compile().unwrap();
    }

    #[test]
    fn bad_edge_is_rejected() {
        let mut g = demo_graph();
        g.edges.push(e(1, 0, 99, 0));
        assert!(matches!(
            g.compile(),
            Err(BgError::BadEdge { edge }) if edge == e(1, 0, 99, 0)
        ));
        // Порт-выход за границей таблицы.
        let mut g = demo_graph();
        g.edges.push(e(1, 5, 2, 0));
        assert!(matches!(g.compile(), Err(BgError::BadEdge { .. })));
    }

    #[test]
    fn type_mismatch_is_rejected() {
        let mut g = BehaviorGraph::new("типы");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(2, 160.0, 0.0, BgNodeKind::Translate),
            n(3, 160.0, 160.0, BgNodeKind::ConstantScalar { value: 1.0 }),
        ];
        g.edges = vec![e(1, 0, 2, 0), e(3, 0, 2, 1)]; // f32 → vec3
        assert!(matches!(
            g.compile(),
            Err(BgError::TypeMismatch { want: BgType::Vec3, got: BgType::F32, .. })
        ));
    }

    /// Несколько data-рёбер в один вход запрещены; exec-вход принимает
    /// сколько угодно рёбер (порядок = канонический порядок целей).
    #[test]
    fn data_fan_in_is_rejected_but_exec_multi_in_is_fine() {
        let mut g = BehaviorGraph::new("два значения");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::ConstantBool { value: true }),
            n(2, 160.0, 0.0, BgNodeKind::ConstantBool { value: false }),
            n(3, 320.0, 0.0, BgNodeKind::OnUpdate),
            n(4, 480.0, 0.0, BgNodeKind::Branch),
        ];
        g.edges = vec![e(1, 0, 4, 1), e(2, 0, 4, 1), e(3, 0, 4, 0)];
        assert!(matches!(g.compile(), Err(BgError::FanIn { node: 4, .. })));
        // Exec: OnStart и Delay.после оба ведут в Rotate.пуск — легально.
        let mut g = BehaviorGraph::new("петля");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnStart),
            n(2, 160.0, 0.0, BgNodeKind::Delay { seconds: 0.5 }),
            n(3, 320.0, 0.0, BgNodeKind::Rotate),
        ];
        g.edges = vec![e(1, 0, 3, 0), e(3, 0, 2, 0), e(2, 0, 3, 0)];
        let plan = g.compile().unwrap();
        let nexts = &plan.exec_outs[&(3, 0)];
        assert_eq!(nexts.len(), 1);
        assert_eq!(nexts[0].to_node, 2);
    }

    /// Цикл в data-подграфе ловится (Add сам на себя); exec-цикл — легален.
    #[test]
    fn data_cycle_is_rejected_but_exec_cycle_is_fine() {
        let mut g = BehaviorGraph::new("цикл");
        g.vars = vec![BgVar { name: "x".into(), value: 0.0 }];
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnUpdate),
            n(2, 160.0, 0.0, BgNodeKind::Delay { seconds: 1.0 }),
            n(3, 320.0, 0.0, BgNodeKind::Add),
            n(4, 320.0, 140.0, BgNodeKind::ConstantScalar { value: 1.0 }),
        ];
        // data-цикл: Add.a ← Add.результат
        g.edges = vec![e(3, 0, 3, 0)];
        assert!(matches!(g.compile(), Err(BgError::Cycle { node: 3 })));
        // Exec-цикл легален: вход Rotate кормят и OnStart, и Delay.после
        // (мульти-вход); цикл рвёт Delay, бесконечный ловит лимит шагов.
        let mut g = BehaviorGraph::new("пинг");
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::OnStart),
            n(2, 160.0, 0.0, BgNodeKind::Delay { seconds: 0.5 }),
            n(3, 320.0, 0.0, BgNodeKind::Rotate),
        ];
        g.edges = vec![e(1, 0, 3, 0), e(3, 0, 2, 0), e(2, 0, 3, 0)];
        g.compile().unwrap();
    }

    /// Get/SetVar на необъявленную переменную — ошибка; объявленную — ок.
    #[test]
    fn unknown_var_is_rejected() {
        let mut g = BehaviorGraph::new("мимо");
        g.nodes = vec![n(1, 0.0, 0.0, BgNodeKind::GetVar { var: "нет".into() })];
        assert!(matches!(
            g.compile(),
            Err(BgError::UnknownVar { var, .. }) if var == "нет"
        ));
        let mut g = BehaviorGraph::new("на месте");
        g.vars = vec![BgVar { name: "x".into(), value: 0.0 }];
        g.nodes = vec![
            n(1, 0.0, 0.0, BgNodeKind::SetVar { var: "x".into() }),
            n(2, 160.0, 0.0, BgNodeKind::GetVar { var: "x".into() }),
        ];
        g.compile().unwrap();
    }

    /// Дубликат переменной — ошибка; ключ OnKey сериализуется snake_case.
    #[test]
    fn duplicate_var_and_key_node() {
        let mut g = BehaviorGraph::new("дубль");
        g.vars = vec![
            BgVar { name: "x".into(), value: 0.0 },
            BgVar { name: "x".into(), value: 1.0 },
        ];
        assert!(matches!(g.compile(), Err(BgError::DuplicateVar { var }) if var == "x"));
        // OnKey round-trip: action = "jump".
        let mut g = BehaviorGraph::new("прыжок");
        g.nodes = vec![n(1, 0.0, 0.0, BgNodeKind::OnKey { action: GameAction::Jump })];
        let s = g.to_geb_string().unwrap();
        assert!(s.contains("action: jump"), "OnKey в файле: {s}");
        assert_eq!(BehaviorGraph::from_geb_str(&s).unwrap(), g);
    }

    /// Портовые таблицы согласованы: exec-вход первый у не-событий,
    /// дефолты совпадают по типу с портом.
    #[test]
    fn port_tables_are_consistent() {
        let all: Vec<BgNodeKind> = vec![
            BgNodeKind::OnStart,
            BgNodeKind::OnUpdate,
            BgNodeKind::OnKey { action: GameAction::Fire },
            BgNodeKind::OnCollision,
            BgNodeKind::Branch,
            BgNodeKind::Sequence,
            BgNodeKind::Delay { seconds: 1.0 },
            BgNodeKind::Translate,
            BgNodeKind::Rotate,
            BgNodeKind::SetEnabled,
            BgNodeKind::SpawnObject { mesh: "cube:1".into() },
            BgNodeKind::Destroy,
            BgNodeKind::SetVar { var: "x".into() },
            BgNodeKind::Log { text: "т".into() },
            BgNodeKind::ConstantScalar { value: 0.0 },
            BgNodeKind::ConstantBool { value: true },
            BgNodeKind::ConstantVec3 { value: [0.0; 3] },
            BgNodeKind::GetVar { var: "x".into() },
            BgNodeKind::SelfEntity,
            BgNodeKind::OtherEntity,
            BgNodeKind::DeltaTime,
            BgNodeKind::Time,
            BgNodeKind::MoveInput,
            BgNodeKind::Add,
            BgNodeKind::Subtract,
            BgNodeKind::Multiply,
            BgNodeKind::Divide,
            BgNodeKind::Lerp,
            BgNodeKind::Compare { op: CompareOp::Less },
            BgNodeKind::Not,
            BgNodeKind::And,
        ];
        for k in all {
            assert!(!k.title().is_empty());
            let has_exec_in = k.inputs().iter().any(|p| p.ty == BgType::Exec);
            let has_exec_out = k.outputs().iter().any(|p| p.ty == BgType::Exec);
            assert_eq!(k.is_event(), !has_exec_in && has_exec_out, "{}", k.title());
            for p in k.inputs() {
                if let Some(d) = p.default {
                    assert_eq!(d.ty(), p.ty, "{}: дефолт входа «{}»", k.title(), p.name);
                }
            }
        }
    }
}
