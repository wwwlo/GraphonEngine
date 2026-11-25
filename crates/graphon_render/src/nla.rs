//! NLA-композиция `.genla`: дорожки (lanes) со стрипами под кости.
//!
//! Двухуровневая модель в духе Blender NLA / Maya Anim Layers: дорожка —
//! контейнер под одну кость (solo/mute, несколько стрипов подряд), стрип —
//! контент на диапазоне кадров (ссылка на клип библиотеки скина, инлайн-
//! ключи, процедурный шум или двухкостный IK к цели) с режимом наложения
//! на бегущее значение: REP перезаписывает, ADD/SUB прибавляют
//! `content·weight·envelope`. Канал rot — angle-axis дельта: ось хранится
//! в стрипе, контент даёт угол. IK-стрипы канал не используют: они вторым
//! проходом тянут цепь [верх, сустав, конец] к цели (ключи/мир/сущность)
//! поверх уже наложенных дельт.
//!
//! Файл и есть рантайм (как `.gecv`/`.ges`): каноническая запись —
//! [`NlaAsset::to_genla_string`], оценка стека — в [`NlaEvalContext`] /
//! `evaluate_*` ниже. Биндинг к скелету — по имени (как у `.gean`).

use serde::{Deserialize, Serialize};

/// Текущая версия формата `.genla` (2 — ИК-стрипы, 3 — цели pin/runtime,
/// 4 — прицел-стрипы).
pub const GENLA_VERSION: u32 = 4;

/// Канал кости, который правит стрип.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum NlaChannel {
    /// Локальная позиция кости (дельты в юнитах родительского пространства).
    #[default]
    Loc,
    /// Локальный поворот: дельта `Quat::from_axis_angle(axis, угол°)`.
    Rot,
}

/// Режим наложения стрипа на бегущее значение кости+канала.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum NlaMode {
    /// Прибавить `content·weight·envelope` (джиттер, корректировки).
    #[default]
    Add,
    /// Вычесть то же (снять завышенную анимацию нижележащих слоёв).
    Sub,
    /// Перезаписать бегущее значение (override: aim, захват конечности).
    Rep,
}

/// Контент стрипа.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum NlaKind {
    /// Ссылка на клип библиотеки скина (`clip`), растянутый на [start,end].
    Clip,
    /// Инлайн-ключи (`keys`) одной кости+канала.
    #[default]
    Keys,
    /// Детерминированный fBm-шум (`noise`): seed/freq/oct/amp.
    Noise,
    /// Two-bone IK (`ik`): цепь [верх, сустав, конец] тянется к цели
    /// (ключи/мир/сущность/скрипт/пин) — вторым проходом, поверх дельт.
    Ik,
    /// Прицел (`aim`): цепь костей (база→конец) разворачивается к цели —
    /// третьим проходом, после ИК. Цель «пин» не поддерживается
    /// (пин — FeetLock-семантика конечности).
    Aim,
}

/// Пресеты огибающей влияния (t ∈ [0,1] внутри стрипа).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum EnvelopePreset {
    /// f(t) = 1 — константа (дефолт: REP-стрипы не приглушены по краям).
    #[default]
    Flat,
    /// Плато со ss-сглаживанием 0.15 по краям (мягкое включение/выход).
    Smooth,
    /// Быстрый подъём (0.2), линейное затухание до нуля.
    Decay,
    /// f(t) = t — нарастание от нуля.
    Ramp,
    /// Держит 1 до t=0.75, спад к 0 в конце.
    Hold,
    /// sin(πt) — одиночный импульс середины.
    Pulse,
}

/// Огибающая влияния: пресет или свои ключи (t01 → множитель).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum NlaEnvelope {
    Preset { preset: EnvelopePreset },
    Keys { keys: Vec<(f32, f32)> },
}

impl Default for NlaEnvelope {
    fn default() -> Self {
        Self::Preset {
            preset: EnvelopePreset::Flat,
        }
    }
}

/// Параметры процедурного шума (kind=noise). Детерминированы seed'ом:
/// одни и те же параметры дают одну и ту же кривую на любом запуске.
/// Для channel=loc по осям берутся производные сиды (x = seed, y/z —
/// хэш от seed), чтобы джиттер был независим по осям; amp изотропен.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct NlaNoise {
    #[serde(default = "default_noise_seed")]
    pub seed: u32,
    /// Частота: число «пиков» noise на длину стрипа (множитель t01).
    #[serde(default = "default_noise_freq")]
    pub freq: f32,
    /// Октавы fBm (1–4).
    #[serde(default = "default_noise_oct")]
    pub oct: u32,
    /// Амплитуда: градусы для rot, юниты для loc.
    #[serde(default = "default_noise_amp")]
    pub amp: f32,
    /// Скоростной гейт (этап 5): порог |v_bone| м/с, выше которого шум
    /// звучит в полную силу: A_eff = A·ss(|v|/v_ref). 0 — гейт выключен
    /// (шум постоянен). Скорость кости — по позе контроллера прошлого кадра.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub speed_ref: f32,
}

impl Default for NlaNoise {
    fn default() -> Self {
        Self {
            seed: default_noise_seed(),
            freq: default_noise_freq(),
            oct: default_noise_oct(),
            amp: default_noise_amp(),
            speed_ref: 0.0,
        }
    }
}

impl NlaNoise {
    /// Все поля по умолчанию — сериализация опускает блок целиком.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Значение инлайн-ключа: скаляр (rot — угол в градусах, loc по одной оси
/// не используется) или вектор (loc — смещение xyz).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(untagged)]
pub enum NlaKeyValue {
    Scalar(f32),
    Vec3([f32; 3]),
}

/// Инлайн-ключ: (t01 внутри стрипа, значение).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct NlaKey(pub f32, pub NlaKeyValue);

/// Источник цели ИК-стрипа (kind=ik).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum NlaIkTarget {
    /// Цель — ключи стрипа (`keys`: Vec3 по t01) в пространстве скелета;
    /// точка движется вместе с персонажем (запечённая цель).
    #[default]
    Keys,
    /// Статичная точка мира: каждый кадр конвертируется в пространство
    /// скелета (пин к точке сцены; под персонажем, уехавшим с места,
    /// цель остаётся на месте).
    World {
        #[serde(default)]
        point: [f32; 3],
    },
    /// Сущность сцены по имени ноды (`WorldObject.name`): её позиция
    /// каждый кадр + смещение в локальных координатах сущности (едет
    /// за её поворотом). Резолвит мир (см. `NlaEvalContext::ik_target`).
    Entity {
        node: String,
        #[serde(default)]
        offset: [f32; 3],
    },
    /// Цель — рантайм-оверрайд из геймплея (`NlaEvalContext::ik_overrides`
    /// по имени стрипа; пишет нода графа поведения «Цель IK NLA»).
    /// Оверрайда нет — стрип молча пропускается.
    Runtime,
    /// Пин к полу на окне стрипа (FeetLock-полоса): мир в начале окна
    /// захватывает точку — конец цепи прижимается к полу (CPU-рейкаст)
    /// + `floor_offset`; пока окно активно, цель — та же мировая точка.
    Pin {
        /// Высота конца цепи над полом в пине.
        #[serde(default, skip_serializing_if = "is_zero_f32")]
        floor_offset: f32,
    },
}

impl NlaIkTarget {
    /// Дефолт (ключи) — сериализация опускает поле целиком.
    pub fn is_keys(&self) -> bool {
        matches!(self, Self::Keys)
    }
}

/// Скорости фейда рантайм-цели ИК (1/с; паритет дефолтов
/// `TwoBoneIkModifier`): захват ~0.25 с, отвод ~0.17 с.
pub const IK_TARGET_FADE_IN: f32 = 4.0;
pub const IK_TARGET_FADE_OUT: f32 = 6.0;

/// Рантайм-оверрайд цели ИК-стрипа с целью «скрипт» (`NlaIkTarget::Runtime`):
/// вес гоняется к 1.0, пока оверрайд активен, и к 0.0 после снятия —
/// плавный захват/отвод вместо обреза. Тикает мир в update; запись с
/// `active == false && weight == 0` удаляется.
#[derive(Clone, Debug, PartialEq)]
pub struct NlaIkOverride {
    pub target: NlaIkTarget,
    /// Текущий вес вклада цели (0..1).
    pub weight: f32,
    /// Оверрайд задан геймплеем. Снятие (нода «вкл»=false, цель 0 или
    /// удалённая нода-цель) переводит в false — начинается отвод.
    pub active: bool,
}

impl NlaIkOverride {
    /// Новый активный оверрайд: вес с нуля — плавный захват.
    pub fn new(target: NlaIkTarget) -> Self {
        Self {
            target,
            weight: 0.0,
            active: true,
        }
    }
}

/// Стрип: контент на диапазоне кадров [start,end] общего таймлайна.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct NlaStrip {
    pub name: String,
    #[serde(default)]
    pub channel: NlaChannel,
    #[serde(default)]
    pub mode: NlaMode,
    #[serde(default)]
    pub kind: NlaKind,
    pub start: u32,
    pub end: u32,
    /// Множитель вклада (0..1+), с огибающей перемножается.
    #[serde(default = "default_weight", skip_serializing_if = "is_weight_one")]
    pub weight: f32,
    /// Ось дельты-вращения (channel=rot); ненормированная — оценка
    /// нормирует. Дефолт Y (качание головы/дрожь кисти вокруг вертикали).
    #[serde(default = "default_axis", skip_serializing_if = "is_axis_default")]
    pub axis: [f32; 3],
    /// kind=clip: имя клипа в библиотеке скина (биндинг по имени скелета,
    /// как у `.gean`). Канал кости внутри клипа берётся по channel стрипа.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub clip: String,
    /// kind=noise: параметры шума.
    #[serde(default, skip_serializing_if = "NlaNoise::is_default")]
    pub noise: NlaNoise,
    /// Огибающая влияния (множитель по t01 внутри стрипа).
    #[serde(default)]
    pub envelope: NlaEnvelope,
    /// kind=keys: инлайн-ключи. kind=ik (target=keys): ключи ЦЕЛИ —
    /// Vec3 в пространстве скелета по t01 внутри стрипа.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<NlaKey>,
    /// kind=ik: источник цели (дефолт — ключи стрипа).
    #[serde(default, skip_serializing_if = "NlaIkTarget::is_keys")]
    pub target: NlaIkTarget,
    /// kind=ik: полюс сустава в пространстве скелета; None — сохранить
    /// текущий изгиб цепи (дефолт).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pole: Option<[f32; 3]>,
    /// kind=ik: явные имена костей цепи [верх, сустав, конец]; None —
    /// подъём на два родителя от кости дорожки (авто; ломается на
    /// twist-костях — тогда задать явно).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain: Option<[String; 3]>,
    /// kind=aim: явные имена костей цепи (база→конец); None — подъём
    /// по родителям от кости дорожки до корня, кап `AIM_CHAIN_MAX`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aim_chain: Option<Vec<String>>,
    /// kind=aim: локальная ось «взгляда» концевого джойнта цепи.
    #[serde(default = "default_axis", skip_serializing_if = "is_axis_default")]
    pub aim_forward: [f32; 3],
}

/// Кап авто-цепи прицел-стрипа (подъём по родителям от кости дорожки).
pub const AIM_CHAIN_MAX: usize = 6;

/// Дорожка: контейнер стрипов под одну кость (solo/mute на дорожку).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct NlaLane {
    pub name: String,
    /// Имя кости (ноды скелета — как в `Skeleton::names`).
    pub bone: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub solo: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub mute: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub strips: Vec<NlaStrip>,
}

/// Ассет `.genla`: NLA-композиция поверх скелета.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct NlaAsset {
    #[serde(
        default = "default_version",
        skip_serializing_if = "is_version_current"
    )]
    pub version: u32,
    /// Имя скелета (`Skeleton::name`) — резолв клипов clip-стрипов идёт
    /// по библиотеке скина меша с этим скелетом.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub skeleton: String,
    #[serde(default = "default_fps")]
    pub fps: u32,
    /// Длина композиции в кадрах (таймлайн 0..length_frames).
    #[serde(default = "default_length")]
    pub length_frames: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lanes: Vec<NlaLane>,
}

impl NlaAsset {
    /// Каноническая запись .genla (byte-stable диффы в git, как у .ges/.gecv).
    pub fn to_genla_string(&self) -> Result<String, serde_yaml_ng::Error> {
        serde_yaml_ng::to_string(self)
    }

    pub fn from_genla_str(s: &str) -> Result<Self, serde_yaml_ng::Error> {
        serde_yaml_ng::from_str(s)
    }

