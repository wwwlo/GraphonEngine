//! Игровой мир graphon_app: тест-сцена фазы 1 и extract-снапшот.
//! Симуляция ничего не знает о GPU — рендер получает только `extract()`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;

use glam::{vec3, Mat4, Quat, Vec3};

use graphon_gfx::{OutputDepth, VSync};
use graphon_render::anim::{
    AnimCurveFired, AnimEventFired, AnimationController, LayerMode, LayeredAnimator, SyncGroups,
};
use graphon_render::mesh::{CpuMesh, LoadedMesh, MeshId, MeshLibrary};
use graphon_render::shader_graph::SgParamValue;
use graphon_render::snapshot::{
    CameraSnapshot, DecalSnapshot, DirectionalSnapshot, FogVolumeSnapshot, InstanceSnapshot,
    LightSnapshot, MaterialSnapshot, OcclusionSettings, PostSettingsSnapshot, RenderSnapshot,
    SaoSettings, ShadowSettings, SpotSnapshot, SsaoSettings,
};
use graphon_render::textures::TextureLibrary;
use graphon_render::DebugView;

use crate::asset_ids::AssetRegistry;
use crate::scene::{new_scene_id, GesNode, GesPatch, GesRef, SceneData, DEFAULT_SCENE_PATH};

pub(crate) const PLAY_FIXED_DT: f32 = 1.0 / 60.0;

/// Per-wheel transform, stored independently of the chassis rigid body.
#[derive(Clone, Copy, Debug)]
pub(crate) struct WheelVisualFrame {
    pub center: Vec3,
    pub yaw: f32,
    /// Unwrapped wheel rotation around local +X.
    pub spin: f32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct WheelVisualInterpolation {
    chassis: u64,
    scale: Vec3,
    /// The chassis render mesh may have a non-uniform authored scale, while
    /// the physics wheel mounts and radius use unscaled metres.
    parent_scale: Vec3,
    base_rotation: Quat,
    previous: WheelVisualFrame,
    current: WheelVisualFrame,
}

impl WheelVisualInterpolation {
    pub(crate) fn local(&self, alpha: f32) -> Mat4 {
        let alpha = alpha.clamp(0.0, 1.0);
        let center = self.previous.center.lerp(self.current.center, alpha);
        let yaw = self.previous.yaw + (self.current.yaw - self.previous.yaw) * alpha;
        let spin = self.previous.spin + (self.current.spin - self.previous.spin) * alpha;
        // Inverse parent scale converts unscaled physics positions into
        // the mesh child's authored local space, while cancelling unwanted
        // non-uniform scaling of the rotated wheel itself.
        Mat4::from_scale(self.parent_scale.recip())
            * Mat4::from_scale_rotation_translation(
                self.scale,
                Quat::from_rotation_y(yaw) * Quat::from_rotation_x(spin) * self.base_rotation,
                center,
            )
    }
}

#[cfg(test)]
mod vehicle_visual_interpolation_tests {
    use super::{Quat, Vec3, WheelVisualFrame, WheelVisualInterpolation};

    #[test]
    fn non_uniform_chassis_scale_does_not_displace_wheel_contact() {
        let scale = Vec3::new(1.72, 0.56, 3.25);
        let visual = WheelVisualInterpolation {
            chassis: 1,
            scale: Vec3::splat(0.35),
            parent_scale: scale,
            base_rotation: Quat::IDENTITY,
            previous: WheelVisualFrame {
                center: Vec3::new(-0.9, -0.75, -1.15),
                yaw: 0.2,
                spin: 0.0,
            },
            current: WheelVisualFrame {
                center: Vec3::new(-0.9, -0.75, -1.15),
                yaw: 0.2,
                spin: 1.0,
            },
        };
        let world = super::Mat4::from_scale(scale) * visual.local(0.5);
        assert!(
            world
                .w_axis
                .truncate()
                .distance(Vec3::new(-0.9, -0.75, -1.15))
                < 1e-5
        );
        let x = world.transform_vector3(Vec3::X);
        assert!((x.length() - 0.35).abs() < 1e-5);
    }

    #[test]
    fn wheel_center_and_rotation_interpolate_between_fixed_ticks() {
        let visual = WheelVisualInterpolation {
            chassis: 1,
            scale: Vec3::ONE,
            parent_scale: Vec3::ONE,
            base_rotation: Quat::IDENTITY,
            previous: WheelVisualFrame {
                center: Vec3::new(-0.9, -0.5, -1.2),
                yaw: 0.0,
                spin: 6.1,
            },
            current: WheelVisualFrame {
                center: Vec3::new(-0.9, -0.3, -1.2),
                yaw: -0.4,
                spin: 7.3,
            },
        };
        let a = visual.local(0.0);
        let mid = visual.local(0.5);
        let b = visual.local(1.0);
        assert!((a.w_axis.y + 0.5).abs() < 1e-6);
        assert!((mid.w_axis.y + 0.4).abs() < 1e-6);
        assert!((b.w_axis.y + 0.3).abs() < 1e-6);
        // Spin advances a full 1.2 radians, even when wrapped angles cross 2π.
        let expected = Quat::from_rotation_y(-0.2) * Quat::from_rotation_x(6.7);
        let actual = mid.to_scale_rotation_translation().1;
        assert!(actual.dot(expected).abs() > 0.99999);
    }
}

#[derive(Default)]
pub(crate) struct PlayRenderCache {
    skin_lods: graphon_render::mesh::SkinLodHistory,
    serial: u64,
    previous: HashMap<u64, Mat4>,
    current: HashMap<u64, Mat4>,
}

#[path = "world/alife.rs"]
pub mod simulation;
// Existing authored A-Life definitions and save DTOs keep their public path.
pub use simulation as alife;
mod advanced_post;
mod anim;
mod assets;
pub(crate) use advanced_post::{SceneDirt, SceneLut};
mod camera;
pub(crate) mod camera_navigation;
mod curves;
mod entities;
mod extract;
mod scatter_gpu;
mod scatter_scene;
pub use extract::FoliageExtractProfile;
pub(crate) use scatter_scene::{scatter_field_key, WorldScatterField};
mod cloud_thickness;
mod fog_volume;
mod footsteps;
mod object_components;
mod linked_components;
use object_components::{missing_component_graph_uid,load_component_graph_asset};
mod graphs;
mod hierarchy;
mod inspect;
mod interaction;
mod inventory;
mod load;
mod local_post_assets;
mod machine;
mod material_pass;
mod mechanism;
mod multiscene;
pub mod navmesh;
mod nla;
mod play;
mod post_volume;
mod prefabs;
pub(crate) use prefabs::graph as prefab_graph;
pub(crate) use prefabs::PrefabApplyTransaction;
pub mod probe_volume;
pub(crate) mod ragdoll;
mod reflection_probe;
mod reflection_plane;
mod render_prefs;
mod save_data;
pub(crate) mod sequence;
mod sky;
mod spline;
mod surface;
pub mod time_of_day;
#[path = "world/time_of_day/clock_world.rs"]
mod time_of_day_clock_world;
pub(crate) mod ui;
mod vehicle_resources;
mod view_filter;
pub mod weather;

pub(crate) use assets::*;
pub(crate) use camera::*;
pub use camera::{sun_angles, sun_dir_from_angles, FAR, FOV_DEG, NEAR};
pub(crate) use fog_volume::*;
pub(crate) use graphs::*;
pub(crate) use hierarchy::*;
pub(crate) use machine::{
    machine_ended_clips, machine_event_record, machine_marker_hits, machine_root_motion_suppressed,
    machine_sync_space_params, machine_transition_requests, MachineEnded,
};
pub(crate) use play::{skin_clip_resolved, skin_source_resolved, AnimSource};
pub(crate) use post_volume::{
    enabled_on_base, PostField, PostLayerIntensities, PostVolumeNode, POST_FIELDS,
    POST_VOLUME_COLOR_FIELD,
};
pub use reflection_probe::{ProbeMode, ReflectionProbeNode};
pub use save_data::{SaveFile, GESAVE_VERSION};
pub use ui::msdf_font_from_gtex;

/// Сущность мира по стабильному id (объект/свет/декаль/эмиттер/частицы/
/// пустышка/камера/пост-вольюм/туманный объём/reflection-проба).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityId {
    Object(u64),
    Light(u64),
    Decal(u64),
    Emitter(u64),
    Particles(u64),
    Group(u64),
    Camera(u64),
    PostVolume(u64),
    FogVolume(u64),
    ReflectionProbe(u64),
}

/// Сущность мира по индексу вектора (для undo-команд префабов).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntitySlot {
    Object(usize),
    Light(usize),
    Decal(usize),
    Emitter(usize),
    Particles(usize),
    Group(usize),
    Camera(usize),
    PostVolume(usize),
    FogVolume(usize),
    ReflectionProbe(usize),
}

/// Снимок значения сущности (undo-команды префабов; всё Clone).
#[derive(Clone, Debug)]
pub enum EntityValue {
    Object(WorldObject),
    Light(PointLight),
    Decal(DecalNode),
    Emitter(AudioEmitter),
    Particles(ParticlesNode),
    Group(GroupNode),
    Camera(CameraNode),
    PostVolume(PostVolumeNode),
    FogVolume(FogVolumeNode),
    ReflectionProbe(ReflectionProbeNode),
}

impl EntityValue {
    /// Стабильный id сущности (поиск связи с шаблоном, undo-снимки).
    pub fn id(&self) -> u64 {
        match self {
            EntityValue::Object(v) => v.id,
            EntityValue::Light(v) => v.id,
            EntityValue::Decal(v) => v.id,
            EntityValue::Emitter(v) => v.id,
            EntityValue::Particles(v) => v.id,
            EntityValue::Group(v) => v.id,
            EntityValue::Camera(v) => v.id,
            EntityValue::PostVolume(v) => v.id,
            EntityValue::FogVolume(v) => v.id,
            EntityValue::ReflectionProbe(v) => v.id,
        }
    }
}

/// Тип кастомного параметра (42a): f32/i32/u32 — 4 байта в блоке буфера.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamKind {
    F32,
    I32,
    U32,
}

impl ParamKind {
    pub fn from_str(s: &str) -> Option<ParamKind> {
        match s {
            "f32" => Some(ParamKind::F32),
            "i32" => Some(ParamKind::I32),
            "u32" => Some(ParamKind::U32),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ParamKind::F32 => "f32",
            ParamKind::I32 => "i32",
            ParamKind::U32 => "u32",
        }
    }
}

/// Кастомный параметр проекта (42a): объявление — имя, тип, дефолт.
/// Имя становится полем WGSL-структуры SurfaceParameters/
/// MaterialParameters (латиница/цифры/подчёркивание).
#[derive(Clone, Debug, PartialEq)]
pub struct CustomParam {
    pub name: String,
    pub kind: ParamKind,
    pub default: f32,
}

/// Layout кастомных параметров проекта (42a): три независимых набора —
/// поверхностный (у каждой поверхности свои значения), материальный
/// (общие для всех поверхностей материала) и глобальный (42e: слова Frame
/// uniform, видны всем графам; v1 — дефолт = значение). Глобален на
/// проект: смена layout — пересборка шейдер-вариантов (как Unigine Save).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CustomParamsLayout {
    pub surface: Vec<CustomParam>,
    pub material: Vec<CustomParam>,
    pub global: Vec<CustomParam>,
}

/// Лимит глобальных параметров (42e): Frame.globals = array<vec4f, 4>.
pub const MAX_GLOBAL_PARAMS: usize = 16;

impl CustomParamsLayout {
    /// Число объявленных параметров набора.
    pub fn len_of(&self, surface: bool) -> usize {
        if surface {
            self.surface.len()
        } else {
            self.material.len()
        }
    }

    /// Размер блока параметров в БАЙТАХ (42b): built-in 16 Б (object_id,
    /// surface_index, instance, material_slot) + 4 Б на параметр, выравнивание
    /// 16 Б минимум (шаг float4).
    pub fn block_size(&self, surface: bool) -> u32 {
        let n = self.len_of(surface) as u32;
        ((16 + 4 * n + 15) / 16 * 16).max(16)
    }

    /// Валидация имён: латиница/цифры/подчёркивание, не пусто, дубликаты
    /// и ключевые слова WGSL недопустимы. Возвращает список ошибок.
    pub fn validate(&self) -> Vec<String> {
        let mut errs = Vec::new();
        for (set, params) in [
            ("surface", &self.surface),
            ("material", &self.material),
            ("global", &self.global),
        ] {
            let mut seen = std::collections::HashSet::new();
            for p in params {
                let ok = !p.name.is_empty()
                    && p.name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_')
                    && !p.name.chars().next().is_some_and(|c| c.is_ascii_digit());
                if !ok {
                    errs.push(format!("{set}: имя «{}» — латиница/цифры/_", p.name));
                }
                if !seen.insert(&p.name) {
                    errs.push(format!("{set}: дубликат «{}»", p.name));
                }
            }
        }
        if self.global.len() > MAX_GLOBAL_PARAMS {
            errs.push(format!(
                "global: параметров {}, лимит {MAX_GLOBAL_PARAMS} (Frame.globals)",
                self.global.len()
            ));
        }
        errs
    }
}

/// Сентинел «материал-ассет потерян»: ссылка на .gmat была (путь в .ges),
/// но файл не читается — extract рисует мадженту
/// ([`MaterialSnapshot::missing_asset`]), инспектор предлагает снять
/// материал. Не равен ни одному uid реестра.
pub const MISSING_MATERIAL_UID: u64 = u64::MAX;

/// Сентинел «шейдер потерян»: ссылка на .gsg/.wgsl была (путь в .ges),
/// но файл не читается/не собирается — extract ведёт материал по дефолтному
/// PBR с розовым альбедо ([`MaterialSnapshot::missing_asset`]), потеря
/// видна в кадре. Не равен ни одному uid реестра.
pub const MISSING_SHADER_UID: u64 = u64::MAX;

/// Материал поверхности (41b): полный слот поверх материала объекта —
/// снимок PBR + uid шейдера + оверрайды sg_params.
#[derive(Clone, Debug)]
pub struct SurfaceMat {
    pub material: MaterialSnapshot,
    pub sg_params: BTreeMap<String, SgParamValue>,
    /// Материал-ассет (.gmat, этап 43): uid — поверхность полностью
    /// определяется ассетом (PBR/текстура/шейдер/параметры); 0 — оверрайд
    /// из полей ниже.
    pub material_asset: u64,
    /// Значения кастомных параметров материального набора (42d): оверрайд
    /// материала поверхности — extract мержит его поверх
    /// дефолтов layout'а; материал объекта не участвует.
    pub material_params: BTreeMap<String, f32>,
    /// Прозрачная поверхность PBR-импорта (alpha blend): секция уходит в
    /// forward-ветку, даже если объект непрозрачный. У SG-поверхностей
    /// прозрачность решает класс графа — флаг игнорируется.
    pub transparent: bool,
}

/// Результат резолва материала-ассета (43): снапшот поверхности —
/// PBR/текстура/прозрачность ассета + резолвнутый uid шейдера + значения.
#[derive(Clone, Debug)]
pub struct ResolvedMaterialAsset {
    /// uid `.gmat` — идентификатор pass-chain материала в кадре.
    pub uid: u64,
    /// false — базовый `shader` не рисуется, материал задан pass-list'ом.
    pub base_pass: bool,
    pub albedo: Vec3,
    pub roughness: f32,
    pub metalness: f32,
    pub emissive: f32,
    pub checker: bool,
    pub transmission: f32,
    /// Сила просвета (backlight, ткань): множитель маски SSS; 1.0 —
    /// максимум (SSS_GAIN в light.wgsl).
    pub sss_gain: f32,
    pub ior: f32,
    pub glass_depth: bool,
    /// Raster face selection for stock PBR. Shader Graph uses its own render state.
    pub cull: graphon_render::shader_graph::SgCull,
    pub texture_layer: u32,
    /// Слои карт (44b): normal/MR — линейный data-массив, emissive —
    /// material-массив (sRGB); 0 — карты нет.
    pub texture_normal_layer: u32,
    pub texture_mr_layer: u32,
    pub texture_emissive_layer: u32,
    /// Карта высот для тесселяции (data-библиотека); 0 — нет.
    pub texture_height_layer: u32,
    /// Тесселяция (материал); None — выключена.
    pub tess: Option<graphon_render::tess::TessSettings>,
    pub transparent: bool,
    /// Порог среза альфы (листва): 0 — выключен.
    pub alpha_cutoff: f32,
    /// Рендер-путь: false — deferred (gbuffer), true — forward (forward_lit).
    pub forward: bool,
    /// Режим среза альфы в forward-пути (hashed alpha test, Wyman'17).
    pub alpha_hashed: bool,
    /// Mesh blend (depth fade): дистанция затухания покрытия у пересечения
    /// с чужой геометрией, метры; 0 — выключен.
    pub fade_distance: f32,
    /// Сырой uid шейдера ассета (.gsg / .wgsl); 0 — дефолтная
    /// PBR-поверхность.
    pub shader: u64,
    pub sg_params: BTreeMap<String, SgParamValue>,
    /// Материальные значения: custom_params ассета.
    pub material_params: BTreeMap<String, f32>,
}

impl World {
    /// Edits change the scene, never the reusable .gmat asset.
    pub(crate) fn set_planar_material_binding(&mut self, material: u64, plane: Option<u64>) {
        if material == 0 { return; }
        if let Some(id) = plane { self.planar_material_bindings.insert(material, id); }
        else { self.planar_material_bindings.remove(&material); }
        self.touch();
    }
}

impl ResolvedMaterialAsset {
    /// Снапшот рендера: ключи страниц нулевые — их расставит resolve_shader.
    pub(crate) fn snapshot(&self) -> MaterialSnapshot {
        MaterialSnapshot {
            albedo: self.albedo,
            roughness: self.roughness,
            metalness: self.metalness,
            emissive_intensity: self.emissive,
            checker: self.checker,
            transmission: self.transmission,
            sss_gain: self.sss_gain,
            ior: self.ior,
            glass_depth: self.glass_depth,
            cull: self.cull,
            texture: self.texture_layer,
            texture_normal: self.texture_normal_layer,
            texture_mr: self.texture_mr_layer,
            texture_emissive: self.texture_emissive_layer,
            tess: self.tess,
            texture_height: self.texture_height_layer,
            alpha_cutoff: self.alpha_cutoff,
            forward: self.forward,
            alpha_hashed: self.alpha_hashed,
            fade_distance: self.fade_distance,
            shader: self.shader,
            sg_params_key: 0,
            sg_statics_key: 0,
            material_asset: self.uid,
            planar_plane_id: None,
            base_pass: self.base_pass,
        }
    }
}

/// Назначение reflection-проб объекту (этап Г плана «отражения
/// объектами сцены»; аналог ReflectionProbeUsage у MeshRenderer в Unity).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ReflectionProbeUsage {
    /// Blend (дефолт): пробы по позиции фрагмента + небо-фолбэк.
    #[default]
    Blend,
    /// Off: пробы на объекте выключены (остаётся SSR/небо).
    Off,
    /// Simple: только якорная проба (`reflection_probe_anchor`).
    Simple,
}

#[derive(Clone, Debug)]
pub struct MeshInstance {
    pub mesh: MeshId,
    pub transform: Mat4,
    /// Трансформация прошлого кадра (velocity); для статики = transform.
    pub prev_transform: Mat4,
    pub material: MaterialSnapshot,
    pub transparent: bool,
    /// Отбрасывает тени (этап 38a): false — объект исключён из теневых
    /// пассов; чекбокс «Отбрасывает тени» в инспекторе.
    pub cast_shadows: bool,
    /// Принудительный LOD-уровень (49b/49c): None — авто (выбор по экранному
    /// размеру); Some(k) — всегда уровень k. Значение с суффикса ссылки
    /// `#base_LODk` ставится при спавне/загрузке сцены; инспектор может
    /// поменять.
    pub lod_override: Option<u8>,
    /// Оверрайды параметров шейдер-графа (SG9): только отличия от дефолтов
    /// ассета .gsg (Unigine .mat). extract мержит их
    /// с дефолтами в uniform-страницу кадра.
    pub sg_params: BTreeMap<String, SgParamValue>,
    /// Материалы поверхностей (41b): индекс поверхности → оверрайд.
    /// Пусто — все поверхности рисуются материалом объекта (единый
    /// indirect-вызов); непусто — extract рисует секции бакетами.
    pub surface_mats: BTreeMap<u32, SurfaceMat>,
    /// Значения кастомных параметров поверхностей (42c): индекс
    /// поверхности → имя → значение. Только отличия от дефолтов layout'а
    /// («Мир → Кастомные параметры»); extract мержит с дефолтами в буфер
    /// блоков. Материальный набор общих правок не имеет (дефолты).
    pub surface_params: BTreeMap<u32, BTreeMap<String, f32>>,
    /// Значения кастомных параметров материального набора (42d): имя →
    /// значение. Приоритет снизу вверх: дефолты layout'а < .gmat
    /// материала < эта карта; у поверхности с оверрайдом вместо неё —
    /// `SurfaceMat::material_params`.
    pub material_params: BTreeMap<String, f32>,
    /// Материал-ассет (.gmat, этап 43): uid — поверхность объекта
    /// полностью определяется ассетом (PBR/текстура/шейдер/параметры),
    /// inline-поля выше игнорируются, как назначенный материал в Unity;
    /// 0 — материал из inline-полей (как раньше).
    pub material_asset: u64,
    /// Морф-веса инстанса (51d): слитые аниматором веса по списку морфов
    /// меша, нормированы в [0..1]; пусто — нет морфов/не анимируется.
    pub morph_weights: Vec<f32>,
    /// Режим reflection-проб объекта (этап Г; Unity ReflectionProbeUsage).
    pub reflection_probes: ReflectionProbeUsage,
    /// Якорная проба для Simple: id ноды `reflection_probe` (0 — нет;
    /// без якоря Simple ведёт себя как Blend).
    pub reflection_probe_anchor: u64,
}

/// Вариант меша типа (runtime, мультимеш): кисть тянет вариант на точку,
/// точка запоминает индекс (`GesGrassPoint::variant`). Материал резолвится
/// тем же каскадом, что у одиночного типа: .gmat → inline → материал хоста.
#[derive(Clone, Debug)]
pub struct ScatterVariant {
    /// Меш инстанса. Авторский `None` (встроенная трава) → MeshId::BLADE.
    pub mesh: MeshId,
    /// Снимок материала варианта (паритет спавна: материал источника меша).
    pub material: Option<MaterialSnapshot>,
    /// uid .gmat (главнее inline-снимка); 0 — ассета нет.
    pub material_asset: u64,
}

/// Тип слоя расселения (runtime, Э7): авторский SceneScatterType с
/// резолвнутыми хэндлами (меши → MeshId, материал → снимок). Числа
/// копируются как есть — кисть, заливка и extract читают их отсюда.
/// Варианты (мультимеш) общие на все точки слоя — выбор на точку.
#[derive(Clone, Debug)]
pub struct ScatterType {
    /// Мультимеш-слой: 1..N вариантов; пустой вектор недопустим (рантайм
    /// всегда держит ≥1, загрузчик нормализует легаси в один вариант).
    pub variants: Vec<ScatterVariant>,
    /// Неотрицательные веса вариантов; пустой список — равные доли.
    pub variant_weights: Vec<f32>,
    /// Целевая плотность кисти/заливки, шт/м².
    pub density: f32,
    /// Минимальная дистанция между точками, м.
    pub spacing: f32,
    /// Фильтр наклона (нормаль к +Y), °; 90 — без фильтра.
    pub slope_max_deg: f32,
    /// Нижний порог наклона, °; 0 — без фильтра.
    pub slope_min_deg: f32,
    /// Случайный масштаб инстанса (хэш точки).
    pub scale_min: f32,
    pub scale_max: f32,
    /// Начальный поворот, ° (после align-to-normal, до случайного ±range).
    pub rot_init: [f32; 3],
    /// Случайный поворот ±°, по осям; [0,180,0] — полный yaw (прежний вид).
    pub rot_range: [f32; 3],
    /// Ориентировать +Y по нормали поверхности.
    pub align_to_normal: bool,
    /// Радиальный фоллофф-масштаб кисти: lerp(center, edge, (d/R)^exp).
    pub brush_center_scale: f32,
    pub brush_edge_scale: f32,
    pub brush_scale_exp: f32,
    /// Добавка ± к масштабу точки (0..1).
    pub rand_scale_offset: f32,
    /// Маска масштаба от шум-текстуры (трипланар, мир/tile); None — выкл.
    pub noise_texture: Option<String>,
    pub noise_min: f32,
    pub noise_max: f32,
    pub noise_tile: f32,
    /// Сдвиг по высоте, м (UE Z Offset): детерминированный lerp(min, max,
    /// хэш точки) в extract — живьём, не запечён: правка двигает стоящие
    /// инстансы. 0/0 — без сдвига (дефолт; старые .ges грузятся как есть).
    pub z_offset_min: f32,
    pub z_offset_max: f32,
}

/// Дефолтный тип «встроенная трава» (Э7): новый хост создаётся с ним же,
/// легаси-поле grass при покраске пользуется этими же числами.
pub fn default_grass_type() -> ScatterType {
    ScatterType {
        variants: vec![ScatterVariant {
            mesh: MeshId::BLADE,
            material: None,
            material_asset: 0,
        }],
        variant_weights: Vec::new(),
        density: 50.0,
        spacing: 0.15,
        slope_max_deg: 90.0,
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
        z_offset_min: 0.0,
        z_offset_max: 0.0,
    }
}

impl Default for ScatterType {
    fn default() -> Self {
        default_grass_type()
    }
}

/// Хост расселения (runtime, Э7): типы с резолвнутыми хэндлами + слои
/// точек (индексы типов общие с авторским видом).
#[derive(Clone, Debug, Default)]
pub struct ScatterHost {
    pub types: Vec<ScatterType>,
    pub layers: Vec<crate::scene::GesScatterLayer>,
}

/// Примитив отладки, отправленный публичным Behavior API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BehaviorDebugPrimitiveKind {
    Ray,
    Force,
    Contact,
}

/// Мировой отладочный отрезок. Рендер/editor overlay может потреблять
/// этот список без знания о конкретном Behavior-графе.
#[derive(Clone, Copy, Debug)]
pub struct BehaviorDebugPrimitive {
    pub kind: BehaviorDebugPrimitiveKind,
    pub start: Vec3,
    pub end: Vec3,
    pub color: Vec3,
    pub expires_at: f32,
}

