//! Частицы (этап 17): авторские данные эффектов, кривые MinMaxCurve,
//! CPU-симуляция и подготовка записей рендера.
//!
//! Модель — Shuriken-лайт по результатам сравнительного исследования
//! (2026-09-28): пул фиксированной ёмкости, частица хранит СТАРТОВЫЕ
//! величины, текущие цвет/размер каждый кадр пересчитываются кривыми;
//! у каждой частицы свой random r ∈ [0,1) — режимы «между двумя»
//! стабильны на всём времени жизни. MinMaxCurve — универсальный примитив
//! с 4 режимами (константа / между двумя / кривая / между двумя кривыми),
//! к которому сошлись Unity, CryEngine (Double Curve) и Stride.
//!
//! Задел под GPU (этап 17g, не реализован): записи рендера уже живут в
//! одном storage-буфере — GPU-путь позже заменит ПИСАТЕЛЯ буфера
//! (compute spawn/update с freelist, схема Wicked Engine), рендер-пасс
//! не меняется. Кривые запекаются в LUT той же формы, что будущая
//! GPU-текстура: [`MinMaxCurve::bake_lut`] — единая функция оценки для
//! CPU-панели и шейдера (урок «feature parity» PopcornFX).

use glam::{vec3, Vec3};
pub use graphon_render::snapshot::{
    ParticleDraw, ParticleFrame, ParticleMode, ParticleRecord, PARTICLE_RECORD_FLOATS,
};
use serde::{Deserialize, Serialize};

use crate::world::Rng;

// Записи рендера (ParticleRecord/ParticleDraw/ParticleFrame и число f32
// на частицу) живут в graphon_render::snapshot — контракт с GPU.
// Здесь — авторские данные, кривые и CPU-симулятор.

// ─── Кривые и градиенты ──────────────────────────────────────────────────

/// Ключ кривой: (t, значение), t — нормализованное время жизни 0..1.
/// Кортеж — компактный YAML: [[0, 1], [1, 0.2]].
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct CurveKey(#[serde(default)] pub f32, #[serde(default)] pub f32);

/// Число сэмплов LUT кривой (та же гранулярность у будущей GPU-текстуры).
pub const CURVE_LUT_SAMPLES: usize = 256;

/// Параметр частицы: 4 режима в духе Unity MinMaxCurve. Untagged-enum —
/// компактный YAML: `1.2` / `[0.8, 1.4]` / `{keys: [[0,1],[1,0.5]]}` /
/// `{a: [...], b: [...]}`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum MinMaxCurve {
    /// Константа (YAML: число).
    Constant(f32),
    /// Случайно между двумя константами (YAML: пара чисел).
    Between(f32, f32),
    /// Кривая по времени жизни (YAML: {keys: [[t, v], ...]}).
    Curve { keys: Vec<CurveKey> },
    /// Случайно между двумя кривыми — r выбирается при рождении частицы
    /// и не меняется всю жизнь (YAML: {a: [...], b: [...]}).
    BetweenCurves { a: Vec<CurveKey>, b: Vec<CurveKey> },
}

impl MinMaxCurve {
    pub const fn constant(value: f32) -> Self {
        Self::Constant(value)
    }

    pub const fn between(a: f32, b: f32) -> Self {
        Self::Between(a, b)
    }

    /// Значение в момент t (нормализованное время жизни 0..1); r —
    /// персональный random частицы (для режимов «между двумя»).
    pub fn eval(&self, t: f32, r: f32) -> f32 {
        match self {
            Self::Constant(v) => *v,
            Self::Between(a, b) => a + (b - a) * r,
            Self::Curve { keys } => eval_keys(keys, t),
            Self::BetweenCurves { a, b } => {
                let va = eval_keys(a, t);
                va + (eval_keys(b, t) - va) * r
            }
        }
    }

    /// LUT 256 сэмплов (панель рисует её же, GPU-путь зальёт её текстурой):
    /// случайность усреднена (r = 0.5) — форма, а не конкретная частица.
    pub fn bake_lut(&self) -> [f32; CURVE_LUT_SAMPLES] {
        let mut lut = [0.0; CURVE_LUT_SAMPLES];
        for (i, slot) in lut.iter_mut().enumerate() {
            let t = i as f32 / (CURVE_LUT_SAMPLES - 1) as f32;
            *slot = self.eval(t, 0.5);
        }
        lut
    }
}

impl Default for MinMaxCurve {
    fn default() -> Self {
        Self::Constant(1.0)
    }
}

/// Кусочно-линейная оценка кривой по ключам (t зажат в диапазон ключей;
/// меньше двух ключей — константа). Сортировка ДО clamp: clamp паникует
/// на min>max, а ключи из рук могут идти в любом порядке.
fn eval_keys(keys: &[CurveKey], t: f32) -> f32 {
    if keys
        .windows(2)
        .all(|w| w[0].0.total_cmp(&w[1].0) != std::cmp::Ordering::Greater)
    {
        return eval_sorted_keys(keys, t);
    }
    let mut sorted: Vec<CurveKey> = keys.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    eval_sorted_keys(&sorted, t)
}

/// Кусочно-линейная оценка по уже отсортированным ключам.
fn eval_sorted_keys(keys: &[CurveKey], t: f32) -> f32 {
    if keys.is_empty() {
        return 0.0;
    }
    if keys.len() == 1 {
        return keys[0].1;
    }
    let t = t.clamp(keys[0].0, keys[keys.len() - 1].0);
    for w in keys.windows(2) {
        let (k0, k1) = (w[0], w[1]);
        if t <= k1.0 {
            let span = (k1.0 - k0.0).max(1e-6);
            let f = ((t - k0.0) / span).clamp(0.0, 1.0);
            return k0.1 + (k1.1 - k0.1) * f;
        }
    }
    keys[keys.len() - 1].1
}

/// Ключ градиента цвета: t 0..1, rgba в линейном пространстве.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct GradientKey {
    #[serde(default)]
    pub t: f32,
    #[serde(default = "default_key_color")]
    pub color: [f32; 4],
}

fn default_key_color() -> [f32; 4] {
    [1.0; 4]
}

/// Цвет по времени жизни: ключи t → rgba, кусочно-линейная интерполяция
/// всех четырёх компонент (включая альфу — затухание дыма).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ColorGradient {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<GradientKey>,
}

impl ColorGradient {
    pub fn eval(&self, t: f32) -> [f32; 4] {
        eval_gradient_keys(&self.keys, t)
    }
}

fn eval_gradient_keys(keys: &[GradientKey], t: f32) -> [f32; 4] {
    if keys
        .windows(2)
        .all(|w| w[0].t.total_cmp(&w[1].t) != std::cmp::Ordering::Greater)
    {
        return eval_sorted_gradient_keys(keys, t);
    }
    let mut sorted = keys.to_vec();
    sorted.sort_by(|a, b| a.t.total_cmp(&b.t));
    eval_sorted_gradient_keys(&sorted, t)
}

fn eval_sorted_gradient_keys(keys: &[GradientKey], t: f32) -> [f32; 4] {
    match keys.len() {
        0 => [1.0; 4],
        1 => keys[0].color,
        _ => {
            let t = t.clamp(keys[0].t, keys[keys.len() - 1].t);
            for w in keys.windows(2) {
                let (k0, k1) = (w[0], w[1]);
                if t <= k1.t {
                    let span = (k1.t - k0.t).max(1e-6);
                    let f = ((t - k0.t) / span).clamp(0.0, 1.0);
                    let mut out = [0.0; 4];
                    for ((slot, start), end) in
                        out.iter_mut().zip(k0.color.iter()).zip(k1.color.iter())
                    {
                        *slot = start + (end - start) * f;
                    }
                    return out;
                }
            }
            keys[keys.len() - 1].color
        }
    }
}

impl Default for ColorGradient {
    fn default() -> Self {
        // Непрозрачный белый: градиент не трогает цвет, пока автор не попросил.
        Self {
            keys: vec![GradientKey {
                t: 0.0,
                color: [1.0; 4],
            }],
        }
    }
}

/// Стартовый цвет: константа или случайно между двумя (r частицы).
/// Умножается на градиент времени жизни — как startColor × Color over
/// Lifetime у Unity.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum MinMaxColor {
    Single([f32; 4]),
    Two([f32; 4], [f32; 4]),
}

impl MinMaxColor {
    pub fn eval(&self, r: f32) -> [f32; 4] {
        match self {
            Self::Single(c) => *c,
            Self::Two(a, b) => {
                let mut out = [0.0; 4];
                for c in 0..4 {
                    out[c] = a[c] + (b[c] - a[c]) * r;
                }
                out
            }
        }
    }
}

impl Default for MinMaxColor {
    fn default() -> Self {
        Self::Single([1.0; 4])
    }
}

// ─── Ссылки на ассеты .gecv (поля частиц) ────────────────────────────────

/// Скалярный параметр частицы (бывш. inline MinMaxCurve): константа и
/// min/max-пара остаются inline-числами, ключевые кривые — только ссылкой
/// на ассет .gecv (редактор ключей живёт в окне кривой). Untagged:
/// `1.2` / `[0.8, 1.4]` / `{asset: {uid, path}}`. Варианты `Curve`/
/// `BetweenCurves` — LEGACY-совместимость: старые сцены и .gesp-патчи с
/// `{keys:...}`/`{a,b}` парсятся ими, пост-пасс загрузки сцены
/// (`World::migrate_particle_curves`) конвертирует их в `Asset`, писав
/// .gecv-файлы; сериализации Legacy не эмитят никогда.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum ScalarParam {
    /// Константа (YAML: число).
    Const(f32),
    /// Случайно между двумя константами (YAML: пара чисел).
    Between(f32, f32),
    /// Кривая/две кривые из ассета .gecv (YAML: `{asset: {uid, path}}`).
    Asset { asset: crate::scene::GesRef },
    /// LEGACY: inline-ключи старой сцены (YAML: `{keys: [[t,v], ...]}`).
    Curve {
        #[serde(default)]
        keys: Vec<CurveKey>,
    },
    /// LEGACY: две inline-кривые (YAML: `{a: [...], b: [...]}`).
    BetweenCurves {
        #[serde(default)]
        a: Vec<CurveKey>,
        #[serde(default)]
        b: Vec<CurveKey>,
    },
}

impl ScalarParam {
    pub const fn constant(value: f32) -> Self {
        Self::Const(value)
    }

    pub const fn between(a: f32, b: f32) -> Self {
        Self::Between(a, b)
    }

