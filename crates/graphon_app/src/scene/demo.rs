//! Демо-сцена «Демо-сцена фазы 1» — сборная фикстура: точный порт сцены,
//! жившей кодом в `World::new`. Канонический источник
//! `assets/scenes/demo.ges`: файл генерируется бином `scenedump` из этих
//! же значений, guard-тест сверяет байт-в-байт.
//!
//! Рантайм движка сцену не использует — это фикстура юнит-тестов и
//! смоук-бинов (готовая сцена с материалами, светом, прыгуном на
//! behaviors/hopper.geb). Фолбэк битой стартовой сцены — `SceneData::empty`.

use super::*;

/// Имя прыгающего куба: мир находит его анимацию по имени, а не по индексу
/// (индекс 8 стал хрупким ровно в тот момент, когда сцена стала данными).
pub const HOPPER_NAME: &str = "Прыгающий куб";

/// Визуальный скрипт прыгуна: полный ключ ассета, как у текстур/звука
/// («assets/…» — round-trip .ges нормализует путь под корень с префиксом;
/// в файле сцены пишется относительно assets/, см. asset_ref/asset_key).
/// Бывший хардкод `World::update` — та же синусоидная траектория.
pub const HOPPER_BEHAVIOR: &str = "assets/behaviors/hopper.geb";

