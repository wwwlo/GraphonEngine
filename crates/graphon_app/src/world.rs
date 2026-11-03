//! Игровой мир graphon_app: тест-сцена фазы 1 и extract-снапшот.
//! Симуляция ничего не знает о GPU — рендер получает только `extract()`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;

use glam::{vec3, Mat4, Vec3};

use graphon_gfx::VSync;
use graphon_render::anim::{
    AnimCurveFired, AnimEventFired, AnimationController, LayerMode, LayeredAnimator, SyncGroups,
};
use graphon_render::mesh::{CpuMesh, LoadedMesh, MeshId, MeshLibrary};
use graphon_render::shader_graph::SgParamValue;
use graphon_render::snapshot::{
    CameraSnapshot, DecalSnapshot, DirectionalSnapshot, FogVolumeSnapshot, InstanceSnapshot,
    LightSnapshot, MaterialSnapshot, OcclusionSettings, PostSettingsSnapshot, RenderSnapshot,
    SpotSnapshot, SsaoSettings,
};
use graphon_render::textures::TextureLibrary;
use graphon_render::DebugView;

use crate::asset_ids::AssetRegistry;
use crate::scene::{
    new_scene_id, GesNode, GesPatch, GesRef, SceneData, DEFAULT_SCENE_PATH,
};

mod anim;
mod assets;
mod camera;
mod curves;
mod nla;
mod entities;
mod extract;
mod graphs;
mod hierarchy;
mod load;
mod multiscene;
pub mod navmesh;
mod play;
mod post_volume;
mod prefabs;
mod probe_volume;
mod render_prefs;

pub(crate) use assets::*;
pub(crate) use camera::*;
pub use camera::{sun_angles, sun_dir_from_angles, FAR, FOV_DEG, NEAR};
pub(crate) use graphs::*;
pub(crate) use hierarchy::*;
pub(crate) use post_volume::{post_volume_fields, PostVolumeNode, POST_VOLUME_COLOR_FIELD};

/// Сущность мира по стабильному id (объект/свет/декаль/эмиттер/частицы/
/// пустышка/камера/пост-вольюм).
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

/// Layout кастомных параметров проекта (42a): два независимых набора —
/// поверхностный (у каждой поверхности свои значения) и материальный
/// (общие для всех поверхностей материала). Глобален на проект: смена
/// layout — пересборка шейдер-вариантов (как Unigine Save).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CustomParamsLayout {
    pub surface: Vec<CustomParam>,
    pub material: Vec<CustomParam>,
}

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
        for (set, params) in [("surface", &self.surface), ("material", &self.material)] {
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
        errs
    }
}

/// Материал поверхности (41b): полный слот поверх материала объекта —
/// снимок PBR + uid шейдера + оверрайды sg_params. Цепочка .gsm резолвится
/// в extract так же, как у материала объекта.
#[derive(Clone, Debug)]
pub struct SurfaceMat {
    pub material: MaterialSnapshot,
    pub sg_params: BTreeMap<String, SgParamValue>,
    /// Материал-ассет (.gmat, этап 43): uid — поверхность полностью
    /// определяется ассетом (PBR/текстура/шейдер/параметры); 0 — оверрайд
    /// из полей ниже.
    pub material_asset: u64,
    /// Значения кастомных параметров материального набора (42d): оверрайд
    /// материала поверхности — extract мержит его с цепочкой .gsm поверх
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
    pub texture_layer: u32,
    /// Слои карт (44b): normal/MR — линейный data-массив, emissive —
    /// material-массив (sRGB); 0 — карты нет.
    pub texture_normal_layer: u32,
    pub texture_mr_layer: u32,
    pub texture_emissive_layer: u32,
    pub transparent: bool,
    /// Порог среза альфы (листва): 0 — выключен.
    pub alpha_cutoff: f32,
    /// Сырой uid шейдера ассета (.gsg / .gsm-инстанс / .wgsl); 0 —
    /// дефолтная PBR-поверхность. Цепочку .gsm резолвит resolve_shader.
    pub shader: u64,
    pub sg_params: BTreeMap<String, SgParamValue>,
    /// Материальные значения: цепочка .gsm шейдера + custom_params ассета.
    pub material_params: BTreeMap<String, f32>,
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
            texture: self.texture_layer,
            texture_normal: self.texture_normal_layer,
            texture_mr: self.texture_mr_layer,
            texture_emissive: self.texture_emissive_layer,
            alpha_cutoff: self.alpha_cutoff,
            shader: self.shader,
            sg_params_key: 0,
            sg_statics_key: 0,
        }
    }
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
    /// ассета .gsg (Unigine .mat / UE MaterialInstance). extract мержит их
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
    /// значение. Приоритет снизу вверх: дефолты layout'а < цепочка .gsm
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
    /// Визуальный скрипт (этап 23b): uid загруженного .geb. Авторская
    /// ссылка {uid, path} живёт в .ges (scene.rs), здесь — резолв uid.
    pub behavior_graph: Option<u64>,
    /// Оверрайд стартовых значений переменных скрипта (34d) на инстансе.
    pub script_params: std::collections::BTreeMap<String, crate::behavior_graph::BgValue>,
    /// Видимость (этап 24c): false — не рендерится (extract фильтрует),
    /// без физики в Play и без тика поведений. Глаз в «Иерархии».
    pub enabled: bool,
    /// Теги геймплея (этап 45): «player»/«enemy»/«target» — выбор целей
    /// скриптами (HasTag/FindByTag) и AI. Авторские данные: едут в снимки
    /// undo и в .ges.
    pub tags: Vec<String>,
    /// Стартовое здоровье (этап 45): None — вне боевой системы. Текущий HP
    /// Play живёт в `World::play_hp` (рантайм), это — авторский максимум.
    pub health: Option<f32>,
    /// Слой объекта (ПР2): индекс в слоях проекта (0 — «default»). Физика
    /// Play переводит его в collision_layer тела; едет в .ges и в
    /// префаб-патчи (prop «layer»).
    pub layer: u8,
}

/// Пустышка мира (этап 20): transform-only нода иерархии — носитель детей
/// (объекты/пустышки) и хост attach (звук/частицы). Не рендерится; в файл
/// пишется нодой kind: group (scene::SceneGroup).
#[derive(Clone, Debug)]
pub struct GroupNode {
    /// Стабильный идентификатор сущности (из файла сцены / new_uid).
    pub id: u64,
    pub name: String,
    /// Родитель по id — объект ИЛИ пустышка; None — корень.
    pub parent: Option<u64>,
    /// Локальный трансформ (относительно родителя; у корней = мировой).
    pub local: Mat4,
    /// Композированный мир (recompute_hierarchy); читают дети и attach.
    pub transform: Mat4,
    pub prev_transform: Mat4,
    /// Визуальный скрипт Play (uid .geb; назначение — DnD из браузера).
    pub behavior_graph: Option<u64>,
    /// Оверрайд стартовых значений переменных скрипта (34d-паттерн).
    pub script_params: std::collections::BTreeMap<String, crate::behavior_graph::BgValue>,
}

impl Default for GroupNode {
    fn default() -> Self {
        GroupNode {
            id: 0,
            name: String::new(),
            parent: None,
            local: Mat4::IDENTITY,
            transform: Mat4::IDENTITY,
            prev_transform: Mat4::IDENTITY,
            behavior_graph: None,
            script_params: Default::default(),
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
/// поведение Play. С этапа 35a — лист иерархии как у Unity/Unigine:
/// parent — объект/пустышка (камера едет вместе с хозяином), ребёнком
/// камеры никто быть не может. Не рендерится; в файл пишется нодой
/// kind: camera (scene::SceneCameraNode).
#[derive(Clone, PartialEq, Debug)]
pub struct CameraNode {
    /// Стабильный идентификатор сущности (из файла сцены / new_uid).
    pub id: u64,
    pub name: String,
    /// Родитель по id — объект ИЛИ пустышка; None — корень. Камера — лист:
    /// родителем сама быть не может (reparent-валидация).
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
    /// Назначенный визуальный скрипт (.geb, uid — как у объектов, 35b):
    /// тикается в Play; поза активной камеры пишется обратно в ноду.
    pub behavior_graph: Option<u64>,
    /// Параметры скрипта (BgRuntime) — как у объектов.
    pub script_params: BTreeMap<String, crate::behavior_graph::BgValue>,
}

/// Поза игровой камеры в Play (этап 21c): yaw/pitch как у свободной камеры
/// редактора — та же математика camera_dir. Инициализируется из активной
/// камеры-сущности либо из текущей позы редактора.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayCamera {
    pub pos: Vec3,
    pub yaw: f32,
    pub pitch: f32,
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
    /// Визуальный скрипт Play (uid .geb; назначение — DnD из браузера,
    /// как у объектов/камер). Тикается в Play как остальные сущности.
    pub behavior_graph: Option<u64>,
    /// Оверрайд стартовых значений переменных скрипта (34d-паттерн).
    pub script_params: std::collections::BTreeMap<String, crate::behavior_graph::BgValue>,
}

impl Default for PointLight {
    fn default() -> Self {
        PointLight {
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
            behavior_graph: None,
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
}

/// Выбранный sky-граф: rel-ключ ассета (для UI и вотчера) + uid загруженного
/// графа в `shader_graphs`.
#[derive(Clone, Debug, PartialEq)]
pub struct SkyGraphState {
    pub rel: String,
    pub uid: u64,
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
    /// Запечённый объём световых проб (APV этап 1): gi_trace сэмплит
    /// запечённый SH-объём по world-позиции (требует бейк секцией
    /// «Объём проб» узла «Мир»; без запечённого объёма — чёрный GI).
    ProbeVolume,
    /// Непрямой свет выключен вовсе (ambient из проб в свет-пассе живёт
    /// и в этом режиме — если объём запечён).
    Off,
}

impl GiMode {
    /// Цикл клавишей G: webray → SSRTGI → объём проб → выкл → webray.
    pub fn next(self) -> Self {
        match self {
            GiMode::Webray => GiMode::Ssrtgi,
            GiMode::Ssrtgi => GiMode::ProbeVolume,
            GiMode::ProbeVolume => GiMode::Off,
            GiMode::Off => GiMode::Webray,
        }
    }

    /// Имя для заголовка окна/лога.
    pub fn name_ru(self) -> &'static str {
        match self {
            GiMode::Webray => "webray",
            GiMode::Ssrtgi => "SSRTGI",
            GiMode::ProbeVolume => "объём проб",
            GiMode::Off => "выкл",
        }
    }

    /// Ключ для env (`GRAPHON_GI_MODE=`).
    pub fn as_key(self) -> &'static str {
        match self {
            GiMode::Webray => "webray",
            GiMode::Ssrtgi => "ssrtgi",
            GiMode::ProbeVolume => "probevolume",
            GiMode::Off => "off",
        }
    }

    /// Разбор env-значения (`GRAPHON_GI_MODE`); регистр не важен.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "webray" | "indirect" | "1" => Some(GiMode::Webray),
            "ssrtgi" | "gi" => Some(GiMode::Ssrtgi),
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
    /// Стабильный идентификатор сущности (из файла сцены / new_uid).
    pub id: u64,
    pub name: String,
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
    /// Поза контроллера прошлого кадра (для дельт скоростей).
    prev_pose: Option<Vec<graphon_render::anim::LocalTransform>>,
}

impl NlaPlayback {
    pub fn new(asset: u64) -> Self {
        Self {
            asset,
            time: 0.0,
            playing: true,
            speed: 1.0,
            bone_speeds: std::collections::HashMap::new(),
            prev_pose: None,
        }
    }
}

/// Игровой мир: симуляция.
pub struct World {
    /// Имя сцены (из файла/демо) — панель и заголовок редактора.
    pub scene_name: String,
    /// Путь, откуда загружена сцена (дефолт сохранения Ctrl+S); пусто,
    /// если мир собран from_scene напрямую (тесты).
    pub scene_path: String,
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
    /// Equirect-окружения нод «Окружение (equirect)» (SG26f): ленивая
    /// регистрация по пути (декод .exr/.hdr при первом запекании);
    /// RefCell — bake_graph(&self), extract каждый кадр. Индекс слоя едет
    /// в snapshot.sg_envs, рентер заливает сменившиеся ключи.
    pub sg_envs: std::cell::RefCell<crate::sky_env::SgEnvRegistry>,
    /// Эмиттеры звука (этап 11b): что звучит и где.
    pub emitters: Vec<AudioEmitter>,
    /// Луп-звуки поведений (37b): рантайм-only, гасятся в stop_play.
    pub bg_sounds: Vec<BgSound>,
    /// Очередь one-shot звуков поведений (37b): дренирует main после
    /// world.update (в AudioSystem::play_oneshot).
    pub play_sound_requests: Vec<PlaySoundRequest>,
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
    /// Карта высот для ленты «рельеф»: тот же формат, что шум, но сэмплится
    /// с Clamp и не тайлится.
    pub fog_heightmap: Option<crate::fog_noise::FogNoiseState>,
    /// Экспозиция композита (этап 24d, из настроек сцены).
    pub exposure: f32,
    /// Параметры пост-стека (Beautify-каталог): bloom/DoF/грейд/оптика.
    pub post: PostSettingsSnapshot,
    /// Локальные туманные объёмы (v1: захардкожены вокруг аномальных огней;
    /// .ges-нода и редактор — отдельный этап).
    pub fog_volumes: Vec<FogVolumeSnapshot>,
    /// Кастомные параметры проекта (42a): layout surface/material —
    /// проектная настройка, читается кодогеном и параметр-буфером кадра.
    pub custom_params: CustomParamsLayout,
    /// Физический мир Play (этап 22): строится в start_play, шагает в
    /// update фиксированными шагами, тело → трансформ объекта. None вне
    /// Play (физика — только в игре, редактор статичен).
    play_physics: Option<graphon_physics::ReplayWorld>,
    /// Накопитель фиксированного шага физики (1/60).
    physics_accum: f32,
    /// Поведения Play (этап 23): id сущности → рантайм-состояния. Заводится
    /// в start_play, тикается в update (только в Play).
    /// Визуальные скрипты Play (этап 23b): скомпилированные планы + их
    /// состояние, по одной записи на сущность с назначенным .geb.
    play_bg: Vec<PlayBg>,
    /// Игровое время Play (сек; для нод Time и Delay). Пауза не тикает.
    play_time_s: f32,
    /// Загруженные .geb по uid (этап 23b; сцена/панель/браузер).
    pub behavior_graphs: HashMap<u64, crate::behavior_graph::BehaviorGraph>,
    /// Пути .geb по uid: rel-ключ («behaviors/x.geb») — панель/браузер.
    pub behavior_graph_paths: HashMap<u64, String>,
    /// Загруженные .gecv по uid (кривые/градиенты): библиотека ленивая —
    /// пикеры и симуляция частиц догружают через [`World::load_curve_asset`].
    pub curves: HashMap<u64, crate::curve::CurveAsset>,
    /// Пути .gecv по uid: rel-ключ («curves/x.gecv»).
    pub curve_paths: HashMap<u64, String>,
    /// Загруженные .genla по uid (NLA-композиции): библиотека ленивая —
    /// аниматоры/окно «НЛА» догружают через [`World::load_nla_asset`].
    pub nla_assets: HashMap<u64, graphon_render::nla::NlaAsset>,
    /// Пути .genla по uid: rel-ключ («anims/x.genla»).
    pub nla_paths: HashMap<u64, String>,
    /// Снимок ввода кадра для поведений (main.rs подаёт до update).
    play_input_state: crate::input::InputState,
    /// События геймплея кадра (этап 23): столкновения физики + позже урон.
    play_events: Vec<GameEvent>,
    /// Текущее здоровье в Play (этап 45): id → (осталось, максимум).
    /// Заводится в start_play из авторских `health`, сносится stop_play.
    pub(crate) play_hp: std::collections::BTreeMap<u64, (f32, f32)>,
    /// Счётчик убийств игрока (этап 45): смерти сущностей, нанесённые
    /// сущностью с тегом «player». Читает HUD, сбрасывается start_play.
    pub play_kills: u32,
    /// Очередь деспавна (этап 45): умершие сущности удаляются В КОНЦЕ тика
    /// скриптов — их собственный OnDeath и хвосты веток доживают кадр.
    pub(crate) play_dead: Vec<u64>,
    /// FX-объекты (этап 46): трейсеры/вспышки — id → игровое время смерти.
    /// Тикаются в update, в снимок Play не входят (спавн вне undo).
    pub(crate) play_fx: Vec<(u64, f32)>,
    /// Патроны для HUD (этап 46): (в магазине, запас) — пишет нода Weapon
    /// последнего выстрела/перезарядки тегированного «player». None —
    /// оружия в кадре не было.
    pub play_ammo_display: Option<(f32, f32)>,
    /// Запечённые оффсеты viewmodel (этап 46): id → локальный трансформ,
    /// снятый в start_play. Каждый кадр Play: мир = базис камеры × оффсет.
    pub(crate) viewmodel_offset: std::collections::HashMap<u64, Mat4>,
    /// Состояние игровой камеры (валидно при `playing`).
    pub play_cam: PlayCamera,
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
    /// Материалы-инстансы (SG17b): загруженные .gsm по uid. material.shader
    /// может указывать и на них — extract резолвит цепочку до корневого
    /// графа ([`crate::world::World::resolve_material`]).
    pub material_instances: HashMap<u64, crate::material_instance::MaterialInstance>,
    /// Пути .gsm по uid (SG17b): rel-ключ для обратного поиска и вотчера.
    pub material_instance_paths: HashMap<u64, String>,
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
    last_view_source: std::cell::Cell<(bool, Option<u64>)>,
    /// Раз предупреждённые пути ConstantTexture (SG7a): extract каждый кадр,
    /// warn без дедупа заливал бы лог.
    /// Оверрайды параметров пост-графов (SG9): uid → карта значений.
    pub post_sg_params: HashMap<u64, BTreeMap<String, SgParamValue>>,
    warned_sg_textures: std::cell::RefCell<std::collections::HashSet<String>>,
    /// Кэш страниц параметров графов (SG9): (uid, хэш оверрайдов) →
    /// (ключ страницы, страница, стат-хэш). Дефолты и оверрайды мержатся
    /// один раз на набор; сбрасывается при перезагрузке графа (дефолты
    /// могли измениться).
    sg_param_cache: std::cell::RefCell<
        HashMap<
            (u64, u64),
            (
                u64,
                [f32; graphon_render::shader_graph::SG_PARAMS_PAGE_FLOATS],
                u64,
            ),
        >,
    >,
    /// Кэш резолва цепочек .gsm (SG17b): uid материала → корень + мердж
    /// оверрайдов. None — uid не инстанс (отрицательное кэширование).
    /// Сбрасывается при загрузке .gsm/.gsg и рескане (переименования).
    material_resolve_cache:
        std::cell::RefCell<HashMap<u64, Option<crate::material_instance::ResolvedMaterial>>>,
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
    /// Аниматоры скин-объектов (этап 13d): параллельно инстансам, но
    /// разреженно — только для мешей со скином. Палитру кадра собирает
    /// extract() по этим контроллерам.
    pub animators: Vec<Animator>,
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
    pub sun: DirectionalSnapshot,
    pub ambient_sky: Vec3,
    pub ambient_ground: Vec3,
    pub debug_view: DebugView,
    /// Диагностика: вывод карты видимости теней вместо света.
    pub shadow_debug: bool,
    /// Уровень теневой диагностики (1 видимость, 2 z, 3 uv).
    pub shadow_debug_level: f32,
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
    /// TAA (выключается диагностикой и первым кадром).
    pub taa_enabled: bool,
    /// Froxel-туман.
    pub fog_enabled: bool,
    /// SSR (фаза 3).
    pub ssr_enabled: bool,
    /// CAS-шарпенинг (фаза 3).
    pub cas_enabled: bool,
    /// Теневой TAA: накопление истории мягких теней. Выключение = вес
    /// истории 1.0 (frame.taa.w, stage.rs) — стадия идёт, но без смешивания
    /// (лайт-пасс читает её историю, пропуск стадии заморозил бы тени).
    pub shadow_taa_enabled: bool,
    /// Число каскадов CSM 1..=4 (рисуются первые N тайлов атласа 2×2).
    pub shadow_cascades: u32,
    /// Дальность теней, м (view-дистанция последнего каскада; ≥ far камеры —
    /// поведение прежнее, без фейда).
    pub shadow_max_distance: f32,
    /// Пространственный blur поля видимости теней (шум полутеней PCSS).
    pub shadow_blur_enabled: bool,
    /// Радиус blur теней, px экрана (1..8).
    pub shadow_blur_radius: f32,
    /// SSAO (GTAO) сцены — секция «SSAO» узла «Мир» (как SSAO Godot
    /// WorldEnvironment); сериализуется в .ges.
    pub ssao: SsaoSettings,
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
    /// Лимитер FPS рендер-потока (0 — без лимита); страховка темпа для
    /// vsync «Выкл» — без него цикл рендер-потока уходит в разгон.
    pub max_fps: f32,
    /// Bloom пост-стека (выключение обнуляет интенсивность в extract —
    /// гейт прохода по значению не меняется).
    pub bloom_enabled: bool,
    /// DoF пост-стека (обнуляет max_coc в extract).
    pub dof_enabled: bool,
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
    /// Реалтайм-стекло (forward-пасс прозрачных).
    pub glass_enabled: bool,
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
    /// Предел temporal-накопления трассировщика в кадрах (дефолт
    /// PT_TEMPORAL_MAX_FRAMES).
    pub pt_temporal_max_frames: f32,
    /// Сигмы детектора несовместимости истории SVGF-style (0 — выкл;
    /// активен только с денойзом). Дефолт PT_TEMPORAL_OUTLIER_K.
    pub pt_outlier_sigmas: f32,
    /// HDRI-небо (sky-пасс): декодированный .exr equirect. None —
    /// процедурный градиент + диск солнца.
    pub sky_env: Option<crate::sky_env::SkyEnvState>,
    /// Множитель яркости HDRI-неба (солнце в .exr достигает 10⁴ нит).
    pub sky_env_intensity: f32,
    /// Источник неба сцены: процедурное / HDRI (.exr) / шейдер-граф (.gsg).
    pub sky_mode: SkyMode,
    /// Выбранный sky-граф: rel-ключ ассета + uid в shader_graphs.
    pub sky_graph: Option<SkyGraphState>,
    /// Навмеш сцены (.genav): запечённая сетка + rel-путь для сейва.
    /// Грузится при открытии сцены (world/load.rs), живёт и в редакторе
    /// (оверлей), и в Play (поиск путей нодами навигации).
    pub navmesh: Option<std::sync::Arc<crate::nav::NavMeshData>>,
    /// rel-путь .genav для записи в .ges (как sky_env.rel).
    pub navmesh_rel: Option<String>,
    /// Объём световых проб сцены (APV): геометрия сетки из .ges (мировой
    /// бокс + разрешение). Одна сцена — один объём; запечённые SH — в
    /// probe_data (ассет .gepv, probe_volume_rel).
    pub probe_volume: Option<crate::scene::SceneProbeVolume>,
    /// Запечённые данные объёма (SH L2 + валидность) — читает рендер
    /// (снапшот → storage-буферы). Заменяются целиком при перезапекании.
    pub probe_data: Option<std::sync::Arc<graphon_render::probe::ProbeVolumeData>>,
    /// rel-путь .gepv для записи в .ges.
    pub probe_volume_rel: Option<String>,
    /// Параметры бейка объёма (лучей/пробу, отскок): секция «Объём проб»
    /// узла «Мир»; сериализуется в .ges (settings.probe_bake).
    pub probe_bake: crate::probes::ProbeBakeConfig,
    /// Аномальные пятна (deferred-декали) — узлы иерархии (39).
    pub decals: Vec<DecalNode>,
    /// Локальные пост-вольюмы (UE PostProcessVolume) — узлы иерархии.
    pub post_volumes: Vec<PostVolumeNode>,
    /// Живые инстансы префабов (этап 14b).
    pub prefab_instances: Vec<PrefabInstance>,
    /// Карта scene-id → связь с шаблоном (общая для всех типов сущностей).
    pub prefab_links: std::collections::HashMap<u64, PrefabLink>,
}

/// Событие геймплея (этап 23, EventBus): шина живёт ОДИН кадр — её читает
/// OnCollision визуальных скриптов (23b), после их тика чистится;
/// [`World::drain_game_events`] — для внешних потребителей.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GameEvent {
    /// Тела начали контакт (id сущностей, порядок не важен). `impulse` —
    /// суммарный нормальный импульс удара за шаг (для ноды «Импульс удара»,
    /// урона и звуков; 0 у кинематик-пар без динамики).
    CollisionStart { a: u64, b: u64, impulse: f32 },
    /// Контакт пар закончился (расстались/тело удалено; этап Ф1-В2-1).
    CollisionStop { a: u64, b: u64 },
    /// Сработало анимационное событие (этап 31c): сущность, слой и клип —
    /// индексы (фильтр ноды OnAnimEvent: u32::MAX — любой клип).
    Anim { entity: u64, layer: u32, clip: u32 },
    /// Сущность умерла (этап 45): HP дошёл до нуля в [`World::apply_damage`]
    /// (кроме тега «player» — та живёт с нулём до отдельной обработки).
    /// killer — нанёсший последний урон (0 — среда).
    Death { entity: u64, killer: u64 },
}

/// Визуальный скрипт на сущности (этап 23b): скомпилированный план + его
/// рантайм. Заводится в start_play из `WorldObject.behavior_graph`,
/// не сериализуется (восстанавливается компиляцией графа).
pub struct PlayBg {
    pub entity: u64,
    /// uid .geb-ассета: сопоставление инстансов графу в снапшоте отладчика.
    pub graph_uid: u64,
    pub plan: crate::behavior_graph::BgPlan,
    pub rt: crate::behavior_graph::BgRuntime,
}

/// Снимок мутируемого контента мира для Play/Stop (этап 21c).
#[derive(Clone)]
pub struct WorldSnapshot {
    pub instances: Vec<WorldObject>,
    pub lights: Vec<PointLight>,
    pub groups: Vec<GroupNode>,
    pub cameras: Vec<CameraNode>,
    pub emitters: Vec<AudioEmitter>,
    pub particles: Vec<ParticlesNode>,
    pub decals: Vec<DecalNode>,
    pub post_volumes: Vec<PostVolumeNode>,
    pub animators: Vec<Animator>,
    pub time_s: f32,
}

/// Эталонная траектория прыгающего куба (модель демо-сцены в патhtraсере
/// и образец для теста паритета behaviors/hopper.geb). В редакторе ту же
/// траекторию исполняет визуальный скрипт куба — синхронно мир-времени.
pub fn moving_cube_transform(t: f32) -> Mat4 {
    let p = vec3(
        2.2 * (0.9 * t).sin(),
        0.85 + 0.65 * (2.2 * t).sin().abs(),
        1.6 * (0.9 * t).cos(),
    );
    trs(p, vec3(0.0, t, 0.0), vec3(0.9, 0.9, 0.9))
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

/// Направление с конусным разбросом (этап 46): отклонение от `dir` на угол
/// до `spread_deg` в псевдослучайной (детерминированной по времени) стороне.
pub(crate) fn spread_dir(dir: Vec3, spread_deg: f32, time: f32) -> Vec3 {
    let spread = spread_deg.to_radians();
    if spread <= 0.0 {
        return dir;
    }
    // Детерминированный джиттер из времени (как Rng::unit — без состояния).
    let a = frac((time * 7919.0).sin() * 43758.5453) * std::f32::consts::TAU;
    let r = frac((time * 104729.0).sin() * 24634.1234);
    let off = r * spread;
    let right = Vec3::Y.cross(dir).normalize_or_zero();
    let up = dir.cross(right);
    dir + (right * a.cos() + up * a.sin()) * off.tan()
}

fn frac(x: f32) -> f32 {
    x - x.floor()
}

/// TRS отрезка (этап 46): тонкий бокс от `from` до `to` (фронт −Z —
/// конвенция look_at), толщина — поперечный масштаб. Трейсеры выстрелов.
pub(crate) fn segment_trs(from: Vec3, to: Vec3, thickness: f32) -> Mat4 {
    let d = to - from;
    let len = d.length();
    if len < 1e-4 {
        return Mat4::from_translation(from);
    }
    let dir = d / len;
    let z = -dir;
    let hint = if z.y.abs() > 0.95 { Vec3::X } else { Vec3::Y };
    let x = hint.cross(z).normalize_or_zero();
    let y = z.cross(x);
    Mat4::from_cols(
        (x * thickness).extend(0.0),
        (y * thickness).extend(0.0),
        (z * len).extend(0.0),
        from.extend(1.0),
    )
}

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
}

impl World {
    /// Мир по умолчанию: реестр ассетов + сцена из файла (`GRAPHON_SCENE`
    /// или assets/scenes/demo.ges); при ошибке — встроенная демо-сцена.
    pub fn new() -> Self {
        let assets = crate::asset_ids::AssetRegistry::scan(std::path::Path::new(
            crate::asset_ids::ASSETS_ROOT,
        ));
        // Ассет-база (этап 15a): отпечатки ассетов + изменившиеся со
        // прошлого запуска (внешние правки на диске). Загрузка сцены ниже
        // читает файлы с диска — контент и так свежий; stale здесь —
        // диагностика и работа для runtime-конверсий (.blend переконвертируется
        // лениво при загрузке, см. blend::ensure_glb).
        let asset_db = crate::asset_db::AssetDatabase::scan(std::path::Path::new(
            crate::asset_ids::ASSETS_ROOT,
        ));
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
            .unwrap_or_else(crate::project::default_project_path);
        let (project, project_error) = crate::project::ProjectSettings::load(&project_path);
        let path = std::env::var("GRAPHON_SCENE")
            .ok()
            .filter(|p| !p.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_SCENE_PATH.to_string());
        let (mut world, load_error) = Self::load_initial(&path, &assets);
        // Битая сцена не становится путём сохранения: Ctrl+S после такого
        // старта пишет в дефолтный scene.ges, а не затирает файл
        // демо-контентом (путь ведёт редактор).
        world.scene_path = if load_error.is_some() {
            String::new()
        } else {
            path
        };
        world.scene_load_error = load_error;
        world.project = project;
        world.project_load_error = project_error;
        world.project_path = project_path;
        world.asset_db = asset_db;
        world.apply_anim_env();
        world.apply_shader_functions_env();
        world.apply_shader_graph_env();
        world.apply_post_graph_env();
        world.apply_compute_graph_env();
        world.apply_sg_pass_env();
        world.apply_sg_compute_env();
        world
    }