    /// Значение в момент t (нормированное время жизни); r — персональный
    /// random частицы. Кривая резолвится из библиотеки мира по uid ссылки;
    /// ассет не загружен/битый — нейтральный 1.0 (все скалярные поля —
    /// множители/скорости, 1.0 безопасен). Пропуск ассета виден в UI
    /// пикера (бейдж «⚠ нет в библиотеке»).
    pub fn eval(
        &self,
        t: f32,
        r: f32,
        curves: &std::collections::HashMap<u64, crate::curve::CurveAsset>,
    ) -> f32 {
        match self {
            Self::Const(v) => *v,
            Self::Between(a, b) => a + (b - a) * r,
            Self::Asset { asset } => match curves.get(&asset.uid) {
                Some(crate::curve::CurveAsset::Curve { curve }) => curve.eval(t, r),
                _ => 1.0,
            },
            // LEGACY (парс без пост-пасса миграции) — оцениваем inline.
            Self::Curve { keys } => eval_keys(keys, t),
            Self::BetweenCurves { a, b } => {
                let va = eval_keys(a, t);
                va + (eval_keys(b, t) - va) * r
            }
        }
    }

    /// Требует ли миграции в .gecv (inline-ключи старого формата).
    pub fn is_legacy(&self) -> bool {
        matches!(self, Self::Curve { .. } | Self::BetweenCurves { .. })
    }
}

impl Default for ScalarParam {
    fn default() -> Self {
        Self::Const(1.0)
    }
}

/// Градиент по времени жизни: ссылка на .gecv-ассет или LEGACY-inline-ключи
/// (старое поле `ColorGradient` сериализовалось `{keys: [{t, color}]}`).
/// None у поля частицы — «не трогает цвет» (белый).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum GradientParam {
    /// Ссылка на градиент-ассет (YAML: `{asset: {uid, path}}`).
    Asset { asset: crate::scene::GesRef },
    /// LEGACY: inline-ключи старой сцены.
    Legacy {
        #[serde(default)]
        keys: Vec<GradientKey>,
    },
}

impl GradientParam {
    pub fn eval(
        &self,
        t: f32,
        curves: &std::collections::HashMap<u64, crate::curve::CurveAsset>,
    ) -> [f32; 4] {
        match self {
            Self::Asset { asset } => match curves.get(&asset.uid) {
                Some(crate::curve::CurveAsset::Gradient { gradient }) => gradient.eval(t),
                _ => [1.0; 4],
            },
            Self::Legacy { keys } => eval_gradient_keys(keys, t),
        }
    }

    pub fn is_legacy(&self) -> bool {
        matches!(self, Self::Legacy { .. })
    }
}

// ─── Формы эмиттера и режимы ─────────────────────────────────────────────

/// Форма эмиссии: точка/сфера/бокс/конус. Направление у всех — +Y эмиттера
/// (огонь/фонтан) с разбросом `spread` (0..1 × 90°); конус — позиция на
/// диске основания + направление внутри угла.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum EmitterShape {
    Point,
    Sphere {
        #[serde(default = "default_radius")]
        radius: f32,
    },
    Box {
        #[serde(default = "default_extents")]
        extents: [f32; 3],
    },
    Cone {
        #[serde(default = "default_radius")]
        radius: f32,
        /// Полный угол конуса в градусах (разлёт направления).
        #[serde(default = "default_angle")]
        angle: f32,
    },
}

fn default_radius() -> f32 {
    0.15
}

fn default_extents() -> [f32; 3] {
    [0.25; 3]
}

fn default_angle() -> f32 {
    12.0
}

impl Default for EmitterShape {
    fn default() -> Self {
        Self::Cone {
            radius: default_radius(),
            angle: default_angle(),
        }
    }
}

/// Пространство симуляции: world — частицы живут в мире (след за движущимся
/// эмиттером), local — привязаны к эмиттеру (пламя факела едет с ним).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum SimSpace {
    #[default]
    World,
    Local,
}

/// Режим вывода: additive (искры/огонь), классический alpha (дым) или
/// экранное искажение (горячий воздух; отдельный pass после тумана).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ParticleBlend {
    #[default]
    Additive,
    Alpha,
    Distortion,
}

// ─── Параметры эффекта (авторские данные ноды) ───────────────────────────

/// Поведение партикл-системы. Всё сериализуемо (нода .ges), дефолты —
/// «умный костёр»: живой эффект сразу после спавна.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ParticleParams {
    /// Ёмкость пула (максимум живых частиц; полный пул останавливает спавн).
    #[serde(default = "default_capacity")]
    pub capacity: u32,
    /// Длительность цикла эмиссии, с (looping — цикл повторяется).
    #[serde(default = "default_duration")]
    pub duration: f32,
    #[serde(default = "default_looping")]
    pub looping: bool,
    #[serde(default)]
    pub space: SimSpace,
    /// Частиц в секунду.
    #[serde(default = "default_rate")]
    pub spawn_rate: f32,
    /// Разовый выброс на старте каждого цикла (взрыв).
    #[serde(default)]
    pub burst: u32,
    #[serde(default)]
    pub shape: EmitterShape,
    /// Начальная скорость вдоль направления формы.
    #[serde(default = "default_speed")]
    pub speed: ScalarParam,
    /// Разброс направления 0..1 (× 90° от +Y).
    #[serde(default = "default_spread")]
    pub spread: f32,
    #[serde(default = "default_lifetime")]
    pub lifetime: ScalarParam,
    /// Стартовый размер (квад размера size мировых единиц).
    #[serde(default = "default_size")]
    pub size: ScalarParam,
    /// Множитель размера по времени жизни (1 = не меняется). Ключевые
    /// кривые — ссылка на .gecv; константа 1.0 — inline.
    #[serde(default)]
    pub size_over_lifetime: ScalarParam,
    /// Стартовый угол (радианы).
    #[serde(default = "default_rotation")]
    pub rotation: ScalarParam,
    /// Скорость вращения (радианы/с).
    #[serde(default)]
    pub angular_velocity: ScalarParam,
    /// Стартовый цвет (× градиент времени жизни).
    #[serde(default = "default_start_color")]
    pub start_color: MinMaxColor,
    /// Цвет/альфа по времени жизни: ссылка на .gecv-градиент; None —
    /// не трогает цвет (белый).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_over_lifetime: Option<GradientParam>,
    /// Гравитация (у огня — отрицательная, «всплывает»).
    #[serde(default = "default_gravity")]
    pub gravity: [f32; 3],
    /// Линейное демпфирование скорости (0 — нет).
    #[serde(default = "default_drag")]
    pub drag: f32,
    /// Растяжка по скорости (0 = круглый билборд; 1 = длина = скорость).
    #[serde(default)]
    pub stretch: f32,
    #[serde(default)]
    pub blend: ParticleBlend,
    /// Число колонок/строк flipbook-атласа. Кадр выбирается по времени жизни.
    #[serde(
        default = "default_flipbook_tiles",
        skip_serializing_if = "is_default_flipbook_tiles"
    )]
    pub flipbook_tiles: [u32; 2],
    /// Сила normal-карты дыма (0 — плоский билборд).
    #[serde(
        default = "default_normal_strength",
        skip_serializing_if = "is_default_normal_strength"
    )]
    pub normal_strength: f32,
    /// Сила UV-advection по flow map за время жизни (0 — выкл).
    #[serde(
        default = "default_flow_strength",
        skip_serializing_if = "is_default_flow_strength"
    )]
    pub flow_strength: f32,
    /// Сила экранного смещения Distortion в долях высоты кадра.
    #[serde(
        default = "default_distortion_strength",
        skip_serializing_if = "is_default_distortion_strength"
    )]
    pub distortion_strength: f32,
    /// Мягкие частицы: глубина fade у пересечения с геометрией (0 — выкл).
    #[serde(default = "default_soft")]
    pub soft: f32,
    /// Cutout-запись глубины для Alpha/Additive. Старые сцены остаются
    /// read-only, поэтому флаг по умолчанию выключен и не сериализуется.
    #[serde(default, skip_serializing_if = "is_false")]
    pub depth_write: bool,
    /// Hashed alpha для Alpha-частиц: бинарное стохастическое покрытие,
    /// автоматически включает depth write и motion vectors.
    #[serde(default, skip_serializing_if = "is_false")]
    pub alpha_hashed: bool,
    /// Отбрасывать cutout-тени в CSM и point-shadow атласы.
    #[serde(default, skip_serializing_if = "is_false")]
    pub cast_shadows: bool,
    /// Писать движение билборда в velocity для TAA.
    #[serde(default, skip_serializing_if = "is_false")]
    pub motion_vectors: bool,
    /// Порог alpha для depth/shadow variants; цветовой blend его не использует.
    #[serde(
        default = "default_alpha_cutoff",
        skip_serializing_if = "is_default_alpha_cutoff"
    )]
    pub alpha_cutoff: f32,
    /// Ключ текстуры в библиотеке (None — белый слой 0). В файл не
    /// сериализуется: .ges хранит uid-ссылку рядом (GesParticles.texture,
    /// flatten не должен видеть это поле дважды).
    #[serde(skip)]
    pub texture: Option<String>,
    /// Normal-карта в линейной data-библиотеке (дым или hot-air).
    #[serde(skip)]
    pub normal_texture: Option<String>,
    /// RG flow map в линейной data-библиотеке (0.5, 0.5 — покой).
    #[serde(skip)]
    pub flow_texture: Option<String>,
    /// Скалярная маска Distortion в линейной data-библиотеке.
    #[serde(skip)]
    pub distortion_texture: Option<String>,
    /// Particle-материал (.gmat → .gsg kind=particle). None — встроенный путь.
    /// В .ges хранится uid-ссылка рядом (GesParticles.material).
    #[serde(skip)]
    pub material: Option<String>,
}

fn default_capacity() -> u32 {
    512
}

fn default_duration() -> f32 {
    5.0
}

fn default_looping() -> bool {
    true
}

fn default_rate() -> f32 {
    40.0
}

fn default_speed() -> ScalarParam {
    ScalarParam::between(1.2, 2.2)
}

fn default_spread() -> f32 {
    0.25
}

fn default_lifetime() -> ScalarParam {
    ScalarParam::between(0.7, 1.3)
}

fn default_size() -> ScalarParam {
    ScalarParam::between(0.25, 0.4)
}

fn default_rotation() -> ScalarParam {
    ScalarParam::between(-std::f32::consts::PI, std::f32::consts::PI)
}

fn default_gravity() -> [f32; 3] {
    [0.0, 1.2, 0.0]
}

fn default_drag() -> f32 {
    0.4
}

fn default_soft() -> f32 {
    0.08
}

fn default_alpha_cutoff() -> f32 {
    0.5
}

