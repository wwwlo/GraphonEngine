//! Модель behavior-графа v2: типы и значения портов, параметры узлов,
//! узлы/рёбра/переменные, канонический YAML. Ядро не знает ни о мире, ни
//! о конкретных видах узлов — они живут в реестре ([`crate::registry`]).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// Версия формата `.geb`. v2 — узел несёт карту параметров `params` по
/// схеме вида из реестра (v1 — flattened-поля варианта enum; старые файлы
/// конвертируются в graphon_app при чтении).
pub const BG_VERSION: u32 = 2;

/// serde-skip для `tick_interval`: дефолт 0 (каждый кадр) в файл не пишется.
fn is_zero_f32(v: &f32) -> bool {
    *v == 0.0
}

/// Верхняя граница периода тика (сек): UI-поле и формат живут в одном
/// диапазоне. Больше — бессмысленно для AI-LOD и опасно очередью событий.
pub const BG_MAX_TICK_INTERVAL: f32 = 10.0;

/// Нормализовать `tick_interval`: NaN/inf → 0 (каждый кадр), иначе кламп
/// 0..=[`BG_MAX_TICK_INTERVAL`]. Одна точка истины для чтения, записи,
/// компиляции и панели.
pub fn normalize_tick_interval(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, BG_MAX_TICK_INTERVAL)
    } else {
        0.0
    }
}

fn normalize_lod_distance(v: f32) -> f32 {
    if v.is_finite() {
        v.max(0.0)
    } else {
        0.0
    }
}

/// Эффективный период Frame-графа на заданном расстоянии до камеры.
/// `lod_distance > 0` и `lod_interval > 0` включают дальний LOD; ручной
/// `tick_interval` остаётся нижней границей частоты в обоих режимах.
pub fn effective_tick_interval(
    tick_interval: f32,
    lod_distance: f32,
    lod_interval: f32,
    camera_distance: f32,
) -> f32 {
    let base = normalize_tick_interval(tick_interval);
    let far = normalize_tick_interval(lod_interval);
    if lod_distance.is_finite()
        && lod_distance > 0.0
        && far > 0.0
        && camera_distance.is_finite()
        && camera_distance > lod_distance
    {
        base.max(far)
    } else {
        base
    }
}

// ─── Типы и значения портов ──────────────────────────────────────────────

/// Тип значения на порту. Exec — линия потока исполнения, остальные —
/// типизированные данные. Строгая типизация (сплатов, как в шейдер-графах,
/// нет — у скриптов семантика другая).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BgType {
    Exec,
    F32,
    Bool,
    Vec3,
    Entity,
    Str,
}

impl fmt::Display for BgType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            BgType::Exec => "exec",
            BgType::F32 => "f32",
            BgType::Bool => "bool",
            BgType::Vec3 => "vec3",
            BgType::Entity => "entity",
            BgType::Str => "строка",
        })
    }
}

/// Значение data-порта (вход по умолчанию / переменная / вычисление).
/// Сериализация untagged — переменные графа пишут `value` голым числом
/// (f32), bool-литералом, тройкой или строкой. Для Entity в состоянии
/// выполнения нужен отдельный ключ, иначе YAML прочитает ID как F32.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BgValue {
    F32(f32),
    Bool(bool),
    Vec3([f32; 3]),
    Entity(#[serde(with = "entity_value")] u64),
    /// Строка (имя/тег/путь по ребру; владельческая — Copy у значения
    /// нет).
    Str(String),
}

mod entity_value {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Reference {
        entity: u64,
    }

    pub(super) fn serialize<S: Serializer>(value: &u64, serializer: S) -> Result<S::Ok, S::Error> {
        Reference { entity: *value }.serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
        Reference::deserialize(deserializer).map(|reference| reference.entity)
    }
}

impl Default for BgValue {
    fn default() -> Self {
        BgValue::F32(0.0)
    }
}

impl BgValue {
    /// Тип значения (для проверки рёбер и дефолтов).
    pub const fn ty(&self) -> BgType {
        match self {
            BgValue::F32(_) => BgType::F32,
            BgValue::Bool(_) => BgType::Bool,
            BgValue::Vec3(_) => BgType::Vec3,
            BgValue::Entity(_) => BgType::Entity,
            BgValue::Str(_) => BgType::Str,
        }
    }