    /// Пустая композиция для «Создать NLA-композицию» в браузере.
    pub fn new_empty() -> Self {
        Self {
            version: GENLA_VERSION,
            skeleton: String::new(),
            fps: default_fps(),
            length_frames: default_length(),
            lanes: Vec::new(),
        }
    }

    /// Есть ли хоть один solo на дорожках (гасит несолированное).
    pub fn any_solo(&self) -> bool {
        self.lanes.iter().any(|l| l.solo)
    }
}

fn default_version() -> u32 {
    GENLA_VERSION
}
fn is_version_current(v: &u32) -> bool {
    *v == GENLA_VERSION
}
fn default_fps() -> u32 {
    24
}
fn default_length() -> u32 {
    100
}
fn default_weight() -> f32 {
    1.0
}
fn is_weight_one(v: &f32) -> bool {
    *v == 1.0
}
fn default_axis() -> [f32; 3] {
    [0.0, 1.0, 0.0]
}
fn is_axis_default(a: &[f32; 3]) -> bool {
    *a == [0.0, 1.0, 0.0]
}
fn is_false(v: &bool) -> bool {
    !*v
}
fn default_noise_seed() -> u32 {
    1
}
fn default_noise_freq() -> f32 {
    4.0
}
fn default_noise_oct() -> u32 {
    3
}
fn default_noise_amp() -> f32 {
    10.0
}
fn is_zero_f32(v: &f32) -> bool {
    *v == 0.0
}

// ─── Огибающие влияния ────────────────────────────────────────────────────

/// ss(x) = x²(3−2x) — smoothstep-шаблон огибающих (порт формул макета).
fn ss(x: f32) -> f32 {
    x * x * (3.0 - 2.0 * x)
}

impl EnvelopePreset {
    /// Множитель влияния в точке t01 ∈ [0,1] внутри стрипа.
    pub fn eval(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Flat => 1.0,
            Self::Smooth => {
                if t < 0.15 {
                    ss(t / 0.15)
                } else if t > 0.85 {
                    ss((1.0 - t) / 0.15)
                } else {
                    1.0
                }
            }
            Self::Decay => {
                if t < 0.2 {
                    ss(t / 0.2)
                } else {
                    1.0 - (t - 0.2) / 0.8
                }
            }
            Self::Ramp => t,
            Self::Hold => {
                if t < 0.75 {
                    1.0
                } else {
                    ss((1.0 - t) / 0.25)
                }
            }
            Self::Pulse => (std::f32::consts::PI * t).sin(),
        }
    }
}

impl NlaEnvelope {
    /// Множитель влияния в t01: пресет или кусочно-линейные ключи.
    pub fn eval(&self, t: f32) -> f32 {
        match self {
            Self::Preset { preset } => preset.eval(t),
            Self::Keys { keys } => eval_key_pairs(keys, t),
        }
    }
}

/// Кусочно-линейная интерполяция (t01, value); вне крайних ключей — кламп.
fn eval_key_pairs(keys: &[(f32, f32)], t: f32) -> f32 {
    if keys.is_empty() {
        return 1.0;
    }
    if t <= keys[0].0 {
        return keys[0].1;
    }
    let last = keys[keys.len() - 1];
    if t >= last.0 {
        return last.1;
    }
    for w in keys.windows(2) {
        let (t0, v0) = w[0];
        let (t1, v1) = w[1];
        if t >= t0 && t <= t1 {
            let u = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
            return v0 + (v1 - v0) * u;
        }
    }
    last.1
}

// ─── Процедурный шум (порт ihash/vnoise/fbm из макета таймлайна) ──────────

/// Целочисленный микс (те же константы, что и ihash ниже) — для производных
/// сидов по осям: шум channel=loc должен быть независим по x/y/z.
fn imix(x: u32) -> u32 {
    let mut x = x ^ 0x9e37_79b9;
    x = x.wrapping_mul(x ^ (x >> 15)).wrapping_mul(0x85eb_ca6b);
    x = x.wrapping_mul(x ^ (x >> 13)).wrapping_mul(0xc2b2_ae35);
    x ^ (x >> 16)
}

/// Хэш в [0,1] — детерминирован, без состояния.
fn ihash(x: u32) -> f32 {
    imix(x) as f32 / 4294967295.0
}

/// Value-noise в [-1,1] по целочисленным ячейкам t с плавным ss-переходом.
/// Арифметика ячеек — i32 с обёртыванием (Math.imul оригинала макета).
fn vnoise(t: f32, seed: u32) -> f32 {
    let i = t.floor();
    let f = t - i;
    let u = ss(f);
    let seed = seed as i32;
    let cell = |n: i32| -> f32 {
        ihash(n.wrapping_mul(1619).wrapping_add(seed.wrapping_mul(7919)) as u32)
    };
    let a = cell(i as i32);
    let b = cell(i as i32 + 1);
    (a * (1.0 - u) + b * u) * 2.0 - 1.0
}

/// fBm-набор октав; нормирован по сумме амплитуд (всегда в [-1,1]).
fn fbm(t: f32, seed: u32, oct: u32) -> f32 {
    let mut v = 0.0;
    let mut amp = 0.5;
    let mut fr = 1.0;
    let mut n = 0.0;
    for o in 0..oct.max(1) {
        v += amp * vnoise(t * fr, seed.wrapping_add(o * 131));
        n += amp;
        amp *= 0.5;
        fr *= 2.0;
    }
    if n > 0.0 {
        v / n
    } else {
        0.0
    }
}

/// Шумовая выборка стрипа: t01 внутри стрипа, freq — «пиков» на длину.
pub fn noise_sample(t01: f32, seed: u32, freq: f32, oct: u32) -> f32 {
    fbm(t01 * freq, seed, oct)
}

/// Производный сид оси для channel=loc (x = сам сид).
pub fn axis_seed(seed: u32, axis: usize) -> u32 {
    match axis {
        0 => seed,
        1 => imix(seed),
        _ => imix(imix(seed)),
    }
}

/// Скалярный контент стрипа для превью кривых (окно «НЛА»): rot — угол в
/// градусах, loc — длина вектора; БЕЗ веса и огибающей (вызывающий
/// домножает). Clip-стрипы дают None — их форма без скина неизвестна,
/// рисуется плоской полосой.
pub fn strip_scalar_content(strip: &NlaStrip, u: f32) -> Option<f32> {
    match strip.kind {
        NlaKind::Keys => match strip.channel {
            NlaChannel::Rot => {
                let keys: Vec<(f32, f32)> = strip
                    .keys
                    .iter()
                    .filter_map(|k| match k.1 {
                        NlaKeyValue::Scalar(s) => Some((k.0, s)),
                        NlaKeyValue::Vec3(_) => None,
                    })
                    .collect();
                interp_scalar_keys(&keys, u)
            }
            NlaChannel::Loc => {
                let keys: Vec<(f32, Vec3)> = strip
                    .keys
                    .iter()
                    .filter_map(|k| match k.1 {
                        NlaKeyValue::Vec3(v) => Some((k.0, Vec3::from(v))),
                        NlaKeyValue::Scalar(_) => None,
                    })
                    .collect();
                interp_vec3_keys(&keys, u).map(|v| v.length())
            }
        },
        NlaKind::Noise => Some(
            noise_sample(u, strip.noise.seed, strip.noise.freq, strip.noise.oct) * strip.noise.amp,
        ),
        NlaKind::Clip | NlaKind::Ik | NlaKind::Aim => None,
    }
}

// ─── Оценка стека ─────────────────────────────────────────────────────────

use crate::anim::{
    Channel, ChannelTarget, ChannelValues, Clip, Interpolation, LocalTransform, Skeleton,
};
use glam::{Quat, Vec3};

/// Резолв контента clip-стрипов: скелет (rest как база дельт) и клипы скина.
/// `bone_speeds` — скорости костей м/с для скоростного гейта шума
/// (порог смотрит по имени кости); None/отсутствующее имя = кость неподвижна.
pub struct NlaEvalContext<'a> {
    pub skeleton: &'a Skeleton,
    pub clips: &'a [Clip],
    pub bone_speeds: Option<&'a std::collections::HashMap<String, f32>>,
    /// Резолвер рантайм-целей ИК-стрипов (`World`/`Entity`/`Pin` → точка в
    /// пространстве скелета; зовёт мир, знающий трансформы инстансов и
    /// захваченные пины). Первый аргумент — имя стрипа (пин живёт в мировой
    /// мапе по имени стрипа). None — такие ИК-стрипы пропускаются (тесты,
    /// Σ-превью, оценка без мира).
    pub ik_target: Option<&'a dyn Fn(&str, &NlaIkTarget) -> Option<Vec3>>,
    /// Рантайм-оверрайды целей (`NlaIkTarget::Runtime` по имени стрипа;
    /// пишет геймплей, тикает мир, читает `apply_ik_strips`). Вес
    /// оверрайда множит вклад стрипа (плавный захват/отвод). None/
    /// отсутствующее имя — ИК-стрип с целью «скрипт» пропускается.
    pub ik_overrides: Option<&'a std::collections::HashMap<String, NlaIkOverride>>,
}

impl<'a> NlaEvalContext<'a> {
    /// Контекст без гейта и рантайм-целей (тесты, Σ-превью).
    pub fn new(skeleton: &'a Skeleton, clips: &'a [Clip]) -> Self {
        Self {
            skeleton,
            clips,
            bone_speeds: None,
            ik_target: None,
            ik_overrides: None,
        }
    }

    /// Множитель скоростного гейта шума: ss(|v|/v_ref), 0 при v_ref = 0
    /// означает «гейт выключен» — тогда 1.
    fn speed_gate(&self, bone: &str, speed_ref: f32) -> f32 {
        if speed_ref <= 0.0 {
            return 1.0;
        }
        let v = self
            .bone_speeds
            .and_then(|m| m.get(bone))
            .copied()
            .unwrap_or(0.0);
        ss((v.abs() / speed_ref).clamp(0.0, 1.0))
    }
}

/// Дельта к базовой позе кости: локация (юниты) или поворот (кватернион-дельта).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum NlaDelta {
    Loc(Vec3),
    Rot(Quat),
}

impl NlaAsset {
    /// Дорожки одной кости в порядке оценки (как следуют в lanes).
    pub fn lanes_of_bone(&self, bone: &str) -> Vec<&NlaLane> {
        self.lanes.iter().filter(|l| l.bone == bone).collect()
    }

    /// Оценить стек кости+канала на кадре: дельта к уже оценённой позе
    /// (None — ни один стрип не дал вклада). Стрипы дорожек идут в порядке
    /// lanes; REP перезаписывает бегущее значение, ADD/SUB прибавляют
    /// `content·weight·envelope` (для поворота — пост-мультипликативно).
    pub fn evaluate_bone(
        &self,
        bone: &str,
        channel: NlaChannel,
        frame: f32,
        ctx: &NlaEvalContext,
    ) -> Option<NlaDelta> {
        let lanes = self.lanes_of_bone(bone);
        if lanes.is_empty() {
            return None;
        }
        let solo_active = lanes.iter().any(|l| l.solo);
        let mut loc = Vec3::ZERO;
        let mut rot = Quat::IDENTITY;
        let mut has = false;
        for lane in lanes {
            if lane.mute || (solo_active && !lane.solo) {
                continue;
            }
            for strip in &lane.strips {
                if strip.channel != channel || strip.end <= strip.start {
                    continue;
                }
                if matches!(strip.kind, NlaKind::Ik | NlaKind::Aim) {
                    continue; // ИК/прицел — отдельными проходами ниже
                }
                if frame < strip.start as f32 || frame > strip.end as f32 {
                    continue;
                }
                let u = (frame - strip.start as f32) / (strip.end - strip.start) as f32;
                let w = strip.weight * strip.envelope.eval(u);
                if w == 0.0 {
                    continue;
                }
                match channel {
                    NlaChannel::Loc => {
                        let Some(v) = strip_loc_content(strip, u, w, bone, ctx) else {
                            continue;
                        };
                        match strip.mode {
                            NlaMode::Rep => loc = v,
                            NlaMode::Add => loc += v,
                            NlaMode::Sub => loc -= v,
                        }
                        has = true;
                    }
                    NlaChannel::Rot => {
                        let Some(q) = strip_rot_content(strip, u, w, bone, ctx) else {
                            continue;
                        };
                        match strip.mode {
                            NlaMode::Rep => rot = q,
                            NlaMode::Add => rot = rot * q,
                            NlaMode::Sub => rot = rot * q.conjugate(),
                        }
                        has = true;
                    }
                }
            }
        }
        if !has {
            return None;
        }
        Some(match channel {
            NlaChannel::Loc => NlaDelta::Loc(loc),
            NlaChannel::Rot => NlaDelta::Rot(rot.normalize()),
        })
    }
}

