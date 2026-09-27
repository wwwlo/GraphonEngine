//! Сцена как данные (этап редактора 1): RON-файл ↔ [`SceneData`].
//!
//! Файл описывает сцену в авторском TRS-виде — позиция + поворот вокруг Y +
//! масштаб, — а мир собирает из них матрицы тем же [`crate::world::trs`],
//! что и прежний захардкоженный код: значения совпадают бит-в-бит (тест
//! `demo_ron_matches_builtin_demo`). Сериализуемые типы — зеркала типов
//! приложения/рендера, а не они сами: graphon_render остаётся без
//! serde-зависимости, формат же остаётся авторским (цвет огня = RGB ×
//! intensity, направление солнца — не обязано быть нормализованным).
//!
//! Генерация эталонного файла — бином `scenedump` (из корня репозитория).

use std::fs;
use std::path::Path;

use glam::{Mat4, vec3};
use serde::{Deserialize, Serialize};

use graphon_render::mesh::{MeshId, MeshLibrary};
use graphon_render::textures::TextureLibrary;
use graphon_render::snapshot::{
    DecalSnapshot, DirectionalSnapshot, MaterialSnapshot, MAX_DECALS, MAX_INSTANCES,
    MAX_POINT_LIGHTS,
};

use crate::world::{AudioEmitter, MeshInstance, PointLight, World, stain, trs};

/// Сцена по умолчанию (путь относительно CWD; переопределяется
/// переменной `GRAPHON_SCENE`).
pub const DEFAULT_SCENE_PATH: &str = "assets/scenes/demo.ron";

/// Имя прыгающего куба: мир находит его анимацию по имени, а не по индексу
/// (индекс 8 стал хрупким ровно в тот момент, когда сцена стала данными).
pub const HOPPER_NAME: &str = "Прыгающий куб";

/// Сцена: объекты, свет, солнце, окружение и стартовая камера.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SceneData {
    pub name: String,
    /// Стартовая орбитальная камера демо-режима.
    pub camera: SceneCamera,
    #[serde(default)]
    pub objects: Vec<SceneObject>,
    #[serde(default)]
    pub lights: Vec<SceneLight>,
    pub sun: SceneSun,
    pub ambient: SceneAmbient,
    #[serde(default)]
    pub decals: Vec<SceneDecal>,
    /// Звук (этап 11b): эмиттеры и глобальные настройки.
    #[serde(default)]
    pub audio: Vec<SceneAudioEmitter>,
    #[serde(default)]
    pub audio_settings: SceneAudioSettings,
}

/// Ссылка на меш: "plane" | "cube" | "sphere" — процедурные, либо
/// "file:путь#имя" — glTF-меш из файла (этап 7; "#имя" опционально —
/// берётся первый меш файла). Полная строка служит ключом в библиотеке.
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

/// TRS-разбор матрицы мира: (позиция, yaw в радианах, масштаб).
///
/// Движок строит повороты только вокруг Y ([`trs`]), поэтому из полного
/// кватерниона достаётся только yaw (EulerRot::YXZ) — для всех сцен, собранных
/// из файла, это точное обратное преобразование.
pub fn decompose_trs(m: Mat4) -> (glam::Vec3, f32, glam::Vec3) {
    use glam::EulerRot;
    let (scale, rot, pos) = m.to_scale_rotation_translation();
    // glam возвращает углы В ПОРЯДКЕ ИМЕНИ варианта: YXZ → (y, x, z).
    let (yaw, _, _) = rot.to_euler(EulerRot::YXZ);
    (pos, yaw, scale)
}

/// Объект сцены: TRS-трансформация + материал.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SceneObject {
    pub name: String,
    /// Ссылка на меш: "plane" | "cube" | "sphere" — процедурные, либо
    /// "file:путь#имя" — glTF-меш из файла (этап 7). Полная строка — ключ
    /// в библиотеке мешей.
    pub mesh: String,
    pub pos: [f32; 3],
    /// Поворот вокруг Y в радианах (движок строит повороты только по Y;
    /// полный кватернион появится вместе с rotate-гизмо редактора).
    #[serde(default)]
    pub rot_y: f32,
    pub scale: [f32; 3],
    pub material: SceneMaterial,
    /// Прозрачный (стекло): рисуется в forward-пассе.
    #[serde(default)]
    pub transparent: bool,
    /// Родитель в иерархии (этап 10): имя объекта сцены; None — корень.
    /// По имени, а не индексу — имена стабильны при структурных правках.
    /// Неизвестное имя или цикл при загрузке — warn, объект ведёт себя
    /// как корень.
    #[serde(default)]
    pub parent: Option<String>,
}

