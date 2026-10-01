//! Сцена как данные (этап 14a): файл `.ges` (YAML) ↔ [`SceneData`].
//!
//! Архитектура файла — как в Unigine: единое вложенное дерево нод всех
//! типов (меш/свет/декаль/эмиттер), вложенность = иерархия (родителей
//! по имени больше нет — циклы структурно невозможны). У каждой ноды
//! стабильный id (u64), у ссылок на ассеты — пара «uid + путь» из
//! реестра [`crate::asset_ids`] (аналог Godot): uid выигрывает у пути.
//!
//! Префабы (этап 14b) лягут сюда же: `.gesp` — тот же документ, а патчи
//! адресуют ноды по этим же стабильным id.
//!
//! Файл описывает сцену в авторском TRS-виде — позиция + поворот вокруг Y
//! + масштаб, — а мир собирает из них матрицы тем же [`crate::world::trs`].
//! Сериализуемые типы — зеркала типов приложения/рендера: graphon_render
//! остаётся без serde, формат остаётся авторским (цвет огня = RGB ×
//! intensity, направление солнца — не обязано быть нормализованным).
//!
//! Детерминизм записи (git-мерж): порядок полей задают структуры serde,
//! списки — порядок авторского дерева, дефолтные значения не пишутся,
//! `-0.0` нормализуется ([`decompose_trs`]). Эталон — бин `scenedump`.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

use glam::{Mat4, Vec3, vec3};
use serde::{Deserialize, Serialize};

use graphon_render::mesh::{MeshId, MeshLibrary};
use graphon_render::textures::TextureLibrary;
use graphon_render::snapshot::{
    DecalSnapshot, DirectionalSnapshot, MaterialSnapshot, MAX_DECALS, MAX_INSTANCES,
    MAX_PARTICLE_SYSTEMS, MAX_POINT_LIGHTS,
};
use graphon_render::shader_graph::SgParamValue;

use crate::asset_ids::AssetRegistry;
use crate::particles::{
    ColorGradient, CurveKey, EmitterShape, GradientKey, MinMaxColor, MinMaxCurve,
    ParticleParams,
};
use crate::world::{AudioEmitter, EntityId, MeshInstance, ParticlesNode, PointLight, World, stain, trs};

/// Сцена по умолчанию (путь относительно CWD; переопределяется
/// переменной `GRAPHON_SCENE`).
pub const DEFAULT_SCENE_PATH: &str = "assets/scenes/demo.ges";

/// Имя прыгающего куба: мир находит его анимацию по имени, а не по индексу
/// (индекс 8 стал хрупким ровно в тот момент, когда сцена стала данными).
pub const HOPPER_NAME: &str = "Прыгающий куб";

/// Текущая версия формата .ges.
pub const GES_VERSION: u32 = 1;

// ─── Авторская модель (плоская, живёт в мире) ────────────────────────────

/// Сцена: объекты, свет, солнце, окружение и стартовая камера.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneData {
    pub name: String,
    /// Стартовая орбитальная камера демо-режима.
    pub camera: SceneCamera,
    pub objects: Vec<SceneObject>,
    pub lights: Vec<SceneLight>,
    pub sun: SceneSun,
    pub ambient: SceneAmbient,
    pub decals: Vec<SceneDecal>,
    /// Звук (этап 11b): эмиттеры и глобальные настройки.
    pub audio: Vec<SceneAudioEmitter>,
    pub audio_settings: SceneAudioSettings,
    /// Частицы (этап 17): партикл-системы сцены.
    pub particles: Vec<SceneParticles>,
    /// Пустышки (этап 20): transform-only ноды — носители детей в иерархии.
    pub groups: Vec<SceneGroup>,
    /// Камеры (этап 21a): игровые камеры сцены — Play рендерит из первой
    /// «летающей» (или первой вообще). В иерархии не участвуют (корневые).
    pub cameras: Vec<SceneCameraNode>,
    /// Инстансы префабов (этап 14b).
    pub instances: Vec<SceneInstance>,
    /// Настройки физики (этап 22): гравитация Play-симуляции.
    pub physics: ScenePhysicsSettings,
    /// Плотность тумана у земли (этап 24d): дефолт 0.004 (константа
    /// рендера) — settings.fog не пишется.
    pub fog_density: f32,
    /// Экспозиция композита (этап 24d): дефолт 1.0 — settings.exposure
    /// не пишется.
    pub exposure: f32,
    /// Пост-цепочка (SG7c): ключи .gsg («assets/shader_graphs/x.gsg») в
    /// порядке применения. Пустая — пост-эффектов нет.
    pub post_graphs: Vec<String>,
    /// Оверрайды параметров пост-графов (SG9): ключ .gsg → карта значений.
    pub post_params: BTreeMap<String, BTreeMap<String, SgParamValue>>,
    /// Предупреждения последнего from_ges (uid-подмены, дубли id, ноды
    /// без разделов…) — редактор показывает сводкой после загрузки.
    /// Заполняется только из файла: from_world/demo начинают с пустой.
    pub warnings: Vec<String>,
}

/// Новый стабильный id сущности (реэкспорт реестра — единая точка).
pub fn new_scene_id() -> u64 {
    crate::asset_ids::new_uid()
}

/// Стабильный id сущности инстанса из (id инстанса, id ноды шаблона):
/// детерминирован при каждом спавне/загрузке — в файле не хранится
/// (инстанс свёрнут в одну ноду + патчи). Коллизия с обычными id ~2⁻⁶⁴.
pub fn derived_id(instance_id: u64, template_id: u64) -> u64 {
    splitmix64(instance_id ^ splitmix64(template_id))
}

fn splitmix64(z0: u64) -> u64 {
    let mut z = z0.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Объект сцены: стабильный id + TRS-трансформация + материал.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneObject {
    /// Стабильный id (этап 14a): переживает save/load, адресует объект
    /// для детей (parent) и хозяев эмиттеров (attach).
    pub id: u64,
    pub name: String,
    /// Ссылка на меш: "plane" | "cube" | "sphere" — процедурные, либо
    /// "file:путь#имя" — glTF-меш из файла. Полная строка — ключ
    /// в библиотеке мешей.
    pub mesh: String,
    pub pos: [f32; 3],
    /// Поворот по Эйлеру (порядок YXZ: R = Ry·Rx·Rz) в радианах. В файле —
    /// rot_x/rot_y/rot_z ноды; rot_y alone — прежняя модель (этап 19 добавил
    /// полный поворот, старые сцены без rot_x/rot_z читаются как раньше).
    pub rot_x: f32,
    pub rot_y: f32,
    pub rot_z: f32,
    pub scale: [f32; 3],
    pub material: SceneMaterial,
    /// Прозрачный (стекло): рисуется в forward-пассе.
    pub transparent: bool,
    /// Физика ноды (этап 22): None — сущность вне симуляции.
    pub physics: Option<GesPhysics>,
    /// Поведения геймплея (этап 23): тикаются в Play.
    pub behaviors: Vec<GesBehavior>,
    /// Визуальный скрипт (этап 23b): путь .geb относительно корня ассетов;
    /// None — скрипта нет. В файле — uid-ссылка (GesRef).
    pub behavior_graph: Option<String>,
    /// Видимость (этап 24c): false — не рендерится и без физики в Play
    /// (глаз в «Иерархии»).
    pub enabled: bool,
    /// Родитель в иерархии: id объекта сцены; None — корень. id, а не
    /// имя/индекс: переименования и перестановки его не ломают.
    pub parent: Option<u64>,
}

/// Пустышка (этап 20): transform-only нода — группирует детей и несёт
/// трансформ, ничего не рисует. Аналог dummy-ноды Unigine; в файле —
/// kind: group без payload-раздела. Родитель — id объекта или пустышки.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneGroup {
    pub id: u64,
    pub name: String,
    pub pos: [f32; 3],
    pub rot_x: f32,
    pub rot_y: f32,
    pub rot_z: f32,
    pub scale: [f32; 3],
    pub parent: Option<u64>,
}

/// Камера сцены (этап 21a): позиция + Эйлеров поворот (YXZ) — куда смотрит
/// Play. Параметры проекции и флаг «летящей» камеры (поведение Play —
/// WASD+мышь). Без parent: корневая сущность, иерархия камерам не нужна.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneCameraNode {
    pub id: u64,
    pub name: String,
    pub pos: [f32; 3],
    pub rot_x: f32,
    pub rot_y: f32,
    pub rot_z: f32,
    /// Вертикальный FOV, градусы.
    pub fov: f32,
    pub near: f32,
    pub far: f32,
    /// Поведение Play: WASD+мышь (летящая камера).
    pub fly: bool,
    /// Скорость полёта, мировых единиц в секунду.
    pub speed: f32,
    /// Чувствительность мыши (радиан на пиксель × 100).
    pub sensitivity: f32,
}

/// Дефолты полей камеры в файле (skip_serializing_if по значению).
pub(crate) const DEFAULT_CAM_FOV: f32 = 50.0;
pub(crate) const DEFAULT_CAM_NEAR: f32 = 0.1;
pub(crate) const DEFAULT_CAM_FAR: f32 = 80.0;
pub(crate) const DEFAULT_CAM_SPEED: f32 = 6.0;
/// rad/px × 1000 — как MOUSE_SENS редактора (0.0022 rad/px).
pub(crate) const DEFAULT_CAM_SENSITIVITY: f32 = 2.2;

/// Материал объекта (зеркало [`MaterialSnapshot`] в авторском виде).
#[derive(Clone, Debug, PartialEq)]
pub struct SceneMaterial {
    pub albedo: [f32; 3],
    pub roughness: f32,
    pub metalness: f32,
    /// Emissive = albedo × emissive.
    pub emissive: f32,
    /// Процедурная шахматка по world XZ.
    pub checker: bool,
    /// Доля пропуска (webray-диэлектрик): > 0.5 — стекло.
    pub transmission: f32,
    pub ior: f32,
    /// Ключ альбедо-текстуры в библиотеке ("assets/textures/x.png");
    /// None — без текстуры.
    pub texture: Option<String>,
    /// Шейдер-граф (SG5): путь .gsg относительно корня ассетов; None —
    /// дефолтная поверхность.
    pub shader: Option<String>,
    /// Оверрайды параметров шейдер-графа (SG9): только отличия от дефолтов
    /// ассета — материал-«инстанс» в духе Unigine .mat / UE MaterialInstance.
    pub sg_params: BTreeMap<String, SgParamValue>,
}

impl Default for SceneMaterial {
    fn default() -> Self {
        SceneMaterial {
            albedo: [1.0, 1.0, 1.0],
            roughness: 1.0,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            ior: 1.5,
            texture: None,
            shader: None,
            sg_params: BTreeMap::new(),
        }
    }
}

/// Точечный свет: цвет хранится до умножения на intensity — слайдеры
/// редактора двигают их независимо.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneLight {
    pub id: u64,
    pub name: String,
    pub pos: [f32; 3],
    pub color: [f32; 3],
    pub intensity: f32,
    pub radius: f32,
}

/// Солнце. `dir` — от сцены К солнцу, нормализуется при сборке мира.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct SceneSun {
    pub dir: [f32; 3],
    pub color: [f32; 3],
    pub intensity: f32,
}

/// Заполняющий свет: цвет × gain (приглушение — часть баланса сцены).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct SceneAmbient {
    pub sky: [f32; 3],
    pub sky_gain: f32,
    pub ground: [f32; 3],
    pub ground_gain: f32,
}

/// Плоское пятно-декаль на земле (тонкий бокс, масштаб = диаметр пятна).
#[derive(Clone, Debug, PartialEq)]
pub struct SceneDecal {
    pub id: u64,
    pub center: [f32; 3],
    pub diameter: f32,
    pub color: [f32; 3],
    pub alpha: f32,
    pub roughness: f32,
}

/// Частицы (этап 17, зеркало [`ParticlesNode`]): поведение —
/// [`ParticleParams`] целиком; текстура — ключ библиотеки.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneParticles {
    pub id: u64,
    pub name: String,
    /// id меша-хозяина (attach); None — свободная система.
    pub attach: Option<u64>,
    /// Позиция без хозяина (мир); с хозяином — ЛОКАЛЬНЫЙ offset.
    pub pos: [f32; 3],
    pub params: ParticleParams,
}

/// Инстанс префаба — плоское зеркало для [`SceneData`] (этап 14b):
/// содержимое живёт в .gesp, в сцене — источник, трансформ корня и патчи.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneInstance {
    pub id: u64,
    pub name: String,
    /// Мировая трансформа корня инстанса (авторский TRS).
    pub transform: GesTransform,
    pub source: GesRef,
    pub patches: Vec<GesPatch>,
}

/// Эмиттер звука (зеркало [`AudioEmitter`]): буфер — ключ библиотеки звука
/// («procedural:имя» или путь WAV); attach — id объекта-хозяина.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneAudioEmitter {
    pub id: u64,
    pub name: String,
    pub buffer: String,
    pub attach: Option<u64>,
    /// Позиция без хозяина (мир).
    pub pos: [f32; 3],
    pub gain: f32,
    pub pitch: f32,
    pub looping: bool,
    pub reference_distance: f32,
    pub max_distance: f32,
    /// Громкость сенда в реверб-слот (0..1).
    pub send_reverb: f32,
    /// Громкость сенда в эхо-слот (0..1).
    pub send_echo: f32,
    /// Окклюзия прямого канала (0..1).
    pub occlusion: f32,
}

/// Глобальные настройки звука (зеркало graphon_audio::AudioSettings —
/// graphon_audio остаётся без serde, как graphon_render). Без Copy:
/// ключ пресета — String.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SceneAudioSettings {
    #[serde(default = "default_audio_gain")]
    pub master_gain: f32,
    #[serde(default = "default_doppler")]
    pub doppler_factor: f32,
    /// Пресет реверба: ключ строки ("off"/"room"/"hall"/"cave"/"stadium").
    #[serde(default = "default_reverb_preset")]
    pub reverb_preset: String,
    #[serde(default = "default_reverb_wet")]
    pub reverb_wet: f32,
    /// «Мокрость» эхо-слота (0 — эхо выключено).
    #[serde(default)]
    pub echo_wet: f32,
    #[serde(default)]
    pub echo: SceneEchoParams,
}

/// Параметры эхо-слота (зеркало EchoParams).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct SceneEchoParams {
    /// Задержка отклика, с (0..0.207).
    #[serde(default = "default_echo_delay")]
    pub delay: f32,
    #[serde(default = "default_echo_feedback")]
    pub feedback: f32,
    #[serde(default = "default_echo_damping")]
    pub damping: f32,
}

/// Стартовая орбитальная камера.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct SceneCamera {
    pub orbit_radius: f32,
    pub height: f32,
    pub target: [f32; 3],
}

// ─── Формат .ges: зеркала с uid-ссылками ─────────────────────────────────

/// Корень файла .ges: заголовок сцены, глобальные настройки, дерево нод.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesDocument {
    pub scene: GesHeader,
    pub settings: GesSettings,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<GesNode>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesHeader {
    pub version: u32,
    pub name: String,
}

/// Глобальные настройки (всё, что не нода): камера, солнце, окружение, звук.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesSettings {
    pub camera: SceneCamera,
    pub sun: SceneSun,
    pub ambient: SceneAmbient,
    #[serde(default)]
    pub audio: SceneAudioSettings,
    #[serde(default, skip_serializing_if = "is_default_physics")]
    pub physics: ScenePhysicsSettings,
    /// Плотность тумана (этап 24d): дефолт движка не пишется.
    #[serde(default, skip_serializing_if = "is_default_fog")]
    pub fog: SceneFogSettings,
    /// Экспозиция композита (этап 24d): 1.0 не пишется.
    #[serde(default = "default_exposure", skip_serializing_if = "is_one_exposure")]
    pub exposure: f32,
    /// Пост-цепочка (SG7c): упорядоченные ссылки на .gsg (класс Post) —
    /// fullscreen-пассы до тонмапа. Пустая не пишется.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub post_graphs: Vec<GesRef>,
    /// Оверрайды параметров пост-графов (SG9): rel-путь → карта значений.
    /// Пустая не пишется.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub post_params: BTreeMap<String, BTreeMap<String, SgParamValue>>,
}

/// Туман сцены: плотность у земли (высотный спад — константа рендера).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct SceneFogSettings {
    pub density: f32,
}

impl Default for SceneFogSettings {
    fn default() -> Self {
        Self { density: 0.004 }
    }
}

fn is_default_fog(f: &SceneFogSettings) -> bool {
    *f == SceneFogSettings::default()
}

fn is_one_exposure(e: &f32) -> bool {
    *e == 1.0
}

/// serde-дефолт экспозиции (f32::default = 0.0 не годится).
fn default_exposure() -> f32 {
    1.0
}

/// Нода дерева .ges: тип задаёт обязательный payload-раздел, вложенность —
/// иерархию. transform есть у всех типов (свет/декаль/эмиттер используют
/// позицию; поворот/масштаб им безразличны).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesNode {
    #[serde(default)]
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub kind: GesKind,
    #[serde(default)]
    pub transform: GesTransform,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh: Option<GesMesh>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<GesLight>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decal: Option<GesDecal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<GesAudio>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub particles: Option<GesParticles>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<GesCamera>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physics: Option<GesPhysics>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub behaviors: Vec<GesBehavior>,
    /// Визуальный скрипт (этап 23b): uid-ссылка на .geb (меш-ноды).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub behavior_graph: Option<GesRef>,
    /// Видимость ноды (этап 24c): false пишется, true (дефолт) — нет —
    /// сцены без скрытых нод остаются без нового ключа.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<GesInstance>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<GesNode>,
}

/// Дефолт поля `enabled` — включена (serde default-функция).
fn default_true() -> bool {
    true
}

/// Сериализовать false (true — дефолт, не пишется).
fn is_true(b: &bool) -> bool {
    *b
}

/// Инстанс префаба в файле: источник + список патчей (этап 14b, модель
/// O3DE — инстанс свёрнут, содержимое шаблона не дублируется).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesInstance {
    pub source: GesRef,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub patches: Vec<GesPatch>,
}

/// Патч инстанса: адресует ноду ШАБЛОНА по её стабильному id.
/// Порядок применения = порядок в файле; set по удалённой ноде — warn.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum GesPatch {
    /// Переопределить свойство: prop — путь («transform.pos»,
    /// «material.albedo», «light.intensity», …), value — скаляр/массив.
    Set { node: u64, prop: String, value: serde_yaml_ng::Value },
    /// Вставить ноду (с потомками) как ребёнка ноды node. id ноды в
    /// child — настоящий: он живёт в патче, а не деривируется.
    Add { node: u64, child: GesNode },
    /// Удалить ноду шаблона с потомками (аналог RemovedObjects у Flax).
    Remove { node: u64 },
}

/// Тип ноды.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum GesKind {
    #[default]
    Mesh,
    Light,
    Decal,
    Audio,
    /// Инстанс префаба (этап 14b): свёрнут в одну ноду — источник + патчи.
    /// Старые читатели 14a такой файл не поймут (аддитивное расширение).
    Instance,
    /// Партикл-система (этап 17).
    Particles,
    /// Пустышка (этап 20): transform-only носитель детей. Старые читатели
    /// отвергнут файл (аддитивное расширение, как Instance).
    Group,
    /// Камера (этап 21): игровая камера — Pose + проекция + поведение Play.
    /// Старые читатели отвергнут файл (аддитивное расширение).
    Camera,
}

/// TRS ноды; дефолты не пишутся (позиция 0, поворот 0, масштаб 1).
/// Поворот — Эйлер YXZ в радианах (этап 19; rot_x/rot_z аддитивно к
/// прежнему rot_y — старые файлы читаются, нули не сериализуются).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct GesTransform {
    #[serde(default, skip_serializing_if = "is_zero3")]
    pub pos: [f32; 3],
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub rot_x: f32,
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub rot_y: f32,
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub rot_z: f32,
    // ВАЖНО: default = "default_scale", а не #[serde(default)] — дефолт
    // типа [f32; 3] это [0, 0, 0], а масштаб по умолчанию единичный.
    #[serde(default = "default_scale", skip_serializing_if = "is_one3")]
    pub scale: [f32; 3],
}

fn default_scale() -> [f32; 3] {
    [1.0; 3]
}

impl Default for GesTransform {
    fn default() -> Self {
        Self { pos: [0.0; 3], rot_x: 0.0, rot_y: 0.0, rot_z: 0.0, scale: [1.0; 3] }
    }
}

/// Меш-нода: ссылка на ассет + материал.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesMesh {
    pub source: GesRef,
    #[serde(default)]
    pub transparent: bool,
    #[serde(default)]
    pub material: GesMaterial,
}

/// Материал в файле: как [`SceneMaterial`], но текстура — uid-ссылка.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesMaterial {
    #[serde(default = "default_white3")]
    pub albedo: [f32; 3],
    #[serde(default = "default_roughness")]
    pub roughness: f32,
    #[serde(default)]
    pub metalness: f32,
    #[serde(default)]
    pub emissive: f32,
    #[serde(default)]
    pub checker: bool,
    #[serde(default)]
    pub transmission: f32,
    #[serde(default = "default_ior")]
    pub ior: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<GesRef>,
    /// Шейдер-граф (SG5): uid-ссылка на .gsg.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shader: Option<GesRef>,
    /// Оверрайды параметров графа (SG9); пустая — не пишется.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", rename = "params")]
    pub sg_params: BTreeMap<String, SgParamValue>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesLight {
    #[serde(default = "default_white3")]
    pub color: [f32; 3],
    #[serde(default = "default_one")]
    pub intensity: f32,
    #[serde(default = "default_one")]
    pub radius: f32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesDecal {
    #[serde(default = "default_one")]
    pub diameter: f32,
    #[serde(default = "default_white3")]
    pub color: [f32; 3],
    #[serde(default = "default_one")]
    pub alpha: f32,
    #[serde(default = "default_half")]
    pub roughness: f32,
}

/// Эмиттер в файле: буфер — uid-ссылка; хозяин выражен вложенностью в
/// меш-ноду (attach).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesAudio {
    pub buffer: GesRef,
    #[serde(default = "default_audio_gain")]
    pub gain: f32,
    #[serde(default = "default_audio_pitch")]
    pub pitch: f32,
    #[serde(default = "default_audio_looping")]
    pub looping: bool,
    #[serde(default = "default_ref_distance")]
    pub reference_distance: f32,
    #[serde(default = "default_max_distance")]
    pub max_distance: f32,
    #[serde(default = "default_send_reverb")]
    pub send_reverb: f32,
    #[serde(default = "default_send_echo")]
    pub send_echo: f32,
    #[serde(default)]
    pub occlusion: f32,
}