/// Объект мира: именованная обёртка инстанса. Имя — для панелей и логов,
/// стабильный `id` (этап 14a) — для иерархии (parent), хозяев эмиттеров
/// (attach) и сохранения в файл: переживает save/load и переименования.
/// Clone — снимки для undo/redo-команд редактора (этап 5).
#[derive(Clone, Debug)]
pub struct WorldObject {
    /// Стабильный идентификатор сущности (из файла сцены / new_uid).
    pub id: u64,
    pub name: String,
    /// Родитель по id (иерархия, этап 10 + 14a); None — корень.
    pub parent: Option<u64>,
    /// Локальный трансформ (относительно родителя; у корней = мировой).
    /// instance.transform — КОМПОЗИРОВАННЫЙ мир: весь рендер, выбор и гизмо
    /// читают только его; синхронизируется `recompute_hierarchy`.
    pub local: Mat4,
    pub instance: MeshInstance,
    /// Параметры физики (этап 22): None — сущность вне симуляции. Clone
    /// едет в undo-снимках и префаб-шаблонах вместе с объектом.
    pub physics: Option<graphon_physics::BodyParams>,
    /// Отдельная геометрия для navmesh (_walk): не рендер и не физика.
    pub nav_source: bool,
    /// Ragdoll (В2-15): скин-нода в Play становится физической куклой
    /// (капсулы по костям скелета, см. world/ragdoll.rs).
    pub ragdoll: bool,
    /// Визуальные скрипты (этап 23b): uid'ы загруженных .geb (несколько
    /// на сущность — тикаются в порядке списка). Авторская ссылка
    /// {uid, path} живёт в .ges (scene.rs), здесь — резолв uid.
    pub behavior_graph: Vec<u64>,
    /// Игровой UI канваса (Этап 3, docs/ui.md): rel-путь .gui из
    /// SceneObject.canvas; None — канваса нет. Документ мержится в
    /// единый рантайм UI мира с префиксом `#<id>/` (world/ui.rs rebuild_ui).
    pub canvas: Option<crate::scene::SceneCanvas>,
    /// Оверрайд стартовых значений переменных скрипта (34d) на инстансе.
    pub script_params: std::collections::BTreeMap<String, crate::behavior_graph::BgValue>,
    /// Видимость (этап 24c): false — не рендерится (extract фильтрует),
    /// без физики в Play и без тика поведений. Глаз в «Иерархии».
    pub enabled: bool,
    /// Теги геймплея (этап 45): «player»/«enemy»/«target» — выбор целей
    /// скриптами (HasTag/FindByTag) и AI. Авторские данные: едут в снимки
    /// undo и в .ges.
    pub tags: Vec<String>,
    /// Слой объекта (ПР2): индекс в слоях проекта (0 — «default»). Физика
    /// Play переводит его в collision_layer тела; едет в .ges и в
    /// префаб-патчи (prop «layer»).
    pub layer: u8,
    /// Поле расселения травы (Э1): точки в локальном пространстве объекта
    /// (ездиют с трансформом); кусты рождаются в extract из этих точек.
    /// Авторские данные — едут в undo-снимки и .ges.
    pub grass: Option<crate::scene::GesGrassField>,
    /// Хост расселения (Э7): резолвнутые типы + слои точек (локальные,
    /// ездиют с трансформом). Авторский вид восстанавливается из этого при
    /// сохранении; едут в undo-снимки.
    pub scatter: Option<ScatterHost>,
    /// Звуковые поверхности (footsteps): авторские привязки поверхностей
    /// меша к звуковым материалам; едут в undo-снимки и .ges.
    pub sound_surfaces: crate::scene::SurfaceBindings,
    /// Риг шагов (footsteps): авторские кости стоп и параметры шага; None —
    /// система выключена.
    pub footsteps: Option<crate::scene::FootstepRig>,
    pub interactable: Option<crate::scene::Interactable>,
    pub gameplay: crate::scene::GameplayComponents,
    pub component_metadata: crate::scene::ComponentMetadata,
}

/// Пустышка мира (этап 20): transform-only нода иерархии — носитель детей
/// (объекты/пустышки) и хост attach (звук/частицы). Не рендерится; в файл
/// пишется нодой kind: group (scene::SceneGroup).
#[derive(Clone, Debug)]
pub struct GroupNode {
    /// Стабильный идентификатор сущности (из файла сцены / new_uid).
    pub id: u64,
    pub name: String,

    /// Теги геймплея (как у объектов): HasTag/FindByTag/Chase/фильтры.
    pub tags: Vec<String>,
    /// Родитель по id — объект ИЛИ пустышка; None — корень.
    pub parent: Option<u64>,
    /// Локальный трансформ (относительно родителя; у корней = мировой).
    pub local: Mat4,
    /// Композированный мир (recompute_hierarchy); читают дети и attach.
    pub transform: Mat4,
    pub prev_transform: Mat4,
    /// Визуальные скрипты Play (uid'ы .geb; назначение — DnD из браузера;
    /// тикаются в порядке списка).
    pub behavior_graph: Vec<u64>,
    /// Оверрайд стартовых значений переменных скрипта (34d-паттерн).
    pub script_params: std::collections::BTreeMap<String, crate::behavior_graph::BgValue>,
    /// Игровой UI канваса (Этап 4): как у объектов (world/ui.rs rebuild_ui).
    pub canvas: Option<crate::scene::SceneCanvas>,
    /// Пространственный spline-компонент в локальном пространстве группы.
    pub spline: Option<crate::scene::SceneSpline>,
    pub reflection_plane: Option<crate::scene::SceneReflectionPlane>,
}

impl Default for GroupNode {
    fn default() -> Self {
        GroupNode {
            tags: Vec::new(),
            id: 0,
            name: String::new(),
            parent: None,
            local: Mat4::IDENTITY,
            transform: Mat4::IDENTITY,
            prev_transform: Mat4::IDENTITY,
            behavior_graph: Vec::new(),
            script_params: Default::default(),
            canvas: None,
            spline: None,
            reflection_plane: None,
        }
    }
}

/// Джойнт между телами (52d): рантайм-зеркало `GesJoint` (ось/лимиты —
/// только для revolute).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhysicsJoint {
    pub a: u64,
    pub b: u64,
    pub kind: graphon_physics::JointKind,
    pub anchor_a: Vec3,
    pub anchor_b: Vec3,
}

/// Камера мира (этап 21a): игровая камера сцены — поза, проекция и
/// поведение Play. Участвует в общей parent-child иерархии v2.
/// В файл пишется нодой kind: camera (scene::SceneCameraNode).
#[derive(Clone, PartialEq, Debug)]
pub struct CameraNode {
    pub post_stack: Vec<crate::scene::CameraPostEntry>,
    /// Стабильный идентификатор сущности (из файла сцены / new_uid).
    pub id: u64,
    pub name: String,

    /// Теги геймплея (как у объектов): HasTag/FindByTag/Chase/фильтры.
    pub tags: Vec<String>,
    /// Родитель по id — любой поддерживаемый тип; None — корень.
    /// Циклы исключены reparent-валидацией.
    pub parent: Option<u64>,
    /// Локальный трансформ (относительно родителя; у корней = мировой):
    /// взгляд вдоль −Z (look_at-конвенция).
    pub local: Mat4,
    /// Композированный мир (recompute_hierarchy); читают extract/гизмо.
    pub transform: Mat4,
    /// Вертикальный FOV, градусы (перспектива).
    pub fov: f32,
    pub near: f32,
    pub far: f32,
    /// Перспектива (дефолт) или ортография.
    pub projection: crate::scene::CamProjection,
    /// Полувысота видимой области ортокамеры, м (как orthographicSize Unity).
    pub ortho_size: f32,
    /// Поведение Play: WASD+мышь (летящая камера).
    pub fly: bool,
    /// Скорость полёта, мировых единиц в секунду.
    pub speed: f32,
    /// Чувствительность мыши, rad/px × 1000.
    pub sensitivity: f32,
    /// Активная камера Play (35b, эксклюзивно — как «Main Camera» Unity):
    /// рендер Play идёт из неё. False у всех — откат к правилу «первая fly».
    pub active: bool,
    /// Назначенные визуальные скрипты (.geb, uid'ы — как у объектов,
    /// 35b): тикаются в Play в порядке списка.
    pub behavior_graph: Vec<u64>,
    /// Параметры скрипта (BgRuntime) — как у объектов.
    pub script_params: BTreeMap<String, crate::behavior_graph::BgValue>,
    /// Игровой UI канваса (Этап 4): как у объектов (world/ui.rs rebuild_ui).
    pub canvas: Option<crate::scene::SceneCanvas>,
}

/// Поза игровой камеры в Play (этап 21c): yaw/pitch как у свободной камеры
/// редактора — та же математика camera_dir; `roll` — крен вокруг направления
/// взгляда (радианы, 0 — up мировой Y). Инициализируется из активной
/// камеры-сущности либо из текущей позы редактора.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayCamera {
    pub pos: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
}

/// Параметры прожектора (этап 36). Направление задано углами в конвенции
/// солнца ([`camera::sun_dir_from_angles`]): `pitch: -90` — строго вниз.
/// Внутренний конус (полная яркость) = внешний × (1 − мягкость).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpotParams {
    /// Азимут оси конуса, градусы (от севера по часовой).
    pub yaw: f32,
    /// Высота оси конуса, градусы над горизонтом (может быть < 0).
    pub pitch: f32,
    /// Внешний угол раствора (полный), градусы.
    pub angle_deg: f32,
    /// Мягкость кромки 0..1: 0 — жёсткая кромка, 1 — почти весь конус в
    /// спаде (клампится к 0.95 — внутренний конус строго меньше внешнего).
    pub softness: f32,
}

impl Default for SpotParams {
    fn default() -> Self {
        Self {
            yaw: 0.0,
            pitch: -90.0,
            angle_deg: 30.0,
            softness: 0.5,
        }
    }
}

impl SpotParams {
    /// Единичная ось конуса (куда светит прожектор).
    pub fn dir(self) -> Vec3 {
        camera::sun_dir_from_angles(self.yaw, self.pitch)
    }

    /// Углы из направления (обратное [`Self::dir`]; зенит — вырожден, yaw 0).
    /// Угол раствора/мягкость остаются дефолтными.
    pub fn from_dir(dir: Vec3) -> Self {
        let (yaw, pitch) = camera::sun_angles(dir);
        Self {
            yaw,
            pitch,
            ..Default::default()
        }
    }
}

/// Точечный свет мира. Цвет — АВТОРСКИЙ (без интенсивности): правки
/// редактора и сохранение сцены не теряют исходные данные, интенсивность
/// умножается на extract (у пульса — отдельный множитель). Имя и id —
/// авторские (из сцены): save/load не порождает «Огонь N».
/// `spot: Some` превращает огонь в прожектор (конус; этап 36).
/// С этапа 39 — лист иерархии как камеры (35a): `parent` — объект/пустышка
/// (свет едет вместе с хозяином), ребёнком света никто быть не может.
#[derive(Clone, PartialEq, Debug)]
pub struct PointLight {
    /// Стабильный идентификатор сущности (из файла сцены / new_uid).
    pub id: u64,
    /// Авторское имя из сцены.
    pub name: String,

    /// Теги геймплея (как у объектов): HasTag/FindByTag/Chase/фильтры.
    pub tags: Vec<String>,
    /// Родитель по id — объект ИЛИ пустышка; None — корень. Свет — лист:
    /// родителем сам быть не может (reparent-валидация).
    pub parent: Option<u64>,
    /// Локальный трансформ (относительно родителя; у корней = мировой).
    pub local: Mat4,
    /// Композированный мир (recompute_hierarchy); читают extract/гизмо.
    pub transform: Mat4,
    pub color: Vec3,
    /// Базовая интенсивность из сцены (у аномальных огней — база дыхания).
    pub intensity: f32,
    pub radius: f32,
    /// Дыхание аномальных огней (1.0 в статике; update() пишет волну).
    pub pulse: f32,
    /// Прожектор: ось и углы конуса; None — всенаправленный точечный.
    pub spot: Option<SpotParams>,
    /// Отбрасывает тени (этап 38a): рендер отбирает такие огни в атлас
    /// точечных теней; чекбокс «Тени» в light_rows.
    pub cast_shadows: bool,
    /// Визуальные скрипты Play (uid'ы .geb; назначение — DnD из браузера,
    /// как у объектов/камер). Тикаются в Play в порядке списка.
    pub behavior_graph: Vec<u64>,
    /// Оверрайд стартовых значений переменных скрипта (34d-паттерн).
    pub script_params: std::collections::BTreeMap<String, crate::behavior_graph::BgValue>,
}

impl Default for PointLight {
    fn default() -> Self {
        PointLight {
            tags: Vec::new(),
            id: 0,
            name: String::new(),
            parent: None,
            local: Mat4::IDENTITY,
            transform: Mat4::IDENTITY,
            color: Vec3::ONE,
            intensity: 1.0,
            radius: 10.0,
            pulse: 1.0,
            spot: None,
            cast_shadows: false,
            behavior_graph: Vec::new(),
            script_params: Default::default(),
        }
    }
}

impl PointLight {
    /// Мировая позиция (колонка переноса композита).
    pub fn position(&self) -> Vec3 {
        self.transform.w_axis.truncate()
    }

    /// Мировая ось прожектора: локальные yaw/pitch наследуют поворот
    /// родителя (масштаб не косит направление — нормализация).
    pub fn spot_world_dir(&self) -> Option<Vec3> {
        self.spot.map(|s| {
            self.transform
                .transform_vector3(s.dir())
                .normalize_or_zero()
        })
    }
}

/// Баланс огней-аномалий против солнца (intensity 8.0): исходные цвета ×5-8
/// с радиусами до 8 заливали весь пол цветным светом — солнечные тени не
/// читались. Приглушение применяется в extract() и зеркалится в pathtrace.rs.
pub const POINT_LIGHT_GAIN: f32 = 0.4;
pub const POINT_LIGHT_RADIUS_GAIN: f32 = 0.75;

/// Связь сущности мира с нодой шаблона префаба (этап 14b).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrefabLink {
    pub instance_id: u64,
    /// id ноды в пространстве шаблона (.gesp).
    pub template_id: u64,
}

/// Original authoring intent retained when a template cannot be materialized.
/// No synthetic mesh, template ID, transform or runtime entity is invented.
#[derive(Clone, Debug)]
pub(crate) struct UnresolvedPrefabInstance {
    pub(crate) record: crate::scene::SceneInstance,
    warning: String,
}

/// Живой инстанс префаба: авторские патчи (пишутся в файл как есть),
/// кэш шаблона и список scene-id своих сущностей.
#[derive(Clone, Debug)]
pub struct PrefabInstance {
    pub instance_id: u64,
    /// Имя инстанса (= имя корневой ноды шаблона при спавне).
    pub name: String,
    pub source_uid: u64,
    /// Путь относительно assets/ («prefabs/dom.gesp»).
    pub source_path: String,
    pub patches: Vec<GesPatch>,
    /// Exact source revision used for conflict-safe Apply. Shared across undo snapshots.
    pub(crate) source_bytes: Option<std::sync::Arc<[u8]>>,
    pub(crate) source_dependencies: std::collections::BTreeMap<String, std::sync::Arc<[u8]>>,
    pub(crate) spawn_transform: Mat4,
    /// Кэш шаблона БЕЗ патчей (правки патчей не портят базу).
    pub template: SceneData,
    /// scene-id корневого объекта инстанса.
    pub root_entity: u64,
    /// Все scene-id сущности инстанса (объекты/свет/декали/эмиттеры).
    pub entity_ids: Vec<u64>,
}

/// Какой из двух непрямых осветителей активен (KeyG циклит по кругу).
///
/// Движок рендера получает это состояние двумя bool-флагами снапшота
/// Источник неба сцены (нода «Мир»): процедурный градиент, HDRI .exr или
/// sky-граф .gsg (бейк в equirect каждый кадр). Режим, rel-пути и яркость
/// сериализуются в .ges (settings.sky_mode/sky_env/sky_graph/sky_intensity);
/// декод HDRI и uid графа — runtime, восстанавливаются при загрузке (load.rs).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkyMode {
    #[default]
    Procedural,
    Hdri,
    Graph,
    Atmosphere,
}

/// (`gi_enabled` / `indirect_enabled`) — контракт рендера не меняется, но в
/// мире источник правды ОДИН: раньше два независимых поля давали
/// недостижимое «оба выключены» и врали в заголовке (он читал сырой
/// gi_enabled, хотя extract его уже гасил при webray).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GiMode {
    /// Webray-непрямое освещение: 1 MC-бонс по прокси-BVH (фаза 5e).
    Webray,
    /// SSRTGI «полный картофель» Tiny Glade: 1 косинус-луч на ¼-тексель.
    Ssrtgi,
    /// SSRTGI with full-resolution luma and half-resolution chroma history.
    SsrtgiYcocg,
    /// Directional SH L1, optional baked APV fallback.
    DirectionalSh,
    /// Запечённый объём световых проб (APV этап 1): gi_trace сэмплит
    /// запечённый SH-объём по world-позиции (требует бейк секцией
    /// «Объём проб» узла «Мир»; без запечённого объёма — чёрный GI).
    ProbeVolume,
    /// Непрямой свет выключен вовсе (ambient из проб в свет-пассе живёт
    /// и в этом режиме — если объём запечён).
    Off,
}

impl GiMode {
    /// Цикл G: Webray → SSRTGI RGB → SSRTGI YCoCg → Directional SH → APV → Off.
    pub fn next(self) -> Self {
        match self {
            GiMode::Webray => GiMode::Ssrtgi,
            GiMode::Ssrtgi => GiMode::SsrtgiYcocg,
            GiMode::SsrtgiYcocg => GiMode::DirectionalSh,
            GiMode::DirectionalSh => GiMode::ProbeVolume,
            GiMode::ProbeVolume => GiMode::Off,
            GiMode::Off => GiMode::Webray,
        }
    }

    /// Имя для заголовка окна/лога.
    pub fn name_ru(self) -> &'static str {
        match self {
            GiMode::Webray => "webray",
            GiMode::Ssrtgi => "SSRTGI RGB",
            GiMode::SsrtgiYcocg => "SSRTGI YCoCg",
            GiMode::DirectionalSh => "Directional SH L1",
            GiMode::ProbeVolume => "объём проб",
            GiMode::Off => "выкл",
        }
    }

    /// Ключ для env (`GRAPHON_GI_MODE=`).
    pub fn as_key(self) -> &'static str {
        match self {
            GiMode::Webray => "webray",
            GiMode::Ssrtgi => "ssrtgi",
            GiMode::SsrtgiYcocg => "ssrtgi_ycocg",
            GiMode::DirectionalSh => "directional_sh",
            GiMode::ProbeVolume => "probevolume",
            GiMode::Off => "off",
        }
    }

    /// Разбор env-значения (`GRAPHON_GI_MODE`); регистр не важен.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "webray" | "indirect" | "1" => Some(GiMode::Webray),
            "ssrtgi_ycocg" | "ycocg" => Some(GiMode::SsrtgiYcocg),
            "ssrtgi" | "gi" => Some(GiMode::Ssrtgi),
            "directional_sh" | "sh" | "sh_l1" => Some(GiMode::DirectionalSh),
            "probevolume" | "probe_volume" | "probes" | "apv" => Some(GiMode::ProbeVolume),
            "off" | "none" | "0" => Some(GiMode::Off),
            _ => None,
        }
    }
}

/// Глобальные настройки звука (панель «Звук», сцена): зеркало
/// graphon_audio::AudioSettings живёт в мире — источник правды один.
pub type AudioSettings = graphon_audio::AudioSettings;

/// Эмиттер звука (этап 11b): точка мира, играющая буфер из библиотеки.
/// С этапа 39 — полный родитель как AudioSource в Unity: `parent` —
/// объект/пустышка, наследуется ЛОКАЛЬНЫЙ трансформ целиком (бывший
/// `attach` наследовал только позицию хозяина). Данные авторские (как у
/// огней): позиция хозяина НЕ запекается.
#[derive(Clone, PartialEq, Debug)]
pub struct AudioEmitter {
    pub source: crate::scene::AudioSourceSettings,
    /// Стабильный идентификатор сущности (из файла сцены / new_uid).
    pub id: u64,
    pub name: String,

    /// Теги геймплея (как у объектов): HasTag/FindByTag/Chase/фильтры.
    pub tags: Vec<String>,
    /// Ключ буфера в библиотеке звука («procedural:ping» или путь WAV).
    pub buffer: String,
    /// Шина аудио-микшера (имя из project.gproj; пусто — напрямую
    /// в мастер). Неизвестная шина даёт множитель 1.0.
    pub bus: String,
    /// Родитель по id — объект ИЛИ пустышка; None — корень. Эмиттер —
    /// лист иерархии: родителем сам быть не может (reparent-валидация).
    pub parent: Option<u64>,
    /// Локальный трансформ (относительно родителя; у корней = мировой).
    pub local: Mat4,
    /// Композированный мир (recompute_hierarchy); читают аудио-кадр/гизмо.
    pub transform: Mat4,
    pub gain: f32,
    pub pitch: f32,
    pub looping: bool,
    /// Дистанция начала затухания (до неё громкость полная).
    pub reference_distance: f32,
    /// Дистанция полной тишины.
    pub max_distance: f32,
    /// Громкость сенда в реверб-слот (0..1).
    pub send_reverb: f32,
    /// Громкость сенда в эхо-слот (0..1): «эхо дерева громче/тише».
    pub send_echo: f32,
    /// Окклюзия 0..1 — глушит прямой канал (11e: фактор из raycast/BVH).
    pub occlusion: f32,
}

impl AudioEmitter {
    /// Мировая позиция (колонка переноса композита).
    pub fn position(&self) -> Vec3 {
        self.transform.w_axis.truncate()
    }
}

/// Партикл-система (этап 17): авторские данные ноды. С этапа 39 — полный
/// родитель (как у эмиттера звука): `parent` — объект/пустышка, вместо
/// бывших attach+pos. Поведение — [`crate::particles::ParticleParams`].
/// Runtime-состояние симуляции (пулы, время) живёт в
/// [`World::particle_sim`] и не сериализуется.
#[derive(Clone, PartialEq, Debug)]
pub struct ParticlesNode {
    /// Стабильный идентификатор сущности (из файла сцены / new_uid);
    /// он же seed симуляции — одинаковые системы детерминированы.
    pub id: u64,
    pub name: String,

    /// Теги геймплея (как у объектов): HasTag/FindByTag/Chase/фильтры.
    pub tags: Vec<String>,
    /// Родитель по id — объект ИЛИ пустышка; None — корень. Система —
    /// лист иерархии: родителем сам быть не может (reparent-валидация).
    pub parent: Option<u64>,
    /// Локальный трансформ (относительно родителя; у корней = мировой).
    pub local: Mat4,
    /// Композированный мир (recompute_hierarchy); читают симуляция/гизмо.
    pub transform: Mat4,
    pub params: crate::particles::ParticleParams,
}

impl ParticlesNode {
    /// Мировая точка системы (колонка переноса композита).
    pub fn position(&self) -> Vec3 {
        self.transform.w_axis.truncate()
    }
}

/// Декаль мира (этап 39): обёртка для иерархии — [`DecalSnapshot`] — тип
/// рендера и не знает ни стабильного id, ни родителя. Позиция/поворот/
/// масштаб живут в `local`/`transform`; цвет/альфа/шероховатость и
/// композит (model/inv_model) — в `snapshot`. Имени нет (как и было):
/// в дереве показывается «Декаль {id}».
#[derive(Clone, Debug)]
pub struct DecalNode {
    /// Стабильный идентификатор сущности (из файла сцены / new_uid).
    pub id: u64,

    /// Теги геймплея (как у объектов): HasTag/FindByTag/Chase/фильтры.
    pub tags: Vec<String>,
    /// Родитель по id — объект ИЛИ пустышка; None — корень. Декаль —
    /// лист иерархии: родителем сам быть не может (reparent-валидация).
    pub parent: Option<u64>,
    /// Локальный трансформ (относительно родителя; у корней = мировой).
    pub local: Mat4,
    pub snapshot: DecalSnapshot,
    /// Материал декали (.gdm, 50b): ссылка на ассет; слои/флаги уже
    /// резолвлены в snapshot при загрузке/назначении. None — цветное пятно.
    pub material: Option<crate::scene::GesRef>,
}

/// Одноразовый звук поведений (37b): запрос в очередь мира; главный
/// цикл дренирует её в AudioSystem::play_oneshot после update.
#[derive(Clone, Debug)]
pub struct PlaySoundRequest {
    /// Ключ буфера в библиотеке («assets/sounds/x.wav», «procedural:ping»).
    pub buffer: String,
    /// Шина микшера (пусто — мастер); множитель применяется при дрене
    /// очереди в app до play_oneshot.
    pub bus: String,
    pub pos: Vec3,
    pub gain: f32,
    pub pitch: f32,
    /// Регион воспроизведения, секунды; `(0.0, 0.0)` — целиком.
    pub trim: (f32, f32),
    /// Дистанции и голосовой бюджет; дефолт — прежний behavior one-shot.
    pub options: graphon_audio::OneShotOptions,
}

/// Запрос вибрации геймпада (хвост волны 4.14): моторы 0..1 и длительность.
/// Графы кладут в очередь мира, main дренит её в gilrs ff после update.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PadRumbleRequest {
    /// Сильный мотор (низкочастотный), 0..1.
    pub strong: f32,
    /// Слабый мотор (высокочастотный), 0..1.
    pub weak: f32,
    /// Длительность, секунды.
    pub seconds: f32,
}

/// Луп-звук поведений (37b): рантайм-only, в .ges не пишется и в снимок
/// Play не входит. Позиция каждый кадр берётся у живого хозяина в
/// audio_frame — умерший хозяин выбрасывает источник (sync_emitters
/// аудиосистемы погасит его автоматически).
#[derive(Clone, Debug)]
pub struct BgSound {
    /// Стабильный ключ источника «bg:<id сущности>:<нода>».
    pub name: String,
    /// Ключ буфера в библиотеке.
    pub buffer: String,
    /// Шина микшера (пусто — мастер).
    pub bus: String,
    /// Сущность-хозяин (id): позиция источника и цель SetVolume/StopSound.
    pub owner: u64,
    pub gain: f32,
    pub pitch: f32,
    /// Зацикленный регион, секунды; `(0.0, 0.0)` — целиком.
    pub trim: (f32, f32),
}

/// Аниматор скин-объекта (этап 13d, слои — этап 31a): слоёный контроллер
/// клипов для одного инстанса. Плейбек — состояние времени, не авторские
/// данные: в undo и сохранение сцены не входит (как pulse у огней).
#[derive(Clone)]
pub struct Animator {
    /// Индекс инстанса в `instances` (порядок стабилен в кадре).
    pub instance: usize,
    /// Меш со скином: скелет и клипы — из ассета библиотеки.
    pub mesh: MeshId,
    pub controller: LayeredAnimator,
    /// NLA-композиция (.genla, монтаж поверх клипов контроллера):
    /// оценивается в extract поверх `local_pose`, тикается в update
    /// вместе с контроллером. Назначение из сцены — поле
    /// `GesNode::animation_nla`.
    pub nla: Option<NlaPlayback>,
    /// Анимационная машина (.geam, пассивный список записей с кривыми
    /// смешивания): ноды «Машина: играть/остановить» переводят стек
    /// клипов базового слоя по кривым записей. Назначение из сцены —
    /// поле `GesNode::animation_machine`.
    pub machine: Option<MachinePlayback>,
    /// Явно привязанный скелет (.gskel/.gesk, uid ассета): регдолл/ИК/
    /// NLA-оценка берут его через `pick_skeleton` (world/anim.rs), если
    /// раскладка совпадает со скелоном скина (число костей + имена +
    /// родители; чужая раскладка — ретаргет, фолбэк на скелон скина).
    /// None — скелет из скина меша, как раньше. Назначение из сцены —
    /// поле `GesNode::skeleton`.
    pub skeleton_asset: Option<u64>,
}