/// Материал объекта (зеркало [`MaterialSnapshot`] в авторском виде).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SceneMaterial {
    pub albedo: [f32; 3],
    #[serde(default = "default_roughness")]
    pub roughness: f32,
    #[serde(default)]
    pub metalness: f32,
    /// Emissive = albedo × emissive.
    #[serde(default)]
    pub emissive: f32,
    /// Процедурная шахматка по world XZ.
    #[serde(default)]
    pub checker: bool,
    /// Доля пропуска (webray-диэлектрик): > 0.5 — стекло.
    #[serde(default)]
    pub transmission: f32,
    #[serde(default = "default_ior")]
    pub ior: f32,
    /// Путь к альбедо-текстуре (PNG RGBA8, этап 7b); None — без текстуры.
    #[serde(default)]
    pub texture: Option<String>,
}

fn default_roughness() -> f32 {
    1.0
}

fn default_ior() -> f32 {
    1.5
}

/// Точечный свет: цвет хранится до умножения на intensity — слайдеры
/// редактора двигают их независимо.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SceneLight {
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
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct SceneDecal {
    pub center: [f32; 3],
    pub diameter: f32,
    pub color: [f32; 3],
    pub alpha: f32,
    pub roughness: f32,
}

/// Эмиттер звука (зеркало [`AudioEmitter`]): буфер — ключ библиотеки звука
/// («procedural:имя» или путь WAV); attach — объект-хозяин по имени.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SceneAudioEmitter {
    pub name: String,
    pub buffer: String,
    #[serde(default)]
    pub attach: Option<String>,
    /// Позиция без хозяина (мир).
    #[serde(default)]
    pub pos: [f32; 3],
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
    /// Громкость сенда в реверб-слот (0..1).
    #[serde(default = "default_send_reverb")]
    pub send_reverb: f32,
    /// Громкость сенда в эхо-слот (0..1).
    #[serde(default = "default_send_echo")]
    pub send_echo: f32,
    /// Окклюзия прямого канала (0..1).
    #[serde(default)]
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

/// Стартовая орбитальная камера.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct SceneCamera {
    pub orbit_radius: f32,
    pub height: f32,
    pub target: [f32; 3],
}