/// Частицы в файле (этап 17): [`ParticleParams`] инлайнен (flatten —
/// компактный YAML без промежуточного уровня), текстура — uid-ссылка
/// (в params ключ не сериализуется: поле помечено skip в particles.rs).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesParticles {
    #[serde(flatten)]
    pub params: ParticleParams,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<GesRef>,
}

impl Default for GesParticles {
    fn default() -> Self {
        Self { params: ParticleParams::default(), texture: None }
    }
}

/// Камера в файле (этап 21): проекция + поведение Play. Позиция/поворот —
/// в transform ноды. fov — вертикальный, градусы.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesCamera {
    #[serde(default = "default_cam_fov")]
    pub fov: f32,
    #[serde(default = "default_cam_near")]
    pub near: f32,
    #[serde(default = "default_cam_far")]
    pub far: f32,
    /// Поведение Play: WASD+мышь. false не пишется (обычная камера —
    /// статичная точка зрения, например кат-сцена).
    #[serde(default, skip_serializing_if = "is_false")]
    pub fly: bool,
    #[serde(default = "default_cam_speed")]
    pub speed: f32,
    #[serde(default = "default_cam_sensitivity")]
    pub sensitivity: f32,
}

impl Default for GesCamera {
    fn default() -> Self {
        Self {
            fov: default_cam_fov(),
            near: default_cam_near(),
            far: default_cam_far(),
            fly: false,
            speed: default_cam_speed(),
            sensitivity: default_cam_sensitivity(),
        }
    }
}

fn default_cam_fov() -> f32 {
    DEFAULT_CAM_FOV
}

fn default_cam_near() -> f32 {
    DEFAULT_CAM_NEAR
}

fn default_cam_far() -> f32 {
    DEFAULT_CAM_FAR
}

fn default_cam_speed() -> f32 {
    DEFAULT_CAM_SPEED
}

fn default_cam_sensitivity() -> f32 {
    DEFAULT_CAM_SENSITIVITY
}

/// Вид тела физики (payload `physics.body`).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum GesBodyKind {
    /// Не двигается, коллизии держит (пол, стены).
    #[default]
    Static,
    /// Движется под силами (гравитация).
    Dynamic,
    /// Движется скриптом (платформы, персонаж — этап 23).
    Kinematic,
}

/// Форма коллайдера (payload `physics.collider`).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum GesColliderKind {
    /// Полуразмеры = масштаб ноды × 0.5.
    #[default]
    Box,
    /// Радиус = 0.5 × максимальный масштаб ноды.
    Sphere,
    /// Капсула (персонажи).
    Capsule,
}

/// Физика ноды в файле (этап 22): вид тела + коллайдер + масса. Дефолты
/// не пишутся: `physics: {body: dynamic}` = динамический бокс 1 кг.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct GesPhysics {
    #[serde(default)]
    pub body: GesBodyKind,
    #[serde(default)]
    pub collider: GesColliderKind,
    #[serde(default = "default_mass", skip_serializing_if = "is_one_f")]
    pub mass: f32,
}

impl Default for GesPhysics {
    fn default() -> Self {
        Self { body: GesBodyKind::default(), collider: GesColliderKind::default(), mass: 1.0 }
    }
}

fn default_mass() -> f32 {
    1.0
}

fn is_one_f(v: &f32) -> bool {
    *v == 1.0
}

/// Поведение ноды (этап 23): библиотека встроенных компонентов геймплея.
/// Параметры — авторские данные (.ges), состояние (фаза, hp, скорость) —
/// runtime Play и не сериализуется. Список `behaviors:` — композируемый.
// Внутренний тег `type:` — чистый YAML без тегов (!rotate): читается
// любым парсером, автор пишет его без сюрпризов.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GesBehavior {
    /// Вращение вокруг локального origin, градусов/сек по осям.
    Rotate { speed: [f32; 3] },
    /// Маятник вдоль оси: pos = base + axis * sin(phase) * distance.
    #[serde(rename = "pingpong")]
    PingPong { axis: [f32; 3], distance: f32, speed: f32 },
    /// Персонаж (капсула + физика): WASD от InputState, прыжок.
    FpsController { speed: f32, jump_speed: f32 },
    /// Камера следует за нодой: eye = target.pos + offset, взгляд на цель.
    FollowCamera { target: u64, offset: [f32; 3] },
    /// Здоровье (события урона — этап позже).
    Health { hp: f32 },
}

impl Default for GesBehavior {
    fn default() -> Self {
        GesBehavior::Rotate { speed: [0.0, 45.0, 0.0] }
    }
}

/// Настройки физики сцены: гравитация (м/с²). Дефолт не пишется —
/// demo.ges остаётся байт-в-байт.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct ScenePhysicsSettings {
    #[serde(default = "default_gravity", skip_serializing_if = "is_zero_gravity")]
    pub gravity: [f32; 3],
}

impl Default for ScenePhysicsSettings {
    fn default() -> Self {
        Self { gravity: default_gravity() }
    }
}

pub(crate) fn default_gravity() -> [f32; 3] {
    [0.0, -9.81, 0.0]
}

fn is_zero_gravity(v: &[f32; 3]) -> bool {
    *v == default_gravity()
}

fn is_default_physics(v: &ScenePhysicsSettings) -> bool {
    *v == ScenePhysicsSettings::default()
}

/// Ссылка на ассет: uid + путь относительно корня assets/ (этап 14a,
/// реестр Godot-style). uid 0 — «встроенное» (procedural:*); при разборе
/// uid выигрывает у пути, путь — фолбэк с предупреждением. У меш-ссылок
/// грайд «#имя» живёт в пути и переносится на актуальный путь при
/// резолве по uid.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesRef {
    #[serde(default, skip_serializing_if = "is_zero_u")]
    pub uid: u64,
    pub path: String,
}