fn is_default_alpha_cutoff(v: &f32) -> bool {
    *v == default_alpha_cutoff()
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn default_flipbook_tiles() -> [u32; 2] {
    [1, 1]
}

fn default_normal_strength() -> f32 {
    1.0
}

fn default_distortion_strength() -> f32 {
    0.03
}

fn default_flow_strength() -> f32 {
    0.0
}

fn is_default_flipbook_tiles(v: &[u32; 2]) -> bool {
    *v == default_flipbook_tiles()
}

fn is_default_normal_strength(v: &f32) -> bool {
    *v == default_normal_strength()
}

fn is_default_distortion_strength(v: &f32) -> bool {
    *v == default_distortion_strength()
}

fn is_default_flow_strength(v: &f32) -> bool {
    *v == default_flow_strength()
}

fn default_start_color() -> MinMaxColor {
    // Пламя: жёлто-оранжевый разброс.
    MinMaxColor::Two([1.0, 0.62, 0.18, 1.0], [1.0, 0.35, 0.06, 1.0])
}

impl Default for ParticleParams {
    fn default() -> Self {
        Self {
            capacity: default_capacity(),
            duration: default_duration(),
            looping: default_looping(),
            space: SimSpace::World,
            spawn_rate: default_rate(),
            burst: 0,
            shape: EmitterShape::default(),
            speed: default_speed(),
            spread: default_spread(),
            lifetime: default_lifetime(),
            size: default_size(),
            size_over_lifetime: ScalarParam::default(),
            rotation: default_rotation(),
            angular_velocity: ScalarParam::default(),
            start_color: default_start_color(),
            color_over_lifetime: None,
            gravity: default_gravity(),
            drag: default_drag(),
            stretch: 0.0,
            blend: ParticleBlend::Additive,
            flipbook_tiles: default_flipbook_tiles(),
            normal_strength: default_normal_strength(),
            flow_strength: default_flow_strength(),
            distortion_strength: default_distortion_strength(),
            soft: default_soft(),
            depth_write: false,
            alpha_hashed: false,
            cast_shadows: false,
            motion_vectors: false,
            alpha_cutoff: default_alpha_cutoff(),
            texture: None,
            normal_texture: None,
            flow_texture: None,
            distortion_texture: None,
            material: None,
        }
    }
}

impl ParticleParams {
    /// Капы параметров (валидация сцены и кламп панели): ёмкость 1..8192,
    /// неотрицательные скорости, положительная длительность.
    pub fn clamp(&mut self) {
        self.capacity = self.capacity.clamp(1, MAX_PARTICLES_PER_SYSTEM);
        self.duration = self.duration.max(0.05);
        self.spawn_rate = self.spawn_rate.max(0.0);
        self.burst = self.burst.min(MAX_PARTICLES_PER_SYSTEM);
        self.drag = self.drag.max(0.0);
        self.stretch = self.stretch.clamp(0.0, 4.0);
        self.spread = self.spread.clamp(0.0, 1.0);
        self.flipbook_tiles[0] = self.flipbook_tiles[0].clamp(1, 64);
        self.flipbook_tiles[1] = self.flipbook_tiles[1].clamp(1, 64);
        self.normal_strength = self.normal_strength.clamp(0.0, 4.0);
        self.flow_strength = self.flow_strength.clamp(0.0, 1.0);
        self.distortion_strength = self.distortion_strength.clamp(0.0, 1.0);
        self.soft = self.soft.max(0.0);
        self.alpha_cutoff = self.alpha_cutoff.clamp(0.0, 1.0);
    }

    /// Есть ли inline-ключи старого формата (требуют миграции в .gecv).
    pub fn has_legacy_curves(&self) -> bool {
        self.speed.is_legacy()
            || self.lifetime.is_legacy()
            || self.size.is_legacy()
            || self.size_over_lifetime.is_legacy()
            || self.rotation.is_legacy()
            || self.angular_velocity.is_legacy()
            || self
                .color_over_lifetime
                .as_ref()
                .is_some_and(GradientParam::is_legacy)
    }

    /// Собрать legacy-поля как содержимое будущих .gecv (без мутации).
    /// Тривиальный градиент (пусто/один белый ключ) в список не попадает —
    /// применение снесёт его в None.
    pub fn collect_legacy_curves(&self, out: &mut Vec<(&'static str, crate::curve::CurveAsset)>) {
        macro_rules! scalar {
            ($slot:expr, $name:literal) => {
                match &$slot {
                    ScalarParam::Curve { keys } => out.push((
                        $name,
                        crate::curve::CurveAsset::Curve {
                            curve: MinMaxCurve::Curve { keys: keys.clone() },
                        },
                    )),
                    ScalarParam::BetweenCurves { a, b } => out.push((
                        $name,
                        crate::curve::CurveAsset::Curve {
                            curve: MinMaxCurve::BetweenCurves {
                                a: a.clone(),
                                b: b.clone(),
                            },
                        },
                    )),
                    _ => {}
                }
            };
        }
        scalar!(self.speed, "speed");
        scalar!(self.lifetime, "lifetime");
        scalar!(self.size, "size");
        scalar!(self.size_over_lifetime, "size_over_lifetime");
        scalar!(self.rotation, "rotation");
        scalar!(self.angular_velocity, "angular_velocity");
        if let Some(GradientParam::Legacy { keys }) = &self.color_over_lifetime {
            let trivial = keys.is_empty() || (keys.len() == 1 && keys[0].color == [1.0; 4]);
            if !trivial {
                out.push((
                    "color_over_lifetime",
                    crate::curve::CurveAsset::Gradient {
                        gradient: ColorGradient { keys: keys.clone() },
                    },
                ));
            }
        }
    }

    /// Заменить legacy-поля ссылками на ассеты (по имени поля из collect).
    /// Поля, чьи ассеты не аллоцировались (ошибка диска), остаются legacy —
    /// они всё ещё оцениваются inline.
    pub fn apply_curve_refs(&mut self, refs: Vec<(&'static str, crate::scene::GesRef)>) {
        for (name, gref) in refs {
            match name {
                "speed" => self.speed = ScalarParam::Asset { asset: gref },
                "lifetime" => self.lifetime = ScalarParam::Asset { asset: gref },
                "size" => self.size = ScalarParam::Asset { asset: gref },
                "size_over_lifetime" => {
                    self.size_over_lifetime = ScalarParam::Asset { asset: gref };
                }
                "rotation" => self.rotation = ScalarParam::Asset { asset: gref },
                "angular_velocity" => {
                    self.angular_velocity = ScalarParam::Asset { asset: gref };
                }
                "color_over_lifetime" => {
                    self.color_over_lifetime = Some(GradientParam::Asset { asset: gref });
                }
                _ => {}
            }
        }
        // Градиент оставшийся legacy (тривиальный или без аллоцированного
        // ассета) сносится в None — белый, «не трогает цвет».
        if self
            .color_over_lifetime
            .as_ref()
            .is_some_and(GradientParam::is_legacy)
        {
            self.color_over_lifetime = None;
        }
    }

    /// Обход всех .gecv-ссылок: общий список для предзагрузки мира и
    /// инспектора, чтобы новое поле не резолвилось только после выбора ноды.
    pub(crate) fn for_each_curve_asset<'a>(
        &'a self,
        mut f: impl FnMut(&'static str, &'a crate::scene::GesRef),
    ) {
        macro_rules! scalar {
            ($field:literal, $slot:expr) => {
                if let ScalarParam::Asset { asset } = &$slot {
                    f($field, asset);
                }
            };
        }
        scalar!("speed", self.speed);
        scalar!("lifetime", self.lifetime);
        scalar!("size", self.size);
        scalar!("size_over_lifetime", self.size_over_lifetime);
        scalar!("rotation", self.rotation);
        scalar!("angular_velocity", self.angular_velocity);
        if let Some(GradientParam::Asset { asset }) = &self.color_over_lifetime {
            f("color_over_lifetime", asset);
        }
    }

    /// Пути .gecv-ссылок полей (сбор ссылок сцены: «Используется в»,
    /// замыкание билда Б2). Дубликаты не гасит — этим занимаются коллекторы.
    pub fn curve_asset_paths<'a>(&'a self, out: &mut Vec<&'a str>) {
        self.for_each_curve_asset(|_, asset| out.push(asset.path.as_str()));
    }

    /// Подставить загруженный uid в ссылку поля (ленивый резолв пикера:
    /// выбранный/брошенный ассет получает uid после load_curve_asset).
    /// true — поле обновлено.
    pub fn set_curve_uid(&mut self, field: &str, uid: u64) -> bool {
        macro_rules! scalar {
            ($slot:expr) => {
                if let ScalarParam::Asset { asset } = &mut $slot {
                    asset.uid = uid;
                    return true;
                }
            };
        }
        match field {
            "speed" => scalar!(self.speed),
            "lifetime" => scalar!(self.lifetime),
            "size" => scalar!(self.size),
            "size_over_lifetime" => scalar!(self.size_over_lifetime),
            "rotation" => scalar!(self.rotation),
            "angular_velocity" => scalar!(self.angular_velocity),
            "color_over_lifetime" => {
                if let Some(GradientParam::Asset { asset }) = &mut self.color_over_lifetime {
                    asset.uid = uid;
                    return true;
                }
            }
            _ => {}
        }
        false
    }
}

/// Кап частиц одной системы (пул — фиксированный, как у Shuriken).
pub const MAX_PARTICLES_PER_SYSTEM: u32 = 8192;

// ─── CPU-симулятор ───────────────────────────────────────────────────────

/// Частица в пуле: стартовые величины (модель Shuriken) + персональный
/// random для кривых. alive=false — свободный слот.
#[derive(Clone, Copy, Debug)]
struct Particle {
    pos: Vec3,
    vel: Vec3,
    /// Состояние до последнего шага симуляции для motion vectors.
    prev_pos: Vec3,
    prev_vel: Vec3,
    prev_rot: f32,
    /// Уже вычисленный size_over_lifetime предыдущего кадра.
    prev_size: f32,
    /// false только в шаге спавна; отдельный флаг нужен для dt=0.
    has_history: bool,
    age: f32,
    lifetime: f32,
    size: f32,
    rot: f32,
    rot_speed: f32,
    color: [f32; 4],
    /// Персональный random 0..1 (режимы «между двумя» стабильны всю жизнь).
    r: f32,
    alive: bool,
}

impl Particle {
    const DEAD: Self = Self {
        pos: Vec3::ZERO,
        vel: Vec3::ZERO,
        prev_pos: Vec3::ZERO,
        prev_vel: Vec3::ZERO,
        prev_rot: 0.0,
        prev_size: 0.0,
        has_history: false,
        age: 0.0,
        lifetime: 0.0,
        size: 0.0,
        rot: 0.0,
        rot_speed: 0.0,
        color: [0.0; 4],
        r: 0.0,
        alive: false,
    };
}

/// Runtime-состояние одной системы (не сериализуется; ключ — id ноды).
struct SystemState {
    pool: Vec<Particle>,
    /// Время цикла эмиссии (0..duration).
    time: f32,
    /// Аккумулятор спавна (дробные частицы переходят в следующий кадр).
    spawn_acc: f32,
    /// Буст цикла ещё не выпущен (взрыв на старте).
    burst_pending: bool,
    /// Число свободных слотов (полный пул останавливает спавн).
    free: u32,
    rng: Rng,
    /// Параметры, с которыми создан пул (смена capacity — пересоздание).
    capacity: u32,
    /// Камера и матрица эмиттера прошлого шага. Хранятся на систему: новая
    /// система не должна использовать предыдущий кадр другой камеры/сцены.
    prev_view: Option<ViewBasis>,
    prev_matrix: Option<glam::Mat4>,
}

impl SystemState {
    fn new(seed: u64, capacity: u32) -> Self {
        Self {
            pool: vec![Particle::DEAD; capacity as usize],
            time: 0.0,
            spawn_acc: 0.0,
            burst_pending: true,
            free: capacity,
            rng: Rng::new(seed),
            capacity,
            prev_view: None,
            prev_matrix: None,
        }
    }
}

/// Сохраняемое состояние эмиссии системы (Э3 сейвов рантайма). Живые
/// частицы не входят (пул продолжит с time=X — визуальный скачок 1–2 с);
/// `free` восстанавливается полной ёмкостью (пул пуст).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct ParticleSystemSave {
    /// id авторской ноды (ключ состояний симулятора).
    pub node: u64,
    /// Время цикла эмиссии (0..duration).
    pub time: f32,
    /// Аккумулятор спавна.
    pub spawn_acc: f32,
    /// Буст цикла (взрыв) — не выпущен.
    pub burst_pending: bool,
    /// Внутреннее состояние детерминированного LCG (продолжение потока).
    pub rng: u64,
}

