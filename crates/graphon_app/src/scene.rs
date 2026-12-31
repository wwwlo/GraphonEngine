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

use glam::{vec3, Mat4, Vec3};
use serde::{Deserialize, Serialize};

use graphon_render::mesh::{MeshId, MeshLibrary};
use graphon_render::shader_graph::SgParamValue;
use graphon_render::snapshot::{
    DirectionalSnapshot, MaterialSnapshot, OcclusionSettings, PostEffectOrder, SaoSettings,
    ShadowSettings, SsaoSettings, MAX_DECALS, MAX_PARTICLE_SYSTEMS, MAX_POINT_LIGHTS,
};
use graphon_render::textures::TextureLibrary;

use crate::asset_ids::AssetRegistry;
use crate::particles::{CurveKey, EmitterShape, GradientKey, MinMaxColor, ParticleParams};
use crate::world::{
    trs, AudioEmitter, DecalNode, EntityId, MeshInstance, ParticlesNode, PointLight, World,
};

mod author;
mod convert;
mod defs;
mod fog_medium;
pub use fog_medium::{
    FogBakeFormat, FogBakeRule, FogBakeSettings, FogMediumMode, FogMediumSettings, FogRuleMode,
    FogRuleOp,
};
mod demo;
mod gameplay_components;
mod gameplay_profiles;
pub use gameplay_profiles::*;
pub mod gei;
mod inventory;
mod local_post_profile;
mod patch;
mod component_patches;
pub(crate) use component_patches::{ComponentProperties, restore_prefab_graph_order};
mod post_effect_order;
pub use local_post_profile::{LocalEffect, LocalPostProfile, PostVolumeShape};
mod local_post_resources;
pub use local_post_resources::{LocalDefault, LocalPostInput, LocalPostResources};
mod advanced_post;
pub use advanced_post::AdvancedPost;
pub(crate) use advanced_post::{cube_dependency, cube_rel, dirt_dependency, dirt_rel};
#[cfg(test)]
mod advanced_post_tests;

// Публичные типы (SceneData, Ges*) — прежние пути crate::scene::*;
// pub(crate)-глобы дают соседям внутренние хелперы (author_*, trim_zero…).
pub(crate) use author::*;
pub(crate) use convert::*;
pub use defs::*;
pub use demo::{HOPPER_BEHAVIOR, HOPPER_NAME};
pub use gameplay_components::*;
pub mod object_components;
pub use object_components::*;
pub use inventory::*;
pub(crate) use patch::*;