fn is_zero_u(v: &u64) -> bool {
    *v == 0
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_zero_f(v: &f32) -> bool {
    *v == 0.0
}

fn is_zero3(v: &[f32; 3]) -> bool {
    *v == [0.0; 3]
}

fn is_one3(v: &[f32; 3]) -> bool {
    *v == [1.0; 3]
}

fn default_roughness() -> f32 {
    1.0
}

fn default_ior() -> f32 {
    1.5
}

/// serde-дефолты обязательных-было полей: material.albedo, light, decal —
/// значения те же, что у Default типов (fallback «раздела нет»). Частично
/// записанный раздел больше не отвергает весь файл.
fn default_white3() -> [f32; 3] {
    [1.0; 3]
}

fn default_one() -> f32 {
    1.0
}

fn default_half() -> f32 {
    0.5
}

fn default_audio_gain() -> f32 {
    1.0
}

fn default_audio_pitch() -> f32 {
    1.0
}

fn default_audio_looping() -> bool {
    true
}

fn default_ref_distance() -> f32 {
    1.0
}

fn default_max_distance() -> f32 {
    100.0
}

fn default_doppler() -> f32 {
    1.0
}

fn default_send_reverb() -> f32 {
    0.7
}

fn default_send_echo() -> f32 {
    0.0
}

fn default_reverb_preset() -> String {
    "off".to_string()
}

fn default_reverb_wet() -> f32 {
    0.4
}

fn default_echo_delay() -> f32 {
    0.09
}

fn default_echo_feedback() -> f32 {
    0.35
}

fn default_echo_damping() -> f32 {
    0.3
}

impl Default for SceneEchoParams {
    fn default() -> Self {
        Self { delay: 0.09, feedback: 0.35, damping: 0.3 }
    }
}

impl Default for SceneAudioSettings {
    fn default() -> Self {
        Self {
            master_gain: 1.0,
            doppler_factor: 1.0,
            reverb_preset: "off".to_string(),
            reverb_wet: 0.4,
            echo_wet: 0.0,
            echo: SceneEchoParams::default(),
        }
    }
}

impl Default for GesMesh {
    fn default() -> Self {
        Self {
            source: GesRef { uid: 0, path: "procedural:cube".to_string() },
            transparent: false,
            material: GesMaterial::default(),
        }
    }
}

impl Default for GesLight {
    fn default() -> Self {
        Self { color: [1.0; 3], intensity: 1.0, radius: 1.0 }
    }
}

impl Default for GesDecal {
    fn default() -> Self {
        Self { diameter: 1.0, color: [1.0; 3], alpha: 1.0, roughness: 0.5 }
    }
}

impl Default for GesAudio {
    fn default() -> Self {
        Self {
            buffer: GesRef { uid: 0, path: "procedural:silence".to_string() },
            gain: 1.0,
            pitch: 1.0,
            looping: true,
            reference_distance: 1.0,
            max_distance: 100.0,
            send_reverb: 0.7,
            send_echo: 0.0,
            occlusion: 0.0,
        }
    }
}

impl Default for GesMaterial {
    fn default() -> Self {
        Self {
            albedo: [1.0; 3],
            roughness: 1.0,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            ior: 1.5,
            texture: None,
            shader: None,
            sg_params: BTreeMap::new(),
        }
    }
}

// ─── Ссылки: ключи библиотек ↔ GesRef ────────────────────────────────────

/// Нормализация -0.0 → 0.0: разбор матриц даёт −0 в компонентах, а
/// сериализатор честно пишет «−0.0» — шум в git-диффах.
pub(crate) fn trim_zero(v: f32) -> f32 {
    if v == 0.0 { 0.0 } else { v }
}

fn trim_zero3(v: [f32; 3]) -> [f32; 3] {
    [trim_zero(v[0]), trim_zero(v[1]), trim_zero(v[2])]
}

/// Путь ассета из GesRef: uid выигрывает у пути (реестр), суффикс
/// «#имя» меш-ссылки переносится на актуальный путь.
pub(crate) fn resolve_ref(reg: &AssetRegistry, r: &GesRef) -> String {
    let mut discarded = Vec::new();
    resolve_ref_into(reg, r, &mut discarded)
}

/// То же с накоплением предупреждений: загрузка сцены собирает их для
/// сводки редактора (resolve_ref вне загрузки просто логирует).
fn resolve_ref_into(reg: &AssetRegistry, r: &GesRef, warnings: &mut Vec<String>) -> String {
    if r.uid != 0 {
        match reg.path_of(r.uid) {
            Some(rel) => {
                return match r.path.split_once('#') {
                    Some((_, name)) => format!("{rel}#{name}"),
                    None => rel.to_string(),
                };
            }
            None => {
                let message =
                    format!("ассет uid {} не найден в реестре — путь-фолбэк «{}»", r.uid, r.path);
                log::warn!("{message}");
                warnings.push(message);
            }
        }
    }
    r.path.clone()
}

/// Ключ меша в библиотеке из GesRef: "procedural:X" → "X" (голые
/// "plane"/"cube"/"sphere" из рук — тоже процедурные), иначе
/// "file:путь[#имя]".
fn mesh_key(reg: &AssetRegistry, r: &GesRef) -> String {
    let mut discarded = Vec::new();
    mesh_key_into(reg, r, &mut discarded)
}

/// То же с накоплением предупреждений (uid-фолбэки — в сводку загрузки).
fn mesh_key_into(reg: &AssetRegistry, r: &GesRef, warnings: &mut Vec<String>) -> String {
    let path = resolve_ref_into(reg, r, warnings);
    let procedural = path.strip_prefix("procedural:").unwrap_or(&path);
    match procedural {
        "plane" | "cube" | "sphere" => procedural.to_string(),
        _ => format!("file:{path}"),
    }
}

/// GesRef из ключа меша в библиотеке: "plane" → "procedural:plane",
/// "file:meshes/x.glb#Body" → путь "meshes/x.glb#Body" + uid из реестра.
fn mesh_ref(key: &str, reg: Option<&AssetRegistry>) -> GesRef {
    match key {
        "plane" | "cube" | "sphere" => GesRef { uid: 0, path: format!("procedural:{key}") },
        _ => {
            let body = key.strip_prefix("file:").unwrap_or(key);
            let rel = body.split('#').next().unwrap_or(body);
            let uid = reg.and_then(|r| r.uid_of(rel)).unwrap_or(0);
            GesRef { uid, path: body.to_string() }
        }
    }
}

/// Ключ ассета в библиотеке из GesRef: текстуры/звук живут под префиксом
/// "assets/" (procedural:* и уже полные пути — как есть).
fn asset_key(reg: &AssetRegistry, r: &GesRef) -> String {
    let mut discarded = Vec::new();
    asset_key_into(reg, r, &mut discarded)
}

/// То же с накоплением предупреждений (uid-фолбэки — в сводку загрузки).
fn asset_key_into(reg: &AssetRegistry, r: &GesRef, warnings: &mut Vec<String>) -> String {
    let path = resolve_ref_into(reg, r, warnings);
    if path.starts_with("procedural:") || path.starts_with("assets/") {
        path
    } else {
        format!("assets/{path}")
    }
}

/// GesRef из ключа текстуры/звука: путь в файле — относительно assets/.
fn asset_ref(key: &str, reg: Option<&AssetRegistry>) -> GesRef {
    let rel = key.strip_prefix("assets/").unwrap_or(key);
    let uid = reg.and_then(|r| r.uid_of(rel)).unwrap_or(0);
    GesRef { uid, path: rel.to_string() }
}

fn ges_material(m: &SceneMaterial, reg: Option<&AssetRegistry>) -> GesMaterial {
    GesMaterial {
        albedo: m.albedo,
        roughness: m.roughness,
        metalness: m.metalness,
        emissive: m.emissive,
        checker: m.checker,
        transmission: m.transmission,
        ior: m.ior,
        texture: m.texture.as_ref().map(|t| asset_ref(t, reg)),
        shader: m.shader.as_ref().map(|t| asset_ref(t, reg)),
        sg_params: m.sg_params.clone(),
    }
}

fn scene_material(g: &GesMaterial, reg: &AssetRegistry) -> SceneMaterial {
    SceneMaterial {
        albedo: g.albedo,
        roughness: g.roughness,
        metalness: g.metalness,
        emissive: g.emissive,
        checker: g.checker,
        transmission: g.transmission,
        ior: g.ior,
        texture: g.texture.as_ref().map(|t| asset_key(reg, t)),
        shader: g.shader.as_ref().map(|t| asset_key(reg, t)),
        sg_params: g.sg_params.clone(),
    }
}

/// Ссылка на меш: "plane" | "cube" | "sphere" — процедурные, либо
/// "file:путь#имя" — меш из файла: glTF/GLB или .blend (этап 7c, Blender
/// конвертирует при загрузке; "#имя" опционально — берётся первый меш
/// файла). Полная строка служит ключом в библиотеке.
/// Разбор ссылки в хэндл — [`resolve_mesh`].
pub(crate) fn resolve_mesh(library: &MeshLibrary, mesh: &str) -> MeshId {
    match mesh {
        "plane" => MeshId::PLANE,
        "cube" => MeshId::CUBE,
        "sphere" => MeshId::SPHERE,
        _ => library.id_of(mesh).unwrap_or_else(|| {
            log::warn!("меш «{mesh}» не найден в библиотеке — куб-заглушка");
            MeshId::CUBE
        }),
    }
}

/// TRS-разбор матрицы мира: (позиция, эйлеров поворот YXZ в радианах,
/// масштаб). Порядок YXZ — канонический для движка: композиция в [`trs`]
/// (world.rs) строит ровно Ry·Rx·Rz, поэтому разбор точен для любых
/// трансформ, собранных из файла. -0.0 нормализуется.
pub fn decompose_trs(m: Mat4) -> (glam::Vec3, glam::Vec3, glam::Vec3) {
    use glam::EulerRot;
    let (scale, rot, pos) = m.to_scale_rotation_translation();
    // glam возвращает углы В ПОРЯДКЕ ИМЕНИ варианта: YXZ → (y, x, z).
    let (ey, ex, ez) = rot.to_euler(EulerRot::YXZ);
    (
        vec3(trim_zero(pos.x), trim_zero(pos.y), trim_zero(pos.z)),
        vec3(trim_zero(ex), trim_zero(ey), trim_zero(ez)),
        vec3(trim_zero(scale.x), trim_zero(scale.y), trim_zero(scale.z)),
    )
}

// ─── SceneData: демо, валидация, файл ────────────────────────────────────

impl SceneData {
    /// Пустая сцена (этап 24d, «Новая сцена» редактора): ни объектов, ни
    /// пола — сетка редактора и небо. Настройки — дефолты.
    pub fn empty() -> Self {
        Self {
            name: "Новая сцена".into(),
            camera: SceneCamera { orbit_radius: 0.0, height: 0.0, target: [0.0; 3] },
            objects: Vec::new(),
            lights: Vec::new(),
            sun: SceneSun { dir: [0.0; 3], color: [0.0; 3], intensity: 0.0 },
            ambient: SceneAmbient {
                sky: [0.0; 3],
                sky_gain: 0.0,
                ground: [0.0; 3],
                ground_gain: 0.0,
            },
            decals: Vec::new(),
            audio: Vec::new(),
            audio_settings: SceneAudioSettings::default(),
            particles: Vec::new(),
            groups: Vec::new(),
            cameras: Vec::new(),
            instances: Vec::new(),
            physics: ScenePhysicsSettings::default(),
            fog_density: SceneFogSettings::default().density,
            exposure: 1.0,
            post_graphs: Vec::new(),
            post_params: BTreeMap::new(),
            warnings: Vec::new(),
        }
    }

    /// Демо-сцена фазы 1 — точный порт сцены, жившей кодом в `World::new`.
    /// Значения бит-в-бит совпадают с прежними, поэтому откат на встроенную
    /// сцену при недоступности файла не меняет картинку. id — стабильные
    /// малые числа: файл demo.ges генерируется бином `scenedump` из этих же
    /// значений (тест сравнивает байт-в-байт).
    pub fn demo() -> Self {
        let checker_gray = SceneMaterial {
        sg_params: BTreeMap::new(),
            albedo: [0.7, 0.7, 0.7],
            roughness: 0.9,
            metalness: 0.0,
            emissive: 0.0,
            checker: true,
            transmission: 0.0,
            ior: 1.5,
            texture: None,
        shader: None,
        };
        let clay = SceneMaterial {
        sg_params: BTreeMap::new(),
            albedo: [0.78, 0.36, 0.20],
            roughness: 0.5,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            ior: 1.5,
            texture: None,
        shader: None,
        };
        let rough_blue = SceneMaterial {
        sg_params: BTreeMap::new(),
            albedo: [0.18, 0.42, 0.85],
            roughness: 0.55,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            ior: 1.5,
            texture: None,
        shader: None,
        };
        let metal = SceneMaterial {
        sg_params: BTreeMap::new(),
            albedo: [0.95, 0.93, 0.90],
            roughness: 0.22,
            metalness: 1.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            ior: 1.5,
            texture: None,
        shader: None,
        };
        let glowing = SceneMaterial {
        sg_params: BTreeMap::new(),
            albedo: [1.0, 0.45, 0.10],
            roughness: 1.0,
            metalness: 0.0,
            emissive: 6.0,
            checker: false,
            transmission: 0.0,
            ior: 1.5,
            texture: None,
        shader: None,
        };
        // webray KDielectricMat: прозрачность, ior 1.5 (стекло).
        let glass = SceneMaterial {
        sg_params: BTreeMap::new(),
            albedo: [1.0, 1.0, 1.0],
            roughness: 0.05,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 1.0,
            ior: 1.5,
            texture: None,
        shader: None,
        };
        let obj = |name: &str, mesh: &str, pos: [f32; 3], rot_y: f32, scale: [f32; 3], material: &SceneMaterial, transparent: bool| {
            SceneObject {
                // id проставляются ниже сквозной нумерацией: объекты 1..9
                // (прыгун — 9), свет 10..19, декали 20..22, эмиттеры 23..24.
                id: 0,
                name: name.to_string(),
                mesh: mesh.to_string(),
                pos,
                rot_x: 0.0,
                rot_y,
                rot_z: 0.0,
                scale,
                material: material.clone(),
                transparent,
                physics: None,
                behaviors: Vec::new(),
                behavior_graph: None,
                enabled: true,
                parent: None,
            }
        };
        let light = |name: &str, pos: [f32; 3], color: [f32; 3], intensity: f32, radius: f32| {
            SceneLight { id: 0, name: name.to_string(), pos, color, intensity, radius }
        };
        // Прыгун — девятый объект (id 9): эмиттер «радара» прицеплен к нему.
        let hopper_id = 9;

        let mut scene = Self {
            name: "Демо-сцена фазы 1".to_string(),
            camera: SceneCamera {
                orbit_radius: 9.5,
                height: 4.4,
                target: [0.0, 0.9, 0.0],
            },
            objects: vec![
                // Земля-шахматка.
                obj("Пол", "plane", [0.0, 0.0, 0.0], 0.0, [24.0, 1.0, 24.0], &checker_gray, false),
                // Глиняный куб.
                obj("Глиняный куб", "cube", [0.0, 0.8, 0.0], 0.6, [1.6, 1.6, 1.6], &clay, false),
                // Грубая синяя сфера.
                obj("Синяя сфера", "sphere", [2.3, 1.0, 1.4], 0.0, [1.0, 1.0, 1.0], &rough_blue, false),
                // Металлическая сфера.
                obj("Металлическая сфера", "sphere", [-2.4, 1.0, 0.9], 0.0, [1.0, 1.0, 1.0], &metal, false),
                // Эмиттер (светится через MRT0 LightBuffer — приём Flax).
                obj("Эмиттер", "sphere", [0.4, 0.35, 2.7], 0.0, [0.28, 0.28, 0.28], &glowing, false),
                // Стеклянная сфера (webray-диэлектрик): realtime — forward-пасс,
                // прокси/path tracer — transmission=1, ior 1.5.
                obj("Стеклянная сфера", "sphere", [-1.2, 0.85, 3.2], 0.0, [0.85, 0.85, 0.85], &glass, true),
                // Дальняя стена из кубов — показывает каскады теней вдали.
                obj("Дальний куб (запад)", "cube", [-7.0, 1.25, -6.5], 0.25, [2.5, 2.5, 2.5], &clay, false),
                obj("Дальний куб (восток)", "cube", [6.5, 1.0, -7.5], -0.4, [2.0, 2.0, 2.0], &rough_blue, false),
                // Прыгающий куб — движущийся объект для velocity/TAA. Стартовая
                // поза = moving_cube_transform(0.0): (0, 0.85, 1.6), yaw 0.
                obj(HOPPER_NAME, "cube", [0.0, 0.85, 1.6], 0.0, [0.9, 0.9, 0.9], &clay, false),
            ],
            lights: vec![
                // Статичный холодный.
                light("Холодный статичный", [3.5, 0.5, -2.6], [0.10, 0.55, 0.85], 7.0, 7.0),
                // Тёплый, орбитальный (живое доказательство динамического света).
                light("Тёплый орбитальный", [0.0, 0.0, 0.0], [1.0, 0.55, 0.18], 8.0, 8.0),
                // Аномальные огни (кластеризация сняла кап в 8 — их 10).
                light("Аномальная бирюза", [3.4, 0.4, 2.6], [0.05, 0.75, 0.62], 6.0, 4.5),
                light("Аномальная ржавая", [-3.8, 0.4, 3.1], [0.75, 0.28, 0.06], 6.0, 4.5),
                light("Аномальная лиловая", [0.2, 0.4, -4.4], [0.45, 0.12, 0.65], 6.0, 4.5),
                light("Западная синяя", [-6.0, 0.5, 5.5], [0.10, 0.55, 0.85], 5.0, 5.0),
                light("Восточная красная", [6.8, 0.5, 4.8], [0.85, 0.12, 0.30], 5.0, 5.0),
                light("Западная лаймовая", [-5.5, 0.6, -3.0], [0.55, 0.75, 0.10], 5.0, 5.0),
                light("Восточная янтарная", [7.5, 0.6, -3.5], [0.80, 0.60, 0.10], 5.0, 5.0),
                light("Северная пурпурная", [0.0, 0.5, -8.0], [0.55, 0.10, 0.80], 5.0, 5.0),
            ],
            sun: SceneSun {
                // Солнце в 10:00: 55.75° с.ш., равноденствие (δ≈0), часовой
                // угол −30° → высота ≈29°, азимут ≈145° (юго-восток).
                // Оси сцены: +X — восток, +Z — юг. Ненормализован —
                // нормализуется при сборке мира.
                dir: [0.500, 0.487, 0.716],
                color: [1.0, 0.94, 0.86],
                // 8.0 при высоте 29°: яркий утренний свет с явным контрастом —
                // заполняющий свет (ambient/огни/небо) заметно слабее прямого
                // солнца, тень читается тенью. Зеркало: pathtrace.rs sun().
                intensity: 8.0,
            },
            // Заполняющий свет приглушён в ~4 раза относительно исходных
            // 0.45/0.30 (те заливали тень до ~60% яркости света).
            ambient: SceneAmbient {
                sky: [0.34, 0.46, 0.66],
                sky_gain: 0.12,
                ground: [0.32, 0.26, 0.20],
                ground_gain: 0.08,
            },
            decals: vec![
                // Аномальные пятна на земле: бирюзовая, ржавая, лиловая.
                SceneDecal { id: 20, center: [3.4, 0.03, 2.6], diameter: 3.2, color: [0.05, 0.65, 0.55], alpha: 0.85, roughness: 0.15 },
                SceneDecal { id: 21, center: [-3.8, 0.03, 3.1], diameter: 4.0, color: [0.60, 0.22, 0.05], alpha: 0.9, roughness: 0.85 },
                SceneDecal { id: 22, center: [0.2, 0.03, -4.4], diameter: 3.6, color: [0.38, 0.10, 0.55], alpha: 0.8, roughness: 0.40 },
            ],
            // Звук демо-сцены (этап 11b): «радар» прыгуна слышен как источник
            // 3D (бегает с кубом), гул — стационарный на западе. Оба буфера —
            // процедурные (бинарные ассеты в репо не возим).
            audio: vec![
                SceneAudioEmitter {
                    id: 23,
                    name: "Радар прыгуна".to_string(),
                    buffer: "procedural:ping".to_string(),
                    attach: Some(hopper_id),
                    pos: [0.0; 3],
                    gain: 0.35,
                    pitch: 1.0,
                    looping: true,
                    reference_distance: 2.0,
                    max_distance: 40.0,
                    send_reverb: 0.8,
                    send_echo: 0.0,
                    occlusion: 0.0,
                },
                SceneAudioEmitter {
                    id: 24,
                    name: "Гул запада".to_string(),
                    buffer: "procedural:hum".to_string(),
                    attach: None,
                    pos: [-4.0, 0.6, 2.0],
                    gain: 0.3,
                    pitch: 1.0,
                    looping: true,
                    reference_distance: 1.5,
                    max_distance: 30.0,
                    send_reverb: 0.6,
                    // Эхо-демо: «гул отражается от дальней стены» — слышно,
                    // что сенд эха пер-источниковый (радар в эхо не ходит).
                    send_echo: 0.6,
                    occlusion: 0.0,
                },
            ],
            audio_settings: SceneAudioSettings {
                master_gain: 1.0,
                doppler_factor: 1.0,
                reverb_preset: "room".to_string(),
                reverb_wet: 0.45,
                echo_wet: 0.5,
                echo: SceneEchoParams { delay: 0.09, feedback: 0.35, damping: 0.3 },
            },
            // Частицы демо-сцены (этап 17): «Костёр» у светящегося эмиттера.
            // Без текстуры (белый слой) — демо не тащит бинарные ассеты,
            // как и звук (procedural). Цвета — HDR: огонь светится, а не
            // «красит» (аддитивный блендинг в HDR LightBuffer).
            particles: vec![SceneParticles {
                id: 25,
                name: "Костёр".to_string(),
                attach: None,
                pos: [1.3, 0.05, 2.9],
                params: ParticleParams {
                    capacity: 256,
                    spawn_rate: 60.0,
                    texture: Some("procedural:soft".to_string()),
                    shape: EmitterShape::Cone { radius: 0.18, angle: 14.0 },
                    speed: MinMaxCurve::between(1.0, 1.8),
                    lifetime: MinMaxCurve::between(0.6, 1.1),
                    size: MinMaxCurve::between(0.18, 0.3),
                    size_over_lifetime: MinMaxCurve::Curve {
                        keys: vec![CurveKey(0.0, 1.0), CurveKey(1.0, 0.2)],
                    },
                    start_color: MinMaxColor::Two(
                        [3.2, 1.8, 0.5, 1.0],
                        [2.4, 0.9, 0.15, 1.0],
                    ),
                    color_over_lifetime: ColorGradient {
                        keys: vec![
                            GradientKey { t: 0.0, color: [3.2, 2.6, 1.5, 0.9] },
                            GradientKey { t: 0.6, color: [3.0, 1.2, 0.22, 0.55] },
                            GradientKey { t: 1.0, color: [1.0, 0.2, 0.04, 0.0] },
                        ],
                    },
                    ..ParticleParams::default()
                },
            }],
            groups: Vec::new(),
            cameras: Vec::new(),
            instances: Vec::new(),
            physics: ScenePhysicsSettings::default(),
            fog_density: SceneFogSettings::default().density,
            exposure: 1.0,
            post_graphs: Vec::new(),
            post_params: BTreeMap::new(),
            warnings: Vec::new(),
        };
        // Сквозные стабильные id: объекты 1..=9, свет 10..=19.
        for (i, o) in scene.objects.iter_mut().enumerate() {
            o.id = i as u64 + 1;
        }
        for (i, l) in scene.lights.iter_mut().enumerate() {
            l.id = 10 + i as u64;
        }
        scene
    }

    /// Сцена влезает в капы рендера (snapshot.rs): инстансы/огни/декали.
    /// Меши и текстуры капа не имеют — раскладка рендера растёт с
    /// библиотеками (ensure_cull_capacity / ensure_textures).
    pub fn validate(&self) -> Result<(), String> {
        if self.objects.len() > MAX_INSTANCES {
            return Err(format!(
                "объектов {} — кап рендера {MAX_INSTANCES}",
                self.objects.len()
            ));
        }
        if self.lights.len() > MAX_POINT_LIGHTS {
            return Err(format!(
                "огней {} — кап рендера {MAX_POINT_LIGHTS}",
                self.lights.len()
            ));
        }
        if self.decals.len() > MAX_DECALS {
            return Err(format!(
                "декалей {} — кап рендера {MAX_DECALS}",
                self.decals.len()
            ));
        }
        if self.particles.len() > MAX_PARTICLE_SYSTEMS {
            return Err(format!(
                "партикл-систем {} — кап рендера {MAX_PARTICLE_SYSTEMS}",
                self.particles.len()
            ));
        }
        self.warn_references();
        Ok(())
    }

    /// Битые ссылки (id родителя/хозяина не существует) — НЕ ошибки:
    /// мир деградирует мягко (объект станет корнем, эмиттер — бездомным).
    /// Здесь — ранний сигнал автору сцены. Циклов в parent не бывает:
    /// в файле иерархия — вложенность, из дерева цикл не читается.
    fn warn_references(&self) {
        let mut ids: HashSet<u64> = self.objects.iter().map(|o| o.id).collect();
        ids.extend(self.groups.iter().map(|g| g.id));
        for o in &self.objects {
            if let Some(p) = o.parent {
                if !ids.contains(&p) {
                    log::warn!("сцена: «{}» — родитель id {p} не найден, объект станет корнем", o.name);
                }
            }
        }
        for g in &self.groups {
            if let Some(p) = g.parent {
                if !ids.contains(&p) {
                    log::warn!("сцена: пустышка «{}» — родитель id {p} не найден, станет корнем", g.name);
                }
            }
        }
        for e in &self.audio {
            if let Some(a) = e.attach {
                if !ids.contains(&a) {
                    log::warn!("сцена: эмиттер «{}» — хозяин id {a} не найден, играет в своей позиции", e.name);
                }
            }
        }
        for p in &self.particles {
            if let Some(a) = p.attach {
                if !ids.contains(&a) {
                    log::warn!("сцена: частицы «{}» — хозяин id {a} не найден, работают в своей позиции", p.name);
                }
            }
        }
    }

    /// Красивый YAML (авторский формат, diff-friendly).
    pub fn to_ges_string(&self, assets: Option<&AssetRegistry>) -> Result<String, String> {
        serde_yaml_ng::to_string(&self.to_ges(assets))
            .map_err(|e| format!("сериализация GES: {e}"))
    }

    /// Разбор YAML + валидация капов.
    pub fn from_ges_str(src: &str, assets: &AssetRegistry) -> Result<Self, String> {
        let doc: GesDocument =
            serde_yaml_ng::from_str(src).map_err(|e| format!("разбор GES: {e}"))?;
        Self::from_ges(doc, assets)
    }

    /// Загрузка из файла (ошибка уже содержит путь).
    pub fn load(path: &str, assets: &AssetRegistry) -> Result<Self, String> {
        let src = fs::read_to_string(path).map_err(|e| format!("чтение {path}: {e}"))?;
        Self::from_ges_str(&src, assets).map_err(|e| format!("{path}: {e}"))
    }

    /// Запись в файл (родительский каталог создаётся).
    pub fn save_ges(&self, path: &str, assets: Option<&AssetRegistry>) -> Result<(), String> {
        let body = self.to_ges_string(assets)?;
        if let Some(parent) = Path::new(path).parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| format!("создание {parent:?}: {e}"))?;
            }
        }
        fs::write(path, body).map_err(|e| format!("запись {path}: {e}"))
    }

    /// Дерево .ges из плоской сцены: объекты — вложенностью по parent-id,
    /// свет/декали — корневые ноды, эмиттеры — корневые либо дети своих
    /// хозяев (attach). Порядок корней: объекты, свет, декали, звук.
    pub fn to_ges(&self, assets: Option<&AssetRegistry>) -> GesDocument {
        let mut nodes: Vec<GesNode> = Vec::new();
        // Корни: объекты и пустышки — без родителя, родитель не найден или
        // сам на себе (руками собранная сцена могла что угодно; циклы
        // разрежутся выпадением непосещённых в корни ниже).
        let mut by_id: HashSet<u64> = self.objects.iter().map(|o| o.id).collect();
        by_id.extend(self.groups.iter().map(|g| g.id));
        let is_root = |parent: Option<u64>, id: u64| match parent {
            None => true,
            Some(p) => !by_id.contains(&p) || p == id,
        };
        let mut emitted = vec![false; self.objects.len()];
        let mut emitted_g = vec![false; self.groups.len()];
        let mut stack: HashSet<u64> = HashSet::new();
        for (i, o) in self.objects.iter().enumerate() {
            if is_root(o.parent, o.id) {
                nodes.push(tree_node(
                    self,
                    assets,
                    SceneNodeRef::Object(i),
                    &mut emitted,
                    &mut emitted_g,
                    &mut stack,
                ));
            }
        }
        for (j, g) in self.groups.iter().enumerate() {
            if is_root(g.parent, g.id) {
                nodes.push(tree_node(
                    self,
                    assets,
                    SceneNodeRef::Group(j),
                    &mut emitted,
                    &mut emitted_g,
                    &mut stack,
                ));
            }
        }
        for i in 0..self.objects.len() {
            if !emitted[i] {
                nodes.push(tree_node(
                    self,
                    assets,
                    SceneNodeRef::Object(i),
                    &mut emitted,
                    &mut emitted_g,
                    &mut stack,
                ));
            }
        }
        for j in 0..self.groups.len() {
            if !emitted_g[j] {
                nodes.push(tree_node(
                    self,
                    assets,
                    SceneNodeRef::Group(j),
                    &mut emitted,
                    &mut emitted_g,
                    &mut stack,
                ));
            }
        }
        // Камеры (этап 21): корневые ноды kind: camera.
        for c in &self.cameras {
            nodes.push(GesNode {
                id: c.id,
                name: c.name.clone(),
                kind: GesKind::Camera,
                transform: GesTransform {
                    pos: trim_zero3(c.pos),
                    rot_x: trim_zero(c.rot_x),
                    rot_y: trim_zero(c.rot_y),
                    rot_z: trim_zero(c.rot_z),
                    scale: [1.0; 3],
                },
                physics: None,
                behaviors: Vec::new(),
                behavior_graph: None,
                enabled: true,
                mesh: None,
                light: None,
                decal: None,
                audio: None,
                particles: None,
                camera: Some(GesCamera {
                    fov: c.fov,
                    near: c.near,
                    far: c.far,
                    fly: c.fly,
                    speed: c.speed,
                    sensitivity: c.sensitivity,
                }),
                instance: None,
                children: Vec::new(),
            });
        }
        // Свет и декали — корневые ноды.
        for l in &self.lights {
            nodes.push(GesNode {
                id: l.id,
                name: l.name.clone(),
                kind: GesKind::Light,
                transform: GesTransform { pos: trim_zero3(l.pos), ..Default::default() },
                mesh: None,
                light: Some(GesLight { color: l.color, intensity: l.intensity, radius: l.radius }),
                decal: None,
                audio: None,
                particles: None,
                instance: None,
                camera: None,
                physics: None,
                behaviors: Vec::new(),
                behavior_graph: None,
                enabled: true,
                children: Vec::new(),
            });
        }
        for d in &self.decals {
            nodes.push(GesNode {
                id: d.id,
                name: format!("Декаль {}", d.id),
                kind: GesKind::Decal,
                transform: GesTransform { pos: trim_zero3(d.center), ..Default::default() },
                mesh: None,
                light: None,
                decal: Some(GesDecal {
                    diameter: d.diameter,
                    color: d.color,
                    alpha: d.alpha,
                    roughness: d.roughness,
                }),
                audio: None,
                particles: None,
                instance: None,
                camera: None,
                physics: None,
                behaviors: Vec::new(),
                behavior_graph: None,
                enabled: true,
                children: Vec::new(),
            });
        }
            // Эмиттеры: с хозяином — ребёнок меш-ноды, без — корень.
            for e in &self.audio {
                let node = GesNode {
                    id: e.id,
                    name: e.name.clone(),
                    kind: GesKind::Audio,
                    transform: GesTransform { pos: trim_zero3(e.pos), ..Default::default() },
                    mesh: None,
                    light: None,
                    decal: None,
                instance: None,
                camera: None,
                physics: None,
                behaviors: Vec::new(),
                behavior_graph: None,
                enabled: true,
                audio: Some(GesAudio {
                        buffer: asset_ref(&e.buffer, assets),
                        gain: e.gain,
                        pitch: e.pitch,
                        looping: e.looping,
                        reference_distance: e.reference_distance,
                        max_distance: e.max_distance,
                        send_reverb: e.send_reverb,
                        send_echo: e.send_echo,
                        occlusion: e.occlusion,
                    }),
                    particles: None,
                    children: Vec::new(),
                };
                let mut node = Some(node);
                if let Some(aid) = e.attach {
                    match find_attach_host_mut(&mut nodes, aid) {
                        Some(host) => host.children.push(node.take().expect("node ещё не вложен")),
                        None => log::warn!(
                            "сцена: эмиттер «{}» — хозяин id {aid} не найден, нода уйдёт в корень",
                            e.name
                        ),
                    }
                }
                if let Some(node) = node {
                    nodes.push(node);
                }
            }
        // Частицы (этап 17): та же семантика attach — с хозяином нода
        // вкладывается в меш, без — корень.
        for pn in &self.particles {
            let node = GesNode {
                id: pn.id,
                name: pn.name.clone(),
                kind: GesKind::Particles,
                transform: GesTransform { pos: trim_zero3(pn.pos), ..Default::default() },
                mesh: None,
                light: None,
                decal: None,
                audio: None,
                particles: Some(GesParticles {
                    params: pn.params.clone(),
                    texture: pn.params.texture.as_ref().map(|t| asset_ref(t, assets)),
                }),
                instance: None,
                camera: None,
                physics: None,
                behaviors: Vec::new(),
                behavior_graph: None,
                enabled: true,
                children: Vec::new(),
            };
            let mut node = Some(node);
            if let Some(aid) = pn.attach {
                match find_attach_host_mut(&mut nodes, aid) {
                    Some(host) => host.children.push(node.take().expect("node ещё не вложен")),
                    None => log::warn!(
                        "сцена: частицы «{}» — хозяин id {aid} не найден, нода уйдёт в корень",
                        pn.name
                    ),
                }
            }
            if let Some(node) = node {
                nodes.push(node);
            }
        }
        // Инстансы префабов (14b): свёрнутые ноды с источником и патчами.
        for inst in &self.instances {
            nodes.push(GesNode {
                id: inst.id,
                name: inst.name.clone(),
                kind: GesKind::Instance,
                transform: inst.transform,
                mesh: None,
                light: None,
                decal: None,
                audio: None,
                particles: None,
                camera: None,
                physics: None,
                behaviors: Vec::new(),
                behavior_graph: None,
                enabled: true,
                instance: Some(GesInstance {
                    source: inst.source.clone(),
                    patches: inst.patches.clone(),
                }),
                children: Vec::new(),
            });
        }

        GesDocument {
            scene: GesHeader { version: GES_VERSION, name: self.name.clone() },
            settings: GesSettings {
                camera: self.camera,
                sun: self.sun,
                ambient: self.ambient,
                audio: self.audio_settings.clone(),
                physics: self.physics,
                fog: SceneFogSettings { density: self.fog_density },
                exposure: self.exposure,
                post_graphs: self
                    .post_graphs
                    .iter()
                    .map(|k| asset_ref(k, assets))
                    .collect(),
                post_params: self
                    .post_params
                    .iter()
                    .map(|(k, v)| {
                        (k.strip_prefix("assets/").unwrap_or(k).to_string(), v.clone())
                    })
                    .collect(),
            },
            nodes,
        }
    }

    /// Плоская сцена из дерева .ges: вложенность читается в parent-id
    /// объектов; трансформы света/декалей/эмиттеров композилются с
    /// предками (позиция = мировая); эмиттер-ребёнок меш-ноды получает
    /// attach = id родителя. Дубли и нули id перегенерируются.
    pub fn from_ges(doc: GesDocument, assets: &AssetRegistry) -> Result<Self, String> {
        let version_warn = if doc.scene.version != GES_VERSION {
            let message = format!(
                "сцена «{}»: версия {} (ожидалась {GES_VERSION}) — читаю как текущую",
                doc.scene.name, doc.scene.version
            );
            log::warn!("{message}");
            Some(message)
        } else {
            None
        };
        let mut out = Self {
            name: doc.scene.name.clone(),
            camera: doc.settings.camera,
            objects: Vec::new(),
            lights: Vec::new(),
            sun: doc.settings.sun,
            ambient: doc.settings.ambient,
            decals: Vec::new(),
            audio: Vec::new(),
            audio_settings: doc.settings.audio,
            particles: Vec::new(),
            groups: Vec::new(),
            cameras: Vec::new(),
            instances: Vec::new(),
            physics: doc.settings.physics,
            fog_density: doc.settings.fog.density,
            exposure: doc.settings.exposure,
            // uid-фолбэки пост-графов — тоже в сводку загрузки (заполнение
            // после литерала: out.warnings ещё не существует).
            post_graphs: Vec::new(),
            post_params: doc
                .settings
                .post_params
                .iter()
                .map(|(k, v)| (asset_key(assets, &GesRef { uid: 0, path: k.clone() }), v.clone()))
                .collect(),
            warnings: version_warn.into_iter().collect(),
        };
        out.post_graphs = doc
            .settings
            .post_graphs
            .iter()
            .map(|r| asset_key_into(assets, r, &mut out.warnings))
            .collect();
        let mut used: HashSet<u64> = HashSet::new();
        walk_nodes(
            &doc.nodes,
            Mat4::IDENTITY,
            None,
            None,
            &mut used,
            &mut out,
            assets,
        );
        out.validate()?;
        Ok(out)
    }
}

/// Ссылка на ноду дерева сцены (объект или пустышка) для сборки .ges.
enum SceneNodeRef {
    Object(usize),
    Group(usize),
}