impl SceneData {
    /// Собрать демо-сцену. id — стабильные малые числа (объекты 1..=9,
    /// свет 10..=19): байт-совпадение с demo.ges держит guard-тест
    /// `demo_ges_file_is_canonical_dump` (бин scenedump — писатель файла).
    pub fn demo() -> Self {
        let checker_gray = SceneMaterial {
            sg_params: BTreeMap::new(),
            params: BTreeMap::new(),
            material: None,
            alpha_cutoff: 0.0,
            forward: false,
            alpha_hashed: false,
            fade_distance: 0.0,
            albedo: [0.7, 0.7, 0.7],
            roughness: 0.9,
            metalness: 0.0,
            emissive: 0.0,
            checker: true,
            transmission: 0.0,
            sss_gain: 1.0,
            ior: 1.5,
            glass_depth: true,
            cull: Default::default(),
            texture: None,
            texture_normal: None,
            texture_mr: None,
            texture_emissive: None,
            texture_height: None,
            tess: None,
            shader: None,
        };
        let clay = SceneMaterial {
            sg_params: BTreeMap::new(),
            params: BTreeMap::new(),
            material: None,
            alpha_cutoff: 0.0,
            forward: false,
            alpha_hashed: false,
            fade_distance: 0.0,
            albedo: [0.78, 0.36, 0.20],
            roughness: 0.5,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            sss_gain: 1.0,
            ior: 1.5,
            glass_depth: true,
            cull: Default::default(),
            texture: None,
            texture_normal: None,
            texture_mr: None,
            texture_emissive: None,
            texture_height: None,
            tess: None,
            shader: None,
        };
        let rough_blue = SceneMaterial {
            sg_params: BTreeMap::new(),
            params: BTreeMap::new(),
            material: None,
            alpha_cutoff: 0.0,
            forward: false,
            alpha_hashed: false,
            fade_distance: 0.0,
            albedo: [0.18, 0.42, 0.85],
            roughness: 0.55,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            sss_gain: 1.0,
            ior: 1.5,
            glass_depth: true,
            cull: Default::default(),
            texture: None,
            texture_normal: None,
            texture_mr: None,
            texture_emissive: None,
            texture_height: None,
            tess: None,
            shader: None,
        };
        let metal = SceneMaterial {
            sg_params: BTreeMap::new(),
            params: BTreeMap::new(),
            material: None,
            alpha_cutoff: 0.0,
            forward: false,
            alpha_hashed: false,
            fade_distance: 0.0,
            albedo: [0.95, 0.93, 0.90],
            roughness: 0.22,
            metalness: 1.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            sss_gain: 1.0,
            ior: 1.5,
            glass_depth: true,
            cull: Default::default(),
            texture: None,
            texture_normal: None,
            texture_mr: None,
            texture_emissive: None,
            texture_height: None,
            tess: None,
            shader: None,
        };
        let glowing = SceneMaterial {
            sg_params: BTreeMap::new(),
            params: BTreeMap::new(),
            material: None,
            alpha_cutoff: 0.0,
            forward: false,
            alpha_hashed: false,
            fade_distance: 0.0,
            albedo: [1.0, 0.45, 0.10],
            roughness: 1.0,
            metalness: 0.0,
            emissive: 6.0,
            checker: false,
            transmission: 0.0,
            sss_gain: 1.0,
            ior: 1.5,
            glass_depth: true,
            cull: Default::default(),
            texture: None,
            texture_normal: None,
            texture_mr: None,
            texture_emissive: None,
            texture_height: None,
            tess: None,
            shader: None,
        };
        // webray KDielectricMat: прозрачность, ior 1.5 (стекло).
        let glass = SceneMaterial {
            sg_params: BTreeMap::new(),
            params: BTreeMap::new(),
            material: None,
            alpha_cutoff: 0.0,
            forward: false,
            alpha_hashed: false,
            fade_distance: 0.0,
            albedo: [1.0, 1.0, 1.0],
            roughness: 0.05,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 1.0,
            sss_gain: 1.0,
            ior: 1.5,
            glass_depth: true,
            cull: Default::default(),
            texture: None,
            texture_normal: None,
            texture_mr: None,
            texture_emissive: None,
            texture_height: None,
            tess: None,
            shader: None,
        };
        let obj = |name: &str,
                   mesh: &str,
                   pos: [f32; 3],
                   rot_y: f32,
                   scale: [f32; 3],
                   material: &SceneMaterial,
                   transparent: bool| {
            SceneObject {
                component_metadata: Default::default(),
                gameplay: Default::default(),
                nav_source: false,
                sound_surfaces: Default::default(),
                footsteps: None,
                interactable: None,
                refl_probes: String::new(),
                refl_probe_anchor: None,
                grass: None,
                scatter: None,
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
                cast_shadows: true,
                lod_override: None,
                physics: None,
                ragdoll: false,
                script_params: std::collections::BTreeMap::new(),
                behavior_graph: Vec::new(),
                enabled: true,
                animation: None,
                animation_nla: None,
                animation_machine: None,
                skeleton: None,
                parent: None,
                tags: Vec::new(),
                surfaces: Vec::new(),
                layer: 0,

                canvas: None,
            }
        };
        let light =
            |name: &str, pos: [f32; 3], color: [f32; 3], intensity: f32, radius: f32| SceneLight {
                id: 0,
                name: name.to_string(),
                parent: None,
                pos,
                color,
                intensity,
                radius,
                spot: None,
                cast_shadows: true,
                ..Default::default()
            };
        // Прыгун — девятый объект (id 9): эмиттер «радара» прицеплен к нему.
        let hopper_id = 9;

        let mut scene = Self {
            scatter_fields: Vec::new(),
            prefab_packed: false,
            alife_authoring: None,
            deformables: Default::default(),
            // ui_doc не задаём: ui/demo.gui удалён (4c5ede0), ссылка
            // WARN'ила при каждой загрузке демо/мир из неё.
            ui_doc: None,
            sequence: None,
            sequences: Vec::new(),
            active_sequence: 0,
            active_take: 0,
            sequence_takes: Vec::new(),
            ui_lang: crate::scene::default_ui_lang(),
            child_order: Default::default(),
            name: "Демо-сцена фазы 1".to_string(),
            custom_params: Default::default(),
            camera: SceneCamera {
                orbit_radius: 9.5,
                height: 4.4,
                target: [0.0, 0.9, 0.0],
            },
            objects: vec![
                // Земля-шахматка.
                obj(
                    "Пол",
                    "plane",
                    [0.0, 0.0, 0.0],
                    0.0,
                    [24.0, 1.0, 24.0],
                    &checker_gray,
                    false,
                ),
                // Глиняный куб.
                obj(
                    "Глиняный куб",
                    "cube",
                    [0.0, 0.8, 0.0],
                    0.6,
                    [1.6, 1.6, 1.6],
                    &clay,
                    false,
                ),
                // Грубая синяя сфера.
                obj(
                    "Синяя сфера",
                    "sphere",
                    [2.3, 1.0, 1.4],
                    0.0,
                    [1.0, 1.0, 1.0],
                    &rough_blue,
                    false,
                ),
                // Металлическая сфера.
                obj(
                    "Металлическая сфера",
                    "sphere",
                    [-2.4, 1.0, 0.9],
                    0.0,
                    [1.0, 1.0, 1.0],
                    &metal,
                    false,
                ),
                // Эмиттер (светится через MRT0 LightBuffer — приём Flax).
                obj(
                    "Эмиттер",
                    "sphere",
                    [0.4, 0.35, 2.7],
                    0.0,
                    [0.28, 0.28, 0.28],
                    &glowing,
                    false,
                ),
                // Стеклянная сфера (webray-диэлектрик): realtime — forward-пасс,
                // прокси/path tracer — transmission=1, ior 1.5.
                obj(
                    "Стеклянная сфера",
                    "sphere",
                    [-1.2, 0.85, 3.2],
                    0.0,
                    [0.85, 0.85, 0.85],
                    &glass,
                    true,
                ),
                // Дальняя стена из кубов — показывает каскады теней вдали.
                obj(
                    "Дальний куб (запад)",
                    "cube",
                    [-7.0, 1.25, -6.5],
                    0.25,
                    [2.5, 2.5, 2.5],
                    &clay,
                    false,
                ),
                obj(
                    "Дальний куб (восток)",
                    "cube",
                    [6.5, 1.0, -7.5],
                    -0.4,
                    [2.0, 2.0, 2.0],
                    &rough_blue,
                    false,
                ),
                // Прыгающий куб — движущийся объект для velocity/TAA. Стартовая
                // поза = эталон траектории прыгуна при t=0 (см. parity-тест
                // hopper_geb_matches_moving_cube_trajectory): (0, 0.85, 1.6), yaw 0.
                obj(
                    HOPPER_NAME,
                    "cube",
                    [0.0, 0.85, 1.6],
                    0.0,
                    [0.9, 0.9, 0.9],
                    &clay,
                    false,
                ),
            ],
            lights: vec![
                // Статичный холодный.
                light(
                    "Холодный статичный",
                    [3.5, 0.5, -2.6],
                    [0.10, 0.55, 0.85],
                    7.0,
                    7.0,
                ),
                // Тёплый, орбитальный (живое доказательство динамического света).
                light(
                    "Тёплый орбитальный",
                    [0.0, 0.0, 0.0],
                    [1.0, 0.55, 0.18],
                    8.0,
                    8.0,
                ),
                // Аномальные огни (кластеризация сняла кап в 8 — их 10).
                light(
                    "Аномальная бирюза",
                    [3.4, 0.4, 2.6],
                    [0.05, 0.75, 0.62],
                    6.0,
                    4.5,
                ),
                light(
                    "Аномальная ржавая",
                    [-3.8, 0.4, 3.1],
                    [0.75, 0.28, 0.06],
                    6.0,
                    4.5,
                ),
                light(
                    "Аномальная лиловая",
                    [0.2, 0.4, -4.4],
                    [0.45, 0.12, 0.65],
                    6.0,
                    4.5,
                ),
                light(
                    "Западная синяя",
                    [-6.0, 0.5, 5.5],
                    [0.10, 0.55, 0.85],
                    5.0,
                    5.0,
                ),
                light(
                    "Восточная красная",
                    [6.8, 0.5, 4.8],
                    [0.85, 0.12, 0.30],
                    5.0,
                    5.0,
                ),
                light(
                    "Западная лаймовая",
                    [-5.5, 0.6, -3.0],
                    [0.55, 0.75, 0.10],
                    5.0,
                    5.0,
                ),
                light(
                    "Восточная янтарная",
                    [7.5, 0.6, -3.5],
                    [0.80, 0.60, 0.10],
                    5.0,
                    5.0,
                ),
                light(
                    "Северная пурпурная",
                    [0.0, 0.5, -8.0],
                    [0.55, 0.10, 0.80],
                    5.0,
                    5.0,
                ),
            ],
            sun: SceneSun {
                // Солнце в 10:00: 55.75° с.ш., равноденствие (δ≈0), часовой
                // угол −30° → высота ≈29°, азимут ≈145° (юго-восток).
                // Оси сцены: +X — восток, +Z — юг. Ненормализован —
                // нормализуется при сборке мира.
                dir: [0.500, 0.487, 0.716],
                color: [1.0, 0.94, 0.86],
                size: DEFAULT_SUN_SIZE,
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
                // Аномальные пятна на земле: бирюзовая, ржавая, лиловая +
                // листва с материалом .gdm (50b: альфа-маска альбедо).
                SceneDecal {
                    tags: Vec::new(),
                    id: 20,
                    parent: None,
                    center: [3.4, 0.03, 2.6],
                    rot: [0.0; 3],
                    diameter: 3.2,
                    color: [0.05, 0.65, 0.55],
                    alpha: 0.85,
                    roughness: 0.15,
                    material: None,
                },
                SceneDecal {
                    tags: Vec::new(),
                    id: 21,
                    parent: None,
                    center: [-3.8, 0.03, 3.1],
                    rot: [0.0; 3],
                    diameter: 4.0,
                    color: [0.60, 0.22, 0.05],
                    alpha: 0.9,
                    roughness: 0.85,
                    material: None,
                },
                SceneDecal {
                    tags: Vec::new(),
                    id: 22,
                    parent: None,
                    center: [0.2, 0.03, -4.4],
                    rot: [0.0; 3],
                    diameter: 3.6,
                    color: [0.38, 0.10, 0.55],
                    alpha: 0.8,
                    roughness: 0.40,
                    material: None,
                },
                SceneDecal {
                    tags: Vec::new(),
                    id: 26,
                    parent: None,
                    center: [-2.6, 0.03, -2.4],
                    rot: [0.0; 3],
                    diameter: 3.0,
                    color: [1.0, 1.0, 1.0],
                    alpha: 1.0,
                    roughness: 0.5,
                    material: Some(GesRef {
                        uid: 0,
                        path: "decals/leaves_stain.gdm".into(),
                    }),
                },
            ],
            // Звук демо-сцены (этап 11b): «радар» прыгуна слышен как источник
            // 3D (бегает с кубом), гул — стационарный на западе. Оба буфера —
            // процедурные (бинарные ассеты в репо не возим).
            audio: vec![
                SceneAudioEmitter {
                    source: Default::default(),
                    tags: Vec::new(),
                    id: 23,
                    name: "Радар прыгуна".to_string(),
                    buffer: "procedural:ping".to_string(),
                    bus: String::new(),
                    parent: Some(hopper_id),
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
                    source: Default::default(),
                    tags: Vec::new(),
                    id: 24,
                    name: "Гул запада".to_string(),
                    buffer: "procedural:hum".to_string(),
                    bus: String::new(),
                    parent: None,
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
                echo: SceneEchoParams {
                    delay: 0.09,
                    feedback: 0.35,
                    damping: 0.3,
                },
            },
            // Частицы демо-сцены (этап 17): «Костёр» у светящегося эмиттера.
            // Без текстуры (белый слой) — демо не тащит бинарные ассеты,
            // как и звук (procedural). Цвета — HDR: огонь светится, а не
            // «красит» (аддитивный блендинг в HDR LightBuffer).
            particles: vec![SceneParticles {
                tags: Vec::new(),
                id: 25,
                name: "Костёр".to_string(),
                parent: None,
                pos: [1.3, 0.05, 2.9],
                params: ParticleParams {
                    capacity: 256,
                    spawn_rate: 60.0,
                    texture: Some("procedural:soft".to_string()),
                    shape: EmitterShape::Cone {
                        radius: 0.18,
                        angle: 14.0,
                    },
                    speed: crate::particles::ScalarParam::between(1.0, 1.8),
                    lifetime: crate::particles::ScalarParam::between(0.6, 1.1),
                    size: crate::particles::ScalarParam::between(0.18, 0.3),
                    // Inline-ключи в демо оцениваются как legacy (демо не
                    // мигрирует — миграция писала бы файлы на диск).
                    size_over_lifetime: crate::particles::ScalarParam::Curve {
                        keys: vec![CurveKey(0.0, 1.0), CurveKey(1.0, 0.2)],
                    },
                    start_color: MinMaxColor::Two([3.2, 1.8, 0.5, 1.0], [2.4, 0.9, 0.15, 1.0]),
                    color_over_lifetime: Some(crate::particles::GradientParam::Legacy {
                        keys: vec![
                            GradientKey {
                                t: 0.0,
                                color: [3.2, 2.6, 1.5, 0.9],
                            },
                            GradientKey {
                                t: 0.6,
                                color: [3.0, 1.2, 0.22, 0.55],
                            },
                            GradientKey {
                                t: 1.0,
                                color: [1.0, 0.2, 0.04, 0.0],
                            },
                        ],
                    }),
                    ..ParticleParams::default()
                },
            }],
            groups: Vec::new(),
            cameras: Vec::new(),
            post_volumes: Vec::new(),
            instances: Vec::new(),
            physics: ScenePhysicsSettings::default(),
            fog: SceneFogSettings::default(),
            ssao: SsaoSettings::default(),
            sao: SaoSettings::default(),
            occlusion: OcclusionSettings::default(),
            shadows: ShadowSettings::default(),
            sky_mode: crate::world::SkyMode::default(),
            atmosphere: Default::default(),
            weather: Default::default(),
            time_of_day: Default::default(),
            planar_material_bindings: Default::default(),
            probe_volumes: Vec::new(),
            reflection_probes: Vec::new(),
            cloud_thickness_map: None,
            sky_env_rel: None,
            navmesh_rel: None,
            sky_graph_rel: None,
            sky_env_intensity: 1.0,
            // Аномальные объёмы на координатах одноимённых огней демо-сцены:
            // цветное свечение в тумане + шахты огней внутри плотности.
            // id присваиваются ниже (30..=32 — 20..=26 заняты декалями,
            // эмиттерами и частицами).
            fog_volumes: vec![
                SceneFogVolume {
                    scale: [1.0; 3],
                    medium: Default::default(),
                    id: 0,
                    name: "Бирюзовая аномалия".to_string(),
                    tags: Vec::new(),
                    parent: None,
                    pos: [3.4, 0.6, 2.6],
                    rot_x: 0.0,
                    rot_y: 0.0,
                    rot_z: 0.0,
                    radius: 2.2,
                    shape: default_volume_shape(),
                    box_half_extents: default_volume_box_extents(),
                    tint: [0.05, 0.75, 0.62],
                    density: 0.10,
                    shader: None,
                    texture: None,
                    atlas: [8, 8],
                    steps: 48,
                    shadow_steps: 0,
                    shadow_distance: default_volume_shadow_distance(),
                },
                SceneFogVolume {
                    scale: [1.0; 3],
                    medium: Default::default(),
                    id: 0,
                    name: "Ржавая аномалия".to_string(),
                    tags: Vec::new(),
                    parent: None,
                    pos: [-3.8, 0.6, 3.1],
                    rot_x: 0.0,
                    rot_y: 0.0,
                    rot_z: 0.0,
                    radius: 2.4,
                    shape: default_volume_shape(),
                    box_half_extents: default_volume_box_extents(),
                    tint: [0.75, 0.28, 0.06],
                    density: 0.10,
                    shader: None,
                    texture: None,
                    atlas: [8, 8],
                    steps: 48,
                    shadow_steps: 0,
                    shadow_distance: default_volume_shadow_distance(),
                },
                SceneFogVolume {
                    scale: [1.0; 3],
                    medium: Default::default(),
                    id: 0,
                    name: "Лиловая аномалия".to_string(),
                    tags: Vec::new(),
                    parent: None,
                    pos: [0.2, 0.6, -4.4],
                    rot_x: 0.0,
                    rot_y: 0.0,
                    rot_z: 0.0,
                    radius: 2.2,
                    shape: default_volume_shape(),
                    box_half_extents: default_volume_box_extents(),
                    tint: [0.45, 0.12, 0.65],
                    density: 0.10,
                    shader: None,
                    texture: None,
                    atlas: [8, 8],
                    steps: 48,
                    shadow_steps: 0,
                    shadow_distance: default_volume_shadow_distance(),
                },
            ],
            exposure: 1.0,
            post_graphs: Vec::new(),
            advanced_post: Default::default(),
            post_effect_order: Default::default(),
            post_params: BTreeMap::new(),
            compute_graphs: Vec::new(),
            compute_params: BTreeMap::new(),
            warnings: Vec::new(),
        };
        // Сквозные стабильные id: объекты 1..=9, свет 10..=19,
        // туманные объёмы 30..=32.
        for (i, o) in scene.objects.iter_mut().enumerate() {
            o.id = i as u64 + 1;
        }
        for (i, l) in scene.lights.iter_mut().enumerate() {
            l.id = 10 + i as u64;
        }
        for (i, v) in scene.fog_volumes.iter_mut().enumerate() {
            v.id = 30 + i as u64;
        }
        // Прыгун анимируется визуальным скриптом (бывший хардкод update()):
        // behaviors/hopper.geb исполняет ту же синусоидную траекторию.
        scene
            .objects
            .iter_mut()
            .find(|o| o.name == HOPPER_NAME)
            .expect("прыгун в демо-сцене")
            .behavior_graph = vec![HOPPER_BEHAVIOR.into()];
        scene
    }
}