/// Плейбек NLA-композиции на аниматоре: uid ассета в `World::nla_assets`
/// + фазовые часы (секунды от начала композиции).
#[derive(Clone, Debug, PartialEq)]
pub struct NlaPlayback {
    pub asset: u64,
    pub time: f32,
    pub playing: bool,
    pub speed: f32,
    /// Скорости костей м/с (по имени) для скоростного гейта шума —
    /// считаются в update из позы контроллера (до NLA), иначе гейт
    /// зашумлял бы собственный сигнал. Пусто — гейт даёт 0 (неподвижно).
    pub bone_speeds: std::collections::HashMap<String, f32>,
    /// Рантайм-цели ИК-стрипов с целью «скрипт» (`NlaIkTarget::Runtime`):
    /// ключ — имя стрипа; пишет нода графа поведения «Цель IK NLA»
    /// (`bg_set_nla_ik_target`), тикает фейд-веса update, читается
    /// в extract через контекст оценки. Записи снятых оверрайдов живут,
    /// пока вес не дотикает до нуля (плавный отвод).
    pub ik_overrides: std::collections::HashMap<String, graphon_render::nla::NlaIkOverride>,
    /// Захваченные мировые пины ИК-стрипов с целью «пин» (`Pin`): ключ —
    /// имя стрипа; точка захватывается на входе в окно стрипа (конец
    /// цепи, прижатый к полу рейкастом) и держится, пока окно активно.
    pub pins: std::collections::HashMap<String, glam::Vec3>,
    /// Поза контроллера прошлого кадра (для дельт скоростей).
    prev_pose: Option<Vec<graphon_render::anim::LocalTransform>>,
}

/// Привязка анимационной машины (.geam) к аниматору: uid ассета в
/// `World::machines`. Кривые хранит сам ассет — playback несёт только
/// книжку авто-переходов (Этап B): `auto_fired` — клипы, чей конец уже
/// дал событие/переход в этом «включении»; повторный вход клипа снимает
/// отметку (apply_machine_plan), иначе детект спамил бы каждый кадр
/// (не-луп держит время клампнутым на конце). Этап D: `current` — запись
/// графа состояний (последний успешный вход), `params` — рантайм-значения
/// параметров (сброс при назначении/входе в Play).
#[derive(Clone, Debug, PartialEq)]
pub struct MachinePlayback {
    pub asset: u64,
    pub(crate) auto_fired: Vec<usize>,
    /// Текущее состояние (имя последней вошедшей записи) — точка отсчёта
    /// условных переходов. None — машина ещё ни во что не входила.
    pub(crate) current: Option<String>,
    /// Предыдущее состояние — для подсветки последнего перехода в редакторе.
    pub(crate) previous: Option<String>,
    /// F5: нормированная фаза активного источника на прошлом шаге — детект
    /// пересечения exit-time, включая wrap лупа. Очищается до активных
    /// клипов и спейсов слоя.
    pub(crate) exit_seen: std::collections::BTreeMap<AnimSource, f32>,
    /// Рантайм-значения параметров графа состояний (Этап D). Ключ —
    /// имя параметра; инициализация — дефолты ассета в `set_machine`.
    pub(crate) params: std::collections::BTreeMap<String, crate::anim_machine::MachineParamValue>,
    /// Этап E: последнее виденное время клипа-источника записи (сек) —
    /// точка отсчёта пересечений маркеров. Ключ — индекс клипа; книжка
    /// чистится до активных клипов слоя каждый кадр (machine_marker_hits):
    /// выпавший клип при повторном входе получает «первый кадр» —
    /// маркер в t=0 срабатывает сразу (как у клип-событий).
    pub(crate) marker_seen: std::collections::BTreeMap<usize, f32>,
    /// Этап H: активная вложенная машина текущей записи. Дочерний playback
    /// имеет собственные current/params/книжки и работает на слое родителя.
    pub(crate) child: Option<Box<MachinePlayback>>,
    /// Индекс последнего автоматического перехода в своём ассете — live-
    /// подсветка в редакторе. Ручной вход и auto-next очищают отметку.
    pub(crate) last_transition: Option<usize>,
}

impl MachinePlayback {
    pub fn new(asset: u64) -> Self {
        Self {
            asset,
            auto_fired: Vec::new(),
            current: None,
            previous: None,
            exit_seen: std::collections::BTreeMap::new(),
            params: std::collections::BTreeMap::new(),
            marker_seen: std::collections::BTreeMap::new(),
            child: None,
            last_transition: None,
        }
    }
}

impl NlaPlayback {
    pub fn new(asset: u64) -> Self {
        Self {
            asset,
            time: 0.0,
            playing: true,
            speed: 1.0,
            bone_speeds: std::collections::HashMap::new(),
            ik_overrides: std::collections::HashMap::new(),
            pins: std::collections::HashMap::new(),
            prev_pose: None,
        }
    }
}

/// Маршрутизация ввода между игрой и UI (Этап 1, docs/ui.md; per-canvas
/// режимы — с компонентом Canvas, Этап 3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UiInputMode {
    /// Ввод получает только игра.
    Game,
    /// UI поглощает попадания, промахи доходят до игры.
    #[default]
    Ui,
    /// И UI, и игра получают ввод.
    GameAndUi,
}

/// Фейд смены сцены (11-20): тикается в play_bg_tick; своп на чёрной
/// точке (Out→In), проявление новой сцены за in_dur.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneFade {
    /// rel-путь .ges, который подставится в scene_load_request на точке.
    pub rel: String,
    /// Секунды в текущей фазе.
    pub t: f32,
    /// Длительность затемнения, с (>0).
    pub out_dur: f32,
    /// Длительность проявления, с (>0).
    pub in_dur: f32,
    pub phase: SceneFadePhase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneFadePhase {
    /// Затемнение старой сцены; конец фазы — своп.
    Out,
    /// Проявление новой сцены.
    In,
}

impl SceneFade {
    pub fn new(rel: &str, dur_s: f32) -> Self {
        Self {
            rel: rel.to_string(),
            t: 0.0,
            out_dur: dur_s,
            in_dur: dur_s,
            phase: SceneFadePhase::Out,
        }
    }

    /// Альфа чёрного квада 0..1 (линейная; под своп Out даёт ровно 1).
    pub fn alpha(&self) -> f32 {
        match self.phase {
            SceneFadePhase::Out => (self.t / self.out_dur).min(1.0),
            SceneFadePhase::In => (1.0 - self.t / self.in_dur).max(0.0),
        }
    }
}

pub(crate) type NavRequestKey = (u64, u64, u32);

#[derive(Clone, Copy)]
pub(crate) struct NavRequest {
    pub from: Vec3,
    pub to: Vec3,
}

/// TTL готового ответа навигации. Ответ живёт, пока нода не заберёт его:
/// LOD-граф тикается редко (`tick_interval`/`lod_interval` до
/// [`graphon_behavior::BG_MAX_TICK_INTERVAL`] = 10 с), поэтому короткий TTL
/// протухал раньше тика и граф не просыпался. 30 с — 3× запас над максимумом.
pub(crate) const NAV_READY_TTL: f32 = 30.0;

/// Owned result produced by the navigation worker pool. It deliberately
/// contains no references to World: applying the result is a main-thread
/// operation in `process_nav_requests`.
pub(crate) struct NavTaskResult {
    pub key: NavRequestKey,
    pub to: Vec3,
    pub path: Option<crate::nav::NavDetailedPath>,
}

pub(crate) struct NavReady {
    pub to: Vec3,
    pub path: Option<crate::nav::NavDetailedPath>,
    /// TTL против осиротевших ответов из уже неактивной ветки.
    pub expires_at: f32,
    /// Граф уже разбужен этим ответом: повторно LOD-тик не форсируем,
    /// иначе непотреблённый ответ держал бы граф в покадровом темпе весь TTL.
    pub woke: bool,
}