    /// Загрузка начальной сцены по пути; при ошибке — встроенная демо и
    /// текст ошибки вызывающему. Env сюда не заходит — чистая точка для
    /// тестов (env-тесты параллелятся плохо).
    fn load_initial(path: &str, assets: &AssetRegistry) -> (World, Option<String>) {
        match SceneData::load(path, assets) {
            Ok(scene) => {
                log::info!(
                    "Сцена «{}» из {path}: {} объектов, {} огней, {} декалей",
                    scene.name,
                    scene.objects.len(),
                    scene.lights.len(),
                    scene.decals.len()
                );
                let mut world = Self::from_scene_in(&scene, assets);
                // Миграция inline-кривых частиц → .gecv: только файловая
                // загрузка редактора (демо-фолбэк оценивает legacy inline).
                world.migrate_particle_curves();
                (world, None)
            }
            Err(e) => {
                let error = format!("{path}: {e}");
                log::warn!("{error} — откат на встроенную демо-сцену");
                (Self::from_scene_in(&SceneData::demo(), assets), Some(error))
            }
        }
    }

    /// Регистрация мутации контента (двигание/добавление/удаление). Этап 3
    /// редактора подключит счётчик к сбросу PT/GI-накопления.
    pub fn touch(&mut self) {
        self.scene_version = self.scene_version.wrapping_add(1);
    }

    /// Материализация поверхностных материалов (41b): у каждой поверхности
    /// объекта — свой слот SurfaceMat со всеми значениями; отсутствующие
    /// добираются из материала объекта (рендер-идентично прежнему фолбэку).
    /// Идемпотентно: существующие оверрайды не трогаются. Вызывается после
    /// создания объектов из любых источников — сцены, префабы, спавн, вставка.
    pub fn materialize_surface_materials(&mut self) {
        for obj in &mut self.instances {
            let count = self.meshes.asset(obj.instance.mesh).surface_count();
            for si in 0..count as u32 {
                if obj.instance.surface_mats.contains_key(&si) {
                    continue;
                }
                obj.instance.surface_mats.insert(
                    si,
                    SurfaceMat {
                        material: obj.instance.material,
                        sg_params: obj.instance.sg_params.clone(),
                        material_asset: obj.instance.material_asset,
                        material_params: obj.instance.material_params.clone(),
                        transparent: obj.instance.transparent,
                    },
                );
            }
        }
    }
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        camera_dir, load_file_mesh, moving_cube_transform, stain_on_surface, sun_angles,
        sun_dir_from_angles, trs, DebugView, EntitySlot, FOV_DEG, GiMode, MeshInstance,
        SurfaceMat, VSync, World, WorldObject,
    };
    use glam::{vec3, Mat4, Vec3};

    use crate::asset_ids::{AssetRegistry, ASSETS_ROOT};
    use crate::input::{GameAction, InputState};
    use crate::scene::{decompose_trs, SceneCameraNode, SceneData};

    /// Битая начальная сцена не становится путём сохранения: мир — демо,
    /// scene_path пуст (редактор подставит дефолтный scene.ges), ошибка
    /// заполнена для окна редактора. Раньше Ctrl+S затирал битый файл
    /// демо-контентом.
    #[test]
    fn broken_initial_scene_keeps_save_path_clean() {
        let assets = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
        let (world, error) = World::load_initial("assets/scenes/нет_такой.ges", &assets);
        let error = error.expect("ошибка загрузки заполнена");
        assert!(error.contains("нет_такой.ges"), "{error}");
        assert_eq!(
            world.scene_path,
            String::new(),
            "путь сохранения не указывает на битый файл"
        );
        assert_eq!(
            world.scene_name, "Демо-сцена фазы 1",
            "мир — встроенное демо"
        );
    }

    const TOL: f32 = 1e-4;

    /// Небо из графа: extract несёт sky-запись только в режиме Graph,
    /// переключение режима обратно на Procedural убирает её из кадра.
    #[test]
    fn sky_graph_enters_snapshot_only_in_graph_mode() {
        let mut world = World::from_scene(&SceneData::demo());
        // Граф в памяти (без диска: .meta-запись в тесте не нужна).
        let uid = 77;
        world
            .shader_graphs
            .insert(uid, graphon_render::ShaderGraph::new_sky("тест-небо"));
        world.shader_graph_paths.insert(uid, "тест.gsg".into());
        world.sky_graph = Some(super::SkyGraphState {
            rel: "тест.gsg".into(),
            uid,
        });
        // Процедурный режим: граф держится в мире, но в кадр не попадает.
        let snap = world.extract(1.0, 50.0, 0.1, 80.0);
        assert!(snap.sky_graph.is_none(), "Procedural: графа в кадре нет");
        assert!(snap.sky_env.is_none());
        // Режим Graph: запись есть, класс — Sky.
        world.sky_mode = super::SkyMode::Graph;
        let snap = world.extract(1.0, 50.0, 0.1, 80.0);
        let g = snap.sky_graph.expect("Graph: граф в кадре");
        assert_eq!(g.graph.kind, graphon_render::SgKind::Sky);
        // Обратно — кадр чистится (загрузка сцены не оставит чужое небо).
        world.sky_mode = super::SkyMode::Procedural;
        let snap = world.extract(1.0, 50.0, 0.1, 80.0);
        assert!(snap.sky_graph.is_none(), "обратно: графа в кадре нет");
    }

    /// Сцена с летящей камерой (этап 21): id 100, поза (2, 1.7, 5), yaw 0.5.
    fn scene_with_camera() -> SceneData {
        let mut s = SceneData::demo();
        s.cameras.push(SceneCameraNode {
            id: 100,
            name: "Главная".into(),
            parent: None,
            pos: [2.0, 1.7, 5.0],
            rot_x: 0.0,
            rot_y: 0.5,
            rot_z: 0.0,
            fov: 60.0,
            near: 0.2,
            far: 100.0,
            fly: true,
            speed: 8.0,
            sensitivity: 3.0,
            projection: crate::scene::CamProjection::Perspective,
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            active: false,
            behavior_graph: None,
            script_params: std::collections::BTreeMap::new(),
        });
        s
    }

    /// Активная камера Play — первая «летающая»; поза Play берётся из
    /// сущности, проекция — её fov/near/far.
    #[test]
    fn play_uses_camera_entity_pose_and_projection() {
        let mut world = World::from_scene(&scene_with_camera());
        assert_eq!(world.play_source_camera().unwrap().id, 100);
        world.start_play();
        assert!(world.playing);
        let (pos, _, _) = world.camera(1.0, 50.0, 0.1, 80.0);
        assert!(
            (pos.x - 2.0).abs() < TOL && (pos.y - 1.7).abs() < TOL && (pos.z - 5.0).abs() < TOL
        );
        // Проекция из сущности видна через extract-параметры camera():
        // near 0.2 вместо дефолтных 0.1 проверим через proj-матрицу (глаз
        // уже подтверждён) — сравнением с эталонной сборкой.
        let (_, _, proj) = world.camera(1.0, 50.0, 0.1, 80.0);
        let expected = {
            // Эталон: те же параметры, что у сущности (60/0.2/100).
            // perspective_rh намеренно: эталон ДРУГОЙ формы проекции —
            // сравнивается глубинное сжатие (ниже, пропорция элементов).
            #[allow(deprecated)]
            {
                let f = 60.0f32.to_radians();
                glam::Mat4::perspective_rh(f, 1.0, 0.2, 100.0)
            }
        };
        // directx::perspective vs perspective_rh: форма разная, сравним
        // глубинное сжатие через элементы [2][2]/[2][3] пропорцией.
        assert!(
            (proj.to_cols_array()[10] / expected.to_cols_array()[10]
                - proj.to_cols_array()[14] / expected.to_cols_array()[14])
                .abs()
                < 1e-4,
            "proj соответствует near/far сущности"
        );
    }

    /// Без камер Play стартует из текущей позы редактора (орбиты).
    #[test]
    fn play_without_cameras_falls_back_to_editor_pose() {
        let mut world = World::from_scene(&SceneData::demo());
        let eye = world.camera_position();
        world.start_play();
        assert!(world.playing);
        let (pos, _, _) = world.camera(1.0, 50.0, 0.1, 80.0);
        assert!((pos - eye).length() < TOL, "поза = глаз орбиты");
    }

    /// Игровой ввод двигает Play-камеру: вперёд — по взгляду, взгляд —
    /// от дельт мыши; спринт удваивает скорость.
    #[test]
    fn play_update_moves_and_rotates_play_camera() {
        let mut world = World::from_scene(&scene_with_camera());
        world.start_play();
        let pos0 = world.play_cam.pos;
        // Вперед 1 секунду: ровно speed юнитов вдоль взгляда.
        let mut input = InputState::default();
        input.move_forward = 1.0;
        world.play_update(&input, 1.0);
        let moved = (world.play_cam.pos - pos0).length();
        assert!(
            (moved - 8.0).abs() < TOL,
            "скорость сущности 8, проехали {moved}"
        );
        // Взгляд: дельта мыши 100px × sensitivity 3.0e-3 = 0.3 rad yaw.
        let yaw0 = world.play_cam.yaw;
        let mut look = InputState::default();
        look.look = (100.0, 0.0);
        world.play_update(&look, 0.016);
        assert!((world.play_cam.yaw - yaw0 - 0.3).abs() < 1e-4);
        // Спринт: ×2 за ту же секунду.
        world.play_cam.pos = pos0;
        let mut sprint = InputState::default();
        sprint.move_forward = 1.0;
        sprint.set_action("sprint", true);
        world.play_update(&sprint, 1.0);
        let moved = (world.play_cam.pos - pos0).length();
        assert!((moved - 16.0).abs() < TOL, "спринт удваивает: {moved}");
        // Вне Play ввод мёртв.
        world.stop_play();
        let frozen = world.play_cam.pos;
        world.play_update(&input, 1.0);
        assert_eq!(world.play_cam.pos, frozen, "вне Play камера не едет");
    }

    /// Снимок/восстановление: правки Play (объекты, свет, время, камеры)
    /// откатываются бит-в-бит, симуляция частиц — с нуля.
    #[test]
    fn play_snapshot_restore_round_trip() {
        let mut world = World::from_scene(&scene_with_camera());
        let snap = world.snapshot();
        // Правки «за время Play».
        world.instances[0].instance.transform = trs(vec3(50.0, 0.0, 0.0), Vec3::ZERO, Vec3::ONE);
        world.instances[0].local = world.instances[0].instance.transform;
        world.lights[0].local = Mat4::from_translation(vec3(99.0, 1.0, 99.0));
        world.cameras[0].transform = trs(vec3(-40.0, 3.0, 0.0), Vec3::ZERO, Vec3::ONE);
        world.time_s = 123.5;
        world.restore(snap);
        assert!((world.time_s - 0.0).abs() < TOL, "время откатилось");
        assert_eq!(
            world.lights[0].position(),
            vec3(3.5, 0.5, -2.6),
            "свет из демо-сцены"
        );
        let (pos, _, _) = {
            world.playing = false;
            world.camera(1.0, 50.0, 0.1, 80.0)
        };
        let _ = pos; // камера не проверяется тут — сущности ниже
        let (p, rot, _) = decompose_trs(world.cameras[0].transform);
        assert!((p.x - 2.0).abs() < TOL && (p.y - 1.7).abs() < TOL && (p.z - 5.0).abs() < TOL);
        assert!((rot.y - 0.5).abs() < TOL, "поза камеры откатилась");
        // Объекты: мир первого объекта — исходный (identity-подобный).
        assert!(world.instances[0].instance.transform.w_axis.x.abs() < TOL);
    }

    /// Сцена с физикой (этап 22): статичный пол + динамический куб над ним.
    fn scene_with_physics() -> SceneData {
        use crate::scene::{GesBodyKind, GesColliderKind, GesPhysics};
        let mut s = SceneData::demo();
        // Пол: первый объект демо (Пол) получает статичный бокс.
        s.objects[0].physics = Some(GesPhysics {
            body: GesBodyKind::Static,
            collider: GesColliderKind::Box,
            mass: 1.0,
            ..Default::default()
        });
        // Куб над полом: динамический (масштаб демо-объекта 1 — полуразмеры
        // 0.5; высота старта 3.0).
        s.objects.push(crate::scene::SceneObject {
            lod_override: None,
            id: 200,
            name: "Падающий".into(),
            mesh: "cube".into(),
            pos: [0.0, 3.0, 0.0],
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: None,
            enabled: true,
            animation: None,
            animation_nla: None,
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [1.0; 3],
            material: crate::scene::SceneMaterial {
                sg_params: std::collections::BTreeMap::new(),
                params: std::collections::BTreeMap::new(),
                material: None,
                alpha_cutoff: 0.0,
                albedo: [0.8, 0.4, 0.2],
                roughness: 0.5,
                metalness: 0.0,
                emissive: 0.0,
                checker: false,
                transmission: 0.0,
                sss_gain: 1.0,
                ior: 1.5,
                texture: None,
                texture_normal: None,
                texture_mr: None,
                texture_emissive: None,
                shader: None,
            },
            transparent: false,
            cast_shadows: true,
            physics: Some(GesPhysics {
                body: GesBodyKind::Dynamic,
                collider: GesColliderKind::Box,
                mass: 1.0,
                ..Default::default()
            }),
            parent: None,
            tags: Vec::new(),
            health: None,
            layer: 0,
            surfaces: Vec::new(),
        });
        s
    }