/// Compact regional snapshot. Slot order matters for deterministic spawning.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ParticlePoolSave {
    pub node: u64,
    capacity: u32,
    live: Vec<LiveParticleSave>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct LiveParticleSave {
    slot: u32,
    pos: [f32; 3],
    vel: [f32; 3],
    age: f32,
    lifetime: f32,
    size: f32,
    rot: f32,
    rot_speed: f32,
    color: [f32; 4],
    r: f32,
}
impl ParticlePoolSave {
    pub(crate) fn valid(&self) -> bool {
        let mut slots = std::collections::BTreeSet::new();
        self.node != 0
            && self.capacity > 0
            && self.capacity <= MAX_PARTICLES_PER_SYSTEM
            && self.live.len() <= self.capacity as usize
            && self.live.iter().all(|p| {
                p.slot < self.capacity
                    && slots.insert(p.slot)
                    && p.pos
                        .iter()
                        .chain(&p.vel)
                        .chain(&p.color)
                        .chain([&p.age, &p.lifetime, &p.size, &p.rot, &p.rot_speed, &p.r])
                        .all(|x| x.is_finite())
                    && p.age >= 0.
                    && p.lifetime > 0.
                    && p.age <= p.lifetime
                    && p.size >= 0.
                    && (0. ..=1.).contains(&p.r)
            })
    }
    pub(crate) fn matches(&self, nodes: &[crate::world::ParticlesNode]) -> bool {
        self.valid()
            && nodes
                .iter()
                .any(|n| n.id == self.node && n.params.capacity == self.capacity)
    }
}

/// Симулятор всех партикл-систем мира. Живёт в `World`, не сериализуется;
/// пересоздаётся при загрузке сцены (как undo-история).
#[derive(Default)]
pub struct ParticleSimulator {
    states: std::collections::HashMap<u64, SystemState>,
    /// Scratch глобальной back-to-front сортировки; ёмкость сохраняется.
    sort_order: Vec<usize>,
    sort_depth: Vec<f32>,
    sort_records: Vec<f32>,
}