/// Игровой мир: симуляция.
pub struct World {
    /// Имя сцены (из файла/демо) — панель и заголовок редактора.
    pub scene_name: String,
    /// Stage 21 authoring map; stable node IDs survive Save/Load/Prefab/Stop.
    pub deformable_scene:
        std::collections::BTreeMap<u64, crate::deformable_assets::SceneDeformableComponents>,
    /// Runtime-only, shared loaded assets; rebuilt at Play and dropped at Stop.
    pub deformable_play: Option<crate::deformable_assets::DeformablePlayState>,
    pub deformable_load_error: Option<String>,
    /// Original meshes and IDs for isolated per-object deformation streams.
    pub(crate) play_deformable_original_meshes: Option<Arc<MeshLibrary>>,
    pub(crate) play_deformable_mesh_aliases:
        std::collections::BTreeMap<u64, graphon_render::mesh::MeshId>,
    /// Путь, откуда загружена сцена (дефолт сохранения Ctrl+S); пусто,
    /// если мир собран from_scene напрямую (тесты).
    pub scene_path: String,
    // A Play transition keeps the editor path intact for Stop and Ctrl+S.
    play_scene_path: Option<String>,
    /// Ошибка загрузки начальной сцены (битый файл/капы) — редактор
    /// показывает её окном. None — старт штатный.
    pub scene_load_error: Option<String>,
    /// Настройки проекта (project.gproj, ПР1): имя, стартовая сцена,
    /// сцены билда, слои, матрица коллизий слоёв, словарь тегов. Не
    /// контент сцены — переживают смену сцены, undo не касаются.
    pub project: crate::project::ProjectSettings,
    /// Ошибка загрузки project.gproj (битый файл) — тем же окном отчёта,
    /// что и ошибка сцены. Файла нет — дефолтный проект, ошибки нет.
    pub project_load_error: Option<String>,
    /// Путь файла проекта (куда пишет write-through окна «Проект»):
    /// GRAPHON_PROJECT или project.gproj рядом с assets/. Переживает
    /// смену сцены вместе с project.
    pub project_path: std::path::PathBuf,
    /// Реестр uid ассетов (этап 14a): скан assets/ на старте и после
    /// импорта; сцены резолвят ссылки «uid + путь» через него.
    pub assets: crate::asset_ids::AssetRegistry,
    /// Ассет-база (этап 15a): отпечатки содержимого + список изменившихся
    /// со прошлого скана (стартовая проверка и вотчер).
    pub asset_db: crate::asset_db::AssetDatabase,
    /// Библиотека мешей сцены (этап 7): процедурные + файловые (glTF).
    pub meshes: Arc<MeshLibrary>,
    /// Библиотека альбедо-текстур (этап 7b): слой 0 — белый.
    pub textures: Arc<TextureLibrary>,
    /// Библиотека карт данных (44b): normal/MR — ЛИНЕЙНАЯ (без sRGB-декода
    /// GPU: данные, не цвет); слой 0 — нейтральный (нормаль +Y, MR = 0).
    pub textures_data: Arc<TextureLibrary>,
    /// Библиотека звука (этап 11b): процедурные тоны + WAV сцены.
    pub audio_buffers: Arc<graphon_audio::AudioLibrary>,
    /// Ключи звуков, которых нет на диске: `ensure_audio_buffer` не
    /// перечитывает их и не warn-ит повторно на каждом кадре скраба.
    pub(crate) missing_audio_buffers: std::collections::BTreeSet<String>,
    /// Equirect-окружения нод «Окружение (equirect)» (SG26f): ленивая
    /// регистрация по пути (декод .exr/.hdr при первом запекании);
    /// RefCell — bake_graph(&self), extract каждый кадр. Индекс слоя едет
    /// в snapshot.sg_envs, рентер заливает сменившиеся ключи.
    pub sg_envs: std::cell::RefCell<crate::sky_env::SgEnvRegistry>,
    /// Эмиттеры звука (этап 11b): что звучит и где.
    pub emitters: Vec<AudioEmitter>,
    /// Луп-звуки поведений (37b): рантайм-only, гасятся в stop_play.
    pub bg_sounds: Vec<BgSound>,
    /// Explicit Play/Stop overrides for authored sources; never serialized.
    /// Stable entity ID → flat slot in the last resolved hierarchy. Always validate the live ID.
    pub(crate) hierarchy_ordinals: HashMap<u64, usize>,
    pub(crate) audio_source_transport: HashMap<u64, (bool, u64)>,
    /// Очередь one-shot звуков поведений (37b): дренирует main после
    /// world.update (в AudioSystem::play_oneshot).
    pub play_sound_requests: Vec<PlaySoundRequest>,
    /// Очередь вибрации геймпада (хвост 4.14): дренирует main в gilrs ff
    /// после world.update (паттерн play_sound_requests).
    pub pad_rumble_requests: Vec<PadRumbleRequest>,
    /// Запросы «Сохранить игру» из графов (Э2 сейвы): дренируются в конце
    /// play_bg_tick — world.save_to_file(saves/<слот>.gesave).
    pub save_requests: Vec<String>,
    /// Запрос «Загрузить игру» (Э2 сейвы): один на тик, последний выигрывает.
    pub load_request: Option<String>,
    /// Запрос «Загрузить сцену» (Б6): rel-путь .ges; применяется после
    /// сейвов — замена контента мира + заново старт Play.
    pub scene_load_request: Option<String>,
    /// Фейд смены сцены (11-20, пин «фейд, с» ноды load-scene): пока Some —
    /// экран темнеет/проявляется через UI-рантайм (квад поверх всего),
    /// своп выполняется на чёрной точке Out→In. Тикается в play_bg_tick,
    /// чистится stop_play.
    pub scene_fade: Option<SceneFade>,
    /// Запрос «Выйти из приложения» (quit-app): ставится в тике, дренирует
    /// main после world.update — плеер закрывается, редактор стопит Play.
    pub quit_request: bool,
    /// Запрос смены курсора (нода ui-set-cursor): один на тик, последний
    /// выигрывает. Дренирует main в конце кадра — CursorManager (курсор
    /// ставится на окно, поэтому через request: декод+create_custom_cursor
    /// нужен ActiveEventLoop). None — системный курсор.
    pub cursor_request: Option<crate::cursor::CursorSpec>,
    /// Запрос захвата/освобождения курсора (нода ui-cursor-captured): один на
    /// тик. false — отпустить grab (меню с кликабельным UI в Play), true —
    /// захватить обратно. Авто-возврат бесплатен: вход в Play захватывает,
    /// выход отпускает (app.rs).
    pub cursor_capture_request: Option<bool>,
    /// Last explicit UI graph policy survives the window consuming the request.
    graph_cursor_capture: Option<bool>,
    /// Партикл-системы (этап 17): авторские ноды; пулы симуляции — в
    /// `particle_sim` (кадр снапшота — `particle_frame`). Симуляция и
    /// рендер гасятся флагом (A/B-фототесты GRAPHON_PARTICLES=0).
    pub particles_enabled: bool,
    pub particles: Vec<ParticlesNode>,
    /// Пустышки (этап 20): transform-only ноды иерархии — не рендерятся,
    /// но участвуют в композиции и адресуются как сущности.
    pub groups: Vec<GroupNode>,
    /// Камеры сцены (этап 21a): Play рендерит из активной — первая
    /// «летающая» (fly), иначе первая в списке; без камер — редакторская.
    pub cameras: Vec<CameraNode>,
    /// Смотреть через камеру сцены (35c, Edit-режим — как «render through
    /// camera» Unigine): вьюпорт рендерит из этой камеры-сущности (её
    /// fov/near/far). None — редакторская камера. Навигация редактора
    /// (RMB/WASD) автоматически выключает просмотр.
    pub view_camera: Option<u64>,
    /// Режим Play (этап 21c): сцена тикает как игра, рендер из игровой
    /// камеры, редакторский ввод отключён (Esc/F5 — выход). Правки мира
    /// при выходе откатываются снимком [`World::snapshot`].
    pub playing: bool,
    /// Гравитация Play-симуляции (этап 22, из настроек сцены).
    pub physics_gravity: Vec3,
    /// Джойнты между телами (52d, из настроек сцены): id сторон, вид,
    /// якоря в локале тел. Заводятся в start_play у тел с payload.
    pub physics_joints: Vec<PhysicsJoint>,
    /// Туман (этап 24d + ленты «река/слой»): глобальный exp-профиль, ветер,
    /// шум — из настроек сцены; мир держит снапшотный тип напрямую.
    pub fog: graphon_render::snapshot::FogSettingsSnapshot,
    /// Текстура шума тумана: rel-путь + luma8-пиксели (декод — загрузчик
    /// сцены и пикер UI, контракт как у sky_env).
    pub fog_noise: Option<crate::fog_noise::FogNoiseState>,
    /// Authored scene-only data, including retired inputs retained on an explicit save.
    pub(crate) fog_authored: crate::scene::SceneFogSettings,
    pub(crate) legacy_fog_pref: bool,
    pub fog_migration_warning: Option<String>,
    /// Экспозиция композита (этап 24d, из настроек сцены).
    pub exposure: f32,
    /// Параметры пост-стека (Beautify-каталог): bloom/DoF/грейд/оптика.
    pub post: PostSettingsSnapshot,
    pub(crate) local_post_assets: local_post_assets::LocalPostAssets,
    pub(crate) scene_lut: SceneLut,
    pub(crate) scene_dirt: SceneDirt,
    pub(crate) cloud_thickness: cloud_thickness::CloudThicknessMap,
    /// Кастомные параметры проекта (42a): layout surface/material —
    /// проектная настройка, читается кодогеном и параметр-буфером кадра.
    pub custom_params: CustomParamsLayout,
    /// Физический мир Play (этап 22): строится в start_play, шагает в
    /// update фиксированными шагами, тело → трансформ объекта. None вне
    /// Play (физика — только в игре, редактор статичен).
    play_physics: Option<graphon_physics::ReplayWorld>,
    /// Immutable last Jolt fixed-step collider snapshot for the deformable GPU bridge.
    /// Populated only in Play, with both poses for substep interpolation.
    play_deformable_colliders: Vec<graphon_physics::DeformableColliderProxy>,
    /// Ragdoll (В2-15): куклы скин-нод с флагом ragdoll, построенные в
    /// start_play (ключ — индекс в instances). Очищаются на стопе.
    ragdolls: std::collections::HashMap<usize, ragdoll::Ragdoll>,
    /// Актуальные костные позы активных кукол (ключ — индекс инстанса;
    /// палитра скиннинга в extract подменяет ими анимационную позу).
    ragdoll_poses: std::collections::HashMap<usize, Vec<graphon_render::anim::LocalTransform>>,
    /// Накопитель фиксированного шага физики (1/60).
    physics_accum: f32,
    /// Поведения Play (этап 23): id сущности → рантайм-состояния. Заводится
    /// в start_play, тикается в update (только в Play).
    /// Визуальные скрипты Play (этап 23b): скомпилированные планы + их
    /// состояние, по одной записи на сущность с назначенным .geb.
    pub(crate) play_bg: std::collections::VecDeque<PlayBg>,
    /// Параллельное исполнение только явно LOCAL-планов. Переключатель
    /// runtime: serial fallback всегда остаётся доступен.
    pub behavior_multithreading: bool,
    /// Diagnostic/A-B override: dispatch eligible graphs to workers even
    /// for singleton or inexpensive batches (default false = adaptive).
    pub behavior_force_parallel: bool,
    /// 0 = Auto, иначе целевое число persistent Behavior workers.
    pub behavior_worker_threads: usize,
    pub(crate) behavior_executor: crate::background::BatchExecutor,
    pub(crate) behavior_snapshot_cache:
        Option<std::sync::Arc<crate::behavior_graph::BgWorldSnapshot>>,
    behavior_owner_slots: std::collections::HashMap<u64,EntitySlot>,
    pub(crate) behavior_meta_cache: std::collections::HashMap<u64, play::BgEntityMeta>,
    pub(crate) behavior_batch_cache: play::BgLocalBatch,
    pub(crate) behavior_results_cache:
        Vec<Result<play::BgLocalJobResult, crate::background::BatchError>>,
    pub(crate) behavior_command_pool: Vec<Vec<crate::behavior_graph::BgCommand>>,
    pub(crate) behavior_async_executor: Option<crate::background::BackgroundExecutor>,
    pub(crate) behavior_async_sequence: u64,
    pub(crate) behavior_fixed_active: bool,
    /// A* pathfinding через background pool; false оставляет диагностический
    /// синхронный fallback с тем же per-frame budget.
    pub behavior_async_navigation: bool,
    /// Диагностика Play-сессии.
    pub behavior_parallel_jobs: usize,
    pub behavior_parallel_batches: usize,
    pub behavior_serial_jobs: usize,
    pub behavior_parallel_wall_ms: f32,
    pub behavior_serial_wall_ms: f32,
    /// Временные world-space debug-примитивы из Behavior API.
    pub(crate) behavior_debug_draw: Vec<BehaviorDebugPrimitive>,
    /// Latest immutable fixed-step report for each chassis (Play only).
    /// Values are not inferred by the editor and cannot diverge from tire forces.
    pub vehicle_telemetry:
        std::collections::HashMap<u64, graphon_behavior::vehicle_debug::VehicleTelemetry>,
    pub(crate) vehicle_advanced: ui::AdvancedModeState,
    vehicle_resources: std::collections::HashMap<u64, vehicle_resources::VehicleResources>,
    pub(crate) vehicle_drivetrain_commands:
        std::collections::HashMap<u64, Vec<graphon_behavior::vehicle::DrivetrainCommand>>,
    /// grounded последнего шага персонажа (bg_move_character пишет,
    /// character_grounded отвечает IsGrounded-нода behavior-графа).
    pub(crate) bg_grounded: std::collections::HashMap<u64, bool>,
    /// Author id объекта опоры последнего CharacterMove; внутренний BodyId
    /// за пределы physics не выходит.
    pub(crate) bg_ground_entity: std::collections::HashMap<u64, u64>,
    /// Групповые переменные отрядов Play: (тег группы, ключ) → значение.
    /// Живут сессию Play, общие для всех сущностей тега; сбрасываются на
    /// входе и выходе из Play и переживают сейв/загрузку Play.
    pub(crate) bg_group_vars:
        std::collections::BTreeMap<(String, String), crate::behavior_graph::BgValue>,
    /// Занятые слоты вокруг целей (нода «Занять слот»): target → заявки
    /// (агент, индекс кольца, срок жизни). TTL — игровое время Play;
    /// переживают сейв/загрузку вместе с групповым blackboard.
    pub(crate) bg_slots: std::collections::HashMap<u64, Vec<graphon_behavior::BgSlotClaim>>,
    /// Очередь запросов путей. A* исполняется на выделенном persistent
    /// worker pool; World только ставит owned-задачи и применяет готовые
    /// результаты на main thread.
    pub(crate) nav_requests: std::collections::HashMap<NavRequestKey, NavRequest>,
    pub(crate) nav_queue: std::collections::VecDeque<NavRequestKey>,
    pub(crate) nav_ready: std::collections::HashMap<NavRequestKey, NavReady>,
    pub(crate) nav_inflight: std::collections::HashMap<NavRequestKey, crate::background::TaskKey>,
    pub(crate) nav_executor: crate::background::BackgroundExecutor,
    /// Поколение Play-сессии. Ответ старой сессии никогда не попадёт в новую.
    pub(crate) nav_epoch: u64,
    pub nav_path_budget: usize,
    /// Число A* задач, отправленных worker'ам в текущем render frame.
    pub nav_paths_processed: usize,
    /// Пространственная сетка позиционированных инстансов для AI separation;
    /// перестраивается лениво один раз на игровое время.
    pub(crate) bg_spatial: std::collections::HashMap<(i32, i32, i32), Vec<(u64, Vec3)>>,
    pub(crate) bg_spatial_stamp: f32,
    /// Runtime шагов: курсоры, cue-очереди и вариативность; в сейвы не входит.
    pub(crate) footsteps: footsteps::FootstepRuntime,
    /// Горизонтальная/вертикальная скорость последнего kinematic-носителя,
    /// сохранённая на время полёта после схода или прыжка.
    bg_air_carrier_velocity: std::collections::HashMap<u64, Vec3>,
    /// Игровое время Play (сек; для нод Time и Delay). Пауза не тикает.
    play_time_s: f32,
    pub simulation_session: Option<simulation::SimulationSession>,
    /// Authored A-Life .ges components; no runtime NPC state persisted here.
    pub alife_authoring: Option<graphon_alife::SceneAlifeAuthoring>,
    /// Загруженные .geb по uid (этап 23b; сцена/панель/браузер).
    pub behavior_graphs: HashMap<u64, crate::behavior_graph::BehaviorGraph>,
    /// Скомпилированные планы .geb по uid (кеш): назначение/нода «Вызвать
    /// граф» берут готовый Arc, а не компилируют при каждом вызове.
    pub(crate) bg_plans: HashMap<u64, std::sync::Arc<crate::behavior_graph::BgPlan>>,
    /// Пути .geb по uid: rel-ключ («behaviors/x.geb») — панель/браузер.
    pub behavior_graph_paths: HashMap<u64, String>,
    /// Загруженные .gecv по uid (кривые/градиенты): ссылки сцены читаются при
    /// построении мира; пикеры и вотчер догружают новые/изменённые ассеты.
    pub curves: HashMap<u64, crate::curve::CurveAsset>,
    /// Пути .gecv по uid: rel-ключ («curves/x.gecv»).
    pub curve_paths: HashMap<u64, String>,
    /// Загруженные .genla по uid (NLA-композиции): библиотека ленивая —
    /// аниматоры/окно «НЛА» догружают через [`World::load_nla_asset`].
    pub nla_assets: HashMap<u64, graphon_render::nla::NlaAsset>,
    /// Пути .genla по uid: rel-ключ («anims/x.genla»).
    pub nla_paths: HashMap<u64, String>,
    /// Загруженные .geam по uid (анимационные машины): библиотека ленивая —
    /// назначение аниматору/ноды графов догружают через
    /// [`World::load_machine_asset`].
    pub machines: HashMap<u64, crate::anim_machine::MachineAsset>,
    /// Fade-множитель машин (Этап C): глобальный темп кроссфейдов .geam —
    /// slow-mo/хит-стоп на тех же кривых (длительности × множитель, форма
    /// без изменений). Рантайм-поле (не сериализуется), 1.0 — штатный темп.
    /// Ставится нодой «Машина: темп фейдов».
    pub machine_fade_scale: f32,
    /// Пути .geam по uid: rel-ключ («anims/x.geam»).
    pub machine_paths: HashMap<u64, String>,
    /// Пути .gskel/.gesk по uid: rel-ключ («meshes/x.gskel») — пикеры
    /// и автор сцены резолвят uid привязанного скелета обратно в путь.
    pub skeleton_paths: HashMap<u64, String>,
    /// Рантайм-кэш привязанных скелетов по uid (парсинг .gskel/.gesk):
    /// потребители — регдолл/ИК/NLA-оценка через `pick_skeleton`
    /// (world/anim.rs). Кладётся в `assign_skeleton`; сессионный,
    /// как nla_assets (перечитывание — повторное назначение).
    pub skeleton_assets: HashMap<u64, std::sync::Arc<graphon_render::anim::Skeleton>>,
    /// О рассинхроне раскладки предупреждаем один раз на (инстанс, uid):
    /// иначе warn из update спамил бы каждый кадр. Стёрто в clear_skeleton.
    pub(crate) skeleton_warned: std::collections::HashMap<usize, u64>,
    /// Снимок ввода кадра для поведений (main.rs подаёт до update).
    play_input_state: crate::input::InputState,
    /// Явная блокировка игрового ввода, не пауза симуляции.
    player_control_enabled: bool,
    /// При блокировке старый снимок ввода текущего прохода недействителен.
    player_control_epoch: u64,
    /// Ручной полёт/взгляд и ввод camera-графов.
    camera_control_enabled: bool,
    /// Текущий доступный объект по лучу камеры, только в Play.
    component_ranges: object_components::InteractionRanges,
    /// Resolved project metadata; never polled or read from disk by frame ticks.
    pub(crate) component_schemas: Option<Arc<crate::scene::GameplaySchemaRegistry>>,
    /// Last serialized inputs, distinct from mutable Behavior runtime variables.
    component_inputs: HashMap<u64, BTreeMap<u64, linked_components::Inputs>>,
    // The executing PlayBg may temporarily belong to a worker or sit outside the queue.
    component_property_writes: HashMap<(u64,u64,u64),linked_components::Inputs>,
    interaction_focus: Option<interaction::InteractionFocus>,
    /// Ephemeral Play-only 3D inspection; authoring remains in Inspect.gcs.
    inspect_session: Option<inspect::InspectSession>,
    /// Latch ввода до первого fixed-шага: грани нажатий не теряются.
    play_fixed_input_state: crate::input::InputState,
    /// События геймплея кадра (этап 23): столкновения физики + позже урон.
    pub(crate) play_events: Vec<GameEvent>,
    /// Граница старых Frame-событий до physics. Хвост после неё создан
    /// fixed-графами и должен дойти до обычных Frame-графов следующего кадра.
    play_frame_event_base: usize,
    /// Копия событий для fixed-графов; независимая очередь исключает потерю
    /// при очистке покадровой шины и повторную доставку.
    play_fixed_events: Vec<crate::behavior_graph::BgEvent>,
    /// Теги, о которых предупредили при загрузке сцены (закрытый реестр):
    /// без набора warn-скан спамил бы лог на каждой перезагрузке сцены.
    pub(crate) tag_warned: std::collections::HashSet<String>,
    /// Версия тегового слоя мира: бамп на ЛЮБОМ изменении тегов
    /// (add/remove_tag, правки инспектора, undo, рефакторинг, деспавн,
    /// восстановление снапшота Play) — кэш find_by_tag сравнивает версию
    /// и пересчитывается при рассинхроне. Точки бампа перечислены у поля.
    pub(crate) tag_version: u64,
    /// Ленивый кэш find_by_tag: (тег, иерархия) → (версия, id). Окупается
    /// на Chase-агентах: запросы того же тега каждый кадр без rescan'а
    /// сцены. Пишется только из &mut-точки find_by_tag_cached.
    pub(crate) tag_cache: std::collections::HashMap<(String, bool), (u64, Vec<u64>)>,
    /// Очередь удаления (боевой слой на графах): сущности, чей граф запросил
    /// Destroy («Удалить»), удаляются В КОНЦЕ тика скриптов — их собственный
    /// OnDeath и хвосты веток доживают кадр.
    pub(crate) play_remove: Vec<u64>,
    /// FX-объекты (этап 46): трейсеры/вспышки — id → игровое время смерти.
    /// Тикаются в update, в снимок Play не входят (спавн вне undo).
    pub(crate) play_fx: Vec<(u64, f32)>,
    /// Состояние игровой камеры (валидно при `playing`).
    pub play_cam: PlayCamera,
    /// Render-мира, видимые camera-графам в LateUpdate. GetPosition цели
    /// читает ту же интерполированную позу, которая уйдёт в кадр.
    play_camera_render_models: HashMap<u64, Mat4>,
    /// Frame + UI события, перенесённые в отложенный camera-проход.
    play_camera_bg_events: Vec<crate::behavior_graph::BgEvent>,
    /// Префикс следующего Frame-прохода, уже показанный камере в прошлом
    /// кадре. Non-camera его получает, повторная camera-доставка исключена.
    play_camera_skip_events: usize,
    /// Previous-local матрицы fixed-сущностей. Снимаются на каждом шаге,
    /// даже если граф не вызвал setter и `prev_transform` не изменился.
    play_fixed_previous: HashMap<u64, Mat4>,
    fixed_objects: HashMap<u64, usize>,
    fixed_wheel_meshes: HashMap<u64, [u64; 4]>,
    fixed_wheel_tags_version: Option<u64>,
    /// Stage 15: two fixed snapshots per wheel; evaluated at render alpha.
    play_vehicle_wheel_visuals: HashMap<u64, WheelVisualInterpolation>,
    /// Серийник render-кадра и кэш интерполированных model-матриц: предыдущий
    /// кадр нужен velocity/TAA, повторный extract того же кадра его не двигает.
    play_render_serial: u64,
    play_render_cache: std::cell::RefCell<PlayRenderCache>,
    /// Постоянные модели и пространственные чанки grass/scatter; ключ
    /// инвалидации включает фактические точки, настройки и transform хоста.
    scatter_model_cache: std::cell::RefCell<extract::ScatterModelCache>,
    /// Ручной взгляд в Play: после первой дельты мыши скриптовые камеры
    /// (CameraLookAt) отдают только ПОЗИЦИЮ (следование за целью) —
    /// направление остаётся за мышью до выхода из Play, иначе follow-
    /// скрипт затирал ручной взгляд тем же кадром.
    pub play_cam_manual: bool,
    /// Симулятор частиц (этап 17): runtime-состояние, не сериализуется.
    pub particle_sim: crate::particles::ParticleSimulator,
    /// Шейдер-графы (SG2): загруженные .gsg по uid (загрузчик сцены/редактор;
    /// смоук — GRAPHON_SHADER_GRAPH назначает граф всем меш-инстансам).
    pub shader_graphs: HashMap<u64, graphon_render::ShaderGraph>,
    /// Пути .gsg по uid (SG7c): rel-ключ («shader_graphs/x.gsg») для
    /// сохранения пост-цепочки в сцену и обратного поиска uid по пути.
    pub shader_graph_paths: HashMap<u64, String>,
    /// Рукописные .wgsl-шейдеры (SG16): uid → ассет. material.shader и
    /// пост/compute-цепочки ссылаются на них тем же uid, что и на графы.
    pub shader_codes: HashMap<u64, ShaderCodeAsset>,
    /// Материалы-ассеты (.gmat, этап 43): полный материал (шейдер+текстура+
    /// PBR+параметры) по uid; объекты/поверхности ссылаются material_asset.
    pub materials: HashMap<u64, crate::graphon_material::GraphonMaterial>,
    /// Пути .gmat по uid: rel-ключ для обратного поиска и вотчера.
    pub material_paths: HashMap<u64, String>,
    /// Материалы декалей (.gdm, 50b): uid → разобранный ассет.
    pub decal_materials: HashMap<u64, crate::graphon_material::DecalMaterial>,
    /// Пути .gdm по uid: rel-ключ для обратного поиска и вотчера.
    pub decal_material_paths: HashMap<u64, String>,
    /// Кэш резолва материалов-ассетов (43): uid → снапшот поверхности;
    /// сбрасывается загрузкой/правкой .gmat и шейдеров.
    material_asset_cache:
        std::cell::RefCell<HashMap<u64, Option<crate::world::ResolvedMaterialAsset>>>,
    /// Графы-функции (SG19): загруженные .gsf по uid — тела для эмиссии
    /// `fn sg_fn_*` (кодоген surface-вариантов резолвит FunctionCall).
    pub shader_functions: HashMap<u64, ShaderFunctionAsset>,
    /// Пути .gsf по uid (SG19): rel-ключ для обратного поиска и вотчера.
    pub shader_function_paths: HashMap<u64, String>,
    /// Пост-графы кадра (SG4): упорядоченный список uid (сцена SG7c,
    /// смоук — GRAPHON_POST_GRAPH=путь, повторяется = несколько в цепочке).
    pub post_graph_uids: Vec<u64>,
    /// Assets removed or rejected by hot reload are not valid camera passes.
    /// Other consumers can retain their last valid material until repaired.
    pub(crate) camera_post_unavailable: std::collections::HashSet<u64>,
    /// Стек compute-графов сцены (SG15): uid в порядке применения; непустой
    /// стек заменяет built-in GTAO (passes/sg_compute.rs).
    pub compute_graph_uids: Vec<u64>,
    /// Свободный граф-замена deferred light (SG21c): GRAPHON_SG_PASS=light
    /// (позже — поле сцены). Не сошёлся с реестром — пасс сам откатится
    /// на встроенный с ошибкой в логе.
    pub free_light: Option<graphon_render::snapshot::FreeGraphSnapshot>,
    /// Свободные compute-графы (SG21d): GRAPHON_SG_COMPUTE=flat — демо
    /// (плоский AO из собственного uniform — проверка chain_out и upload).
    pub free_compute: Vec<graphon_render::snapshot::FreeGraphSnapshot>,
    /// Оверрайды параметров compute-графов (SG9): uid → значения.
    pub compute_sg_params: HashMap<u64, BTreeMap<String, SgParamValue>>,
    /// Источник вида прошлого кадра (35c): (playing, камера id). Смена —
    /// RenderSnapshot.reset_history: рендер сбрасывает prev_view_proj/
    /// prev_csm (история TAA описывает другой ракурс).
    last_view_source: std::cell::Cell<(bool, Option<u64>, Option<u64>)>,
    /// Раз предупреждённые пути ConstantTexture (SG7a): extract каждый кадр,
    /// warn без дедупа заливал бы лог.
    /// Оверрайды параметров пост-графов (SG9): uid → карта значений.
    pub post_sg_params: HashMap<u64, BTreeMap<String, SgParamValue>>,
    warned_sg_textures: std::cell::RefCell<std::collections::HashSet<String>>,
    /// Кэш страниц параметров графов (SG9): (uid, хэш оверрайдов) →
    /// (ключ значений, страница, стат-хэш, опциональный блок storage). Дефолты и оверрайды мержатся
    /// один раз на набор; сбрасывается при перезагрузке графа (дефолты
    /// могли измениться).
    sg_param_cache: std::cell::RefCell<
        HashMap<
            (u64, u64),
            (
                u64,
                [f32; graphon_render::shader_graph::SG_PARAMS_PAGE_FLOATS],
                u64,
                Option<std::sync::Arc<[[f32; 4]]>>,
            ),
        >,
    >,
    /// Версия структурного SG-контента (графы и функции) и кэш identity-хэшей.
    /// Длины texture/data/env-библиотек входят в ключ: bake зашивает их слои.
    sg_graph_revision: u64,
    /// Версия render-relevant `.gmat` content. Assignment/instance overrides are
    /// tracked by InstanceChange::MATERIAL; this revision covers hot reload and
    /// in-place edits of a material under the same stable uid.
    material_revision: u64,
    sg_identity_cache: std::cell::RefCell<HashMap<(u64, u64, u64, usize, usize, usize), u64>>,
    /// Готовый кадр частиц последнего шага update() (extract читает его;
    /// пауза замораживает кадр вместе с остальной симуляцией).
    particle_frame: crate::particles::ParticleFrame,
    /// Глобальные настройки звука (этап 11b; реверб — 11c).
    pub audio: AudioSettings,
    pub time_s: f32,
    camera_orbit_radius: f32,
    camera_height: f32,
    /// Азимут орбитальной камеры. Развязан от `time_s`: после старта камера
    /// стоит на месте (автоворот убран, этап 8); двигают её только явные
    /// позы фототестов (`set_demo_time`).
    pub orbit_yaw: f32,
    pub camera_target: Vec3,
    /// Ракурс камеры из загруженной сцены (ленты ribbon): радиус/высота/цель
    /// орбиты — состояние сброса вида. Не снапшотится Play: ракурс
    /// переживает симуляцию, как орбита.
    cam_default: (f32, f32, Vec3),
    /// Свободная камера (фаза 5: WASD + мышь). До захвата — орбитальное демо.
    pub(crate) navigation: camera_navigation::EditorCameraController,
    pub free_cam: bool,
    free_cam_pos: Vec3,
    free_cam_yaw: f32,
    free_cam_pitch: f32,
    /// Клип-плоскости редакторской камеры (лента, таб «Вид»): рабочая копия
    /// `EditorSettings.editor_cam.near/far`. App синкает её из сессии каждый
    /// кадр до extract — view_params()/probe/пикинг читают отсюда. Без сессии
    /// (headless/смоки) — дефолты NEAR/FAR. Не часть сцены: в .ges не идёт,
    /// Play не трогает (там проекция из камеры-сущности).
    pub editor_cam_near: f32,
    pub editor_cam_far: f32,
    pub instances: Vec<WorldObject>,
    pub(crate) scene_scatter: Vec<WorldScatterField>,
    /// Аниматоры скин-объектов (этап 13d): параллельно инстансам, но
    /// разреженно — только для мешей со скином. Палитру кадра собирает
    /// extract() по этим контроллерам.
    pub animators: Vec<Animator>,
    /// Состояние удалённых в редакторе аниматоров по стабильному id объекта.
    /// Undo возвращает playhead, слои, NLA и машину без пересоздания.
    /// Runtime-destroy не кешируется.
    pub(crate) animator_undo_cache: HashMap<u64, Animator>,
    /// Шина анимационных событий кадра (этап 31b): заполняется в update
    /// из слоёв аниматоров, живёт до следующего кадра; читают поведения.
    pub anim_events: Vec<AnimEventFired>,
    /// Шина кривых параметров кадра (51g): треки значений играющих клипов
    /// (вес хитбокса удара и т.п.), значение × вес клипа; заполняется в
    /// update рядом с anim_events, живёт до следующего кадра; читает
    /// боевой слой.
    pub anim_curves: Vec<AnimCurveFired>,
    /// Часы sync-групп (51f): фазы групп «шаг в шаг» (клипы/спейсы с
    /// `sync_group` читают групповую фазу × своё окно вместо своего тика).
    /// Продвигаются до тиков аниматоров в update (sync_groups_tick).
    pub sync_groups: SyncGroups,
    /// Журнал последних событий для панели «Анимация» (мир-время, событие).
    pub anim_event_log: VecDeque<(f32, AnimEventFired)>,
    /// Серийник мира: уникален у каждого рождённого (from_scene_in), при
    /// правках не меняется. Смена серийника — мир заменён целиком: TAA/CSM
    /// сбрасываются по scene_serial снапшота, PT/GI — через scene_version
    /// (серийник — её база: загрузка другой сцены меняет ключ сброса даже
    /// когда обе сцены не правились, аудит смены сцен №3).
    pub scene_serial: u64,
    /// Счётчик мутаций контента (двигание/добавление/удаление). Входит в
    /// ключ сброса PT/GI-накопления (pt_scene_key); стартует с серийника
    /// мира — смена сцены меняет ключ и без правок.
    pub scene_version: u64,
    pub lights: Vec<PointLight>,
    pub time_of_day: time_of_day::TimeOfDaySettings,
    pub weather: crate::world::weather::WeatherSettings,
    pub weather_runtime: weather::WeatherRuntime,
    pub weather_preview: bool,
    weather_roof: weather::RoofCache,
    pub time_state: time_of_day::clock::TimeState,
    pub time_overrides: time_of_day::SunOverrides,
    pub sky_time_cache: time_of_day::CelestialCache,
    pub sun: DirectionalSnapshot,
    pub atmosphere: graphon_render::atmosphere::AtmosphereSnapshot,
    pub ambient_sky: Vec3,
    pub ambient_ground: Vec3,
    pub debug_view: DebugView,
    /// Диагностика: вывод карты видимости теней вместо света.
    pub shadow_debug: bool,
    /// Подсветка forward-пикселей в композите (чекбокс ленты «Вид», Э3 v2):
    /// бит 31 mask, ставит masked-заливка forward-региона. Рендер-ручка,
    /// не .ges.
    pub forward_mask_debug: bool,
    /// Уровень теневой диагностики (1 видимость, 2 z, 3 uv).
    pub shadow_debug_level: f32,
    /// Диапазон глубины вида атласа теней (Shadow Range Min/Max Unity),
    /// [min, max] 0..1. Рендер-ручка ленты «Вид», не .ges.
    pub debug_shadow_range: [f32; 2],
    /// Режим кодирования нормалей GBuffer1. Настройка редактора (ездеит
    /// через RenderPrefs), для игры константа; ребилд ресурсов рендера по
    /// изменению (ensure_gbuffer_normals_mode). Не сериализуется в .ges
    /// как игровая механика — сериализуется как пресет сцены (как render_scale).
    pub normals_mode: graphon_render::passes::gbuffer::NormalsMode,
    /// Тени от солнца (фототест: N — вкл/выкл; свет солнца не трогается).
    pub shadows_enabled: bool,
    /// Выбор LOD включён (49c): false — все инстансы рисуются уровнем 0.
    pub lod_enabled: bool,
    /// Смещение порогов LOD (49c): положительное — детальнее.
    pub lod_bias: f32,
    /// Пауза анимаций (Space): прыгающий куб и огни замерзают — фото A/B
    /// сравнимы между собой. В Play — общая пауза симуляции; шаг кадра
    /// смотри step_frames.
    pub paused: bool,
    /// Шаги симуляции «на паузе» (отладчик графов, F10): World::update
    /// проходит, пока счётчик не нулеет, с фиксированным dt — см. app.rs.
    pub step_frames: u32,
    /// Трассировка отладчика behavior-графов: пишется BgRuntime::trace
    /// каждого инстанса (play_bg_tick прокидывает в BgCtx).
    pub bg_trace: bool,
    /// Отладчик behavior-графов: сессионные определения (точки остановки,
    /// watch). Панель правит через &mut World (мир — единый источник на
    /// тик); на Play stop не сохраняется (как журнал трассировки).
    pub behavior_debug: crate::behavior_debug::BgDebugState,
    /// TAA (выключается диагностикой и первым кадром).
    pub taa_enabled: bool,
    /// Froxel-туман.
    pub fog_enabled: bool,
    pub local_fog_enabled: bool,
    /// SSR (фаза 3).
    pub ssr_enabled: bool,
    /// Темпоральный накопитель SSR (план «аналог HDRP», Этап 3).
    pub ssr_temporal_enabled: bool,
    /// Порог roughness, выше которого SSR/BVH-трассировка не выполняется;
    /// остаются префильтрованное окружение и reflection-пробы.
    pub ssr_roughness_threshold: f32,
    /// Reflection-пробы включены (тоггл панели «Конвейер»; дефолт ВЫКЛ).
    pub reflection_probes_enabled: bool,
    /// Спекулярный IBL окружения (план отражений, Этап 1): префильтр
    /// кубмапы неба + BRDF LUT, бейк по хэшу параметров неба.
    pub env_spec_enabled: bool,
    /// Planar reflections (plan otrazheniy, Etap 5): zerkalny render
    /// dlya vody o gorizontalnuyu ploskost planar_plane_y. Defolt vykl
    /// (tsena - pochti polovina forward-rendera na kad).
    pub planar_reflections_enabled: bool,
    /// Vysota ploskosti planar-otrazheniya (mirovoy Y) - uroven vody.
    /// При произвольной нормали — отступ плоскости вдоль неё
    /// (normal·p = planar_plane_y), см. planar_plane_normal.
    pub planar_plane_y: f32,
    /// Нормаль плоскости planar-отражения (Э3 плана снятия ограничений).
    /// Не обязана быть единичной/валидной — нормируется на потреблении
    /// (frame_data::mirror_camera, фолбэк к (0,1,0)). Дефолт (0,1,0) —
    /// горизонтальная вода; старые .yaml без поля читаются как вода.
    pub planar_plane_normal: glam::Vec3,
    /// Доля внутреннего размера кадра для таргета зеркала (Э2 плана снятия
    /// ограничений; кламп 0.25–1.0 на потреблении — renderer_service).
    /// Цена прохода ∝ разрешению таргета.
    pub planar_reflection_scale: f32,
    /// Тени солнца внутри planar-отражения (Э4 плана снятия ограничений):
    /// собственный мини-CSM зеркальной камеры в атласе 2048² (2 каскада
    /// по 1024²) + атлас-марш в шейдинге зеркала. Дефолт ВЫКЛ — цена
    /// второй теневой проход на кадр.
    pub planar_shadows_enabled: bool,
    /// CAS-шарпенинг (фаза 3).
    pub cas_enabled: bool,
    /// Теневой TAA: накопление истории мягких теней. Выключение = вес
    /// истории 1.0 (frame.taa.w, stage.rs) — стадия идёт, но без смешивания
    /// (лайт-пасс читает её историю, пропуск стадии заморозил бы тени).
    pub shadow_taa_enabled: bool,
    /// Тени солнца сцены — секция «Тени» узла «Мир» (дальность/каскады/
    /// сплиты/разрешение атласа/bias/мягкость/blur); сериализуется в .ges.
    /// Глобальные тоглы выше (shadows_enabled/shadow_taa_enabled) — ручки
    /// ленты без touch(), как раньше.
    pub shadows: ShadowSettings,
    /// SSAO (GTAO) сцены — секция «SSAO» узла «Мир» (как SSAO Godot
    /// WorldEnvironment); сериализуется в .ges.
    pub ssao: SsaoSettings,
    /// SAO (GShade AO_SAO) — независимый второй AO поверх GTAO; секция
    /// «SAO» узла «Мир»; сериализуется в .ges. Дефолт выключен.
    pub sao: SaoSettings,
    /// Окклюзионный куллинг (Hi-Z, кадр N−1) — секция «Окклюзия» узла
    /// «Мир»; сериализуется в .ges. Дефолт выключен.
    pub occlusion: OcclusionSettings,
    /// Флаги окклюзии последнего готового readback'а (рендер-поток
    /// публикует, extract фильтрует). None — readback ещё не поднялся
    /// (первые кадры) либо окклюзия выключена.
    pub occlusion_flags: Option<std::sync::Arc<graphon_render::render_graph::OcclusionFlags>>,
    /// Режим вертикальной синхронизации. Свойство свопчейна рендер-потока:
    /// отсюда дифф уезжает заданием Job::RenderSettings (main.rs, кадр).
    pub vsync: VSync,
    /// Глубина цвета вывода (10-битный Rgb10a2Unorm vs 8-битный sRGB).
    /// Тоже свойство свопчейна — тот же Job::RenderSettings; смена формата
    /// пересобирает таргеты/пост-пайплайны рендера (target_format).
    pub output_depth: OutputDepth,
    /// Лимитер FPS рендер-потока (0 — без лимита); страховка темпа для
    /// vsync «Выкл» — без него цикл рендер-потока уходит в разгон.
    pub max_fps: f32,
    /// Bloom пост-стека (выключение обнуляет интенсивность в extract —
    /// гейт прохода по значению не меняется).
    pub bloom_enabled: bool,
    /// DoF пост-стека (обнуляет max_coc в extract).
    pub dof_enabled: bool,
    /// DLAA пост-стека (обнуляет strength в extract; < 0 — debug-маска).
    pub dlaa_enabled: bool,
    /// Debug DLAA: жёлтая маска сработавших рёбер (сессионный, не в prefs).
    pub dlaa_debug: bool,
    /// SMAA 1x пост-стека (порт SMAA.h v2.8; обнуляет порог в extract;
    /// < 0 — debug-визуализация весов). Паритет DLAA: независимый тогл,
    /// можно каскадить поверх DLAA.
    pub smaa_enabled: bool,
    /// Debug SMAA: веса бленда вместо цвета (сессионный, не в prefs).
    pub smaa_debug: bool,
    /// Lens flares пост-стека (обнуляет flare/anamorphic в extract).
    pub flares_enabled: bool,
    /// Автоэкспозиция (обнуляет флаг в extract; композит читает ручную
    /// экспозицию сцены).
    pub auto_exposure_enabled: bool,
    /// Активный непрямой осветитель (webray / SSRTGI / выкл), KeyG циклит.
    pub gi_mode: GiMode,
    /// Временнóе накопление SSRTGI (сведéние статики ¼-буфера gi_trace;
    /// камера всегда в ключе сброса — в движении свежий 1-spp за кадр).
    pub gi_accum_enabled: bool,
    pub directional_gi: graphon_render::snapshot::DirectionalGiSettings,
    pub ssrtgi: graphon_render::snapshot::SsrtgiSettings,
    pub ray_backend: graphon_render::raytracing::RayTracingBackend,
    /// Реалтайм-стекло (forward-пасс прозрачных).
    pub glass_enabled: bool,
    /// Render preference for transparent surfaces (Auto / Weighted OIT / Sorted).
    pub transparency_mode: graphon_render::snapshot::TransparencyMode,
    /// «Стекло в глубине» (glass-depth): прозрачные пишут глубину в
    /// depth_merged — SSR/GI/GTAO/пирамида/DOF/debug Depth видят стекло
    /// поверхностью; пробы стекла читают чистую глубину (self-hit нет).
    pub glass_depth_enabled: bool,
    /// Z-prepass (depth_prepass): depth-only проход перед gbuffer по
    /// Opaque-региону — ранний z-reject по overdraw gbuffer. Default —
    /// вкл; выключение ≡ прежнее поведение, если ранняя глубина никому
    /// не нужна. Mesh-blend и активный particle ShadowCaster с DepthFade
    /// форсируют prepass независимо от флага: им нужна depth текущего кадра.
    pub z_prepass_enabled: bool,
    /// Mesh blend (depth fade у opaque через hashed-альфу): мастер-выключатель
    /// фичи. Выкл — extract зануляет fade_distance материалов (сцены без
    /// fade-материалов рендерятся бит-в-бит как раньше). Default — вкл.
    pub mesh_blend_enabled: bool,
    /// Temporal-накопление webray (репроекция истории вместо сброса при
    /// движении камеры), KeyY. Default — вкл (как temporal-фильтры Unigine).
    pub pt_temporal_enabled: bool,
    /// Пространственный денойз свежего сэмпла трассировщика (à-trous,
    /// порядок Unigine «денойз → temporal»), KeyR. Default — вкл.
    pub pt_denoise_enabled: bool,
    /// Накопление кадров трассировщика (сведéние статики MC-сэмплами).
    /// Выключено → reset накопителя каждый кадр (frame.shadows.z, обе ветки
    /// pathtrace.wgsl дают 1 spp) — A/B шума и стоимости. Temporal-репроекция
    /// без накопления не имеет смысла: копить нечего.
    pub pt_accum_enabled: bool,
    /// Полный сброс накопителя при смене GI-режима (KeyG / «Конвейер»).
    /// Дефолт вкл — без него старый webray-радианс тает сотни кадров.
    pub pt_reset_gi_switch: bool,
    /// Сброс при движении солнца/огней (анимация света даёт шлейфы в EMA;
    /// включение превращает анимированный свет в 1-spp шум). Дефолт выкл.
    pub pt_reset_lights: bool,
    /// Сброс при движении камеры в Final/Indirect (как в PathTrace-режиме):
    /// без шлейфов, но каждый сдвиг камеры — 1-spp шум. Дефолт выкл.
    pub pt_reset_camera: bool,
    /// Вес истории TAA: доля нового кадра в смешивании (дефолт
    /// TAA_HISTORY_ALPHA; 1.0 — без истории). Ползунок «Сглаживание
    /// и денойз» главного окна.
    pub taa_history_alpha: f32,
    /// Внутренний масштаб кадра (render_scale): 1 — натив, < 1 — апскейл
    /// FSR1 (EASU+RCAS), > 1 — brute-force SSAA с даунсэмплом в blit
    /// (вариант связки hashed+TAA против статической зерна вблизи). Кламп
    /// 0.25..2.0 — на потреблении (renderer_service); переключение живое,
    /// через snapshot.
    pub render_scale: f32,
    /// Предел temporal-накопления трассировщика в кадрах (дефолт
    /// PT_TEMPORAL_MAX_FRAMES).
    pub pt_temporal_max_frames: f32,
    /// Сигмы детектора несовместимости истории SVGF-style (0 — выкл;
    /// активен только с денойзом). Дефолт PT_TEMPORAL_OUTLIER_K.
    pub pt_outlier_sigmas: f32,
    /// Authored paths are retained for inactive modes; only one sky resource is resident.
    sky: sky::SceneSky,
    /// Brightness of HDRI and baked Sky Graph (the procedural sky ignores it).
    pub sky_env_intensity: f32,
    /// Навмеш сцены (.genav): запечённая сетка + rel-путь для сейва.
    /// Грузится при открытии сцены (world/load.rs), живёт и в редакторе
    /// (оверлей), и в Play (поиск путей нодами навигации).
    pub navmesh: Option<std::sync::Arc<crate::nav::NavMeshData>>,
    /// rel-путь .genav для записи в .ges (как sky_env.rel).
    pub navmesh_rel: Option<String>,
    /// Игровой UI (Этап 1, docs/ui.md): rel-путь `.gui` канваса уровня
    /// (копия SceneData.ui_doc) и рантайм документа. RefCell: extract(&self)
    /// печёт кадр (bake) в снапшот, ввод и свойства — из обработчиков app.
    pub ui_doc: Option<String>,
    /// Additional level UI documents, isolated by region namespace during Play.
    pub(crate) alife_region_ui: std::collections::BTreeMap<graphon_alife::RegionId, String>,
    /// Постановочная последовательность сцены (`.geseq`): ссылка из
    /// settings, загруженный ассет и rel-путь. Play разыгрывает таймлайн;
    /// редактор — превью. Пусто — обычная сцена.
    pub sequence_ref: Option<crate::scene::GesRef>,
    /// Список последовательностей сцены (Э9) и активный индекс. `sequence_ref`/
    /// `sequence_asset`/`sequence_rel` — рантайм активной записи; открытый файл
    /// панели может отличаться от активного.
    pub sequence_refs: Vec<crate::scene::GesRef>,
    pub sequence_active: usize,
    /// Тейк каждого файла `sequence_refs` (параллельный вектор; длина
    /// нормализуется к числу refs). Play играет все файлы слоями.
    pub sequence_takes: Vec<usize>,
    /// Активный тейк внутри активной `.geseq` (0 — «Основной»); зеркало
    /// `sequence_takes[sequence_active]`.
    pub sequence_take: usize,
    /// Загруженный активный ассет (панель/undo) и rel.
    pub sequence_asset: Option<crate::sequence::SequenceAsset>,
    pub sequence_rel: Option<String>,
    /// Композиция Play: все файлы сцены с их тейками, порядок = порядок
    /// списка (позже перекрывает раньше). Собирается при загрузке/правках
    /// сцены, не в снимок мира.
    pub(crate) sequence_layers: Vec<crate::world::sequence::SequenceLayer>,
    /// Рантайм-плеер Play (время/аккумулятор); вне Play — None.
    /// В снимок мира не входит: Stop восстанавливает контент, плеер снят.
    pub(crate) sequence_play: Option<crate::world::sequence::SequencePlayback>,
    /// Independent, non-camera mechanism timelines. Runtime-only; never
    /// replaces or pauses the primary cinematic sequence transport.
    pub(crate) mechanism_sequence_plays: Vec<crate::world::sequence::MechanismSequencePlayback>,
    /// Аккумулятор fixed-шага секвенции, секунды.
    pub(crate) sequence_accum: f32,
    /// Live-record из Play (этап Э7): активная запись поз. Runtime-only,
    /// в снимок мира не входит.
    pub(crate) sequence_record: Option<crate::world::sequence::SequenceRecord>,
    /// Аккумулятор fixed-шага записи, секунды.
    pub(crate) sequence_record_accum: f32,
    /// Готовые треки записи до merge в черновик панели, с адресом записи
    /// (rel `.geseq` + сцена). Стоп Play без панели тоже финализирует
    /// запись — ключи здесь не теряются; кап очереди — в `world/sequence.rs`.
    pub(crate) sequence_record_pending: Vec<crate::world::sequence::SequenceRecordPending>,
    /// Скраб превью секвенции (Э11): инстансы с замороженными аниматорами
    /// и бэкап их состояния на старте превью. Runtime-only, в снимок мира
    /// не входит — восстановление делает `sequence_scrub_end`/`stop_preview`.
    pub(crate) seq_scrub_active: bool,
    pub(crate) seq_scrub_instances: Vec<usize>,
    /// Желаемое состояние скраба (инстанс, слой, клип) прошлого шага:
    /// изменившийся слой восстанавливается из per-layer бэкапа, иначе клип
    /// будущего cue оставался бы на «ушедшем» слое.
    pub(crate) seq_scrub_applied_layers: Vec<(usize, usize, String)>,
    /// Неизвестные клипы, о которых уже предупредили на этом превью:
    /// иначе warn спамил бы каждый шаг скраба.
    pub(crate) seq_scrub_warned_clips: std::collections::BTreeSet<String>,
    /// Бэкап `Animator` (NLA вынут в `seq_scrub_nla_backup`): только
    /// затронутые инстансы.
    pub(crate) seq_scrub_backup: std::collections::BTreeMap<usize, Animator>,
    /// Бэкап КОНКРЕТНОГО слоя аниматора на старте скраба: изменившийся
    /// (инстанс, слой) восстанавливается поштучно, не сбрасывая другие
    /// слои того же инстанса. None — слоя не было (создан скрабом).
    pub(crate) seq_scrub_layer_backup:
        std::collections::BTreeMap<(usize, usize), Option<graphon_render::anim::AnimLayer>>,
    /// NLA-плейбек инстансов на старте превью: на скрабе оверлей снят,
    /// иначе перекрыл бы позу seek.
    pub(crate) seq_scrub_nla_backup: std::collections::BTreeMap<usize, Option<NlaPlayback>>,
    /// Базовые `view_camera`/активная камера на старте превью: кат назад
    /// (нет ключа <= t) возвращает их, а не залипает на будущей камере.
    pub(crate) seq_scrub_view_camera: Option<u64>,
    pub(crate) seq_scrub_active_camera: Option<usize>,
    /// Язык локализации UI (Этап 4.8, копия SceneData.ui_lang): rebuild_ui
    /// резолвит `@key` в Text/Button по словарю `assets/ui/loc/<ui_lang>.yaml`.
    pub ui_lang: String,
    /// Runtime-only project-wide theme. An explicit per-element .gui theme
    /// wins over this value. Never baked back into authored UI documents.
    pub ui_theme_override: String,
    pub ui: std::cell::RefCell<Option<graphon_ui::UiRuntime>>,
    /// UI-источники мира (Этап 3): распарсенные документы по rel-путям —
    /// глобальный (ui_doc) и канвасы объектов (WorldObject.canvas).
    /// rebuild_ui собирает из них единый рантайм (мега-документ).
    pub ui_src: std::collections::BTreeMap<String, graphon_ui::UiDocument>,
    /// Маршрутизация ввода: Game — UI не получает; Ui — попадания
    /// поглощаются; GameAndUi — оба (Этап 1: поле ручное, сериализация
    /// и per-canvas режимы — с компонентом Canvas, Этап 3).
    pub ui_input_mode: UiInputMode,
    /// Объёмы световых проб сцены (APV этап 2): именованный список — у
    /// каждого своя геометрия сетки, параметры бейка и запечённые данные
    /// (.gepv через rel). Рендер конкатенирует SH всех вольюмов в один
    /// буфер и блендит перекрытия кроссфейдом (shaders/probes.wgsl).
    pub probe_volumes: Vec<probe_volume::ProbeVolumeRuntime>,
    /// Аномальные пятна (deferred-декали) — узлы иерархии (39).
    pub decals: Vec<DecalNode>,
    /// Локальные пост-вольюмы (UE PostProcessVolume) — узлы иерархии.
    pub post_volumes: Vec<PostVolumeNode>,
    pub planar_material_bindings: BTreeMap<u64, u64>,
    pub(crate) inactive_planar_bindings: HashMap<u64, Arc<BTreeMap<u64, u64>>>,
    /// Локальные туманные объёмы (сферы) — узлы иерархии.
    pub fog_volume_nodes: Vec<FogVolumeNode>,
    /// Reflection-пробы (Unity-style, план «отражения объектами сцены»):
    /// узлы иерархии, realtime-захват (rolling, одна проба за кадр)
    /// в слоты cube-array кэша.
    pub reflection_probe_nodes: Vec<ReflectionProbeNode>,
    /// Запечённые кубмапы проб (этап В): node id → тело .gecube (грани ×
    /// мипы RGBA16F, строки по 256 Б). Только ноды режима Baked/Custom;
    /// extract прикрепляет Arc к снапшоту, рендер заливает слой разово.
    pub reflection_probe_baked: std::collections::HashMap<u64, std::sync::Arc<Vec<u8>>>,
    /// Живые инстансы префабов (этап 14b).
    pub prefab_instances: Vec<PrefabInstance>,
    packed_slots: std::cell::RefCell<prefabs::PackedSlots>,
    pub(crate) prefab_reload: prefabs::propagate::ReloadQueue,
    pub(crate) unresolved_prefabs: Vec<UnresolvedPrefabInstance>,
    /// Карта scene-id → связь с шаблоном (общая для всех типов сущностей).
    pub prefab_links: std::collections::HashMap<u64, PrefabLink>,
    /// Редакторская видимость (глаз аутлайнера, ВСЕ типы сущностей):
    /// runtime-only, в .ges не пишется, standalone-плеер — пустое множество.
    /// Каскад: скрытый предок скрывает всё поддерево (проверка по цепочке
    /// parent, см. `visible_in_editor`).
    pub editor_hidden: std::collections::HashSet<u64>,
    /// Изоляция выделения (solo, семантика Unity): Some(keep) — видны только
    /// сущности из keep (выделенные и их потомки на момент включения).
    /// Runtime-only; сцена грязной не становится.
    pub isolated: Option<std::collections::HashSet<u64>>,
    /// Явный порядок детей иерархии (v2, см. scene::HierarchyOrder): из сцены
    /// при загрузке, реордер в дереве пишет сюда; в .ges порядок уходит
    /// вложенностью через to_ges.
    pub child_order: crate::scene::HierarchyOrder,
}