/// Рекурсивная нода дерева (to_ges): дети — объекты И пустышки с
/// parent = id (вложенность = иерархия).
fn tree_node(
    scene: &SceneData,
    assets: Option<&AssetRegistry>,
    r: SceneNodeRef,
    emitted: &mut [bool],
    emitted_g: &mut [bool],
    stack: &mut HashSet<u64>,
) -> GesNode {
    match r {
        SceneNodeRef::Object(i) => {
            let o = &scene.objects[i];
            emitted[i] = true;
            stack.insert(o.id);
            let mut children = Vec::new();
            for (j, c) in scene.objects.iter().enumerate() {
                if c.parent == Some(o.id) && !stack.contains(&c.id) {
                    children.push(tree_node(
                        scene,
                        assets,
                        SceneNodeRef::Object(j),
                        emitted,
                        emitted_g,
                        stack,
                    ));
                }
            }
            for (j, g) in scene.groups.iter().enumerate() {
                if g.parent == Some(o.id) && !stack.contains(&g.id) {
                    children.push(tree_node(
                        scene,
                        assets,
                        SceneNodeRef::Group(j),
                        emitted,
                        emitted_g,
                        stack,
                    ));
                }
            }
            stack.remove(&o.id);
            GesNode {
                id: o.id,
                name: o.name.clone(),
                kind: GesKind::Mesh,
                transform: GesTransform {
                    pos: trim_zero3(o.pos),
                    rot_x: trim_zero(o.rot_x),
                    rot_y: trim_zero(o.rot_y),
                    rot_z: trim_zero(o.rot_z),
                    scale: trim_zero3(o.scale),
                },
                instance: None,
                physics: o.physics,
                behaviors: o.behaviors.clone(),
                behavior_graph: o.behavior_graph.as_ref().map(|t| asset_ref(t, assets)),
                enabled: o.enabled,
                mesh: Some(GesMesh {
                    source: mesh_ref(&o.mesh, assets),
                    transparent: o.transparent,
                    material: ges_material(&o.material, assets),
                }),
                light: None,
                decal: None,
                audio: None,
                particles: None,
                camera: None,
                children,
            }
        }
        SceneNodeRef::Group(j) => {
            let g = &scene.groups[j];
            emitted_g[j] = true;
            stack.insert(g.id);
            let mut children = Vec::new();
            for (k, c) in scene.objects.iter().enumerate() {
                if c.parent == Some(g.id) && !stack.contains(&c.id) {
                    children.push(tree_node(
                        scene,
                        assets,
                        SceneNodeRef::Object(k),
                        emitted,
                        emitted_g,
                        stack,
                    ));
                }
            }
            for (k, gg) in scene.groups.iter().enumerate() {
                if gg.parent == Some(g.id) && !stack.contains(&gg.id) {
                    children.push(tree_node(
                        scene,
                        assets,
                        SceneNodeRef::Group(k),
                        emitted,
                        emitted_g,
                        stack,
                    ));
                }
            }
            stack.remove(&g.id);
            GesNode {
                id: g.id,
                name: g.name.clone(),
                kind: GesKind::Group,
                transform: GesTransform {
                    pos: trim_zero3(g.pos),
                    rot_x: trim_zero(g.rot_x),
                    rot_y: trim_zero(g.rot_y),
                    rot_z: trim_zero(g.rot_z),
                    scale: trim_zero3(g.scale),
                },
                instance: None,
                mesh: None,
                light: None,
                decal: None,
                audio: None,
                particles: None,
                camera: None,
                physics: None,
                behaviors: Vec::new(),
                behavior_graph: None,
                enabled: true,
                children,
            }
        }
    }
}

/// Поиск меш-ноды по id (для attach эмиттера при записи).
/// Хост attach (эмиттер звука/частицы) по id: меш ИЛИ пустышка (этап 20).
fn find_attach_host_mut(nodes: &mut [GesNode], id: u64) -> Option<&mut GesNode> {
    for n in nodes {
        if matches!(n.kind, GesKind::Mesh | GesKind::Group) && n.id == id {
            return Some(n);
        }
        if let Some(found) = find_attach_host_mut(&mut n.children, id) {
            return Some(found);
        }
    }
    None
}

/// Идентификатор ноды: 0 («не задан») и дубли перегенерируются.
fn take_node_id(raw: u64, used: &mut HashSet<u64>, warnings: &mut Vec<String>) -> u64 {
    if raw == 0 {
        return crate::asset_ids::new_uid();
    }
    if !used.insert(raw) {
        let fresh = crate::asset_ids::new_uid();
        let message = format!("сцена: дублирующийся id {raw} — нода получает {fresh}");
        log::warn!("{message}");
        warnings.push(message);
        return fresh;
    }
    raw
}

/// Обход дерева .ges: композиция трансформ предков, раскладка по типам.
/// `parent_obj` — id родительской ноды (для SceneObject.parent),
/// `attach_to` — id меш-предка (для attach эмиттеров: только меш).
fn walk_nodes(
    nodes: &[GesNode],
    parent_world: Mat4,
    parent_obj: Option<u64>,
    attach_to: Option<u64>,
    used: &mut HashSet<u64>,
    out: &mut SceneData,
    reg: &AssetRegistry,
) {
    for n in nodes {
        let id = take_node_id(n.id, used, &mut out.warnings);
        let t = &n.transform;
        let local = trs(
            vec3(t.pos[0], t.pos[1], t.pos[2]),
            vec3(t.rot_x, t.rot_y, t.rot_z),
            vec3(t.scale[0], t.scale[1], t.scale[2]),
        );
        let world = parent_world * local;
        let name = if n.name.is_empty() { "Нода".to_string() } else { n.name.clone() };
        // Видимость (24c) хранят только меш-ноды (объекты мира); у прочих
        // видов false из файла не выживает — предупредить автора.
        if !n.enabled && n.kind != GesKind::Mesh {
            let message =
                format!("сцена: enabled: false у не-меш ноды «{name}» не поддержан — нода видима");
            log::warn!("{message}");
            out.warnings.push(message);
        }
        match n.kind {
            GesKind::Instance => {
                // Инстанс свёрнут: содержимое живёт в .gesp, здесь —
                // источник, трансформ корня и патчи. Дети в файле не
                // ожидаются (структура — в шаблоне и патчах).
                let inst = match &n.instance {
                    Some(i) => i.clone(),
                    None => {
                        let message =
                            format!("сцена: инстанс «{name}» без раздела instance — пропущен");
                        log::warn!("{message}");
                        out.warnings.push(message);
                        return;
                    }
                };
                if !n.children.is_empty() {
                    let message = format!(
                        "сцена: инстанс «{name}» — {} детей в файле игнорируются (структура живёт в шаблоне и патчах)",
                        n.children.len()
                    );
                    log::warn!("{message}");
                    out.warnings.push(message);
                }
                out.instances.push(SceneInstance {
                    id,
                    name,
                    transform: *t,
                    source: inst.source,
                    patches: inst.patches,
                });
            }
            GesKind::Group => {
                // Пустышка (этап 20): transform-only носитель детей. Дети
                // наследуют parent И получают право attach к пустышке.
                out.groups.push(SceneGroup {
                    id,
                    name,
                    pos: t.pos,
                    rot_x: t.rot_x,
                    rot_y: t.rot_y,
                    rot_z: t.rot_z,
                    scale: t.scale,
                    parent: parent_obj.filter(|p| *p != id),
                });
                walk_nodes(&n.children, world, Some(id), Some(id), used, out, reg);
            }
            GesKind::Mesh => {
                let mesh = match &n.mesh {
                    Some(m) => m.clone(),
                    None => {
                        let message =
                            format!("сцена: меш-нода «{name}» без раздела mesh — процедурный куб");
                        log::warn!("{message}");
                        out.warnings.push(message);
                        GesMesh::default()
                    }
                };
                out.objects.push(SceneObject {
                    id,
                    name,
                    mesh: mesh_key_into(reg, &mesh.source, &mut out.warnings),
                    pos: t.pos,
                    rot_x: t.rot_x,
                    rot_y: t.rot_y,
                    rot_z: t.rot_z,
                    scale: t.scale,
                    material: scene_material(&mesh.material, reg),
                    transparent: mesh.transparent,
                    physics: n.physics,
                    behaviors: n.behaviors.clone(),
                    behavior_graph: n
                        .behavior_graph
                        .as_ref()
                        .map(|t| asset_key_into(reg, t, &mut out.warnings)),
                    enabled: n.enabled,
                    parent: parent_obj.filter(|p| *p != id),
                });
                walk_nodes(&n.children, world, Some(id), Some(id), used, out, reg);
            }
            GesKind::Light => {
                let l = n.light.clone().unwrap_or_else(|| {
                    let message = format!("сцена: свет-нода «{name}» без раздела light — дефолты");
                    log::warn!("{message}");
                    out.warnings.push(message);
                    GesLight::default()
                });
                let p = world.w_axis.truncate();
                out.lights.push(SceneLight {
                    id,
                    name,
                    pos: [trim_zero(p.x), trim_zero(p.y), trim_zero(p.z)],
                    color: l.color,
                    intensity: l.intensity,
                    radius: l.radius,
                });
                walk_nodes(&n.children, world, Some(id), None, used, out, reg);
            }
            GesKind::Decal => {
                let d = n.decal.clone().unwrap_or_else(|| {
                    let message = format!("сцена: декаль «{name}» без раздела decal — дефолты");
                    log::warn!("{message}");
                    out.warnings.push(message);
                    GesDecal::default()
                });
                let p = world.w_axis.truncate();
                out.decals.push(SceneDecal {
                    id,
                    center: [trim_zero(p.x), trim_zero(p.y), trim_zero(p.z)],
                    diameter: d.diameter,
                    color: d.color,
                    alpha: d.alpha,
                    roughness: d.roughness,
                });
                walk_nodes(&n.children, world, Some(id), None, used, out, reg);
            }
            GesKind::Audio => {
                let a = n.audio.clone().unwrap_or_else(|| {
                    let message = format!("сцена: эмиттер «{name}» без раздела audio — дефолты");
                    log::warn!("{message}");
                    out.warnings.push(message);
                    GesAudio::default()
                });
                let p = if attach_to.is_some() {
                    // Эмиттер прицеплен к мешу: храним ЛОКАЛЬНЫЙ offset —
                    // мир берёт позицию хозяина каждый кадр, запекать её
                    // нельзя (round-trip прыгуна бы «плавал»).
                    vec3(t.pos[0], t.pos[1], t.pos[2])
                } else {
                    world.w_axis.truncate()
                };
                out.audio.push(SceneAudioEmitter {
                    id,
                    name,
                    buffer: asset_key_into(reg, &a.buffer, &mut out.warnings),
                    // Хозяин — только меш-предок; у света/декали/эмиттера
                    // позиция уже запечена мировая.
                    attach: attach_to,
                    pos: [trim_zero(p.x), trim_zero(p.y), trim_zero(p.z)],
                    gain: a.gain,
                    pitch: a.pitch,
                    looping: a.looping,
                    reference_distance: a.reference_distance,
                    max_distance: a.max_distance,
                    send_reverb: a.send_reverb,
                    send_echo: a.send_echo,
                    occlusion: a.occlusion,
                });
                walk_nodes(&n.children, world, Some(id), None, used, out, reg);
            }
            GesKind::Particles => {
                let g = n.particles.clone().unwrap_or_else(|| {
                    let message =
                        format!("сцена: частицы «{name}» без раздела particles — дефолты");
                    log::warn!("{message}");
                    out.warnings.push(message);
                    GesParticles::default()
                });
                let mut params = g.params;
                params.clamp();
                params.texture =
                    g.texture.as_ref().map(|t| asset_key_into(reg, t, &mut out.warnings));
                let p = if attach_to.is_some() {
                    // Локальный offset хозяина (см. Audio) — мир берёт
                    // его матрицу каждый кадр.
                    vec3(t.pos[0], t.pos[1], t.pos[2])
                } else {
                    world.w_axis.truncate()
                };
                out.particles.push(SceneParticles {
                    id,
                    name,
                    attach: attach_to,
                    pos: [trim_zero(p.x), trim_zero(p.y), trim_zero(p.z)],
                    params,
                });
                walk_nodes(&n.children, world, Some(id), None, used, out, reg);
            }
            GesKind::Camera => {
                // Камера (этап 21): поза — сырой локальный TRS ноды (как у
                // объектов — без прохода через decompose, чтобы round-trip
                // был бит-в-бит). Камеры корневые; при вложенности в файле
                // берётся локальная поза (иерархии у камер нет). Поведение
                // Play — в payload.
                let g = n.camera.clone().unwrap_or_else(|| {
                    let message = format!("сцена: камера «{name}» без раздела camera — дефолты");
                    log::warn!("{message}");
                    out.warnings.push(message);
                    GesCamera::default()
                });
                out.cameras.push(SceneCameraNode {
                    id,
                    name,
                    pos: t.pos,
                    rot_x: t.rot_x,
                    rot_y: t.rot_y,
                    rot_z: t.rot_z,
                    fov: g.fov,
                    near: g.near,
                    far: g.far,
                    fly: g.fly,
                    speed: g.speed,
                    sensitivity: g.sensitivity,
                });
                walk_nodes(&n.children, world, Some(id), None, used, out, reg);
            }
        }
    }
}

// ─── Патчи инстансов (14b): применение и дифф, авторское пространство ────

use serde_yaml_ng::Value;

fn v_f32(x: f32) -> Value {
    Value::Number(x.into())
}

fn v_bool(b: bool) -> Value {
    Value::Bool(b)
}

fn v_string(s: &str) -> Value {
    Value::String(s.to_string())
}

fn v_f3(a: [f32; 3]) -> Value {
    Value::Sequence(a.iter().map(|&x| v_f32(x)).collect())
}

fn as_f32(v: &Value) -> Option<f32> {
    v.as_f64().map(|x| x as f32)
}

fn as_f3(v: &Value) -> Option<[f32; 3]> {
    let s = v.as_sequence()?;
    if s.len() != 3 {
        return None;
    }
    Some([as_f32(&s[0])?, as_f32(&s[1])?, as_f32(&s[2])?])
}