impl ParticleSimulator {
    /// Release the entire CPU particle pool immediately on runtime unload.
    pub(crate) fn forget_system(&mut self, id: u64) {
        self.states.remove(&id);
    }
    /// Persist only live slots; dormant systems do not consume simulation time.
    pub(crate) fn capture_pools(
        &self,
        ids: &std::collections::BTreeSet<u64>,
    ) -> Vec<ParticlePoolSave> {
        ids.iter()
            .filter_map(|id| {
                let s = self.states.get(id)?;
                Some(ParticlePoolSave {
                    node: *id,
                    capacity: s.capacity,
                    live: s
                        .pool
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| p.alive)
                        .map(|(slot, p)| LiveParticleSave {
                            slot: slot as u32,
                            pos: p.pos.to_array(),
                            vel: p.vel.to_array(),
                            age: p.age,
                            lifetime: p.lifetime,
                            size: p.size,
                            rot: p.rot,
                            rot_speed: p.rot_speed,
                            color: p.color,
                            r: p.r,
                        })
                        .collect(),
                })
            })
            .collect()
    }
    /// Validate every pool before mutation. Keep the saved RNG and emission
    /// clocks already restored by apply_states. Reset only render history
    /// to avoid bogus motion vectors across an unload/reload discontinuity.
    pub(crate) fn restore_pools(
        &mut self,
        nodes: &[crate::world::ParticlesNode],
        pools: &[ParticlePoolSave],
    ) -> bool {
        let mut seen = std::collections::BTreeSet::new();
        if pools
            .iter()
            .any(|p| !p.matches(nodes) || !seen.insert(p.node))
        {
            return false;
        }
        for p in pools {
            let s = self
                .states
                .entry(p.node)
                .or_insert_with(|| SystemState::new(p.node, p.capacity));
            if s.capacity != p.capacity {
                *s = SystemState::new(p.node, p.capacity);
            }
            s.pool.fill(Particle::DEAD);
            for item in &p.live {
                let pos = Vec3::from_array(item.pos);
                let vel = Vec3::from_array(item.vel);
                s.pool[item.slot as usize] = Particle {
                    pos,
                    vel,
                    prev_pos: pos,
                    prev_vel: vel,
                    prev_rot: item.rot,
                    prev_size: item.size,
                    has_history: false,
                    age: item.age,
                    lifetime: item.lifetime,
                    size: item.size,
                    rot: item.rot,
                    rot_speed: item.rot_speed,
                    color: item.color,
                    r: item.r,
                    alive: true,
                };
            }
            s.free = p.capacity - p.live.len() as u32;
            s.prev_view = None;
            s.prev_matrix = None;
        }
        true
    }
    /// Состояния эмиссии для сейва рантайма (Э3): часы/аккумуляторы/rng
    /// каждой заведённой системы.
    pub fn save_states(&self) -> Vec<ParticleSystemSave> {
        self.states
            .iter()
            .map(|(id, s)| ParticleSystemSave {
                node: *id,
                time: s.time,
                spawn_acc: s.spawn_acc,
                burst_pending: s.burst_pending,
                rng: s.rng.state(),
            })
            .collect()
    }

    /// Наложение сейва рантайма (Э3): состояние каждой сохранённой системы
    /// создаётся с ёмкостью авторской ноды (иначе update при несовпадении
    /// пересоздал бы пул) и продолжается с сохранённых величин.
    pub fn apply_states(
        &mut self,
        nodes: &[crate::world::ParticlesNode],
        saves: &[ParticleSystemSave],
    ) {
        for sv in saves {
            let Some(node) = nodes.iter().find(|n| n.id == sv.node) else {
                continue; // система удалена между сейвом и загрузкой
            };
            let mut st = SystemState::new(node.id, node.params.capacity);
            st.time = sv.time;
            st.spawn_acc = sv.spawn_acc;
            st.burst_pending = sv.burst_pending;
            st.rng = Rng::from_state(sv.rng);
            st.free = node.params.capacity;
            self.states.insert(node.id, st);
        }
    }

    /// Шаг симуляции: `nodes` — авторские ноды, `emitter_world` — мировая
    /// матрица каждой ноды (attach-хозяин или собственная позиция),
    /// `view` — базис камеры для глобальной сортировки и растяжки,
    /// `textures_data` — линейная библиотека normal/distortion-карт,
    /// `curves` — библиотека .gecv мира (резолв ссылок ScalarParam).
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        nodes: &[crate::world::ParticlesNode],
        matrices: &[glam::Mat4],
        view: ViewBasis,
        textures: &graphon_render::textures::TextureLibrary,
        textures_data: &graphon_render::textures::TextureLibrary,
        curves: &std::collections::HashMap<u64, crate::curve::CurveAsset>,
        dt: f32,
    ) -> ParticleFrame {
        let mut frame = ParticleFrame::default();
        self.update_into(
            nodes,
            matrices,
            view,
            textures,
            textures_data,
            curves,
            dt,
            &mut frame,
        );
        frame
    }

    /// Шаг в уже существующий кадр: буферы записей сохраняют ёмкость.
    #[allow(clippy::too_many_arguments)]
    pub fn update_into(
        &mut self,
        nodes: &[crate::world::ParticlesNode],
        matrices: &[glam::Mat4],
        view: ViewBasis,
        textures: &graphon_render::textures::TextureLibrary,
        textures_data: &graphon_render::textures::TextureLibrary,
        curves: &std::collections::HashMap<u64, crate::curve::CurveAsset>,
        dt: f32,
        frame: &mut ParticleFrame,
    ) {
        frame.records.clear();
        frame.draws.clear();
        for (i, node) in nodes.iter().enumerate() {
            // Таблица GPU-параметров ограничена: лишние системы не должны
            // читать чужой слот или выходить за пределы storage-буфера.
            if i >= graphon_render::snapshot::MAX_PARTICLE_SYSTEMS {
                continue;
            }
            let state = self
                .states
                .entry(node.id)
                .or_insert_with(|| SystemState::new(node.id, node.params.capacity));
            if state.capacity != node.params.capacity {
                // Ёмкость сменили в редакторе: пул пересоздаётся (частицы
                // сбрасываются — редкая правка, честнее клампа).
                *state = SystemState::new(node.id, node.params.capacity);
            }
            let mut p = node.params.clone();
            p.clamp();
            let matrix = matrices.get(i).copied().unwrap_or(glam::Mat4::IDENTITY);
            let count = Self::step(
                state,
                &p,
                matrix,
                view,
                curves,
                dt,
                i as u32,
                &mut frame.records,
            );
            // Пути нет — слой 0; путь есть, файла нет — маджента-шахматка.
            let layer_of = |library: &graphon_render::textures::TextureLibrary,
                            key: Option<&str>| match key {
                None => 0,
                Some(k) => library
                    .id_of(k)
                    .unwrap_or(graphon_render::textures::MISSING_TEXTURE_LAYER),
            };
            let alpha_hashed = p.alpha_hashed && p.blend == ParticleBlend::Alpha;
            frame.draws.push(ParticleDraw {
                count,
                system: i as u32,
                texture_layer: layer_of(textures, p.texture.as_deref()),
                normal_layer: layer_of(textures_data, p.normal_texture.as_deref()),
                flow_layer: layer_of(textures_data, p.flow_texture.as_deref()),
                distortion_layer: layer_of(textures_data, p.distortion_texture.as_deref()),
                mode: match p.blend {
                    ParticleBlend::Alpha => ParticleMode::Alpha,
                    ParticleBlend::Additive => ParticleMode::Additive,
                    ParticleBlend::Distortion => ParticleMode::Distortion,
                },
                soft: p.soft,
                flipbook_tiles: p.flipbook_tiles,
                normal_strength: p.normal_strength,
                flow_strength: p.flow_strength,
                distortion_strength: p.distortion_strength,
                depth_write: p.depth_write || alpha_hashed,
                cast_shadows: p.cast_shadows,
                motion_vectors: p.motion_vectors || alpha_hashed,
                alpha_hashed,
                alpha_cutoff: p.alpha_cutoff,
                shader: 0,
                sg_params_key: 0,
                sg_statics_key: 0,
                visible: true,
            });
        }

        // Единый порядок для alpha, additive и distortion: сортировка систем
        // целиком некорректна при пересечении их частиц в глубине.
        let count = frame.records.len() / PARTICLE_RECORD_FLOATS;
        let needs_sort = frame
            .draws
            .iter()
            .any(|d| d.count > 0 && d.mode != ParticleMode::Additive);
        if count > 1 && needs_sort {
            let stride = PARTICLE_RECORD_FLOATS;
            self.sort_order.clear();
            self.sort_order.extend(0..count);
            self.sort_depth.clear();
            self.sort_depth.reserve(count);
            for record in frame.records.chunks_exact(stride) {
                let pos = Vec3::from_slice(&record[..3]);
                self.sort_depth.push((pos - view.eye).dot(view.forward));
            }
            let depths = &self.sort_depth;
            self.sort_order
                .sort_by(|&a, &b| depths[b].total_cmp(&depths[a]));
            self.sort_records.resize(count * stride, 0.0);
            for (dst, src) in self.sort_order.iter().enumerate() {
                self.sort_records[dst * stride..(dst + 1) * stride]
                    .copy_from_slice(&frame.records[src * stride..src * stride + stride]);
            }
            frame.records.copy_from_slice(&self.sort_records);
        }
    }

    /// Один шаг системы: спавн, интеграция, записи кадра. Возвращает число
    /// живых частиц, дописанных в `out`.
    #[allow(clippy::too_many_arguments)]
    fn step(
        state: &mut SystemState,
        p: &ParticleParams,
        matrix: glam::Mat4,
        view: ViewBasis,
        curves: &std::collections::HashMap<u64, crate::curve::CurveAsset>,
        dt: f32,
        system_index: u32,
        out: &mut Vec<f32>,
    ) -> u32 {
        let prev_view = state.prev_view.unwrap_or(view);
        let prev_matrix = state.prev_matrix.unwrap_or(matrix);
        // Цикл эмиссии: не-looping играет duration и затихает.
        if p.looping {
            state.time = (state.time + dt) % p.duration.max(0.05);
        } else {
            state.time += dt;
        }
        // Спавн: rate-аккумулятор + burst на старте каждого цикла.
        let cycle_wrapped = p.looping && state.time < dt;
        if state.burst_pending || cycle_wrapped {
            state.burst_pending = false;
            let n = p.burst.min(state.free);
            for _ in 0..n {
                Self::spawn(state, p, matrix, curves);
            }
        }
        if state.time < f32::MAX {
            state.spawn_acc += p.spawn_rate * dt;
            let n = (state.spawn_acc as u32).min(state.free);
            state.spawn_acc -= n as f32;
            for _ in 0..n {
                Self::spawn(state, p, matrix, curves);
            }
        }

        // Интеграция + записи. gravity/drag — константы шага.
        let gravity = vec3(p.gravity[0], p.gravity[1], p.gravity[2]);
        let drag_keep = 1.0 / (1.0 + p.drag * dt);
        let mut alive = 0u32;
        for particle in state.pool.iter_mut() {
            if !particle.alive {
                continue;
            }
            let spawned_this_step = !particle.has_history;
            let previous_t = (particle.age / particle.lifetime).clamp(0.0, 1.0);
            particle.prev_pos = particle.pos;
            particle.prev_vel = particle.vel;
            particle.prev_rot = particle.rot;
            particle.prev_size = particle.size
                * p.size_over_lifetime
                    .eval(previous_t, particle.r, curves)
                    .max(0.0);
            particle.has_history = true;
            particle.age += dt;
            if particle.age >= particle.lifetime {
                *particle = Particle::DEAD;
                state.free += 1;
                continue;
            }
            particle.vel += gravity * dt;
            particle.vel *= drag_keep;
            particle.pos += particle.vel * dt;
            particle.rot += particle.rot_speed * dt;

            // Запись кадра: кривые по нормализованному времени жизни.
            let t = (particle.age / particle.lifetime).clamp(0.0, 1.0);
            let size = particle.size * p.size_over_lifetime.eval(t, particle.r, curves).max(0.0);
            let g = match &p.color_over_lifetime {
                Some(gp) => gp.eval(t, curves),
                None => [1.0; 4],
            };
            let color = [
                particle.color[0] * g[0],
                particle.color[1] * g[1],
                particle.color[2] * g[2],
                particle.color[3] * g[3],
            ];
            // Local-space: позиция/скорость хранятся относительно эмиттера,
            // в мир переводятся матрицей хозяина каждый кадр. View-базис:
            // xy скорости для растяжки (глубину сортировка считает по
            // записям буфера ниже).
            let (world_pos, vel_world) = match p.space {
                SimSpace::Local => {
                    let p4 = matrix * particle.pos.extend(1.0);
                    let v = (matrix * particle.vel.extend(0.0)).truncate();
                    (p4.truncate(), v)
                }
                SimSpace::World => (particle.pos, particle.vel),
            };
            let (previous_matrix, previous_view) = if spawned_this_step {
                (matrix, view)
            } else {
                (prev_matrix, prev_view)
            };
            let (prev_pos, prev_vel_world) = match p.space {
                SimSpace::Local => {
                    let p4 = previous_matrix * particle.prev_pos.extend(1.0);
                    let v = (previous_matrix * particle.prev_vel.extend(0.0)).truncate();
                    (p4.truncate(), v)
                }
                SimSpace::World => (particle.prev_pos, particle.prev_vel),
            };
            let (prev_axis_x, prev_axis_y) = previous_billboard_axes(
                prev_vel_world,
                particle.prev_size,
                particle.prev_rot,
                p.stretch,
                previous_view,
            );
            let vx = vel_world.dot(view.right);
            let vy = vel_world.dot(view.up);
            let frame_count = p.flipbook_tiles[0].saturating_mul(p.flipbook_tiles[1]);
            let flipbook_frame = if frame_count > 1 {
                ((t * frame_count as f32) as u32).min(frame_count - 1) as f32
            } else {
                0.0
            };
            ParticleRecord {
                pos: world_pos,
                size,
                color,
                rot: particle.rot,
                stretch: p.stretch,
                vel_view: [vx, vy],
                flipbook_frame,
                lifetime_t: t,
                system: system_index,
                prev_pos,
                prev_axis_x,
                prev_axis_y,
            }
            .write(out);
            alive += 1;
        }
        state.prev_view = Some(view);
        state.prev_matrix = Some(matrix);
        alive
    }

    /// Спавн одной частицы (позиция формы + скорость по направлению).
    fn spawn(
        state: &mut SystemState,
        p: &ParticleParams,
        matrix: glam::Mat4,
        curves: &std::collections::HashMap<u64, crate::curve::CurveAsset>,
    ) {
        if state.free == 0 {
            return; // полный пул — спавн стоит (как у Unity)
        }
        let rng = &mut state.rng;
        let r = rng.unit();
        let r_pos = rng.unit();
        let r_pos2 = rng.unit();
        // Позиция формы (в системе эмиттера; world — сразу в мир).
        let mut local = Vec3::ZERO;
        let mut dir = Vec3::Y;
        match p.shape {
            EmitterShape::Point => {}
            EmitterShape::Sphere { radius } => {
                // Равномерно в шаре (Marsaglia через отклонение).
                loop {
                    let a = vec3(
                        rng.unit() * 2.0 - 1.0,
                        rng.unit() * 2.0 - 1.0,
                        rng.unit() * 2.0 - 1.0,
                    );
                    if a.length_squared() <= 1.0 {
                        local = a * radius;
                        break;
                    }
                }
            }
            EmitterShape::Box { extents } => {
                local = vec3(
                    (r_pos * 2.0 - 1.0) * extents[0],
                    (r_pos2 * 2.0 - 1.0) * extents[1],
                    (rng.unit() * 2.0 - 1.0) * extents[2],
                );
            }
            EmitterShape::Cone { radius, angle } => {
                // Диск основания + направление внутри угла вдоль +Y.
                let a = r_pos * std::f32::consts::TAU;
                let rad = radius * r_pos2.sqrt();
                local = vec3(a.cos() * rad, 0.0, a.sin() * rad);
                let half = angle.to_radians() * 0.5;
                let offset = half * rng.unit();
                let az = rng.unit() * std::f32::consts::TAU;
                dir = vec3(
                    offset.sin() * az.cos(),
                    offset.cos(),
                    offset.sin() * az.sin(),
                )
                .normalize();
            }
        }
        // Разброс направления вокруг +Y для не-конусных форм.
        if !matches!(p.shape, EmitterShape::Cone { .. }) {
            let half = p.spread.clamp(0.0, 1.0) * std::f32::consts::FRAC_PI_2;
            let offset = half * rng.unit();
            let az = rng.unit() * std::f32::consts::TAU;
            dir = vec3(
                offset.sin() * az.cos(),
                offset.cos(),
                offset.sin() * az.sin(),
            )
            .normalize();
        }
        let speed = p.speed.eval(0.0, r, curves);
        let lifetime = p.lifetime.eval(0.0, r, curves).max(0.05);
        let pos = match p.space {
            SimSpace::Local => local,
            SimSpace::World => matrix.transform_point3(local),
        };
        let vel = match p.space {
            SimSpace::Local => dir * speed,
            SimSpace::World => (matrix * dir.extend(0.0)).truncate().normalize_or_zero() * speed,
        };
        let size = p.size.eval(0.0, r, curves);
        let rot = p.rotation.eval(0.0, r, curves);
        let initial_size = size * p.size_over_lifetime.eval(0.0, r, curves).max(0.0);
        // Свободный слот: линейный скан (пул ≤ 8192, спавнов за кадр мало).
        if let Some(slot) = state.pool.iter_mut().find(|s| !s.alive) {
            *slot = Particle {
                pos,
                vel,
                prev_pos: pos,
                prev_vel: vel,
                prev_rot: rot,
                prev_size: initial_size,
                has_history: false,
                age: 0.0,
                lifetime,
                size,
                rot,
                rot_speed: p.angular_velocity.eval(0.0, r, curves),
                color: p.start_color.eval(r),
                r,
                alive: true,
            };
            state.free -= 1;
        }
    }
}

/// Базис камеры кадра (глобальная сортировка и растяжка по скорости).
#[derive(Clone, Copy, Debug)]
pub struct ViewBasis {
    pub eye: Vec3,
    pub forward: Vec3,
    pub right: Vec3,
    pub up: Vec3,
}