/// Событие геймплея (этап 23, EventBus): шина живёт ОДИН кадр — её читает
/// OnCollision визуальных скриптов (23b), после их тика чистится;
/// [`World::drain_game_events`] — для внешних потребителей. Copy снят:
/// у MachineFinished строковое имя записи.
#[derive(Clone, Debug, PartialEq)]
pub enum GameEvent {
    /// Calendar events retain exact timestamp/date payload (not just custom f32 slots).
    Calendar(crate::behavior_graph::BgEvent),
    /// Тела начали контакт (id сущностей, порядок не важен). `impulse` —
    /// суммарный нормальный импульс удара за шаг (для ноды «Импульс удара»,
    /// урона и звуков; 0 у кинематик-пар без динамики).
    CollisionStart { a: u64, b: u64, impulse: f32 },
    /// Контакт пар закончился (расстались/тело удалено; этап Ф1-В2-1).
    CollisionStop { a: u64, b: u64 },
    /// Сработало анимационное событие (этап 31c): сущность, слой и клип —
    /// индексы (фильтр ноды OnAnimEvent: u32::MAX — любой клип).
    Anim { entity: u64, layer: u32, clip: u32 },
    /// Сущность умерла (этап 45): переменная здоровья (обычно «hp») дошла
    /// до нуля — нода Damage/оружие/Chase вычли её через общий хелпер
    /// bg_deal_damage. killer — нанёсший последний урон (0 — среда).
    Death { entity: u64, killer: u64 },
    /// Урон по цели (боевая система на переменных графа): публикуется при
    /// КАЖДОМ нанесении урона (не только смерти) — нода «При уроне»
    /// (OnDamageTaken), броня/реакции в графах цели.
    Damage {
        target: u64,
        killer: u64,
        amount: f32,
    },
    /// Пользовательское событие графов (связь .geb): нода «Отправить событие»
    /// (SendEvent) публикует по имени; «При событии» (OnEvent) ловит совпадение
    /// по имени и адресу (target 0 — всем). Четыре типизированных слота
    /// payload покрывают урон+источник/позицию/маршрут без новых типов.
    Custom {
        name: String,
        /// Кто отправил (0 — мир/код).
        sender: u64,
        /// Адресат (0 — broadcast всем слушающим графам).
        target: u64,
        f32: f32,
        flag: bool,
        vec3: [f32; 3],
        entity: u64,
    },
    /// Запись анимационной машины доиграла до конца (Этап B): не-луп клип
    /// записи дошёл до последнего кадра. Одно срабатывание на «включение»
    /// клипа — повторный вход в запись перевооружает детект. Пустое имя
    /// в ноде OnMachineEvent = любая запись.
    MachineFinished { entity: u64, entry: String },
    /// Маркер записи машины (Этап E): время записи пересекло маркер .geam
    /// (footstep/hit-frame). Одно срабатывание на пересечение; у лупа —
    /// каждый круг. У спейс-записей не возникает (таймлайна записи нет).
    MachineMarker {
        entity: u64,
        entry: String,
        marker: String,
    },
    /// Событие клипа записи машины (Этап E): клип-событие (AnimEvent) пришло
    /// с клипа, который является источником записи, — дубль
    /// [`GameEvent::Anim`] с именем записи вместо индекса клипа (фильтр
    /// ноды «Машина: событие клипа»). Клипы внутри спейсов не маршрутизируются.
    MachineAnimEvent {
        entity: u64,
        entry: String,
        event: String,
    },
}

/// Мировое событие → обобщённое событие ядра behavior-графов: имя (EV_*),
/// sender/target и карта значений (ключи — конвенция, см. host.rs).
pub(crate) fn bg_event_of(ev: &GameEvent) -> crate::behavior_graph::BgEvent {
    use crate::behavior_graph::{BgEvent, BgValue};
    use graphon_behavior::{
        EV_ANIM, EV_COLLISION_START, EV_COLLISION_STOP, EV_DAMAGE, EV_DEATH, EV_MACHINE_ANIM_EVENT,
        EV_MACHINE_FINISHED, EV_MACHINE_MARKER,
    };
    match ev {
        GameEvent::Calendar(event) => event.clone(),
        GameEvent::CollisionStart { a, b, impulse } => BgEvent::new(
            EV_COLLISION_START,
            0,
            0,
            [
                ("a", BgValue::Entity(*a)),
                ("b", BgValue::Entity(*b)),
                ("impulse", BgValue::F32(*impulse)),
            ],
        ),
        GameEvent::CollisionStop { a, b } => BgEvent::new(
            EV_COLLISION_STOP,
            0,
            0,
            [("a", BgValue::Entity(*a)), ("b", BgValue::Entity(*b))],
        ),
        GameEvent::Anim {
            entity,
            layer,
            clip,
        } => BgEvent::new(
            EV_ANIM,
            *entity,
            0,
            [
                ("layer", BgValue::F32(*layer as f32)),
                ("clip", BgValue::F32(*clip as f32)),
            ],
        ),
        GameEvent::Death { entity, killer } => BgEvent::new(EV_DEATH, *killer, *entity, []),
        GameEvent::Damage {
            target,
            killer,
            amount,
        } => BgEvent::new(
            EV_DAMAGE,
            *killer,
            *target,
            [("amount", BgValue::F32(*amount))],
        ),
        GameEvent::Custom {
            name,
            sender,
            target,
            f32,
            flag,
            vec3,
            entity,
        } => BgEvent::new(
            name,
            *sender,
            *target,
            [
                ("f32", BgValue::F32(*f32)),
                ("flag", BgValue::Bool(*flag)),
                ("vec3", BgValue::Vec3(*vec3)),
                ("entity", BgValue::Entity(*entity)),
            ],
        ),
        GameEvent::MachineFinished { entity, entry } => BgEvent::new(
            EV_MACHINE_FINISHED,
            *entity,
            0,
            [("entry", BgValue::Str(entry.clone()))],
        ),
        GameEvent::MachineMarker {
            entity,
            entry,
            marker,
        } => BgEvent::new(
            EV_MACHINE_MARKER,
            *entity,
            0,
            [
                ("entry", BgValue::Str(entry.clone())),
                ("marker", BgValue::Str(marker.clone())),
            ],
        ),
        GameEvent::MachineAnimEvent {
            entity,
            entry,
            event,
        } => BgEvent::new(
            EV_MACHINE_ANIM_EVENT,
            *entity,
            0,
            [
                ("entry", BgValue::Str(entry.clone())),
                ("event", BgValue::Str(event.clone())),
            ],
        ),
    }
}

// ─── Хост ядра behavior-графов: мир как BgHost ───────────────────────────
//
// Развязка ядра: интерпретатор и все дефы graphon_behavior зовут мир
// только через trait; World — конкретная реализация, downcast'а нет.

const VEHICLE_WHEEL_TAGS: [&str; 4] = [
    "vehicle.wheel.lf",
    "vehicle.wheel.rf",
    "vehicle.wheel.lr",
    "vehicle.wheel.rr",
];

impl World {
    fn fixed_object_index(&self, id: u64) -> Option<usize> {
        self.fixed_objects.get(&id).copied().filter(|&index| {
            self.instances
                .get(index)
                .is_some_and(|object| object.id == id)
        })
    }

    fn vehicle_object_index(&self, id: u64) -> Option<usize> {
        self.fixed_object_index(id)
            .or_else(|| self.instances.iter().position(|object| object.id == id))
    }

    fn index_fixed_objects(&mut self) {
        self.fixed_objects.clear();
        self.fixed_wheel_meshes.clear();
        self.fixed_wheel_tags_version = Some(self.tag_version);
        for (index, object) in self.instances.iter().enumerate() {
            self.fixed_objects.insert(object.id, index);
            if let Some(parent) = object.parent.filter(|_| object.physics.is_none()) {
                for (wheel, tag) in VEHICLE_WHEEL_TAGS.iter().enumerate() {
                    if object.tags.iter().any(|value| value == tag) {
                        let ids = self.fixed_wheel_meshes.entry(parent).or_default();
                        if ids[wheel] == 0 {
                            ids[wheel] = object.id;
                        }
                    }
                }
            }
        }
    }
}

fn bg_spline_sample(sample: crate::spline::SplineSample) -> graphon_behavior::BgSplineSample {
    graphon_behavior::BgSplineSample {
        position: sample.position,
        tangent: sample.tangent,
        right: sample.right,
        up: sample.up,
        distance: sample.distance,
        normalized: sample.normalized,
        scale: sample.scale,
        roll: sample.roll,
    }
}

impl crate::behavior_graph::BgHost for World {
    fn local_calendar(&self) -> Option<graphon_behavior::time_nodes::CalendarReading> {
        Some(time_of_day::events::reading(
            &self.time_of_day,
            self.time_state.utc_micros,
            self.time_state.speed,
        ))
    }
    fn set_local_hours(&mut self, hours: f32) -> bool {
        self.seek_local_calendar_hour(hours)
    }
    fn set_calendar_speed(&mut self, speed: f32) -> bool {
        self.set_time_of_day_speed(f64::from(speed))
    }

    fn perception_scan_interval(&self, entity: u64) -> f32 {
        self.simulation_perception_interval(entity)
    }
    fn perception_enabled(&self, entity: u64) -> bool {
        self.simulation_local_perception_enabled(entity)
    }
    fn deformable_vertex_count(&self, id: u64) -> Option<u32> {
        let active = self.deformable_play.as_ref()?.entities.get(&id)?;
        u32::try_from(active.asset.as_ref()?.mesh().rest_positions.len()).ok()
    }
    fn deformable_set_wind(
        &mut self,
        id: u64,
        index: u32,
        velocity: [f32; 3],
        turbulence: f32,
    ) -> bool {
        let Some(wind) = self
            .deformable_play
            .as_mut()
            .and_then(|s| s.entities.get_mut(&id))
            .and_then(|a| a.components.wind_volumes.get_mut(index as usize))
        else {
            return false;
        };
        let next = crate::deformable_assets::WindVolume {
            velocity,
            turbulence,
            ..wind.clone()
        };
        if next.validate().is_err() {
            return false;
        }
        *wind = next;
        true
    }
    fn deformable_set_attachment(
        &mut self,
        id: u64,
        vertex: u32,
        target: u64,
        offset: [f32; 3],
    ) -> bool {
        if !offset.iter().all(|v| v.is_finite())
            || !(self.instances.iter().any(|o| o.id == target)
                || self.groups.iter().any(|g| g.id == target))
        {
            return false;
        }
        let Some(attachment) = self
            .deformable_play
            .as_mut()
            .and_then(|s| s.entities.get_mut(&id))
            .and_then(|a| {
                a.components
                    .attachments
                    .iter_mut()
                    .find(|a| a.vertex == vertex)
            })
        else {
            return false;
        };
        let changed = attachment.target_entity != target || attachment.local_offset != offset;
        attachment.target_entity = target;
        attachment.local_offset = offset;
        if changed {
            self.reset_deformable_animation(id);
        }
        true
    }
    fn deformable_reset_animation(&mut self, id: u64) -> bool {
        if self.deformable_vertex_count(id).is_none() {
            return false;
        }
        self.reset_deformable_animation(id);
        true
    }
    fn alife_agent_id(&self, entity: u64) -> String {
        self.alife_agent_for_entity(entity)
            .map_or_else(String::new, |id| id.get().to_string())
    }
    fn alife_need(&self, entity: u64, name: &str) -> Option<f32> {
        use graphon_alife::NeedKind;
        let need = match name.to_ascii_lowercase().as_str() {
            "hunger" => NeedKind::Hunger,
            "thirst" => NeedKind::Thirst,
            "fatigue" | "sleep" => NeedKind::Fatigue,
            "safety" => NeedKind::Safety,
            "health" => NeedKind::Health,
            "social" => NeedKind::Social,
            "resources" => NeedKind::Resources,
            _ => return None,
        };
        self.alife_get_need(entity, need)
    }
    fn alife_intent(&self, entity: u64) -> (String, String) {
        self.alife_get_action(entity).map_or_else(
            || (String::new(), String::new()),
            |t| (t.action.get().to_string(), t.token.generation.to_string()),
        )
    }
    fn alife_execution_state(&self, entity: u64) -> (String, String, String, String) {
        World::alife_execution_state(self, entity)
    }
    fn alife_simulation_clock(&self, entity: u64) -> Option<(u64, u64)> {
        World::alife_simulation_clock(self, entity)
    }
    fn alife_portable_subgraph(
        &self,
        entity: u64,
        path: &str,
    ) -> Option<std::sync::Arc<crate::behavior_graph::BgPlan>> {
        World::alife_portable_subgraph(self, entity, path)
    }
    fn alife_set_action_progress(&mut self, entity: u64, generation: &str, cursor: &str) -> bool {
        let (Ok(g), Ok(c)) = (generation.parse::<u64>(), cursor.parse::<u32>()) else {
            return false;
        };
        World::alife_set_action_progress(self, entity, g, c)
    }
    fn alife_advance_action(&mut self, entity: u64, generation: &str) -> bool {
        generation
            .parse::<u64>()
            .ok()
            .is_some_and(|g| World::alife_advance_action(self, entity, g))
    }
    fn alife_portable_position(&self, entity: u64) -> Option<[f32; 3]> {
        World::alife_portable_position(self, entity)
    }
    fn alife_portable_advance_action(
        &mut self,
        entity: u64,
        generation: &str,
        pose: Option<&graphon_behavior::runtime::BgPoseChange>,
    ) -> bool {
        generation
            .parse::<u64>()
            .ok()
            .is_some_and(|g| World::alife_commit_portable_action(self, entity, g, pose.copied()))
    }
    fn alife_goal(&self, entity: u64) -> String {
        self.alife_get_goal(entity)
            .map_or_else(String::new, |g| g.get().to_string())
    }
    fn alife_request_goal(&mut self, entity: u64, goal: &str) -> bool {
        goal.parse::<u64>()
            .ok()
            .and_then(|id| graphon_alife::AssetUid::new(id).ok())
            .is_some_and(|id| World::alife_request_goal(self, entity, id))
    }
    fn alife_claim_job(&mut self, entity: u64, terrain: &str, job: &str, ttl: u64) -> bool {
        let Some(terrain) = terrain
            .parse::<u64>()
            .ok()
            .and_then(|v| graphon_alife::TerrainId::new(v).ok())
        else {
            return false;
        };
        let Some(job) = job
            .parse::<u64>()
            .ok()
            .and_then(|v| graphon_alife::TaskId::new(v).ok())
        else {
            return false;
        };
        World::alife_claim_job(self, entity, terrain, job, ttl)
    }
    fn alife_resolve_target(&self, entity: u64, target: &str) -> u64 {
        target
            .parse::<u64>()
            .ok()
            .and_then(|id| graphon_alife::AgentId::new(id).ok())
            .and_then(|id| World::alife_resolve_target(self, entity, id))
            .unwrap_or_default()
    }
    fn alife_last_known_position(&self, entity: u64, target: &str) -> Option<[f32; 3]> {
        let target = graphon_alife::AgentId::new(target.parse().ok()?).ok()?;
        World::alife_last_known_position(self, entity, target)
    }
    fn alife_complete_action(&mut self, entity: u64, generation: &str) -> bool {
        generation
            .parse::<u64>()
            .ok()
            .is_some_and(|g| World::alife_complete_action(self, entity, g))
    }
    fn alife_fail_action(&mut self, entity: u64, generation: &str, reason: &str) -> bool {
        use graphon_alife::ActionFailure;
        let reason = match reason.to_ascii_lowercase().as_str() {
            "timeout" => ActionFailure::Timeout,
            "preconditions" => ActionFailure::Preconditions,
            "claim-lost" => ActionFailure::ClaimLost,
            "path-blocked" => ActionFailure::PathBlocked,
            "interrupted" => ActionFailure::Interrupted,
            _ => ActionFailure::Backend,
        };
        generation
            .parse::<u64>()
            .ok()
            .is_some_and(|g| World::alife_fail_action(self, entity, g, reason))
    }