    /// Нулевое значение типа (стартовое значение переменной сигнатуры,
    /// дефолт несоединённого выхода).
    pub fn default_of_ty(ty: BgType) -> Self {
        match ty {
            BgType::F32 => BgValue::F32(0.0),
            BgType::Bool => BgValue::Bool(false),
            BgType::Vec3 => BgValue::Vec3([0.0; 3]),
            BgType::Entity => BgValue::Entity(0),
            BgType::Str => BgValue::Str(String::new()),
            BgType::Exec => BgValue::F32(0.0),
        }
    }
}

/// Порт: имя (для редактора), тип и значение входа без подключения
/// (у exec-портов и выходов — None).
#[derive(Clone, Debug)]
pub struct BgPort {
    pub name: &'static str,
    pub ty: BgType,
    pub default: Option<BgValue>,
}

/// Порт exec-входа («пуск»).
pub const EXEC_IN: BgPort = BgPort {
    name: "пуск",
    ty: BgType::Exec,
    default: None,
};

/// Порт exec-выхода («далее»).
pub const EXEC_NEXT: BgPort = BgPort {
    name: "далее",
    ty: BgType::Exec,
    default: None,
};

/// Порт exec-входа/выхода со своим именем (много exec-портов у ноды).
pub const fn exec_port(name: &'static str) -> BgPort {
    BgPort {
        name,
        ty: BgType::Exec,
        default: None,
    }
}

/// data-вход с дефолтом.
pub const fn data_in(name: &'static str, default: BgValue) -> BgPort {
    BgPort {
        name,
        ty: default.ty(),
        default: Some(default),
    }
}

/// data-выход.
pub const fn data_out(name: &'static str, ty: BgType) -> BgPort {
    BgPort {
        name,
        ty,
        default: None,
    }
}

// ─── Общие таблицы портов дефов ──────────────────────────────────────────

/// exec-выход «далее» — единственный выход большинства действий.
pub const NEXT_OUT: &[BgPort] = &[EXEC_NEXT];

/// Единственный data-выход «значение» (read-ноды).
pub const F32_VAL: &[BgPort] = &[data_out("значение", BgType::F32)];
/// Единственный data-выход «значение» (read-ноды).
pub const BOOL_VAL: &[BgPort] = &[data_out("значение", BgType::Bool)];
/// Единственный data-выход «значение» (read-ноды).
pub const VEC3_VAL: &[BgPort] = &[data_out("значение", BgType::Vec3)];
/// Единственный data-выход «значение» (read-ноды).
pub const ENTITY_VAL: &[BgPort] = &[data_out("значение", BgType::Entity)];

// ─── Параметры узлов ─────────────────────────────────────────────────────

/// Тип параметра ноды (карта `params` в .geb; на портах этих типов нет —
/// порты	typизированы [`BgType`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BgParamType {
    F32,
    Int,
    Bool,
    Vec3,
    Str,
}

impl fmt::Display for BgParamType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            BgParamType::F32 => "f32",
            BgParamType::Int => "int",
            BgParamType::Bool => "bool",
            BgParamType::Vec3 => "vec3",
            BgParamType::Str => "строка",
        })
    }
}

/// Значение параметра ноды. Чтение untagged (порядок важен: целое число —
/// Int, с точкой — F32); тип сверяется со схемой при компиляции с мягким
/// приведением Int↔F32 ([`BgParamValue::coerce`]).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BgParamValue {
    Int(i64),
    F32(f32),
    Bool(bool),
    Vec3([f32; 3]),
    Str(String),
}

impl BgParamValue {
    /// Тип значения.
    pub const fn ty(&self) -> BgParamType {
        match self {
            BgParamValue::Int(_) => BgParamType::Int,
            BgParamValue::F32(_) => BgParamType::F32,
            BgParamValue::Bool(_) => BgParamType::Bool,
            BgParamValue::Vec3(_) => BgParamType::Vec3,
            BgParamValue::Str(_) => BgParamType::Str,
        }
    }

