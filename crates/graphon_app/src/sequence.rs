//! Ассет постановочной последовательности `.geseq`: таймлайн сцены.
//!
//! Треки используют локальные числовые слоты. Без `bindings` слот остаётся
//! стабильным id сущности `.ges` (legacy); с `bindings` он резолвится по
//! тегу сцены, поэтому один `.geseq` можно переиспользовать между сценами.
//! Формат нативный, как у `.geam`/`.gecv`: файл и есть рантайм.
//! Каноническая запись — [`SequenceAsset::to_geseq_string`], круговой
//! тест внизу.
//!
//! Время — секунды от старта; ключи сортируются по `t` при загрузке и
//! записи. Easing сегмента — как у UI-анимаций (`linear`, `ease_in`,
//! `ease_out`, `ease_in_out`, `step`), но тип свой: сценарный ассет не
//! зависит от модели игрового UI.

use glam::{EulerRot, Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const SEQ_VERSION: u32 = 3;

/// Канонический ассет последовательности `.geseq`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SequenceAsset {
    /// Версия формата; будущая — warn при чтении, но поля читаются.
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub name: String,
    /// Длительность шкалы, секунды. Ключи за пределами клампятся.
    pub duration: f32,
    /// Старые ассеты запускаются при входе в Play; false — только по графу.
    #[serde(default = "default_autoplay", skip_serializing_if = "is_autoplay")]
    pub autoplay: bool,
    /// Опциональная привязка локального слота треков к тегу сущности сцены.
    /// Без binding число сохраняет legacy-семантику прямого id сущности.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bindings: BTreeMap<u64, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<SeqTrack>,
    /// Дополнительные тейки (Э9): корневые `duration`/`tracks` — тейк 0
    /// (легаси), здесь — тейки 1..N. Пусто — одного тейка достаточно.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub takes: Vec<SeqTake>,
}

/// Тейк последовательности: свой таймлайн и длительность. У файла активен
/// ровно один тейк; файлы сцены играют слоями (см. docs/SEQUENCES.md),
/// одновременного смешивания двух тейков одного файла нет.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SeqTake {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Длительность тейка, секунды.
    pub duration: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<SeqTrack>,
}

fn default_version() -> u32 {
    SEQ_VERSION
}

fn default_autoplay() -> bool {
    true
}

fn is_autoplay(value: &bool) -> bool {
    *value
}

/// Заимствующая обёртка канонической записи: те же поля/порядок/serde-
/// атрибуты, что у [`SequenceAsset`], но без клона ассета ради version bump
/// (панель зовёт запись каждый кадр для dirty).
#[derive(Serialize)]
struct GeseqRef<'a> {
    version: u32,
    name: &'a str,
    duration: f32,
    #[serde(skip_serializing_if = "is_autoplay")]
    autoplay: bool,
    #[serde(skip_serializing_if = "bindings_ref_is_empty")]
    bindings: &'a BTreeMap<u64, String>,
    #[serde(skip_serializing_if = "slice_is_empty")]
    tracks: &'a [SeqTrack],
    #[serde(skip_serializing_if = "slice_is_empty")]
    takes: &'a [SeqTake],
}

fn slice_is_empty<T>(v: &[T]) -> bool {
    v.is_empty()
}

fn bindings_ref_is_empty(v: &&BTreeMap<u64, String>) -> bool {
    v.is_empty()
}

impl SequenceAsset {
    pub fn new_empty(name: impl Into<String>) -> Self {
        Self {
            version: SEQ_VERSION,
            name: name.into(),
            duration: 10.0,
            autoplay: true,
            bindings: BTreeMap::new(),
            tracks: Vec::new(),
            takes: Vec::new(),
        }
    }

    pub fn to_geseq_string(&self) -> Result<String, serde_yaml_ng::Error> {
        // Каноническая запись всегда несёт текущую версию: прочитанный v1
        // файл с новыми полями (roll/тейки) не должен сохраняться как v1.
        serde_yaml_ng::to_string(&GeseqRef {
            version: self.version.max(SEQ_VERSION),
            name: &self.name,
            duration: self.duration,
            autoplay: self.autoplay,
            bindings: &self.bindings,
            tracks: &self.tracks,
            takes: &self.takes,
        })
    }

    pub fn from_geseq_str(s: &str) -> Result<Self, serde_yaml_ng::Error> {
        let mut asset: Self = serde_yaml_ng::from_str(s)?;
        if asset.version > SEQ_VERSION {
            log::warn!(
                "последовательность: версия {} новее движковой {} — читаю как есть",
                asset.version,
                SEQ_VERSION
            );
        }
        if !asset.duration.is_finite() || asset.duration <= 0.0 {
            // NaN/∞ не отсекаются `<= 0` — Play не завершился бы вовсе.
            asset.duration = 1.0;
        }
        for take in &mut asset.takes {
            if !take.duration.is_finite() || take.duration <= 0.0 {
                take.duration = 1.0;
            }
        }
        asset.sort_keys();
        Ok(asset)
    }

    /// Число тейков: корневой (0) + дополнительные. Минимум один.
    pub fn take_count(&self) -> usize {
        1 + self.takes.len()
    }

    /// Треки тейка; вне диапазона — пусто.
    pub fn take_tracks(&self, take: usize) -> &[SeqTrack] {
        if take == 0 {
            &self.tracks
        } else {
            self.takes
                .get(take - 1)
                .map(|t| t.tracks.as_slice())
                .unwrap_or(&[])
        }
    }

    /// Треки тейка для правки; индекс клампится к существующему тейку.
    pub fn take_tracks_mut(&mut self, take: usize) -> &mut Vec<SeqTrack> {
        if take == 0 || self.takes.is_empty() {
            &mut self.tracks
        } else {
            let idx = (take - 1).min(self.takes.len() - 1);
            &mut self.takes[idx].tracks
        }
    }

    /// Длительность тейка; вне диапазона — корневая.
    pub fn take_duration(&self, take: usize) -> f32 {
        if take == 0 {
            self.duration
        } else {
            self.takes
                .get(take - 1)
                .map(|t| t.duration)
                .unwrap_or(self.duration)
        }
    }

    /// Длительность тейка для правки; индекс клампится.
    pub fn take_duration_mut(&mut self, take: usize) -> &mut f32 {
        if take == 0 || self.takes.is_empty() {
            &mut self.duration
        } else {
            let idx = (take - 1).min(self.takes.len() - 1);
            &mut self.takes[idx].duration
        }
    }

    /// Имя тейка: 0 — «Основной», у дополнительных — записанное имя.
    pub fn take_name(&self, take: usize) -> &str {
        if take == 0 {
            return "Основной";
        }
        self.takes
            .get(take - 1)
            .map(|t| t.name.as_str())
            .unwrap_or("Основной")
    }

    /// Нормализация: ключи по времени, отрицательные t — в 0.
    pub fn sort_keys(&mut self) {
        sort_tracks(&mut self.tracks);
        for take in &mut self.takes {
            sort_tracks(&mut take.tracks);
        }
    }
}

/// Трек последовательности.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SeqTrack {
    /// Поза камеры: позиция + yaw/pitch (конвенция `play_cam`) + FOV.
    Camera {
        #[serde(default, skip_serializing_if = "is_zero_u")]
        entity: u64,
        /// Catmull-Rom по позициям ключей (yaw/pitch/fov — обычная
        /// интерполяция сегмента).
        #[serde(default, skip_serializing_if = "is_false")]
        spline: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        keys: Vec<CameraKey>,
    },
    /// Детерминированная тряска камеры: аддитивный офсет позы камеры
    /// своего трека (позиция + yaw/pitch), не заменяет camera-трек.
    CameraShake {
        #[serde(default, skip_serializing_if = "is_zero_u")]
        entity: u64,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        keys: Vec<ShakeKey>,
    },
    /// Поза объекта/пустышки/света (мировой трансформ, TRS YXZ).
    Transform {
        #[serde(default, skip_serializing_if = "is_zero_u")]
        entity: u64,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        keys: Vec<TransformKey>,
    },
    /// Смена активной камеры (step-ключи): Play и превью переключают вид.
    CameraCut {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        keys: Vec<CutKey>,
    },
    /// Свойство мира: `entity: 0` — сцена (солнце/амбиент/пост/туман),
    /// иначе свет сущности. Пути — белый список рантайма.
    Property {
        #[serde(default, skip_serializing_if = "is_zero_u")]
        entity: u64,
        path: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        keys: Vec<PropertyKey>,
    },
    /// Триггер клипа скелетной анимации по имени (событийная семантика).
    Anim {
        #[serde(default, skip_serializing_if = "is_zero_u")]
        entity: u64,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        keys: Vec<AnimCue>,
    },
    /// Именованные события и one-shot звуки.
    Event {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        events: Vec<SeqEvent>,
    },
}