    fn alife_observe_entity(
        &mut self,
        observer: u64,
        target: u64,
        source: &str,
        confidence: f32,
    ) -> bool {
        let source = match source.to_ascii_lowercase().as_str() {
            "sight" => graphon_alife::EvidenceSource::Sight,
            "hearing" => graphon_alife::EvidenceSource::Hearing,
            _ => return false,
        };
        World::alife_observe_entity(self, observer, target, source, confidence)
    }
    fn alife_share_knowledge(
        &mut self,
        sender: u64,
        recipient: u64,
        target: &str,
        confidence: f32,
    ) -> bool {
        let Some(target) = target
            .parse::<u64>()
            .ok()
            .and_then(|v| graphon_alife::AgentId::new(v).ok())
        else {
            return false;
        };
        World::alife_share_knowledge(self, sender, recipient, target, confidence)
    }
    fn alife_squad_data(&self, entity: u64) -> (String, String, String) {
        let Some(s) = self.simulation_session.as_ref() else {
            return Default::default();
        };
        let Some(agent) = s.living.system.bridge.agent_for(entity) else {
            return Default::default();
        };
        let Some(id) = s.living.strategic.squads.of(agent) else {
            return Default::default();
        };
        let Some(squad) = s.living.strategic.squads.squad(id) else {
            return Default::default();
        };
        (
            id.get().to_string(),
            squad.leader.get().to_string(),
            s.living
                .strategic
                .squads
                .order_for(agent)
                .map_or_else(String::new, |o| o.destination.get().to_string()),
        )
    }
    fn alife_faction_id(&self, entity: u64) -> String {
        let Some(s) = self.simulation_session.as_ref() else {
            return String::new();
        };
        let Some(id) = s.living.system.bridge.agent_for(entity) else {
            return String::new();
        };
        s.living
            .runtime()
            .registry()
            .get(id)
            .and_then(|r| r.faction)
            .map_or_else(String::new, |f| f.get().to_string())
    }
    fn alife_wallet_balance(&self, entity: u64) -> String {
        let Some(id) = self.alife_agent_for_entity(entity) else {
            return String::new();
        };
        self.alife_wallet(id)
            .map_or_else(String::new, |n| n.to_string())
    }
    fn alife_complete_quest_task(&mut self, entity: u64, task: &str) -> bool {
        task.parse::<u64>()
            .ok()
            .and_then(|n| graphon_alife::TaskId::new(n).ok())
            .is_some_and(|id| World::alife_complete_quest_task(self, entity, id))
    }
    fn alife_trade_items(
        &mut self,
        seller: u64,
        buyer: u64,
        item_instance: &str,
        quantity: u32,
        price: &str,
    ) -> bool {
        let Some(from) = self.alife_agent_for_entity(seller) else {
            return false;
        };
        let Some(to) = self.alife_agent_for_entity(buyer) else {
            return false;
        };
        let Some(instance) = item_instance
            .parse::<u64>()
            .ok()
            .and_then(|n| graphon_alife::ItemInstanceId::new(n).ok())
        else {
            return false;
        };
        let Some(amount) = price.parse::<u64>().ok() else {
            return false;
        };
        if quantity == 0 {
            return false;
        }
        self.alife_trade(graphon_alife::TradeTerms {
            from,
            to,
            from_items: vec![graphon_alife::TradeLine { instance, quantity }],
            to_items: Vec::new(),
            from_currency: 0,
            to_currency: amount,
            reservation_token: None,
        })
        .is_ok()
    }
    fn alife_emit_event(&mut self, entity: u64, name: &str) -> bool {
        if name.trim().is_empty() || name.len() > 96 {
            return false;
        }
        let Some(s) = self.simulation_session.as_mut() else {
            return false;
        };
        let Some(agent) = s.living.system.bridge.agent_for(entity) else {
            return false;
        };
        let Some(record) = s.living.runtime().registry().get(agent).cloned() else {
            return false;
        };
        let uid = name
            .bytes()
            .fold(0xcbf29ce484222325u64, |hash, b| {
                hash.wrapping_mul(0x100000001b3) ^ u64::from(b)
            })
            .max(1);
        let Some(key) = graphon_alife::AssetUid::new(uid).ok() else {
            return false;
        };
        let now = s.living.runtime().clock().tick();
        if s.living
            .strategic
            .events
            .emit(
                uid ^ agent.get().rotate_left(19),
                now,
                64,
                graphon_alife::EventScope {
                    region: Some(record.region),
                    faction: record.faction,
                    agent: Some(agent),
                },
                graphon_alife::WorldEventKind::Quest { key, active: true },
                0,
                false,
            )
            .is_err()
        {
            return false;
        }
        <Self as crate::behavior_graph::BgHost>::post_event(
            self,
            crate::behavior_graph::BgEvent::new(&format!("alife:{}", name), entity, 0, []),
        );
        true
    }
    fn vehicle_report(&mut self, report: graphon_behavior::vehicle_debug::VehicleTelemetry) {
        if self.playing && report.chassis != 0 {
            self.vehicle_telemetry.insert(report.chassis, report);
        }
    }

    fn vehicle_resource_limits(
        &mut self,
        chassis: u64,
        controller: &mut graphon_behavior::vehicle::VehicleController,
    ) {
        self.apply_vehicle_resource_limits(chassis, controller);
    }

    fn vehicle_resource_tick(
        &mut self,
        chassis: u64,
        step: &graphon_behavior::vehicle::VehicleStepResult,
        dt: f32,
        engine_on: bool,
    ) {
        if let Some(resources) = self.vehicle_resources.get_mut(&chassis) {
            resources.tick(step.engine_rpm, step.engine_torque, dt, engine_on);
        }
    }

    fn vehicle_wheel_grip_scales(
        &self,
        chassis: u64,
    ) -> [f32; graphon_behavior::vehicle::WHEEL_COUNT] {
        self.vehicle_resources
            .get(&chassis)
            .map_or([1.0; 4], |resources| resources.grip_scales())
    }

    fn vehicle_auxiliary_handbrake(&self, chassis: u64) -> bool {
        self.offroad_trailer_brake(chassis)
    }

    fn vehicle_resource_idle_tick(&mut self, chassis: u64, dt: f32) {
        if let Some(resources) = self.vehicle_resources.get_mut(&chassis) {
            resources.tick(0.0, 0.0, dt, false);
        }
    }

    fn vehicle_take_drivetrain_commands(
        &mut self,
        chassis: u64,
    ) -> Vec<graphon_behavior::vehicle::DrivetrainCommand> {
        let commands = self
            .vehicle_drivetrain_commands
            .remove(&chassis)
            .unwrap_or_default();
        if self.playing && self.has_tag(chassis, "vehicle.occupied", false) {
            commands
        } else {
            Vec::new()
        }
    }

    fn vehicle_config_source(&self, relative: &str) -> Option<String> {
        use std::path::{Component, Path, PathBuf};
        let rel = Path::new(relative);
        if rel.is_absolute()
            || rel.extension().and_then(|v| v.to_str()) != Some("gevc")
            || rel.components().any(|c| !matches!(c, Component::Normal(_)))
        {
            return None;
        }
        let roots = [
            PathBuf::from("assets"),
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets"),
        ];
        for root in roots {
            let Ok(root) = root.canonicalize() else {
                continue;
            };
            let Ok(candidate) = root.join(rel).canonicalize() else {
                continue;
            };
            if candidate.starts_with(&root) {
                if let Ok(source) = std::fs::read_to_string(candidate) {
                    return Some(source);
                }
            }
        }
        None
    }

    fn physics_set_body_mass(&mut self, id: u64, mass_kg: f32) -> bool {
        self.play_physics
            .as_mut()
            .is_some_and(|p| p.set_body_mass(id, mass_kg))
    }

