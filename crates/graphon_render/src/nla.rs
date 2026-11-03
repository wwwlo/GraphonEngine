//! NLA-композиция `.genla`: дорожки (lanes) со стрипами под кости.
//!
//! Двухуровневая модель в духе Blender NLA / Maya Anim Layers: дорожка —
//! контейнер под одну кость (solo/mute, несколько стрипов подряд), стрип —
//! контент на диапазоне кадров (ссылка на клип библиотеки скина, инлайн-
//! ключи или процедурный шум) с режимом наложения на бегущее значение:
//! REP перезаписывает, ADD/SUB прибавляют `content·weight·envelope`.
//! Канал rot — angle-axis дельта: ось хранится в стрипе, контент даёт угол.
//!
//! Файл и есть рантайм (как `.gecv`/`.ges`): каноническая запись —
//! [`NlaAsset::to_genla_string`], оценка стека — в [`NlaEvalContext`] /
//! `evaluate_*` ниже. Биндинг к скелету — по имени (как у `.gean`).

use serde::{Deserialize, Serialize};

/// Текущая версия формата `.genla`.
pub const GENLA_VERSION: u32 = 1;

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
    Preset {
        preset: EnvelopePreset,
    },
    Keys {
        keys: Vec<(f32, f32)>,
    },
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

/// Стрип: контент на диапазоне кадров [start,end] общего таймлайна.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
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
    /// kind=keys: инлайн-ключи.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<NlaKey>,
}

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
    #[serde(default = "default_version", skip_serializing_if = "is_version_current")]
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
        ihash(
            n.wrapping_mul(1619)
                .wrapping_add(seed.wrapping_mul(7919)) as u32,
        )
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
        NlaKind::Clip => None,
    }
}

// ─── Оценка стека ─────────────────────────────────────────────────────────

use crate::anim::{Clip, LocalTransform, Skeleton};
use glam::{Quat, Vec3};

/// Резолв контента clip-стрипов: скелет (rest как база дельт) и клипы скина.
/// `bone_speeds` — скорости костей м/с для скоростного гейта шума
/// (порог смотрит по имени кости); None/отсутствующее имя = кость неподвижна.
pub struct NlaEvalContext<'a> {
    pub skeleton: &'a Skeleton,
    pub clips: &'a [Clip],
    pub bone_speeds: Option<&'a std::collections::HashMap<String, f32>>,
}

impl<'a> NlaEvalContext<'a> {
    /// Контекст без гейта (тесты, Σ-превью).
    pub fn new(skeleton: &'a Skeleton, clips: &'a [Clip]) -> Self {
        Self {
            skeleton,
            clips,
            bone_speeds: None,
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

/// Применить композицию к позе (дельты поверх уже оценённой LayeredAnimator'ом).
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
                noise_sample(u, axis_seed(strip.noise.seed, 0), strip.noise.freq, strip.noise.oct)
                    * strip.noise.amp
                    * gate
                    * w,
                noise_sample(u, axis_seed(strip.noise.seed, 1), strip.noise.freq, strip.noise.oct)
                    * strip.noise.amp
                    * gate
                    * w,
                noise_sample(u, axis_seed(strip.noise.seed, 2), strip.noise.freq, strip.noise.oct)
                    * strip.noise.amp
                    * gate
                    * w,
            ))
        }
        NlaKind::Clip => {
            let (v, rest) = clip_joint_sample(strip, u, bone, ctx)?;
            let delta = v.t - rest.t;
            // REP подставляет абсолютную локальную позу из клипа, ADD/SUB —
            /// дельту относительно rest (Unity-конвенция аддитивных клипов).
            Some(if strip.mode == NlaMode::Rep { v.t * w } else { delta * w })
        }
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
        let a = if a.length_squared() > 1e-8 { a.normalize() } else { Vec3::Y };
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
                Some(Quat::slerp(Quat::IDENTITY, delta.normalize(), w.clamp(0.0, 1.0)))
            }
        }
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
        assert!(
            asset
                .evaluate_bone("hand.L", NlaChannel::Rot, 5.0, &ctx(&skel, &[]))
                .is_none()
        );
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
        assert!(
            asset
                .evaluate_bone("hand.L", NlaChannel::Rot, 5.0, &ctx(&skel, &[]))
                .is_none()
        );
        assert!(
            asset
                .evaluate_bone("hand.L", NlaChannel::Rot, 25.0, &ctx(&skel, &[]))
                .is_some()
        );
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
}