/// Easing сегмента к следующему ключу.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SeqEase {
    #[default]
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
    Step,
}

impl SeqEase {
    pub fn is_linear(&self) -> bool {
        matches!(self, SeqEase::Linear)
    }
}

/// Ключ камеры.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct CameraKey {
    pub t: f32,
    #[serde(default)]
    pub pos: [f32; 3],
    #[serde(default)]
    pub yaw: f32,
    #[serde(default)]
    pub pitch: f32,
    /// Крен вокруг направления взгляда, радианы (v2; дефолт 0 — не пишется).
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub roll: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fov: Option<f32>,
    /// id сущности-цели: взгляд на её мировую позицию в этом кадре.
    #[serde(default, skip_serializing_if = "is_zero_u")]
    pub look_at: u64,
    #[serde(default, skip_serializing_if = "SeqEase::is_linear")]
    pub ease: SeqEase,
}

/// Ключ тряски камеры: огибающая амплитуды/частоты/поворота.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
pub struct ShakeKey {
    pub t: f32,
    /// Амплитуда смещения позиции, метры.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub amplitude: f32,
    /// Частота шума, Гц.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub frequency: f32,
    /// Амплитуда вращения yaw/pitch, радианы.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub rotation: f32,
    /// Отдельная амплитуда крена (канал 5), радианы.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub roll: f32,
    #[serde(default, skip_serializing_if = "SeqEase::is_linear")]
    pub ease: SeqEase,
}

/// Ключ мирового трансформа.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct TransformKey {
    pub t: f32,
    #[serde(default)]
    pub pos: [f32; 3],
    /// Эйлер YXZ, радианы.
    #[serde(default)]
    pub rot: [f32; 3],
    #[serde(default = "default_scale", skip_serializing_if = "is_default_scale")]
    pub scale: [f32; 3],
    #[serde(default, skip_serializing_if = "SeqEase::is_linear")]
    pub ease: SeqEase,
}

fn default_scale() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}

fn is_default_scale(v: &[f32; 3]) -> bool {
    *v == [1.0, 1.0, 1.0]
}

/// Step-ключ камеры-ката.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct CutKey {
    pub t: f32,
    pub camera: u64,
}

/// Ключ свойства.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PropertyKey {
    pub t: f32,
    pub value: SeqValue,
    #[serde(default, skip_serializing_if = "SeqEase::is_linear")]
    pub ease: SeqEase,
}

/// Значение свойства: скаляр, цвет, bool (bool — step).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(untagged)]
pub enum SeqValue {
    F32(f32),
    Vec3([f32; 3]),
    Vec4([f32; 4]),
    Bool(bool),
}

impl SeqValue {
    fn lerp(a: Self, b: Self, p: f32) -> Self {
        match (a, b) {
            (SeqValue::F32(x), SeqValue::F32(y)) => SeqValue::F32(x + (y - x) * p),
            (SeqValue::Vec3(x), SeqValue::Vec3(y)) => {
                let mut out = [0.0; 3];
                for i in 0..3 {
                    out[i] = x[i] + (y[i] - x[i]) * p;
                }
                SeqValue::Vec3(out)
            }
            (SeqValue::Vec4(x), SeqValue::Vec4(y)) => {
                let mut out = [0.0; 4];
                for i in 0..4 {
                    out[i] = x[i] + (y[i] - x[i]) * p;
                }
                SeqValue::Vec4(out)
            }
            // Разные типы/булевы — дискретно от левого ключа.
            (a, _) => a,
        }
    }
}

/// Триггер клипа.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AnimCue {
    pub t: f32,
    /// Имя клипа скина (резолвится по имени в [`SeqTrack::Anim`]).
    pub clip: String,
    #[serde(default = "default_fade")]
    pub fade: f32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub layer: u32,
}

fn default_fade() -> f32 {
    0.2
}

/// Событие таймлайна.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SeqEvent {
    pub t: f32,
    /// Имя для шины графов (`GameEvent::Custom`); пусто — без события.
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound: Option<SeqSound>,
    /// id сущности-источника звука/адресата; 0 — позиция камеры/кадра.
    #[serde(default, skip_serializing_if = "is_zero_u")]
    pub at: u64,
}

/// One-shot звук события.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SeqSound {
    /// Ключ буфера («assets/sounds/x.wav», «procedural:ping»).
    pub buffer: String,
    #[serde(default)]
    pub bus: String,
    #[serde(default = "default_one")]
    pub gain: f32,
    #[serde(default = "default_one")]
    pub pitch: f32,
}

fn default_one() -> f32 {
    1.0
}