/// Применить композицию к позе: дельты Loc/Rot по дорожкам, затем ИК-
/// стрипы, затем прицел-стрипы (позиционирование конечностей, потом
/// ориентация цепей поверх).
pub fn apply_to_pose(
    asset: &NlaAsset,
    pose: &mut [LocalTransform],
    frame: f32,
    ctx: &NlaEvalContext,
) {
    for lane in &asset.lanes {
        let Some(joint) = ctx.skeleton.joint_index_of(&lane.bone) else {
            continue;
        };
        if joint >= pose.len() {
            continue;
        }
        if let Some(NlaDelta::Loc(d)) = asset.evaluate_bone(&lane.bone, NlaChannel::Loc, frame, ctx)
        {
            pose[joint].t += d;
        }
        if let Some(NlaDelta::Rot(q)) = asset.evaluate_bone(&lane.bone, NlaChannel::Rot, frame, ctx)
        {
            // Нормализация после ADD/SUB: сумма малых дельт не должна
            // дрейфовать по длине кватерниона (заметка из макета).
            pose[joint].r = (pose[joint].r * q).normalize();
        }
    }
    apply_ik_strips(asset, pose, frame, ctx);
    apply_aim_strips(asset, pose, frame, ctx);
}

/// Второй проход `apply_to_pose`: ИК-стрипы. Solo/mute дорожки — как у
/// дельт (per-bone). Цель — ключи стрипа (пространство скелета) или
/// рантайм-резолвер контекста; цепь — явно из `chain` стрипа или подъёмом
/// на два родителя от кости дорожки. Вес = `weight·envelope`; несколько
/// ИК-стрипов на одну цепь решаются по порядку дорожек (поздний работает
/// поверх уже исправленной позы).
fn apply_ik_strips(
    asset: &NlaAsset,
    pose: &mut [LocalTransform],
    frame: f32,
    ctx: &NlaEvalContext,
) {
    for lane in &asset.lanes {
        if lane.mute || (asset.lanes_of_bone(&lane.bone).iter().any(|l| l.solo) && !lane.solo) {
            continue;
        }
        let Some(end) = ctx.skeleton.joint_index_of(&lane.bone) else {
            continue;
        };
        if end >= pose.len() {
            continue;
        }
        for strip in &lane.strips {
            if strip.kind != NlaKind::Ik || strip.end <= strip.start {
                continue;
            }
            if frame < strip.start as f32 || frame > strip.end as f32 {
                continue;
            }
            let u = (frame - strip.start as f32) / (strip.end - strip.start) as f32;
            // Эффективная цель и её фейд-вес (рантайм-оверрайд «скрипт»).
            let Some((eff, ovr_w)) = effective_target(strip, ctx) else {
                continue;
            };
            let w = strip.weight * strip.envelope.eval(u) * ovr_w;
            if w <= 1e-3 {
                continue;
            }
            let Some(target) = ik_target_of(eff, strip, u, ctx) else {
                continue;
            };
            let Some(chain) = ik_chain_of(strip, end, ctx.skeleton) else {
                continue;
            };
            if (chain[2] as usize) >= pose.len() {
                continue;
            }
            crate::pose_mod::two_bone_ik(
                pose,
                ctx.skeleton,
                &chain,
                target,
                strip.pole.map(Vec3::from),
                w,
            );
        }
    }
}

/// Эффективная цель стрипа и множитель веса: `Runtime` подменяется
/// рантайм-оверрайдом (по имени стрипа) — вместе с его фейд-весом;
/// оверрайда нет — None (стрип пропускается).
fn effective_target<'t>(
    strip: &'t NlaStrip,
    ctx: &NlaEvalContext<'t>,
) -> Option<(&'t NlaIkTarget, f32)> {
    match &strip.target {
        NlaIkTarget::Runtime => {
            let o = ctx.ik_overrides?.get(&strip.name)?;
            Some((&o.target, o.weight))
        }
        t => Some((t, 1.0)),
    }
}

/// Цель ИК-стрипа: интерполяция Vec3-ключей стрипа (t01) или
/// рантайм-резолвер контекста (`World`/`Entity`/`Pin` уже в пространстве
/// скелета).
fn ik_target_of(eff: &NlaIkTarget, strip: &NlaStrip, u: f32, ctx: &NlaEvalContext) -> Option<Vec3> {
    match eff {
        NlaIkTarget::Keys => {
            let keys: Vec<(f32, Vec3)> = strip
                .keys
                .iter()
                .filter_map(|k| match k.1 {
                    NlaKeyValue::Vec3(v) => Some((k.0, Vec3::from(v))),
                    NlaKeyValue::Scalar(_) => None,
                })
                .collect();
            interp_vec3_keys(&keys, u)
        }
        t => ctx.ik_target.and_then(|r| r(&strip.name, t)),
    }
}

/// Цепь ИК [верх, сустав, конец]: явные имена стрипа или подъём по
/// родителям от кости дорожки. Индексы должны расти — скелет в
/// топологическом порядке (родитель раньше ребёнка), иначе None.
fn ik_chain_of(strip: &NlaStrip, end: usize, skeleton: &Skeleton) -> Option<[u16; 3]> {
    let [hip, knee, end] = match &strip.chain {
        Some(names) => [
            skeleton.joint_index_of(&names[0])?,
            skeleton.joint_index_of(&names[1])?,
            skeleton.joint_index_of(&names[2])?,
        ],
        None => {
            let knee = skeleton.parents.get(end).copied().filter(|&p| p >= 0)?;
            let hip = skeleton
                .parents
                .get(knee as usize)
                .copied()
                .filter(|&p| p >= 0)?;
            [hip as usize, knee as usize, end]
        }
    };
    if hip < knee && knee < end && end < skeleton.num_joints() {
        Some([hip as u16, knee as u16, end as u16])
    } else {
        None
    }
}

/// Третий проход `apply_to_pose`: прицел-стрипы. Цепь (база→конец)
/// разворачивается к цели (`aim_chain` — порт AimModifier): цель — общие
/// keys/world/entity/скрипт (с фейд-весом оверрайда), «пин» не
/// поддерживается и пропускается. Solo/mute/вес/окно — как у ИК.
fn apply_aim_strips(
    asset: &NlaAsset,
    pose: &mut [LocalTransform],
    frame: f32,
    ctx: &NlaEvalContext,
) {
    for lane in &asset.lanes {
        if lane.mute || (asset.lanes_of_bone(&lane.bone).iter().any(|l| l.solo) && !lane.solo) {
            continue;
        }
        let Some(end) = ctx.skeleton.joint_index_of(&lane.bone) else {
            continue;
        };
        if end >= pose.len() {
            continue;
        }
        for strip in &lane.strips {
            if strip.kind != NlaKind::Aim || strip.end <= strip.start {
                continue;
            }
            if frame < strip.start as f32 || frame > strip.end as f32 {
                continue;
            }
            let Some((eff, ovr_w)) = effective_target(strip, ctx) else {
                continue;
            };
            // Пин — FeetLock-семантика конечности, для прицела не имеет
            // смысла; скрипт-оверрайд на «пин» — тоже пропуск.
            if matches!(eff, NlaIkTarget::Pin { .. }) {
                continue;
            }
            let u = (frame - strip.start as f32) / (strip.end - strip.start) as f32;
            let w = strip.weight * strip.envelope.eval(u) * ovr_w;
            if w <= 1e-3 {
                continue;
            }
            let Some(target) = ik_target_of(eff, strip, u, ctx) else {
                continue;
            };
            let Some(chain) = aim_chain_of(strip, end, ctx.skeleton) else {
                continue;
            };
            if chain.iter().any(|&j| j as usize >= pose.len()) {
                continue;
            }
            crate::pose_mod::aim_chain(
                pose,
                ctx.skeleton,
                &chain,
                Vec3::from(strip.aim_forward),
                target,
                w,
            );
        }
    }
}

/// Цепь прицел-стрипа: явные имена (`aim_chain`, база→конец) или подъём
/// по родителям от кости дорожки до корня (кап `AIM_CHAIN_MAX`).
fn aim_chain_of(strip: &NlaStrip, end: usize, skeleton: &Skeleton) -> Option<Vec<u16>> {
    let mut chain: Vec<u16> = match &strip.aim_chain {
        Some(names) => {
            let idx: Option<Vec<usize>> =
                names.iter().map(|n| skeleton.joint_index_of(n)).collect();
            idx?.into_iter().map(|j| j as u16).collect()
        }
        None => {
            let mut v = vec![end as u16];
            let mut cur = end;
            while v.len() < AIM_CHAIN_MAX {
                let Some(&p) = skeleton.parents.get(cur) else {
                    break;
                };
                if p < 0 {
                    break;
                }
                v.push(p as u16);
                cur = p as usize;
            }
            v.reverse();
            v
        }
    };
    chain.retain(|&j| (j as usize) < skeleton.num_joints());
    if chain.is_empty() {
        None
    } else {
        Some(chain)
    }
}

/// Запечь композицию в клип (экспорт «💾 .gean» из окна «НЛА»): по кадрам
/// оценивается вся поза (`apply_to_pose` — дельты + ИК вторым проходом)
/// поверх бинд-позы скелета; по каждому джойнту пишутся каналы
/// Translation/Rotation (Linear, ключ на каждый кадр). База — rest: бейк
/// фиксирует результат поверх бинд-позы, позу контроллера рантайма мы не
/// знаем (в .genla это слой поверх слоёв объекта, в .gean — самодостаточный
/// клип). Шум со скоростным гейтом печётся двухпроходно: сначала позы без
/// гейта → скорости костей дорожек (макс. |Δt|·fps между соседними
/// кадрами), затем повторная оценка с `bone_speeds` — иначе гейт с
/// неподвижной базой дал бы 0 и запёк бы шум как тишину. ИК-цели
/// World/Entity/Pin — через поданный резолвер (точка в пространстве
/// скелета; World при identity-инстансе берётся как есть, Entity резолвит
/// мир, Pin — из поданной мапы пинов); None у резолвера = стрип пропущен,
/// как в рантайме. Цель «скрипт» при бейке не оверрайдится
/// (ik_overrides = None) — стрип пропущен, как в рантайме без оверрайда.
pub fn bake_clip(
    clip_name: &str,
    asset: &NlaAsset,
    skeleton: &Skeleton,
    clips: &[Clip],
    ik_resolver: Option<&dyn Fn(&str, &NlaIkTarget) -> Option<Vec3>>,
) -> Result<Clip, String> {
    let n = skeleton.num_joints();
    if n == 0 || n > u16::MAX as usize {
        return Err(format!("bake: некорректное число джойнтов {n}"));
    }
    let frames_n = asset.length_frames.max(1) as usize;
    let fps = asset.fps.max(1) as f32;
    let eval_frame = |frame: f32, speeds: Option<&std::collections::HashMap<String, f32>>| {
        let mut pose = skeleton.rest_local.clone();
        let ctx = NlaEvalContext {
            skeleton,
            clips,
            bone_speeds: speeds,
            ik_target: ik_resolver,
            ik_overrides: None,
        };
        apply_to_pose(asset, &mut pose, frame, &ctx);
        pose
    };
    let needs_speeds = asset.lanes.iter().any(|l| {
        !l.mute
            && l.strips
                .iter()
                .any(|s| s.kind == NlaKind::Noise && s.noise.speed_ref > 0.0)
    });
    let poses: Vec<Vec<LocalTransform>> = if needs_speeds {
        let pass1: Vec<Vec<LocalTransform>> =
            (0..frames_n).map(|f| eval_frame(f as f32, None)).collect();
        let mut speeds = std::collections::HashMap::new();
        for lane in &asset.lanes {
            let Some(j) = skeleton.joint_index_of(&lane.bone) else {
                continue;
            };
            let mut v = 0.0f32;
            for w in pass1.windows(2) {
                v = v.max((w[1][j].t - w[0][j].t).length() * fps);
            }
            speeds.insert(lane.bone.clone(), v);
        }
        (0..frames_n)
            .map(|f| eval_frame(f as f32, Some(&speeds)))
            .collect()
    } else {
        (0..frames_n).map(|f| eval_frame(f as f32, None)).collect()
    };
    let times: Vec<f32> = (0..frames_n).map(|f| f as f32 / fps).collect();
    let mut channels = Vec::with_capacity(n * 2);
    for j in 0..n {
        channels.push(Channel {
            joint: j as u16,
            target: ChannelTarget::Translation,
            interp: Interpolation::Linear,
            times: times.clone(),
            values: ChannelValues::Vec3(poses.iter().map(|p| p[j].t).collect()),
        });
        channels.push(Channel {
            joint: j as u16,
            target: ChannelTarget::Rotation,
            interp: Interpolation::Linear,
            times: times.clone(),
            values: ChannelValues::Quat(poses.iter().map(|p| p[j].r).collect()),
        });
    }
    Ok(Clip {
        name: clip_name.to_string(),
        duration: frames_n as f32 / fps,
        channels,
        events: Vec::new(),
        root_motion: false,
        sync_group: None,
        curves: Vec::new(),
    })
}