fn as_string(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

impl SceneData {
    /// Применить патчи по порядку файла (set по чужой/удалённой ноде — warn).
    pub fn apply_patches(&mut self, patches: &[GesPatch], reg: &AssetRegistry) {
        for p in patches {
            self.apply_patch(p, reg);
        }
    }

    pub fn apply_patch(&mut self, patch: &GesPatch, reg: &AssetRegistry) {
        match patch {
            GesPatch::Set { node, prop, value } => {
                self.set_entity_value(*node, prop, value, reg);
            }
            GesPatch::Add { node, child } => self.add_child_node(*node, child, reg),
            GesPatch::Remove { node } => self.remove_node(*node),
        }
    }

    /// Set: адресат ищется по id во всех типах; prop — точечный путь.
    pub(crate) fn set_entity_value(&mut self, id: u64, prop: &str, value: &Value, reg: &AssetRegistry) {
        if let Some(g) = self.groups.iter_mut().find(|g| g.id == id) {
            match prop {
                "name" => if let Some(s) = as_string(value) { g.name = s },
                "transform.pos" => if let Some(v) = as_f3(value) { g.pos = v },
                "transform.rot_x" => if let Some(v) = as_f32(value) { g.rot_x = v },
                "transform.rot_y" => if let Some(v) = as_f32(value) { g.rot_y = v },
                "transform.rot_z" => if let Some(v) = as_f32(value) { g.rot_z = v },
                "transform.scale" => if let Some(v) = as_f3(value) { g.scale = v },
                _ => log::warn!("патч: неизвестное свойство пустышки «{prop}» (id {id})"),
            }
            return;
        }
        if let Some(o) = self.objects.iter_mut().find(|o| o.id == id) {
            match prop {
                "name" => if let Some(s) = as_string(value) { o.name = s },
                "transform.pos" => if let Some(v) = as_f3(value) { o.pos = v },
                "transform.rot_x" => if let Some(v) = as_f32(value) { o.rot_x = v },
                "transform.rot_y" => if let Some(v) = as_f32(value) { o.rot_y = v },
                "transform.rot_z" => if let Some(v) = as_f32(value) { o.rot_z = v },
                "transform.scale" => if let Some(v) = as_f3(value) { o.scale = v },
                "mesh.source" => if let Some(s) = as_string(value) {
                    o.mesh = mesh_key(reg, &GesRef { uid: 0, path: s });
                },
                "transparent" => if let Some(v) = value.as_bool() { o.transparent = v },
                "enabled" => if let Some(v) = value.as_bool() { o.enabled = v },
                "material.albedo" => if let Some(v) = as_f3(value) { o.material.albedo = v },
                "material.roughness" => if let Some(v) = as_f32(value) { o.material.roughness = v },
                "material.metalness" => if let Some(v) = as_f32(value) { o.material.metalness = v },
                "material.emissive" => if let Some(v) = as_f32(value) { o.material.emissive = v },
                "material.checker" => if let Some(v) = value.as_bool() { o.material.checker = v },
                "material.transmission" => if let Some(v) = as_f32(value) { o.material.transmission = v },
                "material.ior" => if let Some(v) = as_f32(value) { o.material.ior = v },
                "material.texture" => {
                    o.material.texture = match value {
                        Value::Null => None,
                        v => as_string(v).map(|s| asset_key(reg, &GesRef { uid: 0, path: s })),
                    };
                }
                // Оверрайд параметра графа (SG9): число/4-массив/строка;
                // Null снимает оверрайд (возвращает дефолт ассета).
                p if p.starts_with("material.params.") => {
                    let name = p.strip_prefix("material.params.").unwrap_or(p).to_string();
                    if value.is_null() {
                        o.material.sg_params.remove(&name);
                    } else {
                        match serde_yaml_ng::from_value::<SgParamValue>(value.clone()) {
                            Ok(v) => {
                                o.material.sg_params.insert(name, v);
                            }
                            Err(e) => log::warn!("патч material.params.{name}: {e}"),
                        }
                    }
                }
                // Физика — атомарный блоб (как particles.params); Null снимает.
                "physics" => {
                    if value.is_null() {
                        o.physics = None;
                    } else {
                        match serde_yaml_ng::from_value::<GesPhysics>(value.clone()) {
                            Ok(p) => o.physics = Some(p),
                            Err(e) => log::warn!("патч physics: {e}"),
                        }
                    }
                }
                // Поведения — атомарный список (этап 23); Null снимает.
                "behaviors" => {
                    if value.is_null() {
                        o.behaviors = Vec::new();
                    } else {
                        match serde_yaml_ng::from_value::<Vec<GesBehavior>>(value.clone()) {
                            Ok(b) => o.behaviors = b,
                            Err(e) => log::warn!("патч behaviors: {e}"),
                        }
                    }
                }
                // Визуальный скрипт (23b): путь .geb; Null снимает. uid
                // дорисует asset_ref при записи файла.
                "behavior_graph" => {
                    o.behavior_graph = if value.is_null() {
                        None
                    } else {
                        match serde_yaml_ng::from_value::<String>(value.clone()) {
                            Ok(p) => Some(p),
                            Err(e) => {
                                log::warn!("патч behavior_graph: {e}");
                                o.behavior_graph.clone()
                            }
                        }
                    };
                }
                _ => log::warn!("патч: неизвестное свойство объекта «{prop}» (id {id})"),
            }
            return;
        }
        if let Some(l) = self.lights.iter_mut().find(|l| l.id == id) {
            match prop {
                "name" => if let Some(s) = as_string(value) { l.name = s },
                "transform.pos" => if let Some(v) = as_f3(value) { l.pos = v },
                "light.color" => if let Some(v) = as_f3(value) { l.color = v },
                "light.intensity" => if let Some(v) = as_f32(value) { l.intensity = v },
                "light.radius" => if let Some(v) = as_f32(value) { l.radius = v },
                _ => log::warn!("патч: неизвестное свойство света «{prop}» (id {id})"),
            }
            return;
        }
        if let Some(d) = self.decals.iter_mut().find(|d| d.id == id) {
            match prop {
                "transform.pos" => if let Some(v) = as_f3(value) { d.center = v },
                "decal.diameter" => if let Some(v) = as_f32(value) { d.diameter = v },
                "decal.color" => if let Some(v) = as_f3(value) { d.color = v },
                "decal.alpha" => if let Some(v) = as_f32(value) { d.alpha = v },
                "decal.roughness" => if let Some(v) = as_f32(value) { d.roughness = v },
                _ => log::warn!("патч: неизвестное свойство декали «{prop}» (id {id})"),
            }
            return;
        }
        if let Some(a) = self.audio.iter_mut().find(|a| a.id == id) {
            match prop {
                "name" => if let Some(s) = as_string(value) { a.name = s },
                "transform.pos" => if let Some(v) = as_f3(value) { a.pos = v },
                "audio.buffer" => if let Some(s) = as_string(value) {
                    a.buffer = asset_key(reg, &GesRef { uid: 0, path: s });
                },
                "audio.gain" => if let Some(v) = as_f32(value) { a.gain = v },
                "audio.pitch" => if let Some(v) = as_f32(value) { a.pitch = v },
                "audio.looping" => if let Some(v) = value.as_bool() { a.looping = v },
                "audio.reference_distance" => if let Some(v) = as_f32(value) { a.reference_distance = v },
                "audio.max_distance" => if let Some(v) = as_f32(value) { a.max_distance = v },
                "audio.send_reverb" => if let Some(v) = as_f32(value) { a.send_reverb = v },
                "audio.send_echo" => if let Some(v) = as_f32(value) { a.send_echo = v },
                "audio.occlusion" => if let Some(v) = as_f32(value) { a.occlusion = v },
                _ => log::warn!("патч: неизвестное свойство эмиттера «{prop}» (id {id})"),
            }
            return;
        }
        if let Some(pn) = self.particles.iter_mut().find(|p| p.id == id) {
            match prop {
                "name" => if let Some(s) = as_string(value) { pn.name = s },
                "transform.pos" => if let Some(v) = as_f3(value) { pn.pos = v },
                // Параметры — атомарный блоб: YAML-мапа разбирается целиком
                // в ParticleParams (кривые/градиенты — вложенные структуры,
                // по-полевой дифф не окупается).
                "particles.params" => match serde_yaml_ng::from_value::<ParticleParams>(value.clone()) {
                    Ok(mut np) => {
                        np.clamp();
                        pn.params = np;
                    }
                    Err(e) => log::warn!("патч particles.params: {e}"),
                },
                "particles.texture" => {
                    pn.params.texture = match value {
                        Value::Null => None,
                        v => as_string(v).map(|s| asset_key(reg, &GesRef { uid: 0, path: s })),
                    };
                }
                _ => log::warn!("патч: неизвестное свойство частиц «{prop}» (id {id})"),
            }
            return;
        }
        if let Some(c) = self.cameras.iter_mut().find(|c| c.id == id) {
            match prop {
                "name" => if let Some(s) = as_string(value) { c.name = s },
                "transform.pos" => if let Some(v) = as_f3(value) { c.pos = v },
                "transform.rot_x" => if let Some(v) = as_f32(value) { c.rot_x = v },
                "transform.rot_y" => if let Some(v) = as_f32(value) { c.rot_y = v },
                "transform.rot_z" => if let Some(v) = as_f32(value) { c.rot_z = v },
                "camera.fov" => if let Some(v) = as_f32(value) { c.fov = v.max(1.0) },
                "camera.near" => if let Some(v) = as_f32(value) { c.near = v.max(0.01) },
                "camera.far" => if let Some(v) = as_f32(value) { c.far = v.max(c.near + 0.1) },
                "camera.fly" => if let Some(v) = value.as_bool() { c.fly = v },
                "camera.speed" => if let Some(v) = as_f32(value) { c.speed = v.max(0.0) },
                "camera.sensitivity" => if let Some(v) = as_f32(value) { c.sensitivity = v.max(0.0) },
                _ => log::warn!("патч: неизвестное свойство камеры «{prop}» (id {id})"),
            }
            return;
        }
        log::warn!("патч set: нода id {id} не найдена (удалена другим патчем?)");
    }

    /// Add: нода (с потомками) конвертируется тем же walk_nodes и
    /// дописывается в плоскую структуру; parent/attach ссылаются на id
    /// родителя в пространстве шаблона.
    fn add_child_node(&mut self, parent_id: u64, child: &GesNode, reg: &AssetRegistry) {
        let parent_kind = self.node_kind(parent_id);
        if parent_kind.is_none() {
            log::warn!("патч add: нода id {parent_id} не найдена — нода «{}» пропущена", child.name);
            return;
        }
        let attach_to =
            matches!(parent_kind, Some(GesKind::Mesh) | Some(GesKind::Group)).then_some(parent_id);
        let mut added = Self {
            name: String::new(),
            camera: SceneCamera { orbit_radius: 0.0, height: 0.0, target: [0.0; 3] },
            objects: Vec::new(),
            lights: Vec::new(),
            sun: SceneSun { dir: [0.0; 3], color: [0.0; 3], intensity: 0.0 },
            ambient: SceneAmbient { sky: [0.0; 3], sky_gain: 0.0, ground: [0.0; 3], ground_gain: 0.0 },
            decals: Vec::new(),
            audio: Vec::new(),
            audio_settings: SceneAudioSettings::default(),
            particles: Vec::new(),
            groups: Vec::new(),
            cameras: Vec::new(),
            instances: Vec::new(),
            physics: ScenePhysicsSettings::default(),
            fog_density: SceneFogSettings::default().density,
            exposure: 1.0,
            post_graphs: Vec::new(),
            post_params: BTreeMap::new(),
            warnings: Vec::new(),
        };
        let mut used = HashSet::new();
        walk_nodes(
            std::slice::from_ref(child),
            Mat4::IDENTITY,
            Some(parent_id),
            attach_to,
            &mut used,
            &mut added,
            reg,
        );
        self.objects.extend(added.objects);
        self.groups.extend(added.groups);
        self.cameras.extend(added.cameras);
        self.lights.extend(added.lights);
        self.decals.extend(added.decals);
        self.audio.extend(added.audio);
        self.particles.extend(added.particles);
    }

    /// Remove: нода + потомки (для объектов — каскад по parent;
    /// эмиттеры и частицы, прицепленные к удаляемым мешам, тоже уходят).
    fn remove_node(&mut self, id: u64) {
        let was_structural = self.objects.iter().any(|o| o.id == id)
            || self.groups.iter().any(|g| g.id == id);
        if !was_structural
            && !self.lights.iter().any(|l| l.id == id)
            && !self.decals.iter().any(|d| d.id == id)
            && !self.audio.iter().any(|a| a.id == id)
            && !self.particles.iter().any(|p| p.id == id)
            && !self.cameras.iter().any(|c| c.id == id)
        {
            log::warn!("патч remove: нода id {id} не найдена");
            return;
        }
        // Каскад: собрать id всех потомков (объекты и пустышки).
        let mut doomed: HashSet<u64> = HashSet::from([id]);
        loop {
            let mut grew = false;
            for o in &self.objects {
                if let Some(p) = o.parent {
                    if doomed.contains(&p) && doomed.insert(o.id) {
                        grew = true;
                    }
                }
            }
            for g in &self.groups {
                if let Some(p) = g.parent {
                    if doomed.contains(&p) && doomed.insert(g.id) {
                        grew = true;
                    }
                }
            }
            if !grew {
                break;
            }
        }
        let attached: Vec<u64> = self
            .audio
            .iter()
            .filter(|a| a.attach.is_some_and(|h| doomed.contains(&h)))
            .map(|a| a.id)
            .collect();
        doomed.extend(attached);
        let attached_particles: Vec<u64> = self
            .particles
            .iter()
            .filter(|p| p.attach.is_some_and(|h| doomed.contains(&h)))
            .map(|p| p.id)
            .collect();
        doomed.extend(attached_particles);
        self.objects.retain(|o| !doomed.contains(&o.id));
        self.groups.retain(|g| !doomed.contains(&g.id));
        self.lights.retain(|l| !doomed.contains(&l.id));
        self.decals.retain(|d| !doomed.contains(&d.id));
        self.audio.retain(|a| !doomed.contains(&a.id));
        self.particles.retain(|p| !doomed.contains(&p.id));
        // Камеры (этап 21): детей не имеют — каскад их не трогает, но
        // удаляемая камера уходит как обычная нода.
        self.cameras.retain(|c| !doomed.contains(&c.id));
    }

    /// Тип ноды по id (объекты/свет/декали/эмиттеры/частицы/камеры).
    pub(crate) fn node_kind(&self, id: u64) -> Option<GesKind> {
        if self.objects.iter().any(|o| o.id == id) {
            return Some(GesKind::Mesh);
        }
        if self.groups.iter().any(|g| g.id == id) {
            return Some(GesKind::Group);
        }
        if self.cameras.iter().any(|c| c.id == id) {
            return Some(GesKind::Camera);
        }
        if self.lights.iter().any(|l| l.id == id) {
            return Some(GesKind::Light);
        }
        if self.decals.iter().any(|d| d.id == id) {
            return Some(GesKind::Decal);
        }
        if self.audio.iter().any(|a| a.id == id) {
            return Some(GesKind::Audio);
        }
        if self.particles.iter().any(|p| p.id == id) {
            return Some(GesKind::Particles);
        }
        None
    }
}

/// Diff объекта с шаблонным: список отличий (prop, текущее значение).
pub(crate) fn diff_object(t: &SceneObject, c: &SceneObject) -> Vec<(String, Value)> {
    let mut d = Vec::new();
    if t.name != c.name {
        d.push(("name".to_string(), v_string(&c.name)));
    }
    if t.pos != c.pos {
        d.push(("transform.pos".to_string(), v_f3(c.pos)));
    }
    if t.rot_x != c.rot_x {
        d.push(("transform.rot_x".to_string(), v_f32(c.rot_x)));
    }
    if t.rot_y != c.rot_y {
        d.push(("transform.rot_y".to_string(), v_f32(c.rot_y)));
    }
    if t.rot_z != c.rot_z {
        d.push(("transform.rot_z".to_string(), v_f32(c.rot_z)));
    }
    if t.scale != c.scale {
        d.push(("transform.scale".to_string(), v_f3(c.scale)));
    }
    if t.mesh != c.mesh {
        d.push(("mesh.source".to_string(), v_string(&mesh_ref(&c.mesh, None).path)));
    }
    if t.transparent != c.transparent {
        d.push(("transparent".to_string(), v_bool(c.transparent)));
    }
    let (tm, cm) = (&t.material, &c.material);
    if tm.albedo != cm.albedo {
        d.push(("material.albedo".to_string(), v_f3(cm.albedo)));
    }
    if tm.roughness != cm.roughness {
        d.push(("material.roughness".to_string(), v_f32(cm.roughness)));
    }
    if tm.metalness != cm.metalness {
        d.push(("material.metalness".to_string(), v_f32(cm.metalness)));
    }
    if tm.emissive != cm.emissive {
        d.push(("material.emissive".to_string(), v_f32(cm.emissive)));
    }
    if tm.checker != cm.checker {
        d.push(("material.checker".to_string(), v_bool(cm.checker)));
    }
    if tm.transmission != cm.transmission {
        d.push(("material.transmission".to_string(), v_f32(cm.transmission)));
    }
    if tm.ior != cm.ior {
        d.push(("material.ior".to_string(), v_f32(cm.ior)));
    }
    if tm.texture != cm.texture {
        let v = match &cm.texture {
            None => Value::Null,
            Some(k) => v_string(&asset_ref(k, None).path),
        };
        d.push(("material.texture".to_string(), v));
    }
    // Оверрайды параметров графа (SG9): объединение ключей, отличие — патч
    // material.params.<имя> (Null — оверрайд снят).
    let mut keys: std::collections::BTreeSet<&String> = tm.sg_params.keys().collect();
    keys.extend(cm.sg_params.keys());
    for k in keys {
        let tv = tm.sg_params.get(k);
        let cv = cm.sg_params.get(k);
        if tv != cv {
            let v = match cv {
                None => Value::Null,
                Some(v) => serde_yaml_ng::to_value(v)
                    .unwrap_or(Value::Null),
            };
            d.push((format!("material.params.{k}"), v));
        }
    }
    d
}

/// Diff пустышки с шаблонной (этап 20).
pub(crate) fn diff_group(t: &SceneGroup, c: &SceneGroup) -> Vec<(String, Value)> {
    let mut d = Vec::new();
    if t.name != c.name {
        d.push(("name".to_string(), v_string(&c.name)));
    }
    if t.pos != c.pos {
        d.push(("transform.pos".to_string(), v_f3(c.pos)));
    }
    if t.rot_x != c.rot_x {
        d.push(("transform.rot_x".to_string(), v_f32(c.rot_x)));
    }
    if t.rot_y != c.rot_y {
        d.push(("transform.rot_y".to_string(), v_f32(c.rot_y)));
    }
    if t.rot_z != c.rot_z {
        d.push(("transform.rot_z".to_string(), v_f32(c.rot_z)));
    }
    if t.scale != c.scale {
        d.push(("transform.scale".to_string(), v_f3(c.scale)));
    }
    d
}

/// Diff света с шаблонным.
pub(crate) fn diff_light(t: &SceneLight, c: &SceneLight) -> Vec<(String, Value)> {
    let mut d = Vec::new();
    if t.name != c.name {
        d.push(("name".to_string(), v_string(&c.name)));
    }
    if t.pos != c.pos {
        d.push(("transform.pos".to_string(), v_f3(c.pos)));
    }
    if t.color != c.color {
        d.push(("light.color".to_string(), v_f3(c.color)));
    }
    if t.intensity != c.intensity {
        d.push(("light.intensity".to_string(), v_f32(c.intensity)));
    }
    if t.radius != c.radius {
        d.push(("light.radius".to_string(), v_f32(c.radius)));
    }
    d
}

/// Diff декали с шаблонной.
pub(crate) fn diff_decal(t: &SceneDecal, c: &SceneDecal) -> Vec<(String, Value)> {
    let mut d = Vec::new();
    if t.center != c.center {
        d.push(("transform.pos".to_string(), v_f3(c.center)));
    }
    if t.diameter != c.diameter {
        d.push(("decal.diameter".to_string(), v_f32(c.diameter)));
    }
    if t.color != c.color {
        d.push(("decal.color".to_string(), v_f3(c.color)));
    }
    if t.alpha != c.alpha {
        d.push(("decal.alpha".to_string(), v_f32(c.alpha)));
    }
    if t.roughness != c.roughness {
        d.push(("decal.roughness".to_string(), v_f32(c.roughness)));
    }
    d
}

/// Diff эмиттера с шаблонным.
pub(crate) fn diff_audio(t: &SceneAudioEmitter, c: &SceneAudioEmitter) -> Vec<(String, Value)> {
    let mut d = Vec::new();
    if t.name != c.name {
        d.push(("name".to_string(), v_string(&c.name)));
    }
    if t.pos != c.pos {
        d.push(("transform.pos".to_string(), v_f3(c.pos)));
    }
    if t.buffer != c.buffer {
        d.push(("audio.buffer".to_string(), v_string(&asset_ref(&c.buffer, None).path)));
    }
    if t.gain != c.gain {
        d.push(("audio.gain".to_string(), v_f32(c.gain)));
    }
    if t.pitch != c.pitch {
        d.push(("audio.pitch".to_string(), v_f32(c.pitch)));
    }
    if t.looping != c.looping {
        d.push(("audio.looping".to_string(), v_bool(c.looping)));
    }
    if t.reference_distance != c.reference_distance {
        d.push(("audio.reference_distance".to_string(), v_f32(c.reference_distance)));
    }
    if t.max_distance != c.max_distance {
        d.push(("audio.max_distance".to_string(), v_f32(c.max_distance)));
    }
    if t.send_reverb != c.send_reverb {
        d.push(("audio.send_reverb".to_string(), v_f32(c.send_reverb)));
    }
    if t.send_echo != c.send_echo {
        d.push(("audio.send_echo".to_string(), v_f32(c.send_echo)));
    }
    if t.occlusion != c.occlusion {
        d.push(("audio.occlusion".to_string(), v_f32(c.occlusion)));
    }
    d
}

/// Diff частиц с шаблонными. Параметры — атомарно: одно отличие параметров
/// = один set-патч с YAML-мапой params (по-полевой дифф 20+ полей не
/// окупается; сетевой формат читается тем же serde).
pub(crate) fn diff_particles(t: &SceneParticles, c: &SceneParticles) -> Vec<(String, Value)> {
    let mut d = Vec::new();
    if t.name != c.name {
        d.push(("name".to_string(), v_string(&c.name)));
    }
    if t.pos != c.pos {
        d.push(("transform.pos".to_string(), v_f3(c.pos)));
    }
    if t.params != c.params {
        match serde_yaml_ng::to_value(&c.params) {
            Ok(v) => d.push(("particles.params".to_string(), v)),
            Err(e) => log::warn!("дифф частиц: сериализация params: {e}"),
        }
    }
    if t.params.texture != c.params.texture {
        let v = match &c.params.texture {
            None => Value::Null,
            Some(k) => v_string(&asset_ref(k, None).path),
        };
        d.push(("particles.texture".to_string(), v));
    }
    d
}

/// UpSert set-патчей одной ноды: старые set этой ноды снимаются, свежий
/// diff дописывается; add/remove прочих нод и порядок прочих set не трогаются.
/// Пустой diff = нода совпала с шаблоном — патчи сняты (авто-revert).
pub(crate) fn upsert_set_patches(
    patches: &mut Vec<GesPatch>,
    template_id: u64,
    diffs: Vec<(String, Value)>,
) {
    patches.retain(|p| match p {
        GesPatch::Set { node, .. } => *node != template_id,
        _ => true,
    });
    for (prop, value) in diffs {
        patches.push(GesPatch::Set {
            node: template_id,
            prop,
            value,
        });
    }
}

/// Снять все патчи, адресующие ноду (revert одной сущности).
pub(crate) fn drop_patches_for(patches: &mut Vec<GesPatch>, template_id: u64) {
    patches.retain(|p| match p {
        GesPatch::Set { node, .. } | GesPatch::Remove { node } => *node != template_id,
        GesPatch::Add { node, .. } => *node != template_id,
    });
}

// ─── Конверсии в мир и обратно ───────────────────────────────────────────

impl SceneData {
    /// Именованные инстансы мира: (id, имя, parent-id, инстанс). TRS-сборка
    /// тем же `trs()`, что и раньше, поэтому матрицы совпадают с прежним
    /// захардкоженным кодом бит-в-бит. Ссылки на меш резолвятся в
    /// библиотеке (файловые уже зарегистрированы сборщиком мира).
    /// Трансформ — ЛОКАЛЬНЫЙ (у корней = мировой); композицию иерархии
    /// делает `World::recompute_hierarchy`.
    pub fn to_instances(
        &self,
        library: &MeshLibrary,
        textures: &TextureLibrary,
    ) -> Vec<(
        u64,
        String,
        Option<u64>,
        MeshInstance,
        Option<graphon_physics::BodyParams>,
        Vec<GesBehavior>,
        bool,
    )> {
        self.objects
            .iter()
            .map(|o| {
                let transform = trs(
                    vec3(o.pos[0], o.pos[1], o.pos[2]),
                    vec3(o.rot_x, o.rot_y, o.rot_z),
                    vec3(o.scale[0], o.scale[1], o.scale[2]),
                );
                (
                    o.id,
                    o.name.clone(),
                    o.parent,
                    MeshInstance {
                        sg_params: o.material.sg_params.clone(),
                        mesh: resolve_mesh(library, &o.mesh),
                        transform,
                        prev_transform: transform,
                        material: o.material.to_material(textures),
                        transparent: o.transparent,
                    },
                    o.physics.map(physics_to_body),
                    o.behaviors.clone(),
                    o.enabled,
                )
            })
            .collect()
    }

    /// Уникальные ссылки на текстуры материалов И частиц (None не
    /// считается) — по ним сборщик мира грузит PNG в библиотеку, а
    /// refs_index видит «Используется в» (этап 17f).
    pub fn texture_refs(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for o in &self.objects {
            if let Some(t) = &o.material.texture {
                if !out.contains(&t.as_str()) {
                    out.push(t);
                }
            }
        }
        for p in &self.particles {
            if let Some(t) = &p.params.texture {
                if !out.contains(&t.as_str()) {
                    out.push(t);
                }
            }
        }
        out
    }

    /// Уникальные ссылки на шейдер-графы материалов (SG7e) — refs_index
    /// видит «Используется в» для .gsg.
    pub fn shader_refs(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for o in &self.objects {
            if let Some(s) = &o.material.shader {
                if !out.contains(&s.as_str()) {
                    out.push(s);
                }
            }
        }
        out
    }

    /// Уникальные файловые ссылки на меши ("file:...") в порядке появления —
    /// по ним сборщик мира грузит glTF в библиотеку.
    pub fn file_mesh_refs(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for o in &self.objects {
            if o.mesh.starts_with("file:") && !out.contains(&o.mesh.as_str()) {
                out.push(&o.mesh);
            }
        }
        out
    }

    /// Уникальные WAV-ссылки эмиттеров (не «procedural:*») — по ним сборщик
    /// мира грузит звук в библиотеку.
    pub fn audio_buffer_refs(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for e in &self.audio {
            if e.buffer.starts_with("procedural:") || out.contains(&e.buffer.as_str()) {
                continue;
            }
            out.push(&e.buffer);
        }
        out
    }

    /// Эмиттеры мира из авторских записей (позиция хозяина не запекается).
    pub fn to_audio_emitters(&self) -> Vec<AudioEmitter> {
        self.audio
            .iter()
            .map(|e| AudioEmitter {
                id: e.id,
                name: e.name.clone(),
                buffer: e.buffer.clone(),
                attach: e.attach,
                pos: vec3(e.pos[0], e.pos[1], e.pos[2]),
                gain: e.gain,
                pitch: e.pitch,
                looping: e.looping,
                reference_distance: e.reference_distance,
                max_distance: e.max_distance,
                send_reverb: e.send_reverb,
                send_echo: e.send_echo,
                occlusion: e.occlusion,
            })
            .collect()
    }

    /// Партикл-системы мира из авторских записей (позиция хозяина не
    /// запекается; params — как есть, кламп на вызывавшем).
    pub fn to_particles(&self) -> Vec<ParticlesNode> {
        self.particles
            .iter()
            .map(|p| ParticlesNode {
                id: p.id,
                name: p.name.clone(),
                attach: p.attach,
                pos: vec3(p.pos[0], p.pos[1], p.pos[2]),
                params: p.params.clone(),
            })
            .collect()
    }

    /// Настройки звука из сцены (неизвестный ключ пресета — Off с warn).
    pub fn audio_settings(&self) -> graphon_audio::AudioSettings {
        let preset = graphon_audio::ReverbPreset::parse(&self.audio_settings.reverb_preset)
            .unwrap_or_else(|| {
                log::warn!(
                    "сцена: реверб-пресет «{}» не известен — выкл (ключи: off/room/hall/cave/stadium)",
                    self.audio_settings.reverb_preset
                );
                graphon_audio::ReverbPreset::Off
            });
        graphon_audio::AudioSettings {
            master_gain: self.audio_settings.master_gain,
            doppler_factor: self.audio_settings.doppler_factor,
            reverb_preset: preset,
            reverb_wet: self.audio_settings.reverb_wet,
            echo_wet: self.audio_settings.echo_wet,
            echo: graphon_audio::EchoParams {
                delay: self.audio_settings.echo.delay,
                lr_delay: 0.01,
                damping: self.audio_settings.echo.damping,
                feedback: self.audio_settings.echo.feedback,
                spread: 1.0,
            },
        }
    }

    /// Огни мира: цвет × intensity (как в прежнем коде, бит-в-бит). Имя и
    /// id — авторские: сцена переживает save/load без «Огонь N».
    pub fn to_point_lights(&self) -> Vec<PointLight> {
        self.lights
            .iter()
            .map(|l| PointLight {
                id: l.id,
                name: l.name.clone(),
                position: vec3(l.pos[0], l.pos[1], l.pos[2]),
                color: vec3(l.color[0], l.color[1], l.color[2]),
                intensity: l.intensity,
                radius: l.radius,
                pulse: 1.0,
            })
            .collect()
    }

    /// Камеры мира из авторских записей (этап 21): TRS-сборка мирового
    /// трансформа тем же `trs()`.
    pub fn to_cameras(&self) -> Vec<crate::world::CameraNode> {
        self.cameras
            .iter()
            .map(|c| crate::world::CameraNode {
                id: c.id,
                name: c.name.clone(),
                transform: trs(
                    vec3(c.pos[0], c.pos[1], c.pos[2]),
                    vec3(c.rot_x, c.rot_y, c.rot_z),
                    Vec3::ONE,
                ),
                fov: c.fov,
                near: c.near,
                far: c.far,
                fly: c.fly,
                speed: c.speed,
                sensitivity: c.sensitivity,
            })
            .collect()
    }

    /// Солнце: нормализация направления — на сборке мира, как и раньше.
    pub fn to_sun(&self) -> DirectionalSnapshot {
        DirectionalSnapshot {
            dir_to_light: vec3(self.sun.dir[0], self.sun.dir[1], self.sun.dir[2]).normalize(),
            color: vec3(self.sun.color[0], self.sun.color[1], self.sun.color[2]),
            intensity: self.sun.intensity,
        }
    }

    /// Заполняющий свет неба (цвет × gain).
    pub fn ambient_sky(&self) -> glam::Vec3 {
        vec3(self.ambient.sky[0], self.ambient.sky[1], self.ambient.sky[2]) * self.ambient.sky_gain
    }

    /// Заполняющий свет земли (цвет × gain).
    pub fn ambient_ground(&self) -> glam::Vec3 {
        vec3(
            self.ambient.ground[0],
            self.ambient.ground[1],
            self.ambient.ground[2],
        ) * self.ambient.ground_gain
    }

    /// Декали мира с их id (модель + inverse собирает `stain()`).
    pub fn to_decals_with_ids(&self) -> Vec<(u64, DecalSnapshot)> {
        self.decals
            .iter()
            .map(|d| {
                let snap = stain(
                    vec3(d.center[0], d.center[1], d.center[2]),
                    d.diameter,
                    vec3(d.color[0], d.color[1], d.color[2]),
                    d.alpha,
                    d.roughness,
                );
                (d.id, snap)
            })
            .collect()
    }

    /// Сборка сцены из живого мира (Ctrl+S редактора, этап 5).
    ///
    /// Контент снимается как есть: трансформы разбираются в TRS (объекты
    /// собраны `trs()` — разбор точен), огни — в авторском виде (цвет без
    /// интенсивности, пульс не захватывается: он в отдельном множителе).
    /// Нюансы: ambient сохраняется с gain 1.0 (мир держит уже умноженный
    /// заполняющий свет); направление солнца — уже нормализованное
    /// (допустимо: загрузка нормализует повторно); -0.0 нормализуется.
    /// Сущности префаб-инстансов (14b) в обычные секции НЕ попадают —
    /// инстансы сериализуются свёрнутыми нодами с патчами.
    pub fn from_world(world: &World) -> Self {
        let (orbit_radius, height, target) = world.orbit_camera();
        Self {
            name: world.scene_name.clone(),
            camera: SceneCamera {
                orbit_radius: trim_zero(orbit_radius),
                height: trim_zero(height),
                target: trim_zero3([target.x, target.y, target.z]),
            },
            objects: (0..world.instances.len())
                .filter(|&i| !world.is_prefab_linked(EntityId::Object(world.instances[i].id)))
                .map(|i| author_object(world, i).expect("индекс из диапазона"))
                .collect(),
            lights: world
                .lights
                .iter()
                .filter(|l| !world.is_prefab_linked(EntityId::Light(l.id)))
                .map(author_light)
                .collect(),
            sun: SceneSun {
                dir: trim_zero3([world.sun.dir_to_light.x, world.sun.dir_to_light.y, world.sun.dir_to_light.z]),
                color: trim_zero3([world.sun.color.x, world.sun.color.y, world.sun.color.z]),
                intensity: trim_zero(world.sun.intensity),
            },
            ambient: SceneAmbient {
                sky: trim_zero3([world.ambient_sky.x, world.ambient_sky.y, world.ambient_sky.z]),
                sky_gain: 1.0,
                ground: trim_zero3([world.ambient_ground.x, world.ambient_ground.y, world.ambient_ground.z]),
                ground_gain: 1.0,
            },
            decals: (0..world.decals.len())
                .filter(|&i| !world.is_prefab_linked(EntityId::Decal(world.decal_ids[i])))
                .map(|i| author_decal(world, i).expect("индекс из диапазона"))
                .collect(),
            // Звук (этап 11b): авторские данные эмиттеров (позиция хозяина
            // не запекается) и глобальные настройки.
            audio: world
                .emitters
                .iter()
                .filter(|e| !world.is_prefab_linked(EntityId::Emitter(e.id)))
                .map(author_emitter)
                .collect(),
            // Частицы (этап 17): та же партиция по префаб-связям.
            particles: world
                .particles
                .iter()
                .filter(|p| !world.is_prefab_linked(EntityId::Particles(p.id)))
                .map(author_particles)
                .collect(),
            // Пустышки (этап 20): та же партиция.
            groups: (0..world.groups.len())
                .filter(|&i| !world.is_prefab_linked(EntityId::Group(world.groups[i].id)))
                .map(|i| author_group(world, i).expect("индекс из диапазона"))
                .collect(),
            // Камеры (этап 21): transform уже мировой (корневая сущность).
            cameras: world
                .cameras
                .iter()
                .filter(|c| !world.is_prefab_linked(EntityId::Camera(c.id)))
                .map(author_camera)
                .collect(),
            // Физика (этап 22): гравитация сцены.
            physics: ScenePhysicsSettings { gravity: [
                trim_zero(world.physics_gravity.x),
                trim_zero(world.physics_gravity.y),
                trim_zero(world.physics_gravity.z),
            ] },
            // Туман и экспозиция (этап 24d): настройки сцены.
            fog_density: world.fog_density,
            exposure: world.exposure,
            // Пост-цепочка (SG7c): uid → rel-ключ → «assets/…» (форма
            // asset_key); пост-параметры (SG9) — по rel-ключу.
            post_params: world
                .post_graph_uids
                .iter()
                .filter_map(|uid| {
                    let rel = world.shader_graph_paths.get(uid)?;
                    let v = world.post_sg_params.get(uid)?;
                    Some((format!("assets/{rel}"), v.clone()))
                })
                .collect(),
            post_graphs: world
                .post_graph_uids
                .iter()
                .filter_map(|uid| {
                    world.shader_graph_paths.get(uid).map(|rel| format!("assets/{rel}"))
                })
                .collect(),
            audio_settings: SceneAudioSettings {
                master_gain: trim_zero(world.audio.master_gain),
                doppler_factor: trim_zero(world.audio.doppler_factor),
                reverb_preset: world.audio.reverb_preset.as_key().to_string(),
                reverb_wet: trim_zero(world.audio.reverb_wet),
                echo_wet: trim_zero(world.audio.echo_wet),
                echo: SceneEchoParams {
                    delay: trim_zero(world.audio.echo.delay),
                    feedback: trim_zero(world.audio.echo.feedback),
                    damping: trim_zero(world.audio.echo.damping),
                },
            },
            // Инстансы (14b): свёрнутые записи — трансформ корня и патчи.
            instances: world
                .prefab_instances
                .iter()
                .map(|inst| SceneInstance {
                    id: inst.instance_id,
                    name: inst.name.clone(),
                    transform: root_transform(world, inst.instance_id),
                    source: GesRef { uid: inst.source_uid, path: inst.source_path.clone() },
                    patches: inst.patches.clone(),
                })
                .collect(),
            // from_world — выгрузка живого мира (Ctrl+S): файл не читался,
            // предупреждений парсера нет.
            warnings: Vec::new(),
        }
    }
}

/// Нейтральный документ с контентом (шаблоны префабов, 14b): глобальные
/// настройки спавном не читаются — заполняются дефолтом смок-сцен.
pub(crate) fn content_scene(
    name: String,
    objects: Vec<SceneObject>,
    lights: Vec<SceneLight>,
    decals: Vec<SceneDecal>,
    audio: Vec<SceneAudioEmitter>,
    particles: Vec<SceneParticles>,
    groups: Vec<SceneGroup>,
    cameras: Vec<SceneCameraNode>,
) -> SceneData {
    SceneData {
        name,
        camera: SceneCamera { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.4, 0.0] },
        objects,
        lights,
        decals,
        audio,
        particles,
        sun: SceneSun { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 },
        ambient: SceneAmbient {
            sky: [0.34, 0.46, 0.66],
            sky_gain: 0.12,
            ground: [0.32, 0.26, 0.2],
            ground_gain: 0.08,
        },
        audio_settings: SceneAudioSettings {
            master_gain: 1.0,
            doppler_factor: 1.0,
            reverb_preset: "off".into(),
            reverb_wet: 0.0,
            echo_wet: 0.0,
            echo: SceneEchoParams { delay: 0.0, feedback: 0.0, damping: 0.0 },
        },
        groups,
        cameras,
        instances: Vec::new(),
        physics: ScenePhysicsSettings::default(),
        fog_density: SceneFogSettings::default().density,
        exposure: 1.0,
        post_graphs: Vec::new(),
        post_params: BTreeMap::new(),
        warnings: Vec::new(),
    }
}