impl SceneData {
    /// Демо-сцена фазы 1 — точный порт сцены, жившей кодом в `World::new`.
    /// Значения бит-в-бит совпадают с прежними (см. тесты ниже), поэтому
    /// откат на встроенную сцену при недоступности файла не меняет картинку.
    pub fn demo() -> Self {
        let checker_gray = SceneMaterial {
            albedo: [0.7, 0.7, 0.7],
            roughness: 0.9,
            metalness: 0.0,
            emissive: 0.0,
            checker: true,
            transmission: 0.0,
            ior: 1.5,
        texture: None,
        };
        let clay = SceneMaterial {
            albedo: [0.78, 0.36, 0.20],
            roughness: 0.5,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            ior: 1.5,
        texture: None,
        };
        let rough_blue = SceneMaterial {
            albedo: [0.18, 0.42, 0.85],
            roughness: 0.55,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            ior: 1.5,
        texture: None,
        };
        let metal = SceneMaterial {
            albedo: [0.95, 0.93, 0.90],
            roughness: 0.22,
            metalness: 1.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            ior: 1.5,
        texture: None,
        };
        let glowing = SceneMaterial {
            albedo: [1.0, 0.45, 0.10],
            roughness: 1.0,
            metalness: 0.0,
            emissive: 6.0,
            checker: false,
            transmission: 0.0,
            ior: 1.5,
        texture: None,
        };
        // webray KDielectricMat: прозрачность, ior 1.5 (стекло).
        let glass = SceneMaterial {
            albedo: [1.0, 1.0, 1.0],
            roughness: 0.05,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 1.0,
            ior: 1.5,
        texture: None,
        };
        let obj = |name: &str, mesh: &str, pos: [f32; 3], rot_y: f32, scale: [f32; 3], material: &SceneMaterial, transparent: bool| {
            SceneObject {
                name: name.to_string(),
                mesh: mesh.to_string(),
                pos,
                rot_y,
                scale,
                material: material.clone(),
                transparent,
                parent: None,
            }
        };
        let light = |name: &str, pos: [f32; 3], color: [f32; 3], intensity: f32, radius: f32| {
            SceneLight {
                name: name.to_string(),
                pos,
                color,
                intensity,
                radius,
            }
        };

        Self {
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
                SceneDecal { center: [3.4, 0.03, 2.6], diameter: 3.2, color: [0.05, 0.65, 0.55], alpha: 0.85, roughness: 0.15 },
                SceneDecal { center: [-3.8, 0.03, 3.1], diameter: 4.0, color: [0.60, 0.22, 0.05], alpha: 0.9, roughness: 0.85 },
                SceneDecal { center: [0.2, 0.03, -4.4], diameter: 3.6, color: [0.38, 0.10, 0.55], alpha: 0.8, roughness: 0.40 },
            ],
            // Звук демо-сцены (этап 11b): «радар» прыгуна слышен как источник
            // 3D (бегает с кубом), гул — стационарный на западе. Оба буфера —
            // процедурные (бинарные ассеты в репо не возим).
            audio: vec![
                SceneAudioEmitter {
                    name: "Радар прыгуна".to_string(),
                    buffer: "procedural:ping".to_string(),
                    attach: Some(HOPPER_NAME.to_string()),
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
        }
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
        self.warn_hierarchy();
        Ok(())
    }

    /// Предупреждения иерархии (этап 10) — НЕ ошибки: движок деградирует
    /// мягко, неизвестный родитель/цикл трактуются как корень при сборке
    /// мира (recompute_hierarchy). Здесь — ранний сигнал автору сцены.
    fn warn_hierarchy(&self) {
        for o in &self.objects {
            let Some(p) = &o.parent else { continue };
            if p == &o.name {
                log::warn!("сцена: «{}» — родитель сам на себе, объект станет корнем", o.name);
            } else if !self.objects.iter().any(|c| &c.name == p) {
                log::warn!("сцена: «{}» — родитель «{p}» не найден, объект станет корнем", o.name);
            }
        }
        // Циклы: подъём по родительской цепочке; длиннее числа объектов — цикл.
        for o in &self.objects {
            let mut cur = o.parent.as_deref();
            let mut steps = 0;
            while let Some(p) = cur {
                steps += 1;
                if steps > self.objects.len() {
                    log::warn!("сцена: «{}» — цикл в цепочке родителей, будет обрезан", o.name);
                    break;
                }
                cur = self
                    .objects
                    .iter()
                    .find(|c| c.name == p)
                    .and_then(|c| c.parent.as_deref());
            }
        }
    }

    /// Красивый RON (авторский формат, diff-friendly).
    pub fn to_ron_pretty(&self) -> Result<String, String> {
        ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default())
            .map_err(|e| format!("сериализация RON: {e}"))
    }

    /// Разбор RON + валидация капов.
    pub fn from_ron(src: &str) -> Result<Self, String> {
        let scene: Self = ron::from_str(src).map_err(|e| format!("разбор RON: {e}"))?;
        scene.validate()?;
        Ok(scene)
    }

    /// Загрузка из файла (ошибка уже содержит путь).
    pub fn load(path: &str) -> Result<Self, String> {
        let src = fs::read_to_string(path).map_err(|e| format!("чтение {path}: {e}"))?;
        Self::from_ron(&src).map_err(|e| format!("{path}: {e}"))
    }