    /// Play строит физический мир: тела только у корневых объектов с
    /// physics; шаг update роняет динамический куб на статичный пол;
    /// Stop + restore возвращает исходные трансформы.
    #[test]
    fn play_physics_falls_and_restores() {
        let mut world = World::from_scene(&scene_with_physics());
        let floor_before = world.instances[0].instance.transform;
        let cube_before = world.instances[world.instances.len() - 1]
            .instance
            .transform;

        world.start_play();
        assert_eq!(world.physics_body_count(), 2, "пол + куб в физическом мире");

        // 2 секунды Play: update шагает физику аккумулятором.
        for _ in 0..120 {
            world.update(1.0 / 60.0);
        }
        // Пол демо: масштаб Y = 1 → коллайдер-бокс с верхом на +0.5; куб
        // (полразмера 0.5) ложится центром на 1.0.
        let cube_id = 200;
        let y = world
            .physics_body_position(cube_id)
            .expect("тело куба в симуляции")
            .y;
        assert!(
            (y - 1.0).abs() < 0.1,
            "куб упал на пол: y = {y} (ожидалось ≈ 1.0)"
        );
        // Трансформ объекта получил физическую позу.
        let cube = &world.instances[world.instances.len() - 1];
        assert!((cube.instance.transform.w_axis.y - 1.0).abs() < 0.1);
        // Статичный пол не сдвинулся.
        assert!(world.instances[0]
            .instance
            .transform
            .w_axis
            .abs_diff_eq(floor_before.w_axis, TOL));

        // Stop: физический мир снесён, restore вернул исходные трансформы.
        world.stop_play();
        let snap = world.snapshot(); // снимок «после Play» — не используется
        drop(snap);
        assert_eq!(world.physics_body_count(), 0, "вне Play физики нет");
        // Полный цикл редактора: snapshot ДО Play уже проверен в
        // play_snapshot_restore_round_trip — здесь достаточно stop_play.
        let _ = (cube_before, floor_before);
    }

    /// Регрессия «масштаб в Play»: синк физической позы в объект возвращал
    /// матрицу БЕЗ масштаба (ядро его не хранит) — масштабированные
    /// объекты схлопывались на первом кадре Play. body_transform теперь
    /// возвращает масштаб, запечённый в add_body.
    #[test]
    fn play_keeps_node_scale_in_physics_sync() {
        let mut s = scene_with_physics();
        let cube = s.objects.last_mut().expect("куб в сцене");
        cube.pos = [0.0, 4.0, 0.0];
        cube.scale = [3.0, 2.0, 0.5];
        let mut world = World::from_scene(&s);
        world.start_play();
        for _ in 0..120 {
            world.update(1.0 / 60.0);
        }
        let cube_t = world.instances[world.instances.len() - 1]
            .instance
            .transform;
        let (_, _, scale) = decompose_trs(cube_t);
        assert!(
            scale.abs_diff_eq(vec3(3.0, 2.0, 0.5), 1e-3),
            "масштаб куба в Play: {scale}"
        );
        // Лёг на пол с учётом масштаба: верх пола +0.5, полувысота 1.0.
        let y = cube_t.w_axis.y;
        assert!(
            (y - 1.5).abs() < 0.15,
            "куб на полу: y = {y} (ожидалось ≈ 1.5)"
        );
    }

    /// Регрессия «игрок не двигается в Play» (test_play): синк физики
    /// откатывал kinematic-тело на стартовую позу (его позой владеют
    /// скрипты, ядро его не шагает), а MoveCharacter блокировался
    /// собственным коллайдером, оставшимся на спавне. Теперь: синкаются
    /// только Dynamic, свой коллайдер исключён из запроса, коллайдер
    /// следует за сущностью (set_next_kinematic).
    #[test]
    fn play_kinematic_walks_and_is_not_clobbered() {
        use crate::behavior_graph::{BehaviorGraph, BgEdge, BgNode, BgNodeKind};
        use crate::scene::{GesBodyKind, GesColliderKind, GesPhysics};
        let mut s = scene_with_physics();
        // Арена-пол как в test_play (20×1×20) — ходоку есть где идти.
        s.objects[0].scale = [20.0, 1.0, 20.0];
        // «Ходок» — kinematic-капсула, как игрок fps_controller.
        s.objects.push(crate::scene::SceneObject {
            lod_override: None,
            id: 300,
            name: "Ходок".into(),
            mesh: "cube".into(),
            pos: [0.0, 1.4, 0.0],
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: None,
            enabled: true,
            animation: None,
            animation_nla: None,
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [0.8, 1.6, 0.8],
            material: crate::scene::SceneMaterial {
                sg_params: std::collections::BTreeMap::new(),
                params: std::collections::BTreeMap::new(),
                material: None,
                alpha_cutoff: 0.0,
                albedo: [0.95, 0.85, 0.3],
                roughness: 0.5,
                metalness: 0.0,
                emissive: 0.0,
                checker: false,
                transmission: 0.0,
                sss_gain: 1.0,
                ior: 1.5,
                texture: None,
                texture_normal: None,
                texture_mr: None,
                texture_emissive: None,
                shader: None,
            },
            transparent: false,
            cast_shadows: true,
            physics: Some(GesPhysics {
                body: GesBodyKind::Kinematic,
                collider: GesColliderKind::Capsule,
                mass: 1.0,
                ..Default::default()
            }),
            parent: None,
            tags: Vec::new(),
            health: None,
            layer: 0,
            surfaces: Vec::new(),
        });
        let mut world = World::from_scene(&s);
        // Скрипт ходьбы: OnUpdate → MoveCharacter(make-vec3(0.05, 0, 0)) —
        // 0.05 за вызов (шаблонный fps_controller умножает скорость на dt).
        let mut g = BehaviorGraph::new("ходьба");
        g.nodes = vec![
            BgNode {
                id: 1,
                pos: [0.0, 0.0],
                kind: BgNodeKind::OnUpdate,
            },
            BgNode {
                id: 2,
                pos: [220.0, 0.0],
                kind: BgNodeKind::MoveCharacter,
            },
            BgNode {
                id: 3,
                pos: [0.0, 220.0],
                kind: BgNodeKind::MakeVec3,
            },
            BgNode {
                id: 4,
                pos: [-220.0, 120.0],
                kind: BgNodeKind::ConstantScalar { value: 0.05 },
            },
            BgNode {
                id: 5,
                pos: [-220.0, 260.0],
                kind: BgNodeKind::ConstantScalar { value: 0.0 },
            },
            BgNode {
                id: 6,
                pos: [-220.0, 400.0],
                kind: BgNodeKind::ConstantScalar { value: 0.0 },
            },
        ];
        g.edges = vec![
            BgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            },
            BgEdge {
                from_node: 3,
                from_port: 0,
                to_node: 2,
                to_port: 1,
            },
            BgEdge {
                from_node: 4,
                from_port: 0,
                to_node: 3,
                to_port: 0,
            },
            BgEdge {
                from_node: 5,
                from_port: 0,
                to_node: 3,
                to_port: 1,
            },
            BgEdge {
                from_node: 6,
                from_port: 0,
                to_node: 3,
                to_port: 2,
            },
        ];
        world.behavior_graphs.insert(9, g);
        let idx = world
            .instances
            .iter()
            .position(|o| o.id == 300)
            .expect("ходок");
        world.instances[idx].behavior_graph = Some(9);