/// Декомпозиция мировой трансформы корня инстанса в авторский TRS.
fn root_transform(world: &World, instance_id: u64) -> GesTransform {
    // Вклад ИНСТАНСА в трансформ корня: instance_trs = root.world ∘
    // root_local⁻¹ — шаблонная локаль корня вычитается (иначе она
    // применялась бы дважды при каждом save/load).
    let inst = world
        .prefab_instances
        .iter()
        .find(|i| i.instance_id == instance_id);
    let Some(inst) = inst else {
        return GesTransform::default();
    };
    let Some(idx) = world.instances.iter().position(|o| o.id == inst.root_entity) else {
        return GesTransform::default();
    };
    let root_world = world.instances[idx].instance.transform;
    let root_local = inst
        .template
        .objects
        .iter()
        .find(|o| {
            o.parent.is_none()
                && crate::scene::derived_id(inst.instance_id, o.id) == inst.root_entity
        })
        .map(|t| {
            trs(
                vec3(t.pos[0], t.pos[1], t.pos[2]),
                vec3(t.rot_x, t.rot_y, t.rot_z),
                vec3(t.scale[0], t.scale[1], t.scale[2]),
            )
        })
        .unwrap_or(Mat4::IDENTITY);
    let (pos, rot, scale) = decompose_trs(root_world * root_local.inverse());
    GesTransform {
        pos: [pos.x, pos.y, pos.z],
        rot_x: rot.x,
        rot_y: rot.y,
        rot_z: rot.z,
        scale: [scale.x, scale.y, scale.z],
    }
}

/// Авторская запись объекта мира (idx в instances): TRS-декомпозиция
/// локального трансформа, материал, ссылка на меш. None — индекс вне сцены.
pub(crate) fn author_object(world: &World, idx: usize) -> Option<SceneObject> {
    let o = world.instances.get(idx)?;
    // Родитель — объект ИЛИ пустышка (этап 20): единый резолв по id.
    let parent_world = o.parent.and_then(|p| world.world_transform_of(p));
    let local = match parent_world {
        Some(pw) => pw.inverse() * o.instance.transform,
        None => o.instance.transform,
    };
    let (pos, rot, scale) = decompose_trs(local);
    let m = o.instance.material;
    Some(SceneObject {
        id: o.id,
        name: o.name.clone(),
        mesh: world.meshes.name_of(o.instance.mesh).to_string(),
        pos: [pos.x, pos.y, pos.z],
        rot_x: rot.x,
        rot_y: rot.y,
        rot_z: rot.z,
        scale: [scale.x, scale.y, scale.z],
        material: SceneMaterial {
            albedo: trim_zero3([m.albedo.x, m.albedo.y, m.albedo.z]),
            roughness: trim_zero(m.roughness),
            metalness: trim_zero(m.metalness),
            emissive: trim_zero(m.emissive_intensity),
            checker: m.checker,
            transmission: trim_zero(m.transmission),
            ior: trim_zero(m.ior),
            texture: if m.texture == 0 {
                None
            } else {
                Some(world.textures.name_of(m.texture).to_string())
            },
            shader: if m.shader == 0 {
                None
            } else {
                world.assets.path_of(m.shader).map(str::to_string)
            },
            sg_params: o.instance.sg_params.clone(),
        },
        transparent: o.instance.transparent,
        physics: o.physics.map(body_to_physics),
        behaviors: o.behaviors.clone(),
        behavior_graph: None,
        enabled: o.enabled,
        parent: o.parent,
    })
}

/// Авторская запись пустышки мира (idx в groups): TRS-декомпозиция
/// локального трансформа относительно родителя (объект или пустышка).
pub(crate) fn author_group(world: &World, idx: usize) -> Option<SceneGroup> {
    let g = world.groups.get(idx)?;
    let parent_world = g.parent.and_then(|p| world.world_transform_of(p));
    let local = match parent_world {
        Some(pw) => pw.inverse() * g.transform,
        None => g.transform,
    };
    let (pos, rot, scale) = decompose_trs(local);
    Some(SceneGroup {
        id: g.id,
        name: g.name.clone(),
        pos: [pos.x, pos.y, pos.z],
        rot_x: rot.x,
        rot_y: rot.y,
        rot_z: rot.z,
        scale: [scale.x, scale.y, scale.z],
        parent: g.parent,
    })
}

/// Авторская запись света мира.
pub(crate) fn author_light(l: &PointLight) -> SceneLight {
    SceneLight {
        id: l.id,
        name: l.name.clone(),
        pos: trim_zero3([l.position.x, l.position.y, l.position.z]),
        color: trim_zero3([l.color.x, l.color.y, l.color.z]),
        intensity: trim_zero(l.intensity),
        radius: trim_zero(l.radius),
    }
}

/// Авторская запись декали мира (i в decals; id — из decal_ids).
pub(crate) fn author_decal(world: &World, i: usize) -> Option<SceneDecal> {
    let d = world.decals.get(i)?;
    // stain(): model = T(center)·S(d, 0.08, d) — центр из колонки
    // переноса, диаметр из длины X-колонны масштаба.
    let c = d.model.w_axis.truncate();
    Some(SceneDecal {
        id: *world.decal_ids.get(i)?,
        center: trim_zero3([c.x, c.y, c.z]),
        diameter: trim_zero(d.model.x_axis.truncate().length()),
        color: trim_zero3([d.color.x, d.color.y, d.color.z]),
        alpha: trim_zero(d.alpha),
        roughness: trim_zero(d.roughness),
    })
}

/// Авторская запись эмиттера мира.
pub(crate) fn author_emitter(e: &AudioEmitter) -> SceneAudioEmitter {
    SceneAudioEmitter {
        id: e.id,
        name: e.name.clone(),
        buffer: e.buffer.clone(),
        attach: e.attach,
        pos: trim_zero3([e.pos.x, e.pos.y, e.pos.z]),
        gain: trim_zero(e.gain),
        pitch: trim_zero(e.pitch),
        looping: e.looping,
        reference_distance: trim_zero(e.reference_distance),
        max_distance: trim_zero(e.max_distance),
        send_reverb: trim_zero(e.send_reverb),
        send_echo: trim_zero(e.send_echo),
        occlusion: trim_zero(e.occlusion),
    }
}

/// Авторская запись партикл-системы мира (этап 17).
pub(crate) fn author_particles(pn: &ParticlesNode) -> SceneParticles {
    SceneParticles {
        id: pn.id,
        name: pn.name.clone(),
        attach: pn.attach,
        pos: trim_zero3([pn.pos.x, pn.pos.y, pn.pos.z]),
        params: pn.params.clone(),
    }
}

/// Обратная конверсия: параметры симуляции → файловое зеркало (этап 22).
pub(crate) fn body_to_physics(b: graphon_physics::BodyParams) -> GesPhysics {
    use graphon_physics::{BodyKind, ColliderKind};
    GesPhysics {
        body: match b.kind {
            BodyKind::Static => GesBodyKind::Static,
            BodyKind::Dynamic => GesBodyKind::Dynamic,
            BodyKind::Kinematic => GesBodyKind::Kinematic,
        },
        collider: match b.collider {
            ColliderKind::Box => GesColliderKind::Box,
            ColliderKind::Sphere => GesColliderKind::Sphere,
            ColliderKind::Capsule => GesColliderKind::Capsule,
        },
        mass: b.mass,
    }
}

/// Конверсия файлового зеркала физики в параметры симуляции (этап 22).
pub(crate) fn physics_to_body(g: GesPhysics) -> graphon_physics::BodyParams {
    use graphon_physics::{BodyKind, BodyParams, ColliderKind};
    BodyParams {
        kind: match g.body {
            GesBodyKind::Static => BodyKind::Static,
            GesBodyKind::Dynamic => BodyKind::Dynamic,
            GesBodyKind::Kinematic => BodyKind::Kinematic,
        },
        collider: match g.collider {
            GesColliderKind::Box => ColliderKind::Box,
            GesColliderKind::Sphere => ColliderKind::Sphere,
            GesColliderKind::Capsule => ColliderKind::Capsule,
        },
        mass: g.mass,
    }
}

/// Авторская запись камеры мира (этап 21): TRS-декомпозиция мирового
/// трансформа (камера — корневая сущность, родителя нет).
pub(crate) fn author_camera(c: &crate::world::CameraNode) -> SceneCameraNode {
    let (pos, rot, _) = decompose_trs(c.transform);
    SceneCameraNode {
        id: c.id,
        name: c.name.clone(),
        pos: [pos.x, pos.y, pos.z],
        rot_x: rot.x,
        rot_y: rot.y,
        rot_z: rot.z,
        fov: c.fov,
        near: c.near,
        far: c.far,
        fly: c.fly,
        speed: c.speed,
        sensitivity: c.sensitivity,
    }
}

impl SceneMaterial {
    /// Материал рендера из авторской записи.
    pub(crate) fn to_material(&self, textures: &TextureLibrary) -> MaterialSnapshot {
        MaterialSnapshot {
            albedo: vec3(self.albedo[0], self.albedo[1], self.albedo[2]),
            roughness: self.roughness,
            metalness: self.metalness,
            emissive_intensity: self.emissive,
            checker: self.checker,
            transmission: self.transmission,
            ior: self.ior,
            texture: self
                .texture
                .as_deref()
                .and_then(|name| textures.id_of(name))
                .unwrap_or(0),
            // Шейдер-граф (SG5): назначение через .ges придёт с ассетной
            // интеграцией; сцена пока всегда дефолтная поверхность.
            shader: 0,
            sg_params_key: 0,
            sg_statics_key: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Сцена с камерой (этап 21) — база тестов round-trip и Play.
    pub(crate) fn scene_with_camera() -> SceneData {
        let mut s = SceneData::demo();
        s.cameras.push(SceneCameraNode {
            id: 100,
            name: "Главная".into(),
            pos: [2.0, 1.7, 5.0],
            rot_x: -0.1,
            rot_y: 0.5,
            rot_z: 0.0,
            fov: 60.0,
            near: 0.2,
            far: 100.0,
            fly: true,
            speed: 8.0,
            sensitivity: 3.0,
        });
        s
    }

    /// Камера переживает round-trip GES → строка → GES без изменений
    /// (аддитивное расширение формата не ломает старые ноды).
    #[test]
    fn camera_round_trips_through_ges() {
        let scene = scene_with_camera();
        let text = scene.to_ges_string(None).unwrap();
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.cameras.len(), 1, "камера читается из файла");
        assert_eq!(back.cameras, scene.cameras, "поля камеры бит-в-бит");
        let text2 = back.to_ges_string(None).unwrap();
        assert_eq!(text, text2, "писатель детерминирован");
    }

    /// Дефолтные значения камеры не сериализуются: fly=false не пишется
    /// (файл остаётся компактным, round-trip честный).
    #[test]
    fn camera_defaults_not_serialized() {
        let mut scene = SceneData::demo();
        scene.cameras.push(SceneCameraNode {
            id: 101,
            name: "Кат-сцена".into(),
            pos: [0.0; 3],
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            fov: DEFAULT_CAM_FOV,
            near: DEFAULT_CAM_NEAR,
            far: DEFAULT_CAM_FAR,
            fly: false,
            speed: DEFAULT_CAM_SPEED,
            sensitivity: DEFAULT_CAM_SENSITIVITY,
        });
        let text = scene.to_ges_string(None).unwrap();
        assert!(!text.contains("fly:"), "fly=false не пишется: {text}");
        // Round-trip без потерь.
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.cameras, scene.cameras);
    }