    /// Приведение к типу схемы: точное совпадение, Int→F32 всегда,
    /// F32→Int — целое неотрицательное. None — тип не подходит.
    pub fn coerce(self, want: BgParamType) -> Option<BgParamValue> {
        match (self, want) {
            (v, t) if v.ty() == t => Some(v),
            (BgParamValue::Int(i), BgParamType::F32) => Some(BgParamValue::F32(i as f32)),
            (BgParamValue::F32(f), BgParamType::Int)
                if f.is_finite() && f >= 0.0 && f.fract() == 0.0 =>
            {
                Some(BgParamValue::Int(f as i64))
            }
            _ => None,
        }
    }
}

/// Дефолт параметра в схеме вида: копируемая форма без владения —
/// статические таблицы спек дефов (порты.rs-стиль) не тянут String.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum BgParamDefault {
    F32(f32),
    Int(i64),
    Bool(bool),
    Vec3([f32; 3]),
    Str(&'static str),
}

impl BgParamDefault {
    /// Как значение параметра (Str — с владением).
    pub fn to_value(self) -> BgParamValue {
        match self {
            BgParamDefault::F32(v) => BgParamValue::F32(v),
            BgParamDefault::Int(v) => BgParamValue::Int(v),
            BgParamDefault::Bool(v) => BgParamValue::Bool(v),
            BgParamDefault::Vec3(v) => BgParamValue::Vec3(v),
            BgParamDefault::Str(v) => BgParamValue::Str(v.to_string()),
        }
    }
}

/// Источник вариантов строкового параметра (комбо в редакторе) и, для
/// переменных графа, — правило компиляции (имя обязано указывать на
/// объявленную переменную правильного типа).
#[derive(Clone, Copy, Debug)]
pub enum BgParamOptions {
    /// Фиксированный список допустимых строк (enum-параметры: операция
    /// сравнения, вид коллайдера…).
    Enum(&'static [&'static str]),
    /// Именованный источник списка строк для комбо редактора: панель
    /// резолвит имя в свой список («actions» — карта ввода, «tags» —
    /// словарь проекта, «mesh-path» — база ассетов…). Компиляция строку
    /// не проверяет — у источника всегда есть свободный ввод.
    Source(&'static str),
    /// Имя f32-переменной графа (компиляция проверяет объявление и тип).
    GraphVarF32,
    /// Имя Vec3-переменной графа.
    GraphVarVec3,
    /// Имя логической переменной графа.
    GraphVarBool,
    GraphVarEntity,
    GraphVarStr,
}

impl BgParamOptions {
    /// Variable-reference metadata shared by compilation, the node picker and rename.
    pub const fn graph_var_type(self) -> Option<BgType> {
        match self {
            Self::GraphVarF32 => Some(BgType::F32),
            Self::GraphVarBool => Some(BgType::Bool),
            Self::GraphVarVec3 => Some(BgType::Vec3),
            Self::GraphVarEntity => Some(BgType::Entity),
            Self::GraphVarStr => Some(BgType::Str),
            _ => None,
        }
    }

    /// Допустимые операции сравнения (serde-имена v1 CompareOp — паритет
    /// файлов: `op: Equal`).
    pub const ENUM_COMPARE: BgParamOptions = BgParamOptions::Enum(&["Less", "Greater", "Equal"]);

    /// Карта ввода: имена действий (.geim).
    pub const SRC_ACTIONS: BgParamOptions = BgParamOptions::Source("actions");
    /// Карта ввода: имена осей.
    pub const SRC_AXES: BgParamOptions = BgParamOptions::Source("axes");
    /// Словарь тегов проекта.
    pub const SRC_TAGS: BgParamOptions = BgParamOptions::Source("tags");
    /// Ключи аудио-библиотеки (буферы).
    pub const SRC_SOUND_BUFFER: BgParamOptions = BgParamOptions::Source("sound-buffer");
    /// Аудио-шины проекта (пусто — мастер).
    pub const SRC_AUDIO_BUS: BgParamOptions = BgParamOptions::Source("audio-bus");
    /// rel-пути .geb-графов.
    pub const SRC_GRAPH_PATH: BgParamOptions = BgParamOptions::Source("graph-path");
    /// rel-пути мешей (включая процедурные).
    pub const SRC_MESH_PATH: BgParamOptions = BgParamOptions::Source("mesh-path");
    /// rel-пути ассетов машин .geam.
    pub const SRC_MACHINE_PATH: BgParamOptions = BgParamOptions::Source("machine-path");
    /// rel-пути NLA-композиций .genla.
    pub const SRC_NLA_PATH: BgParamOptions = BgParamOptions::Source("nla-path");
}