    /// Запись в файл (родительский каталог создаётся).
    pub fn save(&self, path: &str) -> Result<(), String> {
        let body = self.to_ron_pretty()?;
        if let Some(parent) = Path::new(path).parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| format!("создание {parent:?}: {e}"))?;
            }
        }
        fs::write(path, body).map_err(|e| format!("запись {path}: {e}"))
    }

    /// Именованные инстансы мира: TRS-сборка тем же `trs()`, что и раньше,
    /// поэтому матрицы совпадают с прежним захардкоженным кодом бит-в-бит.
    /// Ссылки на меш резолвятся в библиотеке (файловые уже зарегистрированы
    /// сборщиком мира). Трансформ — ЛОКАЛЬНЫЙ (у корней = мировой);
    /// композицию иерархии делает `World::recompute_hierarchy`.
    pub fn to_instances(
        &self,
        library: &MeshLibrary,
        textures: &TextureLibrary,
    ) -> Vec<(String, Option<String>, MeshInstance)> {
        self.objects
            .iter()
            .map(|o| {
                let transform =
                    trs(vec3(o.pos[0], o.pos[1], o.pos[2]), o.rot_y, vec3(o.scale[0], o.scale[1], o.scale[2]));
                (
                    o.name.clone(),
                    o.parent.clone(),
                    MeshInstance {
                        mesh: resolve_mesh(library, &o.mesh),
                        transform,
                        prev_transform: transform,
                        material: o.material.to_material(textures),
                        transparent: o.transparent,
                    },
                )
            })
            .collect()
    }

    /// Уникальные ссылки на текстуры материалов (None не считается) —
    /// по ним сборщик мира грузит PNG в библиотеку.
    pub fn texture_refs(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for o in &self.objects {
            if let Some(t) = &o.material.texture {
                if !out.contains(&t.as_str()) {
                    out.push(t);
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
                name: e.name.clone(),
                buffer: e.buffer.clone(),
                attach: e.attach.clone(),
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

    /// Огни мира: цвет × intensity (как в прежнем коде, бит-в-бит).
    pub fn to_point_lights(&self) -> Vec<PointLight> {
        self.lights
            .iter()
            .map(|l| PointLight {
                position: vec3(l.pos[0], l.pos[1], l.pos[2]),
                color: vec3(l.color[0], l.color[1], l.color[2]),
                intensity: l.intensity,
                radius: l.radius,
                pulse: 1.0,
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

    /// Декали мира (модель + inverse собирает `stain()`, как и раньше).
    pub fn to_decals(&self) -> Vec<DecalSnapshot> {
        self.decals
            .iter()
            .map(|d| {
                stain(
                    vec3(d.center[0], d.center[1], d.center[2]),
                    d.diameter,
                    vec3(d.color[0], d.color[1], d.color[2]),
                    d.alpha,
                    d.roughness,
                )
            })
            .collect()
    }

    /// Сборка сцены из живого мира (Ctrl+S редактора, этап 5).
    ///
    /// Контент снимается как есть: трансформы разбираются в TRS (объекты
    /// собраны `trs()` — разбор точен), огни — в авторском виде (цвет без
    /// интенсивности, пульс не захватывается: он в отдельном множителе).
    /// Нюансы: имена огней не хранятся в мире — генерируются «Огонь N»;
    /// ambient сохраняется с gain 1.0 (мир держит уже умноженный заполняющий
    /// свет); направление солнца — уже нормализованное (допустимо: загрузка
    /// нормализует повторно).
    pub fn from_world(world: &World) -> Self {
        let (orbit_radius, height, target) = world.orbit_camera();
        Self {
            name: world.scene_name.clone(),
            camera: SceneCamera {
                orbit_radius,
                height,
                target: [target.x, target.y, target.z],
            },
            objects: world
                .instances
                .iter()
                .map(|o| {
                    // Локальный трансформ: у детей мир родителя⁻¹ × мир —
                    // round-trip сохраняет иерархию, а не запекает её в
                    // координаты. У корней локальный = мировой.
                    let parent_world = o.parent.as_deref().and_then(|p| {
                        world.instances.iter().find(|c| &c.name == p).map(|p| p.instance.transform)
                    });
                    let local = match parent_world {
                        Some(pw) => pw.inverse() * o.instance.transform,
                        None => o.instance.transform,
                    };
                    let (pos, yaw, scale) = decompose_trs(local);
                    let m = o.instance.material;
                    SceneObject {
                        name: o.name.clone(),
                        mesh: world.meshes.name_of(o.instance.mesh).to_string(),
                        pos: [pos.x, pos.y, pos.z],
                        rot_y: yaw,
                        scale: [scale.x, scale.y, scale.z],
                        material: SceneMaterial {
                            albedo: [m.albedo.x, m.albedo.y, m.albedo.z],
                            roughness: m.roughness,
                            metalness: m.metalness,
                            emissive: m.emissive_intensity,
                            checker: m.checker,
                            transmission: m.transmission,
                            ior: m.ior,
                            texture: if m.texture == 0 {
                                None
                            } else {
                                Some(world.textures.name_of(m.texture).to_string())
                            },
                        },
                        transparent: o.instance.transparent,
                        parent: o.parent.clone(),
                    }
                })
                .collect(),
            lights: world
                .lights
                .iter()
                .enumerate()
                .map(|(i, l)| SceneLight {
                    name: format!("Огонь {i}"),
                    pos: [l.position.x, l.position.y, l.position.z],
                    color: [l.color.x, l.color.y, l.color.z],
                    intensity: l.intensity,
                    radius: l.radius,
                })
                .collect(),
            sun: SceneSun {
                dir: [world.sun.dir_to_light.x, world.sun.dir_to_light.y, world.sun.dir_to_light.z],
                color: [world.sun.color.x, world.sun.color.y, world.sun.color.z],
                intensity: world.sun.intensity,
            },
            ambient: SceneAmbient {
                sky: [world.ambient_sky.x, world.ambient_sky.y, world.ambient_sky.z],
                sky_gain: 1.0,
                ground: [world.ambient_ground.x, world.ambient_ground.y, world.ambient_ground.z],
                ground_gain: 1.0,
            },
            decals: world
                .decals
                .iter()
                .map(|d| {
                    // stain(): model = T(center)·S(d, 0.08, d) — центр из
                    // колонки переноса, диаметр из длины X-колонны масштаба.
                    let c = d.model.w_axis.truncate();
                    SceneDecal {
                        center: [c.x, c.y, c.z],
                        diameter: d.model.x_axis.truncate().length(),
                        color: [d.color.x, d.color.y, d.color.z],
                        alpha: d.alpha,
                        roughness: d.roughness,
                    }
                })
                .collect(),
            // Звук (этап 11b): авторские данные эмиттеров (позиция хозяина
            // не запекается) и глобальные настройки.
            audio: world
                .emitters
                .iter()
                .map(|e| SceneAudioEmitter {
                    name: e.name.clone(),
                    buffer: e.buffer.clone(),
                    attach: e.attach.clone(),
                    pos: [e.pos.x, e.pos.y, e.pos.z],
                    gain: e.gain,
                    pitch: e.pitch,
                    looping: e.looping,
                    reference_distance: e.reference_distance,
                    max_distance: e.max_distance,
                    send_reverb: e.send_reverb,
                    send_echo: e.send_echo,
                    occlusion: e.occlusion,
                })
                .collect(),
            audio_settings: SceneAudioSettings {
                master_gain: world.audio.master_gain,
                doppler_factor: world.audio.doppler_factor,
                reverb_preset: world.audio.reverb_preset.as_key().to_string(),
                reverb_wet: world.audio.reverb_wet,
                echo_wet: world.audio.echo_wet,
                echo: SceneEchoParams {
                    delay: world.audio.echo.delay,
                    feedback: world.audio.echo.feedback,
                    damping: world.audio.echo.damping,
                },
            },
        }
    }
}

impl SceneMaterial {
    /// Материал рендера из авторской записи.
    fn to_material(&self, textures: &TextureLibrary) -> MaterialSnapshot {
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Демо-сцена переживает round-trip RON → строка → RON без изменений.
    #[test]
    fn demo_round_trips_through_ron() {
        let demo = SceneData::demo();
        let text = demo.to_ron_pretty().unwrap();
        assert_eq!(SceneData::from_ron(&text).unwrap(), demo);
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

    /// Файл assets/scenes/demo.ron — тот же порт, что встроенный demo().
    /// Файл генерируется бином scenedump; расхождение = кто-то поправил
    /// одну из сторон и забыл про вторую.
    #[test]
    fn demo_ron_matches_builtin_demo() {
        let path = repo_scene_path();
        let text = fs::read_to_string(&path).unwrap_or_else(|e| {
            panic!(
                "{}: {e} — сгенерируй: cargo run --bin scenedump",
                path.display()
            )
        });
        assert_eq!(SceneData::from_ron(&text).unwrap(), SceneData::demo());
    }

    /// Капы рендера валидируются при загрузке.
    #[test]
    fn validate_enforces_render_caps() {
        let mut scene = SceneData::demo();
        scene.objects = (0..=MAX_INSTANCES)
            .map(|i| SceneObject {
                name: format!("Камень {i}"),
                mesh: "cube".to_string(),
                pos: [0.0; 3],
                rot_y: 0.0,
                scale: [1.0; 3],
                material: SceneMaterial {
                    albedo: [0.5; 3],
                    roughness: 1.0,
                    metalness: 0.0,
                    emissive: 0.0,
                    checker: false,
                    transmission: 0.0,
                    ior: 1.5,
                    texture: None,
                },
                transparent: false,
                parent: None,
            })
            .collect();
        assert!(scene.validate().is_err(), "перебор объектов ловится");

        scene.objects.clear();
        scene.lights = (0..=MAX_POINT_LIGHTS)
            .map(|i| SceneLight {
                name: format!("Огонь {i}"),
                pos: [0.0; 3],
                color: [1.0; 3],
                intensity: 1.0,
                radius: 1.0,
            })
            .collect();
        assert!(scene.validate().is_err(), "перебор огней ловится");

        scene.lights.clear();
        scene.decals = vec![
            SceneDecal {
                center: [0.0; 3],
                diameter: 1.0,
                color: [1.0; 3],
                alpha: 1.0,
                roughness: 0.5,
            };
            MAX_DECALS + 1
        ];
        assert!(scene.validate().is_err(), "перебор декалей ловится");
    }

    /// Битый RON даёт внятную ошибку, а не панику.
    #[test]
    fn broken_ron_reports_error() {
        let err = SceneData::from_ron("( objects: [ обрыв").unwrap_err();
        assert!(!err.is_empty(), "ошибка не пустая");
    }

    /// Текстурная ссылка материала резолвится в слой библиотеки (этап 7b):
    /// известное имя — слой, неизвестное — 0 (белый), рендер не падает.
    #[test]
    fn material_texture_resolves_to_layer() {
        let scene_for = |tex: &str| {
            SceneData::from_ron(&format!(
                r#"(
                    name: "т",
                    camera: (orbit_radius: 9.5, height: 4.4, target: (0.0, 0.9, 0.0)),
                    objects: [(
                        name: "Куб",
                        mesh: "cube",
                        pos: (0.0, 0.0, 0.0),
                        rot_y: 0.0,
                        scale: (1.0, 1.0, 1.0),
                        material: (
                            albedo: (1.0, 1.0, 1.0),
                            roughness: 0.5,
                            metalness: 0.0,
                            emissive: 0.0,
                            checker: false,
                            transmission: 0.0,
                            ior: 1.5,
                            texture: Some("{tex}"),
                        ),
                    )],
                    sun: (dir: (0.5, 0.5, 0.7), color: (1.0, 0.94, 0.86), intensity: 8.0),
                    ambient: (
                        sky: (0.34, 0.46, 0.66),
                        sky_gain: 0.12,
                        ground: (0.32, 0.26, 0.2),
                        ground_gain: 0.08,
                    ),
                )"#
            ))
            .expect("сцена с текстурой")
        };

        let scene = scene_for("assets/textures/grid.png");
        assert_eq!(scene.texture_refs(), vec!["assets/textures/grid.png"]);

        let mut textures = TextureLibrary::with_white_layer();
        textures.push("assets/textures/grid.png".into(), &[1, 2, 3, 255], 1, 1);
        let library = MeshLibrary::procedural();
        let instances = scene.to_instances(&library, &textures);
        assert_eq!(instances[0].2.material.texture, 1, "слой сетки");

        // Неизвестное имя материала — белый слой (0).
        let unknown = scene_for("нет такой текстуры");
        let instances = unknown.to_instances(&library, &textures);
        assert_eq!(instances[0].2.material.texture, 0, "фолбэк на белый");
    }

    /// Мир → сцена → мир: контент бит-в-бит (этап 5, Ctrl+S/Ctrl+O).
    /// Трансформы собраны trs() — декомпозиция в TRS точна; огни хранят
    /// авторские цвет/интенсивность (пульс — отдельный множитель); декали
    /// восстанавливаются из матриц; ambient — с gain 1.0 (см. from_world).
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

    /// Сохранение живого мира в RON и загрузка обратно — файл читается и
    /// совпадает со сборкой (инвариант Ctrl+S → перезапуск → Ctrl+O).
    #[test]
    fn saved_world_file_reload_identical() {
        let world = World::from_scene(&SceneData::demo());
        // Имитируем правку редактора: сдвиг объекта и новый цвет.
        let mut world = world;
        world.instances[2].instance.transform =
            trs(glam::vec3(5.0, 2.0, -1.0), 0.7, glam::Vec3::ONE);
        world.instances[2].instance.material.albedo = glam::vec3(0.9, 0.1, 0.2);

        let scene = SceneData::from_world(&world);
        let text = scene.to_ron_pretty().unwrap();
        let reloaded = SceneData::from_ron(&text).unwrap();
        let back = World::from_scene(&reloaded);

        assert!(
            back.instances[2].instance.transform.abs_diff_eq(world.instances[2].instance.transform, 1e-4),
            "трансформ восстановлен (допуск 1 ulp кватерниона)"
        );
        assert_eq!(back.instances[2].instance.material.albedo, world.instances[2].instance.material.albedo);
    }
}