    fn submit_async(
        &mut self,
        work: graphon_behavior::async_task::BgAsyncWork,
    ) -> Result<
        graphon_behavior::async_task::BgAsyncHandle,
        graphon_behavior::async_task::BgAsyncError,
    > {
        use crate::background::{BackgroundExecutor, SubmitError, TaskKey};
        use graphon_behavior::async_task::{BgAsyncError, BgAsyncHandle};
        if self.behavior_fixed_active {
            return Err(BgAsyncError::Unavailable);
        }
        self.behavior_async_sequence = self.behavior_async_sequence.wrapping_add(1);
        let key = TaskKey::new(
            "behavior-async",
            self.behavior_async_sequence.to_string(),
            self.nav_epoch,
        );
        let (handle, sender) = BgAsyncHandle::channel();
        let executor = self
            .behavior_async_executor
            .get_or_insert_with(|| BackgroundExecutor::new(1, 256));
        executor
            .try_submit(key, move |cancel| {
                let token = sender.token();
                let result = if cancel.is_cancelled() || token.is_cancelled() {
                    Err(BgAsyncError::Cancelled)
                } else {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(token)))
                        .unwrap_or(Err(BgAsyncError::Panicked))
                };
                sender.finish(result);
            })
            .map_err(|error| match error {
                SubmitError::Shutdown => BgAsyncError::Unavailable,
                _ => BgAsyncError::QueueFull,
            })?;
        Ok(handle)
    }

    fn inventory_add_component(&mut self, owner: u64, source: u64) -> Result<(), String> {
        self.inventory_add_component(owner, source)
    }

    fn inventory_remove_component(&mut self, owner: u64, source: u64) -> Result<(), String> {
        self.inventory_remove_component(owner, source)
    }

    fn inventory_has_component(&self, owner: u64, source: u64) -> Result<bool, String> {
        self.inventory_has_component(owner, source)
    }

    fn inventory_select_component(&mut self, owner: u64, source: u64) -> Result<(), String> {
        self.inventory_select_component(owner, source)
    }

    fn inventory_use_component(
        &mut self,
        owner: u64,
        source: u64,
        consume: bool,
    ) -> Result<(), String> {
        self.inventory_use_component(owner, source, consume)
    }

    fn inventory_transfer_component(
        &mut self,
        owner: u64,
        destination: u64,
        source: u64,
    ) -> Result<(), String> {
        self.inventory_transfer_component(owner, destination, source)
    }

    fn inventory_pickup_component(&mut self, owner: u64, pickup: u64) -> Result<(), String> {
        self.inventory_pickup(owner, pickup)
    }

    fn inventory_combine_component(&mut self, owner: u64, recipe: u64) -> Result<(), String> {
        self.inventory_combine(owner, recipe)
    }

    fn inventory_unlock_component(
        &mut self,
        owner: u64,
        lock: u64,
        consume: bool,
    ) -> Result<(), String> {
        self.inventory_unlock(owner, lock, consume)
    }

    fn active_camera(&self) -> u64 {
        self.play_source_camera_id().unwrap_or(0)
    }

    fn activate_camera(&mut self, camera: u64) -> bool {
        self.activate_play_camera(camera)
    }

    fn camera_pose(&self, camera: u64) -> Option<(glam::Vec3, f32, f32, f32)> {
        self.game_camera_pose(camera)
            .map(|pose| (pose.pos, pose.yaw, pose.pitch, pose.roll))
    }

    fn set_player_control(&mut self, enabled: bool) -> bool {
        self.set_play_player_control(enabled)
    }

    fn set_camera_control(&mut self, enabled: bool) -> bool {
        self.set_play_camera_control(enabled)
    }

    fn player_control_enabled(&self) -> bool {
        self.playing && self.player_control_enabled
    }

    fn camera_control_enabled(&self) -> bool {
        self.playing
            && self.player_control_enabled
            && self.camera_control_enabled
            && !self.sequence_owns_camera()
    }

    fn focused_interactable(&self) -> u64 {
        self.interaction_focus.map_or(0, |focus| focus.target)
    }

    fn interaction_prompt(&self) -> String {
        self.interaction_focus
            .and_then(|focus| self.instances.iter().find(|o| o.id == focus.target))
            .and_then(|object| object.interactable.as_ref())
            .map(|component| component.prompt.clone())
            .unwrap_or_default()
    }

    fn set_interactable_enabled(&mut self, entity: u64, enabled: bool) -> bool {
        if !self.playing {
            return false;
        }
        let Some(component) = self
            .instances
            .iter_mut()
            .find(|object| object.id == entity)
            .and_then(|object| object.interactable.as_mut())
        else {
            return false;
        };
        component.enabled = enabled;
        self.component_ranges.update(entity,component.reach());
        true
    }

    fn gameplay_property_get(
        &self,
        entity: u64,
        component: &str,
        property: &str,
    ) -> Option<crate::behavior_graph::BgValue> {
        use crate::behavior_graph::BgValue;
        use crate::scene::GameplayValue;
        if self.uses_linked_property(entity, component) {
            return self.linked_property_get(entity, component, property);
        }
        let value = self
            .instances
            .iter()
            .find(|object| object.id == entity)?
            .active_gameplay(component)?
            .get(property)?;
        match value {
            GameplayValue::Bool(value) => Some(BgValue::Bool(*value)),
            GameplayValue::Float(value) if value.is_finite() => Some(BgValue::F32(*value)),
            GameplayValue::Int(value) if value.unsigned_abs() <= 16_777_216 => {
                Some(BgValue::F32(*value as f32))
            }
            GameplayValue::String(value) => Some(BgValue::Str(value.clone())),
            GameplayValue::Vec3(value) if value.iter().all(|v| v.is_finite()) => {
                Some(BgValue::Vec3(*value))
            }
            GameplayValue::Entity(value) => Some(BgValue::Entity(*value)),
            _ => None,
        }
    }

    fn gameplay_property_set(
        &mut self,
        entity: u64,
        component: &str,
        property: &str,
        value: crate::behavior_graph::BgValue,
    ) -> Result<(), String> {
        if !self.playing {
            return Err("Изменение игровых свойств доступно только в Play".into());
        }
        use crate::behavior_graph::BgValue;
        use crate::scene::GameplayValue;
        if self.uses_linked_property(entity, component) {
            return self.linked_property_set(entity, component, property, value);
        }
        let fields = self
            .instances
            .iter_mut()
            .find(|object| object.id == entity)
            .ok_or_else(|| format!("объект #{entity} не найден"))?
            .active_gameplay_mut(component)
            .ok_or_else(|| format!("компонент {component} отсутствует"))?;
        let current = fields
            .get_mut(property)
            .ok_or_else(|| format!("свойство {component}.{property} отсутствует"))?;
        let next = match (&*current, value) {
            (GameplayValue::Bool(_), BgValue::Bool(value)) => GameplayValue::Bool(value),
            (GameplayValue::Float(_), BgValue::F32(value)) if value.is_finite() => {
                GameplayValue::Float(value)
            }
            (GameplayValue::Int(_), BgValue::F32(value))
                if value.is_finite() && value.fract() == 0.0 && value.abs() <= 16_777_216.0 =>
            {
                GameplayValue::Int(value as i64)
            }
            (GameplayValue::String(_), BgValue::Str(value)) => GameplayValue::String(value),
            (GameplayValue::Vec3(_), BgValue::Vec3(value))
                if value.iter().all(|v| v.is_finite()) =>
            {
                GameplayValue::Vec3(value)
            }
            (GameplayValue::Entity(_), BgValue::Entity(value)) => GameplayValue::Entity(value),
            _ => return Err(format!("неверный тип {component}.{property}")),
        };
        *current = next;
        Ok(())
    }

    fn sequence_start(&mut self, rel: &str) -> bool {
        self.play_named_sequence(rel)
    }

    fn sequence_stop(&mut self) -> bool {
        self.stop_current_sequence()
    }

    fn sequence_pause(&mut self) -> bool {
        self.pause_current_sequence()
    }

    fn sequence_resume(&mut self) -> bool {
        self.resume_current_sequence()
    }

    fn sequence_seek_time(&mut self, time: f32) -> bool {
        self.seek_current_sequence(time)
    }

    fn sequence_is_playing(&self) -> bool {
        self.sequence_playback()
            .is_some_and(|(_, playing, _)| playing)
    }

    /// Игровой UI (Этап 1, docs/ui.md): запись свойства элемента канваса
    /// (ноды ui-set-*). BgValue → UiValue по типам (цвета через .geb —
    /// волной data-binding/дизайнера). Этап 3: сущность с компонентом
    /// Canvas адресует свой документ — путь дописывается префиксом
    /// `#<id>/` мега-документа; иначе (и при entity == 0) — глобальный
    /// UI сцены.
    fn ui_set_property(
        &mut self,
        entity: u64,
        path: &str,
        value: crate::behavior_graph::BgValue,
    ) -> Result<(), String> {
        let value = match value {
            crate::behavior_graph::BgValue::F32(v) => graphon_ui::UiValue::F32(v),
            crate::behavior_graph::BgValue::Str(v) => graphon_ui::UiValue::Str(v),
            crate::behavior_graph::BgValue::Bool(v) => graphon_ui::UiValue::Bool(v),
            // Цвет из графов — RGB (vec3); альфа уходит в 1.0 (нода
            // ui-set-color; точную альфу правит дизайнер .gui).
            crate::behavior_graph::BgValue::Vec3(v) => {
                graphon_ui::UiValue::Color([v[0], v[1], v[2], 1.0])
            }
            other => return Err(format!("UI-свойство: тип {other:?} не поддержан")),
        };
        if (entity != 0) && self.canvas_of(entity).is_some() {
            let full_path = format!("#{entity}/{path}");
            let mut ui = self.ui.borrow_mut();
            let rt = ui.as_mut().ok_or("UI-документ не загружен")?;
            return rt.set_property(&full_path, value);
        }
        let mut ui = self.ui.borrow_mut();
        let rt = ui.as_mut().ok_or("UI-документ не загружен")?;
        rt.set_property(path, value)
    }

    fn ui_collection_command(
        &mut self,
        entity: u64,
        property: &str,
        action: &str,
        item_key: u64,
        index: usize,
        field: &str,
        payload: &str,
    ) -> Result<(), String> {
        use graphon_ui::{UiCollectionCommand as Command, UiCollectionItem, UiItemId, UiVmValue};
        let parse = || {
            serde_yaml_ng::from_str::<UiVmValue>(payload)
                .map_err(|error| format!("UI collection value: {error}"))
        };
        let key = UiItemId(item_key);
        let command = match action {
            "insert" => Command::Insert {
                index,
                item: UiCollectionItem {
                    id: key,
                    value: parse()?,
                },
            },
            "remove" => Command::Remove { id: key },
            "move" => Command::Move { id: key, index },
            "update" => Command::Update {
                id: key,
                value: parse()?,
            },
            "update_field" => Command::UpdateField {
                id: key,
                field: field.to_string(),
                value: parse()?,
            },
            _ => return Err(format!("unknown UI collection action '{action}'")),
        };
        let mut ui = self.ui.borrow_mut();
        let runtime = ui.as_mut().ok_or("UI runtime is not loaded")?;
        if runtime
            .view_models()
            .instance(entity)
            .and_then(|model| model.collection(property))
            .is_none()
        {
            return Err(format!("UI collection #{entity}.{property} not found"));
        }
        runtime
            .view_models_mut()
            .queue_collection(graphon_ui::UiCollectionMessage {
                owner: entity,
                property: property.to_string(),
                commands: vec![command],
            });
        Ok(())
    }

    /// Нода «UI: пункты списка»: маршрутизация — как в ui_set_property
    /// (канвас сущности префиксом `#<id>/`).
    fn ui_set_dropdown_options(
        &mut self,
        entity: u64,
        path: &str,
        options: Vec<String>,
    ) -> Result<(), String> {
        if (entity != 0) && self.canvas_of(entity).is_some() {
            let full_path = format!("#{entity}/{path}");
            let mut ui = self.ui.borrow_mut();
            let rt = ui.as_mut().ok_or("UI-документ не загружен")?;
            return rt.set_dropdown_options(&full_path, options);
        }
        let mut ui = self.ui.borrow_mut();
        let rt = ui.as_mut().ok_or("UI-документ не загружен")?;
        rt.set_dropdown_options(path, options)
    }

    fn ui_get_property(&self, entity: u64, path: &str) -> Option<crate::behavior_graph::BgValue> {
        let read = |rt: &graphon_ui::UiRuntime, path: &str| match rt.get_property(path) {
            Ok(graphon_ui::UiValue::F32(v)) => Some(crate::behavior_graph::BgValue::F32(v)),
            Ok(graphon_ui::UiValue::Str(v)) => Some(crate::behavior_graph::BgValue::Str(v)),
            Ok(graphon_ui::UiValue::Bool(v)) => Some(crate::behavior_graph::BgValue::Bool(v)),
            Ok(graphon_ui::UiValue::Color(c)) => {
                Some(crate::behavior_graph::BgValue::Vec3([c[0], c[1], c[2]]))
            }
            Err(_) => None,
        };
        if (entity != 0) && self.canvas_of(entity).is_some() {
            let full_path = format!("#{entity}/{path}");
            let ui = self.ui.borrow();
            let rt = ui.as_ref()?;
            return read(rt, &full_path);
        }
        let ui = self.ui.borrow();
        let rt = ui.as_ref()?;
        read(rt, path)
    }

    /// UI-анимации (Этап 4.3): имя анимации из документа канваса сущности
    /// маршрутизируется с префиксом `#<id>/` (как элементы при мерже);
    /// без канваса — глобальный UI сцены.
    fn ui_play_anim(&mut self, entity: u64, name: &str) -> Result<(), String> {
        if (entity != 0) && self.canvas_of(entity).is_some() {
            let full = format!("#{entity}/{name}");
            let mut ui = self.ui.borrow_mut();
            let rt = ui.as_mut().ok_or("UI-документ не загружен")?;
            return rt.play_anim(&full);
        }
        let mut ui = self.ui.borrow_mut();
        let rt = ui.as_mut().ok_or("UI-документ не загружен")?;
        rt.play_anim(name)
    }

    fn ui_stop_anim(&mut self, entity: u64, name: &str) {
        if (entity != 0) && self.canvas_of(entity).is_some() {
            let full = format!("#{entity}/{name}");
            let mut ui = self.ui.borrow_mut();
            if let Some(rt) = ui.as_mut() {
                rt.stop_anim(&full);
            }
            return;
        }
        let mut ui = self.ui.borrow_mut();
        if let Some(rt) = ui.as_mut() {
            rt.stop_anim(name);
        }
    }

    /// Кастомный курсор: пишем one-shot запрос, применяет main после тика
    /// (нода ui-set-cursor; меню «как в Сталкере»).
    fn ui_set_cursor(&mut self, path: &str, hotspot_x: u16, hotspot_y: u16) -> Result<(), String> {
        self.cursor_request = Some(crate::cursor::CursorSpec {
            path: path.to_string(),
            hotspot: (hotspot_x, hotspot_y),
        });
        Ok(())
    }

    /// Захват/освобождение курсора в Play (нода ui-cursor-captured):
    /// false — меню с кликабельным UI (курсор отпущен и виден),
    /// true — вернуть захват (FPS-режим).
    fn ui_set_cursor_captured(&mut self, captured: bool) -> Result<(), String> {
        self.graph_cursor_capture = Some(captured);
        self.cursor_capture_request = Some(captured);
        Ok(())
    }

    /// Событие ядра → шина кадра (та же, что у World::post_event — видна
    /// тикам следующих сущностей кадра). Поле-в-поле паритет с GameEvent
    /// (бой публикует Damage/Death через хост: deal_damage в ядре).
    fn post_event(&mut self, ev: crate::behavior_graph::BgEvent) {
        use graphon_behavior::{
            EV_ANIM, EV_COLLISION_START, EV_COLLISION_STOP, EV_DAMAGE, EV_DEATH,
            EV_MACHINE_ANIM_EVENT, EV_MACHINE_FINISHED, EV_MACHINE_MARKER,
        };
        // Имя → вариант шины; известные имена — доменные события, всё
        // прочее (в т.ч. пользовательские «Отправить событие») — Custom.
        let game = if ev.name == EV_COLLISION_START {
            GameEvent::CollisionStart {
                a: ev.entity_of("a"),
                b: ev.entity_of("b"),
                impulse: ev.f32_of("impulse"),
            }
        } else if ev.name == EV_COLLISION_STOP {
            GameEvent::CollisionStop {
                a: ev.entity_of("a"),
                b: ev.entity_of("b"),
            }
        } else if ev.name == EV_ANIM {
            GameEvent::Anim {
                entity: ev.sender,
                layer: ev.f32_of("layer") as u32,
                clip: ev.f32_of("clip") as u32,
            }
        } else if ev.name == EV_DEATH {
            GameEvent::Death {
                entity: ev.target,
                killer: ev.sender,
            }
        } else if ev.name == EV_DAMAGE {
            GameEvent::Damage {
                target: ev.target,
                killer: ev.sender,
                amount: ev.f32_of("amount"),
            }
        } else if ev.name == EV_MACHINE_FINISHED {
            GameEvent::MachineFinished {
                entity: ev.sender,
                entry: ev.str_of("entry").to_string(),
            }
        } else if ev.name == EV_MACHINE_ANIM_EVENT {
            GameEvent::MachineAnimEvent {
                entity: ev.sender,
                entry: ev.str_of("entry").to_string(),
                event: ev.str_of("event").to_string(),
            }
        } else if ev.name == EV_MACHINE_MARKER {
            GameEvent::MachineMarker {
                entity: ev.sender,
                entry: ev.str_of("entry").to_string(),
                marker: ev.str_of("marker").to_string(),
            }
        } else {
            GameEvent::Custom {
                name: ev.name.clone(),
                sender: ev.sender,
                target: ev.target,
                f32: ev.f32_of("f32"),
                flag: ev.flag_of("flag"),
                vec3: ev.vec3_of("vec3"),
                entity: ev.entity_of("entity"),
            }
        };
        self.queue_play_event(game);
    }

    // ─── Мир-операции яровых дефов (trait-путь) ──────────────────────────

    fn entity_position(&self, id: u64) -> Option<glam::Vec3> {
        self.bg_self_pos(id)
    }

    fn entity_transform(&self, id: u64) -> Option<glam::Mat4> {
        self.world_transform_of(id)
    }

    fn entity_parent(&self, id: u64) -> Option<u64> {
        self.parent_of_id(id)
    }

    fn spline_revision(&self, id: u64) -> u64 {
        World::spline_revision(self, id).unwrap_or(0)
    }

    fn spline_length(&self, id: u64) -> Option<f32> {
        World::spline_length(self, id)
    }

    fn spline_sample_distance(
        &self,
        id: u64,
        distance: f32,
    ) -> Option<graphon_behavior::BgSplineSample> {
        World::spline_sample_distance(self, id, distance).map(bg_spline_sample)
    }

    fn spline_sample_normalized(
        &self,
        id: u64,
        normalized: f32,
    ) -> Option<graphon_behavior::BgSplineSample> {
        World::spline_sample_normalized(self, id, normalized).map(bg_spline_sample)
    }

    fn spline_closest(
        &self,
        id: u64,
        point: glam::Vec3,
    ) -> Option<(graphon_behavior::BgSplineSample, f32)> {
        World::spline_closest(self, id, point)
            .map(|closest| (bg_spline_sample(closest.sample), closest.distance_to_curve))
    }

    fn entity_world_transform(&self, id: u64) -> Option<glam::Mat4> {
        self.world_transform_of(id)
    }

    fn entity_local_transform(&self, id: u64) -> Option<glam::Mat4> {
        self.entity_local_parent_of(id).map(|(local, _)| local)
    }

    fn set_entity_local_transform(&mut self, id: u64, local: glam::Mat4) -> bool {
        if !local.to_cols_array().iter().all(|v| v.is_finite()) {
            return false;
        }
        let Some(object) = self.instances.iter_mut().find(|object| object.id == id) else {
            return false;
        };
        object.local = local;
        self.play_vehicle_wheel_visuals.remove(&id);
        self.recompute_hierarchy();
        true
    }

    fn vehicle_wheel_mesh(&self, chassis: u64, index: usize) -> u64 {
        let Some(tag) = VEHICLE_WHEEL_TAGS.get(index) else {
            return 0;
        };
        let matches = |obj: &WorldObject| {
            obj.parent == Some(chassis)
                && obj.physics.is_none()
                && obj.tags.iter().any(|value| value == tag)
        };
        if self.behavior_fixed_active && self.fixed_wheel_tags_version == Some(self.tag_version) {
            let Some(ids) = self.fixed_wheel_meshes.get(&chassis) else {
                return 0;
            };
            let id = ids[index];
            if id == 0
                || self
                    .fixed_object_index(id)
                    .is_some_and(|i| matches(&self.instances[i]))
            {
                return id;
            }
        }
        self.instances
            .iter()
            .find(|obj| matches(obj))
            .map_or(0, |obj| obj.id)
    }

    fn vehicle_wheel_visuals(
        &mut self,
        chassis: u64,
        poses: [graphon_behavior::BgVehicleWheelVisual; graphon_behavior::BG_PHYSICS_BATCH_RAYS],
    ) -> u8 {
        if self.play_physics.is_none() || chassis == 0 {
            return 0;
        }
        let Some(chassis_index) = self.vehicle_object_index(chassis) else {
            return 0;
        };
        let chassis_world = self.instances[chassis_index].instance.transform;
        let chassis_scale = chassis_world.to_scale_rotation_translation().0;
        if !chassis_scale.is_finite() || chassis_scale.abs().min_element() < 1e-4 {
            return 0;
        }
        let sleeping = self.vehicle_body_sleeping(chassis);
        let mut applied = 0u8;
        for (i, pose) in poses.into_iter().enumerate() {
            if pose.entity == 0
                || pose.entity == chassis
                || poses[..i].iter().any(|other| other.entity == pose.entity)
                || !pose.mount.is_finite()
                || !pose.suspension_length.is_finite()
                || !pose.steer_angle.is_finite()
                || !pose.rotation_angle.is_finite()
                || !pose.spin_delta.is_finite()
            {
                continue;
            }
            let Some(index) = self.vehicle_object_index(pose.entity).filter(|&index| {
                let object = &self.instances[index];
                object.parent == Some(chassis) && object.physics.is_none()
            }) else {
                continue;
            };
            let initial = WheelVisualFrame {
                center: pose.mount - Vec3::Y * pose.suspension_length.max(0.0),
                yaw: pose.steer_angle,
                spin: pose.rotation_angle,
            };
            let (scale, base_rotation, _) =
                self.instances[index].local.to_scale_rotation_translation();
            let baseline = WheelVisualInterpolation {
                chassis,
                scale: scale * chassis_scale,
                parent_scale: chassis_scale,
                base_rotation,
                previous: initial,
                current: initial,
            };
            let entry = self
                .play_vehicle_wheel_visuals
                .entry(pose.entity)
                .or_insert(baseline);
            if entry.chassis != chassis {
                *entry = baseline;
            } else {
                entry.previous = entry.current;
                entry.current = WheelVisualFrame {
                    center: initial.center,
                    yaw: initial.yaw,
                    spin: entry.previous.spin + pose.spin_delta,
                };
                // Preserve adjacent phases for interpolation while avoiding
                // accumulated f32 precision loss during long drive sessions.
                if entry.current.spin.abs() > 10_000.0 {
                    let offset = (entry.current.spin / std::f32::consts::TAU).round()
                        * std::f32::consts::TAU;
                    entry.current.spin -= offset;
                    entry.previous.spin -= offset;
                }
            }
            if sleeping {
                entry.previous = entry.current;
            }
            self.instances[index].local = entry.local(1.0);
            applied += 1;
        }
        if applied != 0 && !self.behavior_fixed_active {
            self.recompute_hierarchy();
        }
        applied
    }

    /// Годится ли сущность в цель: существует, включена и имеет позицию.
    /// Камеры/свет/группы флага enabled не имеют — живы, если есть. Пулы
    /// без трансформа (декали, UI и т.п.) не годятся в навигационную цель.
    fn entity_targetable(&self, id: u64) -> bool {
        match self.instances.iter().find(|o| o.id == id) {
            Some(o) => o.enabled,
            None => self.entity_exists(id) && self.bg_self_pos(id).is_some(),
        }
    }

    fn translate(&mut self, id: u64, delta: glam::Vec3) {
        self.bg_translate(id, delta);
    }

    fn rotate_deg(&mut self, id: u64, delta_deg: glam::Vec3) {
        self.bg_rotate(id, delta_deg);
    }

    fn set_enabled(&mut self, id: u64, on: bool) {
        self.bg_set_enabled(id, on);
    }

    fn spawn_prefab(&mut self, path: &str, position: glam::Vec3) -> u64 {
        match self.spawn_gameplay_prefab(path, position) {
            Ok(id) => id,
            Err(error) => {
                log::warn!("spawn prefab: {error}");
                0
            }
        }
    }

    fn teleport(&mut self, id: u64, position: glam::Vec3, clear_velocity: bool) -> bool {
        self.teleport_entity(id, position, clear_velocity)
    }

    fn set_position(&mut self, id: u64, pos: glam::Vec3) {
        self.bg_set_position(id, pos);
    }

    fn vehicle_camera_chassis_transform(&self, chassis: u64) -> Option<Mat4> {
        self.play_camera_render_models.get(&chassis).copied()
    }

    fn vehicle_camera_look_at(&mut self, eye: glam::Vec3, at: glam::Vec3) {
        self.play_cam_manual = false;
        self.bg_camera_look_at(eye, at);
    }

    fn camera_look_at(&mut self, eye: glam::Vec3, at: glam::Vec3) {
        self.bg_camera_look_at(eye, at);
    }

    fn camera_fov(&self, id: u64) -> Option<f32> {
        self.cameras.iter().find(|c| c.id == id).map(|c| c.fov)
    }

    fn set_camera_fov(&mut self, id: u64, fov: f32) -> bool {
        let Some(camera) = self.cameras.iter_mut().find(|c| c.id == id) else {
            return false;
        };
        if !fov.is_finite() {
            return false;
        }
        camera.fov = fov.clamp(1.0, 170.0);
        true
    }

    fn move_character(
        &mut self,
        id: u64,
        delta: glam::Vec3,
        radius: f32,
        half_height: f32,
        dt: f32,
    ) -> Option<bool> {
        let g = self.bg_move_character(id, delta, radius, half_height, dt);
        if let Some(grounded) = g {
            self.bg_grounded.insert(id, grounded);
        }
        g
    }

    fn move_character_ex(
        &mut self,
        id: u64,
        delta: glam::Vec3,
        radius: f32,
        half_height: f32,
        dt: f32,
        settings: crate::behavior_graph::BgCharacterSettings,
    ) -> Option<crate::behavior_graph::BgCharacterMove> {
        let was_grounded = self.bg_grounded.get(&id).copied().unwrap_or(false);
        let settings_push_force = settings.push_force;
        let settings = graphon_physics::CharacterSettings {
            max_slope_angle: settings.max_slope_angle,
            max_step_height: settings.max_step_height,
            stick_to_floor: settings.stick_to_floor,
            stick_distance: settings.stick_distance,
        };
        let result = self.bg_move_character_push_ex(
            id,
            delta,
            radius,
            half_height,
            dt,
            &settings,
            settings_push_force,
        )?;
        self.bg_grounded.insert(id, result.grounded);
        Some(crate::behavior_graph::BgCharacterMove {
            delta: result.delta,
            grounded: result.grounded,
            landed: !was_grounded && result.grounded,
            hit_ceiling: result.hit_ceiling,
            stepped: result.stepped,
            ground_normal: result.ground_normal,
        })
    }

    fn character_can_stand(
        &self,
        id: u64,
        radius: f32,
        current_half_height: f32,
        standing_half_height: f32,
    ) -> Option<bool> {
        self.bg_character_can_stand(id, radius, current_half_height, standing_half_height)
    }

    fn character_grounded(&self, id: u64) -> Option<bool> {
        self.bg_grounded.get(&id).copied()
    }

    fn spawn_script_object(
        &mut self,
        mesh: &str,
        pos: glam::Vec3,
        collider: bool,
        script: Option<&str>,
        params: &std::collections::BTreeMap<String, crate::behavior_graph::BgValue>,
    ) -> u64 {
        // Коллайдер (47): кинематическая капсула по масштабу ноды —
        // хитскан пуль в спавненного попадает, chase двигает её синком.
        let physics = if collider {
            Some(graphon_physics::BodyParams {
                kind: graphon_physics::BodyKind::Kinematic,
                collider: graphon_physics::ColliderKind::Capsule,
                mass: 1.0,
                ..Default::default()
            })
        } else {
            None
        };
        let spawned = self.spawn_gameplay_object(
            &format!("Скрипт: {mesh}"),
            mesh,
            crate::world::trs(pos, glam::Vec3::ZERO, glam::Vec3::ONE),
            physics,
        );
        if spawned != 0 {
            if let Some(path) = script {
                if let Err(e) = self.attach_behavior(spawned, path) {
                    log::warn!("скрипт: спавн скрипта: {e}");
                }
            }
            // Стартовые значения переменных графа (боевой слой на
            // переменных: «hp» и прочие) — после назначения скрипта.
            if !params.is_empty() {
                if script.is_none() {
                    log::warn!("скрипт: params без скрипта: нечего переопределять");
                }
                self.bg_set_spawn_params(spawned, params);
            }
        }
        spawned
    }

    fn spawn_light(
        &mut self,
        pos: glam::Vec3,
        color: glam::Vec3,
        intensity: f32,
        radius: f32,
    ) -> u64 {
        self.spawn_gameplay_light(pos, color, intensity, radius)
    }

    fn destroy_entity(&mut self, id: u64) {
        // Отложенно до конца тика (play_remove): свой OnDeath и хвосты
        // веток доживают кадр, удаление сразу их оборвало бы.
        self.play_remove.push(id);
    }

    // ─── Мир-данные (read-ноды) ──────────────────────────────────────────

    fn camera_yaw(&self) -> f32 {
        self.play_cam.yaw
    }

    fn gravity_y(&self) -> f32 {
        self.physics_gravity.y
    }

    fn machine_param_f32(&self, id: u64, name: &str) -> Option<f32> {
        self.bg_machine_param_f32(id, name)
    }

    fn camera_ray(&self) -> Option<(glam::Vec3, glam::Vec3)> {
        Some((
            self.play_cam.pos,
            camera_dir(self.play_cam.yaw, self.play_cam.pitch),
        ))
    }

    fn has_tag(&self, id: u64, tag: &str, include_children: bool) -> bool {
        // Метод-вызов: свойственный World::has_tag приоритетнее трейтового.
        if self.behavior_fixed_active {
            if let Some(index) = self.fixed_object_index(id) {
                return self.instances[index]
                    .tags
                    .iter()
                    .any(|value| crate::project::tag_matches(tag, value, include_children));
            }
        }
        self.has_tag(id, tag, include_children)
    }

    fn find_by_tag(&self, tag: &str, include_children: bool) -> Vec<u64> {
        self.find_by_tag(tag, include_children)
    }

    fn find_by_tag_cached(&mut self, tag: &str, include_children: bool) -> Vec<u64> {
        // Кеш запросов тегов (инвалидация — tag_version): преследование
        // тикает каждый кадр, rescan сцены на агента дорог.
        self.find_by_tag_cached(tag, include_children)
    }

    fn nearby_entities(
        &mut self,
        pos: glam::Vec3,
        radius: f32,
        tag: &str,
        include_children: bool,
    ) -> Vec<u64> {
        self.bg_nearby_entities(pos, radius, tag, include_children)
    }

    fn add_tag(&mut self, id: u64, tag: &str) {
        self.add_tag(id, tag);
    }

    fn remove_tag(&mut self, id: u64, tag: &str) {
        self.remove_tag(id, tag);
    }

    fn entity_var_f32(&self, id: u64, name: &str) -> Option<f32> {
        self.alife_health(id, name)
            .or_else(|| self.bg_var_f32(id, name))
    }

    fn set_entity_var_f32(&mut self, id: u64, name: &str, value: f32) -> bool {
        if let Some(result) = self.alife_set_health(id, name, value) {
            return result;
        }
        self.bg_set_var_f32(id, name, value)
    }

    fn entity_var(&self, id: u64, name: &str) -> Option<crate::behavior_graph::BgValue> {
        self.alife_health(id, name)
            .map(crate::behavior_graph::BgValue::F32)
            .or_else(|| self.bg_var(id, name))
    }

    fn set_entity_var(
        &mut self,
        id: u64,
        name: &str,
        value: crate::behavior_graph::BgValue,
    ) -> bool {
        if let crate::behavior_graph::BgValue::F32(v) = &value {
            if let Some(result) = self.alife_set_health(id, name, *v) {
                return result;
            }
        }
        self.bg_set_var(id, name, value)
    }

    // ─── Групповой blackboard отрядов ────────────────────────────────────

    fn group_var(&self, tag: &str, key: &str) -> Option<crate::behavior_graph::BgValue> {
        self.bg_group_vars
            .get(&(tag.to_string(), key.to_string()))
            .cloned()
    }

    fn set_group_var(
        &mut self,
        tag: &str,
        key: &str,
        value: crate::behavior_graph::BgValue,
    ) -> bool {
        self.bg_group_vars
            .insert((tag.to_string(), key.to_string()), value);
        true
    }

    fn claim_slot(
        &mut self,
        target: u64,
        slots: u32,
        radius: f32,
        ttl: f32,
        claimant: u64,
    ) -> Option<glam::Vec3> {
        let target_pos = self.bg_self_pos(target)?;
        // Мёртвые/вышедшие агенты освобождают слот сразу, не дожидаясь TTL:
        // их из мира Play уже удалили, поза не находится.
        let dead: std::collections::HashSet<u64> = self
            .bg_slots
            .get(&target)
            .map(|cs| {
                cs.iter()
                    .filter(|c| c.claimant != claimant && self.bg_self_pos(c.claimant).is_none())
                    .map(|c| c.claimant)
                    .collect()
            })
            .unwrap_or_default();
        let now = self.play_time_s;
        let claims = self.bg_slots.entry(target).or_default();
        claims.retain(|c| !dead.contains(&c.claimant));
        graphon_behavior::host::claim_slot_in(claims, slots, radius, ttl, now, claimant, target_pos)
    }

    // ─── Физические узлы Behavior (только реальный Play-world) ──────────
    fn vehicle_body_sleeping(&self, id: u64) -> bool {
        self.play_physics
            .as_ref()
            .is_some_and(|physics| physics.is_sleeping(id))
    }

    fn vehicle_wake_body(&mut self, id: u64) {
        if let Some(physics) = self.play_physics.as_mut() {
            if physics.is_sleeping(id) {
                physics.wake_body(id);
            }
        }
    }

    fn vehicle_try_park(&mut self, id: u64, supports: [u64; 4]) -> bool {
        self.play_physics.as_mut().is_some_and(|physics| {
            supports
                .into_iter()
                .all(|body| physics.body_kind(body) == Some(graphon_physics::BodyKind::Static))
                && physics.sleep_body(id)
        })
    }

    fn physics_body_state(&self, id: u64) -> Option<graphon_behavior::BgPhysicsBodyState> {
        let p = self.play_physics.as_ref()?;
        let (linear_velocity, angular_velocity) = p.body_velocities(id)?;
        let transform = p.body_transform(id)?;
        // Body transform включает масштаб рендер-сущности. Нормализация
        // базиса убирает его из физической тяги и steering.
        let right = transform.x_axis.truncate().normalize_or_zero();
        let up = transform.y_axis.truncate().normalize_or_zero();
        let forward = -transform.z_axis.truncate().normalize_or_zero();
        Some(graphon_behavior::BgPhysicsBodyState {
            position: p.body_position(id)?,
            linear_velocity,
            angular_velocity,
            mass: p.body_mass(id)?,
            forward,
            right,
            up,
        })
    }

    fn physics_velocity_at_point(&self, id: u64, point: glam::Vec3) -> Option<glam::Vec3> {
        self.play_physics
            .as_ref()?
            .body_velocity_at_point(id, point)
    }

    fn physics_apply_force(&mut self, id: u64, v: glam::Vec3) -> bool {
        v.is_finite()
            && self
                .play_physics
                .as_mut()
                .is_some_and(|p| p.apply_force(id, v))
    }

    fn physics_apply_torque(&mut self, id: u64, v: glam::Vec3) -> bool {
        v.is_finite()
            && self
                .play_physics
                .as_mut()
                .is_some_and(|p| p.apply_torque(id, v))
    }

    fn physics_apply_impulse(&mut self, id: u64, v: glam::Vec3) -> bool {
        v.is_finite()
            && self
                .play_physics
                .as_mut()
                .is_some_and(|p| p.apply_impulse(id, v))
    }

    fn physics_apply_force_at_point(&mut self, id: u64, f: glam::Vec3, point: glam::Vec3) -> bool {
        f.is_finite()
            && point.is_finite()
            && self
                .play_physics
                .as_mut()
                .is_some_and(|p| p.apply_force_at_point(id, f, point))
    }

    fn physics_surface(&self, id: u64) -> Option<graphon_behavior::BgPhysicsSurface> {
        let (friction, restitution) = self.play_physics.as_ref()?.body_surface(id)?;
        let object = self
            .vehicle_object_index(id)
            .map(|index| &self.instances[index]);
        let material = object.map_or(0, |object| object.instance.material_asset);
        let (long, lat) = object
            .and_then(|object| object.physics)
            .map_or((friction, friction), |body| body.vehicle_grip(friction));
        Some(graphon_behavior::BgPhysicsSurface {
            material,
            friction,
            restitution,
            vehicle_grip_longitudinal: Some(long),
            vehicle_grip_lateral: Some(lat),
        })
    }

    fn physics_set_mass_distribution(
        &mut self,
        id: u64,
        local_com: glam::Vec3,
        inertia_scale: glam::Vec3,
    ) -> bool {
        self.play_physics
            .as_mut()
            .is_some_and(|p| p.set_mass_distribution(id, local_com, inertia_scale))
    }

    fn physics_mass_properties(
        &self,
        id: u64,
    ) -> Option<graphon_behavior::BgPhysicsMassProperties> {
        let (mass, local_inertia, local_inverse_inertia) =
            self.play_physics.as_ref()?.body_mass_properties(id)?;
        Some(graphon_behavior::BgPhysicsMassProperties {
            mass,
            local_inertia,
            local_inverse_inertia,
        })
    }

    fn physics_exit_capsule_clear(
        &self,
        center: glam::Vec3,
        radius: f32,
        half_height: f32,
        occupant: u64,
        chassis: u64,
    ) -> Option<bool> {
        if !center.is_finite()
            || !radius.is_finite()
            || !half_height.is_finite()
            || radius <= 0.0
            || half_height < 0.0
            || chassis == 0
        {
            return Some(false);
        }
        let physics = self.play_physics.as_ref()?;
        let hits = physics.overlap_capsule(
            center,
            radius,
            half_height,
            glam::Quat::IDENTITY,
            u16::MAX,
            false,
            Some(chassis),
        );
        Some(
            hits.into_iter()
                .all(|(id, depth)| id == occupant || id == chassis || depth <= 1e-4),
        )
    }

    fn physics_camera_sphere_cast(
        &mut self,
        origin: glam::Vec3,
        radius: f32,
        displacement: glam::Vec3,
        exclude: u64,
    ) -> Option<Option<f32>> {
        if !origin.is_finite() || !displacement.is_finite() || !radius.is_finite() || radius <= 0.0
        {
            return None;
        }
        let world = self.play_physics.as_ref()?;
        Some(
            world
                .shape_cast_sphere(
                    origin,
                    radius,
                    displacement,
                    u16::MAX,
                    (exclude != 0).then_some(exclude),
                )
                .map(|(_, toi, _, _)| toi),
        )
    }

    fn physics_raycast(
        &mut self,
        origin: glam::Vec3,
        dir: glam::Vec3,
        max_dist: f32,
        mask: u16,
        exclude: u64,
    ) -> Option<crate::behavior_graph::BgRayHit> {
        if !origin.is_finite() || !dir.is_finite() || !max_dist.is_finite() || max_dist <= 0.0 {
            return None;
        }
        let direction = dir.normalize_or_zero();
        if direction == glam::Vec3::ZERO {
            return None;
        }
        self.play_physics
            .as_mut()?
            .cast_ray_masked_ex(
                origin,
                direction,
                max_dist,
                mask,
                if exclude == 0 { None } else { Some(exclude) },
            )
            .map(|(target, dist, normal)| crate::behavior_graph::BgRayHit {
                target,
                dist,
                point: origin + direction * dist,
                normal,
            })
    }

    fn physics_raycast_batch(
        &mut self,
        queries: [graphon_behavior::BgPhysicsRayQuery; graphon_behavior::BG_PHYSICS_BATCH_RAYS],
    ) -> [Option<graphon_behavior::BgPhysicsRayHit>; graphon_behavior::BG_PHYSICS_BATCH_RAYS] {
        let valid: [bool; graphon_behavior::BG_PHYSICS_BATCH_RAYS] = std::array::from_fn(|i| {
            let query = queries[i];
            query.origin.is_finite()
                && query.dir.is_finite()
                && query.max_dist.is_finite()
                && query.max_dist > 0.0
                && query.dir.length_squared() > 1e-16
        });
        let directions: [glam::Vec3; graphon_behavior::BG_PHYSICS_BATCH_RAYS] =
            std::array::from_fn(|i| {
                if valid[i] {
                    queries[i].dir.normalize_or_zero()
                } else {
                    glam::Vec3::ZERO
                }
            });
        let raw = {
            let Some(physics) = self.play_physics.as_mut() else {
                return [None; graphon_behavior::BG_PHYSICS_BATCH_RAYS];
            };
            physics.cast_ray_batch4_masked_ex(std::array::from_fn(|i| {
                let query = queries[i];
                (
                    query.origin,
                    directions[i],
                    if valid[i] { query.max_dist } else { -1.0 },
                    query.mask,
                    (query.exclude != 0).then_some(query.exclude),
                )
            }))
        };

        std::array::from_fn(|i| {
            if !valid[i] {
                return None;
            }
            raw[i].map(|(target, dist, normal)| graphon_behavior::BgPhysicsRayHit {
                target,
                dist,
                point: queries[i].origin + directions[i] * dist,
                normal,
                surface: self.physics_surface(target).unwrap_or_default(),
            })
        })
    }

    fn debug_draw_ray(
        &mut self,
        origin: glam::Vec3,
        dir: glam::Vec3,
        length: f32,
        color: glam::Vec3,
        duration: f32,
    ) {
        let direction = dir.normalize_or_zero();
        if !origin.is_finite()
            || !direction.is_finite()
            || direction == glam::Vec3::ZERO
            || !length.is_finite()
            || !color.is_finite()
        {
            return;
        }
        self.behavior_debug_draw.push(BehaviorDebugPrimitive {
            kind: BehaviorDebugPrimitiveKind::Ray,
            start: origin,
            end: origin + direction * length.max(0.0),
            color,
            expires_at: self.play_time_s + duration.max(0.0),
        });
    }

    fn debug_draw_force(
        &mut self,
        point: glam::Vec3,
        force: glam::Vec3,
        scale: f32,
        color: glam::Vec3,
        duration: f32,
    ) {
        if !point.is_finite() || !force.is_finite() || !scale.is_finite() || !color.is_finite() {
            return;
        }
        self.behavior_debug_draw.push(BehaviorDebugPrimitive {
            kind: BehaviorDebugPrimitiveKind::Force,
            start: point,
            end: point + force * scale,
            color,
            expires_at: self.play_time_s + duration.max(0.0),
        });
    }

    fn debug_draw_contact(
        &mut self,
        point: glam::Vec3,
        normal: glam::Vec3,
        size: f32,
        color: glam::Vec3,
        duration: f32,
    ) {
        let normal = normal.normalize_or_zero();
        if !point.is_finite()
            || !normal.is_finite()
            || normal == glam::Vec3::ZERO
            || !size.is_finite()
            || !color.is_finite()
        {
            return;
        }
        self.behavior_debug_draw.push(BehaviorDebugPrimitive {
            kind: BehaviorDebugPrimitiveKind::Contact,
            start: point,
            end: point + normal * size.max(0.0),
            color,
            expires_at: self.play_time_s + duration.max(0.0),
        });
    }

    // ─── Луч и навигация ─────────────────────────────────────────────────

    fn cast_ray(
        &mut self,
        origin: glam::Vec3,
        dir: glam::Vec3,
        max_dist: f32,
        exclude: u64,
    ) -> Option<crate::behavior_graph::BgRayHit> {
        // Маска луча — строка матрицы слоя стрелка (сущность exclude).
        self.cast_ray_layered(origin, dir, max_dist, exclude)
            .map(|(id, dist, normal)| crate::behavior_graph::BgRayHit {
                target: id,
                dist,
                point: origin + dir * dist,
                normal,
            })
    }

    fn nav_path(&mut self, from: glam::Vec3, to: glam::Vec3) -> Option<Vec<glam::Vec3>> {
        self.nav_find_path(from, to)
    }

    fn nav_path_partial(
        &mut self,
        from: glam::Vec3,
        to: glam::Vec3,
    ) -> Option<(Vec<glam::Vec3>, bool)> {
        self.nav_find_path_partial(from, to)
    }

    fn nav_path_request(
        &mut self,
        requester: u64,
        graph: u64,
        node: u32,
        from: glam::Vec3,
        to: glam::Vec3,
    ) -> crate::behavior_graph::BgNavPathResult {
        if !self.simulation_local_navigation_enabled(requester) {
            return crate::behavior_graph::BgNavPathResult::Pending;
        }
        let key = (requester, graph, node);
        if self.alife_nav_for(requester).is_none() {
            return crate::behavior_graph::BgNavPathResult::Ready(None);
        }
        // Ответ принадлежит ключу ноды. Цель могла сдвинуться, пока запрос
        // ждал очередь: путь всё равно отдаём один раз, а нода решит реплан
        // по своему порогу вместо выбрасывания работы и нового A* каждый тик.
        if let Some(ready) = self.nav_ready.remove(&key) {
            return crate::behavior_graph::BgNavPathResult::Ready(
                ready.path.map(|path| (path.points, path.complete)),
            );
        }
        // Пока A* уже выполняется, не создаём новый запрос каждый тик.
        // Сдвиг цели будет обработан существующей логикой реплана после
        // одноразового потребления ответа.
        if self.nav_inflight.contains_key(&key) {
            return crate::behavior_graph::BgNavPathResult::Pending;
        }
        if !self.nav_requests.contains_key(&key) {
            self.nav_queue.push_back(key);
        }
        self.nav_requests.insert(key, NavRequest { from, to });
        crate::behavior_graph::BgNavPathResult::Pending
    }

    fn nav_capsule_supported(&self, radius: f32, half_height: f32) -> Option<bool> {
        self.navmesh.as_ref().map(|nav| {
            let config = nav.bake_config();
            // Радиус навмеша может быть меньше капсулы старого графа:
            // сохраняем совместимость, а превышение роста запрещаем.
            2.0 * (half_height.max(0.0) + radius.max(0.0)) <= config.height + 1e-3
        })
    }

    fn nav_path_request_detailed(
        &mut self,
        requester: u64,
        graph: u64,
        node: u32,
        from: glam::Vec3,
        to: glam::Vec3,
    ) -> crate::behavior_graph::BgDetailedNavPathResult {
        if !self.simulation_local_navigation_enabled(requester) {
            return crate::behavior_graph::BgDetailedNavPathResult::Pending;
        }
        let key = (requester, graph, node);
        if self.alife_nav_for(requester).is_none() {
            return crate::behavior_graph::BgDetailedNavPathResult::Ready(None);
        }
        // Сверка с актуальной целью — ответственность вызывающей ноды.
        // Здесь ответ снимается независимо от задержки очереди.
        if let Some(ready) = self.nav_ready.remove(&key) {
            return crate::behavior_graph::BgDetailedNavPathResult::Ready(ready.path.map(|path| {
                crate::behavior_graph::BgDetailedNavPath {
                    requested_to: ready.to,
                    points: path.points,
                    complete: path.complete,
                    traversals: path
                        .traversals
                        .into_iter()
                        .map(|jump| crate::behavior_graph::BgOffMeshTraversal {
                            waypoint: jump.waypoint,
                            start: jump.start,
                            end: jump.end,
                            cost: jump.cost,
                        })
                        .collect(),
                }
            }));
        }
        if self.nav_inflight.contains_key(&key) {
            return crate::behavior_graph::BgDetailedNavPathResult::Pending;
        }
        if !self.nav_requests.contains_key(&key) {
            self.nav_queue.push_back(key);
        }
        self.nav_requests.insert(key, NavRequest { from, to });
        crate::behavior_graph::BgDetailedNavPathResult::Pending
    }

    // ─── Анимация ────────────────────────────────────────────────────────

    fn play_anim(&mut self, id: u64, clip: &str, layer: usize, fade: f32) {
        self.bg_play_anim_str(id, clip, layer, fade);
    }

    fn stop_anim(&mut self, id: u64, clip: &str, fade: f32) {
        self.bg_stop_anim_str(id, clip, fade);
    }

    fn play_machine_anim(&mut self, id: u64, entry: &str) {
        self.bg_play_machine_anim(id, entry);
    }

    fn stop_machine_anim(&mut self, id: u64, entry: &str) {
        self.bg_stop_machine_anim(id, entry);
    }

    fn set_machine(&mut self, id: u64, path: &str) {
        self.bg_set_machine(id, path);
    }

    fn set_machine_fade(&mut self, scale: f32) {
        self.machine_fade_scale = scale.max(0.0);
    }

    fn set_machine_param_f32(&mut self, id: u64, name: &str, value: f32) {
        self.bg_set_machine_param_f32(id, name, value);
    }

    fn set_machine_param_bool(&mut self, id: u64, name: &str, value: bool) {
        self.bg_set_machine_param_bool(id, name, value);
    }

    fn play_nla(&mut self, id: u64, nla: &str, speed: f32) {
        self.bg_play_nla(id, nla);
        if speed > 0.0 {
            if let Some(idx) = self.instances.iter().position(|o| o.id == id) {
                if let Some(pb) = self
                    .animators
                    .iter_mut()
                    .find(|a| a.instance == idx)
                    .and_then(|a| a.nla.as_mut())
                {
                    pb.speed = speed;
                }
            }
        }
    }

    fn stop_nla(&mut self, id: u64) {
        self.bg_stop_nla(id);
    }

    fn play_section(&mut self, id: u64, section: usize, layer: usize, fade: f32) {
        self.bg_play_section(id, section, layer, fade);
    }

    fn jump_section(&mut self, id: u64, section: usize, layer: usize) {
        self.bg_jump_section(id, section, layer);
    }

    fn play_blend_space(&mut self, id: u64, space: usize, layer: usize, fade: f32) {
        self.bg_play_blend_space(id, space, layer, fade);
    }

    fn stop_blend_space(&mut self, id: u64, space: usize, fade: f32) {
        self.bg_stop_blend_space(id, space, fade);
    }

    fn set_anim_param(&mut self, id: u64, axis: usize, value: f32) {
        self.bg_set_anim_param(id, axis, value);
    }

    fn set_layer_weight(&mut self, id: u64, layer: usize, weight: f32) {
        self.bg_set_anim_layer_weight(id, layer, weight);
    }

    fn set_root_motion(&mut self, id: u64, on: bool) {
        self.bg_set_root_motion(id, on);
    }

    fn set_aim_target(&mut self, id: u64, target: Option<u64>) {
        self.bg_set_aim_target_entity(id, target);
    }

    fn set_look_target(&mut self, id: u64, target: Option<u64>) {
        self.bg_set_look_target_entity(id, target);
    }

    fn set_actor_ik_target(&mut self, actor: u64, tip: &str, target: Option<u64>) -> bool {
        self.set_actor_ik_goal(actor, tip, target)
    }

    fn set_ik_target(&mut self, id: u64, target: Option<u64>) {
        self.bg_set_ik_target_entity(id, target);
    }

    fn set_nla_ik_target(&mut self, id: u64, strip: &str, target: Option<u64>) {
        self.bg_set_nla_ik_target(id, strip, target);
    }

    // ─── Звук ────────────────────────────────────────────────────────────

    fn play_sound(
        &mut self,
        id: u64,
        buffer: &str,
        bus: &str,
        gain: f32,
        pitch: f32,
        trim: (f32, f32),
    ) {
        self.bg_play_sound(id, buffer, bus, gain, pitch, trim);
    }

    fn pad_rumble(&mut self, strong: f32, weak: f32, seconds: f32) {
        self.pad_rumble_requests.push(PadRumbleRequest {
            strong: strong.clamp(0.0, 1.0),
            weak: weak.clamp(0.0, 1.0),
            seconds: seconds.clamp(0.0, 10.0),
        });
    }

    fn play_sound_loop(
        &mut self,
        id: u64,
        key: &str,
        buffer: &str,
        bus: &str,
        gain: f32,
        pitch: f32,
        trim: (f32, f32),
    ) {
        self.bg_play_sound_loop(id, key, buffer, bus, gain, pitch, trim);
    }

    fn stop_sound_loops(&mut self, id: u64) {
        self.bg_stop_sound_loops(id);
    }

    fn set_sound_volume(&mut self, id: u64, gain: f32) {
        self.bg_set_sound_volume(id, gain);
    }

    // ─── Физика/эффекты ──────────────────────────────────────────────────

    fn set_ragdoll_active(&mut self, id: u64, on: bool) -> usize {
        self.set_ragdoll_active(id, on)
    }

    fn spawn_fx(&mut self, name: &str, mesh: &str, trs: glam::Mat4, lifetime: f32) {
        self.spawn_fx_object(name, mesh, trs, lifetime);
    }

    fn spawn_hit_decal(&mut self, point: glam::Vec3, normal: glam::Vec3) {
        // Метод-вызов: свойственный World::spawn_hit_decal приоритетнее.
        self.spawn_hit_decal(point, normal);
    }

    fn behavior_plan(
        &mut self,
        path: &str,
    ) -> Option<std::sync::Arc<crate::behavior_graph::BgPlan>> {
        // Уже загруженный граф — без перечитывания с диска (нода «Вызвать
        // граф» зовёт это на каждый exec).
        let uid = match self.behavior_uid_of(path) {
            Some(uid) => uid,
            None => self.load_behavior_graph(path).ok()?,
        };
        self.bg_plan(uid)
    }

    /// Сейвы (Э2): нода «Сохранить игру» — запрос на запись слота в конце
    /// тика (мир менять в середине исполнения графа нельзя).
    fn save_game_request(&mut self, slot: &str) {
        self.save_requests.push(slot.to_string());
    }

    /// Сейвы (Э2): нода «Загрузить игру» — последний запрос тика выигрывает.
    fn load_game_request(&mut self, slot: &str) {
        self.load_request = Some(slot.to_string());
    }

    /// Сейвы: нода «Перечислить сейвы» — слоты с датами, свежайший первым.
    fn save_slots(&self) -> Vec<(String, String)> {
        Self::list_save_infos()
            .into_iter()
            .map(|i| (i.slot, i.date))
            .collect()
    }

    /// Сцены (Б6): нода «Загрузить сцену» — последний запрос тика
    /// выигрывает; применяется в конце play_bg_tick после сейвов. Фейд >0 —
    /// не запрос, а SceneFade: своп на чёрной точке (11-20).
    fn load_scene_request(&mut self, scene: &str, fade_s: f32) {
        if fade_s > 0.0 {
            self.scene_fade = Some(SceneFade::new(scene, fade_s));
        } else {
            self.scene_load_request = Some(scene.to_string());
        }
    }

    /// Нода «Выйти из приложения»: флаг читает main после world.update —
    /// плеер закрывается штатным путём (как CloseRequested), редактор
    /// останавливает Play (Application.Quit в редакторе).
    fn quit_app_request(&mut self) {
        self.quit_request = true;
    }
}