/// Спека параметра вида узла: имя, тип, дефолт, источник вариантов,
/// подпись и виджетные подсказки редактора. Копируемая — таблицы спек
/// дефов статические ([`BgPort`]-стиль).
#[derive(Clone, Copy, Debug)]
pub struct BgParamSpec {
    pub name: &'static str,
    pub ty: BgParamType,
    /// Дефолт (в .geb пишется только отличие от него; None — параметр
    /// обязателен).
    pub default: Option<BgParamDefault>,
    /// Источник вариантов для комбо редактора / правило компиляции.
    pub options: Option<BgParamOptions>,
    /// Подпись в теле ноды (пусто — латинское имя).
    pub label: &'static str,
    /// Диапазон DragValue (None — свободный).
    pub range: Option<(f32, f32)>,
    /// Скорость DragValue (0 — по типу параметра).
    pub speed: f32,
    /// Подсказка-тултип / hint_text свободного ввода (пусто — нет).
    pub hint: &'static str,
}

impl BgParamSpec {
    /// Обязательный параметр (без дефолта).
    pub const fn required(name: &'static str, ty: BgParamType) -> Self {
        BgParamSpec {
            name,
            ty,
            default: None,
            options: None,
            label: "",
            range: None,
            speed: 0.0,
            hint: "",
        }
    }

    /// Обязательный параметр с источником вариантов (например, имя
    /// переменной графа: отсутствует — ошибка компиляции, а не пустое).
    pub const fn required_with_options(
        name: &'static str,
        ty: BgParamType,
        options: BgParamOptions,
    ) -> Self {
        BgParamSpec {
            name,
            ty,
            default: None,
            options: Some(options),
            label: "",
            range: None,
            speed: 0.0,
            hint: "",
        }
    }

    /// Параметр с дефолтом.
    pub const fn with_default(
        name: &'static str,
        ty: BgParamType,
        default: BgParamDefault,
    ) -> Self {
        BgParamSpec {
            name,
            ty,
            default: Some(default),
            options: None,
            label: "",
            range: None,
            speed: 0.0,
            hint: "",
        }
    }

    /// Параметр с дефолтом и источником вариантов.
    pub const fn with_options(
        name: &'static str,
        ty: BgParamType,
        default: BgParamDefault,
        options: BgParamOptions,
    ) -> Self {
        BgParamSpec {
            name,
            ty,
            default: Some(default),
            options: Some(options),
            label: "",
            range: None,
            speed: 0.0,
            hint: "",
        }
    }

    /// Подпись редактора (chained-билдеры — const, таблицы остаются
    /// статическими).
    pub const fn with_label(mut self, label: &'static str) -> Self {
        self.label = label;
        self
    }

    /// Диапазон DragValue.
    pub const fn with_range(mut self, min: f32, max: f32) -> Self {
        self.range = Some((min, max));
        self
    }

    /// Скорость DragValue.
    pub const fn with_speed(mut self, speed: f32) -> Self {
        self.speed = speed;
        self
    }

    /// Подсказка (тултип; для строк — hint_text свободного ввода).
    pub const fn with_hint(mut self, hint: &'static str) -> Self {
        self.hint = hint;
        self
    }
}

// ─── Модель узлов ────────────────────────────────────────────────────────

/// Узел графа: стабильный id (рёбра и undo), позиция для редактора,
/// идентификатор вида в реестре и карта параметров по схеме вида.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct BgNode {
    pub id: u64,
    /// Позиция на канвасе редактора (в единицах графа).
    pub pos: [f32; 2],
    /// Идентификатор вида (kebab-case, как serde-тег v1: `on-update`).
    pub kind: String,
    /// Параметры по схеме вида; отсутствующие — дефолт спеки (или ошибка
    /// компиляции для обязательных).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, BgParamValue>,
}

impl BgNode {
    /// Значение параметра по имени (None — нет в карте).
    pub fn param(&self, name: &str) -> Option<&BgParamValue> {
        self.params.get(name)
    }