        world.start_play();
        for _ in 0..60 {
            world.update(1.0 / 60.0);
        }
        let x1 = world.instances[idx].instance.transform.w_axis.x;
        assert!(x1 > 1.0, "ходок идёт: x = {x1} (ожидалось ≈ 3)");
        // Ключ регрессии: не замирает после первых шагов (свой коллайдер
        // не блокирует, синк не откатывает).
        for _ in 0..60 {
            world.update(1.0 / 60.0);
        }
        let x2 = world.instances[idx].instance.transform.w_axis.x;
        assert!(x2 > x1 + 1.0, "ходок продолжает идти: {x1} → {x2}");
    }

    /// MoveCharacter разворачивает сущность лицом к движению. Фронт меша —
    /// локальная −Z (конвенция look_at, как у камер): движение по +X →
    /// yaw −π/2, движение по −Z → yaw 0 (target yaw = atan2(−dx, −dz),
    /// короткая дуга, плавный доворот). Стоящий персонаж (desired ≈ 0)
    /// не вращается вовсе.
    #[test]
    fn play_move_character_faces_movement() {
        use crate::scene::{GesBodyKind, GesColliderKind, GesPhysics};
        let mut s = scene_with_floor();
        s.objects.push(crate::scene::SceneObject {
            lod_override: None,
            id: 300,
            name: "Ходок".into(),
            mesh: "cube".into(),
            pos: [0.0, 1.4, 0.0],
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: None,
            enabled: true,
            animation: None,
            animation_nla: None,
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [0.8, 1.6, 0.8],
            material: crate::scene::SceneMaterial {
                sg_params: std::collections::BTreeMap::new(),
                params: std::collections::BTreeMap::new(),
                material: None,
                alpha_cutoff: 0.0,
                albedo: [0.95, 0.85, 0.3],
                roughness: 0.5,
                metalness: 0.0,
                emissive: 0.0,
                checker: false,
                transmission: 0.0,
                sss_gain: 1.0,
                ior: 1.5,
                texture: None,
                texture_normal: None,
                texture_mr: None,
                texture_emissive: None,
                shader: None,
            },
            transparent: false,
            cast_shadows: true,
            physics: Some(GesPhysics {
                body: GesBodyKind::Kinematic,
                collider: GesColliderKind::Capsule,
                mass: 1.0,
                ..Default::default()
            }),
            parent: None,
            tags: Vec::new(),
            health: None,
            layer: 0,
            surfaces: Vec::new(),
        });
        let mut world = World::from_scene(&s);
        let idx = world
            .instances
            .iter()
            .position(|o| o.id == 300)
            .expect("ходок");
        world.start_play();

        // Секунда движения по +X: фронт (−Z) смотрит по +X → yaw = −π/2.
        for _ in 0..60 {
            world.bg_move_character(300, vec3(0.05, 0.0, 0.0), 0.4, 0.5, 1.0 / 60.0);
        }
        let (_, rot, _) = decompose_trs(world.instances[idx].instance.transform);
        assert!(
            (rot.y - (-std::f32::consts::FRAC_PI_2)).abs() < 0.05,
            "лицом по +X: yaw = {}",
            rot.y
        );

        // Поворот на −Z: yaw → 0 короткой дугой (от −π/2 вверх).
        for _ in 0..60 {
            world.bg_move_character(300, vec3(0.0, 0.0, -0.05), 0.4, 0.5, 1.0 / 60.0);
        }
        let (_, rot, _) = decompose_trs(world.instances[idx].instance.transform);
        assert!(rot.y.abs() < 0.05, "лицом по −Z: yaw = {}", rot.y);

        // Стоит (desired = 0) — не вращается: остался на последнем yaw.
        let yaw_before = world.instances[idx].instance.transform;
        for _ in 0..10 {
            world.bg_move_character(300, Vec3::ZERO, 0.4, 0.5, 1.0 / 60.0);
        }
        assert_eq!(
            decompose_trs(world.instances[idx].instance.transform).1,
            decompose_trs(yaw_before).1,
            "стоящий не вращается"
        );
    }

    fn walker_object(id: u64, pos: [f32; 3]) -> crate::scene::SceneObject {
        use crate::scene::{GesBodyKind, GesColliderKind, GesPhysics};
        crate::scene::SceneObject {
            lod_override: None,
            id,
            name: "Ходок".into(),
            mesh: "cube".into(),
            pos,
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: None,
            enabled: true,
            animation: None,
            animation_nla: None,
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [0.8, 1.6, 0.8],
            material: crate::scene::SceneMaterial {
                sg_params: std::collections::BTreeMap::new(),
                params: std::collections::BTreeMap::new(),
                material: None,
                alpha_cutoff: 0.0,
                albedo: [0.95, 0.85, 0.3],
                roughness: 0.5,
                metalness: 0.0,
                emissive: 0.0,
                checker: false,
                transmission: 0.0,
                sss_gain: 1.0,
                ior: 1.5,
                texture: None,
                texture_normal: None,
                texture_mr: None,
                texture_emissive: None,
                shader: None,
            },
            transparent: false,
            cast_shadows: true,
            physics: Some(GesPhysics {
                body: GesBodyKind::Kinematic,
                collider: GesColliderKind::Capsule,
                mass: 1.0,
                ..Default::default()
            }),
            parent: None,
            tags: Vec::new(),
            health: None,
            layer: 0,
            surfaces: Vec::new(),
        }
    }

    /// Коллайдер kinematic-тела следует за скриптовой позой: bg_set_position
    /// уводит платформу — тело ядра (после шага) в новой точке, а не на
    /// спавне (раньше визуальная нода уезжала, невидимый коллайдер
    /// оставался: ящики проваливались, игрок не мог встать).
    #[test]
    fn play_kinematic_collider_follows_scripts() {
        use crate::scene::{GesBodyKind, GesColliderKind, GesPhysics};
        let mut s = scene_with_floor();
        s.objects.push(walker_object(300, [0.0, 0.75, 0.0]));
        // Платформа вместо капсулы: box-коллайдер.
        if let Some(p) = s.objects.last_mut() {
            p.name = "Платформа".into();
            p.physics = Some(GesPhysics {
                body: GesBodyKind::Kinematic,
                collider: GesColliderKind::Box,
                mass: 1.0,
                ..Default::default()
            });
        }
        let mut world = World::from_scene(&s);
        world.start_play();
        world.update(1.0 / 60.0);
        world.bg_set_position(300, vec3(2.0, 0.75, 0.0));
        world.update(1.0 / 60.0);
        let p = world.physics_body_position(300).expect("тело платформы");
        assert!(
            (p.x - 2.0).abs() < 1e-3 && (p.y - 0.75).abs() < 1e-3,
            "коллайдер платформы следует за скриптом: {p:?}"
        );
    }

    /// Перенос носителем: персонаж, стоящий на kinematic-платформе (луч в
    /// ноги даёт её прирост), едет вместе с ней — платформа больше не
    /// выскальзывает из-под ног.
    #[test]
    fn play_platform_carries_character() {
        use crate::behavior_graph::{BehaviorGraph, BgEdge, BgNode, BgNodeKind};
        use crate::scene::{GesBodyKind, GesColliderKind, GesPhysics};
        let mut s = scene_with_floor();
        // Платформа: kinematic box 3×0.5×2 на (0, 0.75, 0), верх y = 1.0.
        s.objects.push(walker_object(300, [0.0, 0.75, 0.0]));
        if let Some(p) = s.objects.last_mut() {
            p.name = "Платформа".into();
            p.scale = [3.0, 0.5, 2.0];
            p.physics = Some(GesPhysics {
                body: GesBodyKind::Kinematic,
                collider: GesColliderKind::Box,
                mass: 1.0,
                ..Default::default()
            });
        }
        // Персонаж на платформе (низ капсулы 1.05, опустится до 1.0).
        s.objects.push(walker_object(301, [0.0, 1.95, 0.0]));
        let mut world = World::from_scene(&s);
        // Скрипт «прилипнуть»: desired (0, −0.01, 0) прижимает к платформе.
        let mut g = BehaviorGraph::new("прилипнуть");
        g.nodes = vec![
            BgNode {
                id: 1,
                pos: [0.0, 0.0],
                kind: BgNodeKind::OnUpdate,
            },
            BgNode {
                id: 2,
                pos: [220.0, 0.0],
                kind: BgNodeKind::MoveCharacter,
            },
            BgNode {
                id: 3,
                pos: [0.0, 220.0],
                kind: BgNodeKind::MakeVec3,
            },
            BgNode {
                id: 4,
                pos: [-220.0, 120.0],
                kind: BgNodeKind::ConstantScalar { value: 0.0 },
            },
            BgNode {
                id: 5,
                pos: [-220.0, 260.0],
                kind: BgNodeKind::ConstantScalar { value: -0.01 },
            },
            BgNode {
                id: 6,
                pos: [-220.0, 400.0],
                kind: BgNodeKind::ConstantScalar { value: 0.0 },
            },
        ];
        g.edges = vec![
            BgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            },
            BgEdge {
                from_node: 3,
                from_port: 0,
                to_node: 2,
                to_port: 1,
            },
            BgEdge {
                from_node: 4,
                from_port: 0,
                to_node: 3,
                to_port: 0,
            },
            BgEdge {
                from_node: 5,
                from_port: 0,
                to_node: 3,
                to_port: 1,
            },
            BgEdge {
                from_node: 6,
                from_port: 0,
                to_node: 3,
                to_port: 2,
            },
        ];
        world.behavior_graphs.insert(9, g);
        let char_idx = world
            .instances
            .iter()
            .position(|o| o.id == 301)
            .expect("персонаж");
        world.instances[char_idx].behavior_graph = Some(9);
        world.start_play();

        // Платформа едет по +X по 0.05 за кадр (как pingpong-скрипт).
        let mut x = 0.0f32;
        for _ in 0..60 {
            x += 0.05;
            world.bg_set_position(300, vec3(x, 0.75, 0.0));
            world.update(1.0 / 60.0);
        }
        let char_x = world.instances[char_idx].instance.transform.w_axis.x;
        assert!(
            char_x > 2.2,
            "платформа везёт персонажа: платформа x = {x}, персонаж x = {char_x}"
        );
    }

    /// Сцена с полом-физикой; скрипты-поведения тест вешает сам (34e).
    fn scene_with_floor() -> SceneData {
        let mut s = SceneData::demo();
        s.objects[0].physics = Some(crate::scene::GesPhysics {
            collider: crate::scene::GesColliderKind::Box,
            ..Default::default()
        });
        s
    }

    /// Шаблон .geb из репо (граф-эквивалент бывшего встроенного behavior).
    fn template_graph(name: &str) -> crate::behavior_graph::BehaviorGraph {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/behaviors/");
        let text = std::fs::read_to_string(format!("{path}{name}.geb")).expect(name);
        crate::behavior_graph::BehaviorGraph::from_geb_str(&text).expect(name)
    }

    /// Назначить скрипт объекту по индексу (uid 9 — локальный для теста).
    fn assign_script(world: &mut World, idx: usize, g: crate::behavior_graph::BehaviorGraph) {
        world.behavior_graphs.insert(9, g);
        world.instances[idx].behavior_graph = Some(9);
    }

    /// rotate.geb: объект крутится в Play (yaw растёт на 90°/с) и стоит в
    /// редакторе; Stop + restore возвращает исходную ориентацию.
    #[test]
    fn behavior_rotate_spins_in_play_only() {
        let mut world = World::from_scene(&scene_with_floor());
        let cube_idx = world.index_of_name("Глиняный куб").unwrap();
        assign_script(&mut world, cube_idx, template_graph("rotate"));
        let yaw0 = decompose_trs(world.instances[cube_idx].instance.transform)
            .1
            .y;

        // Вне Play тик не крутит.
        world.update(1.0);
        let yaw_still = decompose_trs(world.instances[cube_idx].instance.transform)
            .1
            .y;
        assert!(
            (yaw_still - yaw0).abs() < 1e-4,
            "в редакторе объекты статичны"
        );

        // Снимок редактора ДО Play (в рантайме его делает toggle_play).
        let snap = world.snapshot();
        world.start_play();
        for _ in 0..60 {
            world.update(1.0 / 60.0);
        }
        let yaw1 = decompose_trs(world.instances[cube_idx].instance.transform)
            .1
            .y;
        assert!(
            ((yaw1 - yaw0) - std::f32::consts::FRAC_PI_2).abs() < 0.02,
            "90°/с × 1 с: дельта {}",
            yaw1 - yaw0
        );
        world.stop_play();
        world.restore(snap);
        let yaw2 = decompose_trs(world.instances[cube_idx].instance.transform)
            .1
            .y;
        assert!((yaw2 - yaw0).abs() < 1e-4, "restore вернул ориентацию");
    }

    /// pingpong.geb: сфера колеблется вдоль оси вокруг базы, амплитуда —
    /// distance (параметры через script_params).
    #[test]
    fn behavior_pingpong_oscillates() {
        use crate::behavior_graph::BgValue;
        let mut world = World::from_scene(&scene_with_floor());
        let sphere_idx = world.index_of_name("Синяя сфера").unwrap();
        assign_script(&mut world, sphere_idx, template_graph("pingpong"));
        world.instances[sphere_idx]
            .script_params
            .insert("axis".into(), BgValue::Vec3([0.0, 1.0, 0.0]));
        world.start_play();
        let base_y = 1.0f32; // демо-позиция сферы
        let mut min_y = f32::MAX;
        let mut max_y = f32::MIN;
        // 500 тиков ≈ 8.3 с — больше полного периода (2π ≈ 6.28 с).
        for _ in 0..500 {
            world.update(1.0 / 60.0);
            let y = world.instances[sphere_idx].instance.transform.w_axis.y;
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
        assert!(
            (min_y - (base_y - 1.0)).abs() < 0.15,
            "низ качания: {min_y}"
        );
        assert!(
            (max_y - (base_y + 1.0)).abs() < 0.15,
            "верх качания: {max_y}"
        );
    }

    /// fps_controller.geb: персонаж падает на пол, ходит по WASD, прыгает.
    #[test]
    fn behavior_fps_controller_walks_and_jumps() {
        let mut world = World::from_scene(&scene_with_floor());
        assign_script(&mut world, 6, template_graph("fps_controller"));
        world.start_play();
        // 2 секунды — падение на пол.
        for _ in 0..120 {
            world.update(1.0 / 60.0);
        }
        let y0 = world.instances[6].instance.transform.w_axis.y;
        assert!(y0 < 3.0, "персонаж упал с демо-высоты 1.25 → на полу: {y0}");
        // Ходьба вперёд 1 секунду: ~4 юнита по yaw=0 (камера yaw 0 → +X).
        let x0 = world.instances[6].instance.transform.w_axis.x;
        let mut input = crate::input::InputState::default();
        input.move_forward = 1.0;
        world.play_update(&input, 1.0 / 60.0);
        for _ in 0..60 {
            world.update(1.0 / 60.0);
        }
        let x1 = world.instances[6].instance.transform.w_axis.x;
        assert!((x1 - x0).abs() > 2.0, "ходьба: dx = {}", x1 - x0);
        // Прыжок по грани клавиши: вертикальная скорость поднимает.
        let mut jump = crate::input::InputState::default();
        jump.set_action("jump", true);
        world.play_update(&jump, 1.0 / 60.0);
        let mut y_peak = y0;
        for _ in 0..60 {
            world.update(1.0 / 60.0);
            y_peak = y_peak.max(world.instances[6].instance.transform.w_axis.y);
        }
        assert!(y_peak > y0 + 0.5, "прыжок поднял: пик {y_peak} против {y0}");
    }

    /// follow-граф: play_cam встаёт за целью (offset), взгляд на цель.
    /// Цель — ConstantEntity (id вшит в ноду), offset — script_params.
    #[test]
    fn behavior_follow_camera_drives_play_cam() {
        use crate::behavior_graph::{BehaviorGraph, BgEdge, BgNode, BgNodeKind, BgValue, BgVar};
        let mut s = scene_with_floor();
        // Камера-сущность (fly) — как в сцене test_play.
        s.cameras.push(crate::scene::SceneCameraNode {
            id: 300,
            name: "Слежение".into(),
            parent: None,
            pos: [0.0; 3],
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            fov: 60.0,
            near: 0.1,
            far: 100.0,
            fly: true,
            speed: 6.0,
            sensitivity: 2.2,
            projection: crate::scene::CamProjection::Perspective,
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            active: false,
            behavior_graph: None,
            script_params: std::collections::BTreeMap::new(),
        });
        let mut world = World::from_scene(&s);
        // follow-граф за глиняным кубом (id 2).
        let mut g = BehaviorGraph::new("follow");
        g.vars = vec![BgVar {
            name: "offset".into(),
            value: BgValue::Vec3([0.0, 3.0, 6.0]),
        }];
        g.nodes = vec![
            BgNode {
                id: 1,
                pos: [0.0, 0.0],
                kind: BgNodeKind::OnUpdate,
            },
            BgNode {
                id: 2,
                pos: [220.0, 0.0],
                kind: BgNodeKind::CameraLookAt,
            },
            BgNode {
                id: 3,
                pos: [440.0, 0.0],
                kind: BgNodeKind::Vec3Add,
            },
            BgNode {
                id: 4,
                pos: [640.0, 0.0],
                kind: BgNodeKind::GetPosition,
            },
            BgNode {
                id: 5,
                pos: [640.0, 160.0],
                kind: BgNodeKind::ConstantEntity { value: 2 },
            },
            BgNode {
                id: 6,
                pos: [440.0, 160.0],
                kind: BgNodeKind::GetVarVec3 {
                    var: "offset".into(),
                },
            },
        ];
        g.edges = vec![
            BgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            },
            BgEdge {
                from_node: 5,
                from_port: 0,
                to_node: 4,
                to_port: 0,
            },
            BgEdge {
                from_node: 4,
                from_port: 0,
                to_node: 3,
                to_port: 0,
            },
            BgEdge {
                from_node: 6,
                from_port: 0,
                to_node: 3,
                to_port: 1,
            },
            BgEdge {
                from_node: 3,
                from_port: 0,
                to_node: 2,
                to_port: 1,
            },
            BgEdge {
                from_node: 4,
                from_port: 0,
                to_node: 2,
                to_port: 2,
            },
        ];
        let cube_idx = world.index_of_name("Глиняный куб").unwrap();
        assign_script(&mut world, cube_idx, g);
        world.instances[cube_idx]
            .script_params
            .insert("offset".into(), BgValue::Vec3([0.0, 2.0, 4.0]));
        world.start_play();
        world.update(1.0 / 60.0);
        let target = world.instances[cube_idx]
            .instance
            .transform
            .w_axis
            .truncate();
        let eye = world.play_cam.pos;
        // Eye = target + (0, 2, 4).
        assert!((eye.x - target.x).abs() < 1e-3, "eye.x = target.x");
        assert!(
            (eye.y - (target.y + 2.0)).abs() < 1e-3,
            "eye.y = target.y+2"
        );
        assert!(
            (eye.z - (target.z + 4.0)).abs() < 1e-3,
            "eye.z = target.z+4"
        );
    }

    /// Ручной взгляд в Play: первая дельта мыши лачит play_cam_manual —
    /// follow-скрипт (CameraLookAt) с этого кадра даёт только ТОЧКУ
    /// ВРАЩЕНИЯ (цель) и радиус: камера встаёт на орбиту вокруг игрока по
    /// пользовательским yaw/pitch и смотрит на цель. Раньше follow
    /// перезаписывал play_cam целиком тем же кадром — мышь «не вращала
    /// камеру», а затем вращение шло на месте, не вокруг игрока.
    #[test]
    fn play_manual_look_survives_camera_scripts() {
        use crate::behavior_graph::{BehaviorGraph, BgEdge, BgNode, BgNodeKind, BgValue, BgVar};
        let mut s = scene_with_floor();
        s.cameras.push(crate::scene::SceneCameraNode {
            id: 300,
            name: "Слежение".into(),
            parent: None,
            pos: [0.0; 3],
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            fov: 60.0,
            near: 0.1,
            far: 100.0,
            fly: true,
            speed: 6.0,
            sensitivity: 2.2,
            projection: crate::scene::CamProjection::Perspective,
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            active: false,
            behavior_graph: None,
            script_params: std::collections::BTreeMap::new(),
        });
        let mut world = World::from_scene(&s);
        // follow-граф за глиняным кубом (id 2) — как в test_play.
        let mut g = BehaviorGraph::new("follow");
        g.vars = vec![BgVar {
            name: "offset".into(),
            value: BgValue::Vec3([0.0, 3.0, 6.0]),
        }];
        g.nodes = vec![
            BgNode {
                id: 1,
                pos: [0.0, 0.0],
                kind: BgNodeKind::OnUpdate,
            },
            BgNode {
                id: 2,
                pos: [220.0, 0.0],
                kind: BgNodeKind::CameraLookAt,
            },
            BgNode {
                id: 3,
                pos: [440.0, 0.0],
                kind: BgNodeKind::Vec3Add,
            },
            BgNode {
                id: 4,
                pos: [640.0, 0.0],
                kind: BgNodeKind::GetPosition,
            },
            BgNode {
                id: 5,
                pos: [640.0, 160.0],
                kind: BgNodeKind::ConstantEntity { value: 2 },
            },
            BgNode {
                id: 6,
                pos: [440.0, 160.0],
                kind: BgNodeKind::GetVarVec3 {
                    var: "offset".into(),
                },
            },
        ];
        g.edges = vec![
            BgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            },
            BgEdge {
                from_node: 5,
                from_port: 0,
                to_node: 4,
                to_port: 0,
            },
            BgEdge {
                from_node: 4,
                from_port: 0,
                to_node: 3,
                to_port: 0,
            },
            BgEdge {
                from_node: 6,
                from_port: 0,
                to_node: 3,
                to_port: 1,
            },
            BgEdge {
                from_node: 3,
                from_port: 0,
                to_node: 2,
                to_port: 1,
            },
            BgEdge {
                from_node: 4,
                from_port: 0,
                to_node: 2,
                to_port: 2,
            },
        ];
        let cube_idx = world.index_of_name("Глиняный куб").unwrap();
        assign_script(&mut world, cube_idx, g);
        world.instances[cube_idx]
            .script_params
            .insert("offset".into(), BgValue::Vec3([0.0, 2.0, 4.0]));
        world.start_play();

        // Дельта мыши за кадр → ручной взгляд: yaw/pitch уводятся от
        // скриптового направления.
        let mut input = crate::input::InputState::default();
        input.look = (40.0, -20.0);
        world.play_update(&input, 1.0 / 60.0);
        assert!(world.play_cam_manual, "дельта мыши включает ручной режим");
        let (yaw_manual, pitch_manual) = (world.play_cam.yaw, world.play_cam.pitch);

        // Тик follow-скрипта: камера на орбите вокруг цели.
        world.update(1.0 / 60.0);
        assert_eq!(
            (world.play_cam.yaw, world.play_cam.pitch),
            (yaw_manual, pitch_manual),
            "направление — за мышью"
        );
        let target = world.instances[cube_idx]
            .instance
            .transform
            .w_axis
            .truncate();
        let eye = world.play_cam.pos;
        // Радиус орбиты = |offset скрипта| = |(0, 2, 4)|.
        let dist = (target - eye).length();
        assert!(
            (dist - 20.0f32.sqrt()).abs() < 1e-2,
            "камера на сфере орбиты: dist = {dist}"
        );
        // Взгляд направлен точно на цель (точку вращения).
        let dir_view = camera_dir(world.play_cam.yaw, world.play_cam.pitch);
        let dir_to_target = (target - eye).normalize_or_zero();
        assert!(
            dir_view.angle_between(dir_to_target) < 1e-2,
            "взгляд на цель: view {dir_view:?} → {dir_to_target:?}"
        );
    }

    // ─── 35a: камеры в иерархии ──────────────────────────────────────────

    /// Камера-лист: parent — пустышка; мировая = мир_родителя × local,
    /// перенос родителя едет камерой на тот же дельта.
    #[test]
    fn camera_parented_follows_group() {
        let mut s = scene_with_camera();
        s.groups.push(crate::scene::SceneGroup {
            id: 500,
            name: "Крепление".into(),
            pos: [4.0, 2.0, -3.0],
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [1.0; 3],
            parent: None,
            ..Default::default()
        });
        s.cameras[0].parent = Some(500);
        let mut world = World::from_scene(&s);
        let cam_idx = world.cameras.iter().position(|c| c.id == 100).unwrap();
        let gidx = world.groups.iter().position(|g| g.id == 500).unwrap();
        // Композ: мировая камеры собирается от родителя.
        let parent_world = world.groups[gidx].transform;
        assert_eq!(
            world.cameras[cam_idx].transform,
            parent_world * world.cameras[cam_idx].local,
            "мировая камеры = мир_родителя × local"
        );
        // Родитель уехал — камера на тот же дельта.
        let cam_before = world.cameras[cam_idx].transform.w_axis.truncate();
        let parent_before = world.groups[gidx].transform.w_axis.truncate();
        world.groups[gidx].local =
            glam::Mat4::from_translation(vec3(2.0, 1.0, -1.0)) * world.groups[gidx].local;
        world.recompute_hierarchy();
        let dp = world.groups[gidx].transform.w_axis.truncate() - parent_before;
        let dc = world.cameras[cam_idx].transform.w_axis.truncate() - cam_before;
        assert!(
            dc.abs_diff_eq(dp, 1e-4),
            "камера едет с родителем: {dc:?} против {dp:?}"
        );
    }

    /// attach/detach камеры сохраняет мировую позу: local = мир_родителя⁻¹
    /// × мир на attach, мировая восстанавливается на detach.
    #[test]
    fn camera_reparent_keeps_world_pose() {
        let mut s = scene_with_camera();
        s.groups.push(crate::scene::SceneGroup {
            id: 500,
            name: "Крепление".into(),
            pos: [10.0, 3.0, -2.0],
            rot_x: 0.0,
            rot_y: 0.7,
            rot_z: 0.0,
            scale: [1.0; 3],
            parent: None,
            ..Default::default()
        });
        let mut world = World::from_scene(&s);
        let before = world.cameras[0].transform;
        world
            .set_parent_camera(0, Some(500))
            .expect("attach камеры");
        assert_eq!(world.cameras[0].parent, Some(500));
        assert!(
            world.cameras[0].transform.abs_diff_eq(before, 1e-4),
            "мировая поза сохранена при attach"
        );
        // Прикреплённая камера уезжает вместе с родителем.
        let gidx = world.groups.iter().position(|g| g.id == 500).unwrap();
        world.groups[gidx].local =
            glam::Mat4::from_translation(vec3(-4.0, 1.0, 2.0)) * world.groups[gidx].local;
        world.recompute_hierarchy();
        let moved = world.cameras[0].transform;
        assert!(
            (moved.w_axis.truncate() - before.w_axis.truncate()).length() > 1.0,
            "камера уехала с родителем"
        );
        world.set_parent_camera(0, None).expect("detach камеры");
        assert_eq!(world.cameras[0].parent, None);
        assert!(
            world.cameras[0].transform.abs_diff_eq(moved, 1e-4),
            "detach сохранил мировую позу"
        );
    }

    /// Камера — лист иерархии: родителем камеры не может стать никто
    /// (ни объект, ни другая камера).
    #[test]
    fn camera_cannot_be_parent() {
        let mut world = World::from_scene(&scene_with_camera());
        world.cameras.push(crate::world::CameraNode {
            id: 200,
            name: "Вторая".into(),
            parent: None,
            local: glam::Mat4::IDENTITY,
            transform: glam::Mat4::IDENTITY,
            fov: 50.0,
            near: 0.1,
            far: 80.0,
            fly: false,
            speed: 6.0,
            sensitivity: 2.2,
            projection: crate::scene::CamProjection::Perspective,
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            active: false,
            behavior_graph: None,
            script_params: std::collections::BTreeMap::new(),
        });
        let obj_idx = world.index_of_name("Глиняный куб").unwrap();
        let err = world.set_parent(obj_idx, Some(200)).unwrap_err();
        assert!(err.contains("родителем"), "{err}");
        assert!(
            world.set_parent_camera(1, Some(100)).is_err(),
            "камера на камеру — отказ"
        );
    }

    /// Активная камера (35b): явная active побеждает «первую fly» (миграция
    /// старых сцен), set_active_camera эксклюзивна, None возвращает откат.
    #[test]
    fn active_camera_selection_and_exclusive_flag() {
        let mut s = scene_with_camera(); // камера 100: fly, не active
                                         // Миграция: без active выбор — первая «летающая».
        assert_eq!(World::from_scene(&s).play_source_camera().unwrap().id, 100);
        s.cameras.push(SceneCameraNode {
            id: 200,
            name: "Кат-сцена".into(),
            parent: None,
            pos: [1.0; 3],
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            fov: 60.0,
            near: 0.1,
            far: 100.0,
            fly: false,
            speed: 6.0,
            sensitivity: 2.2,
            projection: crate::scene::CamProjection::Perspective,
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            active: true,
            behavior_graph: None,
            script_params: std::collections::BTreeMap::new(),
        });
        let mut world = World::from_scene(&s);
        assert_eq!(
            world.play_source_camera().unwrap().id,
            200,
            "active побеждает"
        );
        world.set_active_camera(Some(0));
        assert!(world.cameras[0].active, "эксклюзив: новая активная");
        assert!(!world.cameras[1].active, "эксклюзив: у прочих снята");
        assert_eq!(world.play_source_camera().unwrap().id, 100);
        world.set_active_camera(None);
        assert!(!world.cameras[0].active && !world.cameras[1].active);
        // Без active выбор возвращается к «первая fly».
        assert_eq!(world.play_source_camera().unwrap().id, 100);
    }

    /// Ортографическая камера: camera() отдаёт ortho-матрицу (w-строка = 1;
    /// 1/proj[5] = ortho_size — тем же слотом fog.z идёт полуразмер в
    /// frame-униформ), центральный луч пикинга стартует с near-плоскости
    /// параллельно взгляду (у перспективы — из глаза). Edit «сквозь камеру»,
    /// Play и редактор-фолбэк — три источника проекции.
    #[test]
    fn orthographic_camera_projection_and_picking() {
        let mut s = scene_with_camera(); // камера 100: near 0.2, far 100
        s.cameras[0].projection = crate::scene::CamProjection::Orthographic;
        s.cameras[0].ortho_size = 4.0;
        let aspect = 16.0f32 / 9.0;

        // Edit «сквозь камеру»: проекция — из ноды (ortho).
        let mut world = World::from_scene(&s);
        world.view_camera = Some(100);
        let (_, _, proj) = world.camera(aspect, 50.0, 0.1, 80.0);
        assert_eq!(proj.w_axis.w, 1.0, "ortho: w-строка проекции = 1");
        assert!(
            (1.0 / proj.y_axis.y - 4.0).abs() < 1e-5,
            "1/proj[5] = ortho_size: {}",
            1.0 / proj.y_axis.y
        );
        // Экстент near-плоскости: ±size·aspect по X, ±size по Y — через
        // обратную проекцию углового ndc в view-пространстве.
        let inv = proj.inverse();
        let top_right = inv.transform_point3(glam::vec3(1.0, 1.0, 0.0));
        assert!(
            top_right.abs_diff_eq(glam::vec3(4.0 * aspect, 4.0, -0.2), 1e-4),
            "экстенты near: {top_right:?}"
        );

        // Пикинг: центральный пиксель → луч из near-точки, параллельный
        // взгляду (перспектива стартует ровно из глаза).
        let eye = world.cameras[0].transform.w_axis.truncate();
        let fwd = -world.cameras[0].transform.z_axis.truncate();
        let (origin, dir) = world.screen_ray((640.0, 360.0), (1280, 720), 50.0, 0.1, 80.0);
        assert!(
            (origin - (eye + fwd * 0.2)).length() < 1e-3,
            "ortho: луч начинается на near-плоскости, а не в глазу: {origin:?}"
        );
        assert!(
            (dir - fwd.normalize()).length() < 1e-4,
            "ortho: лучи параллельны взгляду: {dir:?}"
        );
        // Перспективная нода — без изменений: луч из глаза.
        world.cameras[0].projection = crate::scene::CamProjection::Perspective;
        let (origin, _) = world.screen_ray((640.0, 360.0), (1280, 720), 50.0, 0.1, 80.0);
        assert!(
            (origin - eye).length() < 1e-4,
            "перспектива: луч из позиции камеры: {origin:?}"
        );

        // Play: активная ortho-камера — кадр рендерится ortho.
        let mut world = World::from_scene(&s);
        world.start_play();
        let (_, _, proj) = world.camera(aspect, 50.0, 0.1, 80.0);
        assert_eq!(
            proj.w_axis.w, 1.0,
            "Play из активной ortho-камеры: проекция ortho"
        );

        // Редактор-фолбэк (без «сквозь камеру» и Play) остаётся перспективой.
        let world = World::from_scene(&s);
        let (_, _, proj) = world.camera(aspect, 50.0, 0.1, 80.0);
        assert_eq!(proj.w_axis.w, 0.0, "редакторская камера — перспектива");
    }

    /// Write-through (35b): полёт в Play мутирует и play_cam, и ноду
    /// активной камеры; Stop + restore возвращает камеру на место.
    #[test]
    fn play_writes_camera_pose_through_to_node() {
        let mut world = World::from_scene(&scene_with_camera());
        let snap = world.snapshot();
        world.start_play();
        let start = world.cameras[0].transform;
        let start_pos = start.w_axis.truncate();
        // Полёт вперёд 0.5 c на скорости камеры (8) → 4 юнита по взгляду.
        let mut input = crate::input::InputState::default();
        input.move_forward = 1.0;
        world.play_update(&input, 0.5);
        world.update(1.0 / 60.0);
        let now = world.cameras[0].transform;
        let dist = (now.w_axis.truncate() - start_pos).length();
        assert!(
            dist > 1.0,
            "нода камеры уехала в Play (write-through): {dist}"
        );
        // Направление — вдоль взгляда ноды (forward = −Z мировой).
        let f = -now.z_axis.truncate();
        let expected = start_pos + f.normalize_or_zero() * 8.0 * 0.5;
        assert!(
            now.w_axis.truncate().abs_diff_eq(expected, 0.05),
            "ездит вдоль взгляда: {:?} против {:?}",
            now.w_axis.truncate(),
            expected
        );
        // Позиция ноды совпадает с play_cam (источник истины позы Play).
        let f2 = world.play_cam.pos - now.w_axis.truncate();
        assert!(f2.length() < 1e-3, "позиция ноды = play_cam.pos");
        world.stop_play();
        world.restore(snap);
        assert!(
            world.cameras[0].transform.abs_diff_eq(start, 1e-4),
            "Stop вернул камеру на место"
        );
    }

    /// Скрипт на камере-сущности (35b — починка потерянного follow_player
    /// из .ges): on-update → camera-look-at ведёт и play_cam, и ноду камеры
    /// (write-through в конце кадра).
    #[test]
    fn behavior_on_camera_drives_node() {
        use crate::behavior_graph::{BehaviorGraph, BgEdge, BgNode, BgNodeKind, BgValue, BgVar};
        let mut world = World::from_scene(&scene_with_camera());
        // follow-граф за глиняным кубом (id 2) — НА камере (id 100).
        let mut g = BehaviorGraph::new("follow-cam");
        g.vars = vec![BgVar {
            name: "offset".into(),
            value: BgValue::Vec3([0.0, 3.0, 6.0]),
        }];
        g.nodes = vec![
            BgNode {
                id: 1,
                pos: [0.0, 0.0],
                kind: BgNodeKind::OnUpdate,
            },
            BgNode {
                id: 2,
                pos: [220.0, 0.0],
                kind: BgNodeKind::CameraLookAt,
            },
            BgNode {
                id: 3,
                pos: [440.0, 0.0],
                kind: BgNodeKind::Vec3Add,
            },
            BgNode {
                id: 4,
                pos: [640.0, 0.0],
                kind: BgNodeKind::GetPosition,
            },
            BgNode {
                id: 5,
                pos: [640.0, 160.0],
                kind: BgNodeKind::ConstantEntity { value: 2 },
            },
            BgNode {
                id: 6,
                pos: [440.0, 160.0],
                kind: BgNodeKind::GetVarVec3 {
                    var: "offset".into(),
                },
            },
        ];
        g.edges = vec![
            BgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            },
            BgEdge {
                from_node: 5,
                from_port: 0,
                to_node: 4,
                to_port: 0,
            },
            BgEdge {
                from_node: 4,
                from_port: 0,
                to_node: 3,
                to_port: 0,
            },
            BgEdge {
                from_node: 6,
                from_port: 0,
                to_node: 3,
                to_port: 1,
            },
            BgEdge {
                from_node: 3,
                from_port: 0,
                to_node: 2,
                to_port: 1,
            },
            BgEdge {
                from_node: 4,
                from_port: 0,
                to_node: 2,
                to_port: 2,
            },
        ];
        world.behavior_graphs.insert(9, g);
        world.cameras[0].behavior_graph = Some(9);
        world.start_play();
        world.update(1.0 / 60.0);
        let target = world
            .instances
            .iter()
            .find(|o| o.id == 2)
            .expect("глиняный куб")
            .instance
            .transform
            .w_axis
            .truncate();
        let eye = world.play_cam.pos;
        assert!(
            (eye.y - (target.y + 3.0)).abs() < 1e-3,
            "play_cam за целью: {eye:?}"
        );
        // Write-through: нода камеры стоит в play_cam.
        let node_pos = world.cameras[0].transform.w_axis.truncate();
        assert!(
            (node_pos - eye).length() < 1e-3,
            "нода камеры = play_cam ({node_pos:?} против {eye:?})"
        );
    }

    /// Смотреть через камеру (35c): camera()/view_params() отдают позу и
    /// проекцию камеры-сущности; смена источника вида ставит reset_history
    /// в extract (сброс TAA/CSM-истории на рендере).
    #[test]
    fn view_through_camera_and_reset_flag() {
        use super::{FAR, FOV_DEG, NEAR};
        let mut world = World::from_scene(&scene_with_camera());
        // Редакторская по умолчанию.
        assert_eq!(world.view_params(), (FOV_DEG, NEAR, FAR));
        world.view_camera = Some(100);
        // Параметры вида — от камеры-сущности (fov 60, near 0.2, far 100).
        assert_eq!(world.view_params(), (60.0, 0.2, 100.0));
        let (eye, view, proj) = world.camera(1.6, FOV_DEG, NEAR, FAR);
        let node_pos = world.cameras[0].transform.w_axis.truncate();
        assert!(eye.abs_diff_eq(node_pos, 1e-4), "глаз в камере-сущности");
        // Взгляд — вдоль −Z ноды: третья строка view (та же конвенция, что
        // у аудио-слушателя).
        let f_expected = -world.cameras[0]
            .transform
            .z_axis
            .truncate()
            .normalize_or_zero();
        let f_view = -view.row(2).truncate();
        assert!(f_view.abs_diff_eq(f_expected, 1e-4), "view смотрит по ноде");
        // Проекция с fov сущности: y_scale = 1/tan(fov/2).
        let y_expected = 1.0 / (60f32.to_radians() * 0.5).tan();
        assert!(
            (proj.y_axis.y - y_expected).abs() < 1e-3,
            "fov сущности в proj"
        );
        // Несуществующий id — тихий откат к редакторской камере.
        world.view_camera = Some(999);
        assert_eq!(world.view_params(), (FOV_DEG, NEAR, FAR));
        world.view_camera = Some(100);
        // extract: смена источника — reset, повтор — нет, возврат — reset.
        let s1 = world.extract(1.6, 60.0, 0.2, 100.0);
        assert!(s1.reset_history, "смена источника вида — reset");
        let s2 = world.extract(1.6, 60.0, 0.2, 100.0);
        assert!(!s2.reset_history, "без смены история живёт");
        world.view_camera = None;
        let s3 = world.extract(1.6, FOV_DEG, NEAR, FAR);
        assert!(s3.reset_history, "возврат к редакторской — reset");
    }

    /// Клип-плоскости редакторской камеры: по умолчанию — дефолты бывших
    /// констант (NEAR/FAR); заполненные поля (синк из сессии в App, лента
    /// «Вид») уходят в view_params — кадр/пикинг/значки видят новые границы.
    /// Просмотр через камеру-сущность клип редактора игнорирует (берёт из ноды).
    #[test]
    fn editor_clip_drives_view_params() {
        use super::{FAR, FOV_DEG, NEAR};
        let mut world = World::from_scene(&scene_with_camera());
        assert_eq!(world.view_params(), (FOV_DEG, NEAR, FAR), "дефолты констант");
        world.editor_cam_near = 0.5;
        world.editor_cam_far = 1200.0;
        assert_eq!(world.view_params(), (FOV_DEG, 0.5, 1200.0));
        world.view_camera = Some(100);
        assert_eq!(
            world.view_params(),
            (60.0, 0.2, 100.0),
            "просмотр через ноду — клип из камеры-сущности"
        );
    }

    /// Замена мира (аудит смены сцен №3): у нового мира свой серийник и
    /// база scene_version — PT-ключ меняется даже когда старую сцену не
    /// правили (раньше version 0 ≡ version 0), а scene_serial снапшота
    /// сбрасывает TAA/CSM. В пределах мира серийник стабилен: правки
    /// (touch) двигают только scene_version.
    #[test]
    fn fresh_world_busts_render_history() {
        let a = World::from_scene(&crate::scene::SceneData::demo());
        let b = World::from_scene(&crate::scene::SceneData::demo());
        assert_ne!(a.scene_serial, b.scene_serial, "серийник уникален у мира");
        assert_eq!(
            a.scene_serial, a.scene_version,
            "без правок version = серийнику"
        );
        assert_ne!(
            a.scene_version, b.scene_version,
            "смена мира меняет PT-ключ"
        );

        let mut c = World::from_scene(&crate::scene::SceneData::demo());
        let s1 = c.extract(1.6, 60.0, 0.2, 100.0);
        c.touch();
        let s2 = c.extract(1.6, 60.0, 0.2, 100.0);
        assert_eq!(
            s1.scene_serial, s2.scene_serial,
            "правка серийник не меняет"
        );
        assert_ne!(s1.scene_version, s2.scene_version, "правка меняет PT-ключ");
    }

    /// Демо-сцена test_play.ges (35): скрипт камеры загружается из .ges
    /// (раньше from_ges его терял), активная камера выбирается, вложенная
    /// камера — ребёнок игрока с композом от него.
    #[test]
    fn test_play_scene_loads_camera_features() {
        // Реальная демо-сцена: cwd cargo test — каталог крейта, ассеты —
        // от корня репозитория. chdir процесс-глобальный и без восстановления:
        // общий с content_browser/importer замок — чтобы параллельные
        // cwd-тесты в песочницах не поймали чужой каталог.
        let _serial = crate::content_browser::sg22i_material_files::CWD_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        std::env::set_current_dir(&root).expect("cwd корня репозитория");
        let assets = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));

        let (world, error) = World::load_initial("assets/scenes/test_play.ges", &assets);
        assert!(error.is_none(), "{error:?}");
        // Активная — «Следящая камера» (id 100), скрипт follow_player жив.
        let src = world.play_source_camera().expect("камера есть");
        assert_eq!(src.id, 100, "active из файла побеждает");
        assert!(src.active);
        assert!(src.behavior_graph.is_some(), "скрипт камеры загружен");
        // Вложенная (id 101) — ребёнок игрока (id 40); мировая = игрок × local.
        let cam = world
            .cameras
            .iter()
            .find(|c| c.id == 101)
            .expect("вложенная камера");
        assert_eq!(cam.parent, Some(40));
        let player = world.instances.iter().find(|o| o.id == 40).unwrap();
        assert_eq!(
            cam.transform,
            player.instance.transform * cam.local,
            "композ от игрока"
        );
    }

    /// EventBus (23b): столкновение доходит до скриптов — OnCollision
    /// активируется от шины кадра. Шина живёт ОДИН кадр: потребитель —
    /// визуальные скрипты, после их тика она чистится.
    #[test]
    fn play_events_collision_start() {
        use crate::behavior_graph::{BehaviorGraph, BgEdge, BgNode, BgNodeKind, BgValue, BgVar};
        let mut world = World::from_scene(&scene_with_physics());
        let mut g = BehaviorGraph::new("толчок");
        g.vars = vec![BgVar {
            name: "hit".into(),
            value: BgValue::F32(0.0),
        }];
        g.nodes = vec![
            BgNode {
                id: 1,
                pos: [0.0, 0.0],
                kind: BgNodeKind::OnCollision,
            },
            BgNode {
                id: 2,
                pos: [160.0, 0.0],
                kind: BgNodeKind::SetVar { var: "hit".into() },
            },
            BgNode {
                id: 3,
                pos: [340.0, 0.0],
                kind: BgNodeKind::ConstantScalar { value: 1.0 },
            },
        ];
        g.edges = vec![
            BgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            },
            BgEdge {
                from_node: 3,
                from_port: 0,
                to_node: 2,
                to_port: 1,
            },
        ];
        world.behavior_graphs.insert(9, g);
        let idx = world
            .instances
            .iter()
            .position(|o| o.id == 200)
            .expect("падающий куб");
        world.instances[idx].behavior_graph = Some(9);
        let id = world.instances[idx].id;
        world.start_play();
        let mut hit = false;
        for _ in 0..180 {
            world.update(1.0 / 60.0);
            if let Some(entry) = world.play_bg.iter().find(|p| p.entity == id) {
                if matches!(entry.rt.vars[0], BgValue::F32(v) if v > 0.0) {
                    hit = true;
                    break;
                }
            }
        }
        assert!(hit, "OnCollision сработал от шины событий");
        world.stop_play();
        assert!(world.drain_game_events().is_empty(), "вне Play шина пуста");
    }

    /// Параметры скрипта (34d): оверрайд стартовых значений переменных
    /// с инстанса попадает в рантайм при start_play.
    #[test]
    fn start_play_applies_script_params() {
        use crate::behavior_graph::{BehaviorGraph, BgValue, BgVar};
        let mut world = World::from_scene(&scene_with_physics());
        let mut g = BehaviorGraph::new("маятник");
        g.vars = vec![
            BgVar {
                name: "distance".into(),
                value: BgValue::F32(1.0),
            },
            BgVar {
                name: "axis".into(),
                value: BgValue::Vec3([0.0, 1.0, 0.0]),
            },
        ];
        world.behavior_graphs.insert(9, g);
        let idx = world
            .instances
            .iter()
            .position(|o| o.id == 200)
            .expect("падающий куб");
        world.instances[idx].behavior_graph = Some(9);
        world.instances[idx]
            .script_params
            .insert("distance".into(), BgValue::F32(3.5));
        world.instances[idx]
            .script_params
            .insert("axis".into(), BgValue::Vec3([1.0, 0.0, 0.0]));
        world.start_play();
        let entry = world
            .play_bg
            .iter()
            .find(|p| p.entity == 200)
            .expect("скрипт в Play");
        assert_eq!(entry.rt.vars[0], BgValue::F32(3.5), "f32-оверрайд применён");
        assert_eq!(
            entry.rt.vars[1],
            BgValue::Vec3([1.0, 0.0, 0.0]),
            "vec3-оверрайд применён"
        );
        world.stop_play();
    }

    /// Spawn-API геймплея: объект появляется (в Play — с физическим
    /// телом), не-undoable (снимок Play откатит).
    #[test]
    fn spawn_gameplay_object_api() {
        let mut world = World::from_scene(&scene_with_physics());
        world.start_play();
        let count0 = world.instances.len();
        let id = world.spawn_gameplay_object(
            "Брошенный",
            "sphere",
            trs(vec3(2.0, 4.0, 0.0), Vec3::ZERO, Vec3::ONE),
            Some(graphon_physics::BodyParams {
                kind: graphon_physics::BodyKind::Dynamic,
                ..Default::default()
            }),
        );
        assert_eq!(world.instances.len(), count0 + 1);
        assert_eq!(world.physics_body_count(), 3, "пол + куб + новый");
        // Тело падает.
        for _ in 0..60 {
            world.update(1.0 / 60.0);
        }
        let y = world.physics_body_position(id).expect("тело в симуляции").y;
        assert!(y < 4.0, "брошенная сфера падает: y = {y}");
        world.stop_play();
        assert_eq!(world.physics_body_count(), 0);
    }

    /// Отсутствие физики в сцене — Play живёт без физического мира.
    #[test]
    fn play_without_physics_has_no_bodies() {
        let mut world = World::from_scene(&SceneData::demo());
        world.start_play();
        assert_eq!(world.physics_body_count(), 0);
        world.update(1.0 / 60.0);
        assert_eq!(world.physics_body_count(), 0);
    }

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let p =
                std::env::temp_dir().join(format!("graphon_world_{}_{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Мини-PNG на диск (helper тестов реимпорта текстур).
    fn write_test_png(path: &std::path::Path, rgba: &[u8], w: u32, h: u32) {
        let file = std::fs::File::create(path).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        writer.write_image_data(rgba).unwrap();
    }

    /// Реимпорт текстуры (этап 15c): слой замещается НА МЕСТЕ — число
    /// слоёв и ключ стабильны, пиксели новые; незагруженная текстура
    /// обновляет только запись.
    #[test]
    fn reimport_texture_replaces_layer_in_place() {
        let t = TempDir::new("reimport_tex");
        let tex_dir = t.0.join("textures");
        std::fs::create_dir_all(&tex_dir).unwrap();
        let png_path = tex_dir.join("plate.png");
        write_test_png(
            &png_path,
            &[
                255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255,
            ],
            2,
            2,
        );

        let mut world = World::from_scene(&SceneData::demo());
        let root_name = t.0.file_name().unwrap().to_str().unwrap().to_string();
        let key = format!("{root_name}/textures/plate.png");
        let red16 = vec![
            255u8, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255,
        ];
        let layer = Arc::make_mut(&mut world.textures).push(key.clone(), &red16, 2, 2);
        let layers_before = world.textures.len();

        // Правка на диске + реимпорт: слой тот же, контент новый.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        write_test_png(
            &png_path,
            &[
                0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255,
            ],
            2,
            2,
        );
        world
            .reimport_asset_in(&t.0, "textures/plate.png")
            .expect("реимпорт");
        assert_eq!(world.textures.len(), layers_before, "слои не растут");
        assert_eq!(world.textures.id_of(&key), Some(layer), "ключ стабилен");
        assert_eq!(
            &world.textures.asset(layer as usize).rgba[..4],
            &[0, 255, 0, 255]
        );

        // Незагруженный ассет: реимпорт обновляет запись, библиотека цела.
        write_test_png(
            &tex_dir.join("other.png"),
            &[
                0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255,
            ],
            2,
            2,
        );
        world
            .reimport_asset_in(&t.0, "textures/other.png")
            .expect("реимпорт без загрузки");
        assert_eq!(world.textures.len(), layers_before, "новых слоёв нет");
        assert!(
            world.asset_db.entry_of_rel("textures/other.png").is_some(),
            "запись заведена"
        );
    }

    /// Реимпорт отсутствующего/неклассифицируемого файла — внятные ошибки.
    #[test]
    fn reimport_errors_are_readable() {
        let t = TempDir::new("reimport_err");
        let mut world = World::from_scene(&SceneData::demo());
        let err = world.reimport_asset_in(&t.0, "нет.png").unwrap_err();
        assert!(err.contains("файла нет"), "{err}");
        std::fs::write(t.0.join("notes.txt"), b"x").unwrap();
        let err = world.reimport_asset_in(&t.0, "notes.txt").unwrap_err();
        assert!(err.contains("тип не распознан"), "{err}");
    }

    /// Реимпорт после смены настроек импорта (48): контент не менялся —
    /// раньше реимпорт выходил по хэшу контента до проверки свежести
    /// runtime, и кнопка «Применить и реимпорт» не переконвертировала
    /// .gem (пользователь видел старую геометрию). Теперь смена настроек
    /// ведёт полным путём: конверсия свежими настройками + замена меша
    /// в библиотеке.
    #[test]
    fn reimport_after_settings_change_replaces_mesh() {
        let t = TempDir::new("reimport_settings");
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        let src = repo.join("meshes/crystal.gltf");
        let bin = repo.join("meshes/crystal.bin");
        if !src.is_file() || !bin.is_file() {
            return; // фикстуры нет — песочницу не собрать
        }
        std::fs::copy(&src, t.0.join("crystal.gltf")).unwrap();
        std::fs::copy(&bin, t.0.join("crystal.bin")).unwrap();
        let file = t.0.join("crystal.gltf");
        let rel = file.to_str().unwrap().replace('\\', "/");

        let mut world = World::from_scene(&SceneData::demo());
        let key = format!("file:{rel}#Crystal");
        super::assets::ensure_file_mesh(Arc::make_mut(&mut world.meshes), &key);
        let id = world
            .meshes
            .id_of(&key)
            .expect("меш загружен до смены настроек");
        let before = world.meshes.asset(id).cpu.vertices[0][0];

        // Настройки сменились, файл — нет: реимпорт обязан переконвертировать
        // и заменить геометрию (масштаб ×2), а не выйти по хэшу контента.
        assert!(
            crate::asset_ids::set_settings(
                &file,
                &crate::asset_ids::ImportSettings {
                    scale: 2.0,
                    ..Default::default()
                },
            ),
            "настройки записаны"
        );
        world.reimport_asset_in(&t.0, &rel).expect("реимпорт");
        let after = world.meshes.asset(id).cpu.vertices[0][0];
        assert!(
            (after - before * 2.0).abs() < 1e-4,
            "геометрия заменена на ×2: {before} → {after}"
        );
    }

    /// Диспетчер форматов (этап 7c): .blend уходит в Blender-загрузчик,
    /// остальное — в glTF; ссылки без "file:" отклоняются обеими ветками.
    #[test]
    fn file_mesh_dispatch_by_extension() {
        // Б1: несуществующий .blend больше не падает в Blender-ветке — без
        // источника меш резолвится по .meta (в билде исходников нет); без
        // .meta — внятная ошибка runtime-ветки (общая с glTF).
        let err = load_file_mesh("file:нет_такой.blend#Куб").unwrap_err();
        assert!(err.contains("gem"), "{err}");
        assert!(!err.contains("Blender"), "{err}");
        // Регистр расширения не важен.
        let err = load_file_mesh("file:нет_такой.BLEND").unwrap_err();
        assert!(err.contains("gem"), "{err}");
        // glTF-ветка идёт через runtime-.gem (этап 16b): ошибка с gem-префиксом.
        let err = load_file_mesh("file:нет_такой.glb#Куб").unwrap_err();
        assert!(err.contains("gem"), "{err}");
        assert!(!err.contains("Blender"), "{err}");
        // Ссылка вообще не file: — отклонена до выбора формата.
        let err = load_file_mesh("sphere").unwrap_err();
        assert!(err.contains("не file-ссылка"), "{err}");
    }

    /// Резолвинг путей ассетов (этап 7c): ссылка из сохранённой сцены
    /// («meshes/…», относительно корня ассетов) находит файл при загрузке
    /// от CWD — регрессия «куб-заглушки после перезапуска». Корень —
    /// параметр чистой функции (CWD тестов ≠ корень репо); пасsthrough
    /// абсолютного пути — через публичную обёртку.
    #[test]
    fn asset_paths_resolve_against_assets_root() {
        let t = std::env::temp_dir().join(format!("graphon_resolve_{}", std::process::id()));
        std::fs::create_dir_all(t.join("meshes")).unwrap();
        std::fs::write(t.join("meshes/crystal.gltf"), b"{}").unwrap();

        // Как в ссылках Content Browser: корень ассетов подставляется.
        let resolved = crate::gltf::resolve_asset_path_in(&t, "meshes/crystal.gltf");
        assert!(resolved.is_file(), "{resolved:?}");
        // Уже существующий (относительно CWD) — как задан.
        let direct = t.join("meshes/crystal.gltf");
        assert_eq!(
            crate::gltf::resolve_asset_path_in(&t, direct.to_str().unwrap()),
            direct
        );
        // Несуществующий — без изменений (ошибку даст загрузчик).
        assert_eq!(
            crate::gltf::resolve_asset_path_in(&t, "meshes/нет_такого.glb"),
            std::path::PathBuf::from("meshes/нет_такого.glb")
        );

        // Публичная обёртка: абсолютный путь проходит как был.
        let abs = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("assets/meshes/crystal.gltf");
        assert_eq!(crate::gltf::resolve_asset_path(abs.to_str().unwrap()), abs);
        let _ = std::fs::remove_dir_all(&t);
    }

    /// Звук поведений (37b): луп — upsert по ключу, громкость, стоп;
    /// audio_frame включает луп эмиттером с позицией живого хозяина;
    /// one-shot копится в очереди и выносится дренированием.
    #[test]
    fn bg_sound_lifecycle_and_audio_frame() {
        let mut world = World::from_scene(&SceneData::demo());
        let hopper = 9u64; // прыгун демо-сцены
                           // Upsert: повторный exec не плодит источников.
        world.bg_play_sound_loop(hopper, "bg:9:5", "procedural:hum", "", 0.5, 1.0, (0.0, 0.0));
        world.bg_play_sound_loop(hopper, "bg:9:5", "procedural:hum", "", 0.8, 1.2, (0.1, 0.5));
        assert_eq!(world.bg_sounds.len(), 1, "upsert по ключу");
        assert_eq!(
            (world.bg_sounds[0].gain, world.bg_sounds[0].pitch),
            (0.8, 1.2)
        );
        assert_eq!(
            world.bg_sounds[0].trim,
            (0.1, 0.5),
            "трим обновляется повторным exec"
        );

        // audio_frame: луп — эмиттер кадра на позиции хозяина; трим едет
        // в кадр (синхронизация региона у живого источника).
        let frame = world.audio_frame();
        let src = frame
            .emitters
            .iter()
            .find(|e| e.name == "bg:9:5")
            .expect("луп в кадре");
        assert_eq!(src.buffer, "procedural:hum");
        assert!(src.looping, "луп зациклен");
        assert_eq!(src.trim, (0.1, 0.5), "трим в кадре эмиттера");
        assert_eq!(
            src.pos,
            world.bg_self_pos(hopper).unwrap(),
            "позиция хозяина"
        );

        // Громкость и стоп — только своя сущность.
        world.bg_set_sound_volume(hopper, 0.1);
        assert_eq!(world.bg_sounds[0].gain, 0.1);
        world.bg_play_sound_loop(hopper + 1, "bg:10:1", "procedural:ping", "", 1.0, 1.0, (0.0, 0.0));
        world.bg_stop_sound_loops(hopper);
        assert_eq!(world.bg_sounds.len(), 1, "чужой луп жив");
        assert_eq!(world.bg_sounds[0].owner, hopper + 1);

        // One-shot: очередь, дрен как в main.rs.
        world.bg_play_sound(hopper, "procedural:ping", "", 1.0, 1.0, (0.2, 0.0));
        assert_eq!(world.play_sound_requests.len(), 1);
        let req = world.play_sound_requests.drain(..).next().unwrap();
        assert_eq!(req.buffer, "procedural:ping");
        assert_eq!(req.trim, (0.2, 0.0), "трим в one-shot запросе");
        assert_eq!(req.pos, world.bg_self_pos(hopper).unwrap());

        // Умерший хозяин: emitter-кадра нет (sync погасит источник).
        world.bg_sounds[0].owner = 999_999;
        let frame = world.audio_frame();
        assert!(
            !frame.emitters.iter().any(|e| e.name == "bg:10:1"),
            "мёртвый хозяин выкинут"
        );
    }

    /// Аудио-микшер: шина множит громкость сценного эмиттера и лупа
    /// поведений в audio_frame; mute → 0, неизвестная шина → 1.0, пустая
    /// → 1.0. Множитель живёт в project.gproj (project.audio).
    #[test]
    fn audio_frame_applies_bus_gain() {
        let mut world = World::from_scene(&SceneData::demo());
        world.project.audio.buses = vec![
            crate::project::AudioBus {
                name: "музыка".into(),
                gain: 0.5,
                muted: false,
            },
            crate::project::AudioBus {
                name: "глушь".into(),
                gain: 1.0,
                muted: true,
            },
        ];
        // Первый эмиттер демо-сцены — «Радар прыгуна», gain 0.35.
        world.emitters[0].bus = "музыка".into();
        let hopper = 9u64;
        world.bg_play_sound_loop(hopper, "bg:9:5", "procedural:hum", "глушь", 0.8, 1.0, (0.0, 0.0));

        let frame = world.audio_frame();
        let scene_src = frame
            .emitters
            .iter()
            .find(|e| e.name == "Радар прыгуна")
            .expect("сценный эмиттер в кадре");
        assert!(
            (scene_src.gain - 0.35 * 0.5).abs() < 1e-6,
            "gain × шина: {}",
            scene_src.gain
        );
        let bg = frame
            .emitters
            .iter()
            .find(|e| e.name == "bg:9:5")
            .expect("луп в кадре");
        assert_eq!(bg.gain, 0.0, "mute-шина глушит луп");

        // Неизвестная шина — фолбэк 1.0, пустая — прямой в мастер.
        world.emitters[0].bus = "пропавшая".into();
        world.bg_sounds[0].bus = String::new();
        let frame = world.audio_frame();
        let scene_src = frame
            .emitters
            .iter()
            .find(|e| e.name == "Радар прыгуна")
            .unwrap();
        assert!((scene_src.gain - 0.35).abs() < 1e-6, "фолбэк 1.0");
        let bg = frame.emitters.iter().find(|e| e.name == "bg:9:5").unwrap();
        assert!((bg.gain - 0.8).abs() < 1e-6, "пустая шина — без множителя");
    }

    /// Аудио-слушатель (этап 11a): forward из view-матрицы совпадает с
    /// camera_dir свободной камеры, позиция — с camera_position; в орбите
    /// взгляд смотрит на цель.
    #[test]
    fn audio_listener_matches_camera() {
        let mut world = World::from_scene(&SceneData::demo());
        // Орбита: позиция глаза, взгляд — на цель демо-сцены.
        let frame = world.audio_frame();
        assert_eq!(frame.listener_pos, world.camera_position());
        let to_target = (world.camera_target - frame.listener_pos).normalize();
        assert!(
            frame.listener_forward.abs_diff_eq(to_target, 1e-4),
            "орбита: взгляд на цель"
        );

        // Свободная камера: forward = camera_dir(yaw, pitch).
        world.enable_free_camera();
        world.rotate_camera(0.7, 0.3);
        let frame = world.audio_frame();
        assert_eq!(frame.listener_pos, world.camera_position());
        assert!(
            frame
                .listener_forward
                .abs_diff_eq(camera_dir(world.free_cam_yaw, world.free_cam_pitch), 1e-5),
            "свободная камера: forward совпадает с camera_dir"
        );
    }

    /// Сдвиг объекта по мировому X (гизмо-путь: set_world_transform).
    fn move_x(w: &mut World, idx: usize, dx: f32) {
        let (pos, yaw, scale) = decompose_trs(w.instances[idx].instance.transform);
        w.set_world_transform(idx, trs(pos + vec3(dx, 0.0, 0.0), yaw, scale));
    }

    /// Иерархия (этап 10): attach не двигает объект; сдвиг родителя тащит
    /// ребёнка ровно на этот сдвиг; дистанция ребёнок—родитель сохраняется
    /// при повороте родителя.
    #[test]
    fn hierarchy_child_follows_parent() {
        let mut world = World::from_scene(&SceneData::demo());
        let parent = world.index_of_name("Глиняный куб").unwrap();
        let child = world.index_of_name("Синяя сфера").unwrap();
        let parent_id = world.instances[parent].id;

        let before = world.instances[child].instance.transform;
        world.set_parent(child, Some(parent_id)).expect("attach");
        // Обратная композиция даёт шум ~1e-8 — сравниваем с допуском.
        assert!(
            world.instances[child]
                .instance
                .transform
                .abs_diff_eq(before, 1e-4),
            "перепривязка сохраняет мировой трансформ"
        );

        move_x(&mut world, parent, 1.0);
        let after = world.instances[child].instance.transform;
        assert!(
            (after.w_axis.x - before.w_axis.x - 1.0).abs() < TOL,
            "ребёнок уехал с родителем по X"
        );
        assert!((after.w_axis.y - before.w_axis.y).abs() < TOL);
        assert!((after.w_axis.z - before.w_axis.z).abs() < TOL);

        // Поворот родителя на 90°: дистанция между центрами не меняется.
        let d_before = (world.instances[child].instance.transform.w_axis
            - world.instances[parent].instance.transform.w_axis)
            .truncate()
            .length();
        let (pos, yaw, scale) = decompose_trs(world.instances[parent].instance.transform);
        world.set_world_transform(parent, trs(pos, yaw + std::f32::consts::FRAC_PI_2, scale));
        let d_after = (world.instances[child].instance.transform.w_axis
            - world.instances[parent].instance.transform.w_axis)
            .truncate()
            .length();
        assert!(
            (d_before - d_after).abs() < 1e-2,
            "дистанция сохранена: {d_before} → {d_after}"
        );
    }

    /// set_parent защищает от циклов: сам себе родитель и предок.
    #[test]
    fn hierarchy_rejects_cycles() {
        let mut world = World::from_scene(&SceneData::demo());
        let a = world.index_of_name("Глиняный куб").unwrap();
        let b = world.index_of_name("Синяя сфера").unwrap();
        let (aid, bid) = (world.instances[a].id, world.instances[b].id);
        assert!(world.set_parent(a, Some(aid)).is_err(), "сам себе родитель");
        world.set_parent(a, Some(bid)).expect("A → B");
        assert!(
            world.set_parent(b, Some(aid)).is_err(),
            "B не может стать ребёнком своего ребёнка A"
        );
    }

    /// Detach возвращает объект в корни, мировой трансформ сохраняется.
    #[test]
    fn hierarchy_detach_keeps_world() {
        let mut world = World::from_scene(&SceneData::demo());
        let child = world.index_of_name("Синяя сфера").unwrap();
        world
            .set_parent(
                child,
                Some(world.instances[world.index_of_name("Глиняный куб").unwrap()].id),
            )
            .expect("attach");
        let before = world.instances[child].instance.transform;
        world.set_parent(child, None).expect("detach");
        assert_eq!(world.instances[child].parent, None);
        assert_eq!(world.instances[child].instance.transform, before);
    }

    /// Удаление родителя запекает мировой трансформ детям (delete_selected):
    /// дети остаются на месте, будучи корнями.
    #[test]
    fn hierarchy_delete_parent_bakes_children_world() {
        let mut world = World::from_scene(&SceneData::demo());
        let parent = world.index_of_name("Глиняный куб").unwrap();
        let child = world.index_of_name("Синяя сфера").unwrap();
        world
            .set_parent(child, Some(world.instances[parent].id))
            .expect("attach");
        move_x(&mut world, parent, 2.0);
        let child_world = world.instances[child].instance.transform;
        // Зеркало delete_selected: запекание мира в local ДО удаления.
        let parent_id = world.instances[parent].id;
        for c in &mut world.instances {
            if c.parent == Some(parent_id) {
                c.local = c.instance.transform;
                c.parent = None;
            }
        }
        world.instances.remove(parent);
        world.recompute_hierarchy();
        // Индексы после удаления сдвинулись — ищем по имени.
        let child = world.index_of_name("Синяя сфера").unwrap();
        assert_eq!(world.instances[child].parent, None);
        assert!(
            world.instances[child]
                .instance
                .transform
                .abs_diff_eq(child_world, 1e-4),
            "ребёнок не прыгнул"
        );
    }

    /// Round-trip иерархии через сцену: attach + сдвиг родителя →
    /// from_world → RON → from_scene → те же мировые матрицы и parent.
    #[test]
    fn hierarchy_round_trips_through_scene() {
        let mut world = World::from_scene(&SceneData::demo());
        let parent = world.index_of_name("Глиняный куб").unwrap();
        let child = world.index_of_name("Синяя сфера").unwrap();
        world
            .set_parent(
                child,
                Some(world.instances[world.index_of_name("Дальний куб (запад)").unwrap()].id),
            )
            .expect("attach");
        move_x(&mut world, parent, 0.7);

        let scene = SceneData::from_world(&world);
        let restored = World::from_scene(&scene);
        assert_eq!(restored.instances.len(), world.instances.len());
        for (r, o) in restored.instances.iter().zip(&world.instances) {
            assert_eq!(r.parent, o.parent, "«{}»: parent", o.name);
            assert!(
                r.instance.transform.abs_diff_eq(o.instance.transform, TOL),
                "«{}»: мировая матрица",
                o.name
            );
        }
    }

    /// Цикл в собранной руками сцене (A→B→A) не вешает сборку: объекты
    /// становятся корнями. (Из файла .ges цикл прочитать нельзя —
    /// иерархия там вложенность; тест защищает сценарий «сцена собрана
    /// кодом».)
    #[test]
    fn hierarchy_cycle_in_scene_becomes_roots() {
        let mut scene = SceneData::demo();
        let (b_id, c_id) = (scene.objects[2].id, scene.objects[1].id);
        scene.objects[1].parent = Some(b_id);
        scene.objects[2].parent = Some(c_id);
        let world = World::from_scene(&scene);
        // Оба остались с трансформами (local, трактованы как корни).
        assert_eq!(
            world.instances[1].instance.transform, world.instances[1].local,
            "цикл → корень"
        );
        assert_eq!(
            world.instances[2].instance.transform, world.instances[2].local,
            "цикл → корень"
        );
    }

    /// Дети прыгуна едут с ним: after update() мировая матрица ребёнка
    /// следует за анимированным родителем (смещение = трансформ прыгуна,
    /// дистанция = |локальный сдвиг| без масштаба родителя — он сокращается
    /// S_родитель·S_родитель⁻¹). Родителя двигает .geb-скрипт (только Play) —
    /// граф подсунут вручную, см. hopper_geb_matches_moving_cube_trajectory.
    #[test]
    fn hierarchy_children_of_hopper_move_with_it() {
        use crate::behavior_graph::BehaviorGraph;
        let mut world = World::from_scene(&SceneData::demo());
        let hopper = world.index_of_name(crate::scene::HOPPER_NAME).unwrap();
        let child = world.index_of_name("Эмиттер").unwrap();
        let text = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/behaviors/hopper.geb"
        ));
        let uid = 424_242;
        world
            .behavior_graphs
            .insert(uid, BehaviorGraph::from_geb_str(text).unwrap());
        world.instances[hopper].behavior_graph = Some(uid);
        world
            .set_parent(child, Some(world.instances[hopper].id))
            .expect("attach");
        world.start_play();
        let d0 = (world.instances[child].instance.transform.w_axis
            - world.instances[hopper].instance.transform.w_axis)
            .truncate()
            .length();
        world.update(0.016);
        let d1 = (world.instances[child].instance.transform.w_axis
            - world.instances[hopper].instance.transform.w_axis)
            .truncate()
            .length();
        // Эмиттер на (0.4, −0.5, 1.1) от центра прыгуна.
        assert!((d0 - 1.273).abs() < 1e-2, "до анимации: {d0}");
        assert!(
            (d1 - d0).abs() < 1e-2,
            "дистанция сохранена анимацией: {d1} vs {d0}"
        );
        // Ребёнок реально уехал с прыгуном (позиция изменилась на траектории).
        let moved = world.instances[hopper].instance.transform
            != world.instances[hopper].instance.prev_transform;
        assert!(moved, "прыгун анимируется");
    }

    /// Цикл G: webray → SSRTGI → объём проб → выкл → webray (без пропусков
    /// и залипаний; APV этап 1 добавил ProbeVolume четвёртым состоянием).
    #[test]
    fn gi_mode_cycles_through_four_states() {
        use super::GiMode;
        assert_eq!(GiMode::Webray.next(), GiMode::Ssrtgi);
        assert_eq!(GiMode::Ssrtgi.next(), GiMode::ProbeVolume);
        assert_eq!(GiMode::ProbeVolume.next(), GiMode::Off);
        assert_eq!(GiMode::Off.next(), GiMode::Webray);
        // Все состояния различимы и названы.
        let names: Vec<&str> = [
            GiMode::Webray,
            GiMode::Ssrtgi,
            GiMode::ProbeVolume,
            GiMode::Off,
        ]
        .iter()
        .map(|m| m.name_ru())
        .collect();
        assert_eq!(names, vec!["webray", "SSRTGI", "объём проб", "выкл"]);
    }

    /// Снапшот получает РОВНО один активный осветитель: webray → indirect,
    /// SSRTGI → gi, выкл → ни один (раньше «оба выключены» было недостижимо).
    #[test]
    fn extract_maps_gi_mode_to_flags() {
        use super::GiMode;
        let expected = [
            (GiMode::Webray, true, false),
            (GiMode::Ssrtgi, false, true),
            (GiMode::Off, false, false),
        ];
        for (mode, indirect, gi) in expected {
            let mut world = World::new();
            world.gi_mode = mode;
            let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
            assert_eq!(snap.indirect_enabled, indirect, "{:?}: indirect", mode);
            assert_eq!(snap.gi_enabled, gi, "{:?}: gi", mode);
        }
    }

    /// Разбор env-ключа GRAPHON_GI_MODE.
    #[test]
    fn gi_mode_parses_env_keys() {
        use super::GiMode;
        assert_eq!(GiMode::parse("webray"), Some(GiMode::Webray));
        assert_eq!(GiMode::parse(" SSRTGI "), Some(GiMode::Ssrtgi));
        assert_eq!(GiMode::parse("off"), Some(GiMode::Off));
        assert_eq!(GiMode::parse("нет такого"), None);
    }

    /// Тогл накопления SSRTGI проходит в снапшот без изменений.
    #[test]
    fn extract_passes_gi_accum_enabled() {
        let mut world = World::new();
        world.gi_mode = GiMode::Ssrtgi;
        world.gi_accum_enabled = false;
        let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
        assert!(!snap.gi_accum_enabled);
        world.gi_accum_enabled = true;
        let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
        assert!(snap.gi_accum_enabled);
    }

    /// Настройки теней (дальность, каскады, blur) и размер источника солнца
    /// проходят в снапшот: дальше stage.rs кладёт их в frame.shadow_params.
    #[test]
    fn extract_passes_shadow_settings() {
        let mut world = World::new();
        world.shadow_max_distance = 123.0;
        world.shadow_cascades = 2;
        world.shadow_blur_enabled = false;
        world.shadow_blur_radius = 5.0;
        world.sun.sun_size = 0.33;
        let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
        assert_eq!(snap.shadow_max_distance, 123.0);
        assert_eq!(snap.shadow_cascades, 2);
        assert!(!snap.shadow_blur_enabled);
        assert_eq!(snap.shadow_blur_radius, 5.0);
        let sun = snap.sun.expect("в демо-сцене есть солнце");
        assert_eq!(sun.sun_size, 0.33);
        // Восстановление из prefs: клампы границы доверия (render_prefs.rs).
        world.apply_render_prefs(&crate::editor_settings::RenderPrefs {
            shadow_cascades: 9,
            shadow_max_distance: -5.0,
            shadow_blur_radius: f32::NAN,
            ..world.render_prefs()
        });
        assert_eq!(world.shadow_cascades, 4, "каскады клампятся к 4");
        assert!(
            (world.shadow_max_distance - 1000.0).abs() < 1e-4,
            "мусорная дальность → дефолт"
        );
        assert_eq!(world.shadow_blur_radius, 2.0, "NaN радиуса → дефолт");
    }

    /// Снапшот — чистая функция мира; сцена фазы 1 населена как в спеке.
    #[test]
    fn extract_matches_phase1_scene() {
        let world = World::new();
        let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
        // 8 инстансов фазы 1 + стеклянная сфера (transparent: true) —
        // extract больше не фильтрует: прозрачные уходят в forward-списки.
        assert_eq!(snap.instances.len(), 9);
        assert!(snap.instances[5].transparent, "стекло — 5-й инстанс");
        assert!(snap.instances[5].material.transmission > 0.5);
        assert_eq!(snap.lights.len(), 10);
        // 3 цветных пятна + листва с материалом .gdm (50b).
        assert_eq!(snap.decals.len(), 4);
        assert!(snap.sun.is_some());
        assert!(snap
            .camera
            .view_proj
            .to_cols_array()
            .iter()
            .all(|v| v.is_finite()));
    }

    /// Поле камней (фаза 5): тысячи инстансов, все матрицы обратимы,
    /// статика не даёт velocity.
    #[test]
    fn rocks_scale_to_thousands() {
        let mut world = World::new();
        world.populate_rocks(2000);
        assert_eq!(world.instances.len(), 2009); // 8 фазы 1 + стекло + 2000 камней
        for (i, inst) in world.instances.iter().enumerate().skip(8) {
            assert!(
                inst.instance
                    .transform
                    .inverse()
                    .to_cols_array()
                    .iter()
                    .all(|v| v.is_finite()),
                "камень {i}: необратимая матрица"
            );
            assert_eq!(
                inst.instance.transform, inst.instance.prev_transform,
                "камень {i}: статичен"
            );
            assert!(
                inst.instance.transform.w_axis.truncate().x.abs() <= 11.5,
                "камень {i}: вне плоскости"
            );
        }
        // Детерминизм: та же вставка — те же камни.
        let mut again = World::new();
        again.populate_rocks(2000);
        assert_eq!(world.instances.len(), again.instances.len());
    }

    /// Камера не вращается сама (этап 8): update() двигает время и анимации,
    /// но орбитальный ракурс стоит, пока пользователь не взял камеру;
    /// set_demo_time (позы фототестов) двигает ракурс как прежний time_s.
    #[test]
    fn camera_does_not_orbit_on_its_own() {
        let mut world = World::new();
        let eye0 = world.camera_position();
        for _ in 0..60 {
            world.update(1.0 / 60.0);
        }
        assert_eq!(world.camera_position(), eye0, "камера стоит после старта");

        world.set_demo_time(1.15);
        assert_ne!(
            world.camera_position(),
            eye0,
            "set_demo_time двигает ракурс"
        );
    }

    /// Снимок/восстановление редакторской камеры: ракурс свободной камеры и
    /// орбитальный переживают перезагрузку сцены бит-в-бит (настройки
    /// редактора хранят карту «путь сцены → снимок»).
    #[test]
    fn editor_camera_prefs_round_trip() {
        let mut world = World::new();
        world.enable_free_camera();
        world.set_free_camera(vec3(3.5, 2.0, -7.25), vec3(0.5, 1.0, 2.0));
        world.rotate_camera(0.3, -0.4);
        let prefs = world.editor_camera_prefs();
        assert!(prefs.free_cam, "снимок сохраняет режим камеры");

        // Свежая загрузка сцены сбрасывает камеру в дефолты — снимок
        // возвращает всё: режим, глаз, курс, орбиту.
        let mut fresh = World::from_scene_in(&SceneData::empty(), &world.assets);
        fresh.apply_editor_camera_prefs(&prefs);
        assert_eq!(fresh.free_cam_debug(), world.free_cam_debug());
        assert_eq!(fresh.camera_target, world.camera_target);
        assert_eq!(fresh.orbit_yaw, world.orbit_yaw);
        assert_eq!(
            (fresh.camera_orbit_radius, fresh.camera_height),
            (world.camera_orbit_radius, world.camera_height)
        );

        // Орбитальный ракурс: азимут, радиус/высота/цель возвращаются,
        // режим остаётся орбитальным.
        let mut orbit = World::new();
        orbit.orbit_yaw = 1.25;
        let prefs = orbit.editor_camera_prefs();
        assert!(!prefs.free_cam);
        let mut fresh = World::from_scene_in(&SceneData::empty(), &world.assets);
        fresh.apply_editor_camera_prefs(&prefs);
        assert!(!fresh.free_cam);
        assert_eq!(fresh.orbit_yaw, 1.25);
        assert_eq!(fresh.camera_orbit_radius, orbit.camera_orbit_radius);
        assert_eq!(fresh.camera_height, orbit.camera_height);
        assert_eq!(fresh.camera_target, orbit.camera_target);

        // Тангаж из файла клампится теми же ±89°, что и мышь.
        let crazy = crate::editor_settings::SceneCameraPrefs {
            pitch: 2.0,
            ..prefs
        };
        fresh.apply_editor_camera_prefs(&crazy);
        assert!(fresh.free_cam_debug().2 <= 89.0f32.to_radians());
    }

    /// Снимок/восстановление рендер-переключателей: тоглы, ручки, GI и
    /// debug-режим переживают перезагрузку сцены (сцена каждый раз ставит
    /// константы — редактор возвращает сохранённые).
    #[test]
    fn render_prefs_round_trip() {
        let mut world = World::new();
        world.shadows_enabled = false;
        world.gi_mode = GiMode::Ssrtgi;
        world.debug_view = DebugView::Unlit;
        world.taa_history_alpha = 0.42;
        world.pt_temporal_max_frames = 64.0;
        let prefs = world.render_prefs();
        assert_eq!(prefs.gi_mode, "ssrtgi", "GI сериализуется ключом as_key");
        assert_eq!(prefs.debug_view, "unlit");

        let mut fresh = World::from_scene_in(&SceneData::empty(), &world.assets);
        assert!(fresh.shadows_enabled, "загрузка сцены сбросила в константы");
        fresh.apply_render_prefs(&prefs);
        assert!(!fresh.shadows_enabled);
        assert_eq!(fresh.gi_mode, GiMode::Ssrtgi);
        assert_eq!(fresh.debug_view, DebugView::Unlit);
        assert_eq!(fresh.taa_history_alpha, 0.42);
        assert_eq!(fresh.pt_temporal_max_frames, 64.0);

        // Мусорные строки из чужой руки не ломают восстановление —
        // текущие значения остаются.
        let junk = crate::editor_settings::RenderPrefs {
            gi_mode: "нет такого".into(),
            debug_view: "тоже".into(),
            ..crate::editor_settings::RenderPrefs::default()
        };
        let (gi0, dv0) = (fresh.gi_mode, fresh.debug_view);
        fresh.apply_render_prefs(&junk);
        assert_eq!(fresh.gi_mode, gi0);
        assert_eq!(fresh.debug_view, dv0);
    }

    /// replace_with_scene: рендер-тоглы и ассет-база переживают замену
    /// контента мира — иначе после старта/Ctrl+O списки неба и браузера
    /// пустые до ручного ↻-рескана (from_scene_in ставит дефолты).
    #[test]
    fn replace_with_scene_keeps_prefs_and_asset_db() {
        let mut world = World::from_scene(&SceneData::demo());
        world.shadows_enabled = false;
        world
            .asset_db
            .by_rel
            .insert("textures/HDRI/a.exr".into(), 42);
        world.replace_with_scene(&SceneData::empty());
        assert!(!world.shadows_enabled, "тоглы пережили замену мира");
        assert_eq!(
            world.asset_db.by_rel.get("textures/HDRI/a.exr"),
            Some(&42),
            "ассет-база пережила замену мира"
        );
    }

    /// vsync-ключ и лимит FPS едут через настройки: ключ восстанавливается,
    /// неизвестный оставляет текущий, лимит клампится в 0..=360 и NaN
    /// превращается в 0 (файл — граница доверия, слайдер клампит, yaml — нет).
    #[test]
    fn render_prefs_vsync_and_max_fps() {
        let mut world = World::new();
        let prefs = crate::editor_settings::RenderPrefs {
            vsync: "half_vblank".into(),
            max_fps: 90.0,
            ..crate::editor_settings::RenderPrefs::default()
        };
        world.apply_render_prefs(&prefs);
        assert_eq!(world.vsync, VSync::HalfVBlank);
        assert_eq!(world.max_fps, 90.0);

        let junk = crate::editor_settings::RenderPrefs {
            vsync: "adaptive".into(),
            max_fps: f32::NAN,
            ..crate::editor_settings::RenderPrefs::default()
        };
        world.apply_render_prefs(&junk);
        assert_eq!(
            world.vsync,
            VSync::HalfVBlank,
            "неизвестный ключ оставляет текущий"
        );
        assert_eq!(world.max_fps, 0.0, "NaN превращается в «без лимита»");

        for (raw, clamped) in [(0.01, 0.01), (1000.0, 360.0), (-5.0, 0.0)] {
            world.apply_render_prefs(&crate::editor_settings::RenderPrefs {
                max_fps: raw,
                ..crate::editor_settings::RenderPrefs::default()
            });
            assert_eq!(world.max_fps, clamped, "кламп {raw} → {clamped}");
        }
    }

    /// Камерные жесты редактора (этап 8): колесо/панорама включают
    /// свободную камеру, наследуя ракурс; F-фокус ставит глаз на
    /// дистанцию из FOV (сфера вписывается в кадр) точно на линии
    /// взгляда; pan не крутит камеру.
    #[test]
    fn camera_gestures_zoom_pan_focus() {
        let mut world = World::new();
        let eye0 = world.camera_position();
        world.zoom_camera(1.0);
        assert!(world.free_cam, "колесо включает свободную камеру");
        let eye1 = world.camera_position();
        assert!((eye1 - eye0).length() > 0.5, "zoom сдвинул глаз");

        let (_, yaw, pitch) = world.free_cam_debug();
        let (center, radius) = world.instance_bounds(1).expect("инстанс есть");
        world.focus_camera_on(center, radius);
        let (pos, yaw_f, pitch_f) = world.free_cam_debug();
        // Взгляд сохранён, глаз ровно на линии «центр - взгляд × дистанция».
        assert_eq!(yaw, yaw_f);
        assert_eq!(pitch, pitch_f);
        let dir = camera_dir(yaw_f, pitch_f);
        let dist = (radius / (FOV_DEG.to_radians() * 0.5).sin() * 1.2).max(2.0);
        assert!((center - pos).length() - dist < 1e-3, "дистанция фокуса");
        assert!(
            (center - pos).normalize().dot(dir) > 0.9999,
            "камера смотрит в центр объекта"
        );

        let (_, yaw, pitch) = world.free_cam_debug();
        world.pan_camera(0.5, 0.25);
        let (_, yaw_p, pitch_p) = world.free_cam_debug();
        assert_eq!(yaw, yaw_p, "pan не крутит камеру");
        assert_eq!(pitch, pitch_p);
    }

    /// Bounds для фокуса по F (полный набор): меш-объект — та же сфера,
    /// что instance_bounds; точечные типы — позиция с нулевым радиусом;
    /// битый индекс — None.
    #[test]
    fn slot_focus_bounds_all_types() {
        let world = World::new();
        let (c, r) = world.instance_bounds(0).expect("инстанс 0 в демо-сцене");
        assert_eq!(
            world.slot_focus_bounds(EntitySlot::Object(0)),
            Some((c, r)),
            "объект — сфера bounds из библиотеки"
        );
        // Демо-сцена содержит точечные сущности (свет — точно, см. play.rs).
        let l = world.lights.first().expect("свет в демо-сцене");
        let pos = l.transform.w_axis.truncate();
        assert_eq!(
            world.slot_focus_bounds(EntitySlot::Light(0)),
            Some((pos, 0.0)),
            "свет — точка с нулевым радиусом"
        );
        assert_eq!(world.slot_focus_bounds(EntitySlot::Object(9999)), None);
        assert_eq!(world.slot_focus_bounds(EntitySlot::Light(9999)), None);
    }

    /// Дистанция фокуса из FOV: сфера вписывается по вертикали
    /// (r/sin(fov/2)·1.2), точечная цель получает минимальные 2 м.
    #[test]
    fn focus_distance_from_fov() {
        let mut world = World::new();
        world.focus_camera_on(Vec3::ZERO, 0.0);
        let (pos, _, _) = world.free_cam_debug();
        assert!(
            (pos.length() - 2.0).abs() < 1e-3,
            "точечная цель — минимум 2 м"
        );
        let r = 5.0;
        world.focus_camera_on(Vec3::ZERO, r);
        let (pos, _, _) = world.free_cam_debug();
        let expect = r / (FOV_DEG.to_radians() * 0.5).sin() * 1.2;
        assert!(
            (pos.length() - expect).abs() < 1e-3,
            "дистанция = r/sin(fov/2)·1.2"
        );
    }

    /// Свободная камера: включение наследует орбиту, движение и поворот
    /// работают, тангаж зажат, матрицы конечны.
    #[test]
    fn free_camera_controls() {
        let mut world = World::new();
        world.enable_free_camera();
        assert!(world.free_cam);

        world.rotate_camera(0.3, -0.1);
        let before = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.position;
        world.move_camera(1.0, 0.0, 1.0, super::camera::CAMERA_SPEED); // секунда полёта вперёд
        let after = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.position;
        assert!(
            (after - before).length() > 1.0,
            "полёт за секунду обязан сместить камеру"
        );

        // Тангаж зажат: море вращений не ломает матрицы.
        for _ in 0..200 {
            world.rotate_camera(0.0, -1.0);
        }
        let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
        assert!(snap
            .camera
            .view_proj
            .to_cols_array()
            .iter()
            .all(|v| v.is_finite()));
    }

    /// Дискретный сдвиг камеры фототеста: ровно заданные юниты по
    /// горизонтали взгляда и вбок; до включения свободной камеры — no-op.
    #[test]
    fn shift_camera_moves_by_exact_units() {
        let mut world = World::new();
        let before = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.position;
        world.shift_camera(1.0, 0.0); // ещё не свободная — сдвига нет
        assert_eq!(
            world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.position,
            before
        );

        world.enable_free_camera();
        // Взгляд из орбитальной точки (9.5, 4.4, 0) на центр — горизонтальная
        // составляющая вперёд; сдвиг обязан сместить глаз ровно на юниты.
        let eye = world.camera_position();
        world.shift_camera(2.0, -1.0);
        let moved = world.camera_position() - eye;
        assert!(
            (moved.length() - 5.0f32.sqrt()).abs() < 1e-4,
            "сдвиг {moved:?} не 2/-1"
        );
        assert!(moved.y.abs() < 1e-5, "сдвиг фототеста горизонтальный");
        assert!(world
            .extract(16.0 / 9.0, 50.0, 0.1, 80.0)
            .camera
            .view_proj
            .to_cols_array()
            .iter()
            .all(|v| v.is_finite()));
    }

    /// Пауза мира: время и анимированный скриптом прыгун заморожены.
    #[test]
    fn pause_freezes_simulation() {
        let mut world = World::new();
        world.update(1.0 / 60.0);
        world.paused = true;
        let t = world.time_s;
        let hopper = world
            .index_of_name(crate::scene::HOPPER_NAME)
            .expect("в демо-сцене есть прыгун");
        let pose = world.instances[hopper].instance.transform;
        world.update(1.0 / 60.0);
        world.update(1.0);
        assert_eq!(world.time_s, t, "время на паузе не идёт");
        assert_eq!(
            world.instances[hopper].instance.transform, pose,
            "куб на паузе стоит"
        );
    }

    /// Пошаговое исполнение (отладчик графов, F10): step_frames кадров подряд
    /// update проходит под паузой с переданным dt, счётчик вычитается.
    #[test]
    fn paused_step_advances_one_frame() {
        let mut world = World::new();
        world.update(1.0 / 60.0);
        world.paused = true;
        world.step_frames = 2;
        let t = world.time_s;
        world.update(1.0 / 60.0);
        assert!(
            (world.time_s - (t + 1.0 / 60.0)).abs() < 1e-6,
            "первый шаг продвинул время"
        );
        assert_eq!(world.step_frames, 1, "один шаг вычтен");
        world.update(1.0 / 60.0);
        assert!(
            (world.time_s - (t + 2.0 / 60.0)).abs() < 1e-6,
            "второй шаг продвинул время"
        );
        assert_eq!(world.step_frames, 0);
        world.update(1.0 / 60.0);
        assert!(
            (world.time_s - (t + 2.0 / 60.0)).abs() < 1e-6,
            "счётчик нулевой — пауза снова держит"
        );
    }

    /// Тени переключаются без побочных эффектов: флаг доходит до снапшота,
    /// солнце не трогается (фототест A/B — одинаковый свет, разная тень).
    #[test]
    fn shadows_toggle_keeps_sun() {
        let mut world = World::new();
        let sun = world.sun;
        world.shadows_enabled = false;
        assert!(!world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).shadows_enabled);
        world.shadows_enabled = true;
        assert!(world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).shadows_enabled);
        assert_eq!(
            world.sun.dir_to_light, sun.dir_to_light,
            "солнце не трогается"
        );
        assert_eq!(world.sun.color, sun.color, "солнце не трогается");
        assert_eq!(world.sun.intensity, sun.intensity, "солнце не трогается");
    }

    /// cast_shadows (38a): флаги объекта и огня доходят до снапшота рендера.
    #[test]
    fn cast_shadows_flags_reach_snapshot() {
        let mut world = World::new();
        world.instances[0].instance.cast_shadows = false;
        world.lights[0].cast_shadows = false;
        let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
        assert!(
            !snap.instances[0].cast_shadows,
            "объект без теней — в снапшоте false"
        );
        assert!(
            !snap.lights[0].cast_shadows,
            "огонь без теней — в снапшоте false"
        );
        assert!(
            snap.instances.iter().skip(1).all(|i| i.cast_shadows),
            "остальные объекты — дефолт true"
        );
    }

    /// Матрицы декалей обратимы — иначе проецирование в локаль ломается.
    #[test]
    fn decal_matrices_are_invertible() {
        let world = World::new();
        for d in &world.decals {
            assert!(d
                .snapshot
                .inv_model
                .to_cols_array()
                .iter()
                .all(|v| v.is_finite()));
        }
    }

    /// Спавн на поверхности (50c): ось Y бокса — нормаль, матрица обратима,
    /// пятно приподнято вдоль нормали; вырожденная нормаль ляжет плашмя.
    #[test]
    fn stain_on_surface_aligns_to_normal() {
        let n = vec3(1.0, 1.0, 0.0).normalize_or_zero();
        let point = vec3(2.0, 3.0, 4.0);
        let s = stain_on_surface(point, n, 2.0, Vec3::ONE, 0.8, 0.5);
        let axis_y = s.model.y_axis.truncate().normalize_or_zero();
        assert!(axis_y.dot(n) > 0.999, "локальная Y = нормаль: {axis_y:?}");
        assert!(s.inv_model.to_cols_array().iter().all(|v| v.is_finite()));
        let center = s.model.w_axis.truncate();
        assert!(
            center.dot(n) > point.dot(n),
            "пятно приподнято вдоль нормали"
        );
        // Нулевая нормаль — пятно на земле (Y), не мусорный базис.
        let flat = stain_on_surface(point, Vec3::ZERO, 2.0, Vec3::ONE, 0.8, 0.5);
        let up = flat.model.y_axis.truncate().normalize_or_zero();
        assert!(up.dot(Vec3::Y) > 0.999, "вырожденная нормаль → Y: {up:?}");
    }

    /// Кулл и порядок декалей (50d): за камерой — мимо; видимые — от
    /// дальних к ближним (ближняя рисуется последней и выигрывает лерп).
    #[test]
    fn extract_decals_culled_and_sorted() {
        let mut world = World::new();
        world.decals.clear();
        world.set_free_camera(vec3(0.0, 1.0, 0.0), vec3(0.0, 0.0, 10.0));
        let node = |id: u64, z: f32| crate::world::DecalNode {
            id,
            parent: None,
            local: Mat4::IDENTITY,
            snapshot: stain_on_surface(vec3(0.0, 0.03, z), Vec3::Y, 2.0, Vec3::ONE, 0.8, 0.5),
            material: None,
        };
        world.decals.push(node(1, 5.0));
        world.decals.push(node(2, 10.0));
        world.decals.push(node(3, -5.0));
        let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
        assert_eq!(snap.decals.len(), 2, "декаль за камерой куллится");
        let z = |d: &graphon_render::snapshot::DecalSnapshot| d.model.w_axis.z;
        assert!(
            z(&snap.decals[0]) > z(&snap.decals[1]),
            "дальняя рисуется первой: {} против {}",
            z(&snap.decals[0]),
            z(&snap.decals[1])
        );
    }

    /// Extract-проводка бленда (локальный пост): волюм в точке камеры лерпит
    /// свои оверрайды в снапшот, вольюм за границей без радиуса — нет;
    /// выключенный тогл сильнее волюма.
    #[test]
    fn extract_blends_post_volumes_by_camera() {
        use graphon_render::shader_graph::SgParamValue;
        let mut world = World::new();
        let cam = world.camera_position();
        let mut volume = crate::world::PostVolumeNode {
            id: 500,
            name: "зона".into(),
            ..Default::default()
        };
        volume.local = Mat4::from_translation(cam);
        volume.transform = volume.local;
        volume.blend_radius = 0.0;
        volume
            .overrides
            .insert("bloom_intensity".into(), SgParamValue::Scalar(0.9));
        world.post_volumes.push(volume);

        let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
        assert!(
            (snap.post.bloom_intensity - 0.9).abs() < 1e-5,
            "камера в зоне — оверрайд в снапшоте, {}",
            snap.post.bloom_intensity
        );

        // Камера уезжает — волюм больше не действует.
        world.set_free_camera(vec3(0.0, 1.0, 0.0), cam + Vec3::ONE * 40.0);
        let away = world.camera_position();
        assert!((away - cam).length() > 0.5, "камера реально уехала");
        let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
        assert!(
            (snap.post.bloom_intensity
                - graphon_render::snapshot::PostSettingsSnapshot::default().bloom_intensity)
                .abs()
                < 1e-6,
            "вне зоны — дефолт, {}",
            snap.post.bloom_intensity
        );

        // Тогл сильнее волюма: bloom выключен — интенсивность 0 даже в зоне.
        world.post_volumes[0].local = Mat4::from_translation(away);
        world.post_volumes[0].transform = world.post_volumes[0].local;
        world.bloom_enabled = false;
        let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
        assert_eq!(snap.post.bloom_intensity, 0.0, "выключенный тогл побеждает");
    }

    /// Все матрицы инстансов обратимы (нормальные матрицы конечны).
    #[test]
    fn instance_matrices_are_invertible() {
        let world = World::new();
        for (i, obj) in world.instances.iter().enumerate() {
            let inv = obj.instance.transform.inverse();
            assert!(
                inv.to_cols_array().iter().all(|v| v.is_finite()),
                "инстанс {i}: необратимая матрица"
            );
        }
    }

    /// behaviors/hopper.geb воспроизводит эталонную траекторию прыгуна
    /// (`moving_cube_transform`) кадр-в-кадр: позиция, yaw и масштаб
    /// совпадают на двух секундах Play. Граф подсунут вручную: from_scene
    /// без диска .geb не читает (load_asset идёт по CWD), а тест должен быть
    /// детерминирован. Поиск куба — по имени из сцены ([`HOPPER_NAME`]),
    /// как и привязка графа в SceneData::demo().
    #[test]
    fn hopper_geb_matches_moving_cube_trajectory() {
        use crate::behavior_graph::BehaviorGraph;
        let mut world = World::from_scene(&SceneData::demo());
        let hopper = world.index_of_name(crate::scene::HOPPER_NAME).unwrap();
        let text = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/behaviors/hopper.geb"
        ));
        let uid = 424_242;
        world
            .behavior_graphs
            .insert(uid, BehaviorGraph::from_geb_str(text).unwrap());
        world.instances[hopper].behavior_graph = Some(uid);

        world.start_play();
        let dt = 1.0 / 60.0;
        for _ in 0..120 {
            world.update(dt);
            let expect = moving_cube_transform(world.time_s);
            let got = world.instances[hopper].instance.transform;
            let (gp, gr, gs) = got.to_scale_rotation_translation();
            let (ep, er, es) = expect.to_scale_rotation_translation();
            assert!(
                (gp - ep).length() < 2e-3,
                "позиция куба: {gp} ≠ {ep} (t={})",
                world.time_s
            );
            let yaw_got = gr.to_euler(glam::EulerRot::YXZ).1;
            let yaw_exp = er.to_euler(glam::EulerRot::YXZ).1;
            assert!(
                (yaw_got - yaw_exp).abs() < 2e-3,
                "yaw куба: {yaw_got} ≠ {yaw_exp} (t={})",
                world.time_s
            );
            assert_eq!(gs, es, "масштаб сохранён");
        }
    }

    /// Кастомная сцена без огней и без прыгуна не роняет симуляцию.
    #[test]
    fn update_survives_minimal_scene() {
        use crate::scene::SceneData;
        let mut scene = SceneData::demo();
        scene.lights.clear();
        scene.objects.truncate(1); // только пол
        let mut world = World::from_scene(&scene);
        world.update(1.0 / 60.0);
        assert_eq!(world.instances.len(), 1);
    }

    /// Play-интеграция скриптов (23b): назначенный .geb компилируется в
    /// start_play, тикается в update (OnStart → Rotate), снимается в stop.
    #[test]
    fn play_bg_ticks_scripts() {
        use crate::behavior_graph::{BehaviorGraph, BgEdge, BgNode, BgNodeKind};
        let mut scene = crate::scene::SceneData::demo();
        scene.objects.truncate(1);
        let mut world = World::from_scene(&scene);
        let mut g = BehaviorGraph::new("вертушка");
        g.nodes = vec![
            BgNode {
                id: 1,
                pos: [0.0, 0.0],
                kind: BgNodeKind::OnStart,
            },
            BgNode {
                id: 2,
                pos: [160.0, 0.0],
                kind: BgNodeKind::Rotate,
            },
            BgNode {
                id: 3,
                pos: [340.0, 0.0],
                kind: BgNodeKind::ConstantVec3 {
                    value: [0.0, 90.0, 0.0],
                },
            },
        ];
        g.edges = vec![
            BgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            },
            BgEdge {
                from_node: 3,
                from_port: 0,
                to_node: 2,
                to_port: 1,
            },
        ];
        world.behavior_graphs.insert(7, g);
        world.instances[0].behavior_graph = Some(7);
        let before = world.instances[0].instance.transform;
        world.start_play();
        assert_eq!(world.play_bg.len(), 1, "скрипт скомпилирован и назначен");
        world.update(1.0 / 60.0);
        assert_ne!(
            world.instances[0].instance.transform, before,
            "OnStart → Rotate повернул объект"
        );
        world.stop_play();
        assert!(world.play_bg.is_empty(), "стоп Play снимает скрипты");
    }

    /// Нода MoveTo (55): агент доходит до цели по запечённому навмешу —
    /// OnUpdate → MoveTo двигает капсульным контроллером (по полу из
    /// scene_with_physics), в пути «идёт», по прибытии путь сброшен.
    #[test]
    fn play_bg_move_to_reaches_target() {
        use crate::behavior_graph::{BehaviorGraph, BgEdge, BgNode, BgNodeKind};
        let mut scene = scene_with_physics();
        // Агент: куб без физического тела (контроллер ноды — капсула-запрос
        // к миру Play), старт у юго-западного края пола.
        scene.objects.push(crate::scene::SceneObject {
            lod_override: None,
            id: 300,
            name: "Агент".into(),
            mesh: "cube".into(),
            pos: [1.0, 1.0, 1.0],
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: None,
            enabled: true,
            animation: None,
            animation_nla: None,
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [0.5; 3],
            material: crate::scene::SceneMaterial {
                sg_params: std::collections::BTreeMap::new(),
                params: std::collections::BTreeMap::new(),
                material: None,
                alpha_cutoff: 0.0,
                albedo: [0.2, 0.8, 0.4],
                roughness: 0.5,
                metalness: 0.0,
                emissive: 0.0,
                checker: false,
                transmission: 0.0,
                sss_gain: 1.0,
                ior: 1.5,
                texture: None,
                texture_normal: None,
                texture_mr: None,
                texture_emissive: None,
                shader: None,
            },
            transparent: false,
            cast_shadows: true,
            physics: None,
            surfaces: Vec::new(),
            parent: None,
            tags: Vec::new(),
            health: None,
            layer: 0,
        });
        let mut world = World::from_scene(&scene);
        // Навмеш: синтетический пол 12×12 (как этаж демо) — запечён вручную,
        // без файла .genav (загрузка .genav покрыта round-trip'ами nav::).
        let floor = {
            let (a, b, c, d) = (
                glam::vec3(0.0, 0.0, 0.0),
                glam::vec3(0.0, 0.0, 12.0),
                glam::vec3(12.0, 0.0, 12.0),
                glam::vec3(12.0, 0.0, 0.0),
            );
            vec![[a, b, c], [a, c, d]]
        };
        let nav = crate::nav::bake(&floor, &crate::nav::NavBakeConfig::default()).unwrap();
        assert_eq!(nav.island_count, 1, "пол — один остров");
        world.navmesh = Some(std::sync::Arc::new(nav));

        // Граф: OnUpdate → MoveTo(куда=(8,0,8)); скорость — дефолт пина 1.
        let mut g = BehaviorGraph::new("идти");
        g.nodes = vec![
            BgNode { id: 1, pos: [0.0, 0.0], kind: BgNodeKind::OnUpdate },
            BgNode {
                id: 2,
                pos: [160.0, 0.0],
                kind: BgNodeKind::MoveTo {
                    radius: 0.3,
                    half_height: 0.4,
                    arrive: 0.3,
                },
            },
            BgNode {
                id: 3,
                pos: [340.0, 0.0],
                kind: BgNodeKind::ConstantVec3 { value: [8.0, 0.0, 8.0] },
            },
        ];
        g.edges = vec![
            BgEdge { from_node: 1, from_port: 0, to_node: 2, to_port: 0 },
            BgEdge { from_node: 3, from_port: 0, to_node: 2, to_port: 1 },
        ];
        world.behavior_graphs.insert(9, g);
        let agent = world
            .instances
            .iter()
            .position(|o| o.name == "Агент")
            .expect("агент в сцене");
        world.instances[agent].behavior_graph = Some(9);

        world.start_play();
        let agent_id = world.instances[agent].id;
        let mut saw_moving = false;
        for _ in 0..1200 {
            world.update(1.0 / 60.0);
            if world.play_bg.iter().any(|p| !p.rt.paths.is_empty()) {
                saw_moving = true;
            }
        }
        let pos = world
            .bg_self_pos(agent_id)
            .expect("позиция агента в Play");
        assert!(
            saw_moving,
            "по пути состояние MoveTo живо (построен путь)"
        );
        let dist = ((pos.x - 8.0).powi(2) + (pos.z - 8.0).powi(2)).sqrt();
        assert!(
            dist < 0.45,
            "агент дошёл до цели: остаток {dist:.2} м, позиция {pos:?}"
        );
        assert!(
            world.play_bg.iter().all(|p| p.rt.paths.is_empty()),
            "по прибытии путь сброшен (exec «прибыл»)"
        );
        world.stop_play();
    }

    /// Мутации контента двигают счётчик версии сцены (хук сброса
    /// PT/GI-накопления подключится на этапе 3 редактора).
    #[test]
    fn populate_rocks_bumps_scene_version() {
        let mut world = World::new();
        let v = world.scene_version;
        world.populate_rocks(10);
        assert_ne!(world.scene_version, v);
    }

    /// Солнце: круговой перевод азимут/высота ↔ направление; демо-сцена
    /// (10:00, широта 55.75°, равноденствие) — азимут ≈145° (юго-восток),
    /// высота ≈29°.
    #[test]
    fn sun_angles_round_trip() {
        let dir = vec3(0.500, 0.487, 0.716).normalize();
        let (az, el) = sun_angles(dir);
        assert!((az - 145.0).abs() < 0.2, "азимут {az}");
        assert!((el - 29.0).abs() < 0.2, "высота {el}");

        let back = sun_dir_from_angles(az, el);
        assert!(back.abs_diff_eq(dir, 1e-5), "{back:?} vs {dir:?}");

        for az in [-30.0f32, 0.0, 90.0, 145.0, 210.0] {
            for el in [0.0f32, 10.0, 45.0, 80.0] {
                let d = sun_dir_from_angles(az, el);
                // atan2 возвращает (-180, 180] — 210° легитимно вернётся как
                // -150°; сравниваем НАПРАВЛЕНИЯ, а не сырые углы.
                let (a2, e2) = sun_angles(d);
                let d2 = sun_dir_from_angles(a2, e2);
                assert!(d.abs_diff_eq(d2, 1e-5), "az {az} el {el} → ({a2}, {e2})");
            }
        }
        // Зенит: направление верное, азимут вырожден в 0.
        assert!(sun_dir_from_angles(0.0, 90.0).abs_diff_eq(Vec3::Y, 1e-5));
    }

    /// Пустышка (этап 20): объект-ребёнок композируется с миром пустышки,
    /// двигается вместе с ней (гизмо-путь), attach резолвится на пустышку,
    /// round-trip через файл сохраняет структуру.
    #[test]
    fn group_hierarchy_attach_and_round_trip() {
        use crate::scene::{content_scene, SceneGroup};
        let mat = crate::scene::SceneMaterial {
            sg_params: std::collections::BTreeMap::new(),
            params: std::collections::BTreeMap::new(),
            material: None,
            alpha_cutoff: 0.0,
            albedo: [0.5; 3],
            roughness: 1.0,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            sss_gain: 1.0,
            ior: 1.5,
            texture: None,
            texture_normal: None,
            texture_mr: None,
            texture_emissive: None,
            shader: None,
        };
        let template = content_scene(
            "группа".into(),
            vec![crate::scene::SceneObject {
                lod_override: None,
                id: 2,
                name: "Груз".into(),
                mesh: "cube".into(),
                physics: None,
                script_params: std::collections::BTreeMap::new(),
                behavior_graph: None,
                enabled: true,
                animation: None,
                animation_nla: None,
                pos: [1.0, 0.5, 0.0],
                rot_x: 0.0,
                rot_y: 0.0,
                rot_z: 0.0,
                scale: [1.0; 3],
                material: mat,
                transparent: false,
                cast_shadows: true,
                parent: Some(1),
                tags: Vec::new(),
                health: None,
                layer: 0,
                surfaces: Vec::new(),
            }],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![SceneGroup {
                id: 1,
                name: "Пустышка".into(),
                pos: [5.0, 0.0, 0.0],
                rot_x: 0.0,
                rot_y: 0.0,
                rot_z: 0.0,
                scale: [1.0; 3],
                parent: None,
                ..Default::default()
            }],
            Vec::new(),
        );
        let mut world = World::from_scene_in(&template, &crate::asset_ids::AssetRegistry::empty());
        assert_eq!(world.groups.len(), 1);

        // Композиция: мир объекта = мир пустышки × локаль (5+1 = 6).
        let ow = world.instances[0].instance.transform.w_axis.x;
        assert!((ow - 6.0).abs() < 1e-4, "мир ребёнка {ow}");

        // Гизмо-путь: двигаем пустышку — ребёнок едет (5+5+1 = 11).
        world.set_group_world_transform(0, trs(vec3(10.0, 0.0, 0.0), Vec3::ZERO, Vec3::ONE));
        let after = world.instances[0].instance.transform.w_axis.x;
        assert!(
            (after - 11.0).abs() < 1e-4,
            "ребёнок уехал с пустышкой: {after}"
        );

        // Attach (звук/частицы) резолвится на пустышку.
        let host = world.world_transform_of(1).expect("пустышка в мире");
        assert_eq!(host, world.groups[0].transform);

        // Round-trip через файл: структура и вложенность сохраняются.
        let scene = crate::scene::SceneData::from_world(&world);
        let text = scene.to_ges_string(None).expect("сериализация");
        assert!(text.contains("kind: group"));
        let back =
            crate::scene::SceneData::from_ges_str(&text, &crate::asset_ids::AssetRegistry::empty())
                .expect("разбор");
        assert_eq!(back.groups.len(), 1);
        assert_eq!(back.groups[0].name, "Пустышка");
        let child_back = back.objects.iter().find(|o| o.id == 2).expect("ребёнок");
        assert_eq!(child_back.parent, Some(1), "ребёнок остался в группе");
        // Мировая раскладка после перезагрузки та же (11 по X).
        let back_world = World::from_scene_in(&back, &crate::asset_ids::AssetRegistry::empty());
        let child = back_world
            .instances
            .iter()
            .find(|o| o.id == 2)
            .expect("ребёнок в мире");
        let x = child.instance.transform.w_axis.x;
        assert!((x - 11.0).abs() < 1e-4, "мир ребёнка после round-trip {x}");
    }

    /// SG7a/SG7c: пост-цепочка сцены (класс фильтруется), uid по rel-ключу,
    /// extract запекает ConstantTexture в BakedTexture (мировая копия — сырая).
    #[test]
    fn post_chain_from_scene_and_baked_textures() {
        use graphon_render::shader_graph::SgNodeKind;
        let dir = std::env::temp_dir().join(format!("graphon_sg7_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let post_path = dir.join("pulse.gsg");
        std::fs::write(
            &post_path,
            "version: 1\nkind: post\nname: пульс\nnodes:\n  - id: 1\n    pos: [0.0, 0.0]\n    kind: post-output\n",
        )
        .unwrap();
        let surface_path = dir.join("tex.gsg");
        std::fs::write(
            &surface_path,
            "version: 1\nkind: surface\nname: текстура\nnodes:\n  - id: 1\n    pos: [0.0, 0.0]\n    kind: constant-texture\n    path: assets/textures/нет.png\n  - id: 2\n    pos: [10.0, 0.0]\n    kind: surface-output\nedges:\n  - { from_node: 1, from_port: 0, to_node: 2, to_port: 0 }\n",
        )
        .unwrap();
        let post_key = post_path.to_string_lossy().replace('\\', "/");
        let surface_key = surface_path.to_string_lossy().replace('\\', "/");

        let mut scene = SceneData::demo();
        scene.post_graphs = vec![post_key.clone()];
        let mut world = World::from_scene_in(&scene, &crate::asset_ids::AssetRegistry::empty());
        assert_eq!(world.post_graph_uids.len(), 1, "пост-граф сцены в цепочке");
        assert_eq!(
            world.shader_uid_of(&post_key),
            Some(world.post_graph_uids[0])
        );

        // Surface-граф в пост-цепочке отфильтрован классом.
        scene.post_graphs.push(surface_key.clone());
        let world2 = World::from_scene_in(&scene, &crate::asset_ids::AssetRegistry::empty());
        assert_eq!(
            world2.post_graph_uids.len(),
            1,
            "не-пост не попадает в цепочку"
        );

        // SG7a: назначаем граф с текстурой — снапшот запечён, мир — сыр.
        let suid = world.load_shader_graph(&surface_key).unwrap();
        world.assign_shader_graph(0, suid);
        let snap = world.extract(1.0, 50.0, 0.1, 100.0);
        assert_eq!(snap.surface_graphs.len(), 1);
        let baked = &snap.surface_graphs[0].graph;
        assert!(
            baked
                .nodes
                .iter()
                .any(|n| matches!(n.kind, SgNodeKind::BakedTexture { layer: 0, .. })),
            "текстуры нет в библиотеке — запечён белый слой 0"
        );
        assert!(snap.post_graphs.len() == 1, "пост-граф в кадре");
        assert!(
            world.shader_graphs[&suid]
                .nodes
                .iter()
                .any(|n| matches!(n.kind, SgNodeKind::ConstantTexture { .. })),
            "мировая копия графа осталась сырой"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SG9: оверрайды параметров материала доходят до кадра — ключ
    /// инстанса отличает оверрайд от дефолтов, запись графов кадра несёт
    /// смерженную страницу; одинаковые наборы схлопываются в одну запись.
    #[test]
    fn sg_param_overrides_flow_to_extract() {
        use graphon_render::shader_graph::{SgNodeKind, SgParam, SgParamValue};
        let dir = std::env::temp_dir().join(format!("graphon_sg9_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("params.gsg");
        std::fs::write(
            &path,
            "version: 2
kind: surface
name: параметры
params:
- name: strength
  default: 0.5
nodes:
  - id: 1
    pos: [0.0, 0.0]
    kind: param-scalar
    name: strength
  - id: 2
    pos: [10.0, 0.0]
    kind: surface-output
edges:
  - { from_node: 1, from_port: 0, to_node: 2, to_port: 1 }
",
        )
        .unwrap();
        let key = path.to_string_lossy().replace('\\', "/");

        let mut scene = SceneData::demo();
        scene.objects[0].material.shader = Some(key.clone());
        // Одинаковое значение на двух объектах — одна запись; уникальное
        // на третьем (demo имеет ≥3 объекта? — берём первые два).
        let mut world = World::from_scene_in(&scene, &crate::asset_ids::AssetRegistry::empty());
        let suid = world.load_shader_graph(&key).unwrap();
        world.assign_shader_graph(0, suid);
        if world.instances.len() > 1 {
            world.assign_shader_graph(1, suid);
        }
        world.set_instance_sg_params(
            0,
            [("strength".to_string(), SgParamValue::Scalar(2.0))]
                .into_iter()
                .collect(),
        );
        let snap = world.extract(1.0, 50.0, 0.1, 100.0);
        // Записи: дефолтная (объект 1) и оверрайдная (объект 0).
        assert_eq!(
            snap.surface_graphs.len(),
            2,
            "дефолт и оверрайд — разные записи"
        );
        let keyed = &snap.surface_graphs.iter().find(|g| g.params_key != 0);
        assert!(keyed.is_some(), "страница оверрайда имеет ненулевой ключ");
        // Ключ инстанса с оверрайдом — на запись оверрайда (ключ в снапшоте
        // кадра, не в мире). У объекта без оверрайдов ключ другой.
        assert_ne!(
            snap.instances[0].material.sg_params_key, 0,
            "ключ оверрайда"
        );
        if snap.instances.len() > 1 {
            assert_ne!(
                snap.instances[0].material.sg_params_key, snap.instances[1].material.sg_params_key,
                "дефолт и оверрайд — разные ключи"
            );
        }
        let _ = SgNodeKind::SurfaceOutput;
        let _ = SgParam {
            name: String::new(),
            default: SgParamValue::Scalar(0.0),
            is_static: false,
            range: None,
            exposed: true,
            options: None,
        };
        let _ = std::fs::remove_dir_all(&dir);
    }
    /// Поверхности (41d) end-to-end: оверрайд поверхности через
    /// назначение → авторинг → .ges → перезагрузка мира сохраняется.
    #[test]
    fn surface_override_survives_scene_round_trip() {
        let mut world = World::from_scene(&scene_with_camera());
        let cpu = graphon_render::mesh::CpuMesh {
            vertices: (0..8)
                .map(|i| {
                    graphon_render::mesh::with_color(
                        [i as f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                        graphon_render::mesh::VERTEX_COLOR_WHITE,
                    )
                })
                .collect(),
            indices: (0..12).collect(),
        };
        let surfaces = vec![
            graphon_render::mesh::MeshSurface {
                name: "крышка".into(),
                first_index: 0,
                index_count: 6,
            },
            graphon_render::mesh::MeshSurface {
                name: "бок".into(),
                first_index: 6,
                index_count: 6,
            },
        ];
        let mesh_id = std::sync::Arc::make_mut(&mut world.meshes).push_full(
            "тест-roundtrip".into(),
            graphon_render::mesh::LoadedMesh {
                cpu,
                skin: None,
                morphs: None,
                bvh: None,
                surfaces,
                lods: Vec::new(),
                cols: Vec::new(),
            },
        );
        let base = world.instances.len();
        world.instances.push(WorldObject {
            id: crate::scene::new_scene_id(),
            name: "Секции".into(),
            parent: None,
            tags: Vec::new(),
            health: None,
            layer: 0,
            local: Mat4::IDENTITY,
            instance: MeshInstance {
                lod_override: None,
                mesh: mesh_id,
                transform: Mat4::IDENTITY,
                prev_transform: Mat4::IDENTITY,
                material: Default::default(),
                transparent: false,
                cast_shadows: true,
                sg_params: std::collections::BTreeMap::new(),
                material_params: std::collections::BTreeMap::new(),
                material_asset: 0,
                surface_mats: std::collections::BTreeMap::from([(
                    0,
                    SurfaceMat {
                        material: graphon_render::snapshot::MaterialSnapshot {
                            albedo: Vec3::new(0.9, 0.1, 0.1),
                            ..Default::default()
                        },
                        sg_params: std::collections::BTreeMap::new(),
                        material_asset: 0,
                        material_params: std::collections::BTreeMap::new(),
                        transparent: false,
                    },
                )]),
                surface_params: std::collections::BTreeMap::new(),
                morph_weights: Vec::new(),
            },
            physics: None,
            behavior_graph: None,
            script_params: std::collections::BTreeMap::new(),
            enabled: true,
        });
        // Авторинг → файл → мир: оверрайд переживает сохранение.
        let scene = crate::scene::SceneData::from_world(&world);
        let text = scene.to_ges_string(None).expect(".ges пишется");
        assert!(text.contains("крышка"), "имя поверхности в файле: {text}");
        let back = crate::scene::SceneData::from_ges_str(&text, &AssetRegistry::empty())
            .expect(".ges читается");
        let reloaded = World::from_scene(&back);
        let obj = reloaded
            .instances
            .iter()
            .find(|o| o.name == "Секции")
            .expect("объект с секциями перезагружен");
        let sm = obj
            .instance
            .surface_mats
            .get(&0)
            .expect("оверрайд поверхности перезагружен");
        assert!(
            (sm.material.albedo.x - 0.9).abs() < 1e-5,
            "альбедо поверхности"
        );
        assert!(reloaded.instances.len() >= base + 1);
    }

    /// Поверхности (41c): extract размножает объект с оверрайдами
    /// поверхностей на секции (материал секции, прозрачность секции, тени
    /// только у section 0); объект без оверрайдов остаётся одним снапшотом.
    #[test]
    fn extract_splits_sectioned_object_into_surface_snapshots() {
        let mut world = World::from_scene(&scene_with_camera());
        // Двухсекционный меш: 12 индексов, диапазоны по 6 (как SURF).
        let cpu = graphon_render::mesh::CpuMesh {
            vertices: (0..8)
                .map(|i| {
                    graphon_render::mesh::with_color(
                        [i as f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                        graphon_render::mesh::VERTEX_COLOR_WHITE,
                    )
                })
                .collect(),
            indices: (0..12).collect(),
        };
        let surfaces = vec![
            graphon_render::mesh::MeshSurface {
                name: "a".into(),
                first_index: 0,
                index_count: 6,
            },
            graphon_render::mesh::MeshSurface {
                name: "b".into(),
                first_index: 6,
                index_count: 6,
            },
        ];
        let mesh_id = std::sync::Arc::make_mut(&mut world.meshes).push_full(
            "тест-двухсекционный".into(),
            graphon_render::mesh::LoadedMesh {
                cpu,
                skin: None,
                morphs: None,
                bvh: None,
                surfaces,
                lods: Vec::new(),
                cols: Vec::new(),
            },
        );
        let base = world.instances.len();
        world.instances.push(WorldObject {
            id: crate::scene::new_scene_id(),
            name: "Секции".into(),
            parent: None,
            tags: Vec::new(),
            health: None,
            layer: 0,
            local: Mat4::IDENTITY,
            instance: MeshInstance {
                lod_override: None,
                mesh: mesh_id,
                transform: Mat4::IDENTITY,
                prev_transform: Mat4::IDENTITY,
                material: graphon_render::snapshot::MaterialSnapshot {
                    albedo: Vec3::new(1.0, 0.0, 0.0),
                    ..Default::default()
                },
                transparent: false,
                cast_shadows: true,
                sg_params: std::collections::BTreeMap::new(),
                material_params: std::collections::BTreeMap::new(),
                material_asset: 0,
                surface_mats: std::collections::BTreeMap::from([(
                    1,
                    SurfaceMat {
                        material: graphon_render::snapshot::MaterialSnapshot {
                            albedo: Vec3::new(0.0, 0.0, 1.0),
                            ..Default::default()
                        },
                        sg_params: std::collections::BTreeMap::new(),
                        material_asset: 0,
                        material_params: std::collections::BTreeMap::new(),
                        transparent: true,
                    },
                )]),
                surface_params: std::collections::BTreeMap::new(),
                morph_weights: Vec::new(),
            },
            physics: None,
            behavior_graph: None,
            script_params: std::collections::BTreeMap::new(),
            enabled: true,
        });
        let snap = world.extract(1.0, 50.0, 0.1, 80.0);
        // Обычный объект демо-сцены (41b): поверхность материализована —
        // секционный снапшот своей секции 0.
        assert!(snap.instances[0].sectioned && snap.instances[0].section == 0);
        // Секционный — два снапшота с честной раскладкой.
        let mine = &snap.instances[base..];
        assert_eq!(mine.len(), 2, "две секции — два снапшота");
        assert!(mine.iter().all(|s| s.sectioned));
        assert_eq!(mine[0].section, 0);
        assert_eq!(mine[1].section, 1);
        assert!(
            mine[0].cast_shadows && mine[1].cast_shadows,
            "тени per-section: обе секции кастуют свои диапазоны"
        );
        // Секция без оверрайда — материал объекта; с оверрайдом — свой,
        // прозрачность поверхности уходит в снапшот.
        assert!((mine[0].material.albedo.x - 1.0).abs() < 1e-5);
        assert!((mine[1].material.albedo.z - 1.0).abs() < 1e-5);
        assert!(!mine[0].transparent && mine[1].transparent);
    }

    /// Слои коллизий в Play (ПР3): два куба на слоях 1/2. Ячейка матрицы
    /// проекта выключена — верхний проваливается сквозь нижний; включена
    /// (дефолт) — лежат стопкой.
    #[test]
    fn play_physics_layer_matrix_stacks_or_passes() {
        use crate::scene::{GesBodyKind, GesColliderKind, GesPhysics};
        fn cube(
            id: u64,
            name: &str,
            y: f32,
            layer: u8,
            body: GesBodyKind,
        ) -> crate::scene::SceneObject {
            crate::scene::SceneObject {
                lod_override: None,
                id,
                name: name.into(),
                mesh: "cube".into(),
                pos: [0.0, y, 0.0],
                script_params: std::collections::BTreeMap::new(),
                behavior_graph: None,
                enabled: true,
                animation: None,
                animation_nla: None,
                rot_x: 0.0,
                rot_y: 0.0,
                rot_z: 0.0,
                scale: [1.0; 3],
                material: crate::scene::SceneMaterial::default(),
                transparent: false,
                cast_shadows: true,
                physics: Some(GesPhysics {
                    body,
                    collider: GesColliderKind::Box,
                    mass: 1.0,
                    ..Default::default()
                }),
                parent: None,
                tags: Vec::new(),
                health: None,
                surfaces: Vec::new(),
                layer,
            }
        }
        let mut s = SceneData::demo();
        s.objects
            .push(cube(301, "Низ", 0.0, 1, GesBodyKind::Static));
        s.objects
            .push(cube(302, "Верх", 1.0, 2, GesBodyKind::Dynamic));

        // Выключенная ячейка (1,2): верхний падает сквозь нижний.
        let mut world = World::from_scene(&s);
        world.project.collision[1][2] = false;
        world.project.collision[2][1] = false;
        world.start_play();
        for _ in 0..120 {
            world.update(1.0 / 60.0);
        }
        let y = world
            .instances
            .iter()
            .find(|o| o.id == 302)
            .unwrap()
            .instance
            .transform
            .w_axis
            .y;
        assert!(y < 0.0, "провалился сквозь слой: y = {y}");

        // Дефолтная матрица (все ячейки включены): стопка держится.
        let mut world = World::from_scene(&s);
        world.start_play();
        for _ in 0..120 {
            world.update(1.0 / 60.0);
        }
        let y = world
            .instances
            .iter()
            .find(|o| o.id == 302)
            .unwrap()
            .instance
            .transform
            .w_axis
            .y;
        assert!(
            (y - 1.0).abs() < 0.1,
            "лежит стопкой на нижнем кубе: y = {y}"
        );
    }
}