/// Вклад стрипа локации с уже применённым весом·огибающей (дельта, юниты).
fn strip_loc_content(
    strip: &NlaStrip,
    u: f32,
    w: f32,
    bone: &str,
    ctx: &NlaEvalContext,
) -> Option<Vec3> {
    match strip.kind {
        NlaKind::Keys => {
            let keys: Vec<(f32, Vec3)> = strip
                .keys
                .iter()
                .filter_map(|k| match k.1 {
                    NlaKeyValue::Vec3(v) => Some((k.0, Vec3::from(v))),
                    NlaKeyValue::Scalar(_) => None,
                })
                .collect();
            interp_vec3_keys(&keys, u).map(|v| v * w)
        }
        NlaKind::Noise => {
            let gate = ctx.speed_gate(bone, strip.noise.speed_ref);
            Some(Vec3::new(
                noise_sample(
                    u,
                    axis_seed(strip.noise.seed, 0),
                    strip.noise.freq,
                    strip.noise.oct,
                ) * strip.noise.amp
                    * gate
                    * w,
                noise_sample(
                    u,
                    axis_seed(strip.noise.seed, 1),
                    strip.noise.freq,
                    strip.noise.oct,
                ) * strip.noise.amp
                    * gate
                    * w,
                noise_sample(
                    u,
                    axis_seed(strip.noise.seed, 2),
                    strip.noise.freq,
                    strip.noise.oct,
                ) * strip.noise.amp
                    * gate
                    * w,
            ))
        }
        NlaKind::Clip => {
            let (v, rest) = clip_joint_sample(strip, u, bone, ctx)?;
            let delta = v.t - rest.t;
            // REP подставляет абсолютную локальную позу из клипа, ADD/SUB —
            // дельту относительно rest (Unity-конвенция аддитивных клипов).
            Some(if strip.mode == NlaMode::Rep {
                v.t * w
            } else {
                delta * w
            })
        }
        NlaKind::Ik | NlaKind::Aim => None,
    }
}

/// Вклад стрипа поворота с весом·огибающей: кватернион-дельта (не нормирован).
fn strip_rot_content(
    strip: &NlaStrip,
    u: f32,
    w: f32,
    bone: &str,
    ctx: &NlaEvalContext,
) -> Option<Quat> {
    let axis = |deg: f32| -> Quat {
        let a = Vec3::from(strip.axis);
        let a = if a.length_squared() > 1e-8 {
            a.normalize()
        } else {
            Vec3::Y
        };
        Quat::from_axis_angle(a, deg.to_radians())
    };
    match strip.kind {
        NlaKind::Keys => {
            let keys: Vec<(f32, f32)> = strip
                .keys
                .iter()
                .filter_map(|k| match k.1 {
                    NlaKeyValue::Scalar(s) => Some((k.0, s)),
                    NlaKeyValue::Vec3(_) => None,
                })
                .collect();
            interp_scalar_keys(&keys, u).map(|deg| axis(deg * w))
        }
        NlaKind::Noise => {
            let gate = ctx.speed_gate(bone, strip.noise.speed_ref);
            Some(axis(
                noise_sample(u, strip.noise.seed, strip.noise.freq, strip.noise.oct)
                    * strip.noise.amp
                    * gate
                    * w,
            ))
        }
        NlaKind::Clip => {
            let (v, rest) = clip_joint_sample(strip, u, bone, ctx)?;
            if strip.mode == NlaMode::Rep {
                // Вес как доля slerp к идентити: частичный override.
                Some(Quat::slerp(Quat::IDENTITY, v.r, w.clamp(0.0, 1.0)))
            } else {
                let delta = rest.r.conjugate() * v.r;
                Some(Quat::slerp(
                    Quat::IDENTITY,
                    delta.normalize(),
                    w.clamp(0.0, 1.0),
                ))
            }
        }
        NlaKind::Ik | NlaKind::Aim => None,
    }
}

/// Сэмпл клипа clip-стрипа: поза скелета-реста с наложенными каналами
/// клипа в момент u·duration; возвращает (сэмпл, rest) кости lane.
fn clip_joint_sample<'a>(
    strip: &NlaStrip,
    u: f32,
    bone: &str,
    ctx: &NlaEvalContext<'a>,
) -> Option<(LocalTransform, &'a LocalTransform)> {
    let clip = ctx.clips.iter().find(|c| c.name == strip.clip)?;
    let joint = ctx.skeleton.joint_index_of(bone)?;
    let mut scratch = ctx.skeleton.rest_local.to_vec();
    clip.sample(u * clip.duration, &mut scratch);
    Some((scratch[joint], &ctx.skeleton.rest_local[joint]))
}

fn interp_scalar_keys(keys: &[(f32, f32)], u: f32) -> Option<f32> {
    if keys.is_empty() {
        return None;
    }
    Some(eval_key_pairs(keys, u))
}