    /// f32-параметр (Int приводится; нет/чужой тип — default).
    pub fn param_f32(&self, name: &str, default: f32) -> f32 {
        match self.params.get(name) {
            Some(BgParamValue::F32(v)) => *v,
            Some(BgParamValue::Int(i)) => *i as f32,
            _ => default,
        }
    }

    /// int-параметр (целое F32 приводится; нет/чужой тип — default).
    pub fn param_i64(&self, name: &str, default: i64) -> i64 {
        match self.params.get(name) {
            Some(BgParamValue::Int(i)) => *i,
            Some(BgParamValue::F32(f)) if f.is_finite() && f.fract() == 0.0 => *f as i64,
            _ => default,
        }
    }

    /// bool-параметр (нет/чужой тип — default).
    pub fn param_bool(&self, name: &str, default: bool) -> bool {
        match self.params.get(name) {
            Some(BgParamValue::Bool(v)) => *v,
            _ => default,
        }
    }

    /// vec3-параметр (нет/чужой тип — default).
    pub fn param_vec3(&self, name: &str, default: [f32; 3]) -> [f32; 3] {
        match self.params.get(name) {
            Some(BgParamValue::Vec3(v)) => *v,
            _ => default,
        }
    }

    /// Строковый параметр (нет — пустая строка).
    pub fn param_str(&self, name: &str) -> &str {
        match self.params.get(name) {
            Some(BgParamValue::Str(v)) => v,
            _ => "",
        }
    }

    /// Строковый параметр с явным дефолтом спеки: каноника v2 пишет только
    /// отличия от дефолта («var: hp» в файле отсутствует), и пустая строка
    /// `param_str` тут врёт.
    pub fn param_str_or<'a>(&'a self, name: &str, default: &'a str) -> &'a str {
        match self.params.get(name) {
            Some(BgParamValue::Str(v)) => v,
            _ => default,
        }
    }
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

/// Переменная графа: имя + стартовое значение (тип переменной — тип
/// стартового значения: F32/Bool/Vec3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BgVar {
    pub name: String,
    #[serde(default)]
    pub value: BgValue,
}

/// Explicit per-instance inspector declaration. Type and default live in the variable.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BgComponentField {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tooltip: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f32>,
    /// Former property keys in chronological order (old serialized overrides).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub formerly: Vec<String>,
}

/// Порт сигнатуры графа: вход/выход «вызова как функции». Имя порта —
/// имя переменной графа (интерфейс над переменными): вызывающий пишет
/// вход в переменную подграфа, выход читает из неё же.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BgSigPort {
    pub name: String,
    pub ty: BgType,
}

/// Сигнатура графа: упорядоченные входы/выходы (порядок = порядок портов
/// ноды «Вызвать граф»).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct GraphSignature {
    pub inputs: Vec<BgSigPort>,
    pub outputs: Vec<BgSigPort>,
}

impl GraphSignature {
    /// Есть хоть один порт?
    pub fn has_signature(&self) -> bool {
        !self.inputs.is_empty() || !self.outputs.is_empty()
    }
}

// ─── Граф ────────────────────────────────────────────────────────────────