impl SceneData {
    /// Пустая сцена (этап 24d, «Новая сцена» редактора): ни объектов, ни
    /// пола — сетка редактора и небо. Настройки — дефолты.
    pub fn empty() -> Self {
        Self {
            prefab_packed: false,
            alife_authoring: None,
            child_order: Default::default(),
            name: "Новая сцена".into(),
            ui_lang: default_ui_lang(),
            camera: SceneCamera {
                orbit_radius: 0.0,
                height: 0.0,
                target: [0.0; 3],
            },
            custom_params: Default::default(),
            objects: Vec::new(),
            scatter_fields: Vec::new(),
            deformables: BTreeMap::new(),
            lights: Vec::new(),
            sun: SceneSun {
                dir: [0.0; 3],
                color: [0.0; 3],
                intensity: 0.0,
                size: 0.0,
            },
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
            cloud_thickness_map: None,
            sky_env_rel: None,
            navmesh_rel: None,
            ui_doc: None,
            sequence: None,
            sequences: Vec::new(),
            active_sequence: 0,
            active_take: 0,
            sequence_takes: Vec::new(),
            planar_material_bindings: Default::default(),
            probe_volumes: Vec::new(),
            reflection_probes: Vec::new(),
            sky_graph_rel: None,
            sky_env_intensity: 1.0,
            fog_volumes: Vec::new(),
            exposure: 1.0,
            post_graphs: Vec::new(),
            advanced_post: Default::default(),
            post_effect_order: Default::default(),
            post_params: BTreeMap::new(),
            compute_graphs: Vec::new(),
            compute_params: BTreeMap::new(),
            warnings: Vec::new(),
        }
    }
}
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_yaml_ng::Value;

    /// Кастомные параметры (42a): layout пишется в settings.custom_params
    /// только непустым, round-trip бит-в-бит.
    #[test]
    fn custom_params_round_trip_and_skip() {
        let mut scene = scene_with_camera();
        scene.custom_params = GesCustomParams {
            surface: vec![
                GesCustomParam {
                    name: "class_id".into(),
                    kind: "u32".into(),
                    default: 0.0,
                },
                GesCustomParam {
                    name: "heat".into(),
                    kind: "f32".into(),
                    default: 20.0,
                },
            ],
            material: vec![GesCustomParam {
                name: "radar_gamma_db".into(),
                kind: "f32".into(),
                default: -20.0,
            }],
            global: Vec::new(),
        };
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("custom_params:"), "ключ записан: {text}");
        assert!(text.contains("class_id") && text.contains("radar_gamma_db"));
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.custom_params, scene.custom_params, "бит-в-бит");
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель детерминирован"
        );

        // Пустой layout — ключа нет (обратная совместимость).
        let plain = scene_with_camera().to_ges_string(None).unwrap();
        assert!(
            !plain.contains("custom_params:"),
            "пустой layout не пишется"
        );
        let plain_back = SceneData::from_ges_str(&plain, &AssetRegistry::empty()).unwrap();
        assert!(plain_back.custom_params.surface.is_empty());
    }

    /// Reflection-пробы — ноды иерархии (план «отражения объектами
    /// сцены»): kind: reflection_probe, round-trip бит-в-бит; дефолтные
    /// поля (radius/blend/intensity) ключей не создают; пустой список
    /// нод не пишется — сцены без проб остаются без новых ключей.
    #[test]
    fn reflection_probes_round_trip_and_skip() {
        let mut scene = scene_with_camera();
        scene.reflection_probes = vec![
            crate::scene::SceneReflectionProbeNode {
                id: 910,
                name: "Проба большая".into(),
                tags: Vec::new(),
                parent: None,
                pos: [1.0, 2.0, 3.0],
                rot_x: 0.0,
                rot_y: 0.0,
                rot_z: 0.0,
                radius: 25.0,
                blend_distance: 4.0,
                intensity: 1.5,
                shape: "sphere".into(),
                box_half_extents: crate::scene::default_probe_box_extents(),
                box_offset: [0.0; 3],
                box_projection: false,
                importance: 0,
                mode: "realtime".into(),
                baked_rel: None,
            },
            // Бокс с не-дефолтными полями (этап Б): shape/projection/
            // importance/extents/offset пишутся.
            crate::scene::SceneReflectionProbeNode {
                id: 912,
                name: "Проба-бокс".into(),
                tags: Vec::new(),
                parent: None,
                pos: [0.0, 1.0, 0.0],
                rot_x: 0.0,
                rot_y: 0.5,
                rot_z: 0.0,
                radius: crate::scene::default_reflection_probe_radius(),
                blend_distance: 2.0,
                intensity: 1.0,
                shape: "box".into(),
                box_half_extents: [4.0, 1.5, 3.0],
                box_offset: [0.0, 0.5, 0.0],
                box_projection: true,
                importance: 3,
                mode: "realtime".into(),
                baked_rel: None,
            },
            // Полностью дефолтная кроме позиции — компактная запись.
            crate::scene::SceneReflectionProbeNode {
                id: 911,
                name: "Проба".into(),
                tags: Vec::new(),
                parent: None,
                pos: [-2.0, 1.0, 0.0],
                rot_x: 0.0,
                rot_y: 0.0,
                rot_z: 0.0,
                radius: crate::scene::default_reflection_probe_radius(),
                blend_distance: crate::scene::default_reflection_probe_blend(),
                intensity: 1.0,
                shape: "sphere".into(),
                box_half_extents: crate::scene::default_probe_box_extents(),
                box_offset: [0.0; 3],
                box_projection: false,
                importance: 0,
                mode: "realtime".into(),
                baked_rel: None,
            },
        ];
        let text = scene.to_ges_string(None).unwrap();
        assert!(
            text.contains("kind: reflection_probe"),
            "нода записана: {text}"
        );
        assert!(text.contains("radius: 25"), "не-дефолт записан: {text}");
        assert!(text.contains("shape: box"), "форма записана: {text}");
        assert!(text.contains("box_projection: true"), "{text}");
        assert!(text.contains("importance: 3"), "{text}");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.reflection_probes, scene.reflection_probes, "бит-в-бит");
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель детерминирован"
        );

        // Пустой список — ключей нет; старый файл читается пустым.
        let plain = scene_with_camera().to_ges_string(None).unwrap();
        assert!(
            !plain.contains("reflection_probe"),
            "пустой список не пишется"
        );
        let plain_back = SceneData::from_ges_str(&plain, &AssetRegistry::empty()).unwrap();
        assert!(plain_back.reflection_probes.is_empty());
    }

    /// Легаси-миграция (план «отражения объектами сцены»): список
    /// settings.reflection_probes старого .ges становится корневыми
    /// нодами kind: reflection_probe; при записи ключ settings не
    /// возвращается.
    #[test]
    fn reflection_probes_legacy_list_migrates_to_nodes() {
        let plain = scene_with_camera().to_ges_string(None).unwrap();
        let legacy = plain.replace(
            "settings:",
            "settings:\n  reflection_probes:\n    - pos: [5.0, 1.0, -2.0]\n      radius: 12.0",
        );
        assert_ne!(plain, legacy, "инъекция легаси-ключа сработала");
        let back = SceneData::from_ges_str(&legacy, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.reflection_probes.len(), 1, "запись стала нодой");
        let probe = &back.reflection_probes[0];
        assert_eq!(probe.pos, [5.0, 1.0, -2.0]);
        assert_eq!(probe.radius, 12.0);
        assert_eq!(probe.blend_distance, 1.0, "дефолт кромки");
        assert_eq!(probe.intensity, 1.0, "дефолт интенсивности");
        let rewritten = back.to_ges_string(None).unwrap();
        assert!(
            rewritten.contains("kind: reflection_probe"),
            "нода записана: {rewritten}"
        );
        assert!(
            !rewritten.contains("reflection_probes:"),
            "легаси-ключ settings не возвращается: {rewritten}"
        );
    }

    /// Аудио-микшер: шина эмиттера пишется в .GES полем `bus`, round-trip
    /// бит-в-бит; пустая шина (мастер) ключ не создаёт — старые .ges без
    /// поля грузятся с дефолтом «мастер».
    #[test]
    fn audio_bus_round_trip_and_skip() {
        let mut scene = scene_with_camera();
        scene.audio[0].bus = "музыка".into();
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("bus: музыка"), "ключ записан: {text}");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.audio[0].bus, "музыка", "бит-в-бит");
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель детерминирован"
        );

        // Без шины — ключа нет, старые файлы читаются дефолтом.
        let plain = scene_with_camera().to_ges_string(None).unwrap();
        assert!(!plain.contains("bus:"), "мастер не пишется: {plain}");
        let plain_back = SceneData::from_ges_str(&plain, &AssetRegistry::empty()).unwrap();
        assert!(plain_back.audio[0].bus.is_empty(), "дефолт — мастер");
    }

    /// NLA-композиция меш-ноды (.genla): round-trip бит-в-бит, без поля —
    /// ключ не пишется (старые .ges совместимы).
    #[test]
    fn animation_nla_round_trip_and_skip() {
        let mut scene = scene_with_camera();
        scene.objects[0].animation_nla = Some(crate::scene::GesRef {
            uid: 42,
            path: "anims/монтаж.genla".into(),
        });
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("animation_nla:"), "ссылка записана: {text}");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(
            back.objects[0].animation_nla, scene.objects[0].animation_nla,
            "ссылка бит-в-бит"
        );
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель детерминирован"
        );
        // Без назначения — ключа нет.
        let plain = scene_with_camera().to_ges_string(None).unwrap();
        assert!(
            !plain.contains("animation_nla"),
            "дефолт не пишется: {plain}"
        );
    }

    /// Rig-only animation data round-trips through .ges without requiring
    /// active playback layers, and old scenes still omit the optional fields.
    #[test]
    fn skeleton_rig_limits_and_ik_scene_round_trip() {
        let mut scene = scene_with_camera();
        scene.objects[0].animation = Some(crate::scene::GesAnim {
            skeleton_lod: [
                ("finger".into(), graphon_render::anim::BranchLod::Lod1),
                ("wrist".into(), graphon_render::anim::BranchLod::Lod2),
            ]
            .into(),
            layers: Vec::new(),
            limits: vec![crate::scene::GesBoneLimit {
                bone: "left_arm".into(),
                min_deg: [-45.0, -20.0, -10.0],
                max_deg: [75.0, 40.0, 20.0],
                enabled: true,
            }],
            ik_chains: vec![crate::scene::GesIkChain {
                root: "shoulder".into(),
                middle: "elbow".into(),
                tip: "wrist".into(),
                target: [0.2, 1.0, 0.3],
                pole: Some([0.0, 1.0, 1.0]),
                weight: 0.8,
                enabled: true,
            }],
            multi_ik: vec![crate::scene::GesMultiIk {
                bones: vec![
                    "hip".into(),
                    "spine".into(),
                    "shoulder".into(),
                    "hand".into(),
                ],
                target: [0.2, 1.4, 0.3],
                weight: 0.9,
                iterations: 16,
                tolerance: 0.005,
                enabled: true,
            }],
            feet: vec![crate::scene::GesFootPlacement {
                bones: ["hip".into(), "knee".into(), "foot".into()],
                offset: 0.02,
                max_step: 0.4,
                slope_limit_deg: 48.0,
                weight: 1.0,
                smoothing: 12.0,
                align_to_ground: 0.8,
                pelvis_weight: 0.5,
                enabled: true,
            }],
        });
        let yaml = scene.to_ges_string(None).unwrap();
        assert!(yaml.contains("ik_chains:"));
        assert!(yaml.contains("multi_ik:"));
        assert!(yaml.contains("feet:"));
        assert!(yaml.contains("limits:"));
        assert!(yaml.contains("skeleton_lod:"));
        let loaded = SceneData::from_ges_str(&yaml, &AssetRegistry::empty()).unwrap();
        assert_eq!(loaded.objects[0].animation, scene.objects[0].animation);
        let old = scene_with_camera().to_ges_string(None).unwrap();
        assert!(!old.contains("ik_chains:"));
        assert!(!old.contains("limits:"));
        let legacy: GesAnim = serde_yaml_ng::from_str("layers: []").unwrap();
        assert!(legacy.skeleton_lod.is_empty());
        assert!(!serde_yaml_ng::to_string(&legacy)
            .unwrap()
            .contains("skeleton_lod"));
    }

    /// Расселение травы (Э1): поле с точками пишется под `grass:`,
    /// round-trip бит-в-бит; нормаль +Y не пишется (skip-дефолт); без
    /// поля — ключа нет, старые .ges совместимы.
    #[test]
    fn grass_round_trip_and_skip() {
        use crate::scene::{GesGrassField, GesGrassPoint};
        let mut scene = scene_with_camera();
        scene.objects[0].grass = Some(GesGrassField {
            points: vec![
                GesGrassPoint {
                    pos: [1.0, 0.0, -2.5],
                    normal: [0.0, 1.0, 0.0], // плоская земля — skip
                    scale: 0.0,
                    variant: 0,
                },
                GesGrassPoint {
                    pos: [0.25, 0.5, 0.75],
                    normal: [0.0, 0.70710677, 0.70710677], // склон
                    scale: 0.0,
                    variant: 0,
                },
            ],
        });
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("grass:"), "ключ записан: {text}");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.objects[0].grass, scene.objects[0].grass, "бит-в-бит");
        // Склонная нормаль (не +Y) пишется; плоская — пропущена skip'ом:
        // одна запись normal на две точки.
        assert_eq!(
            text.matches("normal:").count(),
            1,
            "нормаль +Y не пишется, склонная — да: {text}"
        );
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель детерминирован"
        );

        // Без поля — ключа нет.
        let plain = scene_with_camera().to_ges_string(None).unwrap();
        assert!(!plain.contains("grass:"), "дефолт не пишется: {plain}");
        let plain_back = SceneData::from_ges_str(&plain, &AssetRegistry::empty()).unwrap();
        assert!(plain_back.objects[0].grass.is_none(), "дефолт — None");
    }

    /// Хост расселения (Э7): слои с типами пишутся под `scatter:`,
    /// round-trip бит-в-бит (меш «plane» — процедурный, без реестра);
    /// нормаль +Y не пишется (skip-дефолт); без хоста — ключа нет.
    #[test]
    fn scatter_round_trip_and_skip() {
        use crate::scene::{
            GesGrassPoint, GesScatterLayer, SceneScatterHost, SceneScatterType, SceneScatterVariant,
        };
        let mut scene = scene_with_camera();
        scene.objects[0].scatter = Some(SceneScatterHost {
            types: vec![
                // Встроенная трава: mesh None, материал хоста.
                SceneScatterType {
                    variants: vec![SceneScatterVariant {
                        mesh: None,
                        material: None,
                    }],
                    variant_weights: Vec::new(),
                    density: 42.5,
                    spacing: 0.2,
                    slope_max_deg: 55.0,
                    slope_min_deg: 0.0,
                    scale_min: 0.5,
                    scale_max: 1.5,
                    rot_init: [0.0; 3],
                    rot_range: [0.0, 180.0, 0.0],
                    align_to_normal: true,
                    brush_center_scale: 1.0,
                    brush_edge_scale: 1.0,
                    brush_scale_exp: 1.0,
                    rand_scale_offset: 0.0,
                    noise_texture: None,
                    noise_min: 1.0,
                    noise_max: 1.0,
                    noise_tile: 25.0,
                    z_offset_min: 0.0,
                    z_offset_max: 0.0,
                },
                // Слой мешей: процедурный plane (без реестра — детерминизм).
                SceneScatterType {
                    variants: vec![SceneScatterVariant {
                        mesh: Some("plane".into()),
                        material: None,
                    }],
                    variant_weights: Vec::new(),
                    density: 10.0,
                    spacing: 0.5,
                    slope_max_deg: 60.0,
                    slope_min_deg: 15.0,
                    scale_min: 0.75,
                    scale_max: 1.25,
                    rot_init: [10.0, 0.0, 0.0],
                    rot_range: [8.0, 120.0, 8.0],
                    align_to_normal: false,
                    brush_center_scale: 1.25,
                    brush_edge_scale: 0.75,
                    brush_scale_exp: 1.0,
                    rand_scale_offset: 0.05,
                    noise_texture: Some("textures/noise.png".into()),
                    noise_min: 0.75,
                    noise_max: 1.0,
                    noise_tile: 25.0,
                    z_offset_min: 0.0,
                    z_offset_max: 0.0,
                },
            ],
            layers: vec![
                GesScatterLayer {
                    procedural_tiles: Vec::new(),
                    type_index: 0,
                    points: vec![
                        GesGrassPoint {
                            pos: [1.0, 0.0, -2.5],
                            normal: [0.0, 1.0, 0.0], // плоская земля — skip
                            scale: 0.0,
                            variant: 0,
                        },
                        GesGrassPoint {
                            pos: [0.25, 0.5, 0.75],
                            normal: [0.0, 0.70710677, 0.70710677], // склон
                            scale: 1.3,
                            variant: 1,
                        },
                    ],
                },
                GesScatterLayer {
                    procedural_tiles: Vec::new(),
                    type_index: 1,
                    points: vec![GesGrassPoint {
                        pos: [-0.5, 0.1, 0.5],
                        normal: [0.0, 1.0, 0.0],
                        scale: 0.0,
                        variant: 0,
                    }],
                },
            ],
        });
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("scatter:"), "ключ записан: {text}");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(
            back.objects[0].scatter, scene.objects[0].scatter,
            "бит-в-бит"
        );
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель детерминирован"
        );
        // Без хоста — ключа нет.
        let plain = scene_with_camera().to_ges_string(None).unwrap();
        assert!(!plain.contains("scatter:"), "дефолт не пишется: {plain}");
        let plain_back = SceneData::from_ges_str(&plain, &AssetRegistry::empty()).unwrap();
        assert!(plain_back.objects[0].scatter.is_none(), "дефолт — None");
    }

    /// Z-offset типа расселения (UE Z Offset): ненулевые пишутся и читаются;
    /// без полей в файле — дефолт 0/0 (легаси-сцены выглядят без изменений).
    #[test]
    fn scatter_z_offset_serde_default() {
        let ty = crate::scene::GesScatterType {
            mesh: None,
            material: None,
            variants: vec![],
            variant_weights: Vec::new(),
            density: 10.0,
            spacing: 0.5,
            slope_max_deg: 60.0,
            slope_min_deg: 0.0,
            scale_min: 0.75,
            scale_max: 1.25,
            rot_init: [0.0; 3],
            rot_range: [0.0, 180.0, 0.0],
            align_to_normal: true,
            brush_center_scale: 1.0,
            brush_edge_scale: 1.0,
            brush_scale_exp: 1.0,
            rand_scale_offset: 0.0,
            noise_texture: None,
            noise_min: 1.0,
            noise_max: 1.0,
            noise_tile: 25.0,
            z_offset_min: 0.3,
            z_offset_max: 0.9,
        };
        let text = serde_yaml_ng::to_string(&ty).unwrap();
        assert!(
            text.contains("z_offset_min: 0.3"),
            "ненулевой мин пишется: {text}"
        );
        assert!(
            text.contains("z_offset_max: 0.9"),
            "ненулевой макс пишется: {text}"
        );
        let back: crate::scene::GesScatterType = serde_yaml_ng::from_str(&text).unwrap();
        assert_eq!((back.z_offset_min, back.z_offset_max), (0.3, 0.9));
        // Легаси: полей нет — дефолт 0/0.
        let legacy = text
            .lines()
            .filter(|l| !l.contains("z_offset"))
            .collect::<Vec<_>>()
            .join("\n");
        let back: crate::scene::GesScatterType = serde_yaml_ng::from_str(&legacy).unwrap();
        assert_eq!((back.z_offset_min, back.z_offset_max), (0.0, 0.0));
    }

    /// Легаси-совместимость расселения: тип старше variants (ключи
    /// mesh:/material:) нормализуется в один вариант; точка без
    /// scale/variant грузится с дефолтами 0 (рендер пойдёт по хэшу).
    #[test]
    fn scatter_legacy_keys_normalize() {
        let yaml = r#"
scatter:
  types:
    - mesh:
        path: procedural:plane
      density: 10.0
      spacing: 0.5
      slope_max_deg: 60.0
      scale_min: 0.75
      scale_max: 1.25
  layers:
    - type_index: 0
      points:
        - pos: [1.0, 0.0, -2.5]
"#;
        let value = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(yaml).unwrap();
        let host: crate::scene::GesScatterHost =
            serde_yaml_ng::from_value(value["scatter"].clone()).unwrap();
        assert_eq!(host.types.len(), 1);
        assert_eq!(host.types[0].variants.len(), 0, "легаси без variants");
        assert_eq!(host.layers[0].points.len(), 1);
        let p = &host.layers[0].points[0];
        assert_eq!(p.scale, 0.0, "scale по умолчанию — 0 (легаси-хэш)");
        assert_eq!(p.variant, 0, "variant по умолчанию — 0");
        // Файловый→авторский: один вариант из легаси-ключей.
        let mut warnings = Vec::new();
        let author = crate::scene::convert::scene_scatter_host(
            &host,
            &AssetRegistry::empty(),
            &mut warnings,
        );
        let t = &author.types[0];
        assert_eq!(t.variants.len(), 1, "легаси → один вариант");
        assert_eq!(t.variants[0].mesh.as_deref(), Some("plane"));
        assert_eq!(t.density, 10.0);
        assert_eq!(t.slope_min_deg, 0.0, "новые поля — дефолты");
        assert_eq!(t.rot_range, [0.0, 180.0, 0.0]);
        assert!(t.align_to_normal);
    }

    /// Небо (нода «Мир»): режим/HDRI/sky-граф/яркость пишутся в
    /// settings только ненулевые, round-trip бит-в-бит; дефолтное
    /// процедурное небо секции не создаёт (старые .ges — совместимы).
    #[test]
    fn cloud_thickness_map_reference_survives_scene_roundtrip() {
        let baseline = scene_with_camera().to_ges_string(None).unwrap();
        assert!(!baseline.contains("cloud_thickness_map:"));
        let scene = baseline.replacen(
            "settings:",
            "settings:\n  cloud_thickness_map: {uid: 73, path: textures/clouds.png}",
            1,
        );
        let back = SceneData::from_ges_str(&scene, &AssetRegistry::empty()).unwrap();
        let saved = back.to_ges_string(None).unwrap();
        assert!(
            saved.contains("cloud_thickness_map:"),
            "the authored cloud texture was discarded"
        );
        assert!(saved.contains("textures/clouds.png") && saved.contains("uid: 73"));
    }

    #[test]
    fn sky_round_trip_and_skip() {
        let mut scene = scene_with_camera();
        scene.sky_mode = crate::world::SkyMode::Hdri;
        scene.sky_env_rel = Some("textures/HDRI/blau_river_4k.exr".into());
        scene.sky_env_intensity = 2.5;
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("sky_mode: hdri"), "режим записан: {text}");
        assert!(
            text.contains("sky_env: textures/HDRI/blau_river_4k.exr"),
            "путь HDRI записан: {text}"
        );
        assert!(text.contains("sky_intensity: 2.5"), "яркость записана");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.sky_mode, scene.sky_mode, "режим бит-в-бит");
        assert_eq!(back.sky_env_rel, scene.sky_env_rel, "путь HDRI бит-в-бит");
        assert_eq!(
            back.sky_env_intensity, scene.sky_env_intensity,
            "яркость бит-в-бит"
        );
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель детерминирован"
        );

        // Небо из шейдер-графа: rel .gsg тоже живёт в settings.
        let mut gscene = scene_with_camera();
        gscene.sky_mode = crate::world::SkyMode::Graph;
        gscene.sky_env_rel = None;
        gscene.sky_graph_rel = Some("shader_graphs/sky_graph.gsg".into());
        let gtext = gscene.to_ges_string(None).unwrap();
        assert!(gtext.contains("sky_mode: graph"), "граф-режим записан");
        assert!(gtext.contains("sky_graph: shader_graphs/sky_graph.gsg"));
        let gback = SceneData::from_ges_str(&gtext, &AssetRegistry::empty()).unwrap();
        assert_eq!(gback.sky_graph_rel, gscene.sky_graph_rel);

        // Дефолт (процедурное, яркость 1.0): ключей нет, читается дефолтом.
        let plain = scene_with_camera().to_ges_string(None).unwrap();
        assert!(!plain.contains("sky_mode:"), "дефолтный режим не пишется");
        assert!(!plain.contains("sky_env:"), "пустого HDRI нет");
        assert!(!plain.contains("sky_graph:"), "пустого графа нет");
        assert!(!plain.contains("sky_intensity:"), "яркость 1.0 не пишется");
        let plain_back = SceneData::from_ges_str(&plain, &AssetRegistry::empty()).unwrap();
        assert_eq!(plain_back.sky_mode, crate::world::SkyMode::Procedural);
        assert_eq!(plain_back.sky_env_intensity, 1.0);
    }

    /// Поверхности (41b): оверрайды пишутся только переопределённые,
    /// round-trip бит-в-бит; у объектов без оверрайдов ключ в файл не
    /// пишется (обратная совместимость старых сцен). 42d: значения
    /// материального набора — на объекте и материале поверхности, ключ
    /// `custom_params` (имя `params` занято sg_params), пустые не пишутся.
    #[test]
    fn surfaces_round_trip_and_skip() {
        let mut scene = scene_with_camera();
        let mut o = scene.objects[0].clone();
        let mut params = std::collections::BTreeMap::new();
        params.insert("wipe".to_string(), 0.9f32);
        let mut obj_params = std::collections::BTreeMap::new();
        obj_params.insert("mat_g".to_string(), 0.95f32);
        o.material.params = obj_params.clone();
        let mut surf_params = std::collections::BTreeMap::new();
        surf_params.insert("mat_g".to_string(), 0.2f32);
        o.surfaces = vec![
            SceneSurface {
                index: 0,
                name: "Красный".into(),
                material: SceneMaterial {
                    albedo: [0.8, 0.1, 0.1],
                    params: surf_params.clone(),
                    ..Default::default()
                },
                params,
            },
            SceneSurface {
                index: 2,
                name: String::new(),
                material: SceneMaterial {
                    roughness: 0.25,
                    ..Default::default()
                },
                params: Default::default(),
            },
        ];
        scene.objects[0] = o;
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("surfaces:"), "ключ записан: {text}");
        assert!(text.contains("Красный"), "имя поверхности записано");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(
            back.objects[0].surfaces, scene.objects[0].surfaces,
            "бит-в-бит"
        );
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель детерминирован"
        );
        // 42d: материальные значения доехали и обратно.
        assert_eq!(
            back.objects[0].material.params, obj_params,
            "значения объекта"
        );
        assert_eq!(
            back.objects[0].surfaces[0].material.params, surf_params,
            "значения материала поверхности"
        );
        assert!(back.objects[0].surfaces[1].material.params.is_empty());

        // Пустой список — ключа нет.
        let plain = scene_with_camera().to_ges_string(None).unwrap();
        assert!(!plain.contains("surfaces:"), "пустой список не пишется");
        assert!(text.contains("params:"), "params пишутся: {text}");
        // 1 surface-params + 2 custom_params (подстрока «params:» входит в ключ).
        assert_eq!(
            text.matches("params:").count(),
            3,
            "пустые карты не пишутся"
        );
        assert_eq!(
            text.matches("custom_params:").count(),
            2,
            "объект + поверхность 0, поверхность 2 — пусто"
        );
        let plain_back = SceneData::from_ges_str(&plain, &AssetRegistry::empty()).unwrap();
        assert!(plain_back.objects.iter().all(|o| o.surfaces.is_empty()));
        assert!(
            plain_back
                .objects
                .iter()
                .all(|o| o.material.params.is_empty()),
            "без значений ключа custom_params нет"
        );
    }

    /// 49g: LOD-оверврайд в .ges — round-trip; не заданный не пишется.
    #[test]
    fn lod_override_round_trip_and_skip() {
        let mut scene = scene_with_camera();
        scene.objects[0].lod_override = Some(2);
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("lod_override: 2"), "ключ записан: {text}");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.objects[0].lod_override, Some(2), "доехал и обратно");
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель детерминирован"
        );

        // Не заданный — ключа нет.
        let plain = scene_with_camera().to_ges_string(None).unwrap();
        assert!(!plain.contains("lod_override"), "None не пишется: {plain}");
    }

    /// Per-object назначение reflection-проб (этап Г плана «отражения
    /// объектами сцены»): refl_probes/refl_probe_anchor в .ges — round-trip
    /// бит-в-бит; дефолт (blend, без якоря) ключей не создаёт.
    #[test]
    fn refl_probes_round_trip_and_skip() {
        let mut scene = scene_with_camera();
        scene.objects[0].refl_probes = "simple".into();
        scene.objects[0].refl_probe_anchor = Some(4242);
        let text = scene.to_ges_string(None).unwrap();
        assert!(
            text.contains("refl_probes: simple"),
            "режим записан: {text}"
        );
        assert!(text.contains("refl_probe_anchor: 4242"), "якорь записан");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.objects[0].refl_probes, "simple");
        assert_eq!(back.objects[0].refl_probe_anchor, Some(4242));
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель детерминирован"
        );

        // Blend без якоря — ключей нет.
        let plain = scene_with_camera().to_ges_string(None).unwrap();
        assert!(!plain.contains("refl_probes"), "дефолт не пишется: {plain}");
    }

    /// 43: ссылка на материал-ассет в .ges — round-trip бит-в-бит (ключ —
    /// «assets/…», как у texture/shader); у объектов без материала
    /// вложенного ключа material в файле нет.
    #[test]
    fn material_asset_ref_round_trip() {
        let mut scene = scene_with_camera();
        scene.objects[0].material.material = Some("assets/materials/rust.gmat".into());
        scene.objects[0].material.sg_params.insert(
            "tint".into(),
            graphon_render::shader_graph::SgParamValue::Scalar(0.5),
        );
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("rust.gmat"), "ссылка записана: {text}");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(
            back.objects[0].material.material.as_deref(),
            Some("assets/materials/rust.gmat")
        );
        assert_eq!(
            back.objects[0].material, scene.objects[0].material,
            "бит-в-бит"
        );
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель детерминирован"
        );

        // Без материала — вложенного ключа material у GesMaterial нет.
        let plain = scene_with_camera().to_ges_string(None).unwrap();
        let plain_back = SceneData::from_ges_str(&plain, &AssetRegistry::empty()).unwrap();
        assert!(plain_back.objects[0].material.material.is_none());
    }

    /// Сцена с камерой (этап 21) — база тестов round-trip и Play.
    /// Фикстура golden-теста: сцена со ВСЕМИ типами корневых нод
    /// (объекты/пустышки из demo + камера, огонь, декаль, аудио, туманный
    /// объём). pub — scenedump («all_kinds») перегенерирует golden.
    pub(crate) fn scene_all_kinds() -> SceneData {
        let mut s = scene_with_camera();
        s.lights.push(SceneLight {
            id: 300,
            name: "Лампа".into(),
            parent: None,
            pos: [1.0, 2.5, 3.0],
            color: [1.0, 0.9, 0.8],
            intensity: 6.0,
            radius: 12.0,
            spot: None,
            cast_shadows: true,
            ..Default::default()
        });
        s.decals.push(SceneDecal {
            tags: Vec::new(),
            id: 400,
            parent: None,
            center: [0.0, 0.01, 0.0],
            rot: [0.0; 3],
            diameter: 2.0,
            color: [0.2, 0.2, 0.25],
            alpha: 0.8,
            roughness: 0.6,
            material: None,
        });
        s.audio.push(SceneAudioEmitter {
            source: Default::default(),
            tags: Vec::new(),
            id: 500,
            name: "Гудок".into(),
            buffer: "procedural:wind".into(),
            bus: String::new(),
            parent: None,
            pos: [-2.0, 1.0, 1.0],
            gain: 0.9,
            pitch: 1.1,
            looping: true,
            reference_distance: 3.0,
            max_distance: 40.0,
            send_reverb: 0.25,
            send_echo: 0.1,
            occlusion: 0.5,
        });
        s
    }

    pub(crate) fn scene_with_camera() -> SceneData {
        let mut s = SceneData::demo();
        s.cameras.push(SceneCameraNode {
            tags: Vec::new(),
            id: 100,
            name: "Главная".into(),
            parent: None,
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
            projection: CamProjection::Perspective,
            post_stack: Vec::new(),
            ortho_size: DEFAULT_CAM_ORTHO_SIZE,
            active: false,
            behavior_graph: Vec::new(),
            script_params: std::collections::BTreeMap::new(),
            canvas: None,
        });
        s
    }

    #[test]
    fn camera_post_stack_roundtrips_uid_path_params_and_missing_slots() {
        let mut scene = scene_with_camera();
        let old = scene.to_ges_string(None).unwrap();
        assert!(!old.contains("post_stack:"));
        let empty = AssetRegistry::empty();
        assert!(SceneData::from_ges_str(&old, &empty).unwrap().cameras[0]
            .post_stack
            .is_empty());

        let unresolved = CameraPostEntry {
            graph: GesRef {
                uid: 9191,
                path: "fx/absent.gsg".into(),
            },
            params: BTreeMap::from([("gain".into(), SgParamValue::Scalar(2.5))]),
        };
        let limit = graphon_render::resources::MAX_POST_STACK_ENTRIES;
        scene.cameras[0].post_stack = vec![unresolved.clone(); limit + 1];
        let text = scene.to_ges_string(None).unwrap();
        let loaded = SceneData::from_ges_str(&text, &empty).unwrap();
        assert_eq!(loaded.cameras, scene.cameras);
        assert!(loaded.warnings.iter().any(|w| w.contains("пост-эффектов")));
        let node = loaded.to_cameras().pop().unwrap();
        assert_eq!(author_camera(&node).post_stack, vec![unresolved; limit + 1]);
        assert_eq!(loaded.to_ges_string(None).unwrap(), text);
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
            tags: Vec::new(),
            id: 101,
            name: "Кат-сцена".into(),
            parent: None,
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
            projection: CamProjection::Perspective,
            post_stack: Vec::new(),
            ortho_size: DEFAULT_CAM_ORTHO_SIZE,
            active: false,
            behavior_graph: Vec::new(),
            script_params: std::collections::BTreeMap::new(),
            canvas: None,
        });
        let text = scene.to_ges_string(None).unwrap();
        assert!(!text.contains("fly:"), "fly=false не пишется: {text}");
        // Round-trip без потерь.
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.cameras, scene.cameras);
    }

    /// Ортографическая камера переживает round-trip GES: вид проекции и
    /// ortho_size пишутся в файл и читаются обратно без потерь.
    #[test]
    fn camera_ortho_round_trips_through_ges() {
        let mut scene = SceneData::demo();
        scene.cameras.push(SceneCameraNode {
            tags: Vec::new(),
            id: 102,
            name: "Орто".into(),
            parent: None,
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
            projection: CamProjection::Orthographic,
            post_stack: Vec::new(),
            ortho_size: 12.5,
            active: false,
            behavior_graph: Vec::new(),
            script_params: std::collections::BTreeMap::new(),
            canvas: None,
        });
        let text = scene.to_ges_string(None).unwrap();
        assert!(
            text.contains("orthographic"),
            "вид проекции пишется: {text}"
        );
        assert!(
            text.contains("ortho_size: 12.5"),
            "ortho_size пишется: {text}"
        );
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.cameras, scene.cameras, "round-trip без потерь");
    }

    /// Миграция старых сцен: payload камеры без projection/ortho_size
    /// (все .ges до ортографии) грузится перспективой с дефолтным ortho_size.
    #[test]
    fn ges_camera_missing_projection_migrates_to_perspective() {
        let g: GesCamera = serde_yaml_ng::from_str("{ fov: 60.0, near: 0.2, far: 100.0 }")
            .expect("старый payload камеры");
        assert_eq!(g.projection, CamProjection::Perspective);
        assert_eq!(g.ortho_size, DEFAULT_CAM_ORTHO_SIZE);
    }

    /// Миграция легаси settings.fog_volumes (список центр/радиус/цвет/
    /// плотность до переезда в ноды kind: fog_volume): чтение конвертирует
    /// записи в корневые ноды, запись легаси-ключ не пишет.
    #[test]
    fn ges_legacy_fog_volumes_migrate_to_nodes() {
        // Минимальный .ges формата «до нод»: обязательные поля settings +
        // легаси-список из двух объёмов.
        let yaml = r#"
scene:
  version: 1
  name: Легаси-миграция
settings:
  camera:
    orbit_radius: 8.0
    height: 3.0
    target: [0.0, 0.0, 0.0]
  sun:
    dir: [0.3, -1.0, 0.2]
    color: [1.0, 1.0, 1.0]
    intensity: 3.0
  ambient:
    sky: [0.2, 0.25, 0.3]
    sky_gain: 1.0
    ground: [0.1, 0.08, 0.06]
    ground_gain: 1.0
  probe_bake:
    rays_per_probe: 128
    bounce: true
  fog_volumes:
  - center: [3.4, 0.6, 2.6]
    radius: 2.2
    tint: [0.05, 0.75, 0.62]
    density: 0.1
  - center: [-3.8, 0.6, 3.1]
    radius: 2.4
    tint: [0.75, 0.28, 0.06]
    density: 0.1
nodes: []
"#;
        let scene =
            SceneData::from_ges_str(yaml, &AssetRegistry::empty()).expect("легаси-сцена читается");
        assert_eq!(scene.fog_volumes.len(), 2, "оба объёма мигрировали");
        let v = &scene.fog_volumes[0];
        assert_eq!(v.pos, [3.4, 0.6, 2.6], "center → pos ноды");
        assert_eq!(v.radius, 2.2);
        assert_eq!(v.shape, "sphere");
        assert_eq!(
            v.box_half_extents,
            crate::scene::default_volume_box_extents(),
            "старый fog_volume мигрирует в дефолтный sphere bounds"
        );
        assert_eq!(v.tint, [0.05, 0.75, 0.62]);
        assert_eq!(v.density, 0.1);
        assert_eq!(v.parent, None, "легаси-записи — корневые ноды");
        assert_ne!(v.id, 0, "id выдан");
        assert!(!v.name.is_empty(), "имя выдано");
        // Запись: легаси-ключ settings.fog_volumes не пишется, объёмы —
        // нодами kind: fog_volume.
        let text = scene.to_ges_string(None).unwrap();
        assert!(
            !text.contains("\n  fog_volumes:"),
            "легаси-список не пишется: {text}"
        );
        assert_eq!(text.matches("kind: fog_volume").count(), 2, "ноды пишутся");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.fog_volumes, scene.fog_volumes, "round-trip стабилен");
    }

    /// Shader Graph Volume box: форма, half-extents, граф, RGBA atlas и
    /// качество raymarch переживают GES round-trip. Старые sphere-поля при
    /// этом остаются валидными и radius не теряется.
    #[test]
    fn ges_box_volume_round_trip() {
        let mut scene = scene_with_camera();
        scene.fog_volumes.push(crate::scene::SceneFogVolume {
            scale: [1.0; 3],
            medium: Default::default(),
            id: 990,
            name: "Cloud Box".into(),
            tags: vec!["cloud".into(), "volume".into()],
            parent: None,
            pos: [1.0, 2.0, 3.0],
            rot_x: 0.1,
            rot_y: 0.5,
            rot_z: -0.2,
            radius: 2.0,
            shape: "box".into(),
            box_half_extents: [4.0, 1.5, 3.0],
            tint: [0.8, 0.9, 1.0],
            density: 0.35,
            shader: Some("assets/shader_graphs/cloud.gsg".into()),
            texture: Some("assets/textures/cloud_atlas.png".into()),
            atlas: [8, 4],
            steps: 64,
            shadow_steps: 4,
            shadow_distance: 12.0,
        });

        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("kind: fog_volume"), "{text}");
        assert!(text.contains("shape: box"), "{text}");
        assert!(text.contains("box_half_extents"), "{text}");
        assert!(text.contains("cloud.gsg"), "{text}");
        assert!(text.contains("cloud_atlas.png"), "{text}");
        assert!(text.contains("atlas:"), "{text}");
        assert!(text.contains("steps: 64"), "{text}");
        assert!(text.contains("shadow_steps: 4"), "{text}");
        assert!(text.contains("shadow_distance: 12"), "{text}");

        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        let v = back
            .fog_volumes
            .iter()
            .find(|v| v.id == 990)
            .expect("box volume restored");
        assert_eq!(v.shape, "box");
        assert_eq!(v.box_half_extents, [4.0, 1.5, 3.0]);
        assert_eq!(v.atlas, [8, 4]);
        assert_eq!(v.steps, 64);
        assert_eq!(v.shadow_steps, 4);
        assert_eq!(v.shadow_distance, 12.0);
        assert_eq!(v.tint, [0.8, 0.9, 1.0]);
        assert!((v.density - 0.35).abs() < 1e-6);
        assert!(
            v.shader
                .as_deref()
                .is_some_and(|p| p.ends_with("shader_graphs/cloud.gsg")),
            "shader path: {:?}",
            v.shader
        );
        assert!(
            v.texture
                .as_deref()
                .is_some_and(|p| p.ends_with("textures/cloud_atlas.png")),
            "texture path: {:?}",
            v.texture
        );

        let text2 = back.to_ges_string(None).unwrap();
        assert!(text2.contains("shape: box"), "{text2}");
        assert!(text2.contains("steps: 64"), "{text2}");
    }

    /// Вложенная камера (35a): parent-id переживает round-trip нодой-ребёнком
    /// меш-ноды/пустышки, локальная поза бит-в-бит.
    #[test]
    fn camera_parent_round_trips_through_ges() {
        let mut scene = scene_with_camera();
        scene.groups.push(crate::scene::SceneGroup {
            id: 500,
            name: "Крепление".into(),
            pos: [1.0, 2.0, 3.0],
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [1.0; 3],
            parent: None,
            ..Default::default()
        });
        scene.cameras[0].parent = Some(500);
        let text = scene.to_ges_string(None).unwrap();
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.cameras, scene.cameras, "вложенная камера бит-в-бит");
        assert_eq!(back.cameras[0].parent, Some(500), "parent восстановлен");
        let text2 = back.to_ges_string(None).unwrap();
        assert_eq!(text, text2, "писатель детерминирован");
    }

    /// Поведение камеры в файле (35b): .geb-путь, script_params и active
    /// переживают round-trip; флаги false/None не пишутся.
    #[test]
    fn camera_behavior_round_trips_through_ges() {
        use crate::behavior_graph::BgValue;
        let mut scene = scene_with_camera();
        scene.cameras[0].behavior_graph = vec!["behaviors/follow_player.geb".into()];
        scene.cameras[0]
            .script_params
            .insert("offset".into(), BgValue::Vec3([0.0, 2.0, 4.0]));
        scene.cameras[0].active = true;
        let text = scene.to_ges_string(None).unwrap();
        assert!(
            text.contains("follow_player.geb"),
            "путь скрипта в файле: {text}"
        );
        assert!(text.contains("active: true"), "active пишется: {text}");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        // asset_key без реестра нормализует путь под корень (как у объектов) —
        // сверяем поля по одному: путь ends_with, остальное бит-в-бит.
        let back_cam = &back.cameras[0];
        assert_eq!(back_cam.id, scene.cameras[0].id);
        assert_eq!(back_cam.script_params, scene.cameras[0].script_params);
        assert!(back_cam.active);
        let path = back_cam
            .behavior_graph
            .first()
            .map(String::as_str)
            .unwrap_or_default();
        assert!(
            path.ends_with("behaviors/follow_player.geb"),
            "ссылка испорчена: {path}"
        );
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель детерминирован"
        );
        // Не-активная камера без скрипта не тянет новые поля в файл.
        let mut plain = scene_with_camera();
        plain.cameras[0].active = false;
        let plain_text = plain.to_ges_string(None).unwrap();
        assert!(!plain_text.contains("active:"), "active=false не пишется");
        assert!(
            !plain_text.contains("script_params:"),
            "пустые параметры не пишутся"
        );
    }

    /// Прожектор (36a): раздел spot переживает round-trip бит-в-бит,
    /// точечный свет раздел spot не пишет вовсе; патч light.spot ставит
    /// прожектор map'ом и снимает null'ом.
    #[test]
    fn spot_light_round_trip_and_patch() {
        let mut scene = scene_with_camera();
        scene.lights.push(SceneLight {
            id: 77,
            name: "Фонарь".into(),
            parent: None,
            pos: [1.0, 2.5, 3.0],
            color: [1.0, 0.9, 0.8],
            intensity: 4.0,
            radius: 9.0,
            spot: Some(SceneSpot {
                yaw: 45.0,
                pitch: -60.0,
                angle: 35.0,
                soft: 0.3,
            }),
            cast_shadows: true,
            ..Default::default()
        });
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("spot:"), "раздел spot записан: {text}");
        assert!(text.contains("angle: 35.0"), "угол конуса записан");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(
            back.lights.last(),
            scene.lights.last(),
            "прожектор бит-в-бит"
        );
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель детерминирован"
        );

        // Точечный свет без прожектора: spot в файл не пишется.
        let plain = scene_with_camera().to_ges_string(None).unwrap();
        assert!(!plain.contains("spot:"), "точечный свет без spot-раздела");

        // Патч: map ставит прожектор, null снимает.
        let id = scene.lights[0].id;
        let spot_value: serde_yaml_ng::Value =
            serde_yaml_ng::from_str("{yaw: 10.0, pitch: -80.0, angle: 25.0, soft: 0.7}")
                .expect("yaml spot");
        scene.apply_patch(
            &GesPatch::Set {
                node: id,
                prop: "light.spot".into(),
                value: spot_value,
            },
            &AssetRegistry::empty(),
        );
        let spot = scene.lights[0].spot.expect("прожектор поставлен патчем");
        assert_eq!(
            (spot.yaw, spot.pitch, spot.angle, spot.soft),
            (10.0, -80.0, 25.0, 0.7)
        );
        scene.apply_patch(
            &GesPatch::Set {
                node: id,
                prop: "light.spot".into(),
                value: Value::Null,
            },
            &AssetRegistry::empty(),
        );
        assert!(scene.lights[0].spot.is_none(), "null снимает прожектор");
    }

    /// Демо-сцена этапа 45 (target_smoke): читается без предупреждений,
    /// теги/HP доходят до сущностей, назначенные скрипты резолвятся.
    #[test]
    fn target_smoke_scene_loads_with_tags() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/scenes/target_smoke.ges"
        );
        let text = std::fs::read_to_string(path).expect("демо-сцена в репо");
        let scene = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert!(scene.warnings.is_empty(), "{:?}", scene.warnings);
        let player = scene.objects.iter().find(|o| o.name == "Игрок").unwrap();
        assert_eq!(player.tags, vec!["player".to_string()]);
        let barrel = scene.objects.iter().find(|o| o.name == "Ствол").unwrap();
        assert_eq!(
            barrel.tags,
            vec!["player".to_string(), "viewmodel".to_string()],
            "ствол — оружие в руках"
        );
        assert_eq!(
            barrel.behavior_graph.first().map(String::as_str),
            Some("assets/behaviors/shoot.geb"),
            "ствол стреляет (у игрока — только ходьба)"
        );
        let target = scene.objects.iter().find(|o| o.name == "Мишень").unwrap();
        assert_eq!(target.tags, vec!["target".to_string()]);
        assert!(
            target.physics.is_some(),
            "мишень — тело: хитскан в неё попадает"
        );
        let cam = scene.cameras.iter().find(|c| c.name == "Глаза").unwrap();
        assert!(cam.fly && cam.active, "глаза — активная камера Play");
        assert_eq!(
            cam.behavior_graph.first().map(String::as_str),
            Some("assets/behaviors/first_person.geb"),
            "камера привязана к голове"
        );
        // Камера-ребёнок игрока: parent = id «Игрока».
        assert_eq!(cam.parent, Some(player.id));
    }

    /// Навмеш — обычная необязательная ссылка в settings: сохраняется,
    /// читается обратно и не меняет сериализацию сцен без сетки.
    #[test]
    fn navmesh_rel_round_trip() {
        let mut scene = scene_with_camera();
        scene.navmesh_rel = Some("nav/ai_demo.genav".into());
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("navmesh: nav/ai_demo.genav"), "{text}");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.navmesh_rel.as_deref(), Some("nav/ai_demo.genav"));
        assert_eq!(text, back.to_ges_string(None).unwrap());

        let plain = scene_with_camera().to_ges_string(None).unwrap();
        assert!(!plain.contains("navmesh:"), "пустая ссылка не пишется");
        let plain_back = SceneData::from_ges_str(&plain, &AssetRegistry::empty()).unwrap();
        assert_eq!(plain_back.navmesh_rel, None);
    }

    /// Теги (этап 45): пишутся только непустые, round-trip бит-в-бит;
    /// старые сцены без ключа читаются пустыми. Здоровье здесь не живёт —
    /// после перевода боя на графы это переменная «hp» в .geb.
    #[test]
    fn tags_round_trip() {
        let mut scene = scene_with_camera();
        scene.objects.push(SceneObject {
            component_metadata: Default::default(),
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
            grass: None,
            scatter: None,
            id: 77,
            name: "Мишень".into(),
            mesh: "cube".into(),
            pos: [0.0; 3],
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [1.0; 3],
            material: SceneMaterial::default(),
            transparent: false,
            cast_shadows: true,
            lod_override: None,
            refl_probes: String::new(),
            refl_probe_anchor: None,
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
            tags: vec!["target".into(), "enemy".into()],
            surfaces: Vec::new(),
            layer: 0,

            canvas: None,
        });
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("tags:"), "теги пишутся: {text}");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(
            back.objects.last().unwrap().tags,
            vec!["target".to_string(), "enemy".to_string()]
        );
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель детерминирован"
        );
        // Сцены без тегов: ключа нет, читается пусто.
        let plain = SceneData::demo().to_ges_string(None).unwrap();
        assert!(!plain.contains("tags:"), "пустые теги не пишутся");
        let plain_back = SceneData::from_ges_str(&plain, &AssetRegistry::empty()).unwrap();
        assert!(plain_back.objects.iter().all(|o| o.tags.is_empty()));
    }

    /// Теги на ВСЕХ видах сущностей (огонь/камера/пустышка/декаль/эмиттер/
    /// частицы/пост-вольюм): пишутся в .ges, читаются обратно, детерминизм
    /// дампа; мир из сцены несёт их в tags_of/find_by_tag.
    #[test]
    fn tags_all_entity_kinds_round_trip() {
        let src = r"
scene: { version: 1, name: 'теги всех видов' }
settings:
  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }
  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }
  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }
nodes:
  - id: 1
    name: Огонь
    kind: light
    tags: [ai.marker]
    light: {}
  - id: 2
    name: Камера
    kind: camera
    tags: [player]
    camera: {}
  - id: 3
    name: Пустышка
    kind: group
    tags: [ai.enemy.ranged]
  - id: 4
    name: Декаль
    kind: decal
    tags: [goblin]
    decal: {}
  - id: 5
    name: Звук
    kind: audio
    tags: [burning]
    audio: { buffer: { path: procedural:ping } }
  - id: 6
    name: Частицы
    kind: particles
    tags: [marked]
    particles: {}
  - id: 7
    name: Вольюм
    kind: post_volume
    tags: [zone.boss]
    post_volume: {}
";
        let scene = SceneData::from_ges_str(src, &AssetRegistry::empty()).unwrap();
        assert_eq!(scene.lights[0].tags, vec!["ai.marker".to_string()]);
        assert_eq!(scene.cameras[0].tags, vec!["player".to_string()]);
        assert_eq!(scene.groups[0].tags, vec!["ai.enemy.ranged".to_string()]);
        assert_eq!(scene.decals[0].tags, vec!["goblin".to_string()]);
        assert_eq!(scene.audio[0].tags, vec!["burning".to_string()]);
        assert_eq!(scene.particles[0].tags, vec!["marked".to_string()]);
        assert_eq!(scene.post_volumes[0].tags, vec!["zone.boss".to_string()]);
        let text = scene.to_ges_string(None).unwrap();
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(
            back.lights[0].tags, scene.lights[0].tags,
            "round-trip света"
        );
        assert_eq!(back.cameras[0].tags, scene.cameras[0].tags);
        assert_eq!(back.groups[0].tags, scene.groups[0].tags);
        assert_eq!(back.decals[0].tags, scene.decals[0].tags);
        assert_eq!(back.audio[0].tags, scene.audio[0].tags);
        assert_eq!(back.particles[0].tags, scene.particles[0].tags);
        assert_eq!(back.post_volumes[0].tags, scene.post_volumes[0].tags);
        assert!(
            text.contains("ai.enemy.ranged"),
            "иерархические имена пишутся: {text}"
        );
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель детерминирован"
        );
        // Мир: теги видны запросам любого типа (tags_of/find_by_tag).
        let mut world = crate::world::World::from_scene(&scene);
        assert!(world.has_tag(1, "ai.marker", false), "тег огня");
        assert!(world.has_tag(2, "player", false), "тег камеры");
        assert!(world.has_tag(3, "ai.enemy", true), "иерархия у пустышки");
        assert_eq!(
            world.find_by_tag("ai", true),
            vec![1, 3],
            "префиксный запрос по всем видам"
        );
        assert_eq!(world.find_by_tag("goblin", false), vec![4]);
        // Динамические теги работают на не-объектах.
        assert!(world.add_tag(1, "burning"), "AddTag на огонь");
        assert_eq!(world.find_by_tag("burning", false), vec![1, 5]);
        assert!(world.remove_tag(5, "burning"), "RemoveTag с эмиттера");
        assert_eq!(world.find_by_tag("burning", false), vec![1]);
    }

    /// Слой объекта (ПР2): ненулевой пишется и читается обратно, 0 (дефолт)
    /// не пишется — старые сцены без ключа читаются нулевым; set-патч
    /// «layer» применяется к объекту.
    #[test]
    fn layer_round_trip_and_patch() {
        let mut scene = scene_with_camera();
        scene.objects.push(SceneObject {
            component_metadata: Default::default(),
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
            grass: None,
            scatter: None,
            id: 78,
            name: "Слойный".into(),
            mesh: "cube".into(),
            pos: [0.0; 3],
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [1.0; 3],
            material: SceneMaterial::default(),
            transparent: false,
            cast_shadows: true,
            lod_override: None,
            refl_probes: String::new(),
            refl_probe_anchor: None,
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
            layer: 3,

            canvas: None,
        });
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("layer: 3"), "слой пишется: {text}");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.objects.last().unwrap().layer, 3, "слой читается");
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель детерминирован"
        );
        // Дефолт (0) не пишется: демо-сцена без ключа, читается нулём.
        let plain = SceneData::demo().to_ges_string(None).unwrap();
        assert!(!plain.contains("layer:"), "слой 0 не пишется");
        let plain_back = SceneData::from_ges_str(&plain, &AssetRegistry::empty()).unwrap();
        assert!(plain_back.objects.iter().all(|o| o.layer == 0));
        // Set-патч «layer».
        let mut patched = back.clone();
        patched.apply_patch(
            &crate::scene::GesPatch::Set {
                node: 78,
                prop: "layer".into(),
                value: serde_yaml_ng::to_value(5u8).unwrap(),
            },
            &AssetRegistry::empty(),
        );
        assert_eq!(patched.objects.last().unwrap().layer, 5, "патч применился");
    }

    /// cast_shadows (38a): false пишется в файл, true (дефолт) — нет; старые
    /// сцены без ключа читаются с включёнными тенями; патчи light.cast_shadows
    /// и cast_shadows объекта.
    #[test]
    fn cast_shadows_round_trip_and_patch() {
        let mut scene = scene_with_camera();
        scene.lights.last_mut().unwrap().cast_shadows = false;
        scene.objects.push(SceneObject {
            component_metadata: Default::default(),
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
            grass: None,
            scatter: None,
            id: 55,
            name: "Пол".into(),
            mesh: "plane".into(),
            pos: [0.0; 3],
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [1.0; 3],
            material: SceneMaterial::default(),
            transparent: false,
            cast_shadows: false,
            lod_override: None,
            refl_probes: String::new(),
            refl_probe_anchor: None,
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
        });
        let text = scene.to_ges_string(None).unwrap();
        assert!(
            text.contains("cast_shadows: false"),
            "false пишется: {text}"
        );
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.lights.last(), scene.lights.last(), "свет бит-в-бит");
        assert_eq!(
            back.objects.last(),
            scene.objects.last(),
            "объект бит-в-бит"
        );
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель детерминирован"
        );

        // Дефолт true в файл не пишется; старые сцены без ключа — тени включены.
        let plain = SceneData::demo().to_ges_string(None).unwrap();
        assert!(!plain.contains("cast_shadows"), "дефолт true не пишется");
        let plain_back = SceneData::from_ges_str(&plain, &AssetRegistry::empty()).unwrap();
        assert!(
            plain_back.lights.iter().all(|l| l.cast_shadows),
            "старые сцены: тени огней включены"
        );
        assert!(
            plain_back.objects.iter().all(|o| o.cast_shadows),
            "старые сцены: меши кастуют"
        );

        // Патчи: свет light.cast_shadows, объект cast_shadows.
        let light_id = scene.lights.last().unwrap().id;
        let obj_id = scene.objects.last().unwrap().id;
        scene.apply_patch(
            &GesPatch::Set {
                node: light_id,
                prop: "light.cast_shadows".into(),
                value: Value::Bool(true),
            },
            &AssetRegistry::empty(),
        );
        assert!(
            scene.lights.last().unwrap().cast_shadows,
            "патч включает тени света"
        );
        scene.apply_patch(
            &GesPatch::Set {
                node: obj_id,
                prop: "cast_shadows".into(),
                value: Value::Bool(true),
            },
            &AssetRegistry::empty(),
        );
        assert!(
            scene.objects.last().unwrap().cast_shadows,
            "патч включает тени объекта"
        );
    }

    /// Мировое зеркало (36a): to_point_lights переносит прожектор,
    /// SpotParams::dir/from_dir — взаимно обратны.
    #[test]
    fn spot_params_world_mirror_and_direction() {
        let scene = scene_with_camera();
        let mut with_spot = scene.clone();
        with_spot.lights[0].spot = Some(SceneSpot {
            yaw: 30.0,
            pitch: -45.0,
            angle: 40.0,
            soft: 0.25,
        });
        let lights = with_spot.to_point_lights();
        let spot = lights[0].spot.expect("прожектор перенесён в мир");
        assert_eq!(
            (spot.yaw, spot.pitch, spot.angle_deg, spot.softness),
            (30.0, -45.0, 40.0, 0.25)
        );
        // Направление: вниз по умолчанию (с погрешностью тригонометрии),
        // произвольные углы — обратимы.
        assert!(
            crate::world::SpotParams::default()
                .dir()
                .abs_diff_eq(glam::vec3(0.0, -1.0, 0.0), 1e-5),
            "дефолтная ось — строго вниз"
        );
        let (yaw, pitch) = (30.0f32, -45.0f32);
        let back =
            crate::world::SpotParams::from_dir(crate::world::sun_dir_from_angles(yaw, pitch));
        assert!((back.yaw - yaw).abs() < 1e-3, "yaw обратим: {}", back.yaw);
        assert!(
            (back.pitch - pitch).abs() < 1e-3,
            "pitch обратим: {}",
            back.pitch
        );
    }

    /// Физика (этап 22): payload round-trip бит-в-бит; дефолтные поля не
    /// пишутся; demo-сцена без физики не тянет секцию settings.physics.
    #[test]
    fn physics_round_trip_and_defaults() {
        let _scene = scene_with_camera();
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
            friction: Some(0.75),
            restitution: Some(0.4),
            size: None,
            sensor: false,
            ..Default::default()
        });
        // Гравитация не по умолчанию — секция появляется.
        s.physics.gravity = [0.0, -3.0, 0.0];
        let text = s.to_ges_string(None).unwrap();
        assert!(
            text.contains("physics:"),
            "гравитация пишется при не-дефолте"
        );
        assert!(text.contains("body: dynamic") && text.contains("collider: sphere"));
        // 52b: не-дефолтные трение/упругость пишутся, дефолтные (None) — нет.
        assert!(text.contains("friction: 0.75") && text.contains("restitution: 0.4"));
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.objects[0].physics, s.objects[0].physics);
        assert_eq!(back.physics.gravity, [0.0, -3.0, 0.0]);
        // Повторная запись — бит-в-бит.
        assert_eq!(text, back.to_ges_string(None).unwrap());

        // 52b: физика без трения/упругости — поля в файл не пишутся, при
        // чтении None (дефолты движка).
        let mut s = scene_with_camera();
        s.objects[0].physics = Some(GesPhysics::default());
        let text = s.to_ges_string(None).unwrap();
        assert!(!text.contains("friction:"), "None-трение не пишется");
        assert!(!text.contains("restitution:"), "None-упругость не пишется");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        let p = back.objects[0].physics.unwrap();
        assert_eq!(p.friction, None, "трение = дефолт движка");
        assert_eq!(p.restitution, None, "упругость = дефолт движка");
    }

    /// Vehicle road presets and directional tire grip are fully serialized
    /// without changing old scenes or Jolt contact friction.
    #[test]
    fn vehicle_road_grip_round_trips_scene_physics() {
        use crate::scene::author::{body_to_physics, physics_to_body};
        let mut scene = scene_with_camera();
        scene.objects[0].physics = Some(GesPhysics {
            vehicle_surface: GesVehicleSurface::Ice,
            vehicle_grip_longitudinal: Some(0.10),
            vehicle_grip_lateral: Some(0.07),
            friction: Some(0.87),
            ..Default::default()
        });
        let yaml = scene.to_ges_string(None).unwrap();
        assert!(yaml.contains("vehicle_surface: ice"));
        assert!(yaml.contains("vehicle_grip_longitudinal: 0.1"));
        assert!(yaml.contains("vehicle_grip_lateral: 0.07"));
        let loaded = SceneData::from_ges_str(&yaml, &AssetRegistry::empty()).unwrap();
        assert_eq!(loaded.objects[0].physics, scene.objects[0].physics);
        let body = physics_to_body(loaded.objects[0].physics.unwrap());
        assert_eq!(body.vehicle_grip(0.87), (0.10, 0.07));
        assert_eq!(body.friction, Some(0.87));
        assert_eq!(body_to_physics(body), scene.objects[0].physics.unwrap());

        let mut legacy = scene_with_camera();
        legacy.objects[0].physics = Some(GesPhysics::default());
        let serialized = legacy.to_ges_string(None).unwrap();
        assert!(!serialized.contains("vehicle_surface:"));
        assert!(!serialized.contains("vehicle_grip_"));
    }

    /// Новые виды коллайдеров (цилиндр/конус/оболочка) и сенсор-триггер:
    /// payload round-trip бит-в-бит, skip-дефолты, паритет автор↔scene.
    #[test]
    fn physics_new_colliders_and_sensor_round_trip() {
        use crate::scene::author::{body_to_physics, physics_to_body};
        // Новые виды пишутся lowercase и возвращаются разбором.
        for (kind, name) in [
            (GesColliderKind::Cylinder, "cylinder"),
            (GesColliderKind::Cone, "cone"),
            (GesColliderKind::Hull, "hull"),
        ] {
            let mut s = scene_with_camera();
            s.objects[0].physics = Some(GesPhysics {
                body: GesBodyKind::Dynamic,
                collider: kind,
                size: Some([0.4, 0.6, 0.0]),
                sensor: true,
                ..Default::default()
            });
            let text = s.to_ges_string(None).unwrap();
            assert!(
                text.contains(&format!("collider: {name}")),
                "{name} в файле: {text}"
            );
            assert!(text.contains("sensor: true"), "сенсор пишется");
            assert!(text.contains("size:"), "размер пишется");
            let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
            assert_eq!(back.objects[0].physics, s.objects[0].physics);
            assert_eq!(text, back.to_ges_string(None).unwrap(), "бит-в-бит");
        }
        // sensor: false не пишется.
        let mut s = scene_with_camera();
        s.objects[0].physics = Some(GesPhysics::default());
        let text = s.to_ges_string(None).unwrap();
        assert!(!text.contains("sensor:"), "false-сенсор не пишется");
        // Паритет конверсий в обе стороны для всех видов.
        for kind in [
            GesColliderKind::Box,
            GesColliderKind::Sphere,
            GesColliderKind::Capsule,
            GesColliderKind::Cylinder,
            GesColliderKind::Cone,
            GesColliderKind::Hull,
            GesColliderKind::Mesh,
        ] {
            let g = GesPhysics {
                collider: kind,
                sensor: true,
                ..Default::default()
            };
            let b = physics_to_body(g);
            let g2 = body_to_physics(b);
            assert_eq!(g.collider, g2.collider, "{kind:?}: collider туда-обратно");
            assert_eq!(g.sensor, g2.sensor, "{kind:?}: sensor туда-обратно");
        }
    }

    /// Джойнты (52d): список пишется только непустым, round-trip бит-в-бит.
    #[test]
    fn joints_round_trip() {
        let mut s = scene_with_camera();
        s.physics.joints.push(GesJoint {
            a: 101,
            b: 102,
            kind: GesJointKind::Revolute,
            axis: [0.0, 0.0, 1.0],
            limits: Some([-1.0, 1.0]),
            anchor_a: [0.0; 3],
            anchor_b: [-1.0, 0.0, 0.0],
        });
        s.physics.joints.push(GesJoint {
            a: 103,
            b: 104,
            kind: GesJointKind::Fixed,
            axis: [0.0; 3],
            limits: None,
            anchor_a: [0.5, 0.0, 0.0],
            anchor_b: [-0.5, 0.0, 0.0],
        });
        let text = s.to_ges_string(None).unwrap();
        assert!(text.contains("joints:"), "список джойнтов в файле");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.physics.joints, s.physics.joints);
        assert_eq!(text, back.to_ges_string(None).unwrap());
        // Пустой список — секции нет.
        let s2 = scene_with_camera();
        assert!(
            !s2.to_ges_string(None).unwrap().contains("joints:"),
            "без джойнтов секции нет"
        );
    }

    /// Визуальный скрипт (23b): ссылка переживает .ges round-trip, патч
    /// ставит путь и снимает Null'ом.
    #[test]
    fn behavior_ref_round_trip_and_patch() {
        let mut s = scene_with_camera();
        s.objects[1].behavior_graph = vec!["behaviors/demo.geb".into()];
        let text = s.to_ges_string(None).unwrap();
        assert!(text.contains("behaviors/demo.geb"), "ссылка не записана");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        // asset_key без реестра нормализует путь под корень — обе формы
        // резолвятся resolve_asset_path при загрузке.
        let path = back.objects[1]
            .behavior_graph
            .first()
            .map(String::as_str)
            .unwrap_or_default();
        assert!(
            path.ends_with("behaviors/demo.geb"),
            "ссылка испорчена: {path}"
        );
        assert_eq!(text, back.to_ges_string(None).unwrap());
        // Без скрипта поле не пишется вовсе (каноническая компактность).
        // scene_with_camera() строится на demo() — у прыгуна граф снимаем.
        let mut plain_scene = scene_with_camera();
        for o in &mut plain_scene.objects {
            o.behavior_graph = Vec::new();
        }
        let plain = plain_scene.to_ges_string(None).unwrap();
        assert!(
            !plain.contains("behavior_graph:"),
            "пустой behavior_graph не пишется"
        );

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
        assert_eq!(
            s.objects[1].behavior_graph,
            vec!["behaviors/другой.geb".to_string()]
        );
        s.apply_patch(
            &GesPatch::Set {
                node: s.objects[1].id,
                prop: "behavior_graph".into(),
                value: Value::Null,
            },
            &AssetRegistry::empty(),
        );
        assert!(s.objects[1].behavior_graph.is_empty());
    }

    /// Параметры скрипта (34d): оверрайд переменных переживает round-trip,
    /// пустой не пишется; патч ставит мапу и снимает Null'ом.
    #[test]
    fn script_params_round_trip_and_patch() {
        use crate::behavior_graph::BgValue;
        let mut s = scene_with_camera();
        s.objects[1].behavior_graph = vec!["behaviors/pingpong.geb".into()];
        s.objects[1]
            .script_params
            .insert("distance".into(), BgValue::F32(3.5));
        s.objects[1]
            .script_params
            .insert("axis".into(), BgValue::Vec3([1.0, 0.0, 0.0]));
        let text = s.to_ges_string(None).unwrap();
        assert!(text.contains("script_params:"), "параметры не записаны");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(
            back.objects[1].script_params.get("distance"),
            Some(&BgValue::F32(3.5))
        );
        assert_eq!(
            back.objects[1].script_params.get("axis"),
            Some(&BgValue::Vec3([1.0, 0.0, 0.0]))
        );
        assert_eq!(text, back.to_ges_string(None).unwrap());
        // Без параметров ключ не пишется (даже со скриптом).
        let mut s2 = scene_with_camera();
        s2.objects[1].behavior_graph = vec!["behaviors/demo.geb".into()];
        let plain = s2.to_ges_string(None).unwrap();
        assert!(
            !plain.contains("script_params:"),
            "пустой script_params пишется"
        );

        // Патч: мапа ставится, Null снимает.
        let value: serde_yaml_ng::Value =
            serde_yaml_ng::from_str("{speed: 2.0}").expect("yaml params");
        s.apply_patch(
            &GesPatch::Set {
                node: s.objects[1].id,
                prop: "script_params".into(),
                value,
            },
            &AssetRegistry::empty(),
        );
        assert_eq!(
            s.objects[1].script_params.get("speed"),
            Some(&BgValue::F32(2.0))
        );
        s.apply_patch(
            &GesPatch::Set {
                node: s.objects[1].id,
                prop: "script_params".into(),
                value: Value::Null,
            },
            &AssetRegistry::empty(),
        );
        assert!(s.objects[1].script_params.is_empty(), "Null снял оверрайд");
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
        assert!(!SceneData::demo()
            .to_ges_string(None)
            .unwrap()
            .contains("enabled:"));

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
        s.fog.density = 0.012;
        s.exposure = 1.6;
        let text = s.to_ges_string(None).unwrap();
        assert!(text.contains("density: 0.012"), "туман в settings");
        assert!(text.contains("exposure: 1.6"), "экспозиция в settings");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert!((back.fog.density - 0.012).abs() < 1e-6);
        assert!((back.exposure - 1.6).abs() < 1e-6);
        // Дефолты — ключей нет.
        let text2 = SceneData::demo().to_ges_string(None).unwrap();
        assert!(!text2.contains("fog:") && !text2.contains("exposure:"));
        // Мир и кадр подхватывают.
        let world = World::from_scene(&back);
        assert!((world.fog.density - 0.012).abs() < 1e-6);
        assert!((world.exposure - 1.6).abs() < 1e-6);
        let snap = world.extract(1.0, 50.0, 0.1, 100.0);
        assert!((snap.exposure - 1.6).abs() < 1e-6);
        assert!((snap.fog.density - 0.012).abs() < 1e-6);
    }

    /// Ленты тумана «река/слой» + шум/ветер/спад: нестандартные едут в
    /// settings и обратно (кап рендера MAX_FOG_BANDS мир режет сам),
    /// дефолтные значения ключей не пишут, снапшот кадра подхватывает.
    #[test]
    fn fog_bands_round_trip_and_skip() {
        use crate::scene::defs::{FogBandKind, SceneFogBand};
        let mut s = SceneData::demo();
        s.fog.height_falloff = 0.35;
        s.fog.wind = [1.5, -0.5];
        s.fog.noise_scale = 2.0;
        s.fog.noise_strength = 0.6;
        s.fog.noise = Some("textures/noise.png".to_string());
        s.fog.bands = vec![
            SceneFogBand {
                kind: FogBandKind::River,
                density: 0.05,
                level: 0.5,
                softness: 2.0,
            },
            SceneFogBand {
                kind: FogBandKind::Layer,
                density: 0.1,
                level: 3.0,
                softness: 1.5,
            },
        ];
        let text = s.to_ges_string(None).unwrap();
        assert!(text.contains("height_falloff: 0.35"), "спад в settings");
        assert!(text.contains("kind: river"), "лента реки в settings");
        assert!(text.contains("kind: layer"), "лента слоя в settings");
        assert!(text.contains("noise: textures/noise.png"), "шум в settings");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.fog, s.fog);
        // Повторная запись детерминирована.
        assert_eq!(text, back.to_ges_string(None).unwrap());
        // Дефолты (demo) — ключей тумана нет вовсе.
        let plain = SceneData::demo().to_ges_string(None).unwrap();
        assert!(!plain.contains("fog:"), "дефолтный туман не пишется");
        // Снапшот кадра подхватывает ленты и параметры.
        let world = World::from_scene(&back);
        assert_eq!(world.fog.bands.len(), 1);
        assert!(back
            .warnings
            .iter()
            .any(|w| w.contains("River") && w.contains("Above Surface")));
        let snap = world.extract(1.0, 50.0, 0.1, 100.0);
        assert_eq!(snap.fog.bands.len(), 1);
        assert_eq!(
            snap.fog.bands[0].kind,
            graphon_render::snapshot::FogBandKind::Layer
        );
        assert_eq!(SceneData::from_world(&world).fog.bands, s.fog.bands);
        assert!((snap.fog.height_falloff - 0.35).abs() < 1e-6);
        // Шум: пиксели не декодируются без файла, но rel-путь миром хранится.
        assert!(
            world.fog_noise.is_none()
                || world.fog_noise.as_ref().unwrap().rel.ends_with("noise.png")
        );
    }

    /// Карта высот (лента «рельеф» + маска реки): rel-путь, трансформ
    /// покрытия и лента вида terrain едут в settings и обратно; дефолты
    /// ключей не пишут; снапшот подхватывает трансформ.
    #[test]
    fn fog_heightmap_round_trip_and_skip() {
        use crate::scene::defs::{FogBandKind, SceneFogBand};
        let mut s = SceneData::demo();
        s.fog.heightmap = Some("textures/hm.png".to_string());
        s.fog.heightmap_offset = [-12.0, -6.0];
        s.fog.heightmap_size = [24.0, 12.0];
        s.fog.heightmap_height = 10.0;
        s.fog.bands = vec![SceneFogBand {
            kind: FogBandKind::Terrain,
            density: 0.15,
            level: 0.0,
            softness: 2.0,
        }];
        let text = s.to_ges_string(None).unwrap();
        assert!(
            text.contains("heightmap: textures/hm.png"),
            "карта в settings"
        );
        assert!(text.contains("kind: terrain"), "лента рельефа в settings");
        assert!(text.contains("heightmap_height: 10"), "высота рельефа");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.fog, s.fog);
        assert_eq!(text, back.to_ges_string(None).unwrap());
        // Дефолтные значения не пишутся (демо без тумана).
        let plain = SceneData::demo().to_ges_string(None).unwrap();
        assert!(!plain.contains("heightmap"), "дефолтная карта не пишется");
        // Мир и снапшот подхватывают трансформ и ленту.
        let world = World::from_scene(&back);
        assert!(world.extract(1.0, 50.0, 0.1, 100.0).fog.bands.is_empty());
        assert_eq!(SceneData::from_world(&world).fog, s.fog);
        assert!(back
            .warnings
            .iter()
            .any(|w| w.contains("Terrain") && w.contains("heightmap")));
    }

    #[test]
    fn fog_unassigned_heightmap_metadata_is_not_a_migration_warning() {
        for path in [None, Some(String::new()), Some("  ".to_owned())] {
            let mut s = SceneData::demo();
            s.fog.global_enabled = Some(true);
            s.fog.density = 0.02;
            s.fog.heightmap = path;
            // Old test_terrain scenes retain this scale even without a map.
            s.fog.heightmap_height = 43.5;
            s.fog.heightmap_offset = [-12.0, -6.0];
            s.fog.heightmap_size = [24.0, 12.0];
            let text = s.to_ges_string(None).unwrap();
            let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
            assert_eq!(back.fog, s.fog, "legacy metadata must survive loading");
            assert!(
                !back.warnings.iter().any(|w| w.contains("fog heightmap")),
                "unassigned heightmap warned: {:?}",
                back.warnings
            );
            let world = World::from_scene(&back);
            assert!(world.fog_migration_warning.is_none());
            assert!(world.fog_enabled);
            let snap = world.extract(1.0, 50.0, 0.1, 100.0);
            assert_eq!(snap.fog.density, s.fog.density);
            assert!(snap.fog.bands.is_empty());
            assert_eq!(SceneData::from_world(&world).fog, s.fog);
        }
    }

    #[test]
    fn fog_assigned_heightmap_still_warns_without_legacy_bands() {
        let mut s = SceneData::demo();
        s.fog.heightmap = Some("textures/legacy_heightmap.png".to_owned());
        let back =
            SceneData::from_ges_str(&s.to_ges_string(None).unwrap(), &AssetRegistry::empty())
                .unwrap();
        assert_eq!(back.fog, s.fog);
        assert!(back
            .warnings
            .iter()
            .any(|w| w.contains("fog heightmap") && w.contains("Above Surface")));
        let world = World::from_scene(&back);
        assert!(world
            .fog_migration_warning
            .as_deref()
            .is_some_and(|w| w.contains("fog heightmap")));
    }

    #[test]
    fn fog_baked_scene_round_trip_keeps_identity_rules_and_source_transforms() {
        let reg = AssetRegistry::empty();
        let mut scene = SceneData::demo();
        let v = &mut scene.fog_volumes[0];
        v.scale = [1.0, 1.5, 2.0];
        v.rot_y = 0.45;
        v.medium.mode = FogMediumMode::BakedVolume;
        v.medium.bake = FogBakeSettings {
            resolution: [128, 32, 128],
            format: FogBakeFormat::R16Float,
            baked_uid: 0x1234,
            baked_fingerprint: 0xabcdef,
            rules: vec![FogBakeRule {
                tags: vec!["Water".into(), "Water.Pool".into()],
                include_children: true,
                mode: FogRuleMode::BelowSurface,
                offset: 0.5,
                operation: FogRuleOp::Exclude,
                priority: 30,
                ..Default::default()
            }],
        };
        let v = v.clone();
        let wire = scene.to_ges_string(None).unwrap();
        assert!(!wire.contains("heightmap_") && !wire.contains("density_data"));
        let saved = SceneData::from_ges_str(&wire, &reg).unwrap();
        assert_eq!(saved.fog_volumes.iter().find(|f| f.id == v.id), Some(&v));
        let world = World::from_scene_in(&saved, &reg);
        let back = SceneData::from_world(&world);
        let node = back.fog_volumes.iter().find(|f| f.id == v.id).unwrap();
        assert_eq!(node.medium, v.medium);
        assert!(Vec3::from_array(node.scale).abs_diff_eq(Vec3::from_array(v.scale), 1e-5));
        assert!(
            world.extract(1.0, 50.0, 0.1, 100.).fog_media.is_empty(),
            "a missing UID must never silently become homogeneous box fog"
        );
    }

    #[test]
    fn fog_global_migrates_from_flat_legacy_key_but_nested_setting_wins() {
        let reg = AssetRegistry::empty();
        let s = SceneData::demo().to_ges_string(None).unwrap();
        let old = s.replacen("settings:", "settings:\n  fog_enabled: false", 1);
        let old = SceneData::from_ges_str(&old, &reg).unwrap();
        assert_eq!(old.fog.global_enabled, Some(false));
        assert!(old.fog.local_enabled);
        let new=s.replacen("settings:", "settings:\n  fog_enabled: false\n  fog: { global_enabled: true, local_enabled: false }",1);
        let scene = SceneData::from_ges_str(&new, &reg).unwrap();
        assert_eq!(scene.fog.global_enabled, Some(true));
        assert!(!scene.fog.local_enabled);
        let wire = scene.to_ges_string(None).unwrap();
        assert!(!wire.contains("fog_enabled:"));
        assert!(!wire.contains("heightmap"));
    }

    /// SSAO узла «Мир» (как SSAO Godot WorldEnvironment): нестандартные
    /// настройки едут в settings и обратно, дефолт ключа не пишет (demo.ges
    /// байт-в-байт), мир и снапшот кадра подхватывают.
    #[test]
    fn ssao_round_trip() {
        let mut s = SceneData::demo();
        s.ssao = SsaoSettings {
            enabled: false,
            radius: 1.25,
            intensity: 6.0,
            power: 3.0,
        };
        let text = s.to_ges_string(None).unwrap();
        assert!(text.contains("ssao:"), "секция SSAO в settings");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.ssao, s.ssao);
        // Дефолт — ключа нет (старые .ges грузятся с прежним видом).
        assert!(!SceneData::demo()
            .to_ges_string(None)
            .unwrap()
            .contains("ssao:"));
        // Мир и кадр подхватывают.
        let world = World::from_scene(&back);
        assert_eq!(world.ssao, s.ssao);
        assert_eq!(world.extract(1.0, 50.0, 0.1, 100.0).ssao, s.ssao);
    }

    /// Тени узла «Мир» (аналог Shadows Unity): нестандартные настройки
    /// едут в settings и обратно, дефолт ключа не пишет (старые .ges
    /// грузятся с прежним видом), мир и снапшот кадра подхватывают.
    /// Сплиты сериализуются массивом YAML — проверяем и их.
    #[test]
    fn shadows_round_trip() {
        let mut s = SceneData::demo();
        s.shadows = ShadowSettings {
            max_distance: 350.0,
            near_pad: 24.0,
            cascades: 3,
            splits: [25.0, 120.0, 230.0],
            cascade_size: 4096,
            depth_bias: 1.2,
            normal_bias: 2.5,
            soft_shadows: false,
            blur_enabled: true,
            blur_radius: 4.0,
            dithering: graphon_render::snapshot::DitheringSettings {
                complementary_alpha: true,
                camera_two_frame: true,
                atrous_iterations: 5,
                ..Default::default()
            },
            denoiser: graphon_render::snapshot::ShadowDenoiserSettings {
                enabled: true,
                max_history: 16,
                ..Default::default()
            },
            contact: graphon_render::snapshot::ContactShadowSettings {
                enabled: true,
                ray_length: 0.75,
                max_steps: 48,
                ..Default::default()
            },
        };
        s.shadows.contact.local_overrides[0] = graphon_render::snapshot::ContactLightOverride {
            id: 42,
            strength: 0.5,
            length_scale: 2.0,
        };
        let text = s.to_ges_string(None).unwrap();
        assert!(
            text.lines().any(|l| l.trim_start().starts_with("shadows:")),
            "секция теней в settings: {text}"
        );
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.shadows, s.shadows);
        // Дефолт — ключа нет (старые .ges грузятся с прежним видом).
        assert!(!SceneData::demo()
            .to_ges_string(None)
            .unwrap()
            .contains("shadows:"));
        // Мир и кадр подхватывают; снапшот возвращает validated()-копию —
        // исходник теста монотонен, расхождения нет.
        let world = World::from_scene(&back);
        assert_eq!(world.shadows, s.shadows);
        assert_eq!(world.extract(1.0, 50.0, 0.1, 100.0).shadows, s.shadows);
    }

    /// Граница доверия теневых настроек: мусорные значения клампит
    /// validated() (бывшие клампы render_prefs — тени переехали в .ges).
    #[test]
    fn shadows_validation_clamps_garbage() {
        let garbage = ShadowSettings {
            max_distance: f32::NAN,
            near_pad: f32::NAN,
            cascades: 9,
            splits: [f32::NAN, 10.0, 5.0], // нарушен порядок s1>s2
            cascade_size: 100000,
            depth_bias: f32::NAN,
            normal_bias: -1.0,
            soft_shadows: true,
            blur_enabled: true,
            blur_radius: f32::NAN,
            denoiser: Default::default(),
            dithering: Default::default(),
            contact: Default::default(),
        };
        let v = garbage.validated();
        assert_eq!(
            v.cascades,
            graphon_render::draw_list::SHADOW_CASCADES as u32
        );
        assert!(v.max_distance.is_finite() && v.max_distance >= 1.0);
        assert!(v.splits[0] < v.splits[1] && v.splits[1] < v.splits[2]);
        assert!(v.splits[2] <= v.max_distance);
        assert_eq!(v.cascade_size, graphon_render::snapshot::SHADOW_CASCADE_MAX);
        assert!(v.depth_bias.is_finite() && v.normal_bias >= 0.0);
        assert_eq!(v.blur_radius, 2.0);
        // near_pad: NaN → дефолт ручки, живые значения клампятся 0..=256.
        assert_eq!(
            v.near_pad,
            graphon_render::snapshot::DEFAULT_SHADOW_NEAR_PAD
        );
        let clamped = ShadowSettings {
            near_pad: 1000.0,
            ..ShadowSettings::default()
        }
        .validated();
        assert_eq!(clamped.near_pad, 256.0);
        // split_distances: первые cascades−1 сплита + max_distance.
        let d = v.split_distances();
        assert_eq!(d.len(), v.cascades as usize);
        assert!((d[3] - v.max_distance).abs() < 1e-4);
    }

    /// Разрешение карты снапится к БЛИЖАЙШЕЙ степени двойки (лог-слайдер
    /// даёт промежуточные значения; округление только вверх застревало
    /// на максимуме).
    #[test]
    fn cascade_size_snaps_to_nearest_power_of_two() {
        for (raw, want) in [
            (128, 128),
            (200, 256),
            (3000, 2048),
            (4000, 4096),
            (8192, 4096),
        ] {
            let s = ShadowSettings {
                cascade_size: raw,
                ..ShadowSettings::default()
            };
            assert_eq!(s.validated().cascade_size, want, "raw = {raw}");
        }
    }

    /// Сплиты АБСОЛЮТНЫ (отвязка от размера сцены): одни и те же ручные 7 м
    /// дают одинаковый каскад 0 на сценах с разной max_distance (250 и 85 —
    /// как test_sponza.ges и test_terrain.ges), far кадра двигает только
    /// последнюю границу.
    #[test]
    fn splits_absolute_across_scenes() {
        let hand = [7.0, 19.0, 20.0];
        let sponza = ShadowSettings {
            max_distance: 250.0,
            splits: hand,
            ..ShadowSettings::default()
        }
        .validated();
        let terrain = ShadowSettings {
            max_distance: 85.0,
            splits: hand,
            ..ShadowSettings::default()
        }
        .validated();
        let d_sponza = sponza.split_distances_for(80.0);
        let d_terrain = terrain.split_distances_for(80.0);
        // Ближние границы совпадают байт-в-байт — каскады не зависят от
        // max_distance сцены.
        assert_eq!(d_sponza[0], d_terrain[0], "{d_sponza:?} vs {d_terrain:?}");
        assert_eq!(d_sponza[1], d_terrain[1]);
        assert_eq!(d_sponza[2], d_terrain[2]);
        assert!(
            (d_sponza[0] - 7.0).abs() < 1e-4,
            "7 м исказились: {d_sponza:?}"
        );
        // Последняя граница = min(max_distance, far).
        assert!((d_sponza[3] - 80.0).abs() < 1e-4, "{d_sponza:?}");
        assert!((d_terrain[3] - 80.0).abs() < 1e-4, "{d_terrain:?}");
    }

    /// serde-дефолт near_pad: старый .ges с блоком shadows БЕЗ поля
    /// грузится с константным дефолтом РУЧКИ, а не с 0 —
    /// `#[serde(default)]` на поле f32 давал f32::default() = 0
    /// (регресс 11-09).
    #[test]
    fn old_scene_without_near_pad_loads_default() {
        let mut s = SceneData::demo();
        s.shadows = ShadowSettings {
            max_distance: 350.0,
            near_pad: 24.0,
            ..ShadowSettings::default()
        };
        let text = s.to_ges_string(None).unwrap();
        // Вырезаем строку near_pad — имитация старого .ges.
        let old: String = text
            .lines()
            .filter(|l| !l.trim_start().starts_with("near_pad:"))
            .collect::<Vec<_>>()
            .join("\n");
        let back = SceneData::from_ges_str(&old, &AssetRegistry::empty()).unwrap();
        assert_eq!(
            back.shadows.near_pad,
            graphon_render::snapshot::DEFAULT_SHADOW_NEAR_PAD
        );
    }

    /// SAO узла «Мир» (второй AO, порт GShade AO_SAO): нестандартные
    /// настройки едут в settings и обратно, дефолт ключа не пишет, мир
    /// и снапшот кадра подхватывают.
    #[test]
    fn sao_round_trip() {
        let mut s = SceneData::demo();
        s.sao = SaoSettings {
            enabled: true,
            radius: 0.75,
            bias: 0.15,
            intensity: 3.5,
        };
        let text = s.to_ges_string(None).unwrap();
        // «sao:» — подстрока «ssao:», ищем ключ по началу строки.
        assert!(
            text.lines().any(|l| l.trim_start().starts_with("sao:")),
            "секция SAO в settings: {text}"
        );
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.sao, s.sao);
        // Дефолт (выключен) — ключа нет (старые .ges грузятся без SAO).
        assert!(!SceneData::demo()
            .to_ges_string(None)
            .unwrap()
            .lines()
            .any(|l| l.trim_start().starts_with("sao:")));
        // Мир и кадр подхватывают.
        let world = World::from_scene(&back);
        assert_eq!(world.sao, s.sao);
        assert_eq!(world.extract(1.0, 50.0, 0.1, 100.0).sao, s.sao);
    }

    /// Мультивольюмы APV (этап 2): записи с нестандартным бейком едут в
    /// settings.probe_volumes и обратно, дефолт бейка ключа не пишет
    /// (demo.ges байт-в-байт), мир подхватывает. Легаси-поля этапа 1
    /// (settings.probe_volume/probe_volume_rel/probe_bake) мигрируют в
    /// список одной записью.
    #[test]
    fn probe_bake_round_trip() {
        let mut s = SceneData::demo();
        s.probe_volumes.push(crate::scene::SceneProbeVolumeEntry {
            name: "Терраин".to_string(),
            volume: crate::scene::SceneProbeVolume::default(),
            bake: crate::probes::ProbeBakeConfig {
                rays_per_probe: 256,
                bounce: false,
                adaptive: false,
            },
            rel: None,
            density: 1.0,
            density_boxes: vec![crate::scene::ProbeDensityBox {
                min: [-2.0, 0.0, -2.0],
                max: [2.0, 2.0, 2.0],
                mul: 2.0,
            }],
        });
        let text = s.to_ges_string(None).unwrap();
        assert!(
            text.contains("probe_volumes:"),
            "список вольюмов в settings"
        );
        // Дефолтная плотность (1.0) в .ges не пишется, боксы — пишутся.
        assert!(!text.contains("density:"), "дефолт плотности не пишется");
        assert!(
            text.contains("density_boxes:"),
            "боксы плотности пишутся: {text}"
        );
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.probe_volumes, s.probe_volumes);
        // Дефолт бейка — ключа нет (старые .ges грузятся с прежними).
        assert!(!SceneData::demo()
            .to_ges_string(None)
            .unwrap()
            .contains("probe_volumes:"));
        // Мир подхватывает (геометрия + бейк по записи).
        let world = World::from_scene(&back);
        assert_eq!(world.probe_volumes.len(), 1);
        assert_eq!(world.probe_volumes[0].bake, s.probe_volumes[0].bake);
    }

    /// Легаси-.ges этапа 1 (settings.probe_volume/probe_volume_rel/
    /// probe_bake): from_ges мигрирует их в probe_volumes одной записью,
    /// to_ges пишет только новый список (легаси-ключи не появляются).
    #[test]
    fn probe_volumes_legacy_migration() {
        let mut doc = SceneData::demo().to_ges(None);
        doc.settings.probe_volume = Some(crate::scene::SceneProbeVolume::default());
        doc.settings.probe_volume_rel = Some("probes/legacy.gepv".to_string());
        doc.settings.probe_bake = crate::probes::ProbeBakeConfig {
            rays_per_probe: 64,
            bounce: false,
            adaptive: false,
        };
        let text = serde_yaml_ng::to_string(&doc).unwrap();
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.probe_volumes.len(), 1);
        assert_eq!(
            back.probe_volumes[0].volume,
            crate::scene::SceneProbeVolume::default()
        );
        assert_eq!(
            back.probe_volumes[0].rel.as_deref(),
            Some("probes/legacy.gepv")
        );
        assert_eq!(
            back.probe_volumes[0].bake,
            crate::probes::ProbeBakeConfig {
                rays_per_probe: 64,
                bounce: false,
                adaptive: false,
            }
        );
        // Обратная запись — только новый ключ.
        let out = back.to_ges_string(None).unwrap();
        assert!(out.contains("probe_volumes:"));
        assert!(!out.contains("probe_volume_rel:"));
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
        s.objects[0].material.shader = Some("assets/shader_graphs/vignette.gsg".to_string());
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

    /// Локальный пост: нода kind: post_volume — round-trip всех полей
    /// (включая sparse-оверрайды и родителя) и дефолты не пишутся.
    #[test]
    fn post_volume_round_trip() {
        use graphon_render::shader_graph::SgParamValue;
        let mut s = SceneData::demo();
        let host_id = s.objects[0].id;
        s.post_volumes.push(crate::scene::ScenePostVolume {
            shape: Default::default(),
            profile: Default::default(),
            tags: Vec::new(),
            id: 900,
            name: "тепло".into(),
            parent: Some(host_id),
            pos: [1.0, 2.0, 3.0],
            rot_x: 0.0,
            rot_y: 0.5,
            rot_z: 0.0,
            scale: [8.0, 4.0, 8.0],
            unbound: false,
            priority: 5.0,
            blend_radius: 3.0,
            blend_weight: 0.8,
            settings: {
                let mut m = std::collections::BTreeMap::new();
                m.insert("bloom_intensity".to_string(), SgParamValue::Scalar(0.7));
                m.insert(
                    "vignette_color".to_string(),
                    SgParamValue::Vec3([0.3, 0.1, 0.0]),
                );
                m
            },
        });
        let text = s.to_ges_string(None).unwrap();
        assert!(text.contains("kind: post_volume"), "вид в файле");
        assert!(text.contains("blend_weight: 0.8"), "недефолт пишется");
        assert!(!text.contains("unbound:"), "дефолт false не пишется");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.post_volumes.len(), 1);
        let v = &back.post_volumes[0];
        assert_eq!(v.id, 900);
        assert_eq!(v.name, "тепло");
        assert_eq!(v.parent, Some(host_id), "лист под хозяином");
        assert_eq!(v.scale, [8.0, 4.0, 8.0]);
        assert!((v.priority - 5.0).abs() < 1e-6);
        assert!((v.blend_radius - 3.0).abs() < 1e-6);
        assert!((v.blend_weight - 0.8).abs() < 1e-6);
        assert_eq!(v.settings.len(), 2, "оверрайды доехали");
        // unbound тоже переживает файл.
        let mut s2 = SceneData::demo();
        s2.post_volumes.push(crate::scene::ScenePostVolume {
            shape: Default::default(),
            profile: Default::default(),
            tags: Vec::new(),
            id: 901,
            name: "глобальный".into(),
            parent: None,
            pos: [0.0; 3],
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [1.0; 3],
            unbound: true,
            priority: 0.0,
            blend_radius: 2.0,
            blend_weight: 1.0,
            settings: std::collections::BTreeMap::new(),
        });
        let text2 = s2.to_ges_string(None).unwrap();
        assert!(text2.contains("unbound: true"));
        let back2 = SceneData::from_ges_str(&text2, &AssetRegistry::empty()).unwrap();
        assert!(back2.post_volumes[0].unbound);
    }

    /// Патч physics — атомарный блок: set меняет целиком, Null снимает.
    #[test]
    fn physics_patch_set_and_clear() {
        let mut s = SceneData::demo();
        let yaml = "body: dynamic\ncollider: capsule\nmass: 4.0";
        let value: serde_yaml_ng::Value = serde_yaml_ng::from_str(yaml).expect("yaml физики");
        s.apply_patch(
            &GesPatch::Set {
                node: 1,
                prop: "physics".into(),
                value,
            },
            &AssetRegistry::empty(),
        );
        let p = s.objects[0].physics.expect("физика назначена");
        assert_eq!(p.body, GesBodyKind::Dynamic);
        assert_eq!(p.collider, GesColliderKind::Capsule);
        assert_eq!(p.mass, 4.0);
        // Null снимает.
        s.apply_patch(
            &GesPatch::Set {
                node: 1,
                prop: "physics".into(),
                value: Value::Null,
            },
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

    /// Golden (R5): YAML-вывод to_ges для сцены со всеми типами корневых
    /// нод — байт-в-байт против эталона. Формат .ges — внешняя поверхность
    /// (git-диффы сцен, совместимость версий): любой рефакторинг писателя
    /// обязан оставить файл идентичным. GRAPHON_BLESS=1 — перезаписать
    /// эталон (формат менялся намеренно, см. zz_bless у WGSL).
    #[test]
    fn to_ges_all_kinds_golden() {
        let text = scene_all_kinds().to_ges_string(None).unwrap();
        let path = "tests/golden/all_kinds.ges";
        if std::env::var_os("GRAPHON_BLESS").is_some() {
            std::fs::write(path, &text).expect("bless all_kinds.ges");
            return;
        }
        assert_eq!(text, include_str!("../tests/golden/all_kinds.ges"));
    }

    /// Демо-сцена переживает round-trip GES → строка → GES без изменений.
    #[test]
    fn demo_round_trips_through_ges() {
        let demo = SceneData::demo();
        let text = demo.to_ges_string(None).unwrap();
        assert_eq!(
            SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap(),
            demo
        );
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
        let expected = SceneData::demo()
            .to_ges_string(None)
            .unwrap_or_else(|e| panic!("{e}"));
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
        assert_eq!(
            scene.objects[0].material.albedo, [1.0; 3],
            "albedo — дефолт белый"
        );
        assert_eq!(scene.objects[0].material.roughness, 0.5);
        assert_eq!(scene.lights[0].intensity, 3.0);
        assert_eq!(scene.lights[0].color, [1.0; 3]);
        assert_eq!(scene.decals[0].diameter, 2.5);
        assert_eq!(scene.decals[0].roughness, 0.5);
    }

    /// Стартовые слои анимации (этап 31c): round-trip через .ges; дефолты
    /// слоя (speed 1, looping true, fade 0.5) не пишутся.
    #[test]
    fn animation_layers_round_trip_through_ges() {
        let src = r"
scene: { version: 1, name: 'анимация' }
settings:
  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }
  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }
  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }
nodes:
  - id: 5
    name: Лис
    mesh:
      source: { path: procedural:cube }
    animation:
      layers:
        - { clip: Run, speed: 1.25, looping: false, fade: 0.25 }
        - { clip: Wave }
";
        let scene = SceneData::from_ges_str(src, &AssetRegistry::empty()).unwrap();
        let anim = scene.objects[0]
            .animation
            .as_ref()
            .expect("анимация прочитана");
        assert_eq!(anim.layers.len(), 2);
        assert_eq!(anim.layers[0].clip, "Run");
        assert!((anim.layers[0].speed - 1.25).abs() < 1e-6);
        assert!(!anim.layers[0].looping);
        assert!((anim.layers[0].fade - 0.25).abs() < 1e-6);
        // Второй слой — все дефолты.
        assert_eq!(anim.layers[1].clip, "Wave");
        assert!(anim.layers[1].looping);
        assert!((anim.layers[1].fade - 0.5).abs() < 1e-6);

        // Round-trip: текст туда-обратно сохраняет оба слоя.
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("animation:"), "анимация пишется");
        assert!(text.contains("clip: Run"), "не-дефолтный слой полный");
        assert!(text.contains("clip: Wave"), "дефолтный слой — только клип");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.objects[0].animation, scene.objects[0].animation);

        // Без анимации поле не пишется (канон demo.ges не меняется).
        let plain = SceneData::demo().to_ges_string(None).unwrap();
        assert!(!plain.contains("animation"), "demo.ges без нового ключа");
    }

    /// nStartBone (51c): bone читается, пишется только не-None; старая
    /// сцена без поля — None и round-trip текст не меняет (бит-в-бит).
    #[test]
    fn anim_layer_bone_field_compat() {
        let src = r"
scene: { version: 1, name: 'кости слоёв' }
settings:
  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }
  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }
  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }
nodes:
  - id: 5
    name: Лис
    mesh:
      source: { path: procedural:cube }
    animation:
      layers:
        - { clip: Run, bone: Tip }
        - { clip: Wave }
";
        let scene = SceneData::from_ges_str(src, &AssetRegistry::empty()).unwrap();
        let anim = scene.objects[0]
            .animation
            .as_ref()
            .expect("анимация прочитана");
        assert_eq!(anim.layers[0].bone.as_deref(), Some("Tip"));
        assert_eq!(anim.layers[1].bone, None, "нет поля — None");

        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("bone: Tip"), "не-None кость пишется");
        assert!(!text.contains("{ clip: Wave,"), "None не пишет ключ");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.objects[0].animation, scene.objects[0].animation);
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
            scene
                .warnings
                .iter()
                .any(|w| w.contains("не найден в реестре")),
            "{:?}",
            scene.warnings
        );
        assert!(
            scene
                .warnings
                .iter()
                .any(|w| w.contains("дублирующийся id")),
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

    /// .gsg-ассет custom_lambert — это пресет new_custom_lighting:
    /// рукописный YAML канонизируется в ту же сериализацию, расхождение
    /// графа ассета с кодом пресета ловится здесь.
    #[test]
    fn custom_lambert_asset_matches_preset() {
        let path = repo_scenes_dir()
            .ancestors()
            .nth(2)
            .unwrap()
            .join("assets/shader_graphs/custom_lambert.gsg");
        let text = fs::read_to_string(path).unwrap();
        let from_file = graphon_render::ShaderGraph::from_gsg_str(&text).unwrap();
        assert_eq!(
            from_file.to_gsg_string().unwrap(),
            graphon_render::ShaderGraph::new_custom_lighting("custom_lambert")
                .to_gsg_string()
                .unwrap(),
            "assets/shader_graphs/custom_lambert.gsg разошёлся с пресетом new_custom_lighting"
        );
    }

    /// P0 integration scene must retain every independently testable
    /// geometry class after .ges deserialization. No assets are synthesized
    /// inside the renderer and no hidden scene hardcoding is required.
    #[test]
    fn forward_p0_integration_scene_has_all_base_and_glass_classes() {
        let path = repo_scenes_dir().join("forward_p0_integration.ges");
        let assets = path.parent().unwrap().parent().unwrap();
        let registry = AssetRegistry::scan(assets);
        let scene = SceneData::load(path.to_str().unwrap(), &registry)
            .expect("P0 Forward integration scene");
        assert!(
            scene
                .objects
                .iter()
                .any(|object| { !object.transparent && object.material.forward }),
            "missing opaque Forward raster coverage",
        );
        assert!(
            scene
                .objects
                .iter()
                .any(|object| { !object.transparent && !object.material.forward }),
            "missing Deferred opaque geometry",
        );
        assert!(
            scene
                .objects
                .iter()
                .any(|object| { object.transparent && object.material.transmission > 0.0 }),
            "missing physically refractive geometry",
        );
        assert!(
            scene
                .objects
                .iter()
                .any(|object| object.transparent && object.material.shader.is_some()),
            "missing Shader Graph transparent geometry",
        );
        assert!(
            scene
                .objects
                .iter()
                .any(|object| { object.material.forward && object.material.alpha_hashed }),
            "missing Forward hashed-alpha coverage",
        );
        assert!(
            scene
                .objects
                .iter()
                .any(|object| object.material.emissive > 0.0),
            "missing SSR/GI emitter",
        );
        assert!(
            scene.objects.iter().any(|object| {
                object.animation.is_some()
                    && object.material.forward
                    && object
                        .surfaces
                        .iter()
                        .all(|surface| surface.material.forward)
            }),
            "missing skinned animation with Forward material on every surface",
        );
        assert!(
            scene
                .objects
                .iter()
                .any(|object| { object.transparent && object.material.tess.is_some() }),
            "missing transparent tessellated geometry",
        );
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
                push_ref(out, &particles.normal_texture);
                push_ref(out, &particles.flow_texture);
                push_ref(out, &particles.distortion_texture);
                push_ref(out, &particles.material);
            }
            if let Some(instance) = &node.instance {
                out.push(instance.source.clone());
            }
            for r in &node.behavior_graph {
                push_ref(out, &Some(r.clone()));
            }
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
                        registered_base, rel,
                        "{name}: uid {} ведёт на {}, в файле записан {}",
                        r.uid, registered_base, rel
                    );
                }
            }
        }
    }

    /// Капы рендера валидируются при загрузке.
    #[test]
    fn validate_enforces_render_caps() {
        let mut scene = SceneData::demo();
        scene.objects = (0..30_000)
            .map(|i| SceneObject {
                component_metadata: Default::default(),
                gameplay: Default::default(),
                nav_source: false,
                sound_surfaces: Default::default(),
                footsteps: None,
                interactable: None,
                grass: None,
                scatter: None,
                lod_override: None,
                refl_probes: String::new(),
                refl_probe_anchor: None,
                id: 1000 + i as u64,
                name: format!("Камень {i}"),
                mesh: "cube".to_string(),
                physics: None,
                ragdoll: false,
                script_params: std::collections::BTreeMap::new(),
                behavior_graph: Vec::new(),
                enabled: true,
                tags: Vec::new(),
                animation: None,
                animation_nla: None,
                animation_machine: None,
                skeleton: None,
                pos: [0.0; 3],
                rot_x: 0.0,
                rot_y: 0.0,
                rot_z: 0.0,
                scale: [1.0; 3],
                material: SceneMaterial {
                    sg_params: BTreeMap::new(),
                    params: BTreeMap::new(),
                    material: None,
                    alpha_cutoff: 0.0,
                    forward: false,
                    alpha_hashed: false,
                    fade_distance: 0.0,
                    albedo: [0.5; 3],
                    roughness: 1.0,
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
                },
                transparent: false,
                cast_shadows: true,
                parent: None,
                surfaces: Vec::new(),
                layer: 0,

                canvas: None,
            })
            .collect();
        assert!(
            scene.validate().is_ok(),
            "30k объектов не должны отклоняться валидатором"
        );

        scene.objects.clear();
        scene.lights = (0..=MAX_POINT_LIGHTS)
            .map(|i| SceneLight {
                id: 2000 + i as u64,
                name: format!("Огонь {i}"),
                parent: None,
                pos: [0.0; 3],
                color: [1.0; 3],
                intensity: 1.0,
                radius: 1.0,
                spot: None,
                cast_shadows: true,
                ..Default::default()
            })
            .collect();
        assert!(scene.validate().is_err(), "перебор огней ловится");

        scene.lights.clear();
        scene.decals = (0..=MAX_DECALS)
            .map(|i| SceneDecal {
                tags: Vec::new(),
                id: 3000 + i as u64,
                parent: None,
                center: [0.0; 3],
                rot: [0.0; 3],
                diameter: 1.0,
                color: [1.0; 3],
                alpha: 1.0,
                roughness: 0.5,
                material: None,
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
        let traps = [
            "on",
            "off",
            "yes",
            "1.10",
            "2026-09-28",
            "«кавычки» \n перенос",
            "# hash",
            "- dash",
        ];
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
        assert!(
            text.contains("shader_graphs/demo.gsg"),
            "ссылка не записана"
        );
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        // asset_key без реестра нормализует путь под корень («assets/…») —
        // обе формы резолвятся resolve_asset_path при загрузке.
        let path = back.objects[0]
            .material
            .shader
            .as_deref()
            .unwrap_or_default();
        assert!(
            path.ends_with("shader_graphs/demo.gsg"),
            "ссылка испорчена: {path}"
        );
        // Без графа поле не пишется вовсе (каноническая компактность).
        let plain = SceneData::demo().to_ges_string(None).unwrap();
        assert!(
            !plain.contains("shader:"),
            "пустой shader не должен писаться"
        );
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
        assert_eq!(
            back.audio[0].parent, scene.audio[0].parent,
            "родитель по id"
        );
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
        assert!(
            radar > hopper && radar < next_root,
            "эмиттер вложен в хозяина"
        );

        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        let hopper_id = back
            .objects
            .iter()
            .find(|o| o.name == HOPPER_NAME)
            .unwrap()
            .id;
        assert_eq!(back.audio[0].parent, Some(hopper_id));
        assert_eq!(back.audio[1].parent, None, "гул — корень");
    }

    /// Текстурная ссылка материала резолвится в слой библиотеки (этап 7b):
    /// известное имя — слой, неизвестное — слой «потерян» (шахматка).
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
        let textures_data = TextureLibrary::with_white_layer();
        let library = MeshLibrary::procedural();
        let instances = scene.to_instances(&library, &textures, &textures_data);
        assert_eq!(
            instances[0].3.material.texture, 2,
            "слой сетки (0-1 — зарезервированные)"
        );

        // Неизвестное имя материала — слой «потерян» (маджента-шахматка).
        let unknown = scene_for("нет такой текстуры");
        let instances = unknown.to_instances(&library, &textures, &textures_data);
        assert_eq!(
            instances[0].3.material.texture,
            graphon_render::textures::MISSING_TEXTURE_LAYER,
            "фолбэк на шахматку"
        );
    }

    /// 44b: normal/MR резолвятся в data-библиотеке, emissive — в цветной;
    /// data_texture_refs собирает только карты данных.
    #[test]
    fn material_map_slots_resolve_by_role() {
        let mut scene = SceneData::demo();
        scene.objects.truncate(1);
        scene.lights.clear();
        scene.decals.clear();
        scene.audio.clear();
        scene.objects[0].material.texture_normal = Some("assets/textures/n.png".into());
        scene.objects[0].material.texture_mr = Some("assets/textures/m.png".into());
        scene.objects[0].material.texture_emissive = Some("assets/textures/e.png".into());
        assert_eq!(
            scene.data_texture_refs(),
            vec!["assets/textures/n.png", "assets/textures/m.png"]
        );
        assert!(scene.texture_refs().contains(&"assets/textures/e.png"));

        let textures = TextureLibrary::with_white_layer();
        let mut textures_data = TextureLibrary::with_white_layer();
        textures_data.push("assets/textures/n.png".into(), &[128, 128, 255, 255], 1, 1);
        textures_data.push("assets/textures/m.png".into(), &[0, 200, 255, 255], 1, 1);
        let library = MeshLibrary::procedural();
        let instances = scene.to_instances(&library, &textures, &textures_data);
        let mat = instances[0].3.material;
        assert_eq!(mat.texture_normal, 2, "нормали — слой data-библиотеки");
        assert_eq!(mat.texture_mr, 3, "MR — слой data-библиотеки");
        assert_eq!(
            mat.texture_emissive,
            graphon_render::textures::MISSING_TEXTURE_LAYER,
            "emissive: ссылка есть, файла нет — шахматка"
        );
    }

    /// Hashed-альфа: SceneMaterial::to_material обязан пропускать forward/
    /// alpha_hashed в снимок (регресс-ловушка: поля обнулялись — режим молча
    /// умирал при инстанцировании сцены/префаба: .ges выживал, а мир — нет).
    #[test]
    fn scene_material_keeps_render_path_flags() {
        let mut scene = SceneData::demo();
        scene.objects.truncate(1);
        scene.lights.clear();
        scene.decals.clear();
        scene.audio.clear();
        scene.objects[0].material.alpha_cutoff = 0.5;
        scene.objects[0].material.forward = false;
        scene.objects[0].material.alpha_hashed = true;
        scene.objects[0].material.fade_distance = 0.4;

        let textures = TextureLibrary::with_white_layer();
        let textures_data = TextureLibrary::with_white_layer();
        let library = MeshLibrary::procedural();
        let instances = scene.to_instances(&library, &textures, &textures_data);
        let mat = instances[0].3.material;
        assert_eq!(mat.alpha_cutoff, 0.5);
        assert!(!mat.forward, "deferred-путь");
        assert!(
            mat.alpha_hashed,
            "hashed-режим переживает инстанцирование (to_material)"
        );
        assert_eq!(
            mat.fade_distance, 0.4,
            "mesh blend (fade_distance) переживает инстанцирование (to_material)"
        );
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
            assert_eq!(a.local, b.local, "позиция огня (39: local)");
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
            assert_eq!(
                a.snapshot.model, b.snapshot.model,
                "декаль восстановлена из матрицы"
            );
            assert_eq!(a.snapshot.color, b.snapshot.color);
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
        world.instances[2].instance.transform = trs(
            glam::vec3(5.0, 2.0, -1.0),
            glam::vec3(0.0, 0.7, 0.0),
            glam::Vec3::ONE,
        );
        world.instances[2].instance.material.albedo = glam::vec3(0.9, 0.1, 0.2);

        let scene = SceneData::from_world(&world);
        let text = scene.to_ges_string(None).unwrap();
        let reloaded = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        let back = World::from_scene(&reloaded);

        assert!(
            back.instances[2]
                .instance
                .transform
                .abs_diff_eq(world.instances[2].instance.transform, 1e-4),
            "трансформ восстановлен (допуск 1 ulp кватерниона)"
        );
        assert_eq!(
            back.instances[2].instance.material.albedo,
            world.instances[2].instance.material.albedo
        );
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
        assert_eq!(
            back.objects.len(),
            scene.objects.len(),
            "ничего не потеряно"
        );
    }

    /// Частицы: новая ссылочная форма (ScalarParam::Asset / GradientParam)
    /// переживает round-trip YAML бит-в-бит (писатель-читатель одной схемы —
    /// контракт панели), а inline-формы старого формата (`1.5`, `[a,b]`,
    /// `{keys:...}`, `{a,b}`, градиент `{keys:[...]}`) парсятся
    /// legacy-вариантами untagged-enum до миграции пост-пассом загрузки.
    #[test]
    fn particles_round_trip_all_curve_modes() {
        use crate::particles::{GradientParam, ScalarParam};
        let mut scene = SceneData::demo();
        scene.particles.clear();
        scene.particles.push(SceneParticles {
            tags: Vec::new(),
            id: 900,
            name: "Все режимы".to_string(),
            parent: None,
            pos: [1.0, 0.0, 2.0],
            params: ParticleParams {
                speed: ScalarParam::Const(1.5),
                lifetime: ScalarParam::Between(0.5, 2.0),
                size: ScalarParam::Asset {
                    asset: crate::scene::GesRef {
                        uid: 42,
                        path: "curves/size.gecv".into(),
                    },
                },
                angular_velocity: ScalarParam::Asset {
                    asset: crate::scene::GesRef {
                        uid: 43,
                        path: "curves/ang.gecv".into(),
                    },
                },
                start_color: MinMaxColor::Two([1.0, 0.5, 0.2, 1.0], [0.2, 0.4, 1.0, 1.0]),
                color_over_lifetime: Some(GradientParam::Asset {
                    asset: crate::scene::GesRef {
                        uid: 44,
                        path: "curves/fade.gecv".into(),
                    },
                }),
                texture: Some("procedural:soft".to_string()),
                normal_texture: Some("assets/textures/particle/smoke1_nmap.png".into()),
                flow_texture: Some("assets/textures/particle/flow.png".into()),
                distortion_texture: Some("assets/textures/particle/pfx_distortion.png".into()),
                material: Some("assets/materials/particle_test.gmat".into()),
                flipbook_tiles: [4, 4],
                flow_strength: 0.25,
                distortion_strength: 0.04,
                ..ParticleParams::default()
            },
        });
        let text = scene.to_ges_string(None).unwrap();
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(
            back.particles, scene.particles,
            "round-trip частиц бит-в-бит"
        );
        let data_refs = scene.data_texture_refs();
        assert!(data_refs.contains(&"assets/textures/particle/smoke1_nmap.png"));
        assert!(data_refs.contains(&"assets/textures/particle/pfx_distortion.png"));
        assert!(data_refs.contains(&"assets/textures/particle/flow.png"));
        assert!(scene
            .material_refs()
            .contains(&"assets/materials/particle_test.gmat"));

        // Выбранный в инспекторе режим без ассета — не пустая ссылка в YAML.
        let mut empty_mode = SceneData::empty();
        empty_mode.particles.push(scene.particles[0].clone());
        empty_mode.particles[0].params.material = Some(String::new());
        let text = empty_mode.to_ges_string(None).unwrap();
        assert!(!text.contains("material:"), "{text}");
        assert!(empty_mode.material_refs().is_empty());
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.particles[0].params.material, None);

        // Legacy-совместимость старого YAML (миграция — отдельный пост-пасс,
        // здесь контракт только парсинга).
        let legacy_params: ParticleParams = serde_yaml_ng::from_str(
            r#"
id: 901
name: Старьё
pos: [0, 0, 0]
speed: 1.5
lifetime: [0.5, 2]
size:
  keys: [[0, 1], [1, 0.2]]
angular_velocity:
  a: [[0, -1], [1, 1]]
  b: [[0, 2], [1, -2]]
color_over_lifetime:
  keys:
    - {t: 0, color: [1, 1, 1, 1]}
    - {t: 1, color: [0, 0, 0, 0]}
"#,
        )
        .unwrap();
        assert_eq!(legacy_params.speed, ScalarParam::Const(1.5));
        assert_eq!(legacy_params.lifetime, ScalarParam::Between(0.5, 2.0));
        assert!(legacy_params.size.is_legacy(), "size: {{keys}} — legacy");
        assert!(
            legacy_params.angular_velocity.is_legacy(),
            "{{a,b}} — legacy"
        );
        assert!(
            legacy_params
                .color_over_lifetime
                .as_ref()
                .is_some_and(GradientParam::is_legacy),
            "градиент {{keys}} — legacy"
        );
    }

    /// Частицы с attach вкладываются в меш-ноду хозяина и читаются с
    /// ЛОКАЛЬНЫМ offset (как у эмиттера звука).
    #[test]
    fn particles_attach_nests_under_host() {
        let mut scene = SceneData::demo();
        scene.particles.clear();
        let hopper_id = scene
            .objects
            .iter()
            .find(|o| o.name == HOPPER_NAME)
            .unwrap()
            .id;
        scene.particles.push(SceneParticles {
            tags: Vec::new(),
            id: 901,
            name: "Факел".to_string(),
            parent: Some(hopper_id),
            pos: [0.0, 0.6, 0.0],
            params: ParticleParams::default(),
        });
        let text = scene.to_ges_string(None).unwrap();
        let hopper = text.find(HOPPER_NAME).unwrap();
        let torch = text.find("Факел").unwrap();
        let next_root = text[hopper..].find("Холодный статичный").unwrap() + hopper;
        assert!(
            torch > hopper && torch < next_root,
            "частицы вложены в хозяина"
        );

        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.particles[0].parent, Some(hopper_id));
        assert_eq!(back.particles[0].pos, [0.0, 0.6, 0.0], "локальный offset");
    }

    /// Патчи: params не снимает serde(skip) texture refs, отдельные set
    /// обновляют все четыре текстуры; add/remove частиц работают.
    #[test]
    fn particles_patches_set_params_and_texture() {
        let mut scene = SceneData::demo();
        let pid = scene.particles[0].id;
        scene.particles[0].params.texture = Some("assets/textures/old_albedo.png".into());
        scene.particles[0].params.normal_texture = Some("assets/textures/old_normal.png".into());
        scene.particles[0].params.flow_texture = Some("assets/textures/old_flow.png".into());
        scene.particles[0].params.distortion_texture = Some("assets/textures/old_mask.png".into());
        scene.particles[0].params.material = Some("assets/materials/old_particle.gmat".into());
        let params: ParticleParams = serde_yaml_ng::from_str(
            "{capacity: 64, spawn_rate: 10.0, shape: {kind: sphere, radius: 0.5}}",
        )
        .unwrap();
        scene.apply_patches(
            &[GesPatch::Set {
                node: pid,
                prop: "particles.params".into(),
                value: serde_yaml_ng::to_value(&params).unwrap(),
            }],
            &AssetRegistry::empty(),
        );
        let p = &scene.particles[0].params;
        assert_eq!(p.capacity, 64);
        assert_eq!(p.texture.as_deref(), Some("assets/textures/old_albedo.png"));
        assert_eq!(
            p.normal_texture.as_deref(),
            Some("assets/textures/old_normal.png")
        );
        assert_eq!(
            p.flow_texture.as_deref(),
            Some("assets/textures/old_flow.png")
        );
        assert_eq!(
            p.distortion_texture.as_deref(),
            Some("assets/textures/old_mask.png")
        );
        assert_eq!(
            p.material.as_deref(),
            Some("assets/materials/old_particle.gmat")
        );

        scene.apply_patches(
            &[
                GesPatch::Set {
                    node: pid,
                    prop: "particles.texture".into(),
                    value: serde_yaml_ng::Value::String("assets/textures/fire.png".into()),
                },
                GesPatch::Set {
                    node: pid,
                    prop: "particles.normal_texture".into(),
                    value: serde_yaml_ng::Value::String("assets/textures/smoke_n.png".into()),
                },
                GesPatch::Set {
                    node: pid,
                    prop: "particles.flow_texture".into(),
                    value: serde_yaml_ng::Value::String("assets/textures/flow.png".into()),
                },
                GesPatch::Set {
                    node: pid,
                    prop: "particles.distortion_texture".into(),
                    value: serde_yaml_ng::Value::String("assets/textures/mask.png".into()),
                },
                GesPatch::Set {
                    node: pid,
                    prop: "particles.material".into(),
                    value: serde_yaml_ng::Value::String("assets/materials/particle.gmat".into()),
                },
            ],
            &AssetRegistry::empty(),
        );
        let p = &scene.particles[0].params;
        assert_eq!(p.texture.as_deref(), Some("assets/textures/fire.png"));
        assert_eq!(
            p.normal_texture.as_deref(),
            Some("assets/textures/smoke_n.png")
        );
        assert_eq!(p.flow_texture.as_deref(), Some("assets/textures/flow.png"));
        assert_eq!(
            p.distortion_texture.as_deref(),
            Some("assets/textures/mask.png")
        );
        assert_eq!(
            p.material.as_deref(),
            Some("assets/materials/particle.gmat")
        );

        let mut transient = scene.particles[0].clone();
        transient.params.material = Some(String::new());
        let patches: Vec<GesPatch> =
            crate::scene::patch::diff_particles(&scene.particles[0], &transient)
                .into_iter()
                .map(|(prop, value)| GesPatch::Set {
                    node: pid,
                    prop,
                    value,
                })
                .collect();
        assert!(patches.iter().any(|p| matches!(
            p,
            GesPatch::Set { prop, value, .. }
                if prop == "particles.material" && *value == serde_yaml_ng::Value::Null
        )));
        scene.apply_patches(&patches, &AssetRegistry::empty());
        assert_eq!(scene.particles[0].params.material, None);

        scene.apply_patches(&[GesPatch::Remove { node: pid }], &AssetRegistry::empty());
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
                component_metadata: Default::default(),
                gameplay: Default::default(),
                nav_source: false,
                sound_surfaces: Default::default(),
                footsteps: None,
                interactable: None,
                grass: None,
                scatter: None,
                lod_override: None,
                refl_probes: String::new(),
                refl_probe_anchor: None,
                id: 1,
                name: "Столб".into(),
                mesh: "cube".into(),
                physics: None,
                ragdoll: false,
                script_params: std::collections::BTreeMap::new(),
                behavior_graph: Vec::new(),
                enabled: true,
                tags: Vec::new(),
                animation: None,
                animation_nla: None,
                animation_machine: None,
                skeleton: None,
                pos: [0.0; 3],
                rot_x: 0.0,
                rot_y: 0.0,
                rot_z: 0.0,
                scale: [1.0; 3],
                material: crate::scene::SceneMaterial {
                    sg_params: BTreeMap::new(),
                    params: BTreeMap::new(),
                    material: None,
                    alpha_cutoff: 0.0,
                    forward: false,
                    alpha_hashed: false,
                    fade_distance: 0.0,
                    albedo: [0.5; 3],
                    roughness: 1.0,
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
                },
                transparent: false,
                cast_shadows: true,
                parent: None,
                surfaces: Vec::new(),
                layer: 0,

                canvas: None,
            }],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![crate::scene::SceneParticles {
                tags: Vec::new(),
                id: 2,
                name: "Пламя".into(),
                parent: Some(1),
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
            crate::world::trs(
                glam::vec3(3.0, 0.0, -2.0),
                glam::Vec3::ZERO,
                glam::Vec3::ONE,
            ),
        );
        // Частица заспавнилась (демо-костёр + одна из префаба), id
        // деривирован, attach указывает на меша.
        assert_eq!(world.particles.len(), 2, "частица из префаба");
        let node = world.particles.last().unwrap();
        assert_eq!(node.id, crate::scene::derived_id(500, 2), "id деривирован");
        assert_eq!(
            node.parent,
            Some(crate::scene::derived_id(500, 1)),
            "родитель ремапнут (39: бывший attach)"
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
        patched.apply_patch(
            &GesPatch::Set {
                node: 2,
                prop: "particles.params".into(),
                value,
            },
            &crate::asset_ids::AssetRegistry::empty(),
        );
        assert!((patched.particles[0].params.spawn_rate - 99.0).abs() < 1e-6);
        // Удаление инстанса снимает частицы со слотов.
        let removed = world.drop_prefab_entities(sid);
        assert_eq!(world.particles.len(), 1, "ушла только частица инстанса");
        assert!(
            removed
                .iter()
                .any(|(slot, _)| matches!(slot, crate::world::EntitySlot::Particles(_))),
            "в снимке есть частицы"
        );
        let _: Option<ParticlesNode> = None;
        let _ = EntityId::Particles(0);
    }

    /// Свет-нода, вложенная в меш (39): ЛОКАЛЬНАЯ поза + parent из
    /// вложенности — мировую докомпонирует иерархия мира при загрузке.
    #[test]
    fn nested_light_reads_local_with_parent() {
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
        assert_eq!(scene.lights[0].parent, Some(1), "родитель из вложенности");
        assert_eq!(
            scene.lights[0].pos,
            [0.0, 2.0, 0.0],
            "локальная поза, не мировая"
        );
        assert_eq!(
            scene.objects[0].pos,
            [10.0, 0.0, 5.0],
            "меш — локальный TRS"
        );
    }

    /// 39: свет с родителем переживает round-trip файла — вложенность в
    /// меш-ноду, локальная поза; корневой свет пишется в корень как раньше.
    #[test]
    fn light_parenting_round_trips_through_ges() {
        let mut scene = SceneData::demo();
        let host_id = scene.objects[0].id;
        scene.lights.push(crate::scene::SceneLight {
            id: 800,
            name: "Лампа-ребёнок".into(),
            parent: Some(host_id),
            pos: [0.0, 1.5, 0.0],
            color: [1.0, 0.9, 0.8],
            intensity: 3.0,
            radius: 6.0,
            spot: None,
            cast_shadows: true,
            ..Default::default()
        });
        let text = scene.to_ges_string(None).unwrap();
        let host = text.find(scene.objects[0].name.as_str()).unwrap();
        let lamp = text.find("Лампа-ребёнок").unwrap();
        assert!(lamp > host, "свет вложен в меш-ноду");

        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        let l = back.lights.iter().find(|l| l.id == 800).unwrap();
        assert_eq!(l.parent, Some(host_id));
        assert_eq!(l.pos, [0.0, 1.5, 0.0], "локальная поза сохранена");
    }

    /// 39: поворот декали больше не теряется — transform ноды несёт rot.
    #[test]
    fn decal_rotation_round_trips_through_ges() {
        let mut scene = SceneData::demo();
        scene.decals[0].rot = [0.0, 0.7, 0.2];
        let text = scene.to_ges_string(None).unwrap();
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert!((back.decals[0].rot[1] - 0.7).abs() < 1e-6, "rot_y записан");
        assert!((back.decals[0].rot[2] - 0.2).abs() < 1e-6, "rot_z записан");
    }

    /// 39: декаль, вложенная в пустышку, читается с parent + локальным
    /// центром.
    #[test]
    fn decal_parenting_round_trips_through_ges() {
        let mut scene = SceneData::demo();
        // В demo пустышек нет — добавляем своего «хозяина».
        scene.groups.push(crate::scene::SceneGroup {
            id: 600,
            name: "Узел".into(),
            pos: [1.0, 0.0, 1.0],
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [1.0; 3],
            parent: None,
            ..Default::default()
        });
        let host_id = 600;
        scene.decals[0].parent = Some(host_id);
        scene.decals[0].center = [0.5, 0.01, 0.5];
        let text = scene.to_ges_string(None).unwrap();
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.decals[0].parent, Some(host_id));
        assert_eq!(back.decals[0].center, [0.5, 0.01, 0.5], "локальный центр");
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
        let expected = crate::world::trs(glam::vec3(0.0, 0.8, 0.0), rot, glam::vec3(1.6, 1.6, 1.6));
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
            ..Default::default()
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
        let child_back = back
            .objects
            .iter()
            .find(|o| o.id == child_id)
            .expect("ребёнок");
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
        assert!(
            !back.objects.iter().any(|o| o.id == child_id),
            "ребёнок удалён каскадом"
        );
    }

    #[test]
    fn spline_group_round_trips_and_patches() {
        let mut scene = SceneData::empty();
        scene.groups.push(SceneGroup {
            id: 778,
            name: "Spline".into(),
            scale: [1.0; 3],
            behavior_graph: vec!["assets/behaviors/spline_follower.geb".into()],
            script_params: std::collections::BTreeMap::from([(
                "speed".into(),
                crate::behavior_graph::BgValue::F32(4.5),
            )]),
            spline: Some(SceneSpline {
                interpolation: SplineInterpolation::Bezier,
                closed: true,
                samples_per_segment: 32,
                points: vec![
                    SplinePoint {
                        position: [0.0, 0.0, 0.0],
                        out_handle: [1.0, 1.0, 0.0],
                        ..Default::default()
                    },
                    SplinePoint {
                        position: [3.0, 0.0, 0.0],
                        in_handle: [-1.0, 1.0, 0.0],
                        roll: 0.25,
                        scale: 1.5,
                        ..Default::default()
                    },
                ],
            }),
            ..Default::default()
        });

        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("spline:"), "{text}");
        assert!(text.contains("interpolation: bezier"), "{text}");
        let mut back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.groups[0].spline, scene.groups[0].spline);
        assert_eq!(
            back.groups[0].behavior_graph, scene.groups[0].behavior_graph,
            "Behavior на spline-group обязан переживать сохранение"
        );
        assert_eq!(
            back.groups[0].script_params, scene.groups[0].script_params,
            "per-instance Behavior params spline-group не должны теряться"
        );
        assert_eq!(back.to_ges_string(None).unwrap(), text);

        let replacement = SceneSpline {
            interpolation: SplineInterpolation::Linear,
            closed: false,
            points: vec![
                SplinePoint {
                    position: [1.0, 0.0, 0.0],
                    ..Default::default()
                },
                SplinePoint {
                    position: [5.0, 0.0, 0.0],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        back.apply_patches(
            &[GesPatch::Set {
                node: 778,
                prop: "spline".into(),
                value: serde_yaml_ng::to_value(&replacement).unwrap(),
            }],
            &AssetRegistry::empty(),
        );
        assert_eq!(back.groups[0].spline.as_ref(), Some(&replacement));
    }
}

#[cfg(test)]
mod ui_doc_tests {
    use super::*;
    use crate::asset_ids::AssetRegistry;

    /// settings.ui_doc: запись только не-None, round-trip бит-в-бит
    /// (игровой UI, Этап 1 docs/ui.md).
    #[test]
    fn ui_doc_round_trip() {
        let mut scene = tests::scene_with_camera();
        // ui_doc в демо/пустой сцене отсутствует (ui/demo.gui удалён) —
        // сброс для проверки дефолтного пропуска ключа остаётся явным.
        scene.ui_doc = None;
        assert!(
            !scene.to_ges_string(None).unwrap().contains("ui_doc:"),
            "дефолт не пишется"
        );
        scene.ui_doc = Some("ui/demo.gui".to_string());
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("ui_doc: ui/demo.gui"), "{text}");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.ui_doc.as_deref(), Some("ui/demo.gui"));
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель детерминирован"
        );
    }

    /// Компонент Canvas объекта (Этап 3, docs/ui.md): пишется только
    /// не-None, round-trip бит-в-бит, писатель детерминирован. Этап 4:
    /// order пишется только не-0; канвас живёт и на пустышках/камерах.
    #[test]
    fn object_canvas_round_trip() {
        let mut scene = tests::scene_with_camera();
        assert!(
            !scene.to_ges_string(None).unwrap().contains("canvas:"),
            "дефолт (без канваса) не пишется — golden/старые сцены не трогаем"
        );
        scene.objects[0].canvas = Some(crate::scene::SceneCanvas {
            view_model: "ui/viewmodels/inventory.guivm".into(),
            item_templates: vec![graphon_ui::UiItemTemplateMount {
                collection: "items".into(),
                host: "inventory".into(),
                template: "ui/templates/inventory_slot.guit".into(),
                row_step: 38.0,
            }],
            doc: "ui/hud.gui".into(),
            order: 5,
            bindings: vec![
                crate::scene::CanvasBinding {
                    var: "hp".into(),
                    path: "bar.progress_bar.value".into(),
                    ..Default::default()
                },
                crate::scene::CanvasBinding {
                    var: "title".into(),
                    path: "title.text.value".into(),
                    ..Default::default()
                },
            ],
        });
        scene.groups.push(crate::scene::SceneGroup {
            id: 991,
            name: "HUD-группа".into(),
            tags: Vec::new(),
            pos: [0.0; 3],
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [1.0; 3],
            parent: None,
            behavior_graph: Vec::new(),
            script_params: Default::default(),
            canvas: Some(crate::scene::SceneCanvas {
                view_model: String::new(),
                item_templates: Vec::new(),
                doc: "ui/menu.gui".into(),
                order: -1,
                bindings: Vec::new(),
            }),
            spline: None,
            reflection_plane: None,
        });
        scene.cameras[0].canvas = Some(crate::scene::SceneCanvas {
            view_model: String::new(),
            item_templates: Vec::new(),
            doc: "ui/cam.gui".into(),
            order: 0,
            bindings: Vec::new(),
        });
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("canvas:"), "{text}");
        assert!(text.contains("path: ui/hud.gui"), "{text}");
        assert!(text.contains("path: ui/menu.gui"), "{text}");
        assert!(text.contains("path: ui/cam.gui"), "{text}");
        assert!(text.contains("item_templates:"), "{text}");
        assert!(text.contains("ui/templates/inventory_slot.guit"), "{text}");
        assert!(
            text.contains("order: 5") && text.contains("order: -1"),
            "order пишется только не-0: {text}"
        );
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(
            back.objects[0]
                .canvas
                .as_ref()
                .map(|c| (c.doc.as_str(), c.order)),
            Some(("assets/ui/hud.gui", 5)),
            "канвас объекта вернулся из .ges (assets/-префикс читателя — паритет behavior_graph)"
        );
        assert_eq!(
            back.objects[0].canvas.as_ref().map(|c| c.bindings.len()),
            Some(2),
            "биндинги вернулись из .ges"
        );
        assert_eq!(
            back.objects[0].canvas.as_ref().unwrap().bindings[0].var,
            "hp"
        );
        let canvas = back.objects[0].canvas.as_ref().unwrap();
        assert_eq!(canvas.view_model, "ui/viewmodels/inventory.guivm");
        assert_eq!(canvas.item_templates.len(), 1);
        assert_eq!(canvas.item_templates[0].collection, "items");
        assert_eq!(
            canvas.item_templates[0].template,
            "ui/templates/inventory_slot.guit"
        );
        let group = back.groups.iter().find(|g| g.id == 991).expect("пустышка");
        assert_eq!(
            group.canvas.as_ref().map(|c| (c.doc.as_str(), c.order)),
            Some(("assets/ui/menu.gui", -1)),
            "канвас пустышки вернулся"
        );
        assert_eq!(
            back.cameras[0]
                .canvas
                .as_ref()
                .map(|c| (c.doc.as_str(), c.order)),
            Some(("assets/ui/cam.gui", 0)),
            "канвас камеры вернулся (order 0 по умолчанию)"
        );
        assert!(
            back.objects[1].canvas.is_none(),
            "у прочих объектов канваса нет"
        );
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель детерминирован"
        );
    }

    /// world + не-дефолтный размер round-trip'ятся, старый файл без полей
    /// settings.ui_lang (Этап 4.8): дефолт "ru" не пишется, не-дефолт
    /// round-trip'ится; чтение старого .ges без поля даёт "ru".
    #[test]
    fn ui_lang_round_trip() {
        let mut scene = tests::scene_with_camera();
        assert!(
            !scene.to_ges_string(None).unwrap().contains("ui_lang:"),
            "дефолт ru не пишется"
        );
        scene.ui_lang = "en".to_string();
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("ui_lang: en"), "{text}");
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.ui_lang, "en");
        // Старый файл без поля → дефолт (строка выкинута целиком).
        let legacy: String = text
            .lines()
            .filter(|l| !l.trim_start().starts_with("ui_lang:"))
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        let old = SceneData::from_ges_str(&legacy, &AssetRegistry::empty()).unwrap();
        assert_eq!(old.ui_lang, "ru");
    }

    /// Footsteps-модель .ges: богатые sound_surfaces + footsteps
    /// round-trip'ятся, дефолты не пишутся, старый YAML без полей читается
    /// пустыми значениями, писатель каноничен.
    #[test]
    fn ges_surface_sound_round_trip_and_legacy() {
        let mut scene = SceneData::demo();
        let bindings = SurfaceBindings {
            default: "dirt".into(),
            by_name: BTreeMap::from([
                ("Grass".to_string(), "grass".to_string()),
                ("Metal".to_string(), "metal".to_string()),
            ]),
            by_index: BTreeMap::from([(0u32, "stone".to_string()), (2u32, "wood".to_string())]),
            vertex_paint: true,
        };
        let rig = FootstepRig {
            left_bone: "foot_l".into(),
            right_bone: "foot_r".into(),
            min_step_speed: 0.2,
            walk_max_speed: 3.1,
            run_min_speed: 5.5,
            stride_length: 1.9,
            min_land_air_time: 0.2,
        };
        scene.objects[0].sound_surfaces = bindings.clone();
        scene.objects[0].footsteps = Some(rig.clone());

        let text = scene.to_ges_string(None).unwrap();
        for key in [
            "sound_surfaces:",
            "default: dirt",
            "by_name:",
            "by_index:",
            "vertex_paint: true",
            "footsteps:",
            "left_bone: foot_l",
            "right_bone: foot_r",
            "min_step_speed: 0.2",
            "stride_length: 1.9",
        ] {
            assert!(text.contains(key), "нет {key:?}:\n{text}");
        }
        let back = SceneData::from_ges_str(&text, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.objects[0].sound_surfaces, bindings, "bindings");
        assert_eq!(back.objects[0].footsteps, Some(rig), "rig");
        assert_eq!(
            text,
            back.to_ges_string(None).unwrap(),
            "писатель каноничен"
        );

        // Дефолты не пишутся: текст демо-сцены — это и есть старый YAML без
        // новых полей; чтение даёт пустые значения.
        let legacy = SceneData::demo().to_ges_string(None).unwrap();
        assert!(!legacy.contains("sound_surfaces:"), "{legacy}");
        assert!(!legacy.contains("footsteps:"), "{legacy}");
        let old = SceneData::from_ges_str(&legacy, &AssetRegistry::empty()).unwrap();
        assert_eq!(old.objects[0].sound_surfaces, SurfaceBindings::default());
        assert_eq!(old.objects[0].footsteps, None);

        // Включённый риг с дефолтными числами пишется маркером без полей.
        let mut defaults_rig = SceneData::demo();
        defaults_rig.objects[0].footsteps = Some(FootstepRig::default());
        let text = defaults_rig.to_ges_string(None).unwrap();
        assert!(
            text.contains("footsteps:"),
            "риг включён — маркер пишется:\n{text}"
        );
        for key in [
            "min_step_speed:",
            "walk_max_speed:",
            "run_min_speed:",
            "stride_length:",
            "min_land_air_time:",
        ] {
            assert!(!text.contains(key), "дефолт {key:?} не пишется:\n{text}");
        }
    }

    #[test]
    fn pbr_cull_prefab_surface_patch_preserves_inherited_material_and_reverts() {
        use graphon_render::shader_graph::SgCull;
        let mut template = SceneData::demo();
        let base = &mut template.objects[0];
        base.material.cull = SgCull::Off;
        base.material.albedo = [0.2, 0.4, 0.6];
        base.surfaces = vec![SceneSurface {
            index: 1,
            name: "Custom slot".into(),
            material: SceneMaterial {
                roughness: 0.25,
                ..base.material.clone()
            },
            params: BTreeMap::new(),
        }];
        let id = base.id;
        let mut changed = template.clone();
        let obj = &mut changed.objects[0];
        // Explicit existing slot and a material inherited from the base mesh.
        obj.surfaces[0].material.cull = SgCull::Front;
        obj.surfaces.push(SceneSurface {
            index: 0,
            name: String::new(),
            material: SceneMaterial {
                cull: SgCull::Back,
                ..obj.material.clone()
            },
            params: BTreeMap::new(),
        });
        let diffs = diff_object(&template.objects[0], obj);
        assert!(diffs
            .iter()
            .any(|(path, _)| path == "material.surface_cull.0"));
        assert!(diffs
            .iter()
            .any(|(path, _)| path == "material.surface_cull.1"));
        let mut patches = Vec::new();
        upsert_set_patches(&mut patches, id, diffs);
        let wire = serde_yaml_ng::to_string(&patches).unwrap();
        let patches: Vec<GesPatch> = serde_yaml_ng::from_str(&wire).unwrap();
        let mut patched = template.clone();
        patched.apply_patches(&patches, &AssetRegistry::empty());
        let target = &patched.objects[0];
        assert_eq!(target.material.cull, SgCull::Off);
        let slot0 = target.surfaces.iter().find(|s| s.index == 0).unwrap();
        let slot1 = target.surfaces.iter().find(|s| s.index == 1).unwrap();
        assert_eq!(slot0.material.albedo, template.objects[0].material.albedo);
        assert_eq!(slot0.material.cull, SgCull::Back);
        assert_eq!(slot1.material.roughness, 0.25);
        assert_eq!(slot1.material.cull, SgCull::Front);
        // Incoming template edits do not get replaced by the cull patch.
        let mut updated = template.clone();
        updated.objects[0].material.albedo = [0.9, 0.8, 0.7];
        updated.objects[0].surfaces[0].material.roughness = 0.75;
        updated.apply_patches(&patches, &AssetRegistry::empty());
        let target = &updated.objects[0];
        assert_eq!(
            target
                .surfaces
                .iter()
                .find(|s| s.index == 0)
                .unwrap()
                .material
                .albedo,
            [0.9, 0.8, 0.7]
        );
        assert_eq!(
            target
                .surfaces
                .iter()
                .find(|s| s.index == 1)
                .unwrap()
                .material
                .roughness,
            0.75
        );
        // Removing the user edits removes both typed patches.
        let mut patches = patches;
        upsert_set_patches(
            &mut patches,
            id,
            diff_object(&template.objects[0], &template.objects[0]),
        );
        assert!(patches.is_empty());
    }

    /// Prefab patch переносит footsteps-данные атомарно, включая снятие рига.
    #[test]
    fn prefab_surface_patches_round_trip() {
        let template = SceneData::demo();
        let mut changed = template.clone();
        changed.objects[0].sound_surfaces.default = "wood".into();
        changed.objects[0]
            .sound_surfaces
            .by_name
            .insert("Floor".into(), "stone".into());
        changed.objects[0].sound_surfaces.vertex_paint = true;
        changed.objects[0].footsteps = Some(FootstepRig {
            left_bone: "foot_l".into(),
            ..Default::default()
        });
        let id = changed.objects[0].id;
        let patches = diff_object(&template.objects[0], &changed.objects[0]);
        assert!(patches.iter().any(|(p, _)| p == "sound_surfaces"));
        assert!(patches.iter().any(|(p, _)| p == "footsteps"));
        let mut patched = template.clone();
        for (prop, value) in patches {
            patched.apply_patch(
                &GesPatch::Set {
                    node: id,
                    prop,
                    value,
                },
                &AssetRegistry::empty(),
            );
        }
        assert_eq!(
            patched.objects[0].sound_surfaces,
            changed.objects[0].sound_surfaces
        );
        assert_eq!(patched.objects[0].footsteps, changed.objects[0].footsteps);

        let remove = diff_object(&changed.objects[0], &template.objects[0]);
        for (prop, value) in remove {
            patched.apply_patch(
                &GesPatch::Set {
                    node: id,
                    prop,
                    value,
                },
                &AssetRegistry::empty(),
            );
        }
        assert_eq!(
            patched.objects[0].sound_surfaces,
            SurfaceBindings::default()
        );
        assert_eq!(patched.objects[0].footsteps, None);
    }
}