fn is_zero_u(v: &u64) -> bool {
    *v == 0
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

fn is_zero_f32(v: &f32) -> bool {
    *v == 0.0
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// Замечание о пути свойства (валидация редактора/рантайма).
pub fn property_path_known(entity: u64, path: &str) -> bool {
    if entity == 0 {
        matches!(
            path,
            "time_of_day.hours"
                | "sun.azimuth"
                | "sun.elevation"
                | "sun.intensity"
                | "sun.color"
                | "ambient.sky"
                | "ambient.ground"
                | "post.exposure"
                | "post.bloom_intensity"
                | "post.dof_focus_dist"
                | "post.dof_max_coc"
                | "post.frame_width"
                | "post.saturation"
                | "post.contrast"
                | "post.temperature"
                | "fog.density"
                | "fog.height_falloff"
        )
    } else {
        matches!(
            path,
            "light.intensity"
                | "light.color"
                | "light.radius"
                | "light.cast_shadows"
                | "entity.enabled"
                | "interactable.enabled"
        )
    }
}

// ─── Сэмплирование ───────────────────────────────────────────────────────

fn ease_factor(ease: SeqEase, p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    match ease {
        SeqEase::Linear => p,
        SeqEase::EaseIn => p * p,
        SeqEase::EaseOut => 1.0 - (1.0 - p) * (1.0 - p),
        SeqEase::EaseInOut => p * p * (3.0 - 2.0 * p),
        SeqEase::Step => 0.0,
    }
}

/// Сегмент ключей: (левый индекс, easing p). Для `t` до первого/после
/// последнего — крайние ключи.
fn segment<T>(
    keys: &[T],
    t: f32,
    time: impl Fn(&T) -> f32,
    ease: impl Fn(&T) -> SeqEase,
) -> Option<(usize, f32)> {
    let first = keys.first()?;
    if t <= time(first) {
        return Some((0, 0.0));
    }
    let last = keys.len() - 1;
    if t >= time(&keys[last]) {
        return Some((last, 0.0));
    }
    let mut i = 0usize;
    while i + 1 < keys.len() && time(&keys[i + 1]) <= t {
        i += 1;
    }
    let t0 = time(&keys[i]);
    let t1 = time(&keys[i + 1]);
    let p = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
    Some((i, ease_factor(ease(&keys[i]), p)))
}

// ─── Сэмплирование камеры ───────────────────────────────────────────────

/// Сэмпл камеры в кадре: позиция, yaw/pitch/roll, fov и id цели look_at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraSample {
    pub pos: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    /// Крен вокруг направления взгляда, радианы.
    pub roll: f32,
    pub fov: Option<f32>,
    pub look_at: u64,
}

/// Кратчайшая разность углов в радианах (переход через ±π не разворачивает).
fn shortest_angle_delta(from: f32, to: f32) -> f32 {
    let mut d = (to - from) % std::f32::consts::TAU;
    if d > std::f32::consts::PI {
        d -= std::f32::consts::TAU;
    } else if d < -std::f32::consts::PI {
        d += std::f32::consts::TAU;
    }
    d
}

/// Промежуточные yaw/pitch/roll/fov сегмента `a → b` с easing `p`.
fn sample_angles(a: &CameraKey, b: &CameraKey, p: f32) -> (f32, f32, f32, Option<f32>) {
    // yaw/roll — по кратчайшей дуге (переход через ±π не разворачивает ключ).
    let yaw = a.yaw + shortest_angle_delta(a.yaw, b.yaw) * p;
    let roll = a.roll + shortest_angle_delta(a.roll, b.roll) * p;
    let pitch = a.pitch + (b.pitch - a.pitch) * p;
    let fov = match (a.fov, b.fov) {
        (Some(x), Some(y)) => Some(x + (y - x) * p),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    };
    (yaw, pitch, roll, fov)
}

/// Сэмпл камеры: позиция, yaw/pitch/roll, fov, look_at.
pub fn sample_camera(keys: &[CameraKey], t: f32) -> Option<CameraSample> {
    let (i, p) = segment(keys, t, |k| k.t, |k| k.ease)?;
    let a = &keys[i];
    let b = keys.get(i + 1).unwrap_or(a);
    let pos = Vec3::from_array(a.pos).lerp(Vec3::from_array(b.pos), p);
    let (yaw, pitch, roll, fov) = sample_angles(a, b, p);
    // look_at — дискретно от левого ключа (трекинг включается ключом).
    Some(CameraSample {
        pos,
        yaw,
        pitch,
        roll,
        fov,
        look_at: a.look_at,
    })
}

/// Catmull-Rom позиции камеры: плавный путь через ключи (крайние точки
/// дублируются). yaw/pitch/roll/fov — как у [`sample_camera`].
pub fn sample_camera_spline(keys: &[CameraKey], t: f32) -> Option<CameraSample> {
    let (i, p) = segment(keys, t, |k| k.t, |k| k.ease)?;
    let a = &keys[i];
    let b = keys.get(i + 1).unwrap_or(a);
    let prev = if i > 0 { &keys[i - 1] } else { a };
    let next = keys.get(i + 2).unwrap_or(b);
    let p0 = Vec3::from_array(prev.pos);
    let p1 = Vec3::from_array(a.pos);
    let p2 = Vec3::from_array(b.pos);
    let p3 = Vec3::from_array(next.pos);
    let pos = 0.5
        * (2.0 * p1
            + (-p0 + p2) * p
            + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * p * p
            + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * p * p * p);
    let (yaw, pitch, roll, fov) = sample_angles(a, b, p);
    Some(CameraSample {
        pos,
        yaw,
        pitch,
        roll,
        fov,
        look_at: a.look_at,
    })
}

// ─── Сэмплирование тряски камеры ────────────────────────────────────────

/// Огибающая тряски `(amplitude, frequency, rotation, roll)` между ключами.
/// До первого/после последнего — крайний ключ; без ключей — None.
/// Не-конечные значения (NaN/∞ из битого файла) — 0: иначе `t*frequency`
/// даёт NaN-позу шейка.
pub fn sample_shake_envelope(keys: &[ShakeKey], t: f32) -> Option<(f32, f32, f32, f32)> {
    let (i, p) = segment(keys, t, |k| k.t, |k| k.ease)?;
    let a = &keys[i];
    let b = keys.get(i + 1).unwrap_or(a);
    Some((
        finite_nonneg(a.amplitude + (b.amplitude - a.amplitude) * p),
        finite_nonneg(a.frequency + (b.frequency - a.frequency) * p),
        finite_nonneg(a.rotation + (b.rotation - a.rotation) * p),
        finite_nonneg(a.roll + (b.roll - a.roll) * p),
    ))
}

/// Не-конечное — 0, отрицательное — 0.
fn finite_nonneg(v: f32) -> f32 {
    if v.is_finite() {
        v.max(0.0)
    } else {
        0.0
    }
}

/// Детерминированный value noise в `[-1, 1]`: hash целых узлов `x` и
/// сглаживание smoothstep. Состояния RNG нет — один и тот же `x`/`seed`
/// всегда даёт одно и то же значение.
fn value_noise(x: f32, seed: u64) -> f32 {
    let i = x.floor();
    let f = x - i;
    let a = hash01(i as i64 as u64, seed);
    let b = hash01(i as i64 as u64 + 1, seed);
    let s = f * f * (3.0 - 2.0 * f);
    (a + (b - a) * s) * 2.0 - 1.0
}

/// splitmix64-хеш в `[0, 1)`.
fn hash01(a: u64, b: u64) -> f32 {
    let mut z = a
        .wrapping_add(0x9E37_79B9_7F4A_7C15)
        .wrapping_mul(b ^ 0xD1B5_4A32_D192_ED03);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    (z >> 40) as f32 / (1u64 << 24) as f32
}

/// Сэмпл тряски: `(смещение позиции, yaw, pitch, roll)`. Огибающая
/// amplitude/frequency/rotation/roll — как у property; шум — value noise от
/// `t*frequency` с базовым seed. Три независимых канала позиции, yaw/pitch
/// и отдельный канал крена.
pub fn sample_camera_shake(keys: &[ShakeKey], t: f32) -> Option<(Vec3, f32, f32, f32)> {
    sample_camera_shake_seeded(keys, t, 0)
}

/// То же с seed камеры (id сущности): разные камеры с одинаковыми ключами
/// трясутся независимо, но детерминированно.
pub fn sample_camera_shake_seeded(
    keys: &[ShakeKey],
    t: f32,
    seed: u64,
) -> Option<(Vec3, f32, f32, f32)> {
    let (amplitude, frequency, rotation, roll_amp) = sample_shake_envelope(keys, t)?;
    if amplitude <= 0.0 && rotation <= 0.0 && roll_amp <= 0.0 {
        return Some((Vec3::ZERO, 0.0, 0.0, 0.0));
    }
    let x = t * frequency;
    if !x.is_finite() {
        // Ключ t тоже мог быть не-конечным: шум не считаем, поза не портится.
        return Some((Vec3::ZERO, 0.0, 0.0, 0.0));
    }
    let channel = |ch: u64| {
        let s = seed.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ (ch + 1).wrapping_mul(0xD1B5_4A32_D192_ED03);
        value_noise(x, s)
    };
    let pos = Vec3::new(channel(0), channel(1), channel(2)) * amplitude;
    let yaw = channel(3) * rotation;
    let pitch = channel(4) * rotation;
    let roll = channel(5) * roll_amp;
    Some((pos, yaw, pitch, roll))
}

// ─── Сэмплирование трансформа ───────────────────────────────────────────

/// Сэмпл трансформа: (позиция, эйлер YXZ радианы, масштаб).
pub fn sample_transform(keys: &[TransformKey], t: f32) -> Option<(Vec3, Vec3, Vec3)> {
    let (i, p) = segment(keys, t, |k| k.t, |k| k.ease)?;
    let a = &keys[i];
    let b = keys.get(i + 1).unwrap_or(a);
    let pos = Vec3::from_array(a.pos).lerp(Vec3::from_array(b.pos), p);
    let scale = Vec3::from_array(a.scale).lerp(Vec3::from_array(b.scale), p);
    let qa = quat_of_euler(a.rot);
    let qb = quat_of_euler(b.rot);
    let q = qa.slerp(qb, p);
    let (y, x, z) = q.to_euler(EulerRot::YXZ);
    Some((pos, Vec3::new(x, y, z), scale))
}

fn quat_of_euler(rot: [f32; 3]) -> Quat {
    Quat::from_rotation_y(rot[1]) * Quat::from_rotation_x(rot[0]) * Quat::from_rotation_z(rot[2])
}

/// Сэмпл свойства (bool — step до следующего ключа).
pub fn sample_property(keys: &[PropertyKey], t: f32) -> Option<SeqValue> {
    let (i, p) = segment(keys, t, |k| k.t, |k| k.ease)?;
    let a = keys[i].value;
    let b = keys.get(i + 1).map(|k| k.value).unwrap_or(a);
    if matches!(a, SeqValue::Bool(_)) || matches!(b, SeqValue::Bool(_)) {
        return Some(a);
    }
    Some(SeqValue::lerp(a, b, p))
}

/// Сэмпл свойства с учётом пути: `sun.azimuth` (градусы) интерполируется
/// по кратчайшей дуге, иначе 170 → −170 проходило бы через 0 посреди шва
/// ±180°. Остальные пути — как [`sample_property`].
pub fn sample_property_for_path(keys: &[PropertyKey], path: &str, t: f32) -> Option<SeqValue> {
    if matches!(path, "sun.azimuth" | "time_of_day.hours") {
        let period = if path == "sun.azimuth" { 360. } else { 24. };
        let (i, p) = segment(keys, t, |k| k.t, |k| k.ease)?;
        let a = keys[i].value;
        let b = keys.get(i + 1).map(|k| k.value).unwrap_or(a);
        if let (SeqValue::F32(x), SeqValue::F32(y)) = (a, b) {
            let mut d = (y - x) % period;
            if d > period * 0.5 {
                d -= period;
            } else if d < -period * 0.5 {
                d += period;
            }
            return Some(SeqValue::F32(x + d * p));
        }
        return Some(a);
    }
    sample_property(keys, t)
}

/// Активная камера на момент `t` (step-ключи).
pub fn active_cut(keys: &[CutKey], t: f32) -> Option<u64> {
    let mut active = None;
    for k in keys {
        if k.t <= t {
            active = Some(k.camera);
        } else {
            break;
        }
    }
    active
}

/// Последнее время ключей трека (для merge live-record).
pub fn track_last_time(track: &SeqTrack) -> f32 {
    let times: Vec<f32> = match track {
        SeqTrack::Camera { keys, .. } => keys.iter().map(|k| k.t).collect(),
        SeqTrack::CameraShake { keys, .. } => keys.iter().map(|k| k.t).collect(),
        SeqTrack::Transform { keys, .. } => keys.iter().map(|k| k.t).collect(),
        SeqTrack::CameraCut { keys } => keys.iter().map(|k| k.t).collect(),
        SeqTrack::Property { keys, .. } => keys.iter().map(|k| k.t).collect(),
        SeqTrack::Anim { keys, .. } => keys.iter().map(|k| k.t).collect(),
        SeqTrack::Event { events } => events.iter().map(|k| k.t).collect(),
    };
    times.into_iter().fold(0.0, f32::max)
}

/// Последнее время ключей набора треков.
pub fn tracks_last_time(tracks: &[SeqTrack]) -> f32 {
    tracks.iter().map(track_last_time).fold(0.0, f32::max)
}

/// Дописать ключи `src` в `dst`: ключ с тем же `t` (допуск 1e-6)
/// заменяется, остальные добавляются; результат отсортирован по `t`.
fn merge_keys_by_t<K>(dst: &mut Vec<K>, src: Vec<K>, t: impl Fn(&K) -> f32) {
    for key in src {
        let kt = t(&key);
        match dst.iter().position(|d| (t(d) - kt).abs() <= 1e-6) {
            Some(i) => dst[i] = key,
            None => dst.push(key),
        }
    }
    dst.sort_by(|a, b| t(a).total_cmp(&t(b)));
}

/// Санитизация времени ключей: NaN/∞ → 0, отрицательные — в 0. Делается
/// ДО сортировки — иначе NaN уезжал бы в конец `total_cmp`, а последующий
/// `max(0.0)` превращал его в 0 уже после сортировки.
fn sanitize_times<T>(items: &mut [T], time: impl Fn(&mut T) -> &mut f32) {
    for item in items {
        let t = time(item);
        *t = if t.is_finite() { t.max(0.0) } else { 0.0 };
    }
}

/// Сортировка ключей/событий набора треков по `t`, отрицательные — в 0.
fn sort_tracks(tracks: &mut [SeqTrack]) {
    for track in tracks {
        match track {
            SeqTrack::Camera { keys, .. } => {
                sanitize_times(keys, |k| &mut k.t);
                keys.sort_by(|a, b| a.t.total_cmp(&b.t));
            }
            SeqTrack::CameraShake { keys, .. } => {
                sanitize_times(keys, |k| &mut k.t);
                keys.sort_by(|a, b| a.t.total_cmp(&b.t));
            }
            SeqTrack::Transform { keys, .. } => {
                sanitize_times(keys, |k| &mut k.t);
                keys.sort_by(|a, b| a.t.total_cmp(&b.t));
            }
            SeqTrack::CameraCut { keys } => {
                sanitize_times(keys, |k| &mut k.t);
                keys.sort_by(|a, b| a.t.total_cmp(&b.t));
            }
            SeqTrack::Property { keys, .. } => {
                sanitize_times(keys, |k| &mut k.t);
                keys.sort_by(|a, b| a.t.total_cmp(&b.t));
            }
            SeqTrack::Anim { keys, .. } => {
                sanitize_times(keys, |k| &mut k.t);
                keys.sort_by(|a, b| a.t.total_cmp(&b.t));
            }
            SeqTrack::Event { events } => {
                sanitize_times(events, |k| &mut k.t);
                events.sort_by(|a, b| a.t.total_cmp(&b.t));
            }
        }
    }
}

/// Дописать запись live-record в тейк `take` ассета: Camera/Transform-ключи
/// дополняют существующий трек той же сущности (ключ с тем же `t`
/// заменяется), иначе трек добавляется; прочие треки переносятся как есть.
/// Длительность тейка — max(прежняя, последний записанный `t`).
pub fn merge_recorded_tracks(asset: &mut SequenceAsset, take: usize, recorded: Vec<SeqTrack>) {
    let tracks = asset.take_tracks_mut(take);
    for track in recorded {
        match track {
            SeqTrack::Camera {
                entity,
                spline,
                keys,
            } => {
                let existing = tracks.iter_mut().find_map(|t| match t {
                    SeqTrack::Camera {
                        entity: e, keys, ..
                    } if *e == entity => Some(keys),
                    _ => None,
                });
                match existing {
                    Some(dst) => merge_keys_by_t(dst, keys, |k| k.t),
                    None => tracks.push(SeqTrack::Camera {
                        entity,
                        spline,
                        keys,
                    }),
                }
            }
            SeqTrack::Transform { entity, keys } => {
                let existing = tracks.iter_mut().find_map(|t| match t {
                    SeqTrack::Transform { entity: e, keys } if *e == entity => Some(keys),
                    _ => None,
                });
                match existing {
                    Some(dst) => merge_keys_by_t(dst, keys, |k| k.t),
                    None => tracks.push(SeqTrack::Transform { entity, keys }),
                }
            }
            other => tracks.push(other),
        }
    }
    let last = tracks_last_time(tracks);
    let duration = asset.take_duration_mut(take);
    *duration = duration.max(last);
    asset.sort_keys();
}

/// События в интервале `(from, to]` — только вперёд.
pub fn events_between(events: &[SeqEvent], from: f32, to: f32) -> Vec<&SeqEvent> {
    if to <= from {
        return Vec::new();
    }
    events.iter().filter(|e| e.t > from && e.t <= to).collect()
}

/// Триггеры анимации в интервале `(from, to]`.
pub fn anim_cues_between(keys: &[AnimCue], from: f32, to: f32) -> Vec<&AnimCue> {
    if to <= from {
        return Vec::new();
    }
    keys.iter().filter(|k| k.t > from && k.t <= to).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geseq_round_trip_keeps_tracks_and_defaults() {
        let mut asset = SequenceAsset::new_empty("intro");
        asset.duration = 12.0;
        asset.bindings.insert(42, "cinematic.camera".into());
        asset.bindings.insert(7, "cinematic.actor".into());
        asset.tracks = vec![
            SeqTrack::Camera {
                entity: 42,
                spline: false,
                keys: vec![
                    CameraKey {
                        t: 0.0,
                        pos: [0.0, 2.0, -6.0],
                        yaw: 1.0,
                        pitch: -0.1,
                        roll: 0.2,
                        fov: Some(50.0),
                        look_at: 0,
                        ease: SeqEase::EaseInOut,
                    },
                    CameraKey {
                        t: 5.0,
                        pos: [0.0, 2.0, 0.0],
                        yaw: 1.0,
                        pitch: -0.2,
                        roll: 0.0,
                        fov: None,
                        look_at: 7,
                        ease: SeqEase::Linear,
                    },
                ],
            },
            SeqTrack::Transform {
                entity: 7,
                keys: vec![TransformKey {
                    t: 1.0,
                    pos: [1.0, 0.0, 0.0],
                    rot: [0.0, 0.5, 0.0],
                    scale: [1.0, 1.0, 1.0],
                    ease: SeqEase::Linear,
                }],
            },
            SeqTrack::CameraCut {
                keys: vec![CutKey { t: 0.0, camera: 42 }],
            },
            SeqTrack::Property {
                entity: 0,
                path: "post.exposure".into(),
                keys: vec![PropertyKey {
                    t: 0.0,
                    value: SeqValue::F32(1.0),
                    ease: SeqEase::Linear,
                }],
            },
            SeqTrack::Anim {
                entity: 7,
                keys: vec![AnimCue {
                    t: 1.0,
                    clip: "Walk".into(),
                    fade: 0.2,
                    layer: 0,
                }],
            },
            SeqTrack::Event {
                events: vec![SeqEvent {
                    t: 2.5,
                    name: "door_open".into(),
                    sound: None,
                    at: 7,
                }],
            },
        ];
        let text = asset.to_geseq_string().unwrap();
        assert!(text.starts_with("version: 3"));
        assert!(text.contains("cinematic.camera"));
        assert!(text.contains("cinematic.actor"));
        // Дефолты опущены.
        assert!(!text.contains("ease: linear"));
        assert!(!text.contains("scale:"));
        assert!(!text.contains("look_at: 0"));
        assert_eq!(text.matches("roll:").count(), 1, "нулевой roll не пишется");
        let back = SequenceAsset::from_geseq_str(&text).unwrap();
        assert_eq!(asset, back);
    }

    /// Старый v1-файл без roll читается с дефолтом 0; запись — уже v3.
    #[test]
    fn geseq_v1_reads_zero_roll_and_writes_v3() {
        let text = r#"
version: 1
name: legacy
duration: 2
tracks:
  - kind: camera
    entity: 1
    keys:
      - { t: 0.0, pos: [0, 1, 0], yaw: 0.5, pitch: -0.1 }
  - kind: camera_shake
    entity: 1
    keys:
      - { t: 0.0, amplitude: 0.1, frequency: 12.0, rotation: 0.05 }
"#;
        let asset = SequenceAsset::from_geseq_str(text).unwrap();
        assert_eq!(asset.version, 1, "версия файла сохраняется при чтении");
        let SeqTrack::Camera { keys, .. } = &asset.tracks[0] else {
            panic!("не camera");
        };
        assert_eq!(keys[0].roll, 0.0);
        let SeqTrack::CameraShake { keys, .. } = &asset.tracks[1] else {
            panic!("не camera_shake");
        };
        assert_eq!(keys[0].roll, 0.0);
        // Перезапись файла — версия ассета уже v3 (если её выставили).
        let mut asset = asset;
        asset.version = SEQ_VERSION;
        let out = asset.to_geseq_string().unwrap();
        assert!(out.starts_with("version: 3"));
        assert!(!out.contains("roll:"));
    }

    #[test]
    fn geseq_v1_writes_v3_without_version_mutation() {
        let text = r#"
version: 1
name: legacy
duration: 2
tracks:
  - kind: camera
    entity: 1
    keys:
      - { t: 0.0, pos: [0, 1, 0], yaw: 0.5, pitch: -0.1, roll: 0.2 }
takes:
  - name: b
    duration: 1
"#;
        let asset = SequenceAsset::from_geseq_str(text).unwrap();
        assert_eq!(asset.version, 1);
        // Заимствующая запись поднимает версию, не клонируя и не мутируя
        // ассет (панель зовёт её каждый кадр для dirty).
        let out = asset.to_geseq_string().unwrap();
        assert!(out.starts_with("version: 3"), "{out}");
        assert_eq!(asset.version, 1, "to_geseq_string не мутирует ассет");
        assert_eq!(asset.to_geseq_string().unwrap(), out);
    }

    #[test]
    fn geseq_sorts_keys_and_clamps_negative_time() {
        let text = r#"
version: 1
name: t
duration: 3
tracks:
  - kind: transform
    entity: 1
    keys:
      - { t: 2.0, pos: [0, 0, 0] }
      - { t: 0.5, pos: [1, 0, 0] }
      - { t: -1.0, pos: [2, 0, 0] }
"#;
        let asset = SequenceAsset::from_geseq_str(text).unwrap();
        let SeqTrack::Transform { keys, .. } = &asset.tracks[0] else {
            panic!("не transform");
        };
        assert_eq!(
            keys.iter().map(|k| k.t).collect::<Vec<_>>(),
            [0.0, 0.5, 2.0]
        );
        assert_eq!(keys[0].scale, [1.0, 1.0, 1.0]);
    }

    #[test]
    fn sample_ease_and_step() {
        let keys = vec![
            PropertyKey {
                t: 0.0,
                value: SeqValue::F32(0.0),
                ease: SeqEase::Step,
            },
            PropertyKey {
                t: 1.0,
                value: SeqValue::F32(1.0),
                ease: SeqEase::Linear,
            },
            PropertyKey {
                t: 2.0,
                value: SeqValue::F32(3.0),
                ease: SeqEase::Linear,
            },
        ];
        // Step: значение левого ключа до следующего.
        assert_eq!(sample_property(&keys, 0.5), Some(SeqValue::F32(0.0)));
        assert_eq!(sample_property(&keys, 0.99), Some(SeqValue::F32(0.0)));
        assert_eq!(sample_property(&keys, 1.5), Some(SeqValue::F32(2.0)));
        // Края.
        assert_eq!(sample_property(&keys, -1.0), Some(SeqValue::F32(0.0)));
        assert_eq!(sample_property(&keys, 9.0), Some(SeqValue::F32(3.0)));
    }

    #[test]
    fn sample_camera_wraps_yaw_and_roll_and_keeps_look_at() {
        let keys = vec![
            CameraKey {
                t: 0.0,
                pos: [0.0, 0.0, 0.0],
                yaw: 3.0,
                pitch: 0.0,
                roll: 3.0,
                fov: Some(50.0),
                look_at: 0,
                ease: SeqEase::Linear,
            },
            CameraKey {
                t: 1.0,
                pos: [2.0, 0.0, 0.0],
                yaw: -3.0,
                pitch: 0.2,
                roll: -3.0,
                fov: Some(60.0),
                look_at: 9,
                ease: SeqEase::Linear,
            },
        ];
        let s = sample_camera(&keys, 0.5).unwrap();
        assert!((s.pos - Vec3::new(1.0, 0.0, 0.0)).length() < 1e-5);
        // 3.0 → -3.0 по кратчайшей дуге: 3.0 + 0.283 * 0.5.
        assert!((s.yaw - (3.0 + (std::f32::consts::TAU - 6.0) * 0.5)).abs() < 1e-4);
        assert!((s.roll - s.yaw).abs() < 1e-5, "roll идёт так же, как yaw");
        assert!((s.pitch - 0.1).abs() < 1e-5);
        assert_eq!(s.fov, Some(55.0));
        assert_eq!(s.look_at, 0);
    }

    #[test]
    fn spline_camera_bends_between_keys() {
        let keys = vec![
            CameraKey {
                t: 0.0,
                pos: [0.0, 0.0, 0.0],
                yaw: 0.0,
                pitch: 0.0,
                roll: 0.0,
                fov: None,
                look_at: 0,
                ease: SeqEase::Linear,
            },
            CameraKey {
                t: 1.0,
                pos: [1.0, 1.0, 0.0],
                yaw: 0.0,
                pitch: 0.0,
                roll: 0.0,
                fov: None,
                look_at: 0,
                ease: SeqEase::Linear,
            },
            CameraKey {
                t: 2.0,
                pos: [2.0, 0.0, 0.0],
                yaw: 0.0,
                pitch: 0.0,
                roll: 0.0,
                fov: None,
                look_at: 0,
                ease: SeqEase::Linear,
            },
        ];
        // Второй сегмент (t=1.5): у Catmull-Rom есть соседи с обеих сторон
        // и кривая выгибается выше линейной хорды.
        let linear = sample_camera(&keys, 1.5).unwrap().pos;
        let spline = sample_camera_spline(&keys, 1.5).unwrap().pos;
        assert!((linear - Vec3::new(1.5, 0.5, 0.0)).length() < 1e-4);
        assert!(spline.y > linear.y + 0.02, "spline={spline:?}");
        assert!(spline.x > linear.x, "spline={spline:?}");
        // Концы совпадают с ключами.
        let start = sample_camera_spline(&keys, 0.0).unwrap().pos;
        assert!((start - Vec3::ZERO).length() < 1e-5);
        let end = sample_camera_spline(&keys, 2.0).unwrap().pos;
        assert!((end - Vec3::new(2.0, 0.0, 0.0)).length() < 1e-5);
    }

    #[test]
    fn camera_shake_round_trip_omits_defaults() {
        let mut asset = SequenceAsset::new_empty("shake");
        asset.tracks = vec![SeqTrack::CameraShake {
            entity: 42,
            keys: vec![
                ShakeKey {
                    t: 0.0,
                    amplitude: 0.1,
                    frequency: 12.0,
                    rotation: 0.0,
                    roll: 0.0,
                    ease: SeqEase::Linear,
                },
                ShakeKey {
                    t: 1.0,
                    amplitude: 0.0,
                    frequency: 0.0,
                    rotation: 0.0,
                    roll: 0.0,
                    ease: SeqEase::Linear,
                },
            ],
        }];
        let text = asset.to_geseq_string().unwrap();
        assert!(text.contains("kind: camera_shake"), "{text}");
        // Дефолты второго ключа не пишутся.
        assert!(!text.contains("rotation:"));
        assert!(!text.contains("roll:"));
        assert!(!text.contains("ease: linear"));
        assert_eq!(text.matches("amplitude:").count(), 1);
        assert_eq!(text.matches("frequency:").count(), 1);
        let back = SequenceAsset::from_geseq_str(&text).unwrap();
        assert_eq!(asset, back);
    }

    #[test]
    fn camera_shake_sorts_clamps_and_reports_entity() {
        let text = r#"
version: 1
name: t
duration: 3
tracks:
  - kind: camera_shake
    entity: 42
    keys:
      - { t: 2.0, amplitude: 0.1, frequency: 12.0 }
      - { t: 0.5 }
      - { t: -1.0, rotation: 0.05 }
"#;
        let asset = SequenceAsset::from_geseq_str(text).unwrap();
        let SeqTrack::CameraShake { keys, .. } = &asset.tracks[0] else {
            panic!("не camera_shake");
        };
        assert_eq!(
            keys.iter().map(|k| k.t).collect::<Vec<_>>(),
            [0.0, 0.5, 2.0]
        );
        assert_eq!(keys[1].amplitude, 0.0);
        assert_eq!(keys[1].frequency, 0.0);
        assert_eq!(keys[1].ease, SeqEase::Linear);
        assert!(matches!(
            &asset.tracks[0],
            SeqTrack::CameraShake { entity: 42, .. }
        ));
    }

    #[test]
    fn camera_shake_is_deterministic_and_zero_is_noop() {
        let keys = vec![ShakeKey {
            t: 0.0,
            amplitude: 0.2,
            frequency: 12.0,
            rotation: 0.1,
            roll: 0.1,
            ease: SeqEase::Linear,
        }];
        let a = sample_camera_shake(&keys, 0.3).unwrap();
        let b = sample_camera_shake(&keys, 0.3).unwrap();
        assert_eq!(a, b, "шум обязан быть детерминированным");
        assert!(a.0.length() > 0.0, "шум должен быть ненулевым: {a:?}");
        // Амплитуда — предел на ось; длина вектора до sqrt(3) * amplitude.
        assert!(a.0.x.abs() <= 0.2 + 1e-6 && a.0.y.abs() <= 0.2 + 1e-6);
        assert!(a.0.z.abs() <= 0.2 + 1e-6);
        assert!(a.0.length() <= 0.2 * 3f32.sqrt() + 1e-6);
        assert!(a.1.abs() <= 0.1 + 1e-6 && a.2.abs() <= 0.1 + 1e-6);
        // Канал крена — отдельный: предел амплитуды roll.
        assert!(a.3.abs() <= 0.1 + 1e-6);
        // Другой seed — другой шум (каналы камер независимы).
        let c = sample_camera_shake_seeded(&keys, 0.3, 42).unwrap();
        assert_ne!(a, c);
        // amplitude=0, rotation=0 и roll=0 — строго нулевой офсет.
        let zero = vec![ShakeKey {
            t: 0.0,
            amplitude: 0.0,
            frequency: 12.0,
            rotation: 0.0,
            roll: 0.0,
            ease: SeqEase::Linear,
        }];
        assert_eq!(
            sample_camera_shake(&zero, 0.3),
            Some((Vec3::ZERO, 0.0, 0.0, 0.0))
        );
        assert_eq!(sample_camera_shake(&[], 0.3), None);
    }

    #[test]
    fn camera_shake_envelope_interpolates_and_holds_edges() {
        let keys = vec![
            ShakeKey {
                t: 0.0,
                amplitude: 0.0,
                frequency: 0.0,
                rotation: 0.0,
                roll: 0.0,
                ease: SeqEase::Linear,
            },
            ShakeKey {
                t: 1.0,
                amplitude: 1.0,
                frequency: 10.0,
                rotation: 0.5,
                roll: 0.25,
                ease: SeqEase::Linear,
            },
        ];
        let (amp, freq, rot, roll) = sample_shake_envelope(&keys, 0.5).unwrap();
        assert!((amp - 0.5).abs() < 1e-6);
        assert!((freq - 5.0).abs() < 1e-6);
        assert!((rot - 0.25).abs() < 1e-6);
        assert!((roll - 0.125).abs() < 1e-6);
        // До первого/после последнего — крайние ключи.
        assert_eq!(
            sample_shake_envelope(&keys, -1.0),
            Some((0.0, 0.0, 0.0, 0.0))
        );
        assert_eq!(
            sample_shake_envelope(&keys, 9.0),
            Some((1.0, 10.0, 0.5, 0.25))
        );
    }

    #[test]
    fn sample_transform_uses_shortest_quaternion_arc() {
        let keys = vec![
            TransformKey {
                t: 0.0,
                pos: [0.0; 3],
                rot: [0.0, 0.0, 0.0],
                scale: [1.0; 3],
                ease: SeqEase::Linear,
            },
            TransformKey {
                t: 1.0,
                pos: [0.0; 3],
                rot: [0.0, std::f32::consts::PI, 0.0],
                scale: [1.0; 3],
                ease: SeqEase::Linear,
            },
        ];
        let (_, rot, _) = sample_transform(&keys, 0.5).unwrap();
        // 180° — ничья кратчайшей дуги: ±π/2 оба легитимны.
        assert!(
            (rot.y.abs() - std::f32::consts::FRAC_PI_2).abs() < 1e-4,
            "rot={rot:?}"
        );
        assert!(rot.x.abs() < 1e-4 && rot.z.abs() < 1e-4, "rot={rot:?}");
    }

    #[test]
    fn events_and_cuts_respect_time_order() {
        let events = vec![
            SeqEvent {
                t: 1.0,
                name: "a".into(),
                sound: None,
                at: 0,
            },
            SeqEvent {
                t: 2.0,
                name: "b".into(),
                sound: None,
                at: 0,
            },
        ];
        assert_eq!(events_between(&events, 0.0, 1.5).len(), 1);
        assert_eq!(events_between(&events, 0.0, 2.0).len(), 2);
        assert!(events_between(&events, 2.0, 1.0).is_empty());
        let cuts = vec![CutKey { t: 0.0, camera: 10 }, CutKey { t: 3.0, camera: 20 }];
        assert_eq!(active_cut(&cuts, 2.5), Some(10));
        assert_eq!(active_cut(&cuts, 3.0), Some(20));
        assert_eq!(active_cut(&cuts, -1.0), None);
    }

    #[test]
    fn sequence_autoplay_round_trip() {
        let mut asset = SequenceAsset::new_empty("manual");
        assert!(asset.autoplay);
        let text = asset.to_geseq_string().unwrap();
        assert!(!text.contains("autoplay"));
        assert!(SequenceAsset::from_geseq_str(&text).unwrap().autoplay);
        asset.autoplay = false;
        let text = asset.to_geseq_string().unwrap();
        assert!(text.contains("autoplay: false"));
        assert!(!SequenceAsset::from_geseq_str(&text).unwrap().autoplay);
    }

    #[test]
    fn scene_sequence_ref_round_trips() {
        let mut scene = crate::scene::SceneData::demo();
        scene.sequence = Some(crate::scene::GesRef {
            uid: 0,
            path: "sequences/demo.geseq".into(),
        });
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("sequence:"), "{text}");
        assert!(text.contains("sequences/demo.geseq"));
        let back =
            crate::scene::SceneData::from_ges_str(&text, &crate::asset_ids::AssetRegistry::empty())
                .unwrap();
        assert_eq!(back.sequence, scene.sequence);
    }

    /// Э9: список последовательностей и активный индекс/тейк переживают
    /// round-trip; `sequence` = активный ref, список пишется только при >1.
    #[test]
    fn scene_sequences_list_round_trips_and_mirrors_active() {
        let ref_of = |p: &str| crate::scene::GesRef {
            uid: 10,
            path: p.into(),
        };
        let mut scene = crate::scene::SceneData::demo();
        scene.sequences = vec![
            ref_of("sequences/a.geseq"),
            ref_of("sequences/b.geseq"),
            ref_of("sequences/c.geseq"),
        ];
        scene.active_sequence = 2;
        scene.active_take = 1;
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("sequences:"), "{text}");
        assert!(text.contains("active_sequence: 2"), "{text}");
        assert!(text.contains("active_take: 1"), "{text}");
        let back =
            crate::scene::SceneData::from_ges_str(&text, &crate::asset_ids::AssetRegistry::empty())
                .unwrap();
        assert_eq!(back.sequences, scene.sequences);
        assert_eq!(back.active_sequence, 2);
        assert_eq!(back.active_take, 1);
        assert_eq!(back.sequence, Some(ref_of("sequences/c.geseq")));
        // Запись после чтения стабильна (канонический YAML).
        assert_eq!(back.to_ges_string(None).unwrap(), text);
    }

    /// Композиция: тейки по файлам списка переживают round-trip (`sequence_takes`
    /// пишется только при ненулевом тейке), `active_take` — зеркало активного.
    #[test]
    fn scene_sequence_takes_round_trip() {
        let ref_of = |p: &str| crate::scene::GesRef {
            uid: 10,
            path: p.into(),
        };
        let mut scene = crate::scene::SceneData::demo();
        scene.sequences = vec![ref_of("sequences/a.geseq"), ref_of("sequences/b.geseq")];
        scene.sequence_takes = vec![1, 2];
        scene.active_sequence = 1;
        scene.active_take = 2;
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("sequence_takes:"), "{text}");
        assert!(text.contains("active_take: 2"), "{text}");
        let back =
            crate::scene::SceneData::from_ges_str(&text, &crate::asset_ids::AssetRegistry::empty())
                .unwrap();
        assert_eq!(back.sequence_takes, vec![1, 2]);
        assert_eq!(back.active_take, 2);
        assert_eq!(back.to_ges_string(None).unwrap(), text);
        // Легаси без вектора: активный тейк переезжает в vector на записи.
        let mut legacy = crate::scene::SceneData::demo();
        legacy.sequences = vec![ref_of("sequences/a.geseq")];
        legacy.active_take = 3;
        let text = legacy.to_ges_string(None).unwrap();
        let back =
            crate::scene::SceneData::from_ges_str(&text, &crate::asset_ids::AssetRegistry::empty())
                .unwrap();
        assert_eq!(back.sequence_takes, vec![3]);
        assert_eq!(back.active_take, 3);
    }

    /// Одна последовательность: список не пишется, легаси `sequence`
    /// читается и мигрирует в список.
    #[test]
    fn scene_single_sequence_uses_legacy_field() {
        let r = crate::scene::GesRef {
            uid: 0,
            path: "sequences/one.geseq".into(),
        };
        let mut scene = crate::scene::SceneData::demo();
        scene.sequence = Some(r.clone());
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("sequence:"), "{text}");
        assert!(
            !text.contains("sequences:"),
            "один ref не пишется списком: {text}"
        );
        assert!(!text.contains("active_sequence:"), "{text}");
        let back =
            crate::scene::SceneData::from_ges_str(&text, &crate::asset_ids::AssetRegistry::empty())
                .unwrap();
        assert_eq!(back.sequences, vec![r.clone()]);
        assert_eq!(back.sequence, Some(r));
        assert_eq!(back.active_sequence, 0);
    }

    #[test]
    fn property_paths_are_whitelisted() {
        assert!(property_path_known(0, "post.exposure"));
        assert!(property_path_known(0, "sun.color"));
        assert!(!property_path_known(0, "post.unknown"));
        assert!(property_path_known(5, "light.intensity"));
        assert!(property_path_known(5, "entity.enabled"));
        assert!(property_path_known(5, "interactable.enabled"));
        assert!(!property_path_known(0, "entity.enabled"));
        assert!(!property_path_known(5, "sun.azimuth"));
    }

    fn tkey(t: f32, x: f32) -> TransformKey {
        TransformKey {
            t,
            pos: [x, 0.0, 0.0],
            rot: [0.0; 3],
            scale: [1.0; 3],
            ease: SeqEase::Linear,
        }
    }

    #[test]
    fn non_finite_duration_and_shake_are_neutralized() {
        // NaN не ловится `<= 0`: Play не завершился бы.
        for text in [
            "version: 1\nduration: .nan\n",
            "version: 1\nduration: .inf\n",
        ] {
            let asset = SequenceAsset::from_geseq_str(text).unwrap();
            assert_eq!(asset.duration, 1.0, "{text}");
        }
        // Не-конечная огибающая — строго нулевой офсет, без NaN-позы.
        let keys = vec![ShakeKey {
            t: 0.0,
            amplitude: f32::NAN,
            frequency: f32::INFINITY,
            rotation: f32::NAN,
            roll: f32::NAN,
            ease: SeqEase::Linear,
        }];
        assert_eq!(
            sample_shake_envelope(&keys, 0.5),
            Some((0.0, 0.0, 0.0, 0.0))
        );
        assert_eq!(
            sample_camera_shake(&keys, 0.5),
            Some((Vec3::ZERO, 0.0, 0.0, 0.0))
        );
        let inf_key = vec![ShakeKey {
            t: 0.0,
            amplitude: 0.1,
            frequency: f32::INFINITY,
            rotation: 0.0,
            roll: 0.0,
            ease: SeqEase::Linear,
        }];
        let (pos, yaw, pitch, roll) = sample_camera_shake(&inf_key, 0.5).unwrap();
        assert!(pos.is_finite() && yaw.is_finite() && pitch.is_finite() && roll.is_finite());
    }

    #[test]
    fn merge_recorded_tracks_appends_sorts_and_replaces_same_time() {
        let mut asset = SequenceAsset::new_empty("rec");
        asset.duration = 2.0;
        asset.tracks = vec![SeqTrack::Transform {
            entity: 1,
            keys: vec![tkey(0.0, 0.0), tkey(1.0, 1.0)],
        }];
        let recorded = vec![
            SeqTrack::Transform {
                entity: 1,
                keys: vec![tkey(0.5, 0.5), tkey(1.0, 9.0), tkey(3.0, 3.0)],
            },
            SeqTrack::Camera {
                entity: 7,
                spline: false,
                keys: vec![CameraKey {
                    t: 0.0,
                    pos: [0.0; 3],
                    yaw: 0.0,
                    pitch: 0.0,
                    roll: 0.0,
                    fov: None,
                    look_at: 0,
                    ease: SeqEase::Linear,
                }],
            },
        ];
        merge_recorded_tracks(&mut asset, 0, recorded);
        let SeqTrack::Transform { keys, .. } = &asset.tracks[0] else {
            panic!("transform первым");
        };
        assert_eq!(
            keys.iter().map(|k| k.t).collect::<Vec<_>>(),
            [0.0, 0.5, 1.0, 3.0],
            "дописано и отсортировано"
        );
        assert_eq!(keys[2].pos[0], 9.0, "ключ с тем же t заменён");
        assert_eq!(keys[1].pos[0], 0.5);
        // Новый трек камеры создан, длительность расширена до последнего t.
        assert!(asset
            .tracks
            .iter()
            .any(|t| matches!(t, SeqTrack::Camera { entity: 7, .. })));
        assert!((asset.duration - 3.0).abs() < 1e-6);
        // Повторный merge в существующий трек — без дублей по t.
        merge_recorded_tracks(
            &mut asset,
            0,
            vec![SeqTrack::Transform {
                entity: 1,
                keys: vec![tkey(3.0, 4.0)],
            }],
        );
        let SeqTrack::Transform { keys, .. } = &asset.tracks[0] else {
            panic!("transform первым");
        };
        assert_eq!(keys.len(), 4);
        assert_eq!(keys[3].pos[0], 4.0);
    }

    // ─── Тейки (Э9) ──────────────────────────────────────────────────────

    /// Старый v1 без `takes` — ровно один тейк, корневые треки.
    #[test]
    fn geseq_without_takes_is_single_take() {
        let text = r#"
version: 1
name: legacy
duration: 2
tracks:
  - kind: transform
    entity: 1
    keys:
      - { t: 0.0, pos: [0, 0, 0] }
"#;
        let asset = SequenceAsset::from_geseq_str(text).unwrap();
        assert_eq!(asset.take_count(), 1);
        assert!(asset.takes.is_empty());
        assert_eq!(asset.take_tracks(0), asset.tracks.as_slice());
        assert_eq!(asset.take_tracks(1), &[]);
        assert!((asset.take_duration(0) - 2.0).abs() < 1e-6);
        assert_eq!(asset.take_name(0), "Основной");
        // Пустые takes не пишутся — старый файл остаётся каноническим.
        let out = asset.to_geseq_string().unwrap();
        assert!(!out.contains("takes:"), "{out}");
    }

    /// Тейки переживают round-trip; порядок полей и дефолты канонические.
    #[test]
    fn geseq_takes_round_trip() {
        let mut asset = SequenceAsset::new_empty("multi");
        asset.duration = 2.0;
        asset.tracks = vec![SeqTrack::Transform {
            entity: 1,
            keys: vec![tkey(0.0, 0.0)],
        }];
        asset.takes = vec![
            SeqTake {
                name: "Дубль 2".into(),
                duration: 3.0,
                tracks: vec![SeqTrack::Transform {
                    entity: 2,
                    keys: vec![tkey(1.0, 5.0)],
                }],
            },
            SeqTake {
                name: String::new(),
                duration: 4.0,
                tracks: Vec::new(),
            },
        ];
        let text = asset.to_geseq_string().unwrap();
        assert!(text.contains("takes:"), "{text}");
        assert!(text.contains("Дубль 2"));
        // Пустое имя дополнительного тейка не пишется.
        assert_eq!(text.matches("name:").count(), 2, "{text}");
        let back = SequenceAsset::from_geseq_str(&text).unwrap();
        assert_eq!(asset, back);
        assert_eq!(back.take_count(), 3);
        assert_eq!(back.take_tracks(1).len(), 1);
        assert_eq!(back.take_tracks(2).len(), 0);
        assert!((back.take_duration(2) - 4.0).abs() < 1e-6);
    }

    /// Сортировка и клампы длительности — по всем тейкам.
    #[test]
    fn takes_sort_and_clamp_duration() {
        let text = r#"
version: 2
name: t
duration: 1
tracks:
  - kind: transform
    entity: 1
    keys:
      - { t: 0.5, pos: [0, 0, 0] }
takes:
  - name: b
    duration: .nan
    tracks:
      - kind: transform
        entity: 2
        keys:
          - { t: 4.0 }
          - { t: -1.0 }
"#;
        let asset = SequenceAsset::from_geseq_str(text).unwrap();
        assert_eq!(asset.take_count(), 2);
        assert_eq!(asset.take_duration(1), 1.0, "NaN-длительность тейка → 1.0");
        let keys = match &asset.takes[0].tracks[0] {
            SeqTrack::Transform { keys, .. } => keys,
            _ => panic!("не transform"),
        };
        assert_eq!(keys.iter().map(|k| k.t).collect::<Vec<_>>(), [0.0, 4.0]);
    }

    /// Live-record дописывается в выбранный тейк: корневой не меняется,
    /// длительность растёт только у тейка.
    #[test]
    fn merge_recorded_into_selected_take() {
        let mut asset = SequenceAsset::new_empty("rec");
        asset.duration = 1.0;
        asset.takes = vec![SeqTake {
            name: "take".into(),
            duration: 2.0,
            tracks: Vec::new(),
        }];
        merge_recorded_tracks(
            &mut asset,
            1,
            vec![SeqTrack::Transform {
                entity: 9,
                keys: vec![tkey(0.5, 1.0), tkey(3.0, 2.0)],
            }],
        );
        assert!(asset.tracks.is_empty(), "корневой тейк не тронут");
        assert_eq!(asset.take_tracks(1).len(), 1);
        assert!((asset.take_duration(0) - 1.0).abs() < 1e-6);
        assert!((asset.take_duration(1) - 3.0).abs() < 1e-6);
        // Вне диапазона take_tracks_mut/длительность клампятся к последнему.
        assert_eq!(asset.take_tracks_mut(9).len(), 1);
    }

    /// NaN `t` санитизируется ДО сортировки: иначе NaN уезжал в конец,
    /// затем превращался в 0 и массив оставался неотсортированным.
    #[test]
    fn geseq_nan_key_time_is_sanitized_before_sort() {
        let text = r#"
version: 2
name: nan
duration: 3
tracks:
  - kind: transform
    entity: 1
    keys:
      - { t: .nan, pos: [9, 0, 0] }
      - { t: 1.0, pos: [1, 0, 0] }
      - { t: 0.0, pos: [0, 0, 0] }
"#;
        let asset = SequenceAsset::from_geseq_str(text).unwrap();
        let SeqTrack::Transform { keys, .. } = &asset.tracks[0] else {
            panic!("не transform");
        };
        assert_eq!(
            keys.iter().map(|k| k.t).collect::<Vec<_>>(),
            [0.0, 0.0, 1.0],
            "NaN → 0 и пересортировка"
        );
        // Сэмпл между ключами конечен и интерполируется, а не залипает
        // на NaN-соседе (NaN уже стал 0).
        let (pos, ..) = sample_transform(keys, 0.5).unwrap();
        assert_eq!(pos.x, 0.5);
    }

    #[test]
    fn time_of_day_hours_track_crosses_midnight_by_shortest_arc() {
        let keys = [
            PropertyKey {
                t: 0.,
                value: SeqValue::F32(23.),
                ease: SeqEase::Linear,
            },
            PropertyKey {
                t: 1.,
                value: SeqValue::F32(1.),
                ease: SeqEase::Linear,
            },
        ];
        assert!(property_path_known(0, "time_of_day.hours"));
        assert!(!property_path_known(3, "time_of_day.hours"));
        let Some(SeqValue::F32(v)) = sample_property_for_path(&keys, "time_of_day.hours", 0.5)
        else {
            panic!("unexpected hour type")
        };
        assert_eq!(v.rem_euclid(24.), 0.);
        assert_eq!(
            sample_property_for_path(&keys, "sun.intensity", 0.5),
            Some(SeqValue::F32(12.))
        );
    }

    /// `sun.azimuth` — кратчайшая дуга в градусах: 170 → −170 через ±180,
    /// а не через 0.
    #[test]
    fn sun_azimuth_interpolates_across_180_seam() {
        let keys = vec![
            PropertyKey {
                t: 0.0,
                value: SeqValue::F32(170.0),
                ease: SeqEase::Linear,
            },
            PropertyKey {
                t: 1.0,
                value: SeqValue::F32(-170.0),
                ease: SeqEase::Linear,
            },
        ];
        let Some(SeqValue::F32(mid)) = sample_property_for_path(&keys, "sun.azimuth", 0.5) else {
            panic!("не F32");
        };
        assert!((mid.abs() - 180.0).abs() < 1e-4, "середина шва: {mid}");
        // Обычные пути остаются линейными.
        let Some(SeqValue::F32(v)) = sample_property_for_path(&keys, "post.exposure", 0.5) else {
            panic!("не F32");
        };
        assert!((v - 0.0).abs() < 1e-5, "линейно: {v}");
    }

    /// v1-файл с новыми полями (roll/тейки) записывается уже как v3.
    #[test]
    fn geseq_writer_bumps_v1_with_new_fields_to_v3() {
        let text = r#"
version: 1
name: legacy_new
duration: 2
tracks:
  - kind: camera
    entity: 1
    keys:
      - { t: 0.0, pos: [0, 1, 0], yaw: 0.0, pitch: 0.0, roll: 0.3 }
takes:
  - name: Дубль 2
    duration: 3.0
    tracks: []
"#;
        let asset = SequenceAsset::from_geseq_str(text).unwrap();
        assert_eq!(asset.version, 1, "чтение не переписывает версию");
        let out = asset.to_geseq_string().unwrap();
        assert!(out.starts_with("version: 3"), "{out}");
        assert!(out.contains("roll:"));
        assert!(out.contains("takes:"));
        assert_eq!(SequenceAsset::from_geseq_str(&out).unwrap().version, 3);
    }
}