/// Граф поведения как ассет `.geb`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct BehaviorGraph {
    pub version: u32,
    #[serde(default)]
    pub name: String,
    /// Период тика графа в секундах: 0 — каждый render frame (дефолт).
    /// Действует только на Frame-расписание; fixed-графы тикаются каждый
    /// fixed-шаг. Пропущенные кадры копят dt и события шины до тика.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub tick_interval: f32,
    /// Дистанция до активной камеры, после которой Frame-граф переходит на
    /// `lod_interval`. 0 — дистанционный LOD выключен (дефолт, в файл не пишется).
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub lod_distance: f32,
    /// Период тика за `lod_distance`, сек. 0 — дистанционный LOD выключен.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub lod_interval: f32,
    #[serde(default)]
    pub vars: Vec<BgVar>,
    /// Opt in by variable name. Absent for legacy graphs; locals stay private.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub component_fields: BTreeMap<String, BgComponentField>,
    /// Сигнатура: входы/выходы «вызова как функции» (имя = имя
    /// переменной). Пустая — граф не вызываемый по портам; старые файлы
    /// (без полей) читаются как пустая сигнатура, BG_VERSION не менялся.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<BgSigPort>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<BgSigPort>,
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
            tick_interval: 0.0,
            lod_distance: 0.0,
            lod_interval: 0.0,
            vars: Vec::new(),
            component_fields: BTreeMap::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            nodes: Vec::new(),
            edges: Vec::new(),
        }
    }

    pub fn validate_component_fields(&self) -> Result<(), String> {
        if self.component_fields.is_empty() {
            return Ok(());
        }
        let mut aliases = std::collections::BTreeSet::new();
        for (name, field) in &self.component_fields {
            let fail = |reason: &str| format!("поле компонента «{name}»: {reason}");
            if name.trim().is_empty() || name.trim() != name {
                return Err(fail("пустое имя или пробелы по краям"));
            }
            let mut vars = self.vars.iter().filter(|v| &v.name == name);
            let value = &vars.next().ok_or_else(|| fail("нет переменной"))?.value;
            if vars.next().is_some() {
                return Err(fail("несколько переменных с таким именем"));
            }
            match value {
                BgValue::F32(v) => {
                    if !v.is_finite()
                        || field.min.is_some_and(|min| !min.is_finite() || min > *v)
                        || field.max.is_some_and(|max| !max.is_finite() || max < *v)
                    {
                        return Err(fail("неверный диапазон или значение по умолчанию"));
                    }
                }
                _ if field.min.is_some() || field.max.is_some() => {
                    return Err(fail("диапазон доступен только числовым полям"));
                }
                BgValue::Vec3(v) if !v.iter().all(|x| x.is_finite()) => {
                    return Err(fail("вектор содержит нечисловое значение"));
                }
                _ => {}
            }
            for alias in &field.formerly {
                if alias.trim().is_empty()
                    || alias.trim() != alias
                    || self.vars.iter().any(|v| v.name == *alias)
                    || !aliases.insert(alias)
                {
                    return Err(fail("пустое или неоднозначное прежнее имя"));
                }
            }
        }
        Ok(())
    }

    /// Период тика с учётом дистанционного LOD.
    pub fn tick_interval_at(&self, camera_distance: f32) -> f32 {
        effective_tick_interval(
            self.tick_interval,
            self.lod_distance,
            self.lod_interval,
            camera_distance,
        )
    }

    /// Сигнатура графа (порядок портов — как в файле).
    pub fn signature(&self) -> GraphSignature {
        GraphSignature {
            inputs: self.inputs.clone(),
            outputs: self.outputs.clone(),
        }
    }

    /// Сигнатура объявлена (граф позовет по портам)?
    pub fn has_signature(&self) -> bool {
        !self.inputs.is_empty() || !self.outputs.is_empty()
    }

    /// Индекс слота переменной по имени: объявленные (`vars`), затем
    /// неявные слоты портов сигнатуры (порты с именем объявленной
    /// переменной — тот же слот). Порядок = [`Self::combined_var_defaults`].
    pub fn var_slot(&self, name: &str) -> Option<usize> {
        if let Some(i) = self.vars.iter().position(|v| v.name == name) {
            return Some(i);
        }
        let mut i = self.vars.len();
        for p in self.inputs.iter().chain(self.outputs.iter()) {
            if p.name == name {
                return Some(i);
            }
            if !self.vars.iter().any(|v| v.name == p.name) {
                i += 1;
            }
        }
        None
    }

    /// Стартовые значения всех слотов переменных: объявленные, затем
    /// нулевые значения неявных слотов сигнатуры.
    pub fn combined_var_defaults(&self) -> Vec<BgValue> {
        let mut vars: Vec<BgValue> = self.vars.iter().map(|v| v.value.clone()).collect();
        for p in self.inputs.iter().chain(self.outputs.iter()) {
            if !self.vars.iter().any(|v| v.name == p.name) {
                vars.push(BgValue::default_of_ty(p.ty));
            }
        }
        vars
    }

    /// Имена всех слотов переменных (тот же порядок, что у
    /// [`Self::combined_var_defaults`]): объявленные, затем неявные слоты
    /// сигнатуры. Watch-окно и снимки переменных используют этот порядок.
    pub fn combined_var_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.vars.iter().map(|v| v.name.clone()).collect();
        for p in self.inputs.iter().chain(self.outputs.iter()) {
            if !self.vars.iter().any(|v| v.name == p.name) {
                names.push(p.name.clone());
            }
        }
        names
    }

    /// Каноническая запись .geb (узлы по id, рёбра по назначению) —
    /// byte-stable диффы в git, как у .ges/.gsg.
    pub fn to_geb_string(&self) -> Result<String, serde_yaml_ng::Error> {
        self.validate_component_fields()
            .map_err(<serde_yaml_ng::Error as serde::ser::Error>::custom)?;
        let mut g = self.clone();
        g.canonicalize();
        serde_yaml_ng::to_string(&g)
    }

    /// Чтение v2. Старые файлы (version: 1) ядро не читает — конвертация
    /// на стороне graphon_app (serde-мост старого enum).
    pub fn from_geb_str(s: &str) -> Result<Self, String> {
        let mut g: BehaviorGraph =
            serde_yaml_ng::from_str(s).map_err(|e| format!("разбор .geb: {e}"))?;
        if g.version != BG_VERSION {
            return Err(format!(
                "формат .geb версии {}, жду {} (старые файлы конвертируются в graphon_app)",
                g.version, BG_VERSION
            ));
        }
        g.validate_component_fields()?;
        g.tick_interval = normalize_tick_interval(g.tick_interval);
        g.lod_distance = normalize_lod_distance(g.lod_distance);
        g.lod_interval = normalize_tick_interval(g.lod_interval);
        Ok(g)
    }

    /// Канонизация: узлы по возрастанию id, рёбра по (to_node, to_port).
    pub fn canonicalize(&mut self) {
        self.tick_interval = normalize_tick_interval(self.tick_interval);
        self.lod_distance = normalize_lod_distance(self.lod_distance);
        self.lod_interval = normalize_tick_interval(self.lod_interval);
        self.nodes.sort_by_key(|n| n.id);
        self.edges
            .sort_by_key(|e| (e.to_node, e.to_port, e.from_node, e.from_port));
    }

    /// Стабильный свободный id узла.
    pub fn free_node_id(&self) -> u64 {
        self.nodes.iter().map(|n| n.id).max().unwrap_or(0) + 1
    }

    /// Узел по id (линейный поиск; графы малы).
    pub fn node(&self, id: u64) -> Option<&BgNode> {
        self.nodes.iter().find(|n| n.id == id)
    }
}