    /// Физика (этап 22): payload round-trip бит-в-бит; дефолтные поля не
    /// пишутся; demo-сцена без физики не тянет секцию settings.physics.
    #[test]
    fn physics_round_trip_and_defaults() {
        let scene = scene_with_camera();
        // Демо-объекты без физики — physics: нигде не пишется.
        let demo_text = SceneData::demo().to_ges_string(None).unwrap();
        assert!(!demo_text.contains("physics:"), "demo.ges без физики");
        // «gravity» в demo-файле живёт в параметрах частиц — дефолтную
        // гравитацию сцены проверяем разбором, не подстрокой.
        let demo_back = SceneData::from_ges_str(&demo_text, &AssetRegistry::empty()).unwrap();
        assert_eq!(demo_back.physics, ScenePhysicsSettings::default());

        // Объект с физикой: полный payload.
        let mut s = scene_with_camera();
        s.objects[0].physics = Some(GesPhysics {
            body: GesBodyKind::Dynamic,
            collider: GesColliderKind::Sphere,
            mass: 2.5,
        });
        // Гравитация не по умолчанию — секция появляется.
        s.physics.gravity = [0.0, -3.0, 0.0];
        let text = s.to_ges_string(None).unwrap();
        assert!(text.contains("physics:"), "гравитация пишется при не-дефолте");
        assert!(text.contains("body: dynamic") && text.contains("collider: sphere"));
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.objects[0].physics, s.objects[0].physics);
        assert_eq!(back.physics.gravity, [0.0, -3.0, 0.0]);
        // Повторная запись — бит-в-бит.
        assert_eq!(text, back.to_ges_string(None).unwrap());
    }

    /// Поведения (этап 23): round-trip списка бит-в-бит, патч set/Null.
    #[test]
    fn behaviors_round_trip_and_patch() {
        use crate::scene::GesBehavior;
        let mut s = scene_with_camera();
        s.objects[1].behaviors = vec![
            GesBehavior::Rotate { speed: [10.0, 45.0, 0.0] },
            GesBehavior::PingPong { axis: [0.0, 1.0, 0.0], distance: 2.0, speed: 1.5 },
        ];
        let text = s.to_ges_string(None).unwrap();
        assert!(text.contains("behaviors:"), "список пишется");
        assert!(text.contains("rotate") && text.contains("pingpong"));
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.objects[1].behaviors, s.objects[1].behaviors);
        assert_eq!(text, back.to_ges_string(None).unwrap());

        // Патч: список меняется атомарно (внутренний тег type:), Null снимает.
        let yaml = "- type: rotate\n  speed: [0.0, 90.0, 0.0]\n- type: health\n  hp: 50.0";
        let value: serde_yaml_ng::Value =
            serde_yaml_ng::from_str(&yaml).expect("yaml behaviors");
        s.apply_patch(
            &GesPatch::Set { node: s.objects[1].id, prop: "behaviors".into(), value },
            &AssetRegistry::empty(),
        );
        assert_eq!(s.objects[1].behaviors.len(), 2);
        assert!(matches!(s.objects[1].behaviors[1], GesBehavior::Health { hp: 50.0 }));
        s.apply_patch(
            &GesPatch::Set {
                node: s.objects[1].id,
                prop: "behaviors".into(),
                value: Value::Null,
            },
            &AssetRegistry::empty(),
        );
        assert!(s.objects[1].behaviors.is_empty());
    }

    /// Визуальный скрипт (23b): ссылка переживает .ges round-trip, патч
    /// ставит путь и снимает Null'ом.
    #[test]
    fn behavior_ref_round_trip_and_patch() {
        let mut s = scene_with_camera();
        s.objects[1].behavior_graph = Some("behaviors/demo.geb".into());
        let text = s.to_ges_string(None).unwrap();
        assert!(text.contains("behaviors/demo.geb"), "ссылка не записана");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        // asset_key без реестра нормализует путь под корень — обе формы
        // резолвятся resolve_asset_path при загрузке.
        let path = back.objects[1].behavior_graph.as_deref().unwrap_or_default();
        assert!(path.ends_with("behaviors/demo.geb"), "ссылка испорчена: {path}");
        assert_eq!(text, back.to_ges_string(None).unwrap());
        // Без скрипта поле не пишется вовсе (каноническая компактность).
        let plain = scene_with_camera().to_ges_string(None).unwrap();
        assert!(!plain.contains("behavior_graph:"), "пустой behavior_graph не пишется");

        // Патч: путь ставится, Null снимает.
        let value: serde_yaml_ng::Value =
            serde_yaml_ng::from_str("behaviors/другой.geb").expect("yaml path");
        s.apply_patch(
            &GesPatch::Set {
                node: s.objects[1].id,
                prop: "behavior_graph".into(),
                value,
            },
            &AssetRegistry::empty(),
        );
        assert_eq!(s.objects[1].behavior_graph.as_deref(), Some("behaviors/другой.geb"));
        s.apply_patch(
            &GesPatch::Set {
                node: s.objects[1].id,
                prop: "behavior_graph".into(),
                value: Value::Null,
            },
            &AssetRegistry::empty(),
        );
        assert!(s.objects[1].behavior_graph.is_none());
    }

    /// Видимость (этап 24c): enabled: false переживает файл; патч
    /// включает; у включённых ключ не пишется; скрытый объект не попадает
    /// в кадр (extract фильтрует).
    #[test]
    fn enabled_round_trip_patch_and_extract() {
        let mut s = scene_with_camera();
        s.objects[1].enabled = false;
        let text = s.to_ges_string(None).unwrap();
        assert!(text.contains("enabled: false"), "выключенная нода пишется");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert!(!back.objects[1].enabled);
        // Демо-сцена без скрытых не пишет ключ вовсе (байт-в-байт).
        assert!(!SceneData::demo().to_ges_string(None).unwrap().contains("enabled:"));

        // Патч включает объект: ключ исчезает (true — дефолт).
        s.apply_patch(
            &GesPatch::Set {
                node: s.objects[1].id,
                prop: "enabled".into(),
                value: Value::Bool(true),
            },
            &AssetRegistry::empty(),
        );
        assert!(s.objects[1].enabled);
        assert!(!s.to_ges_string(None).unwrap().contains("enabled:"));

        // Мир: скрытый объект не попадает в снапшот кадра.
        s.objects[1].enabled = false;
        let world = World::from_scene(&s);
        let total = world.instances.len();
        let snap = world.extract(1.0, 50.0, 0.1, 100.0);
        assert_eq!(snap.instances.len(), total - 1, "скрытый не рендерится");
    }

    /// Туман и экспозиция (этап 24d): нестандартные едут в settings и
    /// обратно; дефолтные ключей не пишут (demo.ges байт-в-байт); мир и
    /// снапшот кадра подхватывают.
    #[test]
    fn fog_exposure_round_trip() {
        let mut s = SceneData::demo();
        s.fog_density = 0.012;
        s.exposure = 1.6;
        let text = s.to_ges_string(None).unwrap();
        assert!(text.contains("density: 0.012"), "туман в settings");
        assert!(text.contains("exposure: 1.6"), "экспозиция в settings");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert!((back.fog_density - 0.012).abs() < 1e-6);
        assert!((back.exposure - 1.6).abs() < 1e-6);
        // Дефолты — ключей нет.
        let text2 = SceneData::demo().to_ges_string(None).unwrap();
        assert!(!text2.contains("fog:") && !text2.contains("exposure:"));
        // Мир и кадр подхватывают.
        let world = World::from_scene(&back);
        assert!((world.fog_density - 0.012).abs() < 1e-6);
        assert!((world.exposure - 1.6).abs() < 1e-6);
        let snap = world.extract(1.0, 50.0, 0.1, 100.0);
        assert!((snap.exposure - 1.6).abs() < 1e-6);
        assert!((snap.fog_density - 0.012).abs() < 1e-6);
    }

    /// Пост-цепочка (SG7c): round-trip settings.post_graphs, дефолт не
    /// пишется; загрузка сцены миром восстанавливает uid-цепочку.
    #[test]
    fn post_chain_round_trip() {
        let mut s = SceneData::demo();
        s.post_graphs = vec![
            "assets/shader_graphs/vignette.gsg".to_string(),
            "assets/shader_graphs/pulse.gsg".to_string(),
        ];
        let text = s.to_ges_string(None).unwrap();
        assert!(text.contains("post_graphs:"), "цепочка в settings");
        assert!(text.contains("vignette.gsg") && text.contains("pulse.gsg"));
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(
            back.post_graphs,
            vec![
                "assets/shader_graphs/vignette.gsg".to_string(),
                "assets/shader_graphs/pulse.gsg".to_string(),
            ]
        );
        // Дефолт — ключа нет.
        let text2 = SceneData::demo().to_ges_string(None).unwrap();
        assert!(!text2.contains("post_graphs:"));
    }

    /// SG9: оверрайды параметров материала — round-trip .ges (только
    /// отличия), старая сцена без params читается.
    #[test]
    fn material_params_round_trip() {
        let mut s = SceneData::demo();
        s.objects[0].material.shader =
            Some("assets/shader_graphs/vignette.gsg".to_string());
        s.objects[0].material.sg_params.insert(
            "radius".to_string(),
            graphon_render::shader_graph::SgParamValue::Scalar(0.7),
        );
        s.objects[0].material.sg_params.insert(
            "tint".to_string(),
            graphon_render::shader_graph::SgParamValue::Color([1.0, 0.5, 0.5, 1.0]),
        );
        let text = s.to_ges_string(None).unwrap();
        assert!(text.contains("params:"), "params в material");
        assert!(text.contains("radius: 0.7"));
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.objects[0].material.sg_params.len(), 2);
        assert_eq!(
            back.objects[0].material.sg_params["radius"],
            graphon_render::shader_graph::SgParamValue::Scalar(0.7)
        );
        // Объект без оверрайдов — секции params нет.
        let text2 = SceneData::demo().to_ges_string(None).unwrap();
        assert!(!text2.contains("params:"), "пустые params не пишутся");
    }

    /// SG9: патч material.params.<имя> — set вставляет (число/цвет/путь),
    /// Null снимает оверрайд.
    #[test]
    fn material_params_patch() {
        let mut s = SceneData::demo();
        let reg = AssetRegistry::empty();
        let scalar: serde_yaml_ng::Value = serde_yaml_ng::from_str("0.9").unwrap();
        s.apply_patch(
            &GesPatch::Set {
                node: 1,
                prop: "material.params.radius".into(),
                value: scalar,
            },
            &reg,
        );
        assert_eq!(
            s.objects[0].material.sg_params["radius"],
            graphon_render::shader_graph::SgParamValue::Scalar(0.9)
        );
        let color: serde_yaml_ng::Value = serde_yaml_ng::from_str("[1, 0, 0, 1]").unwrap();
        s.apply_patch(
            &GesPatch::Set {
                node: 1,
                prop: "material.params.tint".into(),
                value: color,
            },
            &reg,
        );
        assert_eq!(s.objects[0].material.sg_params.len(), 2);
        // Null снимает.
        s.apply_patch(
            &GesPatch::Set {
                node: 1,
                prop: "material.params.radius".into(),
                value: serde_yaml_ng::Value::Null,
            },
            &reg,
        );
        assert!(!s.objects[0].material.sg_params.contains_key("radius"));
    }

    /// SG9: пост-параметры — round-trip settings.post_params.
    #[test]
    fn post_params_round_trip() {
        use graphon_render::shader_graph::SgParamValue;
        let mut s = SceneData::demo();
        s.post_graphs = vec!["assets/shader_graphs/vignette.gsg".to_string()];
        let mut over = std::collections::BTreeMap::new();
        over.insert("radius".to_string(), SgParamValue::Scalar(0.55));
        s.post_params
            .insert("assets/shader_graphs/vignette.gsg".to_string(), over);
        let text = s.to_ges_string(None).unwrap();
        assert!(text.contains("post_params:"));
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(
            back.post_params["assets/shader_graphs/vignette.gsg"]["radius"],
            SgParamValue::Scalar(0.55)
        );
        // Дефолт — ключа нет.
        let text2 = SceneData::demo().to_ges_string(None).unwrap();
        assert!(!text2.contains("post_params:"));
    }

    /// Патч physics — атомарный блок: set меняет целиком, Null снимает.
    #[test]
    fn physics_patch_set_and_clear() {
        let mut s = SceneData::demo();
        let yaml = "body: dynamic\ncollider: capsule\nmass: 4.0";
        let value: serde_yaml_ng::Value =
            serde_yaml_ng::from_str(yaml).expect("yaml физики");
        s.apply_patch(
            &GesPatch::Set { node: 1, prop: "physics".into(), value },
            &AssetRegistry::empty(),
        );
        let p = s.objects[0].physics.expect("физика назначена");
        assert_eq!(p.body, GesBodyKind::Dynamic);
        assert_eq!(p.collider, GesColliderKind::Capsule);
        assert_eq!(p.mass, 4.0);
        // Null снимает.
        s.apply_patch(
            &GesPatch::Set { node: 1, prop: "physics".into(), value: Value::Null },
            &AssetRegistry::empty(),
        );
        assert!(s.objects[0].physics.is_none());
    }

    /// Патчи адресуют камеру по id: transform.pos и camera.fov правятся,
    /// неизвестное свойство — warn (не паника).
    #[test]
    fn camera_patch_set_fov_and_pos() {
        let mut scene = scene_with_camera();
        scene.apply_patch(
            &GesPatch::Set {
                node: 100,
                prop: "camera.fov".into(),
                value: v_f32(75.0),
            },
            &AssetRegistry::empty(),
        );
        scene.apply_patch(
            &GesPatch::Set {
                node: 100,
                prop: "transform.pos".into(),
                value: v_f3([9.0, 2.0, 3.0]),
            },
            &AssetRegistry::empty(),
        );
        assert_eq!(scene.cameras[0].fov, 75.0);
        assert_eq!(scene.cameras[0].pos, [9.0, 2.0, 3.0]);
        // Remove по id убирает камеру.
        scene.apply_patch(&GesPatch::Remove { node: 100 }, &AssetRegistry::empty());
        assert!(scene.cameras.is_empty());
    }

    /// Демо-сцена переживает round-trip GES → строка → GES без изменений.
    #[test]
    fn demo_round_trips_through_ges() {
        let demo = SceneData::demo();
        let text = demo.to_ges_string(None).unwrap();
        assert_eq!(SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap(), demo);
    }

    /// Путь до файла сцены от корня репозитория (тесты выполняются с CWD
    /// пакета crates/graphon_app — поднимаемся до workspace-корня).
    fn repo_scene_path() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join(DEFAULT_SCENE_PATH)
    }

    /// Файл assets/scenes/demo.ges — БАЙТ-В-БАЙТ выгрузка встроенного
    /// demo() (детерминизм писателя = стабильные git-диффы). Файл
    /// генерируется бином scenedump; расхождение = кто-то поправил одну
    /// из сторон и забыл про вторую.
    #[test]
    fn demo_ges_file_is_canonical_dump() {
        let path = repo_scene_path();
        let expected = SceneData::demo().to_ges_string(None).unwrap_or_else(|e| panic!("{e}"));
        let actual = fs::read_to_string(&path).unwrap_or_else(|e| {
            panic!(
                "{}: {e} — сгенерируй: cargo run --bin scenedump",
                path.display()
            )
        });
        assert_eq!(actual, expected);
    }

    /// Частично записанные разделы material/light/decal парсятся: недостающие
    /// поля берут serde-дефолты (раньше такой файл целиком отвергался — а
    /// битая сцена при старте молча заменяется демо).
    #[test]
    fn partial_payload_sections_parse() {
        let src = r"
scene: { version: 1, name: 'частичные разделы' }
settings:
  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }
  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }
  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }
nodes:
  - id: 1
    name: Ламбертов куб
    mesh:
      source: { path: procedural:cube }
      material: { roughness: 0.5 }
  - id: 2
    name: Тусклый свет
    kind: light
    light: { intensity: 3.0 }
  - id: 3
    name: Пятнышко
    kind: decal
    decal: { diameter: 2.5 }
";
        let scene = SceneData::from_ges_str(src, &AssetRegistry::empty()).unwrap();
        assert_eq!(scene.objects[0].material.albedo, [1.0; 3], "albedo — дефолт белый");
        assert_eq!(scene.objects[0].material.roughness, 0.5);
        assert_eq!(scene.lights[0].intensity, 3.0);
        assert_eq!(scene.lights[0].color, [1.0; 3]);
        assert_eq!(scene.decals[0].diameter, 2.5);
        assert_eq!(scene.decals[0].roughness, 0.5);
    }

    /// Подмена по uid (вне реестра) и дубль id попадают в warnings —
    /// редактор показывает их сводкой после загрузки (раньше только лог).
    #[test]
    fn from_ges_collects_warnings() {
        let src = r"
scene: { version: 1, name: 'с предупреждениями' }
settings:
  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }
  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }
  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }
nodes:
  - id: 7
    name: Куб с битым uid
    mesh:
      source: { uid: 12345678901234567890, path: meshes/нет.gltf }
      material: { albedo: [0.5, 0.5, 0.5] }
  - id: 7
    name: Дубль id
    mesh:
      source: { path: procedural:cube }
      material: { albedo: [0.5, 0.5, 0.5] }