/// Предыдущие мировые оси квада для prev-clip. Печёт в запись тот же поворот
/// и velocity stretch, что VS применяет к текущему кваду в particles.wgsl.
fn previous_billboard_axes(
    vel_world: Vec3,
    size: f32,
    rot: f32,
    stretch: f32,
    view: ViewBasis,
) -> (Vec3, Vec3) {
    let vel_view = [vel_world.dot(view.right), vel_world.dot(view.up)];
    let speed = (vel_view[0] * vel_view[0] + vel_view[1] * vel_view[1]).sqrt();
    let vel_planar = view.right * vel_view[0] + view.up * vel_view[1];
    let mut xdir = view.right;
    let mut size_x = size;
    if stretch > 0.0 && speed > 1e-5 && vel_planar.length_squared() > 1e-12 {
        xdir = vel_planar.normalize();
        size_x *= 1.0 + stretch * speed;
    }
    let (srot, crot) = rot.sin_cos();
    let x = xdir * size_x;
    let y = view.up * size;
    (x * crot + y * srot, -x * srot + y * crot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Mat4;

    const TOL: f32 = 1e-5;

    /// Кривые: константа и «между двумя» (r двигает значение).
    #[test]
    fn minmax_curve_constants() {
        assert_eq!(MinMaxCurve::constant(2.5).eval(0.3, 0.9), 2.5);
        let c = MinMaxCurve::between(1.0, 3.0);
        assert_eq!(c.eval(0.0, 0.0), 1.0);
        assert_eq!(c.eval(0.0, 1.0), 3.0);
        assert_eq!(c.eval(0.7, 0.5), 2.0, "t на константы не влияет");
    }

    /// Кривая по ключам: эндпоинты и кусочная линейность.
    #[test]
    fn curve_evaluates_keys() {
        let keys = vec![CurveKey(0.0, 1.0), CurveKey(1.0, 0.25)];
        let c = MinMaxCurve::Curve { keys: keys.clone() };
        assert_eq!(c.eval(0.0, 0.0), 1.0);
        assert_eq!(c.eval(1.0, 0.0), 0.25);
        assert!((c.eval(0.5, 0.0) - 0.625).abs() < TOL);
        // t вне диапазона зажимается.
        assert_eq!(c.eval(-0.5, 0.0), 1.0);
        assert_eq!(c.eval(1.5, 0.0), 0.25);
        // Несортированные ключи сортируются на оценке.
        let messy = MinMaxCurve::Curve {
            keys: vec![CurveKey(1.0, 0.25), CurveKey(0.0, 1.0)],
        };
        assert_eq!(messy.eval(0.0, 0.0), 1.0);
        assert_eq!(messy.eval(1.0, 0.0), 0.25);
        let duplicate = [
            CurveKey(1.0, 3.0),
            CurveKey(0.0, 1.0),
            CurveKey(0.5, 2.0),
            CurveKey(0.5, 4.0),
        ];
        let mut sorted = duplicate;
        sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
        for t in [0.0, 0.25, 0.5, 0.75, 1.0] {
            assert_eq!(eval_keys(&duplicate, t), eval_sorted_keys(&sorted, t));
        }
    }

    /// «Между двумя кривыми»: r выбирается один раз — на середине
    /// нормированное среднее кривых.
    #[test]
    fn between_curves_mixes_by_r() {
        let c = MinMaxCurve::BetweenCurves {
            a: vec![CurveKey(0.0, 0.0), CurveKey(1.0, 1.0)],
            b: vec![CurveKey(0.0, 2.0), CurveKey(1.0, 4.0)],
        };
        // r=0.5: t=0 → 1.0, t=0.5 → 1.75, t=1 → 2.5.
        assert!((c.eval(0.0, 0.5) - 1.0).abs() < TOL);
        assert!((c.eval(0.5, 0.5) - 1.75).abs() < TOL);
        assert!((c.eval(1.0, 0.5) - 2.5).abs() < TOL);
        // r=0: чистая кривая a.
        assert!((c.eval(0.5, 0.0) - 0.5).abs() < TOL);
    }

    /// LUT: 256 сэмплов воспроизводят форму кривой (панель/GPU-паритет).
    #[test]
    fn lut_matches_curve_shape() {
        let c = MinMaxCurve::Curve {
            keys: vec![CurveKey(0.0, 2.0), CurveKey(1.0, 0.0)],
        };
        let lut = c.bake_lut();
        assert_eq!(lut[0], 2.0);
        assert!((lut[CURVE_LUT_SAMPLES - 1] - 0.0).abs() < 1e-4);
        assert!((lut[128] - 1.0).abs() < 0.02, "середина: {}", lut[128]);
    }

    /// Градиент цвета: интерполяция всех компонент включая альфу.
    #[test]
    fn color_gradient_interpolates() {
        let g = ColorGradient {
            keys: vec![
                GradientKey {
                    t: 0.0,
                    color: [1.0, 0.0, 0.0, 1.0],
                },
                GradientKey {
                    t: 1.0,
                    color: [0.0, 1.0, 0.0, 0.0],
                },
            ],
        };
        let mid = g.eval(0.5);
        assert!((mid[0] - 0.5).abs() < TOL);
        assert!((mid[1] - 0.5).abs() < TOL);
        assert!((mid[3] - 0.5).abs() < TOL, "альфа интерполируется");
    }

    #[test]
    fn legacy_gradient_matches_unsorted_color_gradient() {
        let keys = vec![
            GradientKey {
                t: 1.0,
                color: [0.0, 1.0, 0.0, 0.0],
            },
            GradientKey {
                t: 0.0,
                color: [1.0, 0.0, 0.0, 1.0],
            },
        ];
        let gradient = ColorGradient { keys: keys.clone() };
        let legacy = GradientParam::Legacy { keys };
        let curves = std::collections::HashMap::new();
        for t in [0.0, 0.25, 0.5, 0.75, 1.0] {
            assert_eq!(legacy.eval(t, &curves), gradient.eval(t));
        }
    }

    /// Стартовый цвет: «между двумя» миксует по r частицы.
    #[test]
    fn minmax_color_between() {
        let c = MinMaxColor::Two([1.0, 0.0, 0.0, 1.0], [0.0, 1.0, 0.0, 1.0]);
        assert_eq!(c.eval(0.0), [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(c.eval(1.0), [0.0, 1.0, 0.0, 1.0]);
        let mid = c.eval(0.5);
        assert!((mid[0] - 0.5).abs() < TOL && (mid[1] - 0.5).abs() < TOL);
    }

    /// YAML round-trip всех 4 режимов кривой (компактная нотация).
    #[test]
    fn minmax_curve_yaml_round_trip() {
        let cases: Vec<(&str, MinMaxCurve)> = vec![
            ("1.5", MinMaxCurve::Constant(1.5)),
            ("[0.5, 2.0]", MinMaxCurve::Between(0.5, 2.0)),
            (
                "{keys: [[0, 1], [1, 0.25]]}",
                MinMaxCurve::Curve {
                    keys: vec![CurveKey(0.0, 1.0), CurveKey(1.0, 0.25)],
                },
            ),
            (
                "{a: [[0, 0]], b: [[0, 2]]}",
                MinMaxCurve::BetweenCurves {
                    a: vec![CurveKey(0.0, 0.0)],
                    b: vec![CurveKey(0.0, 2.0)],
                },
            ),
        ];
        for (yaml, expected) in cases {
            let parsed: MinMaxCurve = serde_yaml_ng::from_str(yaml).unwrap();
            assert_eq!(parsed, expected, "разбор «{yaml}»");
            let text = serde_yaml_ng::to_string(&expected).unwrap();
            let back: MinMaxCurve = serde_yaml_ng::from_str(text.trim()).unwrap();
            assert_eq!(back, expected, "round-trip «{yaml}»");
        }
    }

    /// Дефолты serde: отсутствующие поля ParticleParams — «умный костёр»,
    /// а не нули (ловушка default_scale).
    #[test]
    fn params_serde_defaults_are_alive() {
        let p: ParticleParams = serde_yaml_ng::from_str("{}").unwrap();
        assert_eq!(p.capacity, 512);
        assert!(p.looping);
        assert_eq!(p.spawn_rate, 40.0);
        assert!(matches!(p.shape, EmitterShape::Cone { .. }));
        assert!(matches!(p.speed, ScalarParam::Between(..)));
        assert!(matches!(p.start_color, MinMaxColor::Two(..)));
        assert!(p.texture.is_none());
        assert_eq!(p.flipbook_tiles, [1, 1]);
        assert_eq!(p.normal_strength, 1.0);
        assert_eq!(p.flow_strength, 0.0);
        assert!(p.normal_texture.is_none());
        assert!(p.flow_texture.is_none());
        assert!(p.distortion_texture.is_none());
        assert!(p.material.is_none());
        assert_eq!(p.distortion_strength, 0.03);
        assert!(!p.depth_write && !p.cast_shadows && !p.motion_vectors);
        assert!(!p.alpha_hashed);
        assert_eq!(p.alpha_cutoff, 0.5);
        // Полный round-trip дефолтов: писатель-читатель одной схемы.
        let text = serde_yaml_ng::to_string(&p).unwrap();
        assert!(!text.contains("depth_write"));
        assert!(!text.contains("alpha_hashed"));
        assert!(!text.contains("cast_shadows"));
        assert!(!text.contains("motion_vectors"));
        assert!(!text.contains("alpha_cutoff"));
        let back: ParticleParams = serde_yaml_ng::from_str(&text).unwrap();
        assert_eq!(back, p);

        let variants = ParticleParams {
            depth_write: true,
            alpha_hashed: true,
            cast_shadows: true,
            motion_vectors: true,
            alpha_cutoff: 0.25,
            ..p
        };
        let text = serde_yaml_ng::to_string(&variants).unwrap();
        let back: ParticleParams = serde_yaml_ng::from_str(&text).unwrap();
        assert_eq!(back, variants);
    }

    #[test]
    fn hashed_alpha_implies_depth_and_motion_only_for_alpha_blend() {
        let textures = graphon_render::textures::TextureLibrary::with_white_layer();
        let curves = std::collections::HashMap::new();
        let view = ViewBasis {
            eye: Vec3::Z * 5.0,
            forward: Vec3::NEG_Z,
            right: Vec3::X,
            up: Vec3::Y,
        };
        for blend in [
            ParticleBlend::Alpha,
            ParticleBlend::Additive,
            ParticleBlend::Distortion,
        ] {
            let node = crate::world::ParticlesNode {
                id: 91,
                name: "hashed test".into(),
                tags: Vec::new(),
                parent: None,
                local: Mat4::IDENTITY,
                transform: Mat4::IDENTITY,
                params: ParticleParams {
                    blend,
                    alpha_hashed: true,
                    spawn_rate: 0.0,
                    ..ParticleParams::default()
                },
            };
            let mut sim = ParticleSimulator::default();
            let frame = sim.update(
                std::slice::from_ref(&node),
                &[Mat4::IDENTITY],
                view,
                &textures,
                &textures,
                &curves,
                0.0,
            );
            let draw = &frame.draws[0];
            let enabled = blend == ParticleBlend::Alpha;
            assert_eq!(draw.alpha_hashed, enabled, "blend={blend:?}");
            assert_eq!(draw.depth_write, enabled, "blend={blend:?}");
            assert_eq!(draw.motion_vectors, enabled, "blend={blend:?}");
        }
    }

    /// Формы эмиссии читаются из YAML с тегом kind.
    #[test]
    fn shape_yaml_tags() {
        let s: EmitterShape = serde_yaml_ng::from_str("{kind: point}").unwrap();
        assert_eq!(s, EmitterShape::Point);
        let s: EmitterShape = serde_yaml_ng::from_str("{kind: sphere, radius: 2.0}").unwrap();
        assert_eq!(s, EmitterShape::Sphere { radius: 2.0 });
        let s: EmitterShape = serde_yaml_ng::from_str("{kind: box, extents: [1, 2, 3]}").unwrap();
        assert_eq!(
            s,
            EmitterShape::Box {
                extents: [1.0, 2.0, 3.0]
            }
        );
        let s: EmitterShape =
            serde_yaml_ng::from_str("{kind: cone, radius: 0.3, angle: 20}").unwrap();
        assert_eq!(
            s,
            EmitterShape::Cone {
                radius: 0.3,
                angle: 20.0
            }
        );
    }

    /// Запись рендера: ровно 28 f32, порядок полей стабильный (зеркало
    /// шейдера — контракт с GPU).
    #[test]
    fn record_layout_is_28_floats() {
        let r = ParticleRecord {
            pos: vec3(1.0, 2.0, 3.0),
            size: 0.5,
            color: [1.0, 0.5, 0.25, 0.75],
            rot: 0.1,
            stretch: 0.0,
            vel_view: [2.0, -1.0],
            flipbook_frame: 7.0,
            lifetime_t: 0.625,
            system: 3,
            prev_pos: vec3(0.5, 1.5, 2.5),
            prev_axis_x: vec3(0.4, 0.1, 0.0),
            prev_axis_y: vec3(-0.1, 0.4, 0.0),
        };
        let mut out = Vec::new();
        r.write(&mut out);
        assert_eq!(out.len(), PARTICLE_RECORD_FLOATS);
        assert_eq!(&out[0..4], &[1.0, 2.0, 3.0, 0.5]);
        assert_eq!(&out[4..8], &[1.0, 0.5, 0.25, 0.75]);
        assert_eq!(&out[8..12], &[0.1, 0.0, 2.0, -1.0]);
        assert_eq!(&out[12..16], &[7.0, 3.0, 0.625, 0.0]);
        assert_eq!(&out[16..20], &[0.5, 1.5, 2.5, 0.0]);
        assert_eq!(&out[20..24], &[0.4, 0.1, 0.0, 0.0]);
        assert_eq!(&out[24..28], &[-0.1, 0.4, 0.0, 0.0]);
    }

    /// Детерминизм: одинаковые системы с одинаковым id и параметрами
    /// порождают одинаковые кадры (seed = id ноды).
    #[test]
    fn simulation_is_deterministic() {
        let node = crate::world::ParticlesNode {
            tags: Vec::new(),
            id: 42,
            name: "тест".into(),
            parent: None,
            local: Mat4::from_translation(Vec3::ZERO),
            transform: Mat4::from_translation(Vec3::ZERO),
            params: ParticleParams {
                capacity: 64,
                spawn_rate: 200.0,
                duration: 10.0,
                ..ParticleParams::default()
            },
        };
        let matrices = [glam::Mat4::IDENTITY];
        let view = ViewBasis {
            eye: Vec3::Z * 5.0,
            forward: Vec3::NEG_Z,
            right: Vec3::X,
            up: Vec3::Y,
        };
        let textures = graphon_render::textures::TextureLibrary::with_white_layer();
        let mut a = ParticleSimulator::default();
        let mut b = ParticleSimulator::default();
        let mut reused = ParticleFrame::default();
        let mut dt_total = 0.0;
        for _ in 0..30 {
            let no_curves = std::collections::HashMap::new();
            let fa = a.update(
                std::slice::from_ref(&node),
                &matrices,
                view,
                &textures,
                &textures,
                &no_curves,
                1.0 / 60.0,
            );
            reused.records.push(f32::NAN); // update_into обязан очистить хвост
            b.update_into(
                std::slice::from_ref(&node),
                &matrices,
                view,
                &textures,
                &textures,
                &no_curves,
                1.0 / 60.0,
                &mut reused,
            );
            assert_eq!(fa.records, reused.records, "кадры идентичны");
            assert_eq!(fa.draws.len(), reused.draws.len());
            dt_total += 1.0 / 60.0;
        }
        assert!(dt_total > 0.4, "симуляция прогнала полсекунды");
    }

    /// Previous-запись принадлежит частице, а не отсортированному слоту:
    /// центр приходит из прошлого шага, а оси сохраняют прошлый camera basis.
    #[test]
    fn previous_record_keeps_spawn_and_camera_history() {
        let node = crate::world::ParticlesNode {
            tags: Vec::new(),
            id: 43,
            name: "motion".into(),
            parent: None,
            local: Mat4::IDENTITY,
            transform: Mat4::IDENTITY,
            params: ParticleParams {
                capacity: 1,
                spawn_rate: 0.0,
                burst: 1,
                duration: 100.0,
                lifetime: ScalarParam::constant(10.0),
                speed: ScalarParam::constant(1.0),
                spread: 0.0,
                gravity: [0.0; 3],
                drag: 0.0,
                shape: EmitterShape::Point,
                size: ScalarParam::constant(1.0),
                rotation: ScalarParam::constant(0.0),
                ..ParticleParams::default()
            },
        };
        let matrices = [Mat4::IDENTITY];
        let view = ViewBasis {
            eye: Vec3::Z * 5.0,
            forward: Vec3::NEG_Z,
            right: Vec3::X,
            up: Vec3::Y,
        };
        let textures = graphon_render::textures::TextureLibrary::with_white_layer();
        let curves = std::collections::HashMap::new();
        let mut sim = ParticleSimulator::default();
        let first = sim.update(
            std::slice::from_ref(&node),
            &matrices,
            view,
            &textures,
            &textures,
            &curves,
            0.0,
        );
        assert_eq!(first.records.len(), PARTICLE_RECORD_FLOATS);
        assert_eq!(&first.records[0..3], &first.records[16..19]);

        let rotated_view = ViewBasis {
            right: Vec3::NEG_X,
            ..view
        };
        let second = sim.update(
            std::slice::from_ref(&node),
            &matrices,
            rotated_view,
            &textures,
            &textures,
            &curves,
            0.1,
        );
        assert_eq!(&second.records[16..19], &first.records[0..3]);
        assert!(second.records[1] > first.records[1]);
        assert_eq!(&second.records[20..24], &[1.0, 0.0, 0.0, 0.0]);
        assert_eq!(&second.records[24..28], &[0.0, 1.0, 0.0, 0.0]);
    }

    /// Stretch повторяет VS: направление — проекция скорости на экранную
    /// плоскость, а не полный 3D-вектор с компонентой вдоль взгляда.
    #[test]
    fn previous_axes_use_screen_planar_velocity_for_stretch() {
        let view = ViewBasis {
            eye: Vec3::Z * 5.0,
            forward: Vec3::NEG_Z,
            right: Vec3::X,
            up: Vec3::Y,
        };
        let (x, y) = previous_billboard_axes(Vec3::new(1.0, 0.0, 3.0), 1.0, 0.0, 1.0, view);
        assert!((x - Vec3::new(2.0, 0.0, 0.0)).length() < TOL, "x={x:?}");
        assert!((y - Vec3::Y).length() < TOL, "y={y:?}");
    }

    /// Жизненный цикл: частицы спавнятся, умирают по lifetime, пул
    /// ограничен capacity, полный пул останавливает спавн.
    #[test]
    fn pool_respects_capacity_and_lifetime() {
        let node = crate::world::ParticlesNode {
            tags: Vec::new(),
            id: 7,
            name: "тест".into(),
            parent: None,
            local: Mat4::from_translation(Vec3::ZERO),
            transform: Mat4::from_translation(Vec3::ZERO),
            params: ParticleParams {
                capacity: 16,
                spawn_rate: 1000.0, // захлёбывается пулом
                lifetime: ScalarParam::constant(0.5),
                duration: 100.0,
                ..ParticleParams::default()
            },
        };
        let matrices = [glam::Mat4::IDENTITY];
        let view = ViewBasis {
            eye: Vec3::Z * 5.0,
            forward: Vec3::NEG_Z,
            right: Vec3::X,
            up: Vec3::Y,
        };
        let textures = graphon_render::textures::TextureLibrary::with_white_layer();
        let mut sim = ParticleSimulator::default();
        // Первый кадр: пул заполняется до 16.
        let f = sim.update(
            std::slice::from_ref(&node),
            &matrices,
            view,
            &textures,
            &textures,
            &std::collections::HashMap::new(),
            1.0 / 60.0,
        );
        assert_eq!(f.draws[0].count, 16, "пул полон");
        // Полсекунды без спавна (rate=0): все умерли.
        let mut quiet = node.clone();
        quiet.params.spawn_rate = 0.0;
        let mut sim2 = ParticleSimulator::default();
        sim2.update(
            std::slice::from_ref(&node),
            &matrices,
            view,
            &textures,
            &textures,
            &std::collections::HashMap::new(),
            1.0 / 60.0,
        );
        let f2 = sim2.update(
            std::slice::from_ref(&quiet),
            &matrices,
            view,
            &textures,
            &textures,
            &std::collections::HashMap::new(),
            0.5,
        );
        assert_eq!(f2.draws[0].count, 0, "все умерли по lifetime");
    }

    /// Alpha, additive и distortion сортируются вместе по глубине частицы,
    /// а не по индексу системы; равные глубины стабильны.
    #[test]
    fn all_systems_sorted_globally_back_to_front() {
        let node = |id, blend| crate::world::ParticlesNode {
            tags: Vec::new(),
            id,
            name: format!("система {id}"),
            parent: None,
            local: Mat4::IDENTITY,
            transform: Mat4::IDENTITY,
            params: ParticleParams {
                capacity: 8,
                spawn_rate: 0.0,
                burst: 1,
                duration: 100.0,
                lifetime: ScalarParam::constant(10.0),
                blend,
                drag: 0.0,
                gravity: [0.0; 3],
                speed: ScalarParam::constant(0.0),
                shape: EmitterShape::Point,
                ..ParticleParams::default()
            },
        };
        // Порядок систем специально не совпадает с порядком глубин.
        let nodes = vec![
            node(99, ParticleBlend::Alpha),
            node(100, ParticleBlend::Additive),
            node(101, ParticleBlend::Distortion),
        ];
        let matrices = [
            Mat4::from_translation(Vec3::Z),
            Mat4::from_translation(Vec3::NEG_Z),
            Mat4::IDENTITY,
        ];
        let view = ViewBasis {
            eye: Vec3::Z * 5.0,
            forward: Vec3::NEG_Z,
            right: Vec3::X,
            up: Vec3::Y,
        };
        let textures = graphon_render::textures::TextureLibrary::with_white_layer();
        let mut sim = ParticleSimulator::default();
        let f = sim.update(
            &nodes,
            &matrices,
            view,
            &textures,
            &textures,
            &std::collections::HashMap::new(),
            1.0 / 60.0,
        );
        let records: Vec<_> = f.records.chunks_exact(PARTICLE_RECORD_FLOATS).collect();
        assert_eq!(records.len(), 3);
        assert_eq!(records[0][2], -1.0, "дальняя additive первая");
        assert_eq!(records[1][2], 0.0, "distortion по своей глубине");
        assert_eq!(records[2][2], 1.0, "ближняя alpha последняя");
        assert_eq!(
            [
                records[0][13] as u32,
                records[1][13] as u32,
                records[2][13] as u32,
            ],
            [1, 2, 0],
            "система читается из записи, а не из диапазона draw"
        );

        let mut tied_sim = ParticleSimulator::default();
        let tied = tied_sim.update(
            &nodes,
            &[Mat4::IDENTITY; 3],
            view,
            &textures,
            &textures,
            &std::collections::HashMap::new(),
            1.0 / 60.0,
        );
        let systems: Vec<u32> = tied
            .records
            .chunks_exact(PARTICLE_RECORD_FLOATS)
            .map(|r| r[13] as u32)
            .collect();
        assert_eq!(systems, [0, 1, 2], "равные глубины сохраняют порядок");
    }

    /// Системы сверх GPU-капа не попадают в записи и не читают чужой слот.
    #[test]
    fn systems_above_cap_are_not_emitted() {
        let nodes: Vec<_> = (0..=graphon_render::snapshot::MAX_PARTICLE_SYSTEMS)
            .map(|i| crate::world::ParticlesNode {
                tags: Vec::new(),
                id: 500 + i as u64,
                name: format!("система {i}"),
                parent: None,
                local: Mat4::IDENTITY,
                transform: Mat4::IDENTITY,
                params: ParticleParams {
                    capacity: 1,
                    spawn_rate: 0.0,
                    burst: 1,
                    lifetime: ScalarParam::constant(10.0),
                    ..ParticleParams::default()
                },
            })
            .collect();
        let textures = graphon_render::textures::TextureLibrary::with_white_layer();
        let view = ViewBasis {
            eye: Vec3::Z * 5.0,
            forward: Vec3::NEG_Z,
            right: Vec3::X,
            up: Vec3::Y,
        };
        let mut sim = ParticleSimulator::default();
        let f = sim.update(
            &nodes,
            &[Mat4::IDENTITY; graphon_render::snapshot::MAX_PARTICLE_SYSTEMS + 1],
            view,
            &textures,
            &textures,
            &std::collections::HashMap::new(),
            1.0 / 60.0,
        );
        assert_eq!(
            f.draws.len(),
            graphon_render::snapshot::MAX_PARTICLE_SYSTEMS
        );
        assert_eq!(
            f.records.len(),
            graphon_render::snapshot::MAX_PARTICLE_SYSTEMS * PARTICLE_RECORD_FLOATS
        );
        assert!(f
            .records
            .chunks_exact(PARTICLE_RECORD_FLOATS)
            .all(|r| (r[13] as usize) < graphon_render::snapshot::MAX_PARTICLE_SYSTEMS));
    }

    /// Flipbook 4×4 идёт по нормированному времени жизни и clamp'ится на 15.
    #[test]
    fn flipbook_uses_lifetime_frame() {
        let node = crate::world::ParticlesNode {
            tags: Vec::new(),
            id: 104,
            name: "атлас".into(),
            parent: None,
            local: Mat4::IDENTITY,
            transform: Mat4::IDENTITY,
            params: ParticleParams {
                capacity: 1,
                spawn_rate: 0.0,
                burst: 1,
                duration: 100.0,
                lifetime: ScalarParam::constant(1.0),
                flipbook_tiles: [4, 4],
                drag: 0.0,
                gravity: [0.0; 3],
                speed: ScalarParam::constant(0.0),
                shape: EmitterShape::Point,
                ..ParticleParams::default()
            },
        };
        let textures = graphon_render::textures::TextureLibrary::with_white_layer();
        let view = ViewBasis {
            eye: Vec3::Z * 5.0,
            forward: Vec3::NEG_Z,
            right: Vec3::X,
            up: Vec3::Y,
        };
        let mut sim = ParticleSimulator::default();
        let f = sim.update(
            std::slice::from_ref(&node),
            &[Mat4::IDENTITY],
            view,
            &textures,
            &textures,
            &std::collections::HashMap::new(),
            0.5,
        );
        assert_eq!(f.records[12], 8.0, "t=0.5 → кадр 8");
        assert_eq!(f.records[14], 0.5, "flow получает нормированный возраст");
        let f = sim.update(
            std::slice::from_ref(&node),
            &[Mat4::IDENTITY],
            view,
            &textures,
            &textures,
            &std::collections::HashMap::new(),
            0.49,
        );
        assert_eq!(f.records[12], 15.0, "t=0.99 → последний кадр");
    }

    /// Local-space: частицы едут с матрицей эмиттера (мир читает записи).
    #[test]
    fn local_space_follows_emitter_matrix() {
        let node = crate::world::ParticlesNode {
            tags: Vec::new(),
            id: 5,
            name: "факел".into(),
            parent: None,
            local: Mat4::from_translation(Vec3::ZERO),
            transform: Mat4::from_translation(Vec3::ZERO),
            params: ParticleParams {
                capacity: 4,
                spawn_rate: 0.0,
                burst: 1,
                duration: 100.0,
                lifetime: ScalarParam::constant(10.0),
                space: SimSpace::Local,
                drag: 0.0,
                gravity: [0.0; 3],
                speed: ScalarParam::constant(0.0),
                // Точка: спавн ровно в (0,0,0) локали (конус размазал бы по
                // диску основания).
                shape: EmitterShape::Point,
                ..ParticleParams::default()
            },
        };
        let textures = graphon_render::textures::TextureLibrary::with_white_layer();
        let view = ViewBasis {
            eye: Vec3::Z * 5.0,
            forward: Vec3::NEG_Z,
            right: Vec3::X,
            up: Vec3::Y,
        };
        let mut sim = ParticleSimulator::default();
        let matrices = [glam::Mat4::IDENTITY];
        sim.update(
            std::slice::from_ref(&node),
            &matrices,
            view,
            &textures,
            &textures,
            &std::collections::HashMap::new(),
            1.0 / 60.0,
        );
        // Эмиттер уехал на (10, 0, 0) — локальная (0,0,0) едет с ним.
        let moved = [glam::Mat4::from_translation(Vec3::X * 10.0)];
        let f = sim.update(
            std::slice::from_ref(&node),
            &moved,
            view,
            &textures,
            &textures,
            &std::collections::HashMap::new(),
            1.0 / 60.0,
        );
        assert_eq!(&f.records[0..3], &[10.0, 0.0, 0.0], "частица у эмиттера");
    }

    /// Кламп параметров: дикие значения из панели/файла не роняют симуляцию.
    #[test]
    fn params_clamp_wild_values() {
        let mut p = ParticleParams {
            capacity: 999_999,
            burst: 999_999,
            duration: 0.0,
            spawn_rate: -5.0,
            drag: -1.0,
            stretch: 100.0,
            spread: 42.0,
            flipbook_tiles: [0, 100],
            normal_strength: -2.0,
            flow_strength: -0.2,
            distortion_strength: 2.0,
            soft: -0.5,
            ..ParticleParams::default()
        };
        p.clamp();
        assert_eq!(p.capacity, MAX_PARTICLES_PER_SYSTEM);
        assert_eq!(p.burst, MAX_PARTICLES_PER_SYSTEM);
        assert!(p.duration >= 0.05);
        assert_eq!(p.spawn_rate, 0.0);
        assert_eq!(p.drag, 0.0);
        assert_eq!(p.stretch, 4.0);
        assert_eq!(p.spread, 1.0);
        assert_eq!(p.flipbook_tiles, [1, 64]);
        assert_eq!(p.normal_strength, 0.0);
        assert_eq!(p.flow_strength, 0.0);
        assert_eq!(p.distortion_strength, 1.0);
        assert_eq!(p.soft, 0.0);
    }
}

#[cfg(test)]
mod alife_particle_pool_tests {
    use super::*;
    #[test]
    fn regional_pool_round_trip_preserves_slot_order_and_values() {
        let mut simulator = ParticleSimulator::default();
        let id = 42;
        let mut s = SystemState::new(id, 8);
        s.pool[3] = Particle {
            pos: Vec3::X,
            vel: Vec3::Y,
            age: 0.2,
            lifetime: 1.,
            size: 1.,
            r: 0.5,
            alive: true,
            ..Particle::DEAD
        };
        s.free = 7;
        simulator.states.insert(id, s);
        let ids = std::collections::BTreeSet::from([id]);
        let pools = simulator.capture_pools(&ids);
        let yaml = serde_yaml_ng::to_string(&pools).unwrap();
        let back: Vec<ParticlePoolSave> = serde_yaml_ng::from_str(&yaml).unwrap();
        assert!(back[0].valid());
        assert_eq!(back[0].live[0].slot, 3);
        assert_eq!(back[0].live[0].pos, [1., 0., 0.]);
        let node = crate::world::ParticlesNode {
            id,
            name: "pool".into(),
            tags: Vec::new(),
            parent: None,
            local: glam::Mat4::IDENTITY,
            transform: glam::Mat4::IDENTITY,
            params: ParticleParams {
                capacity: 8,
                ..Default::default()
            },
        };
        let clocks = simulator.save_states();
        simulator.forget_system(id);
        simulator.apply_states(std::slice::from_ref(&node), &clocks);
        assert!(simulator.restore_pools(std::slice::from_ref(&node), &back));
        let state = &simulator.states[&id];
        assert_eq!(state.free, 7);
        assert!(state.pool[3].alive);
        assert_eq!(state.pool[3].vel, Vec3::Y);
        assert_eq!(state.pool[3].age, 0.2);
        let mut invalid = back[0].clone();
        invalid.live.push(invalid.live[0].clone());
        assert!(!invalid.valid());
        assert!(!simulator.restore_pools(&[node], &[invalid]));
        assert_eq!(simulator.states[&id].free, 7);
    }
}