/// Резолвер сигнатур .geb: путь ассета → объявленные входы/выходы.
/// Уже загруженный граф — из карты, иначе ленивая загрузка с диска;
/// рекурсии нет — читается только объявление.
impl crate::behavior_graph::BgSignatureResolver for World {
    fn graph_signature(&mut self, path: &str) -> Option<crate::behavior_graph::GraphSignature> {
        let uid = match self.behavior_uid_of(path) {
            Some(uid) => uid,
            None => self.load_behavior_graph(path).ok()?,
        };
        self.behavior_graphs.get(&uid).map(|g| g.signature())
    }
}

/// Визуальный скрипт на сущности (этап 23b): скомпилированный план + его
/// рантайм. Заводится в start_play из `WorldObject.behavior_graph`,
/// не сериализуется (восстанавливается компиляцией графа).
pub struct PlayBg {
    /// Per-owner stable authoring slot; zero for legacy non-mesh assignments.
    pub component_id: u64,
    pub entity: u64,
    /// uid .geb-ассета: сопоставление инстансов графу в снапшоте отладчика.
    pub graph_uid: u64,
    /// Скомпилированный план — Arc: общий с кешем bg_plans (нода «Вызвать
    /// граф» тикает тот же план без компиляции на каждый вызов).
    pub plan: std::sync::Arc<crate::behavior_graph::BgPlan>,
    pub rt: crate::behavior_graph::BgRuntime,
    /// Накопленное dt для графа с `tick_interval` (интервал 0 — не копится).
    pub tick_accum: f32,
    /// События пропущенных кадров: отдаются на ближайшем тике.
    pub pending_events: Vec<crate::behavior_graph::BgEvent>,
    /// Граф пропустил этот кадр: в конце прохода ему достанется вся шина
    /// кадра, включая события более поздних графов.
    pub skipped_frame: bool,
}

/// Снимок мутируемого контента мира для Play/Stop (этап 21c).
#[derive(Clone)]
pub struct WorldSnapshot {
    prefab_instances: Vec<PrefabInstance>,
    unresolved_prefabs: Vec<UnresolvedPrefabInstance>,
    prefab_links: HashMap<u64, PrefabLink>,
    pub time_of_day: time_of_day::TimeOfDaySettings,
    pub weather: crate::world::weather::WeatherSettings,
    pub weather_runtime: weather::WeatherRuntime,
    pub weather_preview: bool,
    pub time_state: time_of_day::clock::TimeState,
    pub sky_mode: SkyMode,
    pub(crate) scene_scatter: Vec<WorldScatterField>,
    pub deformable_scene:
        std::collections::BTreeMap<u64, crate::deformable_assets::SceneDeformableComponents>,
    pub instances: Vec<WorldObject>,
    pub lights: Vec<PointLight>,
    pub groups: Vec<GroupNode>,
    pub cameras: Vec<CameraNode>,
    pub emitters: Vec<AudioEmitter>,
    pub particles: Vec<ParticlesNode>,
    pub decals: Vec<DecalNode>,
    pub post_volumes: Vec<PostVolumeNode>,
    pub planar_material_bindings: BTreeMap<u64, u64>,
    pub(crate) inactive_planar_bindings: HashMap<u64, Arc<BTreeMap<u64, u64>>>,
    pub animators: Vec<Animator>,
    pub sync_groups: SyncGroups,
    /// Туманные объёмы: Play мутирует их (скриптовые плотности/цвета) —
    /// без этого поля Stop оставлял бы правки сессии в мире.
    pub fog_volume_nodes: Vec<FogVolumeNode>,
    /// Reflection-пробы — та же причина, что у туманных объёмов.
    pub reflection_probe_nodes: Vec<ReflectionProbeNode>,
    /// Свет/окружение/пост/туман: секвенция и скрипты Play пишут их
    /// (`apply_sequence_property`) — без снимка Stop/превью оставляли бы
    /// кадр таймлайна в мире, а Ctrl+S сохранял бы его.
    pub sun: DirectionalSnapshot,
    pub atmosphere: graphon_render::atmosphere::AtmosphereSnapshot,
    pub ambient_sky: Vec3,
    pub ambient_ground: Vec3,
    pub exposure: f32,
    pub post: PostSettingsSnapshot,
    pub(crate) scene_lut: SceneLut,
    pub(crate) scene_dirt: SceneDirt,
    pub(crate) cloud_thickness: cloud_thickness::CloudThicknessMap,
    pub fog_enabled: bool,
    pub local_fog_enabled: bool,
    pub authored_global_fog: Option<bool>,
    pub fog: graphon_render::snapshot::FogSettingsSnapshot,
    pub time_s: f32,
    /// UI-состояние мира: подмены контента в Play («Играть из стартовой»,
    /// нода «Загрузить сцену») меняют ui_doc/ui_src вместе с миром — без
    /// этих полей Стоп оставлял бы UI чужой сцены висеть над
    /// восстановленной (stop_play пересобирает рантайм ДО restore, ещё
    /// на подменённом мире). Рантайм не снимаем — restore пересобирает
    /// его из ui_src, как stop_play (правки «Интерфейса» переживают стоп).
    pub ui_doc: Option<String>,
    pub ui_lang: String,
    pub ui_theme_override: String,
    pub ui_src: std::collections::BTreeMap<String, graphon_ui::UiDocument>,
    /// Секвенция сцены: «Играть из стартовой»/нода «Загрузить сцену»
    /// подменяют мир целиком, Stop обязан вернуть ссылки/тейки/слои
    /// редакторской сцены, иначе панель и Ctrl+S получат чужую постановку.
    pub sequence: SequenceAuthoringState,
}

/// Авторское состояние секвенции сцены, переживающее Stop/превью:
/// ссылки файлов, активный файл, тейки по файлам, загруженный активный
/// ассет и рантайм-слои композиции.
#[derive(Clone, Debug, Default)]
pub struct SequenceAuthoringState {
    pub sequence_ref: Option<crate::scene::GesRef>,
    pub sequence_refs: Vec<crate::scene::GesRef>,
    pub sequence_active: usize,
    pub sequence_takes: Vec<usize>,
    pub sequence_take: usize,
    pub sequence_asset: Option<crate::sequence::SequenceAsset>,
    pub sequence_rel: Option<String>,
    pub sequence_layers: Vec<crate::world::sequence::SequenceLayer>,
}

/// Плоское пятно-декаль на земле (тонкий бокс, масштаб = диаметр пятна).
/// Без материала: WET_STAIN — цветное пятно с мокрыми нормалями, как до 50a.
pub(crate) fn stain(
    center: Vec3,
    diameter: f32,
    color: Vec3,
    alpha: f32,
    roughness: f32,
) -> DecalSnapshot {
    stain_on_surface(center, Vec3::Y, diameter, color, alpha, roughness)
}

/// Пятно-декаль на поверхности (50c): бокс ориентируется нормалью (локальная
/// Y — нормаль поверхности), лёгкое смещение вдоль неё против z-fighting.
/// Нормаль нулевая/вырожденная — ляжет плашмя (Y).
pub(crate) fn stain_on_surface(
    point: Vec3,
    normal: Vec3,
    diameter: f32,
    color: Vec3,
    alpha: f32,
    roughness: f32,
) -> DecalSnapshot {
    let n = normal.normalize_or_zero();
    let n = if n.length_squared() < 0.5 { Vec3::Y } else { n };
    let hint = if n.y.abs() > 0.95 { Vec3::X } else { Vec3::Y };
    let x = hint.cross(n).normalize_or_zero();
    let z = n.cross(x);
    let basis = Mat4::from_cols(
        x.extend(0.0),
        n.extend(0.0),
        z.extend(0.0),
        point.extend(1.0),
    );
    let model = basis
        * Mat4::from_scale(vec3(diameter, 0.08, diameter))
        * Mat4::from_translation(Vec3::Y * 0.02);
    DecalSnapshot {
        id: 0,
        shader: 0,
        sg_identity_hash: 0,
        sg_params_key: 0,
        model,
        inv_model: model.inverse(),
        color,
        alpha,
        roughness,
        metal: 0.0,
        albedo_layer: 0,
        normal_layer: 0,
        mr_layer: 0,
        blend: graphon_render::snapshot::decal_blend::WET_STAIN,
    }
}

/// Направление с конусным разбросом и TRS отрезка (этап 46) переехали в
/// ядро — combat_nodes (чистая математика выстрела,_trait-путь).

/// Детерминированный LCG — зависимости не нужны.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0
    }

    pub fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1 << 24) as f32
    }

    /// Внутреннее состояние — сейвы рантайма (Э3) продолжают поток.
    pub fn state(&self) -> u64 {
        self.0
    }

    /// Продолжение потока с сохранённого состояния (не |1: Rng::new
    /// применяет его к свежему сиду, сохранённое — уже «разогнано»).
    pub fn from_state(state: u64) -> Self {
        Self(state)
    }
}

impl World {
    /// Мир по умолчанию: реестр ассетов + сцена из файла (`GRAPHON_SCENE`
    /// или assets/scenes/demo.ges); при ошибке — встроенная демо-сцена.
    pub fn new() -> Self {
        Self::new_with_startup_source(None).0
    }

    /// The caller can move the same parsed source into the active scene session.
    pub(crate) fn new_with_startup_source(restored: Option<&str>) -> (Self, SceneData) {
        // uids.map (Б6): карта плеера — реестр одним файлом, скан с
        // backfill .meta не нужен (read-only установка, писать в билд
        // нельзя). Битая карта — фолбэк на скан (редактор так живёт
        // всегда: в репозитории uids.map нет).
        let (mut assets, asset_db, from_map) = match std::fs::read_to_string("uids.map") {
            Ok(text) => match crate::asset_ids::AssetRegistry::from_uids(&text) {
                Ok(reg) => {
                    log::info!("uids.map: {} ассетов", reg.len());
                    (reg, crate::asset_db::AssetDatabase::default(), true)
                }
                Err(e) => {
                    log::warn!("uids.map бит ({e}) — скан с backfill .meta");
                    let (reg, db) = Self::scan_asset_bases();
                    (reg, db, false)
                }
            },
            Err(_) => {
                let (reg, db) = Self::scan_asset_bases();
                (reg, db, false)
            }
        };
        // Loose-моды: uid-карты модов домешиваются до set_global_uids —
        // ensure_uid/runtime-only загрузчики должны видеть их с первого
        // чтения. Без модов это no-op.
        let uid_merge = crate::mods::merge_uids_into(&mut assets);
        if uid_merge.added + uid_merge.rel_overrides + uid_merge.uid_conflicts > 0 {
            log::info!(
                "uids: моды +{} / override {} / конфликтов {}",
                uid_merge.added,
                uid_merge.rel_overrides,
                uid_merge.uid_conflicts
            );
        }
        if from_map || crate::mods::active().is_some() {
            crate::asset_ids::set_global_uids(assets.clone());
        }
        if !asset_db.stale.is_empty() {
            log::info!(
                "ассетов изменилось со прошлого запуска: {}",
                asset_db.stale.len()
            );
        }
        // Проект (project.gproj, ПР1) — до выбора/загрузки сцены: слои и
        // матрица коллизий нужны Play-симуляции, стартовая сцена — кнопке
        // «Играть из стартовой». GRAPHON_PROJECT подменяет путь (смоки);
        // файла нет — дефолтный проект с info-логом, битый — дефолт +
        // текст ошибки в отчёт загрузки.
        let project_path = std::env::var("GRAPHON_PROJECT")
            .ok()
            .filter(|p| !p.trim().is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                crate::mods::project_path().unwrap_or_else(crate::project::default_project_path)
            });
        let (project, project_error) = crate::project::ProjectSettings::load(&project_path);
        let explicit = std::env::var("GRAPHON_SCENE").ok();
        let selection = crate::startup_scene::select(
            explicit.as_deref(), restored, DEFAULT_SCENE_PATH,
            |path| SceneData::load(path, &assets),
        );
        let (mut world, source) = Self::hydrate_initial(selection, &assets);
        world.project = project;
        world.project_load_error = project_error;
        world.project_path = project_path;
        world.asset_db = asset_db;
        world.warn_unknown_graph_tags();
        world.reload_surface_audio();
        world.apply_anim_env();
        world.apply_shader_functions_env();
        world.apply_shader_graph_env();
        world.apply_post_graph_env();
        world.apply_compute_graph_env();
        world.apply_sg_pass_env();
        world.apply_sg_compute_env();
        (world, source)
    }

    /// Скан ассет-баз редактора (реестр + база отпечатков, с backfill .meta).
    fn scan_asset_bases() -> (AssetRegistry, crate::asset_db::AssetDatabase) {
        let assets = crate::asset_ids::AssetRegistry::scan(std::path::Path::new(
            crate::asset_ids::ASSETS_ROOT,
        ));
        // Ассет-база (этап 15a): отпечатки ассетов + изменившиеся со
        // прошлого запуска (внешние правки на диске). Загрузка сцены ниже
        // читает файлы с диска — контент и так свежий; stale здесь —
        // диагностика и работа для runtime-конверсий (.blend переконвертируется
        // лениво при загрузке, см. blend::ensure_glb).
        let asset_db = crate::asset_db::AssetDatabase::load_or_scan(std::path::Path::new(
            crate::asset_ids::ASSETS_ROOT,
        ));
        (assets, asset_db)
    }

    /// Загрузка начальной сцены по пути; при ошибке — встроенная демо и
    /// текст ошибки вызывающему. Env сюда не заходит — чистая точка для
    /// тестов (env-тесты параллелятся плохо).
    #[cfg(test)]
    fn load_initial(path: &str, assets: &AssetRegistry) -> (World, Option<String>) {
        let selection = crate::startup_scene::select(Some(path), None, DEFAULT_SCENE_PATH,
            |file| SceneData::load(file, assets));
        let (world, _) = Self::hydrate_initial(selection, assets);
        let error = world.scene_load_error.clone();
        (world, error)
    }

    fn hydrate_initial(selection: crate::startup_scene::Selected<SceneData>, assets: &AssetRegistry) -> (World, SceneData) {
        if let Some(error) = &selection.error { log::warn!("Стартовая сцена: {error}"); }
        let loaded = selection.source.is_some();
        let source = selection.source.unwrap_or_else(SceneData::empty);
        if loaded {
            log::info!("Сцена «{}» из {}: {} объектов, {} огней, {} декалей",
                source.name, selection.path, source.objects.len(), source.lights.len(), source.decals.len());
        }
        let mut world = Self::from_scene_in(&source, assets);
        if loaded { world.migrate_particle_curves(); }
        world.scene_path = selection.path;
        world.scene_load_error = selection.error;
        (world, source)
    }

    /// Регистрация мутации контента (двигание/добавление/удаление). Этап 3
    /// редактора подключит счётчик к сбросу PT/GI-накопления.
    pub fn touch(&mut self) {
        self.scene_version = self.scene_version.wrapping_add(1);
    }

    /// Ревизия графов и функций для редких редакторских проверок вариантов.
    pub(crate) fn sg_graph_revision(&self) -> u64 {
        self.sg_graph_revision
    }

    /// Структурные SG-правки редки: сбрасываем только identity-кэш, не страницы
    /// динамических параметров и не остальной render-state. Публично для
    /// runtime/smoke-кода, который заменяет граф тем же uid без asset loader.
    pub fn invalidate_sg_identity_cache(&mut self) {
        self.sg_graph_revision = self.sg_graph_revision.wrapping_add(1);
        self.sg_identity_cache.borrow_mut().clear();
    }

    /// Материализация поверхностных материалов (41b): у каждой поверхности
    /// объекта — свой слот SurfaceMat со всеми значениями; отсутствующие
    /// добираются из материала объекта (рендер-идентично прежнему фолбэку).
    /// Идемпотентно: существующие оверрайды не трогаются. Вызывается после
    /// создания объектов из любых источников — сцены, префабы, спавн, вставка.
    pub fn materialize_surface_materials(&mut self) {
        for obj in &mut self.instances {
            let count = self.meshes.asset(obj.instance.mesh).surface_count();
            obj.instance.fill_inherited_surfaces(count);
        }
    }
}

impl MeshInstance {
    /// Each section without its own binding inherits the object's resolved material.
    pub(crate) fn fill_inherited_surfaces(&mut self, count: usize) {
        for index in 0..count as u32 {
            self.surface_mats.entry(index).or_insert_with(|| SurfaceMat {
                material: self.material,
                sg_params: self.sg_params.clone(),
                material_asset: self.material_asset,
                material_params: self.material_params.clone(),
                transparent: self.transparent,
            });
        }
    }
}

impl World {
    /// Stage 16: read-only authoritative collider poses after the fixed Play tick.
    /// PhysicsWorld itself stays on the main thread.
    pub(crate) fn deformable_collider_snapshots(&self) -> Vec<graphon_physics::ColliderSnapshot> {
        if !self.playing {
            return Vec::new();
        }
        self.play_physics
            .as_ref()
            .map_or_else(Vec::new, |physics| physics.collider_snapshots())
    }
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod ai_perf_tests;
#[cfg(test)]
mod group_tests;
#[cfg(test)]
mod tests;