";
        let scene = SceneData::from_ges_str(src, &AssetRegistry::empty()).unwrap();
        assert!(
            scene.warnings.iter().any(|w| w.contains("не найден в реестре")),
            "{:?}",
            scene.warnings
        );
        assert!(
            scene.warnings.iter().any(|w| w.contains("дублирующийся id")),
            "{:?}",
            scene.warnings
        );
        // Чистая сцена предупреждений не приносит — сводка не показывается.
        let clean = SceneData::from_ges_str(
            &SceneData::demo().to_ges_string(None).unwrap(),
            &AssetRegistry::empty(),
        )
        .unwrap();
        assert!(clean.warnings.is_empty(), "{:?}", clean.warnings);
    }

    /// Папка сцен от корня репозитория (CWD тестов = crates/graphon_app).
    fn repo_scenes_dir() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("assets/scenes")
    }

    /// Каждая .ges в assets/scenes (смоуки + тестовые карты) парсится,
    /// проходит валидацию капов и дедуп id. Битая сцена при старте движка
    /// молча заменяется демо — тест ловит это до запуска.
    #[test]
    fn all_scene_files_load_and_validate() {
        let dir = repo_scenes_dir();
        let registry = AssetRegistry::scan(dir.ancestors().nth(1).unwrap());
        let mut files: Vec<std::path::PathBuf> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().map_or(false, |e| e == "ges"))
            .collect();
        files.sort();
        assert!(files.len() >= 10, "сцены пропали из assets/scenes");
        for path in files {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let loaded = SceneData::load(path.to_str().unwrap(), &registry);
            assert!(loaded.is_ok(), "{name}: {}", loaded.unwrap_err());
        }
    }

    /// Все файловые ссылки сцен указывают на существующие ассеты, а
    /// ненулевой uid — на тот же путь в реестре: ловит опечатки в путях
    /// и расхождение uid↔путь (uid выигрывает у пути — смещённый uid
    /// молча подменяет файл другим).
    #[test]
    fn scene_files_reference_existing_assets() {
        fn push_ref(out: &mut Vec<GesRef>, r: &Option<GesRef>) {
            if let Some(r) = r {
                out.push(r.clone());
            }
        }
        fn collect_node(node: &GesNode, out: &mut Vec<GesRef>) {
            if let Some(mesh) = &node.mesh {
                out.push(mesh.source.clone());
                push_ref(out, &mesh.material.texture);
                push_ref(out, &mesh.material.shader);
            }
            if let Some(audio) = &node.audio {
                out.push(audio.buffer.clone());
            }
            if let Some(particles) = &node.particles {
                push_ref(out, &particles.texture);
            }
            if let Some(instance) = &node.instance {
                out.push(instance.source.clone());
            }
            push_ref(out, &node.behavior_graph);
            for child in &node.children {
                collect_node(child, out);
            }
        }

        let dir = repo_scenes_dir();
        let assets_root = dir.ancestors().nth(1).unwrap().to_path_buf();
        let registry = AssetRegistry::scan(&assets_root);
        let mut files: Vec<std::path::PathBuf> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().map_or(false, |e| e == "ges"))
            .collect();
        files.sort();
        for path in files {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let src = fs::read_to_string(&path).unwrap();
            let doc: GesDocument =
                serde_yaml_ng::from_str(&src).unwrap_or_else(|e| panic!("{name}: разбор: {e}"));
            let mut refs = doc.settings.post_graphs.clone();
            for node in &doc.nodes {
                collect_node(node, &mut refs);
            }
            for r in refs {
                if r.path.starts_with("procedural:") {
                    continue;
                }
                // Суффикс #ИмяМеша выбирает суб-меш и файла не касается;
                // префикс assets/ в файле допустим, реестр хранит без него.
                let base = r.path.split('#').next().unwrap();
                let rel = base.strip_prefix("assets/").unwrap_or(base);
                assert!(
                    assets_root.join(rel).exists(),
                    "{name}: ссылка на отсутствующий ассет {}",
                    r.path
                );
                if r.uid != 0 {
                    let registered = registry.path_of(r.uid).unwrap_or_else(|| {
                        panic!("{name}: uid {} ({}) вне реестра", r.uid, r.path)
                    });
                    let registered_base = registered.split('#').next().unwrap();
                    assert_eq!(
                        registered_base,
                        rel,
                        "{name}: uid {} ведёт на {}, в файле записан {}",
                        r.uid,
                        registered_base,
                        rel
                    );
                }
            }
        }
    }

    /// Капы рендера валидируются при загрузке.
    #[test]
    fn validate_enforces_render_caps() {
        let mut scene = SceneData::demo();
        scene.objects = (0..=MAX_INSTANCES)
            .map(|i| SceneObject {
                id: 1000 + i as u64,
                name: format!("Камень {i}"),
                mesh: "cube".to_string(),
                physics: None,
                behaviors: Vec::new(),
                behavior_graph: None,
                enabled: true,
                pos: [0.0; 3],
                rot_x: 0.0,
                rot_y: 0.0,
                rot_z: 0.0,
                scale: [1.0; 3],
                material: SceneMaterial {
                sg_params: BTreeMap::new(),
                    albedo: [0.5; 3],
                    roughness: 1.0,
                    metalness: 0.0,
                    emissive: 0.0,
                    checker: false,
                    transmission: 0.0,
                    ior: 1.5,
                    texture: None,
                shader: None,
                },
                transparent: false,
                parent: None,
            })
            .collect();
        assert!(scene.validate().is_err(), "перебор объектов ловится");

        scene.objects.clear();
        scene.lights = (0..=MAX_POINT_LIGHTS)
            .map(|i| SceneLight {
                id: 2000 + i as u64,
                name: format!("Огонь {i}"),
                pos: [0.0; 3],
                color: [1.0; 3],
                intensity: 1.0,
                radius: 1.0,
            })
            .collect();
        assert!(scene.validate().is_err(), "перебор огней ловится");

        scene.lights.clear();
        scene.decals = (0..=MAX_DECALS)
            .map(|i| SceneDecal {
                id: 3000 + i as u64,
                center: [0.0; 3],
                diameter: 1.0,
                color: [1.0; 3],
                alpha: 1.0,
                roughness: 0.5,
            })
            .collect();
        assert!(scene.validate().is_err(), "перебор декалей ловится");
    }

    /// Битый YAML даёт внятную ошибку, а не панику.
    #[test]
    fn broken_ges_reports_error() {
        let err = SceneData::from_ges_str("nodes: [ обрыв", &AssetRegistry::empty()).unwrap_err();
        assert!(!err.is_empty(), "ошибка не пустая");
    }

    /// YAML-ловушки в именах: «on», «1.10», дата, кавычки — round-trip
    /// без порчи (сердец сценария: писатель читатель одной схемы).
    #[test]
    fn trap_strings_survive_round_trip() {
        let mut scene = SceneData::demo();
        let traps = ["on", "off", "yes", "1.10", "2026-09-28", "«кавычки» \n перенос", "# hash", "- dash"];
        for (i, t) in traps.iter().enumerate() {
            scene.objects[i].name = (*t).to_string();
        }
        let text = scene.to_ges_string(None).unwrap();
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        for (i, t) in traps.iter().enumerate() {
            assert_eq!(back.objects[i].name, *t, "ловушка {t:?} испорчена");
        }
    }

    /// Шейдер-граф в материале (SG5): ссылка переживает .ges round-trip.
    #[test]
    fn shader_ref_round_trip() {
        let mut scene = SceneData::demo();
        scene.objects[0].material.shader = Some("shader_graphs/demo.gsg".into());
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("shader_graphs/demo.gsg"), "ссылка не записана");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        // asset_key без реестра нормализует путь под корень («assets/…») —
        // обе формы резолвятся resolve_asset_path при загрузке.
        let path = back.objects[0].material.shader.as_deref().unwrap_or_default();
        assert!(path.ends_with("shader_graphs/demo.gsg"), "ссылка испорчена: {path}");
        // Без графа поле не пишется вовсе (каноническая компактность).
        let plain = SceneData::demo().to_ges_string(None).unwrap();
        assert!(!plain.contains("shader:"), "пустой shader не должен писаться");
    }

    /// Стабильные id: round-trip через файл сохраняет id всех сущностей
    /// бит-в-бит — предусловие git-мержей и патчей префабов (14b).
    #[test]
    fn ids_survive_save_load() {
        let world = World::from_scene(&SceneData::demo());
        let scene = SceneData::from_world(&world);
        let text = scene.to_ges_string(None).unwrap();
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        let obj_ids = |s: &SceneData| -> Vec<u64> { s.objects.iter().map(|o| o.id).collect() };
        let light_ids = |s: &SceneData| -> Vec<u64> { s.lights.iter().map(|l| l.id).collect() };
        let decal_ids = |s: &SceneData| -> Vec<u64> { s.decals.iter().map(|d| d.id).collect() };
        let audio_ids = |s: &SceneData| -> Vec<u64> { s.audio.iter().map(|a| a.id).collect() };
        assert_eq!(obj_ids(&back), obj_ids(&scene), "id объектов");
        assert_eq!(light_ids(&back), light_ids(&scene), "id огней");
        assert_eq!(decal_ids(&back), decal_ids(&scene), "id декалей");
        assert_eq!(audio_ids(&back), audio_ids(&scene), "id эмиттеров");
        assert_eq!(back.audio[0].attach, scene.audio[0].attach, "attach по id");
    }

    /// Иерархия в файле — вложенность: ребёнок читается с parent-id,
    /// повторная запись снова вкладывает его в родителя.
    #[test]
    fn hierarchy_nests_in_ges_tree() {
        let mut scene = SceneData::demo();
        scene.objects[2].parent = Some(scene.objects[1].id);
        let text = scene.to_ges_string(None).unwrap();
        // Ребёнок — внутри children родителя (вложенность, а не ссылка).
        let parent_pos = text.find("Глиняный куб").unwrap();
        let child_pos = text.find("Синяя сфера").unwrap();
        let parent_close = text[parent_pos..].find("Дальний куб").unwrap() + parent_pos;
        assert!(
            child_pos > parent_pos && child_pos < parent_close,
            "ребёнок вложен в секцию родителя"
        );
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.objects[2].parent, Some(back.objects[1].id));
    }

    /// Эмиттер с attach вкладывается в меш-ноду хозяина и читается
    /// обратно (attach по id, не по имени).
    #[test]
    fn audio_attach_nests_under_host() {
        let text = SceneData::demo().to_ges_string(None).unwrap();
        // «Радар прыгуна» — ребёнок прыгуна: имя эмиттера идёт ПОЗЖЕ имени
        // хозяина и ДО конца секции прыгуна (следующий корень — свет).
        let hopper = text.find("Прыгающий куб").unwrap();
        let radar = text.find("Радар прыгуна").unwrap();
        let next_root = text[hopper..].find("Холодный статичный").unwrap() + hopper;
        assert!(radar > hopper && radar < next_root, "эмиттер вложен в хозяина");

        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        let hopper_id = back.objects.iter().find(|o| o.name == HOPPER_NAME).unwrap().id;
        assert_eq!(back.audio[0].attach, Some(hopper_id));
        assert_eq!(back.audio[1].attach, None, "гул — корень");
    }

    /// Текстурная ссылка материала резолвится в слой библиотеки (этап 7b):
    /// известное имя — слой, неизвестное — 0 (белый), рендер не падает.
    #[test]
    fn material_texture_resolves_to_layer() {
        let scene_for = |tex: &str| {
            let mut scene = SceneData::demo();
            scene.objects.truncate(1);
            scene.lights.clear();
            scene.decals.clear();
            scene.audio.clear();
            scene.objects[0].material.texture = Some(tex.to_string());
            scene
        };

        let scene = scene_for("assets/textures/grid.png");
        // texture_refs теперь включает и текстуры частиц (демо-костёр —
        // procedural:soft): материалы + частицы в порядке появления.
        assert_eq!(
            scene.texture_refs(),
            vec!["assets/textures/grid.png", "procedural:soft"]
        );

        let mut textures = TextureLibrary::with_white_layer();
        textures.push("assets/textures/grid.png".into(), &[1, 2, 3, 255], 1, 1);
        let library = MeshLibrary::procedural();
        let instances = scene.to_instances(&library, &textures);
        assert_eq!(instances[0].3.material.texture, 1, "слой сетки");

        // Неизвестное имя материала — белый слой (0).
        let unknown = scene_for("нет такой текстуры");
        let instances = unknown.to_instances(&library, &textures);
        assert_eq!(instances[0].3.material.texture, 0, "фолбэк на белый");
    }

    /// Мир → сцена → мир: контент бит-в-бит (этап 5, Ctrl+S/Ctrl+O).
    /// Трансформы собраны trs() — декомпозиция в TRS точна; огни хранят
    /// авторские цвет/интенсивность/имя (пульс — отдельный множитель);
    /// декали восстанавливаются из матриц; ambient — с gain 1.0.
    #[test]
    fn world_to_scene_round_trip() {
        let world = World::from_scene(&SceneData::demo());
        let scene = SceneData::from_world(&world);
        scene.validate().expect("сцена из мира в капах");
        let back = World::from_scene(&scene);

        assert_eq!(back.scene_name, world.scene_name);
        assert_eq!(back.instances.len(), world.instances.len());
        for (a, b) in world.instances.iter().zip(&back.instances) {
            assert_eq!(a.name, b.name);
            assert_eq!(a.id, b.id, "{}: id", a.name);
            assert_eq!(a.parent, b.parent, "{}: parent", a.name);
            assert_eq!(a.instance.mesh, b.instance.mesh);
            // Декомпозиция кватерниона даёт ~1 ulp на синусах поворота —
            // сравниваем с допуском (субпиксельно, картинка идентична).
            assert!(
                a.instance.transform.abs_diff_eq(b.instance.transform, 1e-4),
                "{}: {:?} vs {:?}",
                a.name,
                a.instance.transform,
                b.instance.transform
            );
            assert_eq!(
                format!("{:?}", a.instance.material),
                format!("{:?}", b.instance.material),
                "{}",
                a.name
            );
            assert_eq!(a.instance.transparent, b.instance.transparent);
        }
        assert_eq!(back.lights.len(), world.lights.len());
        for (a, b) in world.lights.iter().zip(&back.lights) {
            assert_eq!(a.position, b.position);
            assert_eq!(a.color, b.color, "авторский цвет огня");
            assert_eq!(a.intensity, b.intensity);
            assert_eq!(a.radius, b.radius);
        }
        assert_eq!(back.sun.dir_to_light, world.sun.dir_to_light);
        assert_eq!(back.sun.color, world.sun.color);
        assert_eq!(back.ambient_sky, world.ambient_sky, "ambient не теряется");
        assert_eq!(back.ambient_ground, world.ambient_ground);
        assert_eq!(back.decals.len(), world.decals.len());
        for (a, b) in world.decals.iter().zip(&back.decals) {
            assert_eq!(a.model, b.model, "декаль восстановлена из матрицы");
            assert_eq!(a.color, b.color);
        }
        // Звук (этап 11b): эмиттеры и настройки переживают round-trip.
        assert_eq!(back.emitters, world.emitters, "эмиттеры без потерь");
        assert_eq!(back.audio, world.audio, "настройки звука без потерь");
        assert_eq!(back.orbit_camera(), world.orbit_camera());
    }

    /// Сохранение живого мира в GES и загрузка обратно — файл читается и
    /// совпадает со сборкой (инвариант Ctrl+S → перезапуск → Ctrl+O).
    #[test]
    fn saved_world_file_reload_identical() {
        let world = World::from_scene(&SceneData::demo());
        // Имитируем правку редактора: сдвиг объекта и новый цвет.
        let mut world = world;
        world.instances[2].instance.transform =
            trs(glam::vec3(5.0, 2.0, -1.0), glam::vec3(0.0, 0.7, 0.0), glam::Vec3::ONE);
        world.instances[2].instance.material.albedo = glam::vec3(0.9, 0.1, 0.2);

        let scene = SceneData::from_world(&world);
        let text = scene.to_ges_string(None).unwrap();
        let reloaded = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        let back = World::from_scene(&reloaded);

        assert!(
            back.instances[2].instance.transform.abs_diff_eq(world.instances[2].instance.transform, 1e-4),
            "трансформ восстановлен (допуск 1 ulp кватерниона)"
        );
        assert_eq!(back.instances[2].instance.material.albedo, world.instances[2].instance.material.albedo);
    }

    /// Дубликаты id в файле перегенерируются с warn — мир не склеивает
    /// разные ноды в одну.
    #[test]
    fn duplicate_ids_are_reassigned() {
        let mut scene = SceneData::demo();
        scene.objects[2].id = scene.objects[1].id; // рукотворный дубль
        let text = scene.to_ges_string(None).unwrap();
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_ne!(back.objects[1].id, back.objects[2].id, "дубль разъехался");
        assert_eq!(back.objects.len(), scene.objects.len(), "ничего не потеряно");
    }

    /// Частицы: все 4 режима кривых и градиент переживают round-trip
    /// YAML бит-в-бит (писатель-читатель одной схемы — контракт панели).
    #[test]
    fn particles_round_trip_all_curve_modes() {
        let mut scene = SceneData::demo();
        scene.particles.clear();
        scene.particles.push(SceneParticles {
            id: 900,
            name: "Все режимы".to_string(),
            attach: None,
            pos: [1.0, 0.0, 2.0],
            params: ParticleParams {
                speed: MinMaxCurve::Constant(1.5),
                lifetime: MinMaxCurve::Between(0.5, 2.0),
                size: MinMaxCurve::Curve {
                    keys: vec![CurveKey(0.0, 1.0), CurveKey(0.5, 0.7), CurveKey(1.0, 0.1)],
                },
                angular_velocity: MinMaxCurve::BetweenCurves {
                    a: vec![CurveKey(0.0, -1.0), CurveKey(1.0, 1.0)],
                    b: vec![CurveKey(0.0, 2.0), CurveKey(1.0, -2.0)],
                },
                start_color: MinMaxColor::Two([1.0, 0.5, 0.2, 1.0], [0.2, 0.4, 1.0, 1.0]),
                color_over_lifetime: ColorGradient {
                    keys: vec![
                        GradientKey { t: 0.0, color: [1.0, 1.0, 1.0, 1.0] },
                        GradientKey { t: 1.0, color: [0.0, 0.0, 0.0, 0.0] },
                    ],
                },
                texture: Some("procedural:soft".to_string()),
                ..ParticleParams::default()
            },
        });
        let text = scene.to_ges_string(None).unwrap();
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.particles, scene.particles, "round-trip частиц бит-в-бит");
    }

    /// Частицы с attach вкладываются в меш-ноду хозяина и читаются с
    /// ЛОКАЛЬНЫМ offset (как у эмиттера звука).
    #[test]
    fn particles_attach_nests_under_host() {
        let mut scene = SceneData::demo();
        scene.particles.clear();
        let hopper_id = scene.objects.iter().find(|o| o.name == HOPPER_NAME).unwrap().id;
        scene.particles.push(SceneParticles {
            id: 901,
            name: "Факел".to_string(),
            attach: Some(hopper_id),
            pos: [0.0, 0.6, 0.0],
            params: ParticleParams::default(),
        });
        let text = scene.to_ges_string(None).unwrap();
        let hopper = text.find(HOPPER_NAME).unwrap();
        let torch = text.find("Факел").unwrap();
        let next_root = text[hopper..].find("Холодный статичный").unwrap() + hopper;
        assert!(torch > hopper && torch < next_root, "частицы вложены в хозяина");

        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.particles[0].attach, Some(hopper_id));
        assert_eq!(back.particles[0].pos, [0.0, 0.6, 0.0], "локальный offset");
    }

    /// Патчи: particles.params — атомарный set-патч (YAML-мапа разбирается
    /// целиком), particles.texture — путь; add/remove частиц работают.
    #[test]
    fn particles_patches_set_params_and_texture() {
        let mut scene = SceneData::demo();
        let pid = scene.particles[0].id;
        let params: ParticleParams = serde_yaml_ng::from_str(
            "{capacity: 64, spawn_rate: 10.0, shape: {kind: sphere, radius: 0.5}}",
        )
        .unwrap();
        let params_value = serde_yaml_ng::to_value(&params).unwrap();
        scene.apply_patches(
            &[
                GesPatch::Set { node: pid, prop: "particles.params".into(), value: params_value },
                GesPatch::Set {
                    node: pid,
                    prop: "particles.texture".into(),
                    value: serde_yaml_ng::Value::String("textures/fire.png".into()),
                },
                GesPatch::Remove { node: pid },
            ],
            &AssetRegistry::empty(),
        );
        assert!(scene.particles.is_empty(), "remove удалил систему");
    }

    /// Префаб с частицами: спавн деривирует id, связь с шаблоном есть,
    /// attach ремапится, drop снимает сущности (17f).
    #[test]
    fn prefab_with_particles_spawns_and_drops() {
        use crate::world::{EntityId, ParticlesNode};
        let mut template = crate::scene::content_scene(
            "с частицами".into(),
            vec![crate::scene::SceneObject {
                id: 1,
                name: "Столб".into(),
                mesh: "cube".into(),
                physics: None,
                behaviors: Vec::new(),
                behavior_graph: None,
                enabled: true,
                pos: [0.0; 3],
                rot_x: 0.0,
                rot_y: 0.0,
                rot_z: 0.0,
                scale: [1.0; 3],
                material: crate::scene::SceneMaterial {
                sg_params: BTreeMap::new(),
                    albedo: [0.5; 3],
                    roughness: 1.0,
                    metalness: 0.0,
                    emissive: 0.0,
                    checker: false,
                    transmission: 0.0,
                    ior: 1.5,
                    texture: None,
                shader: None,
                },
                transparent: false,
                parent: None,
            }],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![crate::scene::SceneParticles {
                id: 2,
                name: "Пламя".into(),
                attach: Some(1),
                pos: [0.0, 0.9, 0.0],
                params: ParticleParams::default(),
            }],
            Vec::new(),
            Vec::new(),
        );
        template.camera = crate::scene::SceneCamera {
            orbit_radius: 9.5,
            height: 4.4,
            target: [0.0, 0.9, 0.0],
        };
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let sid = world.spawn_prefab_from_template(
            500,
            "инстанс",
            0,
            "prefabs/test.gesp".into(),
            &template,
            &[],
            crate::world::trs(glam::vec3(3.0, 0.0, -2.0), glam::Vec3::ZERO, glam::Vec3::ONE),
        );
        // Частица заспавнилась (демо-костёр + одна из префаба), id
        // деривирован, attach указывает на меша.
        assert_eq!(world.particles.len(), 2, "частица из префаба");
        let node = world.particles.last().unwrap();
        assert_eq!(node.id, crate::scene::derived_id(500, 2), "id деривирован");
        assert_eq!(
            node.attach,
            Some(crate::scene::derived_id(500, 1)),
            "attach ремапнут"
        );
        // Связь с шаблоном: правки уходят в патчи.
        let link = world.link_of(node.id).expect("связь с префабом");
        assert_eq!(link.template_id, 2);
        let last = world.particles.len() - 1;
        world.particles[last].params.spawn_rate = 99.0;
        let diffs = world.entity_template_diff(
            link,
            &crate::world::EntityValue::Particles(world.particles[last].clone()),
        );
        assert!(
            diffs.iter().any(|(prop, _)| *prop == "particles.params"),
            "дифф параметров: {diffs:?}"
        );
        // Патч применяется к шаблону (сетевой путь панели).
        let mut patched = template.clone();
        let value = serde_yaml_ng::to_value(&world.particles[last].params).unwrap();
        patched.apply_patch(&GesPatch::Set { node: 2, prop: "particles.params".into(), value }, &crate::asset_ids::AssetRegistry::empty());
        assert!((patched.particles[0].params.spawn_rate - 99.0).abs() < 1e-6);
        // Удаление инстанса снимает частицы со слотов.
        let removed = world.drop_prefab_entities(sid);
        assert_eq!(world.particles.len(), 1, "ушла только частица инстанса");
        assert!(
            removed.iter().any(|(slot, _)| matches!(slot, crate::world::EntitySlot::Particles(_))),
            "в снимке есть частицы"
        );
        let _: Option<ParticlesNode> = None;
        let _ = EntityId::Particles(0);
    }

    /// Свет-нода, вложенная в меш, получает мировую позицию предка.
    #[test]
    fn nested_light_composes_ancestor_transform() {
        let doc: GesDocument = serde_yaml_ng::from_str(
            r#"{
                scene: { version: 1, name: "т" },
                settings: {
                    camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] },
                    sun: { dir: [0.5, 0.5, 0.7], color: [1.0, 1.0, 1.0], intensity: 8.0 },
                    ambient: { sky: [0, 0, 0], sky_gain: 0.0, ground: [0, 0, 0], ground_gain: 0.0 },
                },
                nodes: [
                    { id: 1, name: "Родитель", kind: mesh, transform: { pos: [10.0, 0.0, 5.0] },
                      mesh: { source: { path: "procedural:cube" }, material: { albedo: [1, 1, 1] } },
                      children: [
                        { id: 2, name: "Лампа", kind: light, transform: { pos: [0.0, 2.0, 0.0] },
                          light: { color: [1, 1, 1], intensity: 5.0, radius: 4.0 } },
                      ] },
                ],
            }"#,
        )
        .unwrap();
        let scene = SceneData::from_ges(doc, &AssetRegistry::empty()).unwrap();
        assert_eq!(scene.lights[0].pos, [10.0, 2.0, 5.0], "свет унаследовал позицию меша");
        assert_eq!(scene.objects[0].pos, [10.0, 0.0, 5.0], "меш — локальный TRS");
    }

    /// Этап 19: полный поворот (Эйлер YXZ) переживает round-trip через
    /// файл: поля равны, мировая матрица восстанавливается бит-в-бит;
    /// rot_x/rot_z = 0 в файл не пишутся (обратная совместимость дампа).
    #[test]
    fn tilted_object_round_trips_through_ges() {
        let rot = glam::vec3(0.4, 0.7, -0.3);
        let mut scene = SceneData::demo();
        scene.objects[1].rot_x = rot.x;
        scene.objects[1].rot_y = rot.y;
        scene.objects[1].rot_z = rot.z;
        let text = scene.to_ges_string(None).expect("сериализация");

        // Нулевые оси демо-объектов не пишутся: литерал «rot_x:» встречается
        // ровно один раз (у наклонённого объекта).
        assert_eq!(text.matches("rot_x:").count(), 1, "нули не сериализуются");

        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).expect("разбор");
        let o = &back.objects[1];
        assert!((o.rot_x - rot.x).abs() < 1e-6);
        assert!((o.rot_y - rot.y).abs() < 1e-6);
        assert!((o.rot_z - rot.z).abs() < 1e-6);
        // Матрица из авторских полей совпадает с прямой композицией.
        let m = crate::world::trs(
            glam::vec3(o.pos[0], o.pos[1], o.pos[2]),
            glam::vec3(o.rot_x, o.rot_y, o.rot_z),
            glam::vec3(o.scale[0], o.scale[1], o.scale[2]),
        );
        let expected = crate::world::trs(
            glam::vec3(0.0, 0.8, 0.0),
            rot,
            glam::vec3(1.6, 1.6, 1.6),
        );
        assert!(m.abs_diff_eq(expected, 1e-5), "{m:?} vs {expected:?}");
    }

    /// Патч по новой оси: transform.rot_x применяется (этап 19, инстансы).
    #[test]
    fn patch_sets_rot_x() {
        let mut scene = SceneData::demo();
        let id = scene.objects[1].id;
        scene.apply_patches(
            &[GesPatch::Set {
                node: id,
                prop: "transform.rot_x".into(),
                value: serde_yaml_ng::from_str("0.25").unwrap(),
            }],
            &AssetRegistry::empty(),
        );
        assert!((scene.objects[1].rot_x - 0.25).abs() < 1e-6);
    }

    /// Этап 20: пустышка переживает round-trip (kind: group), патчится,
    /// remove каскадом уносит ребёнка-объекта.
    #[test]
    fn group_round_trip_patch_and_remove() {
        let mut scene = SceneData::demo();
        scene.groups.push(SceneGroup {
            id: 777,
            name: "Группа".into(),
            pos: [1.0, 2.0, 3.0],
            rot_x: 0.1,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [2.0; 3],
            parent: None,
        });
        // Объект-ребёнок пустышки.
        let child_id = scene.objects[2].id;
        scene.objects[2].parent = Some(777);

        let text = scene.to_ges_string(None).expect("сериализация");
        assert!(text.contains("kind: group"), "kind: group в файле");

        let mut back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).expect("разбор");
        assert_eq!(back.groups.len(), 1);
        assert_eq!(back.groups[0].id, 777);
        assert_eq!(back.groups[0].pos, [1.0, 2.0, 3.0]);
        // Ребёнок ищется по id: порядок плоского списка после загрузки
        // меняется (дети групп идут после корней).
        let child_back = back.objects.iter().find(|o| o.id == child_id).expect("ребёнок");
        assert_eq!(child_back.parent, Some(777), "вложенность = иерархия");

        // Патч на пустышку.
        back.apply_patches(
            &[GesPatch::Set {
                node: 777,
                prop: "transform.rot_y".into(),
                value: serde_yaml_ng::from_str("0.5").unwrap(),
            }],
            &AssetRegistry::empty(),
        );
        assert!((back.groups[0].rot_y - 0.5).abs() < 1e-6);

        // Remove каскадом: пустышка и её ребёнок уходят вместе.
        back.apply_patches(&[GesPatch::Remove { node: 777 }], &AssetRegistry::empty());
        assert!(back.groups.is_empty());
        assert!(!back.objects.iter().any(|o| o.id == child_id), "ребёнок удалён каскадом");
    }
}