/// Компонент переживает .ges и загрузку в World; отсутствие поля
/// сохраняет прежний формат сцены.
#[test]
fn interactable_component_round_trips() {
    let registry = AssetRegistry::default();
    let mut scene = SceneData::demo();
    assert!(scene.objects[0].interactable.is_none());
    let old_text = scene.to_ges_string(None).unwrap();
    assert!(!old_text.contains("interactable:"));
    scene.objects[0].interactable = Some(Interactable {
        distance: 3.0,
        prompt: "Нажать кнопку".into(),
        one_shot: true,
        kind: InteractionKind::Inspect,
        require_var: "power_on".into(),
        success_event: "inspect-note".into(),
        failure_event: "inspect-locked".into(),
        ..Default::default()
    });
    let text = scene.to_ges_string(None).unwrap();
    assert!(text.contains("kind: inspect"));
    assert!(text.contains("require_var: power_on"));
    let loaded = SceneData::from_ges_str(&text, &registry).unwrap();
    assert_eq!(
        loaded.objects[0].interactable,
        scene.objects[0].interactable
    );
    let world = World::from_scene(&loaded);
    assert_eq!(
        world.instances[0].interactable,
        scene.objects[0].interactable
    );
}

#[test]
fn gameplay_component_ges_world_prefab_patch_round_trip() {
    let registry = AssetRegistry::default();
    let mut scene = SceneData::demo();
    let schema_dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/gameplay_components");
    let schemas = GameplaySchemaRegistry::load_dir(&schema_dir).unwrap();
    for component in [
        "Inspect",
        "InventoryItem",
        "ItemCombination",
        "ItemContainer",
        "Lock",
        "Mechanism",
        "Pickup",
        "PuzzleCondition",
        "PuzzleInputs",
        "PuzzleOutput",
        "PuzzleState",
        "UiElements",
        "Usable",
    ] {
        let defaults = schemas.instantiate(component).unwrap();
        schemas.schemas[component].validate(&defaults).unwrap();
    }
    let mut lock = schemas.instantiate("Lock").unwrap();
    lock.insert("code".into(), GameplayValue::String("2468".into()));
    lock.insert("locked".into(), GameplayValue::Bool(true));
    scene.objects[0]
        .gameplay
        .insert("Lock".into(), lock.clone());
    let target_id = scene.objects[0].id;
    scene.objects[0].gameplay.insert(
        "CustomComponent".into(),
        std::collections::BTreeMap::from([("target".into(), GameplayValue::Entity(target_id))]),
    );
    let yaml = scene.to_ges_string(None).unwrap();
    assert!(yaml.contains("gameplay:"));
    let loaded = SceneData::from_ges_str(&yaml, &registry).unwrap();
    assert_eq!(loaded.objects[0].gameplay, scene.objects[0].gameplay);
    let world = World::from_scene(&loaded);
    assert_eq!(world.instances[0].gameplay, scene.objects[0].gameplay);
    assert_eq!(
        SceneData::from_world(&world).objects[0].gameplay,
        scene.objects[0].gameplay
    );

    let mut template = SceneData::demo();
    let node_id = template.objects[0].id;
    let patches = diff_object(&template.objects[0], &scene.objects[0]);
    assert!(patches
        .iter()
        .any(|(field, _)| field == "component/gameplay/Lock"));
    for (prop, value) in patches {
        template.apply_patch(
            &GesPatch::Set {
                node: node_id,
                prop,
                value,
            },
            &registry,
        );
    }
    assert_eq!(template.objects[0].gameplay, scene.objects[0].gameplay);
    let mut local = template.clone();
    local.objects[0]
        .gameplay
        .get_mut("Lock")
        .unwrap()
        .insert("locked".into(), GameplayValue::Bool(false));
    let mut overrides = Vec::new();
    upsert_set_patches(
        &mut overrides,
        node_id,
        diff_object(&template.objects[0], &local.objects[0]),
    );
    let serialized = serde_yaml_ng::to_string(&overrides).unwrap();
    template.objects[0]
        .gameplay
        .get_mut("Lock")
        .unwrap()
        .insert("code".into(), GameplayValue::String("new".into()));
    template.apply_patches(
        &serde_yaml_ng::from_str::<Vec<GesPatch>>(&serialized).unwrap(),
        &registry,
    );
    let lock = &template.objects[0].gameplay["Lock"];
    assert_eq!(lock["locked"], GameplayValue::Bool(false));
    assert_eq!(lock["code"], GameplayValue::String("new".into()));
    // Legacy files replaced the whole component map.
    template.apply_patch(
        &GesPatch::Set {
            node: node_id,
            prop: "gameplay".into(),
            value: serde_yaml_ng::to_value(&scene.objects[0].gameplay).unwrap(),
        },
        &registry,
    );
    assert_eq!(template.objects[0].gameplay, scene.objects[0].gameplay);
    let revert = diff_object(&scene.objects[0], &SceneData::demo().objects[0]);
    for (prop, value) in revert {
        template.apply_patch(
            &GesPatch::Set {
                node: node_id,
                prop,
                value,
            },
            &registry,
        );
    }
    assert!(template.objects[0].gameplay.is_empty());
}