#[cfg(test)]
mod component_field_tests {
    use super::*;

    fn sample() -> BehaviorGraph {
        let mut g = BehaviorGraph::new("probe");
        g.vars.push(BgVar {
            name: "speed".into(),
            value: BgValue::F32(4.0),
        });
        g
    }

    #[test]
    fn legacy_exports_nothing_and_explicit_declarations_roundtrip() {
        let mut g = sample();
        let old = g.to_geb_string().unwrap();
        assert!(!old.contains("component_fields:"));
        assert_eq!(BehaviorGraph::from_geb_str(&old).unwrap(), g);
        g.component_fields.insert(
            "speed".into(),
            BgComponentField {
                label: "Speed".into(),
                tooltip: "m/s".into(),
                min: Some(0.0),
                max: Some(20.0),
                formerly: vec!["velocity".into()],
            },
        );
        let saved = g.to_geb_string().unwrap();
        assert_eq!(BehaviorGraph::from_geb_str(&saved).unwrap(), g);
        assert!(saved.contains("component_fields:"));
    }

    #[test]
    fn reject_invalid_or_ambiguous_declarations_on_load_and_save() {
        let mut g = sample();
        let old = g.to_geb_string().unwrap();
        for invalid in [
            "other: {}",
            "speed: {min: 9}",
            "speed: {max: .nan}",
            "speed: {formerly: [speed]}",
            "speed: {formerly: [old, old]}",
        ] {
            let raw = format!("{old}component_fields:\n  {invalid}\n");
            assert!(BehaviorGraph::from_geb_str(&raw).is_err(), "{invalid}");
        }
        g.vars.push(BgVar {
            name: "mode".into(),
            value: BgValue::Bool(true),
        });
        for key in ["speed", "mode"] {
            g.component_fields.insert(
                key.into(),
                BgComponentField {
                    formerly: vec!["old".into()],
                    ..Default::default()
                },
            );
        }
        assert!(g.to_geb_string().is_err());
    }
}