fn interp_vec3_keys(keys: &[(f32, Vec3)], u: f32) -> Option<Vec3> {
    if keys.is_empty() {
        return None;
    }
    if u <= keys[0].0 {
        return Some(keys[0].1);
    }
    let last = keys[keys.len() - 1];
    if u >= last.0 {
        return Some(last.1);
    }
    for w in keys.windows(2) {
        let (t0, v0) = w[0];
        let (t1, v1) = w[1];
        if u >= t0 && u <= t1 {
            let k = if t1 > t0 { (u - t0) / (t1 - t0) } else { 0.0 };
            return Some(v0 + (v1 - v0) * k);
        }
    }
    Some(last.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::{Channel, ChannelTarget, ChannelValues, Interpolation};
    use glam::{vec3, Mat4};

    fn test_skeleton() -> Skeleton {
        Skeleton {
            name: "test".into(),
            parents: vec![-1, 0],
            names: vec!["root".into(), "hand.L".into()],
            rest_local: vec![
                LocalTransform {
                    t: vec3(0.0, 0.0, 0.0),
                    r: Quat::IDENTITY,
                    s: vec3(1.0, 1.0, 1.0),
                },
                LocalTransform {
                    t: vec3(1.0, 0.0, 0.0),
                    r: Quat::IDENTITY,
                    s: vec3(1.0, 1.0, 1.0),
                },
            ],
            inverse_binds: vec![Mat4::IDENTITY; 2],
        }
    }

    fn ctx<'a>(skel: &'a Skeleton, clips: &'a [Clip]) -> NlaEvalContext<'a> {
        NlaEvalContext::new(skel, clips)
    }

    fn strip(name: &str, mode: NlaMode, channel: NlaChannel, kind: NlaKind) -> NlaStrip {
        NlaStrip {
            name: name.into(),
            channel,
            mode,
            kind,
            start: 0,
            end: 10,
            weight: 1.0,
            axis: [0.0, 1.0, 0.0],
            clip: String::new(),
            noise: NlaNoise::default(),
            envelope: NlaEnvelope::default(),
            keys: Vec::new(),
            target: NlaIkTarget::Keys,
            pole: None,
            chain: None,
            aim_chain: None,
            aim_forward: [0.0, 1.0, 0.0],
        }
    }

    fn rot_keys_strip(name: &str, mode: NlaMode, deg: f32) -> NlaStrip {
        NlaStrip {
            keys: vec![
                NlaKey(0.0, NlaKeyValue::Scalar(0.0)),
                NlaKey(1.0, NlaKeyValue::Scalar(deg)),
            ],
            ..strip(name, mode, NlaChannel::Rot, NlaKind::Keys)
        }
    }

    fn one_lane_asset(lanes: Vec<NlaLane>) -> NlaAsset {
        NlaAsset {
            lanes,
            ..NlaAsset::new_empty()
        }
    }

    fn lane(name: &str, strips: Vec<NlaStrip>) -> NlaLane {
        NlaLane {
            name: name.into(),
            bone: "hand.L".into(),
            solo: false,
            mute: false,
            strips,
        }
    }

    fn quat_angle_deg(q: Quat) -> f32 {
        2.0 * q.normalize().w.acos().to_degrees()
    }

    fn sample_clip(name: &str, joint: u16, target: ChannelTarget, v: ChannelValues) -> Clip {
        Clip {
            name: name.into(),
            duration: 1.0,
            channels: vec![Channel {
                joint,
                target,
                interp: Interpolation::Linear,
                times: vec![0.0, 1.0],
                values: v,
            }],
            events: Vec::new(),
            root_motion: false,
            sync_group: None,
            curves: Vec::new(),
        }
    }

    /// Цепочка из трёх джойнтов (hip→knee→foot) для ИК-тестов.
    fn chain3_skeleton() -> Skeleton {
        Skeleton {
            name: "chain".into(),
            parents: vec![-1, 0, 1],
            names: vec!["hip".into(), "knee".into(), "foot".into()],
            rest_local: vec![
                LocalTransform {
                    t: vec3(0.0, 0.0, 0.0),
                    r: Quat::IDENTITY,
                    s: vec3(1.0, 1.0, 1.0),
                },
                LocalTransform {
                    t: vec3(1.0, 0.0, 0.0),
                    r: Quat::IDENTITY,
                    s: vec3(1.0, 1.0, 1.0),
                },
                LocalTransform {
                    t: vec3(1.0, 0.0, 0.0),
                    r: Quat::IDENTITY,
                    s: vec3(1.0, 1.0, 1.0),
                },
            ],
            inverse_binds: vec![Mat4::IDENTITY; 3],
        }
    }

    /// Мировая позиция джойнта в позе (FK по parents, скейл из rest).
    fn world_pos(skel: &Skeleton, pose: &[LocalTransform], j: usize) -> Vec3 {
        let mut chain = Vec::new();
        let mut cur = Some(j as i32);
        while let Some(c) = cur.filter(|&c| c >= 0) {
            chain.push(c as usize);
            cur = Some(skel.parents[c as usize]);
        }
        let mut m = Mat4::IDENTITY;
        for &i in chain.iter().rev() {
            let lt = &pose[i];
            m *= Mat4::from_scale_rotation_translation(lt.s, lt.r, lt.t);
        }
        m.transform_point3(Vec3::ZERO)
    }

    fn channel_vec3(clip: &Clip, joint: usize, target: ChannelTarget) -> Vec<Vec3> {
        let c = clip
            .channels
            .iter()
            .find(|c| c.joint as usize == joint && c.target == target)
            .unwrap_or_else(|| panic!("канал {joint}/{target:?}"));
        match &c.values {
            ChannelValues::Vec3(v) => v.clone(),
            other => panic!("{other:?}"),
        }
    }

    fn channel_quat(clip: &Clip, joint: usize, target: ChannelTarget) -> Vec<Quat> {
        let c = clip
            .channels
            .iter()
            .find(|c| c.joint as usize == joint && c.target == target)
            .unwrap_or_else(|| panic!("канал {joint}/{target:?}"));
        match &c.values {
            ChannelValues::Quat(v) => v.clone(),
            other => panic!("{other:?}"),
        }
    }

    /// Поза кадра, собранная из каналов клипа (скейл — из rest скелета).
    fn pose_at(clip: &Clip, skel: &Skeleton, frame: usize) -> Vec<LocalTransform> {
        (0..skel.num_joints())
            .map(|j| LocalTransform {
                t: channel_vec3(clip, j, ChannelTarget::Translation)[frame],
                r: channel_quat(clip, j, ChannelTarget::Rotation)[frame],
                s: skel.rest_local[j].s,
            })
            .collect()
    }

    #[test]
    fn bake_clip_matches_apply_to_pose() {
        let skel = test_skeleton();
        let asset = one_lane_asset(vec![lane(
            "l",
            vec![rot_keys_strip("r", NlaMode::Add, 90.0)],
        )]);
        let clip = bake_clip("baked", &asset, &skel, &[], None).unwrap();
        assert_eq!(clip.channels.len(), 4, "2 джойнта × (T+R)");
        assert!((clip.duration - 100.0 / 24.0).abs() < 1e-6);
        // Кадр 5 (u=0.5 по стрипу 0..10) — 45°; бейк равен прямой оценке.
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &ctx(&skel, &[]));
        let q = channel_quat(&clip, 1, ChannelTarget::Rotation)[5];
        assert!(
            q.dot(pose[1].r).abs() > 1.0 - 1e-5,
            "бейк ≠ apply_to_pose: {q:?} vs {}",
            pose[1].r
        );
        assert!(
            (quat_angle_deg(q) - 45.0).abs() < 1e-2,
            "половина пути 0→90°"
        );
        // Джойнт 0 без дорожек — rest по всем кадрам.
        assert!(channel_vec3(&clip, 0, ChannelTarget::Translation)
            .iter()
            .all(|&t| t == Vec3::ZERO));
    }

    #[test]
    fn bake_clip_ik_keys_reaches_target() {
        let skel = chain3_skeleton();
        let target = vec3(0.5, 1.2, 0.0);
        let ik = NlaStrip {
            kind: NlaKind::Ik,
            keys: vec![
                NlaKey(0.0, NlaKeyValue::Vec3(target.to_array())),
                NlaKey(1.0, NlaKeyValue::Vec3(target.to_array())),
            ],
            ..strip("grab", NlaMode::Add, NlaChannel::Rot, NlaKind::Ik)
        };
        let mut l = lane("l", vec![ik]);
        l.bone = "foot".into();
        let asset = one_lane_asset(vec![l]);
        let clip = bake_clip("baked", &asset, &skel, &[], None).unwrap();
        for f in [0usize, 5, 10] {
            let pose = pose_at(&clip, &skel, f);
            let p = world_pos(&skel, &pose, 2);
            assert!(
                (p - target).length() < 1e-3,
                "кадр {f}: конец цепи {p} не у цели {target}"
            );
        }
    }

    #[test]
    fn bake_clip_ik_entity_without_resolver_stays_rest() {
        let skel = chain3_skeleton();
        let ik = NlaStrip {
            kind: NlaKind::Ik,
            target: NlaIkTarget::Entity {
                node: "prop".into(),
                offset: [0.5, 1.2, 0.0],
            },
            ..strip("grab", NlaMode::Add, NlaChannel::Rot, NlaKind::Ik)
        };
        let mut l = lane("l", vec![ik]);
        l.bone = "foot".into();
        let asset = one_lane_asset(vec![l]);
        let clip = bake_clip("baked", &asset, &skel, &[], None).unwrap();
        let pose = pose_at(&clip, &skel, 5);
        let rest = world_pos(&skel, &skel.rest_local, 2);
        assert!(
            (world_pos(&skel, &pose, 2) - rest).length() < 1e-5,
            "цель Entity без резолвера: цепь должна остаться в rest"
        );
    }

    #[test]
    fn bake_clip_speed_gate_two_pass() {
        // Неподвижная база: гейт ss(0)=0 — шум запекается как тишина.
        let n = NlaStrip {
            noise: NlaNoise {
                seed: 3,
                freq: 2.0,
                oct: 2,
                amp: 30.0,
                speed_ref: 1.0,
            },
            ..strip("jitter", NlaMode::Add, NlaChannel::Rot, NlaKind::Noise)
        };
        let asset = one_lane_asset(vec![lane("l", vec![n.clone()])]);
        let skel = test_skeleton();
        let clip = bake_clip("baked", &asset, &skel, &[], None).unwrap();
        assert_eq!(pose_at(&clip, &skel, 5)[1].r, Quat::IDENTITY);

        // Движение (loc-ключи той же кости) открывает гейт — шум проявляется.
        let loc = NlaStrip {
            kind: NlaKind::Keys,
            channel: NlaChannel::Loc,
            keys: vec![
                NlaKey(0.0, NlaKeyValue::Vec3([0.0; 3])),
                NlaKey(1.0, NlaKeyValue::Vec3([1.0, 0.0, 0.0])),
            ],
            ..strip("move", NlaMode::Add, NlaChannel::Loc, NlaKind::Keys)
        };
        let asset = one_lane_asset(vec![lane("l", vec![n, loc])]);
        let clip = bake_clip("baked", &asset, &skel, &[], None).unwrap();
        assert_ne!(
            pose_at(&clip, &skel, 5)[1].r,
            Quat::IDENTITY,
            "двухпроходный бейк: скорость с pass1 открыла гейт"
        );
    }

    #[test]
    fn envelope_preset_values() {
        use EnvelopePreset::*;
        assert_eq!(Flat.eval(0.37), 1.0);
        assert_eq!(Smooth.eval(0.0), 0.0);
        assert_eq!(Smooth.eval(0.5), 1.0);
        assert_eq!(Smooth.eval(1.0), 0.0);
        assert!((Decay.eval(0.2) - 1.0).abs() < 1e-6);
        assert!((Decay.eval(1.0) - 0.0).abs() < 1e-6);
        assert!((Ramp.eval(0.25) - 0.25).abs() < 1e-6);
        assert_eq!(Hold.eval(0.7), 1.0);
        assert!((Hold.eval(1.0) - 0.0).abs() < 1e-6);
        assert!((Pulse.eval(0.5) - 1.0).abs() < 1e-6);
        assert!(Pulse.eval(0.0).abs() < 1e-6);
        // За пределами [0,1] — кламп (не выстреливает за диапазон).
        assert_eq!(Ramp.eval(2.0), 1.0);
        assert_eq!(Ramp.eval(-1.0), 0.0);
    }

    #[test]
    fn envelope_keys_piecewise() {
        let e = NlaEnvelope::Keys {
            keys: vec![(0.0, 0.0), (0.5, 1.0), (1.0, 0.25)],
        };
        assert!((e.eval(0.25) - 0.5).abs() < 1e-6);
        assert!((e.eval(0.75) - 0.625).abs() < 1e-6);
        assert_eq!(e.eval(1.5), 0.25, "за крайним ключом — кламп");
        assert_eq!(e.eval(-0.5), 0.0);
    }

    #[test]
    fn noise_deterministic_bounded_axis_independent() {
        let a = noise_sample(0.37, 7, 4.0, 3);
        let b = noise_sample(0.37, 7, 4.0, 3);
        assert_eq!(a, b, "seed-stable");
        assert!(a.abs() <= 1.0 + 1e-6);
        assert!(axis_seed(7, 0) != axis_seed(7, 1));
        assert!(axis_seed(7, 1) != axis_seed(7, 2));
        // Разные сиды дают разные кривые.
        assert_ne!(noise_sample(0.41, 7, 4.0, 3), noise_sample(0.41, 8, 4.0, 3));
    }

    #[test]
    fn stack_add_accumulates_rot() {
        let asset = one_lane_asset(vec![lane(
            "l",
            vec![
                rot_keys_strip("a", NlaMode::Add, 10.0),
                rot_keys_strip("b", NlaMode::Add, 20.0),
            ],
        )]);
        let skel = test_skeleton();
        let d = asset
            .evaluate_bone("hand.L", NlaChannel::Rot, 5.0, &ctx(&skel, &[]))
            .unwrap();
        match d {
            NlaDelta::Rot(q) => {
                // Ключи 0→10° и 0→20° на середине дают 5°+10° = 15°.
                assert!((quat_angle_deg(q) - 15.0).abs() < 1e-3, "5°+10° = 15°");
            }
            other => panic!("ожидалась rot-дельта: {other:?}"),
        }
    }

    #[test]
    fn stack_rep_overrides_and_sub_subtracts() {
        // REP стрип выше гасит нижележащий ADD.
        let asset = one_lane_asset(vec![
            lane("base", vec![rot_keys_strip("a", NlaMode::Add, 10.0)]),
            lane("ovr", vec![rot_keys_strip("b", NlaMode::Rep, 25.0)]),
        ]);
        let skel = test_skeleton();
        let d = asset
            .evaluate_bone("hand.L", NlaChannel::Rot, 5.0, &ctx(&skel, &[]))
            .unwrap();
        match d {
            // REP 0→25° на середине перезаписывает ADD 0→10°: остаётся 12.5°.
            NlaDelta::Rot(q) => assert!((quat_angle_deg(q) - 12.5).abs() < 1e-3),
            other => panic!("{other:?}"),
        }
        // SUB вычитает из бегущего: 15° − 5° = 10°.
        let asset = one_lane_asset(vec![lane(
            "l",
            vec![
                rot_keys_strip("a", NlaMode::Add, 30.0),
                rot_keys_strip("b", NlaMode::Sub, 10.0),
            ],
        )]);
        let d = asset
            .evaluate_bone("hand.L", NlaChannel::Rot, 5.0, &ctx(&skel, &[]))
            .unwrap();
        match d {
            NlaDelta::Rot(q) => assert!((quat_angle_deg(q) - 10.0).abs() < 1e-3),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn stack_solo_and_mute() {
        // solo на второй дорожке гасит первую.
        let mut l2 = lane("ovr", vec![rot_keys_strip("b", NlaMode::Add, 5.0)]);
        l2.solo = true;
        let asset = one_lane_asset(vec![
            lane("base", vec![rot_keys_strip("a", NlaMode::Add, 30.0)]),
            l2,
        ]);
        let skel = test_skeleton();
        let d = asset
            .evaluate_bone("hand.L", NlaChannel::Rot, 5.0, &ctx(&skel, &[]))
            .unwrap();
        match d {
            // solo-дорожка 0→5° на середине — без вклада заглушенной 30°.
            NlaDelta::Rot(q) => assert!((quat_angle_deg(q) - 2.5).abs() < 1e-3),
            other => panic!("{other:?}"),
        }
        // mute единственной дорожки — нет вклада вовсе.
        let mut m = lane("base", vec![rot_keys_strip("a", NlaMode::Add, 30.0)]);
        m.mute = true;
        let asset = one_lane_asset(vec![m]);
        assert!(asset
            .evaluate_bone("hand.L", NlaChannel::Rot, 5.0, &ctx(&skel, &[]))
            .is_none());
    }

    #[test]
    fn stack_frame_outside_range_no_contrib() {
        let asset = one_lane_asset(vec![lane(
            "l",
            vec![NlaStrip {
                start: 20,
                end: 30,
                ..rot_keys_strip("a", NlaMode::Add, 10.0)
            }],
        )]);
        let skel = test_skeleton();
        assert!(asset
            .evaluate_bone("hand.L", NlaChannel::Rot, 5.0, &ctx(&skel, &[]))
            .is_none());
        assert!(asset
            .evaluate_bone("hand.L", NlaChannel::Rot, 25.0, &ctx(&skel, &[]))
            .is_some());
    }

    #[test]
    fn loc_keys_add() {
        let s = NlaStrip {
            keys: vec![
                NlaKey(0.0, NlaKeyValue::Vec3([0.0, 0.0, 0.0])),
                NlaKey(1.0, NlaKeyValue::Vec3([1.0, 2.0, 3.0])),
            ],
            ..strip("mv", NlaMode::Add, NlaChannel::Loc, NlaKind::Keys)
        };
        let asset = one_lane_asset(vec![lane("l", vec![s])]);
        let skel = test_skeleton();
        let d = asset
            .evaluate_bone("hand.L", NlaChannel::Loc, 5.0, &ctx(&skel, &[]))
            .unwrap();
        match d {
            NlaDelta::Loc(v) => assert!((v - vec3(0.5, 1.0, 1.5)).length() < 1e-5),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn clip_rep_absolute_and_add_delta() {
        // Клип ставит кость в t=(5,2,0); rest кости — (1,0,0).
        let clips = vec![sample_clip(
            "pose",
            1,
            ChannelTarget::Translation,
            ChannelValues::Vec3(vec![vec3(5.0, 2.0, 0.0), vec3(5.0, 2.0, 0.0)]),
        )];
        let skel = test_skeleton();
        let rep = NlaStrip {
            clip: "pose".into(),
            ..strip("c", NlaMode::Rep, NlaChannel::Loc, NlaKind::Clip)
        };
        let asset = one_lane_asset(vec![lane("l", vec![rep])]);
        match asset
            .evaluate_bone("hand.L", NlaChannel::Loc, 5.0, &ctx(&skel, &clips))
            .unwrap()
        {
            NlaDelta::Loc(v) => assert!((v - vec3(5.0, 2.0, 0.0)).length() < 1e-5),
            other => panic!("{other:?}"),
        }
        let add = NlaStrip {
            clip: "pose".into(),
            ..strip("c", NlaMode::Add, NlaChannel::Loc, NlaKind::Clip)
        };
        let asset = one_lane_asset(vec![lane("l", vec![add])]);
        match asset
            .evaluate_bone("hand.L", NlaChannel::Loc, 5.0, &ctx(&skel, &clips))
            .unwrap()
        {
            // ADD = клип − rest = (4,2,0) (Unity-конвенция аддитивных клипов).
            NlaDelta::Loc(v) => assert!((v - vec3(4.0, 2.0, 0.0)).length() < 1e-5),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn clip_rot_add_delta_from_rest() {
        // Клип поворачивает кость на 90° вокруг Y; rest — единичный.
        let q90 = Quat::from_axis_angle(Vec3::Y, 90f32.to_radians());
        let clips = vec![sample_clip(
            "turn",
            1,
            ChannelTarget::Rotation,
            ChannelValues::Quat(vec![q90, q90]),
        )];
        let skel = test_skeleton();
        let add = NlaStrip {
            clip: "turn".into(),
            ..strip("c", NlaMode::Add, NlaChannel::Rot, NlaKind::Clip)
        };
        let asset = one_lane_asset(vec![lane("l", vec![add])]);
        match asset
            .evaluate_bone("hand.L", NlaChannel::Rot, 5.0, &ctx(&skel, &clips))
            .unwrap()
        {
            NlaDelta::Rot(q) => assert!((quat_angle_deg(q) - 90.0).abs() < 1e-3),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn apply_to_pose_changes_and_normalizes() {
        let n = NlaStrip {
            noise: NlaNoise {
                seed: 3,
                freq: 2.0,
                oct: 2,
                amp: 15.0,
                speed_ref: 0.0,
            },
            ..strip("jitter", NlaMode::Add, NlaChannel::Rot, NlaKind::Noise)
        };
        let asset = one_lane_asset(vec![lane("l", vec![n])]);
        let skel = test_skeleton();
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 3.0, &ctx(&skel, &[]));
        assert_ne!(pose[1].r, Quat::IDENTITY, "поза изменилась");
        assert!(
            (pose[1].r.length() - 1.0).abs() < 1e-5,
            "кватернион нормирован после шумового ADD"
        );
    }

    #[test]
    fn noise_speed_gate_scales_with_bone_speed() {
        // Гейт: неподвижная кость гасит шум, |v| ≥ v_ref — полная амплитуда.
        let n = NlaStrip {
            noise: NlaNoise {
                seed: 3,
                freq: 2.0,
                oct: 2,
                amp: 15.0,
                speed_ref: 2.0,
            },
            ..strip("jitter", NlaMode::Add, NlaChannel::Rot, NlaKind::Noise)
        };
        let asset = one_lane_asset(vec![lane("l", vec![n])]);
        let skel = test_skeleton();
        let mut speeds = std::collections::HashMap::new();
        // v = 0 → ss(0) = 0: шума нет.
        {
            let mut c = ctx(&skel, &[]);
            c.bone_speeds = Some(&speeds);
            match asset.evaluate_bone("hand.L", NlaChannel::Rot, 5.0, &c) {
                Some(NlaDelta::Rot(q)) => {
                    assert!(quat_angle_deg(q) < 1e-3, "гейт на месте: {q:?}")
                }
                None => {}
                other => panic!("ожидалась rot-дельта нулевого шума: {other:?}"),
            }
        }
        // v = v_ref → ss(1) = 1: полная амплитуда.
        speeds.insert("hand.L".to_string(), 2.0);
        let d = asset
            .evaluate_bone("hand.L", NlaChannel::Rot, 5.0, &{
                let mut c = ctx(&skel, &[]);
                c.bone_speeds = Some(&speeds);
                c
            })
            .expect("на полной скорости шум звучит");
        match d {
            NlaDelta::Rot(q) => assert!(quat_angle_deg(q) > 0.1, "гейт открыт"),
            other => panic!("{other:?}"),
        }
    }

    fn full_asset() -> NlaAsset {
        NlaAsset {
            version: GENLA_VERSION,
            skeleton: "fox".into(),
            fps: 30,
            length_frames: 120,
            lanes: vec![
                NlaLane {
                    name: "base".into(),
                    bone: "hand.L".into(),
                    solo: false,
                    mute: false,
                    strips: vec![
                        NlaStrip {
                            name: "walk".into(),
                            channel: NlaChannel::Loc,
                            mode: NlaMode::Add,
                            kind: NlaKind::Clip,
                            start: 0,
                            end: 40,
                            weight: 1.0,
                            axis: [0.0, 1.0, 0.0],
                            clip: "Walk".into(),
                            noise: NlaNoise::default(),
                            envelope: NlaEnvelope::Preset {
                                preset: EnvelopePreset::Smooth,
                            },
                            keys: Vec::new(),
                            target: NlaIkTarget::Keys,
                            pole: None,
                            chain: None,
                            aim_chain: None,
                            aim_forward: [0.0, 1.0, 0.0],
                        },
                        NlaStrip {
                            name: "tremble".into(),
                            channel: NlaChannel::Rot,
                            mode: NlaMode::Add,
                            kind: NlaKind::Noise,
                            start: 20,
                            end: 90,
                            weight: 0.8,
                            axis: [1.0, 0.0, 0.0],
                            clip: String::new(),
                            noise: NlaNoise {
                                seed: 7,
                                freq: 6.0,
                                oct: 2,
                                amp: 5.0,
                                speed_ref: 0.0,
                            },
                            envelope: NlaEnvelope::Preset {
                                preset: EnvelopePreset::Decay,
                            },
                            keys: Vec::new(),
                            target: NlaIkTarget::Keys,
                            pole: None,
                            chain: None,
                            aim_chain: None,
                            aim_forward: [0.0, 1.0, 0.0],
                        },
                    ],
                },
                NlaLane {
                    name: "fix".into(),
                    bone: "hand.L".into(),
                    solo: true,
                    mute: false,
                    strips: vec![NlaStrip {
                        name: "correct".into(),
                        channel: NlaChannel::Rot,
                        mode: NlaMode::Sub,
                        kind: NlaKind::Keys,
                        start: 40,
                        end: 70,
                        weight: 0.5,
                        axis: [0.0, 0.0, 1.0],
                        clip: String::new(),
                        noise: NlaNoise::default(),
                        envelope: NlaEnvelope::Keys {
                            keys: vec![(0.0, 0.0), (0.5, 1.0), (1.0, 0.25)],
                        },
                        keys: vec![
                            NlaKey(0.0, NlaKeyValue::Scalar(0.0)),
                            NlaKey(1.0, NlaKeyValue::Scalar(12.5)),
                            NlaKey(0.5, NlaKeyValue::Vec3([1.0, 2.0, 3.0])),
                        ],
                        target: NlaIkTarget::Keys,
                        pole: None,
                        chain: None,
                        aim_chain: None,
                        aim_forward: [0.0, 1.0, 0.0],
                    }],
                },
            ],
        }
    }

    #[test]
    fn genla_round_trip_full() {
        let a = full_asset();
        let s = a.to_genla_string().unwrap();
        let b = NlaAsset::from_genla_str(&s).unwrap();
        assert_eq!(a, b);
        // Якоря канонической записи: строковые имена enum'ов.
        assert!(s.contains("kind: clip"), "clip-стрип: {s}");
        assert!(s.contains("kind: noise"), "noise-стрип: {s}");
        assert!(s.contains("kind: keys"), "keys-стрип: {s}");
        assert!(s.contains("preset: decay"), "envelope-пресет: {s}");
        assert!(s.contains("solo: true"), "solo флага: {s}");
    }

    #[test]
    fn genla_round_trip_empty_omits_defaults() {
        let a = NlaAsset::new_empty();
        let s = a.to_genla_string().unwrap();
        let b = NlaAsset::from_genla_str(&s).unwrap();
        assert_eq!(a, b);
        // Дефолты не мусорят файл: версия/вес/ось/шум опущены.
        assert!(!s.contains("version"), "версия дефолтна: {s}");
        assert!(!s.contains("weight"), "вес дефолтен: {s}");
        assert!(!s.contains("noise"), "шум дефолтен: {s}");
        assert!(!s.contains("lanes"), "дорожек нет: {s}");
    }

    #[test]
    fn genla_untagged_key_value_round_trip() {
        // Scalar читается как число, Vec3 — как последовательность.
        let keys = vec![
            NlaKey(0.0, NlaKeyValue::Scalar(3.5)),
            NlaKey(1.0, NlaKeyValue::Vec3([0.5, 1.0, 2.0])),
        ];
        let a = NlaAsset {
            lanes: vec![NlaLane {
                name: "k".into(),
                bone: "b".into(),
                solo: false,
                mute: false,
                strips: vec![NlaStrip {
                    name: "s".into(),
                    channel: NlaChannel::Loc,
                    mode: NlaMode::Add,
                    kind: NlaKind::Keys,
                    start: 0,
                    end: 10,
                    weight: 1.0,
                    axis: [0.0, 1.0, 0.0],
                    clip: String::new(),
                    noise: NlaNoise::default(),
                    envelope: NlaEnvelope::default(),
                    keys,
                    target: NlaIkTarget::Keys,
                    pole: None,
                    chain: None,
                    aim_chain: None,
                    aim_forward: [0.0, 1.0, 0.0],
                }],
            }],
            ..NlaAsset::new_empty()
        };
        let s = a.to_genla_string().unwrap();
        let b = NlaAsset::from_genla_str(&s).unwrap();
        assert_eq!(a, b);
        match b.lanes[0].strips[0].keys[1].1 {
            NlaKeyValue::Vec3(v) => assert_eq!(v, [0.5, 1.0, 2.0]),
            ref other => panic!("Vec3 потерялся: {other:?}"),
        }
    }

    #[test]
    fn genla_any_solo() {
        let mut a = NlaAsset::new_empty();
        assert!(!a.any_solo());
        a.lanes.push(NlaLane {
            name: "l".into(),
            bone: "b".into(),
            solo: true,
            mute: false,
            strips: Vec::new(),
        });
        assert!(a.any_solo());
    }

    // ─── ИК-стрипы ──────────────────────────────────────────────────────

    /// Цепь ноги: hip в нуле, кости по 1 вниз (-Y) — как в pose_mod-тестах.
    fn ik_skeleton() -> Skeleton {
        let t = |v: [f32; 3]| LocalTransform {
            s: Vec3::ONE,
            r: Quat::IDENTITY,
            t: Vec3::from(v),
        };
        Skeleton {
            name: "leg".into(),
            parents: vec![-1, 0, 1],
            names: vec!["hip".into(), "knee".into(), "foot".into()],
            rest_local: vec![t([0.0; 3]), t([0.0, -1.0, 0.0]), t([0.0, -1.0, 0.0])],
            inverse_binds: vec![Mat4::IDENTITY; 3],
        }
    }

    /// ИК-стрип на дорожку «foot» с постоянной ключевой целью.
    fn ik_strip(target: [f32; 3]) -> NlaStrip {
        NlaStrip {
            name: "ik".into(),
            channel: NlaChannel::Loc, // ИК канал не использует
            mode: NlaMode::Rep,
            kind: NlaKind::Ik,
            start: 0,
            end: 10,
            weight: 1.0,
            axis: [0.0, 1.0, 0.0],
            clip: String::new(),
            noise: NlaNoise::default(),
            envelope: NlaEnvelope::default(),
            keys: vec![
                NlaKey(0.0, NlaKeyValue::Vec3(target)),
                NlaKey(1.0, NlaKeyValue::Vec3(target)),
            ],
            target: NlaIkTarget::Keys,
            pole: None,
            chain: None,
            aim_chain: None,
            aim_forward: [0.0, 1.0, 0.0],
        }
    }

    fn ik_lane(strips: Vec<NlaStrip>) -> NlaLane {
        NlaLane {
            name: "ik".into(),
            bone: "foot".into(),
            solo: false,
            mute: false,
            strips,
        }
    }

    fn foot_world(pose: &[LocalTransform], skel: &Skeleton) -> Vec3 {
        skel.model_pose(pose)[2].w_axis.truncate()
    }

    const FOOT_REST: Vec3 = Vec3::new(0.0, -2.0, 0.0);

    #[test]
    fn ik_reaches_key_target() {
        let skel = ik_skeleton();
        let target = [1.0, -1.5, 0.0]; // d ≈ 1.80 < 2 — достижима
        let asset = one_lane_asset(vec![ik_lane(vec![ik_strip(target)])]);
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &ctx(&skel, &[]));
        let foot = foot_world(&pose, &skel);
        assert!(
            (foot - Vec3::from(target)).length() < 1e-3,
            "стопа должна встать в цель: {foot:?}"
        );
    }

    #[test]
    fn ik_partial_weight_lands_between() {
        let skel = ik_skeleton();
        let target = Vec3::from([1.0, -1.5, 0.0]);
        let mut s = ik_strip([1.0, -1.5, 0.0]);
        s.weight = 0.5;
        let asset = one_lane_asset(vec![ik_lane(vec![s])]);
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &ctx(&skel, &[]));
        let foot = foot_world(&pose, &skel);
        assert!(
            (foot - FOOT_REST).length() > 0.1,
            "полвеса: стопа сдвинулась: {foot:?}"
        );
        assert!(
            (foot - target).length() > 0.1,
            "полвеса: до цели не долетела: {foot:?}"
        );
    }

    #[test]
    fn ik_out_of_range_and_mute_noop() {
        let skel = ik_skeleton();
        // Вне диапазона кадров — поза не тронута.
        let mut s = ik_strip([1.0, -1.5, 0.0]);
        s.start = 20;
        s.end = 30;
        let asset = one_lane_asset(vec![ik_lane(vec![s])]);
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &ctx(&skel, &[]));
        assert_eq!(foot_world(&pose, &skel), FOOT_REST);
        // Замьюченная дорожка — тоже.
        let mut lane = ik_lane(vec![ik_strip([1.0, -1.5, 0.0])]);
        lane.mute = true;
        let asset = one_lane_asset(vec![lane]);
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &ctx(&skel, &[]));
        assert_eq!(foot_world(&pose, &skel), FOOT_REST);
    }

    #[test]
    fn ik_entity_target_via_resolver() {
        let skel = ik_skeleton();
        let target = Vec3::from([1.0, -1.5, 0.0]);
        let mut s = ik_strip([0.0; 3]);
        s.keys = Vec::new();
        s.target = NlaIkTarget::Entity {
            node: "goal".into(),
            offset: [0.0; 3],
        };
        let asset = one_lane_asset(vec![ik_lane(vec![s])]);
        // Без резолвера рантайм-цель пропускается (молча, без паники).
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &ctx(&skel, &[]));
        assert_eq!(foot_world(&pose, &skel), FOOT_REST);
        // С резолвером — цепь идёт в точку.
        let resolver = |_: &str, t: &NlaIkTarget| match t {
            NlaIkTarget::Entity { node, .. } if node == "goal" => Some(target),
            _ => None,
        };
        let mut c = ctx(&skel, &[]);
        c.ik_target = Some(&resolver);
        apply_to_pose(&asset, &mut pose, 5.0, &c);
        assert!((foot_world(&pose, &skel) - target).length() < 1e-3);
    }

    #[test]
    fn ik_explicit_chain_and_bad_chain() {
        let skel = ik_skeleton();
        let target = [1.0, -1.5, 0.0];
        // Явная цепь по именам — тот же результат, что авто по родителям.
        let mut s = ik_strip(target);
        s.chain = Some(["hip".into(), "knee".into(), "foot".into()]);
        let asset = one_lane_asset(vec![ik_lane(vec![s])]);
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &ctx(&skel, &[]));
        assert!((foot_world(&pose, &skel) - Vec3::from(target)).length() < 1e-3);
        // Неизвестное имя в цепи — стрип молча пропускается.
        let mut s = ik_strip(target);
        s.chain = Some(["hip".into(), "knee".into(), "no_such".into()]);
        let asset = one_lane_asset(vec![ik_lane(vec![s])]);
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &ctx(&skel, &[]));
        assert_eq!(foot_world(&pose, &skel), FOOT_REST);
    }

    #[test]
    fn ik_pole_bends_knee() {
        let skel = ik_skeleton();
        let mut s = ik_strip([0.0, -1.5, 0.0]);
        s.pole = Some([0.0, 0.0, 1.0]);
        let asset = one_lane_asset(vec![ik_lane(vec![s])]);
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &ctx(&skel, &[]));
        let knee = skel.model_pose(&pose)[1].w_axis.truncate();
        assert!(knee.z > 0.1, "колено выгибается к полюсу +Z: {knee:?}");
    }

    #[test]
    fn ik_strip_not_in_delta_channels() {
        // ИК-стрип не участвует в Loc/Rot-стеках (решается вторым проходом).
        let skel = ik_skeleton();
        let asset = one_lane_asset(vec![ik_lane(vec![ik_strip([1.0, -1.5, 0.0])])]);
        let c = ctx(&skel, &[]);
        assert!(asset
            .evaluate_bone("foot", NlaChannel::Loc, 5.0, &c)
            .is_none());
        assert!(asset
            .evaluate_bone("foot", NlaChannel::Rot, 5.0, &c)
            .is_none());
    }

    #[test]
    fn genla_round_trip_ik() {
        let mut with_pole = ik_strip([1.0, -1.5, 0.0]);
        with_pole.pole = Some([0.0, 0.0, 1.0]);
        with_pole.chain = Some(["hip".into(), "knee".into(), "foot".into()]);
        let mut entity = ik_strip([0.0; 3]);
        entity.keys = Vec::new();
        entity.target = NlaIkTarget::Entity {
            node: "goal".into(),
            offset: [0.0, 0.5, 0.0],
        };
        let world = NlaStrip {
            target: NlaIkTarget::World {
                point: [2.0, 0.0, 1.0],
            },
            ..ik_strip([0.0; 3])
        };
        let pin = NlaStrip {
            name: "пин".into(),
            target: NlaIkTarget::Pin { floor_offset: 0.05 },
            ..ik_strip([0.0; 3])
        };
        let runtime = NlaStrip {
            name: "скрипт".into(),
            target: NlaIkTarget::Runtime,
            ..ik_strip([0.0; 3])
        };
        let a = one_lane_asset(vec![ik_lane(vec![with_pole, entity, world, pin, runtime])]);
        let text = a.to_genla_string().unwrap();
        let b = NlaAsset::from_genla_str(&text).unwrap();
        assert_eq!(a, b);
        assert!(text.contains("kind: ik"), "якорь вида стрипа: {text}");
        assert!(text.contains("kind: entity"), "якорь цели-сущности: {text}");
        assert!(text.contains("kind: world"), "якорь цели-мира: {text}");
        assert!(text.contains("kind: pin"), "якорь цели-пина: {text}");
        assert!(text.contains("kind: runtime"), "якорь цели-скрипта: {text}");
        assert!(text.contains("pole:"), "полюс сериализуется: {text}");
        assert!(text.contains("chain:"), "цепь сериализуется: {text}");
        assert!(text.contains("floor_offset: 0.05"), "высота пина: {text}");
        // Дефолты ИК-полей не мусорят файл.
        let a = one_lane_asset(vec![ik_lane(vec![ik_strip([1.0, -1.5, 0.0])])]);
        let text = a.to_genla_string().unwrap();
        assert!(!text.contains("target:"), "цель-дефолт опущена: {text}");
        assert!(!text.contains("pole:"), "полюс-дефолт опущен: {text}");
        assert!(!text.contains("chain:"), "цепь-дефолт опущена: {text}");
        // floor_offset = 0 у пина опускается (дефолт).
        let pin0 = NlaStrip {
            name: "пин0".into(),
            target: NlaIkTarget::Pin { floor_offset: 0.0 },
            ..ik_strip([0.0; 3])
        };
        let a = one_lane_asset(vec![ik_lane(vec![pin0])]);
        let text = a.to_genla_string().unwrap();
        assert!(
            !text.contains("floor_offset"),
            "нулевая высота пина опущена: {text}"
        );
    }

    #[test]
    fn ik_runtime_target_uses_overrides() {
        let skel = ik_skeleton();
        let target = Vec3::from([1.0, -1.5, 0.0]);
        let mut s = ik_strip([1.0, -1.0, 0.0]);
        s.name = "скрипт".into();
        s.target = NlaIkTarget::Runtime;
        let asset = one_lane_asset(vec![ik_lane(vec![s])]);
        // Без оверрайдов — молча пропускается.
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &ctx(&skel, &[]));
        assert_eq!(foot_world(&pose, &skel), FOOT_REST);
        // Оверрайд-сущность резолвится колбеком (имя стрипа доходит).
        let resolver = |strip: &str, t: &NlaIkTarget| match (strip, t) {
            ("скрипт", NlaIkTarget::Entity { node, .. }) if node == "goal" => Some(target),
            _ => None,
        };
        let mut overrides = std::collections::HashMap::new();
        overrides.insert(
            "скрипт".to_string(),
            NlaIkOverride {
                target: NlaIkTarget::Entity {
                    node: "goal".into(),
                    offset: [0.0; 3],
                },
                weight: 1.0,
                active: true,
            },
        );
        let mut c = ctx(&skel, &[]);
        c.ik_target = Some(&resolver);
        c.ik_overrides = Some(&overrides);
        apply_to_pose(&asset, &mut pose, 5.0, &c);
        assert!((foot_world(&pose, &skel) - target).length() < 1e-3);
        // Фейд-вес оверрайда множит вклад: полвеса — между.
        overrides.get_mut("скрипт").unwrap().weight = 0.5;
        let mut c = ctx(&skel, &[]);
        c.ik_target = Some(&resolver);
        c.ik_overrides = Some(&overrides);
        let mut pose_half = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose_half, 5.0, &c);
        let foot = foot_world(&pose_half, &skel);
        assert!(
            (foot - FOOT_REST).length() > 0.1 && (foot - target).length() > 0.1,
            "полвеса оверрайда: {foot:?}"
        );
        // Оверрайд на «ключи» — цель из ключей стрипа.
        let mut pose = skel.rest_local.clone();
        let mut overrides = std::collections::HashMap::new();
        overrides.insert(
            "скрипт".to_string(),
            NlaIkOverride {
                target: NlaIkTarget::Keys,
                weight: 1.0,
                active: true,
            },
        );
        let mut c = ctx(&skel, &[]);
        c.ik_overrides = Some(&overrides);
        apply_to_pose(&asset, &mut pose, 5.0, &c);
        assert!(
            (foot_world(&pose, &skel) - Vec3::from([1.0, -1.0, 0.0])).length() < 1e-3,
            "оверрайд keys — цель из ключей стрипа"
        );
    }

    #[test]
    fn ik_pin_target_via_resolver() {
        // Пин — рантайм-цель: резолвер получает имя стрипа и отдаёт
        // захваченную мировую точку (мапу пинов держит мир).
        let skel = ik_skeleton();
        let pin_world = Vec3::new(0.4, -1.8, 0.0); // d ≈ 1.84 < 2 — достижим
        let s = ik_strip([0.0; 3]);
        let s = NlaStrip {
            keys: Vec::new(),
            target: NlaIkTarget::Pin { floor_offset: 0.1 },
            ..s
        };
        let asset = one_lane_asset(vec![ik_lane(vec![s])]);
        let resolver = |strip: &str, t: &NlaIkTarget| match (strip, t) {
            ("ik", NlaIkTarget::Pin { .. }) => Some(pin_world),
            _ => None,
        };
        let mut c = ctx(&skel, &[]);
        c.ik_target = Some(&resolver);
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &c);
        let foot = foot_world(&pose, &skel);
        assert!(
            (foot - pin_world).length() < 1e-3,
            "стопа {foot:?} встаёт в пин {pin_world:?}"
        );
        // Пина нет — стрип пропускается.
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &ctx(&skel, &[]));
        assert_eq!(foot_world(&pose, &skel), FOOT_REST);
    }

    // ─── Прицел-стрипы (aim) ────────────────────────────────────────────

    /// Позвоночник: root(0,0,0) → mid(0,1,0) → head(0,2,0).
    fn aim_skeleton() -> Skeleton {
        let t = |v: [f32; 3]| LocalTransform {
            s: Vec3::ONE,
            r: Quat::IDENTITY,
            t: Vec3::from(v),
        };
        Skeleton {
            name: "spine".into(),
            parents: vec![-1, 0, 1],
            names: vec!["root".into(), "mid".into(), "head".into()],
            rest_local: vec![t([0.0; 3]), t([0.0, 1.0, 0.0]), t([0.0, 1.0, 0.0])],
            inverse_binds: vec![Mat4::IDENTITY; 3],
        }
    }

    /// Прицел-стрип на дорожку «head» с постоянной ключевой целью.
    fn aim_strip(target: [f32; 3]) -> NlaStrip {
        NlaStrip {
            name: "взгляд".into(),
            channel: NlaChannel::Loc, // прицел канал не использует
            mode: NlaMode::Rep,
            kind: NlaKind::Aim,
            start: 0,
            end: 10,
            weight: 1.0,
            axis: [0.0, 1.0, 0.0],
            clip: String::new(),
            noise: NlaNoise::default(),
            envelope: NlaEnvelope::default(),
            keys: vec![
                NlaKey(0.0, NlaKeyValue::Vec3(target)),
                NlaKey(1.0, NlaKeyValue::Vec3(target)),
            ],
            target: NlaIkTarget::Keys,
            pole: None,
            chain: None,
            aim_chain: None,
            aim_forward: [0.0, 1.0, 0.0],
        }
    }

    fn aim_lane(strips: Vec<NlaStrip>) -> NlaLane {
        NlaLane {
            name: "взгляд".into(),
            bone: "head".into(),
            solo: false,
            mute: false,
            strips,
        }
    }

    /// Направление «взгляда» головы (мировая ось forward концевого джойнта).
    fn aim_dir(pose: &[LocalTransform], skel: &Skeleton) -> Vec3 {
        let m = skel.model_pose(pose)[2];
        (Quat::from_mat4(&m) * Vec3::Y).normalize()
    }

    #[test]
    fn aim_strip_rotates_chain_to_target() {
        let skel = aim_skeleton();
        let target = Vec3::from([1.0, 2.0, 0.0]);
        let asset = one_lane_asset(vec![aim_lane(vec![aim_strip([1.0, 2.0, 0.0])])]);
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &ctx(&skel, &[]));
        let dir_dst = target.normalize();
        let dir = aim_dir(&pose, &skel);
        assert!(
            (dir - dir_dst).length() < 1e-3,
            "цепь смотрит на цель: {dir:?} vs {dir_dst:?}"
        );
        // Поворот поделён по звеньям: база тоже довернута.
        assert_ne!(pose[0].r, Quat::IDENTITY, "доля поворота на базе цепи");
    }

    #[test]
    fn aim_partial_weight_between() {
        let skel = aim_skeleton();
        let dir_dst = Vec3::from([1.0, 2.0, 0.0]).normalize();
        let mut s = aim_strip([1.0, 2.0, 0.0]);
        s.weight = 0.5;
        let asset = one_lane_asset(vec![aim_lane(vec![s])]);
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &ctx(&skel, &[]));
        let dir = aim_dir(&pose, &skel);
        assert!(
            dir.dot(Vec3::Y) > 0.1 && dir.dot(dir_dst) < 0.999,
            "полвеса: между +Y и целью: {dir:?}"
        );
    }

    #[test]
    fn aim_explicit_chain_and_forward() {
        let skel = aim_skeleton();
        // Цепь из двух костей (mid→head), ось взгляда +X.
        let mut s = aim_strip([2.0, 2.0, 0.0]);
        s.aim_chain = Some(vec!["mid".into(), "head".into()]);
        s.aim_forward = [1.0, 0.0, 0.0];
        let asset = one_lane_asset(vec![aim_lane(vec![s])]);
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &ctx(&skel, &[]));
        // Pivot — mid (0,1,0); цель (2,2,0): ожидаемое направление (2,1,0).
        let dir_dst = Vec3::new(2.0, 1.0, 0.0).normalize();
        let m = skel.model_pose(&pose)[2];
        let dir = (Quat::from_mat4(&m) * Vec3::X).normalize();
        assert!(
            (dir - dir_dst).length() < 1e-3,
            "явная цепь и ось: {dir:?} vs {dir_dst:?}"
        );
        // База (root) вне явной цепи — не тронута.
        assert_eq!(pose[0].r, Quat::IDENTITY);
    }

    #[test]
    fn aim_out_of_range_and_pin_noop() {
        let skel = aim_skeleton();
        // Вне окна — поза не тронута.
        let mut s = aim_strip([1.0, 2.0, 0.0]);
        s.start = 20;
        s.end = 30;
        let asset = one_lane_asset(vec![aim_lane(vec![s])]);
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &ctx(&skel, &[]));
        assert_eq!(aim_dir(&pose, &skel), Vec3::Y);
        // Цель «пин» у прицела не поддерживается — пропуск.
        let mut s = aim_strip([0.0; 3]);
        s.keys = Vec::new();
        s.target = NlaIkTarget::Pin { floor_offset: 0.0 };
        let asset = one_lane_asset(vec![aim_lane(vec![s])]);
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &ctx(&skel, &[]));
        assert_eq!(aim_dir(&pose, &skel), Vec3::Y);
    }

    #[test]
    fn aim_runtime_override_via_fade() {
        let skel = aim_skeleton();
        let target = Vec3::from([1.0, 2.0, 0.0]);
        let dir_dst = target.normalize();
        let mut s = aim_strip([0.0; 3]);
        s.keys = Vec::new();
        s.name = "смотри".into();
        s.target = NlaIkTarget::Runtime;
        let asset = one_lane_asset(vec![aim_lane(vec![s])]);
        // Без оверрайда — молча пропускается.
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &ctx(&skel, &[]));
        assert_eq!(aim_dir(&pose, &skel), Vec3::Y);
        // Оверрайд-сущность (полный вес) — цепь смотрит на цель.
        let resolver = |_: &str, t: &NlaIkTarget| match t {
            NlaIkTarget::Entity { node, .. } if node == "goal" => Some(target),
            _ => None,
        };
        let mut overrides = std::collections::HashMap::new();
        overrides.insert(
            "смотри".to_string(),
            NlaIkOverride {
                target: NlaIkTarget::Entity {
                    node: "goal".into(),
                    offset: [0.0; 3],
                },
                weight: 1.0,
                active: true,
            },
        );
        let mut c = ctx(&skel, &[]);
        c.ik_target = Some(&resolver);
        c.ik_overrides = Some(&overrides);
        apply_to_pose(&asset, &mut pose, 5.0, &c);
        assert!((aim_dir(&pose, &skel) - dir_dst).length() < 1e-3);
    }

    #[test]
    fn genla_round_trip_aim() {
        let mut s = aim_strip([1.0, 2.0, 0.0]);
        s.aim_chain = Some(vec!["root".into(), "mid".into(), "head".into()]);
        s.aim_forward = [1.0, 0.0, 0.0];
        let a = one_lane_asset(vec![aim_lane(vec![s])]);
        let text = a.to_genla_string().unwrap();
        let b = NlaAsset::from_genla_str(&text).unwrap();
        assert_eq!(a, b);
        assert!(text.contains("kind: aim"), "якорь вида стрипа: {text}");
        assert!(text.contains("aim_chain:"), "явная цепь: {text}");
        assert!(text.contains("aim_forward:"), "ось взгляда: {text}");
        // Дефолты прицела не мусорят файл.
        let a = one_lane_asset(vec![aim_lane(vec![aim_strip([1.0, 2.0, 0.0])])]);
        let text = a.to_genla_string().unwrap();
        assert!(!text.contains("aim_chain"), "цепь-дефолт опущена: {text}");
        assert!(!text.contains("aim_forward"), "ось-дефолт опущена: {text}");
    }

    // ==== Robustness: граница доверия — парсер .genla и оценка ====

    /// Пустая строка — лояльный дефолт (все поли serde(default)): пустой
    /// файл = пустая композиция, не паника. Не-YAML мусор и файл,
    /// обрезанный посреди секции, — Err.
    #[test]
    fn genla_rejects_garbage_and_truncated_empty_means_default() {
        let empty = NlaAsset::from_genla_str("").expect("пустая строка = дефолт");
        assert_eq!(empty, NlaAsset::new_empty());
        assert!(
            NlaAsset::from_genla_str("not yaml at all::: [").is_err(),
            "мусор"
        );
        let truncated =
            "version: 4\nfps: 24\nlength_frames: 48\nlanes:\n  - name: x\n    bone: y\n    strips:\n      - name: z\n        kind: ke";
        assert!(
            NlaAsset::from_genla_str(truncated).is_err(),
            "обрезок: {truncated}"
        );
    }

    /// Неизвестный вид стрипа отклоняется десериализацией enum'а.
    #[test]
    fn genla_rejects_unknown_kind() {
        let text = "version: 4\nfps: 24\nlength_frames: 48\nlanes:\n  - name: x\n    bone: hand.L\n    strips:\n      - name: z\n        kind: warp\n        start: 0\n        end: 10\n";
        assert!(NlaAsset::from_genla_str(text).is_err(), "kind: warp");
    }

    /// Версия из будущего (99) грузится лояльно: serde игнорирует
    /// неизвестные поля, строгой проверки версии нет — поведение
    /// зафиксировано, round-trip версию сохраняет.
    #[test]
    fn genla_future_version_parses_and_round_trips() {
        let a = NlaAsset::from_genla_str("version: 99\nfps: 24\nlength_frames: 48\n")
            .expect("v99 грузится");
        assert_eq!(a.version, 99);
        let b = NlaAsset::from_genla_str(&a.to_genla_string().unwrap()).unwrap();
        assert_eq!(b.version, 99);
    }

    /// Циклические parents не зацикливают подъём цепей: прицел капает
    /// по AIM_CHAIN_MAX, ИК требует топологический порядок hip<knee<end
    /// и молча пропускается. Завершение теста — страж от зависания.
    #[test]
    fn cyclic_parents_chains_terminate() {
        let skel = Skeleton {
            name: "цикл".into(),
            parents: vec![1, 0], // 0 ↔ 1, корня нет
            names: vec!["a".into(), "b".into()],
            rest_local: vec![LocalTransform::default(); 2],
            inverse_binds: vec![Mat4::IDENTITY; 2],
        };
        let aim = strip("п", NlaMode::Rep, NlaChannel::Rot, NlaKind::Aim);
        let chain = aim_chain_of(&aim, 0, &skel).expect("цепь прицела");
        assert!(chain.len() <= AIM_CHAIN_MAX, "кап цепи: {chain:?}");
        let mut ik = strip("и", NlaMode::Rep, NlaChannel::Rot, NlaKind::Ik);
        ik.target = NlaIkTarget::World {
            point: [1.0, 0.0, 0.0],
        };
        let asset = one_lane_asset(vec![NlaLane {
            name: "l".into(),
            bone: "a".into(),
            solo: false,
            mute: false,
            strips: vec![ik],
        }]);
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &ctx(&skel, &[]));
        assert_eq!(pose, skel.rest_local, "ИК без валидной цепи — no-op");
    }

    /// NaN-ключи не паникуют. shortcut: NaN течёт в позу канала стрипа
    /// (самплер ключей/кватернионная нормализация ввод не санитизируют) —
    /// санитайзер добавлять на импорте ассета, если пайплайн начнёт давать
    /// битые файлы; до тех пор вред ограничен затронутым джойнтом.
    #[test]
    fn nan_keys_do_not_panic() {
        let mut s = rot_keys_strip("n", NlaMode::Rep, 90.0);
        s.keys = vec![
            NlaKey(0.0, NlaKeyValue::Scalar(0.0)),
            NlaKey(1.0, NlaKeyValue::Scalar(f32::NAN)),
        ];
        let asset = one_lane_asset(vec![lane("l", vec![s])]);
        let skel = test_skeleton();
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 0.5, &ctx(&skel, &[]));
        assert!(pose[1].r.x.is_nan(), "зафиксировано: NaN в канале «кончик»");
    }

    /// Стрип нулевой длины (start == end) не делит на ноль и не даёт
    /// вклада (гард `end <= start` общий для всех видов стрипов).
    #[test]
    fn zero_length_strip_is_noop() {
        let mut s = rot_keys_strip("z", NlaMode::Rep, 90.0);
        s.start = 5;
        s.end = 5;
        let asset = one_lane_asset(vec![lane("l", vec![s])]);
        let skel = test_skeleton();
        let mut pose = skel.rest_local.clone();
        apply_to_pose(&asset, &mut pose, 5.0, &ctx(&skel, &[]));
        assert_eq!(pose, skel.rest_local);
    }

    /// fps: 0 и пустой монтаж не роняют бейк: fps клампится max(1),
    /// пустые дорожки пекут константный rest.
    #[test]
    fn fps_zero_and_empty_asset_bake_ok() {
        let skel = test_skeleton();
        let mut a = NlaAsset::new_empty();
        a.fps = 0;
        let clip = bake_clip("пусто", &a, &skel, &[], None).expect("бейк fps=0");
        assert!(clip.duration.is_finite() && clip.duration > 0.0);
        let clip =
            bake_clip("пусто", &NlaAsset::new_empty(), &skel, &[], None).expect("бейк пустого");
        assert_eq!(clip.channels.len(), skel.num_joints() * 2);
        let ChannelValues::Vec3(t0) = &clip.channels[0].values else {
            panic!("translation — vec3")
        };
        assert!(
            t0.iter().all(|&v| v == skel.rest_local[0].t),
            "константный rest: {t0:?}"
        );
    }
}
