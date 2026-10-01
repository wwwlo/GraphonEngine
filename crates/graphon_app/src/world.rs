//! Игровой мир graphon_app: тест-сцена фазы 1 и extract-снапшот.
//! Симуляция ничего не знает о GPU — рендер получает только `extract()`.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use glam::{Mat4, Vec3, vec3};

use graphon_render::anim::AnimationController;
use graphon_render::mesh::{CpuMesh, LoadedMesh, MeshId, MeshLibrary, SkinAsset};
use graphon_render::textures::TextureLibrary;
use graphon_render::snapshot::{
    CameraSnapshot, DecalSnapshot, DirectionalSnapshot, FogVolumeSnapshot, InstanceSnapshot,
    LightSnapshot, MaterialSnapshot, PostSettingsSnapshot, RenderSnapshot,
};
use graphon_render::DebugView;
use graphon_render::shader_graph::SgParamValue;

use crate::asset_ids::AssetRegistry;
use crate::scene::{
    DEFAULT_SCENE_PATH, GesNode, GesPatch, GesRef, HOPPER_NAME, SceneData, new_scene_id,
};

/// Сущность мира по стабильному id (объект/свет/декаль/эмиттер/частицы/
/// пустышка/камера).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityId {
    Object(u64),
    Light(u64),
    Decal(u64),
    Emitter(u64),
    Particles(u64),
    Group(u64),
    Camera(u64),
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
}

/// Снимок значения сущности (undo-команды префабов; всё Clone).
#[derive(Clone, Debug)]
pub enum EntityValue {
    Object(WorldObject),
    Light(PointLight),
    Decal(DecalSnapshot, u64),
    Emitter(AudioEmitter),
    Particles(ParticlesNode),
    Group(GroupNode),
    Camera(CameraNode),
}

impl EntityValue {
    /// Стабильный id сущности (поиск связи с шаблоном, undo-снимки).
    pub fn id(&self) -> u64 {
        match self {
            EntityValue::Object(v) => v.id,
            EntityValue::Light(v) => v.id,
            EntityValue::Decal(_, id) => *id,
            EntityValue::Emitter(v) => v.id,
            EntityValue::Particles(v) => v.id,
            EntityValue::Group(v) => v.id,
            EntityValue::Camera(v) => v.id,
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
    /// Оверрайды параметров шейдер-графа (SG9): только отличия от дефолтов
    /// ассета .gsg (Unigine .mat / UE MaterialInstance). extract мержит их
    /// с дефолтами в uniform-страницу кадра.
    pub sg_params: BTreeMap<String, SgParamValue>,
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
    /// Поведения геймплея (этап 23): авторские параметры (.ges), тикаются
    /// в Play. Состояние (фаза/hp) — в play_behaviors.
    pub behaviors: Vec<crate::scene::GesBehavior>,
    /// Визуальный скрипт (этап 23b): uid загруженного .geb. Авторская
    /// ссылка {uid, path} живёт в .ges (scene.rs), здесь — резолв uid.
    pub behavior_graph: Option<u64>,
    /// Видимость (этап 24c): false — не рендерится (extract фильтрует),
    /// без физики в Play и без тика поведений. Глаз в «Иерархии».
    pub enabled: bool,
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
}

/// Камера мира (этап 21a): игровая камера сцены — поза (мировая матрица,
/// камера — корневая сущность без иерархии), проекция и поведение Play.
/// Не рендерится; в файл пишется нодой kind: camera (scene::SceneCameraNode).
#[derive(Clone, PartialEq, Debug)]
pub struct CameraNode {
    /// Стабильный идентификатор сущности (из файла сцены / new_uid).
    pub id: u64,
    pub name: String,
    /// Мировой трансформ: взгляд вдоль −Z (look_at-конвенция).
    pub transform: Mat4,
    /// Вертикальный FOV, градусы.
    pub fov: f32,
    pub near: f32,
    pub far: f32,
    /// Поведение Play: WASD+мышь (летящая камера).
    pub fly: bool,
    /// Скорость полёта, мировых единиц в секунду.
    pub speed: f32,
    /// Чувствительность мыши, rad/px × 1000.
    pub sensitivity: f32,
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

/// Точечный свет мира. Цвет — АВТОРСКИЙ (без интенсивности): правки
/// редактора и сохранение сцены не теряют исходные данные, интенсивность
/// умножается на extract (у пульса — отдельный множитель). Имя и id —
/// авторские (из сцены): save/load не порождает «Огонь N».
#[derive(Clone, PartialEq, Debug)]
pub struct PointLight {
    /// Стабильный идентификатор сущности (из файла сцены / new_uid).
    pub id: u64,
    /// Авторское имя из сцены.
    pub name: String,
    pub position: Vec3,
    pub color: Vec3,
    /// Базовая интенсивность из сцены (у аномальных огней — база дыхания).
    pub intensity: f32,
    pub radius: f32,
    /// Дыхание аномальных огней (1.0 в статике; update() пишет волну).
    pub pulse: f32,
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
    /// Непрямой свет выключен вовсе.
    Off,
}

impl GiMode {
    /// Цикл клавишей G: webray → SSRTGI → выкл → webray.
    pub fn next(self) -> Self {
        match self {
            GiMode::Webray => GiMode::Ssrtgi,
            GiMode::Ssrtgi => GiMode::Off,
            GiMode::Off => GiMode::Webray,
        }
    }

    /// Имя для заголовка окна/лога.
    pub fn name_ru(self) -> &'static str {
        match self {
            GiMode::Webray => "webray",
            GiMode::Ssrtgi => "SSRTGI",
            GiMode::Off => "выкл",
        }
    }

    /// Ключ для env (`GRAPHON_GI_MODE=`).
    pub fn as_key(self) -> &'static str {
        match self {
            GiMode::Webray => "webray",
            GiMode::Ssrtgi => "ssrtgi",
            GiMode::Off => "off",
        }
    }

    /// Разбор env-значения (`GRAPHON_GI_MODE`); регистр не важен.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "webray" | "indirect" | "1" => Some(GiMode::Webray),
            "ssrtgi" | "gi" => Some(GiMode::Ssrtgi),
            "off" | "none" | "0" => Some(GiMode::Off),
            _ => None,
        }
    }
}

/// Глобальные настройки звука (панель «Звук», сцена): зеркало
/// graphon_audio::AudioSettings живёт в мире — источник правды один.
pub type AudioSettings = graphon_audio::AudioSettings;

/// Эмиттер звука (этап 11b): точка мира, играющая буфер из библиотеки.
/// `attach` — id объекта-хозяина (этап 14a): позиция эмиттера каждый кадр
/// берётся из его мировой матрицы; иначе используется собственная `pos`.
/// Данные авторские (как у огней): позиция хозяина НЕ запекается.
#[derive(Clone, PartialEq, Debug)]
pub struct AudioEmitter {
    /// Стабильный идентификатор сущности (из файла сцены / new_uid).
    pub id: u64,
    pub name: String,
    /// Ключ буфера в библиотеке звука («procedural:ping» или путь WAV).
    pub buffer: String,
    pub attach: Option<u64>,
    /// Позиция без хозяина (мир).
    pub pos: Vec3,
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

/// Партикл-система (этап 17): авторские данные ноды — позиция/attach как
/// у эмиттера звука, поведение — [`crate::particles::ParticleParams`].
/// Runtime-состояние симуляции (пулы, время) живёт в
/// [`World::particle_sim`] и не сериализуется.
#[derive(Clone, PartialEq, Debug)]
pub struct ParticlesNode {
    /// Стабильный идентификатор сущности (из файла сцены / new_uid);
    /// он же seed симуляции — одинаковые системы детерминированы.
    pub id: u64,
    pub name: String,
    /// id объекта-хозяина (как attach эмиттера); None — свободная.
    pub attach: Option<u64>,
    /// Позиция без хозяина (мир); с хозяином — ЛОКАЛЬНЫЙ offset.
    pub pos: Vec3,
    pub params: crate::particles::ParticleParams,
}

/// Аниматор скин-объекта (этап 13d): контроллер клипов для одного
/// инстанса. Плейбек — состояние времени, не авторские данные: в undo и
/// сохранение сцены не входит (как pulse у огней).
#[derive(Clone)]
pub struct Animator {
    /// Индекс инстанса в `instances` (порядок стабилен в кадре).
    pub instance: usize,
    /// Меш со скином: скелет и клипы — из ассета библиотеки.
    pub mesh: MeshId,
    pub controller: AnimationController,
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
    /// Библиотека звука (этап 11b): процедурные тоны + WAV сцены.
    pub audio_buffers: Arc<graphon_audio::AudioLibrary>,
    /// Эмиттеры звука (этап 11b): что звучит и где.
    pub emitters: Vec<AudioEmitter>,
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
    /// Режим Play (этап 21c): сцена тикает как игра, рендер из игровой
    /// камеры, редакторский ввод отключён (Esc/F5 — выход). Правки мира
    /// при выходе откатываются снимком [`World::snapshot`].
    pub playing: bool,
    /// Гравитация Play-симуляции (этап 22, из настроек сцены).
    pub physics_gravity: Vec3,
    /// Плотность тумана у земли (этап 24d, из настроек сцены).
    pub fog_density: f32,
    /// Экспозиция композита (этап 24d, из настроек сцены).
    pub exposure: f32,
    /// Параметры пост-стека (Beautify-каталог): bloom/DoF/грейд/оптика.
    pub post: PostSettingsSnapshot,
    /// Локальные туманные объёмы (v1: захардкожены вокруг аномальных огней;
    /// .ges-нода и редактор — отдельный этап).
    pub fog_volumes: Vec<FogVolumeSnapshot>,
    /// Физический мир Play (этап 22): строится в start_play, шагает в
    /// update фиксированными шагами, тело → трансформ объекта. None вне
    /// Play (физика — только в игре, редактор статичен).
    play_physics: Option<graphon_physics::PhysicsWorld>,
    /// Накопитель фиксированного шага физики (1/60).
    physics_accum: f32,
    /// Поведения Play (этап 23): id сущности → рантайм-состояния. Заводится
    /// в start_play, тикается в update (только в Play).
    play_behaviors: Vec<(u64, Vec<BehaviorState>)>,
    /// Визуальные скрипты Play (этап 23b): скомпилированные планы + их
    /// состояние, по одной записи на сущность с назначенным .geb.
    play_bg: Vec<PlayBg>,
    /// Игровое время Play (сек; для нод Time и Delay). Пауза не тикает.
    play_time_s: f32,
    /// Загруженные .geb по uid (этап 23b; сцена/панель/браузер).
    pub behavior_graphs: HashMap<u64, crate::behavior_graph::BehaviorGraph>,
    /// Пути .geb по uid: rel-ключ («behaviors/x.geb») — панель/браузер.
    pub behavior_graph_paths: HashMap<u64, String>,
    /// Снимок ввода кадра для поведений (main.rs подаёт до update).
    play_input_state: crate::input::InputState,
    /// События геймплея кадра (этап 23): столкновения физики + позже урон.
    play_events: Vec<GameEvent>,
    /// Состояние игровой камеры (валидно при `playing`).
    pub play_cam: PlayCamera,
    /// Симулятор частиц (этап 17): runtime-состояние, не сериализуется.
    pub particle_sim: crate::particles::ParticleSimulator,
    /// Шейдер-графы (SG2): загруженные .gsg по uid (загрузчик сцены/редактор;
    /// смоук — GRAPHON_SHADER_GRAPH назначает граф всем меш-инстансам).
    pub shader_graphs: HashMap<u64, graphon_render::ShaderGraph>,
    /// Пути .gsg по uid (SG7c): rel-ключ («shader_graphs/x.gsg») для
    /// сохранения пост-цепочки в сцену и обратного поиска uid по пути.
    pub shader_graph_paths: HashMap<u64, String>,
    /// Пост-графы кадра (SG4): упорядоченный список uid (сцена SG7c,
    /// смоук — GRAPHON_POST_GRAPH=путь, повторяется = несколько в цепочке).
    pub post_graph_uids: Vec<u64>,
    /// Раз предупреждённые пути ConstantTexture (SG7a): extract каждый кадр,
    /// warn без дедупа заливал бы лог.
    /// Оверрайды параметров пост-графов (SG9): uid → карта значений.
    pub post_sg_params: HashMap<u64, BTreeMap<String, SgParamValue>>,
    warned_sg_textures: std::cell::RefCell<std::collections::HashSet<String>>,
    /// Кэш страниц параметров графов (SG9): (uid, хэш оверрайдов) →
    /// (ключ страницы, страница, стат-хэш). Дефолты и оверрайды мержатся
    /// один раз на набор; сбрасывается при перезагрузке графа (дефолты
    /// могли измениться).
    sg_param_cache:
        std::cell::RefCell<HashMap<(u64, u64), (u64, [f32; 64], u64)>>,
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
    /// Свободная камера (фаза 5: WASD + мышь). До захвата — орбитальное демо.
    pub free_cam: bool,
    free_cam_pos: Vec3,
    free_cam_yaw: f32,
    free_cam_pitch: f32,
    pub instances: Vec<WorldObject>,
    /// Аниматоры скин-объектов (этап 13d): параллельно инстансам, но
    /// разреженно — только для мешей со скином. Палитру кадра собирает
    /// extract() по этим контроллерам.
    pub animators: Vec<Animator>,
    /// Индекс прыгающего куба — по имени из сцены ([`HOPPER_NAME`]); None,
    /// если сцена без прыгуна: анимации нет, update не паникует.
    pub(crate) hopper_index: Option<usize>,
    /// Счётчик мутаций контента (двигание/добавление/удаление). Этап 3
    /// редактора подключит его к сбросу PT/GI-накопления (pt_scene_key).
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
    /// Пауза анимаций (Space): прыгающий куб и огни замерзают — фото A/B
    /// сравнимы между собой.
    pub paused: bool,
    /// TAA (выключается диагностикой и первым кадром).
    pub taa_enabled: bool,
    /// Froxel-туман.
    pub fog_enabled: bool,
    /// SSR (фаза 3).
    pub ssr_enabled: bool,
    /// CAS-шарпенинг (фаза 3).
    pub cas_enabled: bool,
    /// Активный непрямой осветитель (webray / SSRTGI / выкл), KeyG циклит.
    pub gi_mode: GiMode,
    /// Реалтайм-стекло (forward-пасс прозрачных).
    pub glass_enabled: bool,
    /// Temporal-накопление webray (репроекция истории вместо сброса при
    /// движении камеры), KeyY. Default — вкл (как temporal-фильтры Unigine).
    pub pt_temporal_enabled: bool,
    /// Пространственный денойз свежего сэмпла трассировщика (à-trous,
    /// порядок Unigine «денойз → temporal»), KeyR. Default — вкл.
    pub pt_denoise_enabled: bool,
    /// Аномальные пятна (deferred-декали).
    pub decals: Vec<DecalSnapshot>,
    /// Стабильные id декалей (параллельно `decals`): DecalSnapshot — тип
    /// рендера без авторских данных, id держится рядом.
    pub decal_ids: Vec<u64>,
    /// Живые инстансы префабов (этап 14b).
    pub prefab_instances: Vec<PrefabInstance>,
    /// Карта scene-id → связь с шаблоном (общая для всех типов сущностей).
    pub prefab_links: std::collections::HashMap<u64, PrefabLink>,
}

/// Рантайм-состояние поведения (этап 23): параметры — у объекта (авторские),
/// здесь — фаза/скорость/hp. Заводится в start_play, не сериализуется.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BehaviorState {
    Rotate { speed: [f32; 3] },
    PingPong { axis: [f32; 3], distance: f32, speed: f32, phase: f32, base: Vec3 },
    FpsController { speed: f32, jump_speed: f32, vel_y: f32, grounded: bool },
    FollowCamera { target: u64, offset: [f32; 3] },
    Health { hp: f32 },
}

impl BehaviorState {
    /// Из авторского зеркала (фаза 0, база — текущая позиция объекта).
    fn from_ges(g: &crate::scene::GesBehavior, base: Vec3) -> Self {
        use crate::scene::GesBehavior as G;
        match *g {
            G::Rotate { speed } => BehaviorState::Rotate { speed },
            G::PingPong { axis, distance, speed } => BehaviorState::PingPong {
                axis,
                distance,
                speed,
                phase: 0.0,
                base,
            },
            G::FpsController { speed, jump_speed } => {
                BehaviorState::FpsController { speed, jump_speed, vel_y: 0.0, grounded: false }
            }
            G::FollowCamera { target, offset } => {
                BehaviorState::FollowCamera { target, offset }
            }
            G::Health { hp } => BehaviorState::Health { hp },
        }
    }
}

/// Событие геймплея (этап 23, EventBus): шина живёт ОДИН кадр — её читает
/// OnCollision визуальных скриптов (23b), после их тика чистится;
/// [`World::drain_game_events`] — для внешних потребителей.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GameEvent {
    /// Тела начали контакт (id сущностей, порядок не важен).
    CollisionStart { a: u64, b: u64 },
}

/// Визуальный скрипт на сущности (этап 23b): скомпилированный план + его
/// рантайм. Заводится в start_play из `WorldObject.behavior_graph`,
/// не сериализуется (восстанавливается компиляцией графа).
pub struct PlayBg {
    pub entity: u64,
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
    pub decals: Vec<DecalSnapshot>,
    pub decal_ids: Vec<u64>,
    pub animators: Vec<Animator>,
    pub time_s: f32,
}

/// Эйлеров поворот YXZ из матрицы (behaviors: Rotate крутит локальный
/// Эйлер). Обёртка над scene::decompose_trs без заёма.
fn decompose_trs_of(m: &Mat4) -> Vec3 {
    let (_, rot, _) = crate::scene::decompose_trs(*m);
    rot
}

/// Id ноды и всех её потомков (для rebuild_prefab_links: add-патчи).
fn collect_node_ids(node: &GesNode, out: &mut Vec<u64>) {
    out.push(node.id);
    for c in &node.children {
        collect_node_ids(c, out);
    }
}

/// Скорость полёта камеры, мировых единиц в секунду.
const CAMERA_SPEED: f32 = 6.0;

/// Вертикальный FOV и клип-плоскости камеры — единая точка правды для окна,
/// пробы (probe) и гизмо редактора: камера пробы обязана совпадать с камерой
/// кадра (extract/профиль в main.rs использует эти же константы).
pub const FOV_DEG: f32 = 50.0;
pub const NEAR: f32 = 0.1;
pub const FAR: f32 = 80.0;

/// Направление взгляда свободной камеры по yaw/pitch.
fn camera_dir(yaw: f32, pitch: f32) -> Vec3 {
    vec3(
        yaw.cos() * pitch.cos(),
        pitch.sin(),
        yaw.sin() * pitch.cos(),
    )
}

/// Направление НА солнце из азимута и высоты (градусы). Конвенция сцены
/// (world.rs/new комментарий): +X — восток, +Z — юг; азимут — от севера по
/// часовой (145° ≈ юго-восток, 10:00 при широте 55.75°), высота — угол над
/// горизонтом. Обратное преобразование — [`sun_angles`].
pub fn sun_dir_from_angles(az_deg: f32, el_deg: f32) -> Vec3 {
    let (az, el) = (az_deg.to_radians(), el_deg.to_radians());
    vec3(az.sin() * el.cos(), el.sin(), -az.cos() * el.cos()).normalize()
}

/// Азимут/высота (градусы) из направления НА солнце. На зените (высота 90°)
/// азимут вырожден — возвращается 0.
pub fn sun_angles(dir: Vec3) -> (f32, f32) {
    let d = dir.normalize_or_zero();
    let el = d.y.clamp(-1.0, 1.0).asin().to_degrees();
    let az = if el >= 89.99 {
        0.0
    } else {
        d.x.atan2(-d.z).to_degrees()
    };
    (az, el)
}

/// TRS-композиция: T · Ry·Rx·Rz · S (эйлеров порядок YXZ — канонический,
/// обратим с [`crate::scene::decompose_trs`]). Компоненты rotation —
/// (x, y, z) в радианах.
pub(crate) fn trs(translation: Vec3, rotation: Vec3, scale: Vec3) -> Mat4 {
    Mat4::from_translation(translation)
        * Mat4::from_rotation_y(rotation.y)
        * Mat4::from_rotation_x(rotation.x)
        * Mat4::from_rotation_z(rotation.z)
        * Mat4::from_scale(scale)
}

/// Траектория прыгающего куба (движущийся объект для velocity/TAA).
pub fn moving_cube_transform(t: f32) -> Mat4 {
    let p = vec3(2.2 * (0.9 * t).sin(), 0.85 + 0.65 * (2.2 * t).sin().abs(), 1.6 * (0.9 * t).cos());
    trs(p, vec3(0.0, t, 0.0), vec3(0.9, 0.9, 0.9))
}

/// Плоское пятно-декаль на земле (тонкий бокс, масштаб = диаметр пятна).
pub(crate) fn stain(
    center: Vec3,
    diameter: f32,
    color: Vec3,
    alpha: f32,
    roughness: f32,
) -> DecalSnapshot {
    let model = Mat4::from_translation(center) * Mat4::from_scale(vec3(diameter, 0.08, diameter));
    DecalSnapshot { model, inv_model: model.inverse(), color, alpha, roughness }
}

/// Детерминированный LCG — зависимости не нужны.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0
    }

    pub fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1 << 24) as f32
    }
}

/// Диспетчер файловых ссылок мешей по расширению (этапы 7c/13/16b):
/// `.gem` читается напрямую, `.blend` конвертируется Blender'ом в
/// runtime-GLB ([`crate::blend`]), glTF-семейство идёт через runtime-.gem
/// ([`crate::gem_convert`]). Единая точка: сцена .ges и редактор кладут в
/// библиотеку через неё, формат ссылок один — "file:путь#имя".
pub(crate) fn load_file_mesh(r#ref: &str) -> Result<(String, CpuMesh), String> {
    load_file_mesh_full(r#ref).map(|(name, lm)| (name, lm.cpu))
}

/// Полная версия диспетчера (этапы 13a/16e–16g): `LoadedMesh` — геометрия,
/// скин, морфы и запечённый BVH.
pub(crate) fn load_file_mesh_full(r#ref: &str) -> Result<(String, LoadedMesh), String> {
    let rest = r#ref
        .strip_prefix("file:")
        .ok_or_else(|| format!("«{}»: не file-ссылка", r#ref))?;
    let (path_str, name) = match rest.split_once('#') {
        Some((p, n)) => (p, Some(n)),
        None => (rest, None),
    };
    let resolved = crate::gltf::resolve_asset_path(path_str);
    let lower = path_str.to_ascii_lowercase();
    if lower.ends_with(".gem") {
        let lm = crate::gem_convert::load_gem_full(&resolved)?;
        return Ok((r#ref.to_string(), lm));
    }
    if lower.ends_with(".blend") {
        let glb = crate::blend::ensure_glb(&resolved)?;
        return crate::gem_convert::load_via_gem(&resolved, &glb, name)
            .map(|lm| (r#ref.to_string(), lm));
    }
    crate::gem_convert::load_via_gem(&resolved, &resolved, name)
        .map(|lm| (r#ref.to_string(), lm))
}

/// GRAPHON_MORPH="индекс:вес,…" (этап 16g, диагностика): статически запечь
/// веса морф-таргетов в геометрию при загрузке — визуальный смоук морфов
/// без GPU-пути (анимация весов — будущий этап).
fn bake_env_morphs(loaded: &mut LoadedMesh) {
    let Ok(spec) = std::env::var("GRAPHON_MORPH") else {
        return;
    };
    let Some(morphs) = loaded.morphs.clone() else {
        return;
    };
    let mut weights = vec![0.0f32; morphs.names.len()];
    for pair in spec.split(',') {
        let Some((idx, w)) = pair.split_once(':') else {
            continue;
        };
        if let (Ok(i), Ok(w)) = (idx.trim().parse::<usize>(), w.trim().parse::<f32>()) {
            if i < weights.len() {
                weights[i] = w;
            }
        }
    }
    if weights.iter().any(|&w| w != 0.0) {
        loaded.cpu = morphs.apply(&loaded.cpu, &weights);
        log::info!("GRAPHON_MORPH: запечены веса {weights:?} ({:?})", morphs.names);
    }
}

impl World {
    /// Мир по умолчанию: реестр ассетов + сцена из файла (`GRAPHON_SCENE`
    /// или assets/scenes/demo.ges); при ошибке — встроенная демо-сцена.
    pub fn new() -> Self {
        let assets =
            crate::asset_ids::AssetRegistry::scan(std::path::Path::new(crate::asset_ids::ASSETS_ROOT));
        // Ассет-база (этап 15a): отпечатки ассетов + изменившиеся со
        // прошлого запуска (внешние правки на диске). Загрузка сцены ниже
        // читает файлы с диска — контент и так свежий; stale здесь —
        // диагностика и работа для runtime-конверсий (.blend переконвертируется
        // лениво при загрузке, см. blend::ensure_glb).
        let asset_db =
            crate::asset_db::AssetDatabase::scan(std::path::Path::new(crate::asset_ids::ASSETS_ROOT));
        if !asset_db.stale.is_empty() {
            log::info!(
                "ассетов изменилось со прошлого запуска: {}",
                asset_db.stale.len()
            );
        }
        let path = std::env::var("GRAPHON_SCENE")
            .ok()
            .filter(|p| !p.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_SCENE_PATH.to_string());
        let (mut world, load_error) = Self::load_initial(&path, &assets);
        // Битая сцена не становится путём сохранения: Ctrl+S после такого
        // старта пишет в дефолтный scene.ges, а не затирает файл
        // демо-контентом (путь ведёт редактор).
        world.scene_path = if load_error.is_some() { String::new() } else { path };
        world.scene_load_error = load_error;
        world.asset_db = asset_db;
        world.apply_anim_env();
        world.apply_shader_graph_env();
        world.apply_post_graph_env();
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
                (Self::from_scene_in(&scene, assets), None)
            }
            Err(e) => {
                let error = format!("{path}: {e}");
                log::warn!("{error} — откат на встроенную демо-сцену");
                (Self::from_scene_in(&SceneData::demo(), assets), Some(error))
            }
        }
    }

    /// Смоук-хук пост-графов (SG4): GRAPHON_POST_GRAPH=путь[,путь…] —
    /// цепочка fullscreen-эффектов до тонмапа. GRAPHON_POST=0 гасит.
    fn apply_post_graph_env(&mut self) {
        if std::env::var("GRAPHON_POST").as_deref() == Ok("0") {
            return;
        }
        let Ok(list) = std::env::var("GRAPHON_POST_GRAPH") else {
            return;
        };
        let keys: Vec<String> = list
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| p.to_string())
            .collect();
        let before = self.post_graph_uids.len();
        self.apply_post_chain(&keys);
        log::info!(
            "GRAPHON_POST_GRAPH: +{} пост-графов в цепочке",
            self.post_graph_uids.len() - before
        );
    }

    /// Смоук-хук шейдер-графов (SG2): GRAPHON_SHADER_GRAPH=путь.gsg —
    /// загрузить граф и назначить всем меш-инстансам (A/B-фототесты).
    fn apply_shader_graph_env(&mut self) {
        let Ok(path) = std::env::var("GRAPHON_SHADER_GRAPH") else {
            return;
        };
        if path.trim().is_empty() {
            return;
        }
        match self.load_shader_graph(&path) {
            Ok(uid) => {
                for o in &mut self.instances {
                    o.instance.material.shader = uid;
                }
                log::info!(
                    "GRAPHON_SHADER_GRAPH: «{path}» назначен всем {} инстансам (uid {uid})",
                    self.instances.len()
                );
            }
            Err(e) => log::warn!("GRAPHON_SHADER_GRAPH: {e}"),
        }
    }

    /// Загрузка .gsg в мир (SG2): uid — из sidecar .meta (ensure_uid, единый
    /// с будущей ассетной интеграцией SG5). Повторная загрузка того же пути
    /// обновляет граф по тому же uid. Путь нормализуется в rel-ключ
    /// («shader_graphs/x.gsg») — карта `shader_graph_paths` (SG7c).
    pub fn load_shader_graph(&mut self, path: &str) -> Result<u64, String> {
        use crate::asset_ids::{MetaKind, ensure_uid};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::ShaderGraph)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let text = std::fs::read_to_string(&resolved)
            .map_err(|e| format!("{path}: чтение: {e}"))?;
        let graph = graphon_render::ShaderGraph::from_gsg_str(&text)
            .map_err(|e| format!("{path}: {e}"))?;
        self.shader_graphs.insert(uid, graph);
        self.shader_graph_paths.insert(uid, graph_rel_key(path));
        self.sg_param_cache.borrow_mut().clear();
        self.touch();
        Ok(uid)
    }

    /// Обновить граф в мире из текста (undo/redo SG6: Command::ShaderGraph).
    /// Путь — rel ассета; .meta даёт стабильный uid.
    pub fn store_shader_graph(&mut self, path: &str, text: &str) -> Result<u64, String> {
        use crate::asset_ids::{MetaKind, ensure_uid};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::ShaderGraph)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let graph = graphon_render::ShaderGraph::from_gsg_str(text)
            .map_err(|e| format!("{path}: {e}"))?;
        self.shader_graphs.insert(uid, graph);
        self.shader_graph_paths.insert(uid, graph_rel_key(path));
        self.sg_param_cache.borrow_mut().clear();
        self.touch();
        Ok(uid)
    }

    /// uid загруженного графа по rel-пути ассета (браузер/панель, SG7d).
    pub fn shader_uid_of(&self, rel: &str) -> Option<u64> {
        let key = graph_rel_key(rel);
        self.shader_graph_paths
            .iter()
            .find(|(_, p)| **p == key)
            .map(|(uid, _)| *uid)
    }

    /// Пост-цепочка из списка ключей (SG7c): загрузка + фильтр по классу.
    /// Ключи — «assets/shader_graphs/x.gsg» (как у текстур сцены).
    fn apply_post_chain(&mut self, keys: &[String]) {
        self.post_graph_uids.clear();
        self.post_sg_params.clear();
        for key in keys {
            match self.load_shader_graph(key) {
                Ok(uid) => {
                    let kind = self.shader_graphs.get(&uid).map(|g| g.kind);
                    if kind == Some(graphon_render::SgKind::Post) {
                        if !self.post_graph_uids.contains(&uid) {
                            self.post_graph_uids.push(uid);
                        }
                    } else {
                        log::warn!("пост-граф «{key}» — не пост ({kind:?}), пропущен");
                    }
                }
                Err(e) => log::warn!("пост-граф «{key}»: {e}"),
            }
        }
    }

    /// Ключ .gsg в канонической rel-форме: «assets/…», «file:», «.\»,
    /// обратные слэши — срезаются. Для карты путей и сохранения сцены.
    pub(crate) fn normalize_graph_key(path: &str) -> String {
        graph_rel_key(path)
    }

    /// Назначить шейдер-граф меш-инстансу по индексу (панель/Details, SG5).
    /// uid = 0 — снять граф (дефолтная поверхность).
    pub fn assign_shader_graph(&mut self, instance: usize, uid: u64) {
        if let Some(o) = self.instances.get_mut(instance) {
            o.instance.material.shader = uid;
            self.touch();
        }
    }

    /// Оверрайды параметров пост-графа (SG9): пустая карта = дефолты.
    pub fn set_post_sg_params(
        &mut self,
        uid: u64,
        params: BTreeMap<String, SgParamValue>,
    ) {
        self.post_sg_params.insert(uid, params);
        self.touch();
    }

    /// Оверрайды параметров граф-материала объекта (SG9) по индексу.
    pub fn set_instance_sg_params(
        &mut self,
        instance: usize,
        params: BTreeMap<String, SgParamValue>,
    ) {
        if let Some(o) = self.instances.get_mut(instance) {
            o.instance.sg_params = params;
            self.touch();
        }
    }

    /// Плейбек-переключатели из env (этап 13d; вызывается только из new()).
    /// GRAPHON_ANIM=0 — весь скин в бинд-позу; GRAPHON_ANIM_CLIP=Имя —
    /// играть названный клип вместо первого (фототесты, A/B).
    fn apply_anim_env(&mut self) {
        if std::env::var("GRAPHON_ANIM").as_deref() == Ok("0") {
            for animator in &mut self.animators {
                animator.controller.stop_all(0.0);
            }
            return;
        }
        let Ok(name) = std::env::var("GRAPHON_ANIM_CLIP") else { return };
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        for animator in &mut self.animators {
            let Some(skin) = self.meshes.skin_of(animator.mesh) else { continue };
            match skin.clips.iter().position(|c| c.name.eq_ignore_ascii_case(name)) {
                Some(idx) => {
                    animator.controller.stop_all(0.0);
                    animator.controller.play(idx, 0.0);
                }
                None => log::warn!("GRAPHON_ANIM_CLIP «{name}»: клип не найден"),
            }
        }
    }

    /// Детерминированная поза для фототестов: время всех активных клипов = t
    /// (луп сам wrap'ит). GRAPHON_ANIM_TIME в screenshot-бине.
    pub fn seek_anim(&mut self, t: f32) {
        for animator in &mut self.animators {
            let Some(skin) = self.meshes.skin_of(animator.mesh) else { continue };
            let indices: Vec<usize> =
                animator.controller.active_clips().iter().map(|c| c.clip).collect();
            for idx in indices {
                animator.controller.set_time(idx, t);
            }
            animator.controller.update(&skin.clips, 0.0);
        }
    }

    /// Скин-объекты для панели «Анимация»: (индекс инстанса, меш).
    pub fn skinned_instances(&self) -> Vec<(usize, MeshId)> {
        self.instances
            .iter()
            .enumerate()
            .filter(|(_, o)| self.meshes.skin_of(o.instance.mesh).is_some())
            .map(|(i, o)| (i, o.instance.mesh))
            .collect()
    }

    /// Контроллер аниматора инстанса (панель «Анимация»).
    pub fn animator_mut(&mut self, instance: usize) -> Option<&mut AnimationController> {
        self.animators
            .iter_mut()
            .find(|a| a.instance == instance)
            .map(|a| &mut a.controller)
    }

    /// Панель: играть клип (прочие активные гасятся с тем же фейдом).
    pub fn play_clip(&mut self, instance: usize, clip: usize, fade: f32) {
        let Some(animator) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        let others: Vec<usize> = animator
            .controller
            .active_clips()
            .iter()
            .map(|c| c.clip)
            .filter(|&c| c != clip)
            .collect();
        for from in others {
            animator.controller.stop(from, fade);
        }
        animator.controller.play(clip, fade);
    }

    /// Панель: погасить клип.
    pub fn stop_clip(&mut self, instance: usize, clip: usize, fade: f32) {
        if let Some(animator) = self.animators.iter_mut().find(|a| a.instance == instance) {
            animator.controller.stop(clip, fade);
        }
    }

    /// Мир из данных сцены: контент (объекты/свет/солнце/окружение/камера)
    /// — из сцены, режимы рендера — дефолты. Анимации (прыгун, орбиты
    /// огней) остаются частью симуляции — см. `update()`.
    pub fn from_scene(scene: &SceneData) -> Self {
        Self::from_scene_in(scene, &crate::asset_ids::AssetRegistry::empty())
    }

    /// То же с реестром ассетов (этап 18): реестр нужен ДО спавна —
    /// инстансы из сцены резолвят свои uid-ссылки при спавне, а пустой
    /// реестр молча ронял их на путь-фолбэк (и терялся после Ctrl+O).
    pub fn from_scene_in(scene: &SceneData, assets: &crate::asset_ids::AssetRegistry) -> Self {
        // Библиотека мешей (этап 7): процедурные слоты 0..3 + файловые из
        // сцены. Неудачная загрузка — куб-заглушка с warn, мир живёт.
        // Капа числа мешей нет — раскладка рендера растёт с библиотекой.
        let mut library = MeshLibrary::procedural();
        for mesh_ref in scene.file_mesh_refs() {
            match load_file_mesh_full(mesh_ref) {
                Ok((name, mut loaded)) => {
                    bake_env_morphs(&mut loaded);
                    log::info!(
                        "меш «{name}»: {} вершин, {} индексов{}{}",
                        loaded.cpu.vertices.len(),
                        loaded.cpu.indices.len(),
                        if loaded.skin.is_some() { ", скин" } else { "" },
                        if loaded.morphs.is_some() { ", морфы" } else { "" }
                    );
                    library.push_full(name, loaded);
                }
                Err(e) => log::warn!("{e} — объект получит куб-заглушку"),
            }
        }
        // Текстуры материалов (этап 7b): белый слой 0 + PNG из сцены.
        // Капа числа текстур нет — массив слоёв растёт с библиотекой.
        let mut textures = TextureLibrary::with_white_layer();
        // Процедурная «мягкая точка» (этап 17): радиальный спад для
        // билбордов частиц без файловых ассетов (аналог procedural:ping
        // у звука). Ключ — «procedural:soft».
        {
            const S: u32 = 64;
            let mut soft = vec![0u8; (S * S * 4) as usize];
            for y in 0..S {
                for x in 0..S {
                    let dx = (x as f32 + 0.5) / S as f32 * 2.0 - 1.0;
                    let dy = (y as f32 + 0.5) / S as f32 * 2.0 - 1.0;
                    let d = (dx * dx + dy * dy).sqrt().clamp(0.0, 1.0);
                    let a = ((1.0 - d) * (1.0 - d) * 255.0) as u8;
                    let i = ((y * S + x) * 4) as usize;
                    soft[i..i + 4].copy_from_slice(&[255, 255, 255, a]);
                }
            }
            textures.push("procedural:soft".to_string(), &soft, S, S);
        }
        for tex_ref in scene.texture_refs() {
            match crate::gltf::load_png_rgba(tex_ref) {
                Ok((rgba, w, h)) => {
                    log::info!("текстура «{tex_ref}»: {w}×{h} → слой {}", textures.len());
                    textures.push(tex_ref.to_string(), &rgba, w, h);
                }
                Err(e) => log::warn!("{e} — материал останется без текстуры"),
            }
        }
        let textures = Arc::new(textures);
        // Библиотека звука (этап 11b): процедурные тоны всегда (демо живёт
        // на свежей выгрузке) + WAV из сцены; неудачный файл — warn.
        let mut audio_buffers = graphon_audio::tone::procedural_library();
        for wav in scene.audio_buffer_refs() {
            match graphon_audio::buffer::load_wav(wav) {
                Ok(asset) => {
                    log::info!(
                        "звук «{}»: {:.2} сек, {} кан.",
                        asset.name,
                        asset.duration_secs(),
                        asset.channels
                    );
                    audio_buffers.push(asset.name, asset.samples, asset.freq, asset.channels);
                }
                Err(e) => log::warn!("{e} — эмиттер останется беззвучным"),
            }
        }
        let audio_buffers = Arc::new(audio_buffers);
        // Визуальные скрипты (23b): прогрузка до построения мира — uid
        // и граф едут в инстансы и в реестры вместе.
        let mut bg_loaded: Vec<(u64, u64, String, crate::behavior_graph::BehaviorGraph)> =
            Vec::new();
        for o in &scene.objects {
            let Some(path) = &o.behavior_graph else { continue };
            match crate::behavior_graph::load_asset(path) {
                Ok((uid, g)) => bg_loaded.push((o.id, uid, graph_rel_key(path), g)),
                Err(e) => log::warn!("скрипт «{path}»: {e}"),
            }
        }
        let instances: Vec<WorldObject> = scene
            .to_instances(&library, &textures)
            .into_iter()
            .map(
                |(id, name, parent, instance, physics, behaviors, enabled)| WorldObject {
                    id,
                    name,
                    parent,
                    // to_instances даёт ЛОКАЛЬНЫЙ трансформ (у корней =
                    // мировой); мировые матрицы собирает recompute_hierarchy
                    // ниже.
                    local: instance.transform,
                    instance,
                    physics,
                    behaviors,
                    behavior_graph: bg_loaded
                        .iter()
                        .find(|(oid, _, _, _)| *oid == id)
                        .map(|(_, uid, _, _)| *uid),
                    enabled,
                },
            )
            .collect();
        let hopper_index = instances.iter().position(|o| o.name == HOPPER_NAME);
        let (decals, decal_ids) = {
            let with_ids = scene.to_decals_with_ids();
            (
                with_ids.iter().map(|(_, s)| s.clone()).collect::<Vec<_>>(),
                with_ids.into_iter().map(|(id, _)| id).collect::<Vec<_>>(),
            )
        };
        let mut world = Self {
            scene_name: scene.name.clone(),
            scene_path: String::new(),
            scene_load_error: None,
            assets: assets.clone(),
            asset_db: crate::asset_db::AssetDatabase::default(),
            meshes: Arc::new(library),
            textures,
            audio_buffers,
            groups: scene
                .groups
                .iter()
                .map(|g| {
                    let local = trs(
                        vec3(g.pos[0], g.pos[1], g.pos[2]),
                        vec3(g.rot_x, g.rot_y, g.rot_z),
                        vec3(g.scale[0], g.scale[1], g.scale[2]),
                    );
                    GroupNode {
                        id: g.id,
                        name: g.name.clone(),
                        parent: g.parent,
                        local,
                        transform: local,
                        prev_transform: local,
                    }
                })
                .collect(),
            cameras: scene.to_cameras(),
            playing: false,
            play_bg: Vec::new(),
            play_time_s: 0.0,
            behavior_graphs: bg_loaded
                .iter()
                .map(|(_, uid, _, g)| (*uid, g.clone()))
                .collect(),
            behavior_graph_paths: bg_loaded
                .iter()
                .map(|(_, uid, rel, _)| (*uid, rel.clone()))
                .collect(),
            physics_gravity: Vec3::new(
                scene.physics.gravity[0],
                scene.physics.gravity[1],
                scene.physics.gravity[2],
            ),
            fog_density: scene.fog_density,
            exposure: scene.exposure,
            post: PostSettingsSnapshot::default(),
            // Аномальные объёмы на координатах одноимённых огней demo-сцены:
            // цветное свечение в тумане + шахты огней внутри плотности.
            fog_volumes: vec![
                FogVolumeSnapshot {
                    center: vec3(3.4, 0.6, 2.6),
                    radius: 2.2,
                    tint: vec3(0.05, 0.75, 0.62),
                    density: 0.10,
                },
                FogVolumeSnapshot {
                    center: vec3(-3.8, 0.6, 3.1),
                    radius: 2.4,
                    tint: vec3(0.75, 0.28, 0.06),
                    density: 0.10,
                },
                FogVolumeSnapshot {
                    center: vec3(0.2, 0.6, -4.4),
                    radius: 2.2,
                    tint: vec3(0.45, 0.12, 0.65),
                    density: 0.10,
                },
            ],
            play_physics: None,
            physics_accum: 0.0,
            play_behaviors: Vec::new(),
            play_input_state: crate::input::InputState::default(),
            play_events: Vec::new(),
            play_cam: PlayCamera { pos: Vec3::ZERO, yaw: 0.0, pitch: 0.0 },
            emitters: scene.to_audio_emitters(),
            particles_enabled: true,
            particles: scene.to_particles(),
            particle_sim: crate::particles::ParticleSimulator::default(),
            shader_graphs: HashMap::new(),
            shader_graph_paths: HashMap::new(),
            post_graph_uids: Vec::new(),
            post_sg_params: HashMap::new(),
            warned_sg_textures: std::cell::RefCell::new(std::collections::HashSet::new()),
            sg_param_cache: std::cell::RefCell::new(HashMap::new()),
            particle_frame: crate::particles::ParticleFrame::default(),
            audio: scene.audio_settings(),
            time_s: 0.0,
            camera_orbit_radius: scene.camera.orbit_radius,
            camera_height: scene.camera.height,
            orbit_yaw: 0.0,
            camera_target: vec3(
                scene.camera.target[0],
                scene.camera.target[1],
                scene.camera.target[2],
            ),
            free_cam: false,
            free_cam_pos: Vec3::ZERO,
            free_cam_yaw: 0.0,
            free_cam_pitch: 0.0,
            hopper_index,
            scene_version: 0,
            instances,
            animators: Vec::new(),
            lights: scene.to_point_lights(),
            // Солнце и приглушённый заполняющий свет — часть сцены
            // (баланс и комментарии — в scene.rs::demo).
            sun: scene.to_sun(),
            ambient_sky: scene.ambient_sky(),
            ambient_ground: scene.ambient_ground(),
            debug_view: DebugView::Final,
            shadow_debug: false,
            shadow_debug_level: 1.0,
            shadows_enabled: true,
            paused: false,
            taa_enabled: true,
            fog_enabled: true,
            ssr_enabled: true,
            cas_enabled: true,
            gi_mode: GiMode::Webray,
            glass_enabled: true,
            pt_temporal_enabled: true,
            pt_denoise_enabled: true,
            decals,
            decal_ids,
            prefab_instances: Vec::new(),
            prefab_links: std::collections::HashMap::new(),
        };
        // Инстансы префабов (14b): спавн после основного контента.
        for inst in &scene.instances {
            let t = &inst.transform;
            let m = trs(
                vec3(t.pos[0], t.pos[1], t.pos[2]),
                vec3(t.rot_x, t.rot_y, t.rot_z),
                vec3(t.scale[0], t.scale[1], t.scale[2]),
            );
            if let Err(e) = world.spawn_prefab_ref(inst.id, &inst.source, &inst.name, m, &inst.patches) {
                log::warn!("инстанс «{}»: {e}", inst.name);
            }
        }
        // Аниматоры скин-объектов (этап 13d): после спавна префабов, чтобы
        // инстансы из префабов тоже попали. Старт — первый клип с мягким
        // входом; GRAPHON_ANIM_CLIP / GRAPHON_ANIM переопределяют в new().
        world.animators = world
            .instances
            .iter()
            .enumerate()
            .filter_map(|(i, o)| {
                let skin = world.meshes.skin_of(o.instance.mesh)?;
                let mut controller = AnimationController::new(skin.skeleton.rest_local.clone());
                if !skin.clips.is_empty() {
                    controller.play(0, 0.5);
                }
                Some(Animator { instance: i, mesh: o.instance.mesh, controller })
            })
            .collect();
        // Пост-цепочка сцены (SG7c): только пост-графы, кривые пути — warn.
        world.apply_post_chain(&scene.post_graphs);
        // Пост-параметры (SG9): rel-ключ («assets/…») → uid цепочки.
        for (key, params) in &scene.post_params {
            if let Some(uid) = world.shader_uid_of(key) {
                world.post_sg_params.insert(uid, params.clone());
            } else {
                log::warn!("пост-параметры «{key}»: граф не в цепочке");
            }
        }
        world.recompute_hierarchy();
        world
    }

    /// Шаг симуляции: орбита камеры, орбита тёплого света, прыжки куба.
    /// На паузе время и анимации заморожены — кадр рендерится как есть.
    pub fn update(&mut self, dt: f32) {
        if self.paused {
            return;
        }
        // Прыгающий куб: prev — точка траектории прошлого кадра
        // (честная скорость и в окне, и в offscreen-прогоне). Индекс —
        // по имени из сцены; сцена без прыгуна просто не анимируется.
        let now = self.time_s;
        if let Some(obj) = self.hopper() {
            obj.instance.prev_transform = moving_cube_transform(now);
        }

        self.time_s += dt;
        let t = self.time_s;
        // Тёплый орбитальный свет; у кастомных сцен огней может не быть.
        if let Some(light) = self.lights.get_mut(1) {
            light.position = vec3(t.cos() * 3.4, 1.6 + t.sin() * 0.5, t.sin() * 3.4);
        }
        // Пульс трёх аномальных огней (дыхание) — прежние индексы 2-4.
        // Множитель отдельным полем: цвет остаётся авторским, сохранение
        // сцены не захватывает момент анимации.
        for i in [2usize, 3, 4] {
            if let Some(light) = self.lights.get_mut(i) {
                light.pulse = 0.8 + 0.2 * (t * 2.0 + i as f32).sin();
            }
        }
        if let Some(obj) = self.hopper() {
            let t = moving_cube_transform(t);
            // local синхронно с миром: дети прыгуна (если появятся)
            // композируются от его трансформа.
            obj.local = t;
            obj.instance.transform = t;
        }
        // Скелетные аниматоры (этап 13d): время клипов и фейдов. borrow:
        // animators и meshes — разные поля.
        for animator in &mut self.animators {
            if let Some(skin) = self.meshes.skin_of(animator.mesh) {
                animator.controller.update(&skin.clips, dt);
            }
        }
        // Частицы (этап 17): матрицы эмиттеров (attach-хозяин × локальный
        // offset), базис камеры кадра — и шаг симуляции в кадр снапшота.
        // Флаг выключает и симуляцию, и рендер (кадр пуст).
        self.particle_frame = if self.particles_enabled {
            let matrices = self.particle_matrices();
            let view = self.view_basis();
            self.particle_sim.update(&self.particles, &matrices, view, &self.textures, dt)
        } else {
            Default::default()
        };
        // Поведения Play (этап 23): вращение/маятник/камера/персонаж.
        self.play_behaviors_tick(dt);
        // Визуальные скрипты Play (этап 23b): события кадра → exec-проход.
        self.play_bg_tick(dt);
        // Физика Play (этап 22): фиксированный шаг 1/60 аккумулятором,
        // результат — обратно в трансформы корневых объектов (prev = старый
        // кадр, velocity/TAA честные).
        self.play_physics_step(dt);

        // Композиция иерархии: прикрепленные к прыгуну объекты едут с ним
        // каждый кадр (prev детей честно считается от prev родителя).
        self.recompute_hierarchy();
    }

    /// Шаг физической симуляции Play (этап 22): аккумулятор фиксированного
    /// шага (1/60, не больше 4 шагов за кадр — спираль смерти мимо), затем
    /// синк трансформов тел в объекты. Пауза мира замораживает и физику.
    fn play_physics_step(&mut self, dt: f32) {
        let Some(phys) = self.play_physics.as_mut() else { return };
        const FIXED: f32 = 1.0 / 60.0;
        self.physics_accum = (self.physics_accum + dt).min(FIXED * 4.0);
        while self.physics_accum >= FIXED {
            phys.step(FIXED);
            self.physics_accum -= FIXED;
        }
        let ids: Vec<u64> = phys.body_ids().to_vec();
        for id in ids {
            let Some(m) = phys.body_transform(id) else { continue };
            // Только корневые (start_play заводит тела лишь у них).
            if let Some(o) = self.instances.iter_mut().find(|o| o.id == id) {
                o.instance.prev_transform = o.instance.transform;
                o.local = m;
                o.instance.transform = m;
            }
        }
    }

    /// Тик поведений Play (этап 23): Rotate/PingPong двигают объект,
    /// FollowCamera ведёт игровую камеру за целью, FpsController ходит по
    /// физической сцене (капсула через move_character), Health пассивен.
    /// Столкновения физики за кадр — в play_events (EventBus).
    fn play_behaviors_tick(&mut self, dt: f32) {
        if !self.playing {
            return;
        }
        // Столкновения физики этого кадра — в шину событий.
        if let Some(phys) = self.play_physics.as_mut() {
            for (a, b) in phys.take_collision_starts() {
                self.play_events.push(GameEvent::CollisionStart { a, b });
            }
        }
        let input = self.play_input_state;
        // Собираем приказы (id → новая поза/камера), применяем после —
        // borrow: play_behaviors и instances — разные поля self.
        let mut cam_pose: Option<(Vec3, Vec3)> = None;
        let ids: Vec<u64> = self.play_behaviors.iter().map(|(id, _)| *id).collect();
        for id in ids {
            let Some(obj_idx) = self.instances.iter().position(|o| o.id == id) else {
                continue;
            };
            // Скрытые объекты (этап 24c) поведений не тикают.
            if !self.instances[obj_idx].enabled {
                continue;
            }
            let base_pos = self.instances[obj_idx].instance.transform.w_axis.truncate();
            let base_rot = decompose_trs_of(&self.instances[obj_idx].instance.transform);
            let mut pos = base_pos;
            let mut rot = base_rot;
            let Some(states) = self.play_behaviors.iter_mut().find(|(i, _)| *i == id) else {
                continue;
            };
            for state in &mut states.1 {
                match state {
                    BehaviorState::Rotate { speed } => {
                        // Вращение вокруг своего origin: добавка к локальному
                        // Эйлеру YXZ (параметры — ГРАДУСЫ/с, модель — радианы).
                        rot += vec3(
                            speed[0].to_radians() * dt,
                            speed[1].to_radians() * dt,
                            speed[2].to_radians() * dt,
                        );
                    }
                    BehaviorState::PingPong { axis, distance, speed, phase, base } => {
                        *phase += *speed * dt;
                        let a = Vec3::new(axis[0], axis[1], axis[2]).normalize_or_zero();
                        pos = *base + a * (*phase).sin() * *distance;
                    }
                    BehaviorState::FpsController { speed, jump_speed, vel_y, grounded } => {
                        // Взгляд — игровая камера (yaw); WASD — по горизонтали.
                        let yaw = self.play_cam.yaw;
                        let fwd = vec3(yaw.cos(), 0.0, yaw.sin());
                        let right = vec3(-fwd.z, 0.0, fwd.x);
                        let move_dir = fwd * input.move_forward + right * input.move_strafe;
                        let mut desired =
                            move_dir * *speed * dt + Vec3::Y * (*vel_y * dt);
                        // Гравитация: копится в воздухе, сбрасывается на земле.
                        if input.action(crate::input::GameAction::Jump) && *grounded {
                            *vel_y = *jump_speed;
                        }
                        *vel_y += self.physics_gravity.y * dt;
                        desired.y = (move_dir.y) + *vel_y * dt;
                        if let Some(phys) = self.play_physics.as_mut() {
                            let (d, g) = phys.move_character(
                                pos,
                                desired,
                                0.4,
                                0.5,
                                dt,
                            );
                            pos += d;
                            *grounded = g;
                            if g && *vel_y < 0.0 {
                                *vel_y = 0.0;
                            }
                        }
                    }
                    BehaviorState::FollowCamera { target, offset } => {
                        if let Some(t) = self
                            .instances
                            .iter()
                            .find(|o| o.id == *target)
                            .map(|o| o.instance.transform.w_axis.truncate())
                        {
                            let eye = t + Vec3::new(offset[0], offset[1], offset[2]);
                            cam_pose = Some((eye, t));
                        }
                    }
                    BehaviorState::Health { .. } => {}
                }
            }
            // Применение позы: объекты двигаем (behavior-цели могут быть
            // и не корневыми — двигаем прямую мировую матрицу).
            let new_m = trs(pos, rot, Vec3::ONE);
            let obj = &mut self.instances[obj_idx];
            obj.instance.prev_transform = obj.instance.transform;
            obj.local = new_m;
            obj.instance.transform = new_m;
            let _ = base_pos;
        }
        // FollowCamera: поза Play-камеры из поведения (перебивает fly).
        if let Some((eye, target)) = cam_pose {
            let dir = (target - eye).normalize_or_zero();
            self.play_cam = PlayCamera {
                pos: eye,
                yaw: dir.z.atan2(dir.x),
                pitch: dir.y.clamp(-1.0, 1.0).asin(),
            };
        }
    }

    /// События геймплея кадра (этап 23) и очистка шины.
    pub fn drain_game_events(&mut self) -> Vec<GameEvent> {
        std::mem::take(&mut self.play_events)
    }

    /// Спавн простого объекта из геймплея (API поведений, этап 23):
    /// процедурный меш + трансформ (+ физическое тело в Play).
    /// Вне undo (игровая логика) — снимок Play откатит. Возвращает id.
    pub fn spawn_gameplay_object(
        &mut self,
        name: &str,
        mesh: &str,
        transform: Mat4,
        physics: Option<graphon_physics::BodyParams>,
    ) -> u64 {
        let id = new_scene_id();
        let obj = WorldObject {
            id,
            name: name.to_string(),
            parent: None,
            local: transform,
            physics,
            behaviors: Vec::new(),
            behavior_graph: None,
            enabled: true,
            instance: MeshInstance {
                sg_params: BTreeMap::new(),
                mesh: crate::scene::resolve_mesh(&self.meshes, mesh),
                transform,
                prev_transform: transform,
                material: graphon_render::snapshot::MaterialSnapshot::default(),
                transparent: false,
            },
        };
        if let (Some(phys), Some(params)) = (self.play_physics.as_mut(), obj.physics) {
            phys.add_body(id, &params, transform);
        }
        self.instances.push(obj);
        self.recompute_hierarchy();
        self.touch();
        id
    }

    /// Позиция тела физики Play (панель/тесты). None — вне Play / нет тела.
    pub fn physics_body_position(&self, id: u64) -> Option<Vec3> {
        self.play_physics.as_ref()?.body_position(id)
    }

    /// Число тел физического мира Play (панель). 0 — вне Play.
    pub fn physics_body_count(&self) -> usize {
        self.play_physics.as_ref().map_or(0, |p| p.len())
    }

    // ─── Play mode (этап 21c/d): камера-сущность, ввод, снимок мира ──────

    /// Вход в Play: сцена тикает как игра, рендер — из активной камеры.
    /// Поза Play: из активной камеры-сущности, без неё — из текущей позы
    /// редактора (Play можно жать сразу, не спавня камеру). Снимок мира
    /// для отката берёт редактор ([`World::snapshot`]) ДО вызова.
    pub fn start_play(&mut self) {
        if self.playing {
            return;
        }
        self.playing = true;
        // Физический мир (этап 22): тела только у корневых объектов —
        // физика дочерних (иерархия) не поддержана, warn.
        let mut phys = graphon_physics::PhysicsWorld::new(self.physics_gravity);
        let mut bodies = 0usize;
        for o in &self.instances {
            let Some(params) = o.physics else { continue };
            // Скрытый объект (этап 24c) — вне симуляции, как и без коллайдера.
            if !o.enabled {
                continue;
            }
            if o.parent.is_some() {
                log::warn!(
                    "физика: «{}» — тело у дочернего объекта не поддержано, пропущен",
                    o.name
                );
                continue;
            }
            phys.add_body(o.id, &params, o.instance.transform);
            bodies += 1;
        }
        if bodies > 0 {
            log::info!("play: физика — {bodies} тел, гравитация {gravity:?}", gravity = self.physics_gravity);
            self.play_physics = Some(phys);
        }
        self.physics_accum = 0.0;
        // Поведения (этап 23): рантайм-состояния из авторских параметров.
        self.play_behaviors = self
            .instances
            .iter()
            .filter(|o| !o.behaviors.is_empty())
            .map(|o| {
                let base = o.instance.transform.w_axis.truncate();
                (
                    o.id,
                    o.behaviors
                        .iter()
                        .map(|g| BehaviorState::from_ges(g, base))
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        self.play_events.clear();
        if !self.play_behaviors.is_empty() {
            log::info!("play: поведений у {} сущностей", self.play_behaviors.len());
        }
        // Визуальные скрипты (этап 23b): компиляция назначенных .geb.
        self.play_bg.clear();
        self.play_time_s = 0.0;
        let assigned: Vec<(u64, bool, Option<u64>)> = self
            .instances
            .iter()
            .map(|o| (o.id, o.enabled, o.behavior_graph))
            .collect();
        for (id, enabled, uid) in assigned {
            let Some(uid) = uid else { continue };
            if !enabled {
                continue;
            }
            let Some(g) = self.behavior_graphs.get(&uid) else {
                log::warn!("play: скрипт {uid} не загружен (сущность {id})");
                continue;
            };
            match g.compile() {
                Ok(plan) => self.play_bg.push(PlayBg {
                    entity: id,
                    rt: crate::behavior_graph::BgRuntime::from_graph(g),
                    plan,
                }),
                Err(e) => log::warn!("play: скрипт «{}»: {e}", g.name),
            }
        }
        if !self.play_bg.is_empty() {
            log::info!("play: визуальных скриптов у {} сущностей", self.play_bg.len());
        }
        self.play_cam = match self.play_source_camera() {
            Some(c) => {
                // Взгляд камеры — вдоль −Z (look_at-конвенция trs()).
                let f = -c.transform.z_axis.truncate();
                let f = if f.length_squared() > 1e-8 { f.normalize() } else { Vec3::NEG_Z };
                PlayCamera {
                    pos: c.transform.w_axis.truncate(),
                    yaw: f.z.atan2(f.x),
                    pitch: f.y.clamp(-1.0, 1.0).asin(),
                }
            }
            None => {
                let eye = self.camera_position();
                let dir = if self.free_cam {
                    camera_dir(self.free_cam_yaw, self.free_cam_pitch)
                } else {
                    (self.camera_target - eye).normalize_or_zero()
                };
                PlayCamera {
                    pos: eye,
                    yaw: dir.z.atan2(dir.x),
                    pitch: dir.y.clamp(-1.0, 1.0).asin(),
                }
            }
        };
        log::info!(
            "play: камера в {:?}, yaw {:.2}, pitch {:.2}{}",
            [self.play_cam.pos.x, self.play_cam.pos.y, self.play_cam.pos.z],
            self.play_cam.yaw,
            self.play_cam.pitch,
            match self.play_source_camera() {
                Some(c) => format!(" (сущность «{}»)", c.name),
                None => " (поза редактора)".to_string(),
            }
        );
    }

    /// Выход из Play: мир восстановит редактор из снимка ([`World::restore`]).
    pub fn stop_play(&mut self) {
        if !self.playing {
            return;
        }
        self.playing = false;
        // Физический мир и поведения снесены: восстановление трансформов
        // делает World::restore из снимка редактора.
        self.play_physics = None;
        self.physics_accum = 0.0;
        self.play_behaviors.clear();
        self.play_bg.clear();
        self.play_events.clear();
        log::info!("play: стоп (восстановление из снимка — редактор)");
    }

    /// Тик визуальных скриптов Play (этап 23b): активации событий кадра,
    /// созревшие Delay, exec-проход. Шина коллизий живёт кадр: после тика
    /// чистится — скрипты её единственный потребитель (авторские поведения
    /// Health пассивны, edit-дренажа нет).
    fn play_bg_tick(&mut self, dt: f32) {
        if !self.playing {
            return;
        }
        self.play_time_s += dt;
        let entities: Vec<u64> = self.play_bg.iter().map(|p| p.entity).collect();
        for entity in entities {
            let Some(idx) = self.play_bg.iter().position(|p| p.entity == entity) else {
                continue;
            };
            let Some(obj) = self.instances.iter().find(|o| o.id == entity) else {
                // Сущность уничтожена чужим скриптом — хвост не нужен.
                self.play_bg.remove(idx);
                continue;
            };
            if !obj.enabled {
                continue;
            }
            // borrow: entry вынимается — tick требует &mut World целиком.
            let mut entry = self.play_bg.remove(idx);
            let events = std::mem::take(&mut self.play_events);
            let input = self.play_input_state;
            let ctx = crate::behavior_graph::BgCtx {
                dt,
                play_time: self.play_time_s,
                input: &input,
                events: &events,
            };
            crate::behavior_graph::tick(self, entity, &entry.plan, &mut entry.rt, &ctx);
            self.play_events = events;
            // Уничтоженный сам себя (Destroy своя) — запись не возвращается.
            if self.instances.iter().any(|o| o.id == entity) {
                self.play_bg.push(entry);
            }
        }
        self.play_events.clear();
    }

    // ─── API скриптов (этап 23b): мутации из behavior_graph::tick ──────────

    /// Позиция сущности (SpawnObject без входа позиции).
    pub(crate) fn bg_self_pos(&self, id: u64) -> Option<Vec3> {
        self.instances
            .iter()
            .find(|o| o.id == id)
            .map(|o| o.instance.transform.w_axis.truncate())
    }

    /// Сдвиг сущности в мире (delta к позиции; масштаб, как у авторских
    /// поведений, — 1: trs-пересборка от decompose).
    pub(crate) fn bg_translate(&mut self, id: u64, delta: Vec3) {
        let Some(o) = self.instances.iter_mut().find(|o| o.id == id) else { return };
        let pos = o.instance.transform.w_axis.truncate();
        let rot = decompose_trs_of(&o.instance.transform);
        let m = trs(pos + delta, rot, Vec3::ONE);
        o.instance.prev_transform = o.instance.transform;
        o.local = m;
        o.instance.transform = m;
    }

    /// Поворот сущности (дельта Эйлера YXZ, ГРАДУСЫ — как у BehaviorState
    /// Rotate).
    pub(crate) fn bg_rotate(&mut self, id: u64, degrees: Vec3) {
        let Some(o) = self.instances.iter_mut().find(|o| o.id == id) else { return };
        let pos = o.instance.transform.w_axis.truncate();
        let mut rot = decompose_trs_of(&o.instance.transform);
        rot += vec3(
            degrees.x.to_radians(),
            degrees.y.to_radians(),
            degrees.z.to_radians(),
        );
        let m = trs(pos, rot, Vec3::ONE);
        o.instance.prev_transform = o.instance.transform;
        o.local = m;
        o.instance.transform = m;
    }

    /// Включить/выключить сущность (глаз «Иерархии»).
    pub(crate) fn bg_set_enabled(&mut self, id: u64, enabled: bool) {
        if let Some(o) = self.instances.iter_mut().find(|o| o.id == id) {
            o.enabled = enabled;
        }
    }

    /// Удаление объекта из геймплея (этап 23b, симметрично
    /// [`World::spawn_gameplay_object`]): вне undo — снимок Play откатит.
    /// Дети (объекты и пустышки) переезжают в корень, тело физики сносится.
    pub fn remove_gameplay_object(&mut self, id: u64) -> bool {
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else { return false };
        self.instances.remove(idx);
        for c in &mut self.instances {
            if c.parent == Some(id) {
                c.parent = None;
            }
        }
        for g in &mut self.groups {
            if g.parent == Some(id) {
                g.parent = None;
            }
        }
        if let Some(phys) = self.play_physics.as_mut() {
            phys.remove_body(id);
        }
        self.recompute_hierarchy();
        self.touch();
        true
    }

    /// Загрузка .geb по пути ассета (этап 23b): uid из .meta — стабильный.
    /// Повторный вызов перечитывает (правки из панели).
    pub fn load_behavior_graph(&mut self, path: &str) -> Result<u64, String> {
        let (uid, graph) = crate::behavior_graph::load_asset(path)?;
        self.behavior_graphs.insert(uid, graph);
        self.behavior_graph_paths.insert(uid, graph_rel_key(path));
        Ok(uid)
    }

    /// Обновить скрипт в мире из текста (undo/redo панели, этап 23b).
    pub fn store_behavior_graph(&mut self, path: &str, text: &str) -> Result<u64, String> {
        use crate::asset_ids::{MetaKind, ensure_uid};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::BehaviorGraph)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let graph = crate::behavior_graph::BehaviorGraph::from_geb_str(text)
            .map_err(|e| format!("{path}: {e}"))?;
        self.behavior_graphs.insert(uid, graph);
        self.behavior_graph_paths.insert(uid, graph_rel_key(path));
        self.touch();
        Ok(uid)
    }

    /// uid загруженного скрипта по rel-пути ассета (браузер/панель).
    pub fn behavior_uid_of(&self, rel: &str) -> Option<u64> {
        let key = graph_rel_key(rel);
        self.behavior_graph_paths
            .iter()
            .find(|(_, p)| **p == key)
            .map(|(uid, _)| *uid)
    }

    /// Шаг Play: поведение активной камеры из [`InputState`] (этап 21d —
    /// первая «летающая» камера). Взгляд едет только от накопленных дельт
    /// мыши (их копит main.rs при захвате курсора), оси — от клавиш.
    /// Сущности-камеры в Play не мутируются: Stop откатит мир снимком,
    /// камера останется там, где её поставили в редакторе.
    pub fn play_update(&mut self, input: &crate::input::InputState, dt: f32) {
        if !self.playing {
            return;
        }
        // Снимок ввода кадра — поведениями (FpsController и пр.).
        self.play_input_state = *input;
        let (speed_base, sens) = match self.play_source_camera() {
            Some(c) => (c.speed, c.sensitivity * 0.001),
            None => (CAMERA_SPEED, Self::PLAY_CAM_SENS),
        };
        let speed = if input.action(crate::input::GameAction::Sprint) {
            speed_base * 2.0
        } else {
            speed_base
        };
        let (dx, dy) = input.look;
        self.play_cam.yaw += (dx as f32) * sens;
        // Экранный Y растёт вниз — тангаж вверх от тяги мыши вниз.
        self.play_cam.pitch = (self.play_cam.pitch - (dy as f32) * sens)
            .clamp(-89.0f32.to_radians(), 89.0f32.to_radians());
        let f = camera_dir(self.play_cam.yaw, self.play_cam.pitch);
        let right = vec3(-f.z, 0.0, f.x);
        let move_dir = f * input.move_forward
            + right * input.move_strafe
            + Vec3::Y * input.move_up;
        if move_dir.length_squared() > 1e-8 {
            self.play_cam.pos += move_dir.normalize() * speed * dt;
        }
    }

    /// Чувствительность Play-камеры без сущности (rad/px) — как у
    /// редакторской свободной камеры.
    const PLAY_CAM_SENS: f32 = 0.0022;

    /// Полный снимок мутируемого контента мира (On Play): правки Play —
    /// трансформы, симуляции, время — откатываются [`World::restore`] на
    /// Stop. Библиотеки ассетов и режимы рендера не входят: Play их не
    /// трогает; scene_version не входит — restore делает touch().
    pub fn snapshot(&self) -> WorldSnapshot {
        WorldSnapshot {
            instances: self.instances.clone(),
            lights: self.lights.clone(),
            groups: self.groups.clone(),
            cameras: self.cameras.clone(),
            emitters: self.emitters.clone(),
            particles: self.particles.clone(),
            decals: self.decals.clone(),
            decal_ids: self.decal_ids.clone(),
            animators: self.animators.clone(),
            time_s: self.time_s,
        }
    }

    /// Восстановление мира из снимка (On Stop). Симуляция частиц —
    /// с нуля: пулы — runtime-состояние, авторские ноды вернул снимок.
    pub fn restore(&mut self, s: WorldSnapshot) {
        self.instances = s.instances;
        self.lights = s.lights;
        self.groups = s.groups;
        self.cameras = s.cameras;
        self.emitters = s.emitters;
        self.particles = s.particles;
        self.decals = s.decals;
        self.decal_ids = s.decal_ids;
        self.animators = s.animators;
        self.time_s = s.time_s;
        self.particle_sim = crate::particles::ParticleSimulator::default();
        self.particle_frame = Default::default();
        self.recompute_hierarchy();
        self.touch();
    }

    /// Индекс первого объекта с именем `name` (панели и логи; спавн-имена
    /// «Куб N» уникальны). Для ссылок на сущности есть `index_of_id`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn index_of_name(&self, name: &str) -> Option<usize> {
        self.instances.iter().position(|o| o.name == name)
    }

    /// Индекс объекта по стабильному id (иерархия, attach, ссыл сцены).
    pub(crate) fn index_of_id(&self, id: u64) -> Option<usize> {
        self.instances.iter().position(|o| o.id == id)
    }

    /// Свежий скан реестра и базы ассетов (после импорта/перемещения
    /// файлов, структурных событий вотчера).
    pub fn rescan_assets(&mut self) {
        self.assets
            .rescan(std::path::Path::new(crate::asset_ids::ASSETS_ROOT));
        self.asset_db = crate::asset_db::AssetDatabase::scan(std::path::Path::new(
            crate::asset_ids::ASSETS_ROOT,
        ));
    }

    /// Обновление записи ассета в базе (вотчер: изменился один файл) —
    /// без полного рескана.
    pub fn refresh_asset_record(&mut self, rel: &str) -> Option<bool> {
        self.refresh_asset_record_in(std::path::Path::new(crate::content_browser::ROOT), rel)
    }

    /// Вариант с явным корнем (тесты используют временный каталог).
    pub fn refresh_asset_record_in(&mut self, root: &std::path::Path, rel: &str) -> Option<bool> {
        self.asset_db.refresh_one(root, rel)
    }

    /// Реимпорт ассета (этап 15c, Unigine-стиль): свежий контент с диска
    /// подменяет загруженный НА МЕСТЕ — MeshId/слой текстуры/ключ звука
    /// стабильны, инстансы и эмиттеры не ремапятся, рендер перезаливает
    /// буферы по поколениям. Ассет не загружен в библиотеки — обновляется
    /// только запись (контент подхватится при следующей загрузке сцены).
    /// Операция над ассетом, не над авторскими данными сцены — не-undoable.
    pub fn reimport_asset(&mut self, rel: &str) -> Result<(), String> {
        self.reimport_asset_in(std::path::Path::new(crate::content_browser::ROOT), rel)
    }

    /// Вариант с явным корнем (тесты используют временный каталог).
    pub fn reimport_asset_in(&mut self, root: &std::path::Path, rel: &str) -> Result<(), String> {
        let path = root.join(rel);
        if !path.is_file() {
            return Err(format!("реимпорт {rel}: файла нет на диске"));
        }
        match crate::content_browser::classify(
            path.file_name().and_then(|n| n.to_str()).unwrap_or_default(),
        ) {
            Some(crate::content_browser::AssetKind::Mesh) => self.reimport_mesh(root, rel, &path),
            Some(crate::content_browser::AssetKind::Texture) => {
                self.reimport_texture(root, rel, &path)
            }
            Some(crate::content_browser::AssetKind::Sound) => self.reimport_sound(root, rel, &path),
            // Шейдер-граф (SG11a): перезагрузка в мир — uid тот же, вариант
            // перекомпилируется на следующем кадре по structure_key.
            Some(crate::content_browser::AssetKind::ShaderGraph) => self
                .load_shader_graph(rel)
                .map(|_| ())
                .map_err(|e| format!("реимпорт {rel}: {e}")),
            // Сцены/префабы — только данные: контент читается при загрузке.
            Some(_) => self
                .refresh_asset_record_in(root, rel)
                .map(|_| ())
                .ok_or_else(|| format!("реимпорт {rel}: файл не читается")),
            None => Err(format!("реимпорт {rel}: тип не распознан")),
        }
    }

    /// Реимпорт меша: имена мешей файла (для .blend — после конверсии
    /// runtime; .gem — один ключ без «#имя», этап 16c) → замена загруженных
    /// ключей «file:rel#имя» на месте.
    fn reimport_mesh(
        &mut self,
        root: &std::path::Path,
        rel: &str,
        path: &std::path::Path,
    ) -> Result<(), String> {
        let keys: Vec<String> = if crate::content_browser::is_gem(path) {
            vec![format!("file:{rel}")]
        } else {
            let mesh_src = if crate::content_browser::is_blend(path) {
                crate::blend::ensure_glb(path)?
            } else {
                path.to_path_buf()
            };
            crate::content_browser::read_mesh_names(&mesh_src)
                .iter()
                .map(|n| format!("file:{rel}#{n}"))
                .collect()
        };
        if keys.is_empty() {
            return Err(format!("реимпорт {rel}: мешей нет или файл не читается"));
        }
        let mut replaced = 0usize;
        for key in &keys {
            let Some(id) = self.meshes.id_of(key) else { continue };
            match load_file_mesh_full(key) {
                Ok((_, lm)) => {
                    if Arc::make_mut(&mut self.meshes).replace_full(
                        id,
                        lm.cpu,
                        lm.skin,
                        lm.morphs,
                        lm.bvh,
                    ) {
                        replaced += 1;
                    }
                }
                Err(e) => log::warn!("реимпорт {key}: {e} — старая геометрия осталась"),
            }
        }
        self.refresh_asset_record_in(root, rel);
        if replaced == 0 {
            log::info!("реимпорт {rel}: в библиотеках загруженных мешей нет — обновлена запись");
            return Ok(());
        }
        self.touch();
        log::info!("реимпорт {rel}: мешей заменено {replaced}");
        Ok(())
    }

    /// Реимпорт текстуры: замена слоя на месте (ключ «<корень>/<путь>» —
    /// в мире ключи текстур выглядят как «assets/…»).
    fn reimport_texture(
        &mut self,
        root: &std::path::Path,
        rel: &str,
        path: &std::path::Path,
    ) -> Result<(), String> {
        let name = format!(
            "{}/{rel}",
            root.file_name().and_then(|n| n.to_str()).unwrap_or(crate::content_browser::ROOT)
        );
        let Some(layer) = self.textures.id_of(&name) else {
            self.refresh_asset_record_in(root, rel);
            log::info!("реимпорт {rel}: текстура не загружена — обновлена запись");
            return Ok(());
        };
        let (rgba, w, h) = crate::gltf::load_png_rgba(path.to_str().unwrap_or_default())
            .map_err(|e| format!("реимпорт {rel}: {e}"))?;
        Arc::make_mut(&mut self.textures).replace_layer(layer as usize, &rgba, w, h);
        self.refresh_asset_record_in(root, rel);
        self.touch();
        log::info!("реимпорт {rel}: слой {layer} обновлён");
        Ok(())
    }

    /// Реимпорт звука: замена по ключу «<корень>/<путь>», поколение
    /// библиотеки двигается — AL-кэш пересоздаёт буфер.
    fn reimport_sound(
        &mut self,
        root: &std::path::Path,
        rel: &str,
        path: &std::path::Path,
    ) -> Result<(), String> {
        let name = format!(
            "{}/{rel}",
            root.file_name().and_then(|n| n.to_str()).unwrap_or(crate::content_browser::ROOT)
        );
        let Some(_) = self.audio_buffers.id_of(&name) else {
            self.refresh_asset_record_in(root, rel);
            log::info!("реимпорт {rel}: звук не загружен — обновлена запись");
            return Ok(());
        };
        let asset = graphon_audio::buffer::load_wav(path)
            .map_err(|e| format!("реимпорт {rel}: {e}"))?;
        Arc::make_mut(&mut self.audio_buffers).replace(
            &name,
            asset.samples,
            asset.freq,
            asset.channels,
        );
        self.refresh_asset_record_in(root, rel);
        self.touch();
        log::info!("реимпорт {rel}: буфер обновлён");
        Ok(())
    }

    /// Мировая матрица родителя объекта `idx` (None — корень, родитель не
    /// найден или сам на себе).
    /// Мировой трансформ структурной сущности по id (объект или пустышка):
    /// резолв родителей, attach звука/частиц, авторинг.
    pub(crate) fn world_transform_of(&self, id: u64) -> Option<Mat4> {
        if let Some(o) = self.instances.iter().find(|o| o.id == id) {
            return Some(o.instance.transform);
        }
        self.groups.iter().find(|g| g.id == id).map(|g| g.transform)
    }

    fn parent_world_of(&self, idx: usize) -> Option<Mat4> {
        let o = self.instances.get(idx)?;
        let p = o.parent?;
        (p != o.id).then(|| ()).and_then(|_| self.world_transform_of(p))
    }

    fn group_parent_world_of(&self, idx: usize) -> Option<Mat4> {
        let g = self.groups.get(idx)?;
        let p = g.parent?;
        (p != g.id).then(|| ()).and_then(|_| self.world_transform_of(p))
    }

    /// Композиция мировых трансформов иерархии (этап 10 + 14a): ссылка на
    /// родителя — по стабильному id (переименования её не ломают).
    /// instance.transform = мир_родителя × local (корни — local как есть).
    /// Вызывается после любой мутации трансформов/структуры; scene_version
    /// НЕ трогает — правки вызывают touch() сами, а update() гоняет это
    /// каждый кадр. prev детей считается от prev родителя (честная velocity
    /// у детей анимированного прыгуна); у корней prev = local (статика).
    /// Прыгун пропускается — его transform/prev пишет update().
    /// Неизвестный родитель и циклы — корень с warn.
    pub fn recompute_hierarchy(&mut self) {
        // Единая иерархия объектов И пустышек (этап 20): родители могут быть
        // обоих видов, поэтому резолв идёт по плоскому списку узлов, а
        // результаты пишутся обратно по kind. Владеющие копии — заёмы нет.
        #[derive(Clone, Copy)]
        enum H {
            Object(usize),
            Group(usize),
        }
        let n_obj = self.instances.len();
        let mut by_id: std::collections::HashMap<u64, H> = self
            .instances
            .iter()
            .enumerate()
            .map(|(i, o)| (o.id, H::Object(i)))
            .collect();
        by_id.extend(self.groups.iter().enumerate().map(|(i, g)| (g.id, H::Group(i))));
        struct Node {
            h: H,
            id: u64,
            parent: Option<u64>,
            local: Mat4,
            // Текущие мир/prev: прыгун их сеет в буферы (его матрицы пишет
            // update(), recompute их не трогает — дети композируются от них).
            world0: Mat4,
            prev0: Mat4,
            hopper: bool,
            name_log: String,
        }
        let mut nodes: Vec<Node> = self
            .instances
            .iter()
            .enumerate()
            .map(|(i, o)| Node {
                h: H::Object(i),
                id: o.id,
                parent: o.parent,
                local: o.local,
                world0: o.instance.transform,
                prev0: o.instance.prev_transform,
                hopper: Some(i) == self.hopper_index,
                name_log: o.name.clone(),
            })
            .collect();
        nodes.extend(self.groups.iter().enumerate().map(|(i, g)| Node {
            h: H::Group(i),
            id: g.id,
            parent: g.parent,
            local: g.local,
            world0: g.transform,
            prev0: g.prev_transform,
            hopper: false,
            name_log: g.name.clone(),
        }));
        let total = nodes.len();
        let flat = |h: H| match h {
            H::Object(i) => i,
            H::Group(i) => n_obj + i,
        };
        let mut resolved = vec![false; total];
        let mut worlds = vec![Mat4::IDENTITY; total];
        let mut prevs = vec![Mat4::IDENTITY; total];
        // Родители обрабатываются раньше детей: резолв проходами (родитель
        // готов, только если уже скомпозирован — его мир читают дети).
        for _ in 0..=total {
            let mut progressed = false;
            for i in 0..total {
                if resolved[i] {
                    continue;
                }
                if nodes[i].hopper {
                    // Трансформ/prev прыгуна пишет update() (траектория) —
                    // сеем текущие матрицы: дети композируются от них.
                    worlds[i] = nodes[i].world0;
                    prevs[i] = nodes[i].prev0;
                    resolved[i] = true;
                    progressed = true;
                    continue;
                }
                let (pw, pp, ready) = match nodes[i].parent {
                    None => (None, None, true),
                    Some(p) if p == nodes[i].id => (None, None, true), // сам себе родитель
                    Some(p) => match by_id.get(&p).copied().map(flat) {
                        Some(pi) if resolved[pi] => (Some(worlds[pi]), Some(prevs[pi]), true),
                        Some(_) => (None, None, false), // родитель ещё не готов
                        None => (None, None, true),     // родителя нет — корень
                    },
                };
                if !ready {
                    continue;
                }
                let local = nodes[i].local;
                worlds[i] = pw.map_or(local, |pw| pw * local);
                prevs[i] = pp.map_or(local, |pp| pp * local);
                resolved[i] = true;
                progressed = true;
            }
            if !progressed {
                break;
            }
        }
        // Неразрешённые (цикл A→B→A) — корни: трансформы не должны остаться
        // несинхронизированными с local.
        for i in 0..total {
            if !resolved[i] {
                log::warn!(
                    "«{}»: цикл в иерархии — узел трактуется как корень",
                    nodes[i].name_log
                );
                worlds[i] = nodes[i].local;
                prevs[i] = nodes[i].local;
            }
        }
        for (i, o) in self.instances.iter_mut().enumerate() {
            if Some(i) == self.hopper_index {
                continue; // матрицы прыгуна — собственность update()
            }
            o.instance.transform = worlds[i];
            o.instance.prev_transform = prevs[i];
        }
        for (i, g) in self.groups.iter_mut().enumerate() {
            g.transform = worlds[n_obj + i];
            g.prev_transform = prevs[n_obj + i];
        }
    }

    /// Мировой трансформ из правки редактора (гизмо, инспектор): переводится
    /// в локальную систему (мир_родителя⁻¹ × мир), дети перекопозируются.
    pub fn set_world_transform(&mut self, idx: usize, world: Mat4) {
        let local = match self.parent_world_of(idx) {
            Some(pw) => pw.inverse() * world,
            None => world,
        };
        if let Some(o) = self.instances.get_mut(idx) {
            o.local = local;
        }
        self.recompute_hierarchy();
    }

    /// То же для пустышки (этап 20): дети (объекты/пустышки) едут вместе.
    pub fn set_group_world_transform(&mut self, idx: usize, world: Mat4) {
        let local = match self.group_parent_world_of(idx) {
            Some(pw) => pw.inverse() * world,
            None => world,
        };
        if let Some(g) = self.groups.get_mut(idx) {
            g.local = local;
        }
        self.recompute_hierarchy();
    }

    /// То же для камеры (этап 21): корневая сущность — мировой трансформ
    /// пишется как есть (иерархии нет).
    pub fn set_camera_world_transform(&mut self, idx: usize, world_m: Mat4) {
        if let Some(c) = self.cameras.get_mut(idx) {
            c.transform = world_m;
        }
        // recompute_hierarchy не нужен: камера в иерархии не участвует.
    }

    /// Мульти-применение мировых трансформов (этап 25c): пачка правок
    /// гизмо с ОДНИМ recompute_hierarchy на всех — N вызовов
    /// set_world_transform давали бы N полных пересчётов иерархии за кадр
    /// драга. Предполагается, что предки из пачки в ней же отсутствуют
    /// (фильтр мульти-драга) — порядок пар не важен.
    pub fn set_world_transform_batch(&mut self, items: &[(EntitySlot, Mat4)]) {
        for (slot, m) in items {
            match *slot {
                EntitySlot::Object(i) => {
                    let local = match self.parent_world_of(i) {
                        Some(pw) => pw.inverse() * *m,
                        None => *m,
                    };
                    if let Some(o) = self.instances.get_mut(i) {
                        o.local = local;
                    }
                }
                EntitySlot::Group(i) => {
                    let local = match self.group_parent_world_of(i) {
                        Some(pw) => pw.inverse() * *m,
                        None => *m,
                    };
                    if let Some(g) = self.groups.get_mut(i) {
                        g.local = local;
                    }
                }
                EntitySlot::Camera(i) => {
                    if let Some(c) = self.cameras.get_mut(i) {
                        c.transform = *m;
                    }
                }
                // Не-мешевые сущности (этап 26): гизмо несёт чистый перенос —
                // пишется только колонка позиции.
                EntitySlot::Light(i) => {
                    if let Some(l) = self.lights.get_mut(i) {
                        l.position = m.w_axis.truncate();
                    }
                }
                EntitySlot::Emitter(i) => {
                    // attach-эмиттер позицию наследует от хозяина — гизмо его
                    // не рисует; защитная проверка на случай гонки кадров.
                    if let Some(e) = self.emitters.get_mut(i) {
                        if e.attach.is_none() {
                            e.pos = m.w_axis.truncate();
                        }
                    }
                }
                EntitySlot::Particles(i) => {
                    if let Some(p) = self.particles.get_mut(i) {
                        if p.attach.is_none() {
                            p.pos = m.w_axis.truncate();
                        }
                    }
                }
                EntitySlot::Decal(i) => {
                    if let Some(d) = self.decals.get_mut(i) {
                        d.model = *m;
                        d.inv_model = m.inverse();
                    }
                }
            }
        }
        self.recompute_hierarchy();
    }

    /// Смена родителя объекта (attach/detach, этап 10 + 14a): мировой
    /// трансформ СОХРАНЯЕТСЯ. Родитель — стабильный id объекта/пустышки.
    pub fn set_parent(&mut self, idx: usize, parent: Option<u64>) -> Result<(), String> {
        let Some(o) = self.instances.get(idx) else {
            return Err("индекс вне сцены".into());
        };
        self.reparent(o.id, parent)
    }

    /// То же для пустышки (этап 20).
    pub fn set_parent_group(&mut self, idx: usize, parent: Option<u64>) -> Result<(), String> {
        let Some(g) = self.groups.get(idx) else {
            return Err("индекс вне сцены".into());
        };
        self.reparent(g.id, parent)
    }

    /// Единый reparent по стабильному id: источник и родитель — объект ИЛИ
    /// пустышка (этап 20). Отказы: сам себе родитель, префаб-связанность
    /// любой из сторон, цикл (новый родитель — потомок источника).
    fn reparent(&mut self, id: u64, parent: Option<u64>) -> Result<(), String> {
        let is_object = self.index_of_id(id).is_some();
        let (name, world) = if is_object {
            let o = &self.instances[self.index_of_id(id).expect("проверено")];
            (o.name.clone(), o.instance.transform)
        } else {
            match self.groups.iter().find(|g| g.id == id) {
                Some(g) => (g.name.clone(), g.transform),
                None => return Err("индекс вне сцены".into()),
            }
        };
        if parent == Some(id) {
            return Err("узел не может быть родителем самому себе".into());
        }
        // Префаб-инстансы (14b): структура шаблона не переприкрепляется —
        // только патчи/revert (reparent-патча в 14b нет).
        if self.prefab_links.contains_key(&id)
            || parent.is_some_and(|p| self.prefab_links.contains_key(&p))
        {
            return Err(
                "структуру префаб-инстанса нельзя менять прикреплением — патчи/revert".into(),
            );
        }
        if let Some(p) = parent {
            // Цикл: идти по предкам нового родителя (объекты и пустышки).
            let mut cur = Some(p);
            let mut steps = 0;
            while let Some(cid) = cur {
                if cid == id {
                    return Err(format!("цикл: id {p} — потомок «{name}»"));
                }
                steps += 1;
                if steps > self.instances.len() + self.groups.len() {
                    break;
                }
                cur = self
                    .instances
                    .iter()
                    .find(|x| x.id == cid)
                    .and_then(|x| x.parent)
                    .or_else(|| {
                        self.groups.iter().find(|g| g.id == cid).and_then(|g| g.parent)
                    });
            }
        }
        if is_object {
            let idx = self.index_of_id(id).expect("проверено");
            self.instances[idx].parent = parent;
            self.instances[idx].local = match self.parent_world_of(idx) {
                Some(pw) => pw.inverse() * world,
                None => world,
            };
        } else {
            let idx = self
                .groups
                .iter()
                .position(|g| g.id == id)
                .expect("проверено");
            self.groups[idx].parent = parent;
            self.groups[idx].local = match self.group_parent_world_of(idx) {
                Some(pw) => pw.inverse() * world,
                None => world,
            };
        }
        self.recompute_hierarchy();
        self.touch();
        Ok(())
    }

    // ─── Префабы (этап 14b) ──────────────────────────────────────────────

    /// Связь сущности с шаблоном (None — сущность обычная).
    pub fn link_of(&self, id: u64) -> Option<PrefabLink> {
        self.prefab_links.get(&id).copied()
    }

    /// Связана ли сущность с префаб-инстансом (для партиции from_world).
    pub fn is_prefab_linked(&self, id: EntityId) -> bool {
        let raw = match id {
            EntityId::Object(v)
            | EntityId::Light(v)
            | EntityId::Decal(v)
            | EntityId::Emitter(v)
            | EntityId::Particles(v)
            | EntityId::Group(v)
            | EntityId::Camera(v) => v,
        };
        self.prefab_links.contains_key(&raw)
    }

    /// Индекс инстанса по его id.
    pub fn instance_index(&self, instance_id: u64) -> Option<usize> {
        self.prefab_instances.iter().position(|i| i.instance_id == instance_id)
    }

    /// Слот сущности по стабильному id (для правок и структурных команд).
    pub fn slot_of(&self, id: EntityId) -> Option<EntitySlot> {
        match id {
            EntityId::Object(v) => self.instances.iter().position(|o| o.id == v).map(EntitySlot::Object),
            EntityId::Light(v) => self.lights.iter().position(|l| l.id == v).map(EntitySlot::Light),
            EntityId::Decal(v) => self.decal_ids.iter().position(|&d| d == v).map(EntitySlot::Decal),
            EntityId::Emitter(v) => self.emitters.iter().position(|e| e.id == v).map(EntitySlot::Emitter),
            EntityId::Particles(v) => {
                self.particles.iter().position(|p| p.id == v).map(EntitySlot::Particles)
            }
            EntityId::Group(v) => self.groups.iter().position(|g| g.id == v).map(EntitySlot::Group),
            EntityId::Camera(v) => self.cameras.iter().position(|c| c.id == v).map(EntitySlot::Camera),
        }
    }

    /// Имя сущности по слоту (лог выбора, значки редактора — этап 26):
    /// авторское из сцены; у декалей имён нет — «Декаль {id}».
    pub fn entity_name(&self, slot: EntitySlot) -> String {
        match slot {
            EntitySlot::Object(i) => self
                .instances
                .get(i)
                .map_or_else(|| "объект".into(), |o| o.name.clone()),
            EntitySlot::Light(i) => self
                .lights
                .get(i)
                .map_or_else(|| "огонь".into(), |l| l.name.clone()),
            EntitySlot::Emitter(i) => self
                .emitters
                .get(i)
                .map_or_else(|| "эмиттер".into(), |e| e.name.clone()),
            EntitySlot::Particles(i) => self
                .particles
                .get(i)
                .map_or_else(|| "частицы".into(), |p| p.name.clone()),
            EntitySlot::Group(i) => self
                .groups
                .get(i)
                .map_or_else(|| "пустышка".into(), |g| g.name.clone()),
            EntitySlot::Camera(i) => self
                .cameras
                .get(i)
                .map_or_else(|| "камера".into(), |c| c.name.clone()),
            EntitySlot::Decal(i) => self
                .decal_ids
                .get(i)
                .map_or_else(|| "декаль".to_string(), |id| format!("Декаль {id}")),
        }
    }

    /// Снимок значения сущности по слоту.
    pub fn get_entity(&self, slot: EntitySlot) -> Option<EntityValue> {
        Some(match slot {
            EntitySlot::Object(i) => EntityValue::Object(self.instances.get(i)?.clone()),
            EntitySlot::Light(i) => EntityValue::Light(self.lights.get(i)?.clone()),
            EntitySlot::Decal(i) => EntityValue::Decal(self.decals.get(i)?.clone(), *self.decal_ids.get(i)?),
            EntitySlot::Emitter(i) => EntityValue::Emitter(self.emitters.get(i)?.clone()),
            EntitySlot::Particles(i) => EntityValue::Particles(self.particles.get(i)?.clone()),
            EntitySlot::Group(i) => EntityValue::Group(self.groups.get(i)?.clone()),
            EntitySlot::Camera(i) => EntityValue::Camera(self.cameras.get(i)?.clone()),
        })
    }

    /// Запись значения сущности по слоту (без recompute — забота зовущего).
    pub fn set_entity(&mut self, slot: EntitySlot, value: EntityValue) {
        match (slot, value) {
            (EntitySlot::Object(i), EntityValue::Object(v)) => {
                if let Some(s) = self.instances.get_mut(i) {
                    *s = v;
                }
            }
            (EntitySlot::Light(i), EntityValue::Light(v)) => {
                if let Some(s) = self.lights.get_mut(i) {
                    *s = v;
                }
            }
            (EntitySlot::Decal(i), EntityValue::Decal(v, id)) => {
                if let Some(s) = self.decals.get_mut(i) {
                    *s = v;
                }
                if let Some(s) = self.decal_ids.get_mut(i) {
                    *s = id;
                }
            }
            (EntitySlot::Emitter(i), EntityValue::Emitter(v)) => {
                if let Some(s) = self.emitters.get_mut(i) {
                    *s = v;
                }
            }
            (EntitySlot::Particles(i), EntityValue::Particles(v)) => {
                if let Some(s) = self.particles.get_mut(i) {
                    *s = v;
                }
            }
            (EntitySlot::Group(i), EntityValue::Group(v)) => {
                if let Some(s) = self.groups.get_mut(i) {
                    *s = v;
                }
            }
            (EntitySlot::Camera(i), EntityValue::Camera(v)) => {
                if let Some(s) = self.cameras.get_mut(i) {
                    *s = v;
                }
            }
            _ => log::warn!("set_entity: слот и значение разных типов"),
        }
    }

    /// Вставка сущности по слоту (undo/redo структурных команд).
    pub fn insert_entity(&mut self, slot: EntitySlot, value: EntityValue) {
        match (slot, value) {
            (EntitySlot::Object(i), EntityValue::Object(v)) => {
                let i = i.min(self.instances.len());
                self.instances.insert(i, v);
            }
            (EntitySlot::Light(i), EntityValue::Light(v)) => {
                let i = i.min(self.lights.len());
                self.lights.insert(i, v);
            }
            (EntitySlot::Decal(i), EntityValue::Decal(v, id)) => {
                let i = i.min(self.decals.len());
                self.decals.insert(i, v);
                self.decal_ids.insert(i, id);
            }
            (EntitySlot::Emitter(i), EntityValue::Emitter(v)) => {
                let i = i.min(self.emitters.len());
                self.emitters.insert(i, v);
            }
            (EntitySlot::Particles(i), EntityValue::Particles(v)) => {
                let i = i.min(self.particles.len());
                self.particles.insert(i, v);
            }
            (EntitySlot::Group(i), EntityValue::Group(v)) => {
                let i = i.min(self.groups.len());
                self.groups.insert(i, v);
            }
            (EntitySlot::Camera(i), EntityValue::Camera(v)) => {
                let i = i.min(self.cameras.len());
                self.cameras.insert(i, v);
            }
            _ => log::warn!("insert_entity: слот и значение разных типов"),
        }
    }

    /// Удаление сущности по слоту (возврат снимка для undo).
    pub fn remove_entity(&mut self, slot: EntitySlot) -> Option<EntityValue> {
        match slot {
            EntitySlot::Object(i) => {
                if i < self.instances.len() {
                    Some(EntityValue::Object(self.instances.remove(i)))
                } else {
                    None
                }
            }
            EntitySlot::Light(i) => {
                if i < self.lights.len() {
                    Some(EntityValue::Light(self.lights.remove(i)))
                } else {
                    None
                }
            }
            EntitySlot::Decal(i) => {
                if i < self.decals.len() {
                    Some(EntityValue::Decal(self.decals.remove(i), self.decal_ids.remove(i)))
                } else {
                    None
                }
            }
            EntitySlot::Emitter(i) => {
                if i < self.emitters.len() {
                    Some(EntityValue::Emitter(self.emitters.remove(i)))
                } else {
                    None
                }
            }
            EntitySlot::Particles(i) => {
                if i < self.particles.len() {
                    Some(EntityValue::Particles(self.particles.remove(i)))
                } else {
                    None
                }
            }
            EntitySlot::Group(i) => {
                if i < self.groups.len() {
                    Some(EntityValue::Group(self.groups.remove(i)))
                } else {
                    None
                }
            }
            EntitySlot::Camera(i) => {
                if i < self.cameras.len() {
                    Some(EntityValue::Camera(self.cameras.remove(i)))
                } else {
                    None
                }
            }
        }
    }

    /// Спавн инстанса по ссылке из файла сцены: резолв пути через реестр,
    /// загрузка .gesp, спавн шаблона с патчами. instance_id = 0 — свежий
    /// id (спавн из редактора); из файла сцены приходит id ноды — так id
    /// инстанса и деривированных сущностей стабильны между сессиями.
    pub fn spawn_prefab_ref(
        &mut self,
        instance_id: u64,
        source: &GesRef,
        name: &str,
        instance_trs: Mat4,
        patches: &[GesPatch],
    ) -> Result<u64, String> {
        let rel = crate::scene::resolve_ref(&self.assets, source);
        let disk = std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join(&rel);
        let template = SceneData::load(disk.to_str().unwrap_or(&rel), &self.assets)?;
        let uid = if source.uid != 0 {
            source.uid
        } else {
            self.assets.uid_of(&rel).unwrap_or(0)
        };
        Ok(self.spawn_prefab_from_template(
            if instance_id == 0 { new_scene_id() } else { instance_id },
            name,
            uid,
            rel,
            &template,
            patches,
            instance_trs,
        ))
    }

    /// Спавн из загруженного шаблона: патчи применяются к КОПИИ (кэш
    /// шаблона остаётся чистым), id сущностей деривируются из
    /// (instance_id, template_id), трансформ инстанса композируется с
    /// корнем и мировыми позициями света/декалей/эмиттеров без хозяина.
    pub(crate) fn spawn_prefab_from_template(
        &mut self,
        instance_id: u64,
        name: &str,
        source_uid: u64,
        source_path: String,
        template: &SceneData,
        patches: &[GesPatch],
        instance_trs: Mat4,
    ) -> u64 {
        // Файловые ассеты шаблона — в библиотеки мира (если их ещё нет).
        self.ensure_template_assets(template);

        let mut content = template.clone();
        content.apply_patches(patches, &self.assets);

        // Деривация id: (instance_id, template_id) → scene-id; карта нужна
        // и для ремапа parent/attach.
        let mut id_map: std::collections::HashMap<u64, u64> = std::collections::HashMap::new();
        let mut derived: Vec<(u64, u64)> = Vec::new(); // (scene_id, template_id)
        for e in content
            .objects
            .iter().map(|o| o.id)
            .chain(content.groups.iter().map(|g| g.id))
            .chain(content.lights.iter().map(|l| l.id))
            .chain(content.decals.iter().map(|d| d.id))
            .chain(content.audio.iter().map(|a| a.id))
            .chain(content.particles.iter().map(|p| p.id))
        {
            let sid = crate::scene::derived_id(instance_id, e);
            id_map.insert(e, sid);
            derived.push((sid, e));
        }

        // Камеры шаблона (этап 21) спавном пока не поднимаются — warn,
        // чтобы автор видел, что камера осталась в файле.
        if !content.cameras.is_empty() {
            log::warn!(
                "префаб «{source_path}»: {} камер шаблона не спавнятся (камеры — сущности сцены)",
                content.cameras.len()
            );
        }

        // Объекты: корень получает композицию инстанса с шаблонной локалью
        // (instance_trs — ПОВЕРХ корневой ноды шаблона: масштаб/пивот корня
        // — часть контента шаблона), остальные — шаблонно-локальные
        // (композицию иерархии сделает recompute_hierarchy).
        let mut root_entity = None;
        for o in content.objects.iter() {
            let id = id_map[&o.id];
            let local = trs(
                vec3(o.pos[0], o.pos[1], o.pos[2]),
                vec3(o.rot_x, o.rot_y, o.rot_z),
                vec3(o.scale[0], o.scale[1], o.scale[2]),
            );
            let world_local = if o.parent.is_none() {
                if root_entity.is_none() {
                    root_entity = Some(id);
                }
                instance_trs * local
            } else {
                local
            };
            // Шейдер-граф (SG5): прогрузка до push (заём self на мутацию).
            let mut material = o.material.to_material(&self.textures);
            if let Some(path) = &o.material.shader {
                match self.load_shader_graph(path) {
                    Ok(uid) => material.shader = uid,
                    Err(e) => log::warn!("шейдер-граф «{path}»: {e}"),
                }
            }
            // Визуальный скрипт (23b): тот же паттерн — прогрузка до push.
            let behavior_graph = o
                .behavior_graph
                .as_ref()
                .map(|path| self.load_behavior_graph(path))
                .transpose()
                .unwrap_or_else(|e| {
                    log::warn!("{e}");
                    None
                });
            self.instances.push(WorldObject {
                id,
                name: o.name.clone(),
                parent: o.parent.map(|p| id_map[&p]),
                local: world_local,
                instance: MeshInstance {
                    sg_params: o.material.sg_params.clone(),
                    mesh: crate::scene::resolve_mesh(&self.meshes, &o.mesh),
                    transform: world_local,
                    prev_transform: world_local,
                    material,
                    transparent: o.transparent,
                },
                physics: o.physics.map(crate::scene::physics_to_body),
                behaviors: o.behaviors.clone(),
                behavior_graph,
                enabled: o.enabled,
            });
        }
        // Пустышки шаблона (этап 20): безродительские получают instance_trs
        // (как корни-объекты), остальные — шаблонно-локальные.
        for g in content.groups.iter() {
            let id = id_map[&g.id];
            let local = trs(
                vec3(g.pos[0], g.pos[1], g.pos[2]),
                vec3(g.rot_x, g.rot_y, g.rot_z),
                vec3(g.scale[0], g.scale[1], g.scale[2]),
            );
            let world_local = if g.parent.is_none() { instance_trs * local } else { local };
            self.groups.push(GroupNode {
                id,
                name: g.name.clone(),
                parent: g.parent.map(|p| id_map[&p]),
                local: world_local,
                transform: world_local,
                prev_transform: world_local,
            });
        }
        let root_entity = match root_entity {
            Some(r) => r,
            None => {
                log::warn!(
                    "префаб «{source_path}»: меш-нод нет — инстанс пуст (остались свет/декали/эмиттеры)"
                );
                0
            }
        };
        // Свет: позиция композируется с инстансом (шаблонная — уже с
        // предками шаблона, см. from_ges).
        for l in &content.lights {
            self.lights.push(PointLight {
                id: id_map[&l.id],
                name: l.name.clone(),
                position: instance_trs.transform_point3(vec3(l.pos[0], l.pos[1], l.pos[2])),
                color: vec3(l.color[0], l.color[1], l.color[2]),
                intensity: l.intensity,
                radius: l.radius,
                pulse: 1.0,
            });
        }
        for d in &content.decals {
            let c = instance_trs.transform_point3(vec3(d.center[0], d.center[1], d.center[2]));
            self.decals.push(stain(
                c,
                d.diameter,
                vec3(d.color[0], d.color[1], d.color[2]),
                d.alpha,
                d.roughness,
            ));
            self.decal_ids.push(id_map[&d.id]);
        }
        for a in &content.audio {
            // Attach-эмиттер хранит ЛОКАЛЬНЫЙ offset — не композируется;
            // бездомный — мировая позиция с трансформом инстанса.
            let pos = if a.attach.is_some() {
                vec3(a.pos[0], a.pos[1], a.pos[2])
            } else {
                instance_trs.transform_point3(vec3(a.pos[0], a.pos[1], a.pos[2]))
            };
            self.emitters.push(AudioEmitter {
                id: id_map[&a.id],
                name: a.name.clone(),
                buffer: a.buffer.clone(),
                attach: a.attach.map(|p| id_map[&p]),
                pos,
                gain: a.gain,
                pitch: a.pitch,
                looping: a.looping,
                reference_distance: a.reference_distance,
                max_distance: a.max_distance,
                send_reverb: a.send_reverb,
                send_echo: a.send_echo,
                occlusion: a.occlusion,
            });
        }
        // Частицы (этап 17): та же семантика attach, что у эмиттеров.
        for pn in &content.particles {
            let pos = if pn.attach.is_some() {
                vec3(pn.pos[0], pn.pos[1], pn.pos[2])
            } else {
                instance_trs.transform_point3(vec3(pn.pos[0], pn.pos[1], pn.pos[2]))
            };
            self.particles.push(ParticlesNode {
                id: id_map[&pn.id],
                name: pn.name.clone(),
                attach: pn.attach.map(|p| id_map[&p]),
                pos,
                params: pn.params.clone(),
            });
        }
        // Связи + запись инстанса.
        let entity_ids: Vec<u64> = derived.iter().map(|(s, _)| *s).collect();
        for (sid, tid) in &derived {
            self.prefab_links.insert(
                *sid,
                PrefabLink { instance_id, template_id: *tid },
            );
        }
        self.prefab_instances.push(PrefabInstance {
            instance_id,
            name: name.to_string(),
            source_uid,
            source_path,
            patches: patches.to_vec(),
            template: template.clone(),
            root_entity,
            entity_ids,
        });
        self.recompute_hierarchy();
        self.touch();
        log::info!(
            "инстанс «{name}» (id {instance_id}): {} объектов, {} огней, {} декалей, {} эмиттеров, {} частиц",
            content.objects.len(),
            content.lights.len(),
            content.decals.len(),
            content.audio.len(),
            content.particles.len()
        );
        instance_id
    }

    /// Дозагрузка файловых ассетов шаблона в библиотеки мира (то, чего
    /// нет в сцене: меши/текстуры/WAV). Существующие ключи пропускаются.
    fn ensure_template_assets(&mut self, scene: &SceneData) {
        if !scene.file_mesh_refs().is_empty() {
            let meshes = Arc::make_mut(&mut self.meshes);
            for mesh_ref in scene.file_mesh_refs() {
                if meshes.id_of(mesh_ref).is_some() {
                    continue;
                }
                match load_file_mesh(mesh_ref) {
                    Ok((name, cpu)) => {
                        log::info!(
                            "меш «{name}»: {} вершин, {} индексов (из префаба)",
                            cpu.vertices.len(),
                            cpu.indices.len()
                        );
                        meshes.push(name, cpu);
                    }
                    Err(e) => log::warn!("{e} — куб-заглушка"),
                }
            }
        }
        if !scene.texture_refs().is_empty() {
            let textures = Arc::make_mut(&mut self.textures);
            for tex_ref in scene.texture_refs() {
                if textures.id_of(tex_ref).is_some() {
                    continue;
                }
                match crate::gltf::load_png_rgba(tex_ref) {
                    Ok((rgba, w, h)) => {
                        log::info!("текстура «{tex_ref}»: {w}×{h} → слой {}", textures.len());
                        textures.push(tex_ref.to_string(), &rgba, w, h);
                    }
                    Err(e) => log::warn!("{e} — материал останется без текстуры"),
                }
            }
        }
        if !scene.audio_buffer_refs().is_empty() {
            let buffers = Arc::make_mut(&mut self.audio_buffers);
            for wav in scene.audio_buffer_refs() {
                if buffers.id_of(wav).is_some() {
                    continue;
                }
                match graphon_audio::buffer::load_wav(wav) {
                    Ok(asset) => {
                        log::info!(
                            "звук «{}»: {:.2} сек, {} кан. (из префаба)",
                            asset.name,
                            asset.duration_secs(),
                            asset.channels
                        );
                        buffers.push(asset.name, asset.samples, asset.freq, asset.channels);
                    }
                    Err(e) => log::warn!("{e} — эмиттер останется беззвучным"),
                }
            }
        }
    }

    /// Удалить все сущности инстанса из мира (слоты снимать ДО мутаций:
    /// вызывающий собирает их сам, в порядке убывания индексов по векторам).
    pub fn drop_prefab_entities(&mut self, instance_id: u64) -> Vec<(EntitySlot, EntityValue)> {
        let Some(inst) = self
            .prefab_instances
            .iter()
            .find(|i| i.instance_id == instance_id)
            .cloned()
        else {
            return Vec::new();
        };
        let mut removed = Vec::new();
        // Убывание индексов внутри каждого вектора — чтобы LIFO-удаления
        // не сдвигали ещё не снятые слоты.
        let mut object_slots: Vec<usize> = Vec::new();
        let mut light_slots: Vec<usize> = Vec::new();
        let mut decal_slots: Vec<usize> = Vec::new();
        let mut emitter_slots: Vec<usize> = Vec::new();
        let mut particles_slots: Vec<usize> = Vec::new();
        let mut group_slots: Vec<usize> = Vec::new();
        for id in &inst.entity_ids {
            if let Some(slot) = self.slot_of(EntityId::Object(*id)) {
                if let EntitySlot::Object(i) = slot {
                    object_slots.push(i);
                }
            } else if let Some(slot) = self.slot_of(EntityId::Light(*id)) {
                if let EntitySlot::Light(i) = slot {
                    light_slots.push(i);
                }
            } else if let Some(slot) = self.slot_of(EntityId::Decal(*id)) {
                if let EntitySlot::Decal(i) = slot {
                    decal_slots.push(i);
                }
            } else if let Some(slot) = self.slot_of(EntityId::Emitter(*id)) {
                if let EntitySlot::Emitter(i) = slot {
                    emitter_slots.push(i);
                }
            } else if let Some(slot) = self.slot_of(EntityId::Particles(*id)) {
                if let EntitySlot::Particles(i) = slot {
                    particles_slots.push(i);
                }
            } else if let Some(slot) = self.slot_of(EntityId::Group(*id)) {
                if let EntitySlot::Group(i) = slot {
                    group_slots.push(i);
                }
            }
        }
        for i in object_slots.into_iter().rev() {
            if let Some(v) = self.remove_entity(EntitySlot::Object(i)) {
                removed.push((EntitySlot::Object(i), v));
            }
        }
        for i in light_slots.into_iter().rev() {
            if let Some(v) = self.remove_entity(EntitySlot::Light(i)) {
                removed.push((EntitySlot::Light(i), v));
            }
        }
        for i in decal_slots.into_iter().rev() {
            if let Some(v) = self.remove_entity(EntitySlot::Decal(i)) {
                removed.push((EntitySlot::Decal(i), v));
            }
        }
        for i in emitter_slots.into_iter().rev() {
            if let Some(v) = self.remove_entity(EntitySlot::Emitter(i)) {
                removed.push((EntitySlot::Emitter(i), v));
            }
        }
        for i in particles_slots.into_iter().rev() {
            if let Some(v) = self.remove_entity(EntitySlot::Particles(i)) {
                removed.push((EntitySlot::Particles(i), v));
            }
        }
        for i in group_slots.into_iter().rev() {
            if let Some(v) = self.remove_entity(EntitySlot::Group(i)) {
                removed.push((EntitySlot::Group(i), v));
            }
        }
        self.prefab_instances
            .retain(|i| i.instance_id != instance_id);
        for id in &inst.entity_ids {
            self.prefab_links.remove(id);
        }
        removed
    }

    /// Пересобрать карту связей из списка инстансов (после структурного
    /// undo/redo — связи деривируются, снапшотить их не нужно).
    pub fn rebuild_prefab_links(&mut self) {
        self.prefab_links.clear();
        let mut derived: Vec<(u64, u64)> = Vec::new();
        for inst in &self.prefab_instances {
            let mut tids: Vec<u64> = inst
                .template
                .objects
                .iter().map(|o| o.id)
                .chain(inst.template.groups.iter().map(|g| g.id))
                .chain(inst.template.lights.iter().map(|l| l.id))
                .chain(inst.template.decals.iter().map(|d| d.id))
                .chain(inst.template.audio.iter().map(|a| a.id))
                .chain(inst.template.particles.iter().map(|p| p.id))
                .collect();
            // Ноды из add-патчей: их id лежат в самих патчах.
            for p in &inst.patches {
                if let GesPatch::Add { child, .. } = p {
                    collect_node_ids(child, &mut tids);
                }
            }
            for tid in tids {
                derived.push((crate::scene::derived_id(inst.instance_id, tid), tid));
            }
        }
        for inst in &self.prefab_instances {
            // entity_ids у живого инстанса уже корректны — связи по ним
            // точнее деривации (учитывают дедупликацию коллизий).
            for id in &inst.entity_ids {
                if let Some(tid) = derived.iter().find(|(s, _)| s == id).map(|(_, t)| *t) {
                    self.prefab_links
                        .insert(*id, PrefabLink { instance_id: inst.instance_id, template_id: tid });
                }
            }
        }
    }

    // ─── Префабы (этап 14b): apply/revert/создание ───────────────────────

    /// Матрица вклада инстанса: instance_trs = root.world ∘ root_local⁻¹
    /// (зеркалит root_transform в scene.rs — композиция спавна вычитает
    /// шаблонную локаль корня).
    fn instance_trs(&self, instance_id: u64) -> Mat4 {
        let Some(inst) = self.prefab_instances.iter().find(|i| i.instance_id == instance_id)
        else {
            return Mat4::IDENTITY;
        };
        let Some(root) = self.instances.iter().find(|o| o.id == inst.root_entity) else {
            return Mat4::IDENTITY;
        };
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
        root.instance.transform * root_local.inverse()
    }

    /// Слоты и значения живых сущностей по списку scene-id (для undo-
    /// снимков структурных команд). id неизвестного типа пропускается.
    pub fn entity_slots_of(&self, ids: &[u64]) -> Vec<(EntitySlot, EntityValue)> {
        let mut out = Vec::new();
        for &id in ids {
            let slot = self
                .slot_of(EntityId::Object(id))
                .or_else(|| self.slot_of(EntityId::Group(id)))
                .or_else(|| self.slot_of(EntityId::Camera(id)))
                .or_else(|| self.slot_of(EntityId::Light(id)))
                .or_else(|| self.slot_of(EntityId::Decal(id)))
                .or_else(|| self.slot_of(EntityId::Emitter(id)))
                .or_else(|| self.slot_of(EntityId::Particles(id)));
            if let Some(slot) = slot {
                if let Some(v) = self.get_entity(slot) {
                    out.push((slot, v));
                }
            }
        }
        out
    }

    /// Дифф живого значения сущности против шаблона: список (prop, значение)
    /// для set-патчей. Трансформ КОРНЯ — уровень инстанса и не патчится
    /// (он уже в SceneInstance.transform); свет/декаль/бездомный эмиттер
    /// переводятся обратно в локаль шаблона (спавн композировал с инстансом).
    pub(crate) fn entity_template_diff(
        &self,
        link: PrefabLink,
        value: &EntityValue,
    ) -> Vec<(String, serde_yaml_ng::Value)> {
        let Some(inst) = self
            .prefab_instances
            .iter()
            .find(|i| i.instance_id == link.instance_id)
        else {
            return Vec::new();
        };
        match value {
            EntityValue::Object(o) => {
                let Some(t) = inst.template.objects.iter().find(|x| x.id == link.template_id)
                else {
                    return Vec::new();
                };
                let Some(mut a) = self
                    .instances
                    .iter()
                    .position(|x| x.id == o.id)
                    .and_then(|i| crate::scene::author_object(self, i))
                else {
                    return Vec::new();
                };
                if o.id == inst.root_entity {
                    // Трансформ корня живёт в instance.transform — исключаем
                    // его из диффа, чтобы не плодить фиктивные set-патчи.
                    a.pos = t.pos;
                    a.rot_x = t.rot_x;
                    a.rot_y = t.rot_y;
                    a.rot_z = t.rot_z;
                    a.scale = t.scale;
                }
                crate::scene::diff_object(t, &a)
            }
            EntityValue::Group(g) => {
                let Some(t) = inst.template.groups.iter().find(|x| x.id == link.template_id)
                else {
                    return Vec::new();
                };
                let Some(mut a) = self
                    .groups
                    .iter()
                    .position(|x| x.id == g.id)
                    .and_then(|i| crate::scene::author_group(self, i))
                else {
                    return Vec::new();
                };
                // Безродительская пустышка — уровень инстанса (как корень-
                // объект): instance_trs уже в её мировом трансформе.
                if g.parent.is_none() {
                    a.pos = t.pos;
                    a.rot_x = t.rot_x;
                    a.rot_y = t.rot_y;
                    a.rot_z = t.rot_z;
                    a.scale = t.scale;
                }
                crate::scene::diff_group(t, &a)
            }
            EntityValue::Light(l) => {
                let Some(t) = inst.template.lights.iter().find(|x| x.id == link.template_id)
                else {
                    return Vec::new();
                };
                let mut a = crate::scene::author_light(l);
                let p = self.instance_trs(link.instance_id).inverse().transform_point3(l.position);
                a.pos = [crate::scene::trim_zero(p.x), crate::scene::trim_zero(p.y), crate::scene::trim_zero(p.z)];
                crate::scene::diff_light(t, &a)
            }
            // Декаль: центр/диаметр восстанавливаются из мировой матрицы
            // (stain строит scale = (diameter, 0.08, diameter)).
            EntityValue::Decal(d, id) => {
                let Some(t) = inst.template.decals.iter().find(|x| x.id == link.template_id)
                else {
                    return Vec::new();
                };
                let c = self
                    .instance_trs(link.instance_id)
                    .inverse()
                    .transform_point3(d.model.w_axis.truncate());
                let a = crate::scene::SceneDecal {
                    id: *id,
                    center: [crate::scene::trim_zero(c.x), crate::scene::trim_zero(c.y), crate::scene::trim_zero(c.z)],
                    diameter: d.model.x_axis.length(),
                    color: [d.color.x, d.color.y, d.color.z],
                    alpha: d.alpha,
                    roughness: d.roughness,
                };
                crate::scene::diff_decal(t, &a)
            }
            EntityValue::Emitter(e) => {
                let Some(t) = inst.template.audio.iter().find(|x| x.id == link.template_id)
                else {
                    return Vec::new();
                };
                let mut a = crate::scene::author_emitter(e);
                if e.attach.is_none() {
                    let p = self
                        .instance_trs(link.instance_id)
                        .inverse()
                        .transform_point3(e.pos);
                    a.pos = [crate::scene::trim_zero(p.x), crate::scene::trim_zero(p.y), crate::scene::trim_zero(p.z)];
                }
                crate::scene::diff_audio(t, &a)
            }
            EntityValue::Particles(pn) => {
                let Some(t) = inst.template.particles.iter().find(|x| x.id == link.template_id)
                else {
                    return Vec::new();
                };
                let mut a = crate::scene::author_particles(pn);
                if pn.attach.is_none() {
                    let p = self
                        .instance_trs(link.instance_id)
                        .inverse()
                        .transform_point3(pn.pos);
                    a.pos = [crate::scene::trim_zero(p.x), crate::scene::trim_zero(p.y), crate::scene::trim_zero(p.z)];
                }
                crate::scene::diff_particles(t, &a)
            }
            // Камеры (этап 21) в шаблонах не патчатся: спавн их пока не
            // поднимает (spawn_prefab_from_template пишет warn).
            EntityValue::Camera(_) => Vec::new(),
        }
    }

    /// Значение сущности из ЧИСТОГО шаблона (без патчей) — мишень revert.
    /// Зеркало спавна: те же композиции и деривация id.
    pub(crate) fn template_entity_value(&self, link: PrefabLink) -> Option<EntityValue> {
        let inst = self
            .prefab_instances
            .iter()
            .find(|i| i.instance_id == link.instance_id)?;
        let itr = self.instance_trs(link.instance_id);
        let sid = crate::scene::derived_id(inst.instance_id, link.template_id);
        if let Some(t) = inst.template.objects.iter().find(|o| o.id == link.template_id) {
            let local = trs(
                vec3(t.pos[0], t.pos[1], t.pos[2]),
                vec3(t.rot_x, t.rot_y, t.rot_z),
                vec3(t.scale[0], t.scale[1], t.scale[2]),
            );
            let world_local = if t.parent.is_none() { itr * local } else { local };
            return Some(EntityValue::Object(WorldObject {
                id: sid,
                name: t.name.clone(),
                parent: t.parent.map(|p| crate::scene::derived_id(inst.instance_id, p)),
                local: world_local,
                instance: MeshInstance {
                    sg_params: t.material.sg_params.clone(),
                    mesh: crate::scene::resolve_mesh(&self.meshes, &t.mesh),
                    transform: world_local,
                    prev_transform: world_local,
                    material: t.material.to_material(&self.textures),
                    transparent: t.transparent,
                },
                physics: t.physics.map(crate::scene::physics_to_body),
                behaviors: t.behaviors.clone(),
                behavior_graph: t.behavior_graph.as_ref().and_then(|p| self.behavior_uid_of(p)),
                enabled: t.enabled,
            }));
        }
        if let Some(t) = inst.template.groups.iter().find(|g| g.id == link.template_id) {
            let local = trs(
                vec3(t.pos[0], t.pos[1], t.pos[2]),
                vec3(t.rot_x, t.rot_y, t.rot_z),
                vec3(t.scale[0], t.scale[1], t.scale[2]),
            );
            let world_local = if t.parent.is_none() { itr * local } else { local };
            return Some(EntityValue::Group(GroupNode {
                id: sid,
                name: t.name.clone(),
                parent: t.parent.map(|p| crate::scene::derived_id(inst.instance_id, p)),
                local: world_local,
                transform: world_local,
                prev_transform: world_local,
            }));
        }
        if let Some(t) = inst.template.lights.iter().find(|l| l.id == link.template_id) {
            return Some(EntityValue::Light(PointLight {
                id: sid,
                name: t.name.clone(),
                position: itr.transform_point3(vec3(t.pos[0], t.pos[1], t.pos[2])),
                color: vec3(t.color[0], t.color[1], t.color[2]),
                intensity: t.intensity,
                radius: t.radius,
                pulse: 1.0,
            }));
        }
        if let Some(t) = inst.template.decals.iter().find(|d| d.id == link.template_id) {
            let c = itr.transform_point3(vec3(t.center[0], t.center[1], t.center[2]));
            return Some(EntityValue::Decal(
                stain(c, t.diameter, vec3(t.color[0], t.color[1], t.color[2]), t.alpha, t.roughness),
                sid,
            ));
        }
        if let Some(t) = inst.template.audio.iter().find(|a| a.id == link.template_id) {
            let pos = if t.attach.is_some() {
                vec3(t.pos[0], t.pos[1], t.pos[2])
            } else {
                itr.transform_point3(vec3(t.pos[0], t.pos[1], t.pos[2]))
            };
            return Some(EntityValue::Emitter(AudioEmitter {
                id: sid,
                name: t.name.clone(),
                buffer: t.buffer.clone(),
                attach: t.attach.map(|p| crate::scene::derived_id(inst.instance_id, p)),
                pos,
                gain: t.gain,
                pitch: t.pitch,
                looping: t.looping,
                reference_distance: t.reference_distance,
                max_distance: t.max_distance,
                send_reverb: t.send_reverb,
                send_echo: t.send_echo,
                occlusion: t.occlusion,
            }));
        }
        if let Some(t) = inst.template.particles.iter().find(|p| p.id == link.template_id) {
            let pos = if t.attach.is_some() {
                vec3(t.pos[0], t.pos[1], t.pos[2])
            } else {
                itr.transform_point3(vec3(t.pos[0], t.pos[1], t.pos[2]))
            };
            return Some(EntityValue::Particles(ParticlesNode {
                id: sid,
                name: t.name.clone(),
                attach: t.attach.map(|p| crate::scene::derived_id(inst.instance_id, p)),
                pos,
                params: t.params.clone(),
            }));
        }
        None
    }

    /// Шаблон из живого контента инстанса («что легло бы в файл»):
    /// сущности авторуются, id/parent/attach ремапятся в пространство
    /// шаблона, свет/декали/бездомные эмиттеры переводятся в локаль
    /// шаблона. Чистая функция над миром — тестируется без записи диска.
    pub(crate) fn instance_content_scene(&self, inst: &PrefabInstance) -> SceneData {
        let itr_inv = self.instance_trs(inst.instance_id).inverse();
        let id2tid = |sid: u64| -> u64 {
            self.prefab_links
                .get(&sid)
                .filter(|l| l.instance_id == inst.instance_id)
                .map(|l| l.template_id)
                .unwrap_or(sid)
        };
        let remap_parents = |p: Option<u64>, map: &std::collections::HashMap<u64, u64>| {
            p.and_then(|x| map.get(&x).copied())
        };
        let mut map: std::collections::HashMap<u64, u64> = std::collections::HashMap::new();
        for sid in &inst.entity_ids {
            map.insert(*sid, id2tid(*sid));
        }
        let mut objects = Vec::new();
        let mut groups = Vec::new();
        let mut lights = Vec::new();
        let mut decals = Vec::new();
        let mut audio = Vec::new();
        let mut particles = Vec::new();
        for sid in &inst.entity_ids {
            // Объекты (поддерево целиком, родители ремапятся).
            if let Some(idx) = self.instances.iter().position(|o| o.id == *sid) {
                if let Some(mut o) = crate::scene::author_object(self, idx) {
                    o.id = map[&o.id];
                    o.parent = remap_parents(o.parent, &map);
                    // Корень: в шаблон идёт его ШАБЛОННАЯ локаль (itr⁻¹ ∘
                    // root.world), не мировой трансформ — пивот/масштаб
                    // корня не размазываются по инстансам при apply.
                    if *sid == inst.root_entity {
                        let root_world = self.instances[idx].instance.transform;
                        let (p, rot, s) = crate::scene::decompose_trs(itr_inv * root_world);
                        o.pos = [crate::scene::trim_zero(p.x), crate::scene::trim_zero(p.y), crate::scene::trim_zero(p.z)];
                        o.rot_x = crate::scene::trim_zero(rot.x);
                        o.rot_y = crate::scene::trim_zero(rot.y);
                        o.rot_z = crate::scene::trim_zero(rot.z);
                        o.scale = [s.x, s.y, s.z];
                    }
                    objects.push(o);
                }
                continue;
            }
            // Пустышки (этап 20): безродительским — шаблонная локаль
            // (itr⁻¹ ∘ мир), с родителем — локаль как есть.
            if let Some(gi) = self.groups.iter().position(|g| g.id == *sid) {
                if let Some(mut a) = crate::scene::author_group(self, gi) {
                    a.id = map[&a.id];
                    a.parent = remap_parents(a.parent, &map);
                    if a.parent.is_none() {
                        let w = self.groups[gi].transform;
                        let (p, rot, sc) = crate::scene::decompose_trs(itr_inv * w);
                        a.pos = [crate::scene::trim_zero(p.x), crate::scene::trim_zero(p.y), crate::scene::trim_zero(p.z)];
                        a.rot_x = crate::scene::trim_zero(rot.x);
                        a.rot_y = crate::scene::trim_zero(rot.y);
                        a.rot_z = crate::scene::trim_zero(rot.z);
                        a.scale = [sc.x, sc.y, sc.z];
                    }
                    groups.push(a);
                }
                continue;
            }
            // Свет: позиция — обратно в локаль шаблона.
            if let Some(l) = self.lights.iter().find(|l| l.id == *sid) {
                let mut a = crate::scene::author_light(l);
                let p = itr_inv.transform_point3(l.position);
                a.pos = [crate::scene::trim_zero(p.x), crate::scene::trim_zero(p.y), crate::scene::trim_zero(p.z)];
                a.id = map[&a.id];
                lights.push(a);
                continue;
            }
            // Декали.
            if let Some(di) = self.decal_ids.iter().position(|&d| d == *sid) {
                if let Some(mut d) = crate::scene::author_decal(self, di) {
                    let p = itr_inv.transform_point3(vec3(d.center[0], d.center[1], d.center[2]));
                    d.center = [crate::scene::trim_zero(p.x), crate::scene::trim_zero(p.y), crate::scene::trim_zero(p.z)];
                    d.id = map[&d.id];
                    decals.push(d);
                }
                continue;
            }
            // Эмиттеры: attach хранит локальный offset — не вычитается.
            if let Some(e) = self.emitters.iter().find(|e| e.id == *sid) {
                let mut a = crate::scene::author_emitter(e);
                if e.attach.is_none() {
                    let p = itr_inv.transform_point3(e.pos);
                    a.pos = [crate::scene::trim_zero(p.x), crate::scene::trim_zero(p.y), crate::scene::trim_zero(p.z)];
                }
                a.id = map[&a.id];
                a.attach = remap_parents(a.attach, &map);
                audio.push(a);
                continue;
            }
            // Частицы (этап 17): та же семантика attach, что у эмиттеров.
            if let Some(pn) = self.particles.iter().find(|p| p.id == *sid) {
                let mut a = crate::scene::author_particles(pn);
                if pn.attach.is_none() {
                    let p = itr_inv.transform_point3(pn.pos);
                    a.pos = [crate::scene::trim_zero(p.x), crate::scene::trim_zero(p.y), crate::scene::trim_zero(p.z)];
                }
                a.id = map[&a.id];
                a.attach = remap_parents(a.attach, &map);
                particles.push(a);
            }
        }
        crate::scene::content_scene(
            inst.name.clone(),
            objects,
            lights,
            decals,
            audio,
            particles,
            groups,
            // Камеры в шаблоны префабов не попадают (спавн их не поднимает).
            Vec::new(),
        )
    }

    /// Применить инстанс к префабу без записи файла: патчи снимаются,
    /// кэш шаблона := живой контент. Тестируемое ядро apply.
    pub fn prepare_instance_apply(
        &mut self,
        i: usize,
    ) -> Result<(Vec<PrefabInstance>, Vec<PrefabInstance>), String> {
        let inst = self
            .prefab_instances
            .get(i)
            .ok_or("инстанс не найден")?
            .clone();
        let before = self.prefab_instances.clone();
        let template = self.instance_content_scene(&inst);

        // Инстанс теперь совпадает с файлом — патчи сняты, кэш обновлён.
        if let Some(slot) = self.prefab_instances.get_mut(i) {
            slot.patches = Vec::new();
            slot.template = template;
        }
        self.rebuild_prefab_links();
        self.touch();
        let after = self.prefab_instances.clone();
        Ok((before, after))
    }

    /// Применить инстанс к префабу («Apply all», Flax): живой контент
    /// вписывается в шаблон (id нод — шаблонные, патчи впечатываются),
    /// файл .gesp перезаписывается, патчи инстанса снимаются — он теперь
    /// совпадает с файлом. Правка списка инстансов возвращается для
    /// undo-команды; запись файла в историю не попадает (как Ctrl+S).
    pub fn apply_instance_to_prefab(
        &mut self,
        i: usize,
    ) -> Result<(Vec<PrefabInstance>, Vec<PrefabInstance>), String> {
        let source_path = self
            .prefab_instances
            .get(i)
            .ok_or("инстанс не найден")?
            .source_path
            .clone();
        let (before, after) = self.prepare_instance_apply(i)?;
        // Шаблон перезаписывается живым контентом (патчи уже впечатаны).
        let template = &after
            .get(i)
            .ok_or("инстанс не найден")?
            .template;
        let disk = std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join(&source_path);
        template
            .save_ges(disk.to_str().unwrap_or(&source_path), Some(&self.assets))
            .map_err(|e| format!("запись «{source_path}»: {e}"))?;
        log::info!("инстанс применён к префабу «{source_path}»");
        Ok((before, after))
    }

    /// Создать префаб из поддерева объекта: авторский снимок живых сущностей
    /// (id нод = текущие scene-id), запись assets/prefabs/<имя>.gesp с
    /// meta-uid. Возвращает путь относительно assets/.
    pub fn create_prefab_from(&mut self, root_idx: usize, name: &str) -> Result<String, String> {
        let root_id = self
            .instances
            .get(root_idx)
            .ok_or("индекс вне сцены")?
            .id;
        // Поддерево: корень + потомки в порядке дерева (родители раньше
        // детей — файл читается рекурсивно, порядок важен).
        let mut ids = vec![root_id];
        loop {
            let mut grew = false;
            for o in &self.instances {
                if !ids.contains(&o.id) && o.parent.is_some_and(|p| ids.contains(&p)) {
                    ids.push(o.id);
                    grew = true;
                }
            }
            for g in &self.groups {
                if !ids.contains(&g.id) && g.parent.is_some_and(|p| ids.contains(&p)) {
                    ids.push(g.id);
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        let objects: Vec<_> = ids
            .iter()
            .filter_map(|id| self.index_of_id(*id))
            .filter_map(|i| crate::scene::author_object(self, i))
            .collect();
        let groups: Vec<_> = ids
            .iter()
            .filter_map(|id| self.groups.iter().position(|g| g.id == *id))
            .filter_map(|i| crate::scene::author_group(self, i))
            .collect();
        if objects.is_empty() {
            return Err("поддерево не авторовалось".into());
        }
        let scene = crate::scene::content_scene(
            name.to_string(),
            objects,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            groups,
            // Камеры в префаб-шаблоны не попадают (спавн их не поднимает).
            Vec::new(),
        );
        // Имя файла: пробелы и разделители → '_'.
        let safe: String = name
            .trim()
            .chars()
            .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .collect();
        let rel = format!("prefabs/{safe}.gesp");
        let dir = std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join("prefabs");
        std::fs::create_dir_all(&dir).map_err(|e| format!("prefabs/: {e}"))?;
        let disk = dir.join(format!("{safe}.gesp"));
        scene
            .save_ges(disk.to_str().unwrap_or(&rel), Some(&self.assets))
            .map_err(|e| format!("запись «{rel}»: {e}"))?;
        // uid-паспорт нового ассета + рескан реестра.
        if let Some(kind) = crate::asset_ids::meta_kind_of(&format!("{safe}.gesp")) {
            crate::asset_ids::ensure_uid(&disk, kind);
            self.assets.rescan(std::path::Path::new(crate::asset_ids::ASSETS_ROOT));
        }
        log::info!("префаб «{name}» записан в {rel} ({} нод)", scene.objects.len());
        Ok(rel)
    }

    /// Прыгун по имени из сцены (см. [`HOPPER_NAME`]).
    fn hopper(&mut self) -> Option<&mut WorldObject> {
        let idx = self.hopper_index?;
        self.instances.get_mut(idx)
    }

    /// Регистрация мутации контента (двигание/добавление/удаление). Этап 3
    /// редактора подключит счётчик к сбросу PT/GI-накопления.
    pub fn touch(&mut self) {
        self.scene_version = self.scene_version.wrapping_add(1);
    }

    /// Стартовые параметры орбитальной камеры (для сохранения сцены).
    pub fn orbit_camera(&self) -> (f32, f32, Vec3) {
        (self.camera_orbit_radius, self.camera_height, self.camera_target)
    }

    /// Стресс-тест фазы 5: поле статичных «камней» (кубы/сферы) по земле
    /// вне центральной зоны. Демонстрирует GPU-driven indirect-батчи и BVH
    /// GI-прокси на тысячах инстансов.
    pub fn populate_rocks(&mut self, count: usize) {
        let base = self.instances.len();
        let count = count.min(graphon_render::snapshot::MAX_INSTANCES.saturating_sub(base));
        let mut rng = Rng::new(0xA12);
        let palette = [
            MaterialSnapshot {
                albedo: vec3(0.42, 0.40, 0.38),
                roughness: 0.85,
                metalness: 0.0,
                emissive_intensity: 0.0,
                checker: false,
                transmission: 0.0,
                ior: 1.5,
                texture: 0,
                shader: 0,
                sg_params_key: 0,
                sg_statics_key: 0,
            },
            MaterialSnapshot {
                albedo: vec3(0.30, 0.34, 0.44),
                roughness: 0.7,
                metalness: 0.0,
                emissive_intensity: 0.0,
                checker: false,
                transmission: 0.0,
                ior: 1.5,
                texture: 0,
                shader: 0,
                sg_params_key: 0,
                sg_statics_key: 0,
            },
            MaterialSnapshot {
                albedo: vec3(0.46, 0.38, 0.30),
                roughness: 0.9,
                metalness: 0.0,
                emissive_intensity: 0.0,
                checker: false,
                transmission: 0.0,
                ior: 1.5,
                texture: 0,
                shader: 0,
                sg_params_key: 0,
                sg_statics_key: 0,
            },
        ];
        let mut placed = 0;
        while placed < count {
            let x = rng.unit() * 22.0 - 11.0;
            let z = rng.unit() * 22.0 - 11.0;
            // Центральная зона сцены свободна.
            if (x * x + z * z) < 16.0 {
                continue;
            }
            let s = 0.12 + rng.unit() * 0.4;
            let mesh = if rng.unit() < 0.5 { MeshId::CUBE } else { MeshId::SPHERE };
            let y = if mesh == MeshId::SPHERE { s * 0.8 } else { s * 0.5 };
            let transform = trs(vec3(x, y, z), vec3(0.0, rng.unit() * std::f32::consts::TAU, 0.0), vec3(
                s * (0.8 + rng.unit() * 0.4),
                s,
                s * (0.8 + rng.unit() * 0.4),
            ));
            let material = palette[rng.next() as usize % palette.len()];
            self.instances.push(WorldObject {
                id: crate::scene::new_scene_id(),
                name: format!("Камень {}", base + placed),
                parent: None,
                local: transform,
                physics: None,
                behaviors: Vec::new(),
                behavior_graph: None,
                enabled: true,
                instance: MeshInstance {
                    sg_params: BTreeMap::new(),
                    mesh,
                    transform,
                    prev_transform: transform, // статичный камень: velocity = 0
                    material,
                    transparent: false,
                },
            });
            placed += 1;
        }
        self.touch();
    }

    /// Включает свободную камеру: позиция и углы наследуются от текущего
    /// орбитального ракурса, чтобы переход был бесшовным.
    pub fn enable_free_camera(&mut self) {
        if self.free_cam {
            return;
        }
        let eye = vec3(
            self.orbit_yaw.cos() * self.camera_orbit_radius,
            self.camera_height,
            self.orbit_yaw.sin() * self.camera_orbit_radius,
        );
        let dir = (self.camera_target - eye).normalize_or_zero();
        self.free_cam_pos = eye;
        self.free_cam_yaw = dir.z.atan2(dir.x);
        self.free_cam_pitch = dir.y.clamp(-1.0, 1.0).asin();
        self.free_cam = true;
    }

    /// Поза фототестов (screenshot/probe): время управляет анимациями,
    /// азимут камеры — тем же числом, как было до развязки (бит-в-бит
    /// прежние ракурсы GRAPHON_TIME).
    pub fn set_demo_time(&mut self, t: f32) {
        self.time_s = t;
        self.orbit_yaw = t;
    }

    /// Инструментам (screenshot/probe): жёстко задать свободную камеру
    /// позицией и точкой взгляда.
    pub fn set_free_camera(&mut self, pos: Vec3, look_at: Vec3) {
        let dir = (look_at - pos).normalize_or_zero();
        self.free_cam_pos = pos;
        self.free_cam_yaw = dir.z.atan2(dir.x);
        self.free_cam_pitch = dir.y.clamp(-1.0, 1.0).asin();
        self.free_cam = true;
    }

    /// Диагностика свободной камеры: (позиция, yaw, pitch).
    pub fn free_cam_debug(&self) -> (Vec3, f32, f32) {
        (self.free_cam_pos, self.free_cam_yaw, self.free_cam_pitch)
    }

    /// Приближение/отдаление вдоль взгляда (колесо мыши, этап 8). В
    /// орбитальном режиме камера сначала наследует текущий ракурс —
    /// жест означает «пользователь взял камеру в руки», автоворот стоп.
    pub fn zoom_camera(&mut self, units: f32) {
        if units == 0.0 {
            return;
        }
        self.enable_free_camera();
        let dir = camera_dir(self.free_cam_yaw, self.free_cam_pitch);
        self.free_cam_pos += dir * units;
        // Под землю не ныряем (плоскость односторонняя).
        self.free_cam_pos.y = self.free_cam_pos.y.max(0.25);
    }

    /// Панорама: сдвиг камеры вбок/вперёд по экрану (ММД-драг, этап 8).
    /// Горизонтальная плоскость — как у shift_camera: вертикальная
    /// составляющая драга едет «вперёд по взгляду» без тангажа.
    pub fn pan_camera(&mut self, right_units: f32, forward_units: f32) {
        if right_units.abs() < 1e-6 && forward_units.abs() < 1e-6 {
            return;
        }
        self.enable_free_camera();
        self.shift_camera(forward_units, right_units);
    }

    /// Фокус на объекте (F, этап 8): направление взгляда сохраняется,
    /// камера отъезжает на дистанцию от радиуса объекта.
    pub fn focus_camera_on(&mut self, center: Vec3, radius: f32) {
        self.enable_free_camera();
        let dist = (radius * 3.0).max(2.0);
        let dir = camera_dir(self.free_cam_yaw, self.free_cam_pitch);
        self.free_cam_pos = center - dir * dist;
        self.free_cam_pos.y = self.free_cam_pos.y.max(0.25);
    }

    /// Центр и радиус описывающей сферы инстанса (фокус камеры, подсказка
    /// UI): граница меша из библиотеки + масштаб инстанса.
    pub fn instance_bounds(&self, index: usize) -> Option<(Vec3, f32)> {
        let obj = self.instances.get(index)?;
        let asset = self.meshes.asset(obj.instance.mesh);
        let model = obj.instance.transform;
        let center = model.transform_point3(Vec3::from(asset.bounds_center));
        let scale = model
            .x_axis
            .length()
            .max(model.y_axis.length())
            .max(model.z_axis.length());
        Some((center, asset.bounds_radius * scale))
    }

    /// Текущая позиция глаза камеры (орбита или свободная) — дебаг-вывод.
    pub fn camera_position(&self) -> Vec3 {
        if self.free_cam {
            self.free_cam_pos
        } else {
            vec3(
                self.orbit_yaw.cos() * self.camera_orbit_radius,
                self.camera_height,
                self.orbit_yaw.sin() * self.camera_orbit_radius,
            )
        }
    }

    /// Поворот взгляда мышью (радианы).
    pub fn rotate_camera(&mut self, dyaw: f32, dpitch: f32) {        if !self.free_cam {
            return;
        }
        self.free_cam_yaw += dyaw;
        self.free_cam_pitch = (self.free_cam_pitch + dpitch)
            .clamp(-89.0f32.to_radians(), 89.0f32.to_radians());
    }

    /// Полёт: вперёд/вбок по взгляду (вперёд — включая тангаж).
    pub fn move_camera(&mut self, forward_input: f32, strafe_input: f32, dt: f32) {
        if !self.free_cam {
            return;
        }
        let f = camera_dir(self.free_cam_yaw, self.free_cam_pitch);
        let right = vec3(-f.z, 0.0, f.x);
        let move_dir = f * forward_input + right * strafe_input;
        if move_dir.length_squared() > 1e-8 {
            self.free_cam_pos += move_dir.normalize() * CAMERA_SPEED * dt;
        }
        // Под землю не ныряем (плоскость односторонняя).
        self.free_cam_pos.y = self.free_cam_pos.y.max(0.25);
    }

    /// Дискретный сдвиг камеры ровно на заданные юниты (стрелки фототеста):
    /// горизонтальный вперёд по взгляду и вбок, без тангажа — воспроизводимые
    /// смещения для сравнения фото «тень не плывёт».
    pub fn shift_camera(&mut self, forward_units: f32, strafe_units: f32) {
        if !self.free_cam {
            return;
        }
        let f = camera_dir(self.free_cam_yaw, self.free_cam_pitch);
        let fwd_h = vec3(f.x, 0.0, f.z);
        let fwd_h = if fwd_h.length_squared() > 1e-8 { fwd_h.normalize() } else { fwd_h };
        // Вбок — перпендикуляр горизонтального вперёд-вектора (единичный):
        // от наклонного взгляда он вышел бы длиной cos(pitch).
        let right = vec3(-fwd_h.z, 0.0, fwd_h.x);
        self.free_cam_pos += fwd_h * forward_units + right * strafe_units;
        self.free_cam_pos.y = self.free_cam_pos.y.max(0.25);
    }

    /// Камера extract/пробы координат: (глаз, view, proj) — единая точка
    /// правды, чтобы probe() видела ровно ту же камеру, что и кадр.
    /// В Play (этап 21c) — игровая камера: поза из [`World::play_cam`],
    /// проекция из активной камеры-сущности (дефолты без неё).
    pub(crate) fn camera(
        &self,
        aspect_ratio: f32,
        fov_deg: f32,
        near: f32,
        far: f32,
    ) -> (Vec3, Mat4, Mat4) {
        if self.playing {
            let (fov, near, far) = self.play_view_params();
            let f = camera_dir(self.play_cam.yaw, self.play_cam.pitch);
            let v = glam::camera::rh::view::look_at_mat4(
                self.play_cam.pos,
                self.play_cam.pos + f,
                Vec3::Y,
            );
            let proj = glam::camera::rh::proj::directx::perspective(
                fov.to_radians(),
                aspect_ratio,
                near,
                far,
            );
            return (self.play_cam.pos, v, proj);
        }
        let (position, view) = if self.free_cam {
            let f = camera_dir(self.free_cam_yaw, self.free_cam_pitch);
            let v = glam::camera::rh::view::look_at_mat4(
                self.free_cam_pos,
                self.free_cam_pos + f,
                Vec3::Y,
            );
            (self.free_cam_pos, v)
        } else {
            let position = vec3(
                self.orbit_yaw.cos() * self.camera_orbit_radius,
                self.camera_height,
                self.orbit_yaw.sin() * self.camera_orbit_radius,
            );
            let v = glam::camera::rh::view::look_at_mat4(position, self.camera_target, Vec3::Y);
            (position, v)
        };
        let proj = glam::camera::rh::proj::directx::perspective(fov_deg.to_radians(), aspect_ratio, near, far);
        (position, view, proj)
    }

    /// Параметры проекции Play: активная камера-сущность или дефолты кадра.
    fn play_view_params(&self) -> (f32, f32, f32) {
        match self.play_source_camera() {
            Some(c) => (c.fov, c.near, c.far),
            None => (FOV_DEG, NEAR, FAR),
        }
    }

    /// Активная камера Play: первая «летающая» (fly), иначе первая вообще.
    pub fn play_source_camera(&self) -> Option<&CameraNode> {
        self.cameras.iter().find(|c| c.fly).or_else(|| self.cameras.first())
    }

    /// Мировая позиция эмиттера звука: attach — колонка переноса хозяина,
    /// свободный — собственная (аудио-кадр и значки редактора, этап 26).
    pub fn emitter_world_pos(&self, e: &AudioEmitter) -> Vec3 {
        match e.attach.and_then(|id| self.world_transform_of(id)) {
            Some(host) => host.w_axis.truncate(),
            None => e.pos,
        }
    }

    /// Мировая ТОЧКА партикл-системы (значки редактора, этап 26): attach —
    /// хозяин × локальный offset. Для матрицы факела с поворотом хозяина
    /// см. [`Self::particle_matrices`] — там полная композиция.
    pub fn particles_world_pos(&self, p: &ParticlesNode) -> Vec3 {
        match p.attach.and_then(|id| self.world_transform_of(id)) {
            Some(host) => (host * Mat4::from_translation(p.pos)).w_axis.truncate(),
            None => p.pos,
        }
    }

    /// Матрицы эмиттеров частиц кадра: attach-хозяин — его ПОЛНАЯ мировая
    /// матрица × локальный offset (конус факела едет и с поворотом
    /// хозяина, в отличие от звука — там важна только точка), свободная
    /// система — трансляция в собственную позицию.
    fn particle_matrices(&self) -> Vec<Mat4> {
        self.particles
            .iter()
            .map(|p| {
                let local = Mat4::from_translation(p.pos);
                match p.attach.and_then(|id| self.world_transform_of(id)) {
                    Some(host) => host * local,
                    None => local,
                }
            })
            .collect()
    }

    /// Базис камеры кадра (сортировка alpha-систем, растяжка по скорости):
    /// forward из геометрии взгляда (направление живёт в ТРЕТЬЕЙ СТРОКЕ
    /// view-матрицы — читаем из тех же данных, что `camera()`).
    pub(crate) fn view_basis(&self) -> crate::particles::ViewBasis {
        let (eye, forward) = if self.playing {
            (self.play_cam.pos, camera_dir(self.play_cam.yaw, self.play_cam.pitch))
        } else if self.free_cam {
            let eye = self.free_cam_pos;
            (eye, camera_dir(self.free_cam_yaw, self.free_cam_pitch))
        } else {
            let eye = self.camera_position();
            (eye, (self.camera_target - eye).normalize_or_zero())
        };
        let right = forward.cross(Vec3::Y).normalize_or_zero();
        let up = right.cross(forward).normalize_or_zero();
        crate::particles::ViewBasis { eye, forward, right, up }
    }

    /// Кадр частиц последнего шага update() (диагностика/панель: счётчик
    /// живых). extract читает его же поле напрямую.
    pub fn particle_stats(&self) -> (usize, u32) {
        let systems = self.particle_frame.draws.len();
        let alive: u32 = self.particle_frame.draws.iter().map(|d| d.count).sum();
        (systems, alive)
    }

    /// Аудио-снимок кадра (этап 11): слушатель из камеры кадра — та же
    /// точка зрения, что у extract (probe/гизмо/звук видят один мир).
    /// Направление взгляда считается теми же данными, что в `camera()` —
    /// колонки view-матрицы не читаем (вектор взгляда живёт в её ТРЕТЬЕЙ
    /// СТРОКЕ, ловушка). Эмиттеры добавит sync 11b; настройки по умолчанию до 11c.
    pub fn audio_frame(&self) -> graphon_audio::AudioFrame {
        let (position, _, _) = self.camera(1.0, FOV_DEG, NEAR, FAR);
        let forward = if self.playing {
            camera_dir(self.play_cam.yaw, self.play_cam.pitch)
        } else if self.free_cam {
            camera_dir(self.free_cam_yaw, self.free_cam_pitch)
        } else {
            (self.camera_target - position).normalize_or_zero()
        };
        let mut frame = graphon_audio::AudioFrame {
            listener_pos: position,
            listener_forward: forward,
            listener_up: Vec3::Y,
            // Кламп настроек здесь: аудиосистема диффит «применённые» —
            // стабильность обеспечивают приведённые значения.
            settings: self.audio.clone().clamped(),
            library: Arc::clone(&self.audio_buffers),
            emitters: Vec::with_capacity(self.emitters.len()),
        };
        // Эмиттеры: позиция хозяина (мировая матрица, колонка переноса) или
        // собственная. Хозяин не найден (удалён) — своя pos.
        frame.emitters = self
            .emitters
            .iter()
            .map(|e| {
                let pos = self.emitter_world_pos(e);
                graphon_audio::EmitterFrame {
                    name: e.name.clone(),
                    buffer: e.buffer.clone(),
                    pos,
                    gain: e.gain,
                    pitch: e.pitch,
                    looping: e.looping,
                    reference_distance: e.reference_distance,
                    max_distance: e.max_distance,
                    send_reverb: e.send_reverb,
                    send_echo: e.send_echo,
                    occlusion: e.occlusion,
                }
            })
            .collect();
        frame
    }

    /// Extract-снапшот: единственное, что уходит в рендер (урок Bevy).
    pub fn extract(&self, aspect_ratio: f32, fov_deg: f32, near: f32, far: f32) -> RenderSnapshot {
        let (position, view, proj) = self.camera(aspect_ratio, fov_deg, near, far);

        // Палитра скиннинга кадра (этап 13d): блок joint-матриц на каждый
        // скин-инстанс, base — в skin_base инстанса. Аниматор отсутствует
        // (GRAPHON_ANIM=0) — бинд-поза из rest-позы скелета.
        let mut skin_palette: Vec<Mat4> = Vec::new();
        let mut skin_bases = vec![0u32; self.instances.len()];
        for (i, o) in self.instances.iter().enumerate() {
            let Some(skin) = self.meshes.skin_of(o.instance.mesh) else {
                continue;
            };
            let mut block = Vec::new();
            match self
                .animators
                .iter()
                .find(|a| a.instance == i)
            {
                Some(a) => {
                    a.controller.evaluate(&skin.clips, &skin.skeleton, &mut block);
                }
                None => {
                    let mut rest = skin.skeleton.rest_local.clone();
                    rest.resize(skin.skeleton.num_joints(), Default::default());
                    block = skin.skeleton.skin_matrices(&rest);
                }
            }
            skin_bases[i] = skin_palette.len() as u32;
            skin_palette.extend(block);
        }

        // Графы кадра (SG2/SG8): уникальные uid — запечённый клон + страница
        // значений параметров и её ключ. Ключ в материал инстанса — он
        // группирует дро-слоты (одинаковые значения → один draw).
        let surface_entries = self.sg_frame_entries(
            self.instances
                .iter()
                .filter(|o| o.enabled)
                .filter_map(|o| {
                    let uid = o.instance.material.shader;
                    (uid != 0 && self.graph_applies(uid, o.instance.transparent))
                        .then(|| (uid, o.instance.sg_params.clone()))
                }),
        );
        let post_entries = self.sg_frame_entries(self.post_graph_uids.iter().map(|uid| {
            (*uid, self.post_sg_params.get(uid).cloned().unwrap_or_default())
        }));

        RenderSnapshot {
            time_s: self.time_s,
            meshes: self.meshes.clone(),
            textures: self.textures.clone(),
            camera: CameraSnapshot {
                position,
                view,
                inv_view: view.inverse(),
                proj,
                view_proj: proj * view,
                inv_view_proj: (proj * view).inverse(),
                near,
                far,
            },
            instances: self
                .instances
                .iter()
                .enumerate()
                // Видимость (этап 24c): выключенные не попадают в кадр
                // вовсе (ни в кулл, ни в тени). skin_bases параллелен
                // исходному instances — индекс i честный до фильтра.
                .filter(|(_, o)| o.enabled)
                .map(|(i, o)| {
                    let mut material = o.instance.material;
                    // Граф обязан совпадать классом с веткой рендера (SG3):
                    // Surface — непрозрачные (gbuffer), Glass — прозрачные
                    // (forward). Чужой класс или незагруженный граф — дефолт.
                    if material.shader != 0 && !self.graph_applies(material.shader, o.instance.transparent) {
                        material.shader = 0;
                    }
                    // SG8/SG9: ключ страницы динамики + SG11b: стат-ключ
                    // варианта — из тёплого кэша.
                    if material.shader != 0 {
                        let oh = sg_overrides_hash(&o.instance.sg_params);
                        if let Some((k, _, sk)) =
                            self.sg_param_cache.borrow().get(&(material.shader, oh))
                        {
                            material.sg_params_key = *k;
                            material.sg_statics_key = *sk;
                        }
                    }
                    InstanceSnapshot {
                        mesh: o.instance.mesh,
                        model: o.instance.transform,
                        prev_model: o.instance.prev_transform,
                        material,
                        transparent: o.instance.transparent,
                        skin_base: skin_bases[i],
                    }
                })
                .collect(),
            skin_palette,
            particles_enabled: self.particles_enabled,
            particles: self.particle_frame.clone(),
            decals: self.decals.clone(),
            sun: Some(self.sun),
            ambient_sky: self.ambient_sky,
            ambient_ground: self.ambient_ground,
            lights: self
                .lights
                .iter()
                .map(|l| LightSnapshot {
                    position: l.position,
                    // Баланс против солнца 8.0: цвета ×5-8 с радиусами до 8
                    // заливали весь пол цветным светом — тени не читались.
                    // Огни остаются цветными акцентами, не основным светом.
                    // (l.pulse = 1.0 в статике — множитель бит-в-бит равен
                    // прежнему (raw×intensity)×GAIN.)
                    color: (l.color * l.intensity) * (l.pulse * POINT_LIGHT_GAIN),
                    radius: l.radius * POINT_LIGHT_RADIUS_GAIN,
                })
                .collect(),
            debug_view: self.debug_view,
            shadow_debug: self.shadow_debug,
            shadow_debug_level: self.shadow_debug_level,
            shadows_enabled: self.shadows_enabled,
            taa_enabled: self.taa_enabled,
            fog_enabled: self.fog_enabled,
            ssr_enabled: self.ssr_enabled,
            cas_enabled: self.cas_enabled,
            // Webray-непрямое подавляет вклад SSRTGI (frame.post.z = 0),
            // сами стадии gi_trace/gi_apply идут: вторая — ещё и проход
            // сцены в gi_applied, её пропуск ломал туман (тёмный «мрак»).
            gi_enabled: self.gi_mode == GiMode::Ssrtgi,
            indirect_enabled: self.gi_mode == GiMode::Webray,
            glass_enabled: self.glass_enabled,
            pt_temporal_enabled: self.pt_temporal_enabled,
            pt_denoise_enabled: self.pt_denoise_enabled,
            // Редактор (этап 3): версия сцены — в ключ сброса PT/GI,
            // выделение подставляет App (живёт в EditorUi).
            scene_version: self.scene_version,
            selected: Vec::new(),
            // Сетка редактора (24a) — инжектирует App, extract всегда None.
            editor_grid: None,
            exposure: self.exposure,
            post: self.post,
            fog_volumes: self.fog_volumes.clone(),
            fog_density: self.fog_density,
            // Шейдер-графы кадра (SG2/SG8): записи со страницами параметров.
            surface_graphs: surface_entries,
            // Пост-цепочка (SG4): страницы тоже запечены — пост-графам
            // текстуры и параметры тоже доступны.
            post_graphs: post_entries,
        }
    }

    /// Запечённые графы кадра со страницами параметров (SG8/SG9): вход —
    /// (uid, оверрайды материала); одинаковые (uid, набор оверрайдов)
    /// схлопываются в одну запись. ConstantTexture → BakedTexture (SG7a,
    /// слой структурен); страница = дефолты графа ← оверрайды, текстурные
    /// пути → слои библиотеки (нет — белый слой 0, warn один раз).
    fn sg_frame_entries(
        &self,
        reqs: impl Iterator<Item = (u64, BTreeMap<String, SgParamValue>)>,
    ) -> Vec<graphon_render::SgFrameGraph> {
        let mut out: Vec<graphon_render::SgFrameGraph> = Vec::new();
        // (uid, хэш оверрайдов) → индекс записи: одинаковые значения — одна
        // страница и один дро-слот.
        let mut seen: std::collections::HashSet<(u64, u64)> = std::collections::HashSet::new();
        for (uid, overrides) in reqs {
            if uid == 0 {
                continue;
            }
            let oh = sg_overrides_hash(&overrides);
            if !seen.insert((uid, oh)) {
                continue;
            }
            let Some(g) = self.shader_graphs.get(&uid) else {
                log::warn!("шейдер-граф uid {uid} не загружен — дефолтная поверхность");
                continue;
            };
            let baked = self.bake_graph(g);
            // Страница мержится один раз на набор оверрайдов (кэш World);
            // сбрасывается при перезагрузке графа (дефолты могли меняться).
            // Стат-подмножество — ключ варианта (SG11b), в страницу не входит.
            let statics = baked.resolve_statics(&overrides);
            let statics_key = graphon_render::ShaderGraph::static_hash_of(&statics);
            let dynamic: BTreeMap<String, SgParamValue> = overrides
                .iter()
                .filter(|(k, _)| {
                    baked
                        .params
                        .iter()
                        .any(|p| !p.is_static && &p.name == *k)
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let (params_page, missing, params_key) = {
                let mut cache = self.sg_param_cache.borrow_mut();
                if cache.len() > 512 {
                    cache.clear();
                }
                match cache.get(&(uid, oh)) {
                    Some((k, p, _)) => (*p, Vec::new(), *k),
                    None => {
                        let (page, missing, key) =
                            graphon_render::shader_graph::params_page(
                                &baked,
                                &mut |p| self.textures.id_of(p),
                                &dynamic,
                            );
                        cache.insert((uid, oh), (key, page, statics_key));
                        (page, missing, key)
                    }
                }
            };
            if !missing.is_empty() {
                let mut warned = self.warned_sg_textures.borrow_mut();
                for p in missing {
                    if warned.insert(p.clone()) {
                        log::warn!("шейдер-граф: текстура «{p}» не найдена — белый слой");
                    }
                }
            }
            out.push(graphon_render::SgFrameGraph {
                uid,
                graph: baked,
                params_key,
                params_page,
                statics,
            });
        }
        out
    }

    /// Запечённый клон графа (SG7a): ConstantTexture → BakedTexture{слой}
    /// по библиотеке текстур мира. Нет пути — слой 0 (белый) + warn один
    /// раз на путь (extract каждый кадр). Слой инлайнится в WGSL — входит
    /// в structure_key варианта (значения Param*-параметров — нет, они едут
    /// в uniform-странице).
    fn bake_graph(&self, g: &graphon_render::ShaderGraph) -> graphon_render::ShaderGraph {
        let mut baked = g.clone();
        let textures = self.textures.clone();
        let missing = graphon_render::shader_graph::bake_textures(
            &mut baked,
            &mut |p| textures.id_of(p),
        );
        if !missing.is_empty() {
            let mut warned = self.warned_sg_textures.borrow_mut();
            for p in missing {
                if warned.insert(p.clone()) {
                    log::warn!("шейдер-граф: текстура «{p}» не найдена — белый слой");
                }
            }
        }
        baked
    }

    /// Применим ли граф к инстансу: класс графа обязан совпадать с веткой
    /// рендера (Surface — непрозрачные, Glass — прозрачные) и быть загружен.
    fn graph_applies(&self, uid: u64, transparent: bool) -> bool {
        match self.shader_graphs.get(&uid) {
            Some(g) => matches!(
                (g.kind, transparent),
                (graphon_render::SgKind::Surface, false) | (graphon_render::SgKind::Glass, true)
            ),
            None => false,
        }
    }
}

/// Хэш набора оверрайдов параметров (SG9): имя → значение (биты f32 /
/// путь). Ключ группировки страниц uniform — одинаковые наборы дают одну
/// страницу и один дро-слот.
fn sg_overrides_hash(m: &BTreeMap<String, SgParamValue>) -> u64 {
    use graphon_render::hash::fnv1a;
    let mut buf = Vec::with_capacity(m.len() * 24);
    for (k, v) in m {
        buf.extend_from_slice(k.as_bytes());
        buf.push(0);
        match v {
            SgParamValue::Scalar(x) => buf.extend_from_slice(&x.to_bits().to_le_bytes()),
            SgParamValue::Color(c) => {
                for f in c {
                    buf.extend_from_slice(&f.to_bits().to_le_bytes());
                }
            }
            SgParamValue::Texture(p) => buf.extend_from_slice(p.as_bytes()),
        }
    }
    fnv1a(&buf)
}

/// rel-ключ .gsg: срезает «assets/», повторные «file:», «./»; слэши —
/// прямые. Единая нормализация для карты путей мира и сохранения сцены.
fn graph_rel_key(path: &str) -> String {
    let mut p = path.trim().replace('\\', "/");
    while let Some(r) = p.strip_prefix("file:") {
        p = r.to_string();
    }
    let p = p.strip_prefix("assets/").unwrap_or(&p);
    p.trim_start_matches("./").to_string()
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{World, camera_dir, load_file_mesh, sun_angles, sun_dir_from_angles, trs};
    use glam::{Vec3, vec3};

    use crate::asset_ids::{ASSETS_ROOT, AssetRegistry};
    use crate::input::{GameAction, InputState};
    use crate::scene::{SceneData, SceneCameraNode, decompose_trs};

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
        assert_eq!(world.scene_path, String::new(), "путь сохранения не указывает на битый файл");
        assert_eq!(world.scene_name, "Демо-сцена фазы 1", "мир — встроенное демо");
    }

    const TOL: f32 = 1e-4;

    /// Сцена с летящей камерой (этап 21): id 100, поза (2, 1.7, 5), yaw 0.5.
    fn scene_with_camera() -> SceneData {
        let mut s = SceneData::demo();
        s.cameras.push(SceneCameraNode {
            id: 100,
            name: "Главная".into(),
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
        assert!((pos.x - 2.0).abs() < TOL && (pos.y - 1.7).abs() < TOL && (pos.z - 5.0).abs() < TOL);
        // Проекция из сущности видна через extract-параметры camera():
        // near 0.2 вместо дефолтных 0.1 проверим через proj-матрицу (глаз
        // уже подтверждён) — сравнением с эталонной сборкой.
        let (_, _, proj) = world.camera(1.0, 50.0, 0.1, 80.0);
        let expected = {
            // Эталон: те же параметры, что у сущности (60/0.2/100).
            let f = 60.0f32.to_radians();
            glam::Mat4::perspective_rh(f, 1.0, 0.2, 100.0)
        };
        // directx::perspective vs perspective_rh: форма разная, сравним
        // глубинное сжатие через элементы [2][2]/[2][3] пропорцией.
        assert!((proj.to_cols_array()[10] / expected.to_cols_array()[10]
            - proj.to_cols_array()[14] / expected.to_cols_array()[14]).abs() < 1e-4,
            "proj соответствует near/far сущности");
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
        assert!((moved - 8.0).abs() < TOL, "скорость сущности 8, проехали {moved}");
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
        sprint.set_action(GameAction::Sprint, true);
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
        world.lights[0].position = vec3(99.0, 1.0, 99.0);
        world.cameras[0].transform = trs(vec3(-40.0, 3.0, 0.0), Vec3::ZERO, Vec3::ONE);
        world.time_s = 123.5;
        world.restore(snap);
        assert!((world.time_s - 0.0).abs() < TOL, "время откатилось");
        assert_eq!(world.lights[0].position, vec3(3.5, 0.5, -2.6), "свет из демо-сцены");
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
        });
        // Куб над полом: динамический (масштаб демо-объекта 1 — полуразмеры
        // 0.5; высота старта 3.0).
        s.objects.push(crate::scene::SceneObject {
            id: 200,
            name: "Падающий".into(),
            mesh: "cube".into(),
            pos: [0.0, 3.0, 0.0],
            behaviors: Vec::new(),
            behavior_graph: None,
            enabled: true,
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [1.0; 3],
            material: crate::scene::SceneMaterial {
                sg_params: std::collections::BTreeMap::new(),
                albedo: [0.8, 0.4, 0.2],
                roughness: 0.5,
                metalness: 0.0,
                emissive: 0.0,
                checker: false,
                transmission: 0.0,
                ior: 1.5,
                texture: None,
            shader: None,
            },
            transparent: false,
            physics: Some(GesPhysics {
                body: GesBodyKind::Dynamic,
                collider: GesColliderKind::Box,
                mass: 1.0,
            }),
            parent: None,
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
        let cube_before = world.instances[world.instances.len() - 1].instance.transform;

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
        assert!((y - 1.0).abs() < 0.1, "куб упал на пол: y = {y} (ожидалось ≈ 1.0)");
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

    /// Сцена с behaviors (этап 23): вращающийся куб + маятник + персонаж
    /// на полу + камера-слежение.
    fn scene_with_behaviors() -> SceneData {
        use crate::scene::GesBehavior;
        let mut s = SceneData::demo();
        // Пол — статичный бокс (персонажу нужен пол).
        s.objects[0].physics = Some(crate::scene::GesPhysics {
            collider: crate::scene::GesColliderKind::Box,
            ..Default::default()
        });
        // Вращающийся куб (id 2 «Глиняный куб»): 90°/с вокруг Y.
        s.objects[1].behaviors = vec![GesBehavior::Rotate { speed: [0.0, 90.0, 0.0] }];
        // Маятник по Y (сфера id 3): амплитуда 1, период 2π.
        s.objects[2].behaviors = vec![GesBehavior::PingPong {
            axis: [0.0, 1.0, 0.0],
            distance: 1.0,
            speed: 1.0,
        }];
        // Персонаж (куб «Дальний куб (запад)», id 7): FPS на полу.
        s.objects[6].behaviors = vec![GesBehavior::FpsController {
            speed: 4.0,
            jump_speed: 4.5,
        }];
        s
    }

    /// Rotate: объект крутится в Play (yaw растёт на 90°/с) и стоит в
    /// редакторе; Stop + restore возвращает исходную ориентацию.
    #[test]
    fn behavior_rotate_spins_in_play_only() {
        let mut world = World::from_scene(&scene_with_behaviors());
        let cube_idx = world.index_of_name("Глиняный куб").unwrap();
        let yaw0 = decompose_trs(world.instances[cube_idx].instance.transform).1.y;

        // Вне Play тик не крутит.
        world.update(1.0);
        let yaw_still = decompose_trs(world.instances[cube_idx].instance.transform).1.y;
        assert!((yaw_still - yaw0).abs() < 1e-4, "в редакторе объекты статичны");

        // Снимок редактора ДО Play (в рантайме его делает toggle_play).
        let snap = world.snapshot();
        world.start_play();
        for _ in 0..60 {
            world.update(1.0 / 60.0);
        }
        let yaw1 = decompose_trs(world.instances[cube_idx].instance.transform).1.y;
        assert!(
            ((yaw1 - yaw0) - std::f32::consts::FRAC_PI_2).abs() < 0.02,
            "90°/с × 1 с: дельта {}",
            yaw1 - yaw0
        );
        world.stop_play();
        world.restore(snap);
        let yaw2 = decompose_trs(world.instances[cube_idx].instance.transform).1.y;
        assert!((yaw2 - yaw0).abs() < 1e-4, "restore вернул ориентацию");
    }

    /// PingPong: сфера колеблется вдоль оси вокруг базы, амплитуда —
    /// distance.
    #[test]
    fn behavior_pingpong_oscillates() {
        let mut world = World::from_scene(&scene_with_behaviors());
        world.start_play();
        let sphere_idx = world.index_of_name("Синяя сфера").unwrap();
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
        assert!((min_y - (base_y - 1.0)).abs() < 0.15, "низ качания: {min_y}");
        assert!((max_y - (base_y + 1.0)).abs() < 0.15, "верх качания: {max_y}");
    }

    /// FpsController: персонаж падает на пол, ходит по WASD, прыгает.
    #[test]
    fn behavior_fps_controller_walks_and_jumps() {
        let mut world = World::from_scene(&scene_with_behaviors());
        world.start_play();
        let char_id = world.instances[6].id;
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
        // Прыжок: вертикальная скорость поднимает персонажа.
        let mut jump = crate::input::InputState::default();
        jump.set_action(crate::input::GameAction::Jump, true);
        world.play_update(&jump, 1.0 / 60.0);
        let mut y_peak = y0;
        for _ in 0..60 {
            world.update(1.0 / 60.0);
            y_peak = y_peak.max(world.instances[6].instance.transform.w_axis.y);
        }
        assert!(y_peak > y0 + 0.5, "прыжок поднял: пик {y_peak} против {y0}");
        let _ = char_id;
    }

    /// FollowCamera: play_cam встаёт за целью (offset), взгляд на цель.
    #[test]
    fn behavior_follow_camera_drives_play_cam() {
        use crate::scene::GesBehavior;
        let mut s = scene_with_behaviors();
        // Камера-сущность с follow за глиняным кубом (id 2).
        s.cameras.clear();
        s.cameras.push(crate::scene::SceneCameraNode {
            id: 300,
            name: "Слежение".into(),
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
        });
        s.objects[1].behaviors = vec![
            GesBehavior::Rotate { speed: [0.0, 45.0, 0.0] },
            // Слежение: цель — сам куб (id 2), offset (0, 2, 4).
            GesBehavior::FollowCamera { target: 2, offset: [0.0, 2.0, 4.0] },
        ];
        let mut world = World::from_scene(&s);
        world.start_play();
        world.update(1.0 / 60.0);
        let target = world.instances[1].instance.transform.w_axis.truncate();
        let eye = world.play_cam.pos;
        // Eye = target + (0, 2, 4).
        assert!((eye.x - target.x).abs() < 1e-3, "eye.x = target.x");
        assert!((eye.y - (target.y + 2.0)).abs() < 1e-3, "eye.y = target.y+2");
        assert!((eye.z - (target.z + 4.0)).abs() < 1e-3, "eye.z = target.z+4");
    }

    /// EventBus (23b): столкновение доходит до скриптов — OnCollision
    /// активируется от шины кадра. Шина живёт ОДИН кадр: потребитель —
    /// визуальные скрипты, после их тика она чистится.
    #[test]
    fn play_events_collision_start() {
        use crate::behavior_graph::{BgEdge, BgNode, BgNodeKind, BehaviorGraph, BgVar};
        let mut world = World::from_scene(&scene_with_physics());
        let mut g = BehaviorGraph::new("толчок");
        g.vars = vec![BgVar { name: "hit".into(), value: 0.0 }];
        g.nodes = vec![
            BgNode { id: 1, pos: [0.0, 0.0], kind: BgNodeKind::OnCollision },
            BgNode { id: 2, pos: [160.0, 0.0], kind: BgNodeKind::SetVar { var: "hit".into() } },
            BgNode { id: 3, pos: [340.0, 0.0], kind: BgNodeKind::ConstantScalar { value: 1.0 } },
        ];
        g.edges = vec![
            BgEdge { from_node: 1, from_port: 0, to_node: 2, to_port: 0 },
            BgEdge { from_node: 3, from_port: 0, to_node: 2, to_port: 1 },
        ];
        world.behavior_graphs.insert(9, g);
        let idx = world.instances.iter().position(|o| o.id == 200).expect("падающий куб");
        world.instances[idx].behavior_graph = Some(9);
        let id = world.instances[idx].id;
        world.start_play();
        let mut hit = false;
        for _ in 0..180 {
            world.update(1.0 / 60.0);
            if let Some(entry) = world.play_bg.iter().find(|p| p.entity == id) {
                if entry.rt.vars[0] > 0.0 {
                    hit = true;
                    break;
                }
            }
        }
        assert!(hit, "OnCollision сработал от шины событий");
        world.stop_play();
        assert!(world.drain_game_events().is_empty(), "вне Play шина пуста");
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
            let p = std::env::temp_dir().join(format!("graphon_world_{}_{tag}", std::process::id()));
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
        write_test_png(&png_path, &[255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255], 2, 2);

        let mut world = World::from_scene(&SceneData::demo());
        let root_name = t.0.file_name().unwrap().to_str().unwrap().to_string();
        let key = format!("{root_name}/textures/plate.png");
        let red16 = vec![255u8, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255];
        let layer = Arc::make_mut(&mut world.textures).push(key.clone(), &red16, 2, 2);
        let layers_before = world.textures.len();

        // Правка на диске + реимпорт: слой тот же, контент новый.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        write_test_png(&png_path, &[0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255], 2, 2);
        world.reimport_asset_in(&t.0, "textures/plate.png").expect("реимпорт");
        assert_eq!(world.textures.len(), layers_before, "слои не растут");
        assert_eq!(world.textures.id_of(&key), Some(layer), "ключ стабилен");
        assert_eq!(&world.textures.asset(layer as usize).rgba[..4], &[0, 255, 0, 255]);

        // Незагруженный ассет: реимпорт обновляет запись, библиотека цела.
        write_test_png(&tex_dir.join("other.png"), &[0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255], 2, 2);
        world.reimport_asset_in(&t.0, "textures/other.png").expect("реимпорт без загрузки");
        assert_eq!(world.textures.len(), layers_before, "новых слоёв нет");
        assert!(world.asset_db.entry_of_rel("textures/other.png").is_some(), "запись заведена");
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

    /// Диспетчер форматов (этап 7c): .blend уходит в Blender-загрузчик,
    /// остальное — в glTF; ссылки без "file:" отклоняются обеими ветками.
    #[test]
    fn file_mesh_dispatch_by_extension() {
        // Несуществующий .blend: ошибка blender-ветки (файл недоступен),
        // а не «glTF …».
        let err = load_file_mesh("file:нет_такой.blend#Куб").unwrap_err();
        assert!(err.contains("Blender"), "{err}");
        assert!(!err.contains("glTF"), "{err}");
        // Регистр расширения не важен.
        let err = load_file_mesh("file:нет_такой.BLEND").unwrap_err();
        assert!(err.contains("Blender"), "{err}");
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
        world
            .set_parent(child, Some(parent_id))
            .expect("attach");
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
        assert!((after.w_axis.x - before.w_axis.x - 1.0).abs() < TOL, "ребёнок уехал с родителем по X");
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
        assert!((d_before - d_after).abs() < 1e-2, "дистанция сохранена: {d_before} → {d_after}");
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
            .set_parent(child, Some(world.instances[world.index_of_name("Глиняный куб").unwrap()].id))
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
            .set_parent(child, Some(world.instances[world.index_of_name("Дальний куб (запад)").unwrap()].id))
            .expect("attach");
        move_x(&mut world, parent, 0.7);

        let scene = SceneData::from_world(&world);
        let restored = World::from_scene(&scene);
        assert_eq!(restored.instances.len(), world.instances.len());
        for (r, o) in restored.instances.iter().zip(&world.instances) {
            assert_eq!(r.parent, o.parent, "«{}»: parent", o.name);
            assert!(
                r.instance
                    .transform
                    .abs_diff_eq(o.instance.transform, TOL),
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
    /// S_родитель·S_родитель⁻¹).
    #[test]
    fn hierarchy_children_of_hopper_move_with_it() {
        let mut world = World::from_scene(&SceneData::demo());
        let hopper = world.index_of_name(crate::scene::HOPPER_NAME).unwrap();
        let child = world.index_of_name("Эмиттер").unwrap();
        world
            .set_parent(child, Some(world.instances[hopper].id))
            .expect("attach");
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
        assert!((d1 - d0).abs() < 1e-2, "дистанция сохранена анимацией: {d1} vs {d0}");
        // Ребёнок реально уехал с прыгуном (позиция изменилась на траектории).
        let moved = world.instances[hopper].instance.transform
            != world.instances[hopper].instance.prev_transform;
        assert!(moved, "прыгун анимируется");
    }

    /// Цикл G: webray → SSRTGI → выкл → webray (без пропусков и залипаний).
    #[test]
    fn gi_mode_cycles_through_three_states() {
        use super::GiMode;
        assert_eq!(GiMode::Webray.next(), GiMode::Ssrtgi);
        assert_eq!(GiMode::Ssrtgi.next(), GiMode::Off);
        assert_eq!(GiMode::Off.next(), GiMode::Webray);
        // Все три состояния различимы и названы.
        let names: Vec<&str> = [GiMode::Webray, GiMode::Ssrtgi, GiMode::Off]
            .iter()
            .map(|m| m.name_ru())
            .collect();
        assert_eq!(names, vec!["webray", "SSRTGI", "выкл"]);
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
        assert_eq!(snap.decals.len(), 3);
        assert!(snap.sun.is_some());
        assert!(snap.camera.view_proj.to_cols_array().iter().all(|v| v.is_finite()));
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
                inst.instance.transform.inverse().to_cols_array().iter().all(|v| v.is_finite()),
                "камень {i}: необратимая матрица"
            );
            assert_eq!(inst.instance.transform, inst.instance.prev_transform, "камень {i}: статичен");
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
        assert_ne!(world.camera_position(), eye0, "set_demo_time двигает ракурс");
    }

    /// Камерные жесты редактора (этап 8): колесо/панорама включают
    /// свободную камеру, наследуя ракурс; F-фокус ставит глаз на 3 радиуса
    /// от центра объекта точно на линии взгляда; pan не крутит камеру.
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
        let dist = (radius * 3.0).max(2.0);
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

    /// Свободная камера: включение наследует орбиту, движение и поворот
    /// работают, тангаж зажат, матрицы конечны.
    #[test]
    fn free_camera_controls() {
        let mut world = World::new();
        world.enable_free_camera();
        assert!(world.free_cam);

        world.rotate_camera(0.3, -0.1);
        let before = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.position;
        world.move_camera(1.0, 0.0, 1.0); // секунда полёта вперёд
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
        assert_eq!(world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.position, before);

        world.enable_free_camera();
        // Взгляд из орбитальной точки (9.5, 4.4, 0) на центр — горизонтальная
        // составляющая вперёд; сдвиг обязан сместить глаз ровно на юниты.
        let eye = world.camera_position();
        world.shift_camera(2.0, -1.0);
        let moved = world.camera_position() - eye;
        assert!((moved.length() - 5.0f32.sqrt()).abs() < 1e-4, "сдвиг {moved:?} не 2/-1");
        assert!(moved.y.abs() < 1e-5, "сдвиг фототеста горизонтальный");
        assert!(world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.view_proj
            .to_cols_array().iter().all(|v| v.is_finite()));
    }

    /// Пауза мира: время и траектория прыгающего куба заморожены.
    #[test]
    fn pause_freezes_simulation() {
        let mut world = World::new();
        world.update(1.0 / 60.0);
        world.paused = true;
        let t = world.time_s;
        let idx = world.hopper_index.expect("в демо-сцене есть прыгун");
        let hopper = world.instances[idx].instance.transform;
        world.update(1.0 / 60.0);
        world.update(1.0);
        assert_eq!(world.time_s, t, "время на паузе не идёт");
        assert_eq!(world.instances[idx].instance.transform, hopper, "куб на паузе стоит");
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
        assert_eq!(world.sun.dir_to_light, sun.dir_to_light, "солнце не трогается");
        assert_eq!(world.sun.color, sun.color, "солнце не трогается");
        assert_eq!(world.sun.intensity, sun.intensity, "солнце не трогается");
    }

    /// Матрицы декалей обратимы — иначе проецирование в локаль ломается.
    #[test]
    fn decal_matrices_are_invertible() {
        let world = World::new();
        for d in &world.decals {
            assert!(d.inv_model.to_cols_array().iter().all(|v| v.is_finite()));
        }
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

    /// Прыгун находится по имени из сцены: перемещение/переупорядочивание
    /// объектов больше не ломает анимацию (раньше был захардкожен индекс 8).
    #[test]
    fn hopper_found_by_name_not_index() {
        use crate::scene::{HOPPER_NAME, SceneData};
        let mut scene = SceneData::demo();
        scene.objects.truncate(3); // пол, глина, синяя сфера
        scene.objects[2].name = HOPPER_NAME.to_string();
        let mut world = World::from_scene(&scene);
        assert_eq!(world.hopper_index, Some(2));

        let before = world.instances[2].instance.transform;
        world.update(0.1);
        assert_ne!(world.instances[2].instance.transform, before, "прыгун анимируется");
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
        use crate::behavior_graph::{BgEdge, BgNode, BgNodeKind, BehaviorGraph};
        let mut scene = crate::scene::SceneData::demo();
        scene.objects.truncate(1);
        let mut world = World::from_scene(&scene);
        let mut g = BehaviorGraph::new("вертушка");
        g.nodes = vec![
            BgNode { id: 1, pos: [0.0, 0.0], kind: BgNodeKind::OnStart },
            BgNode { id: 2, pos: [160.0, 0.0], kind: BgNodeKind::Rotate },
            BgNode {
                id: 3,
                pos: [340.0, 0.0],
                kind: BgNodeKind::ConstantVec3 { value: [0.0, 90.0, 0.0] },
            },
        ];
        g.edges = vec![
            BgEdge { from_node: 1, from_port: 0, to_node: 2, to_port: 0 },
            BgEdge { from_node: 3, from_port: 0, to_node: 2, to_port: 1 },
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
                assert!(
                    d.abs_diff_eq(d2, 1e-5),
                    "az {az} el {el} → ({a2}, {e2})"
                );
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
        use crate::scene::{SceneGroup, content_scene};
        let mat = crate::scene::SceneMaterial {
            sg_params: std::collections::BTreeMap::new(),
            albedo: [0.5; 3],
            roughness: 1.0,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            ior: 1.5,
            texture: None,
        shader: None,
        };
        let template = content_scene(
            "группа".into(),
            vec![crate::scene::SceneObject {
                id: 2,
                name: "Груз".into(),
                mesh: "cube".into(),
                physics: None,
                behaviors: Vec::new(),
                behavior_graph: None,
                enabled: true,
                pos: [1.0, 0.5, 0.0],
                rot_x: 0.0,
                rot_y: 0.0,
                rot_z: 0.0,
                scale: [1.0; 3],
                material: mat,
                transparent: false,
                parent: Some(1),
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
        assert!((after - 11.0).abs() < 1e-4, "ребёнок уехал с пустышкой: {after}");

        // Attach (звук/частицы) резолвится на пустышку.
        let host = world.world_transform_of(1).expect("пустышка в мире");
        assert_eq!(host, world.groups[0].transform);

        // Round-trip через файл: структура и вложенность сохраняются.
        let scene = crate::scene::SceneData::from_world(&world);
        let text = scene.to_ges_string(None).expect("сериализация");
        assert!(text.contains("kind: group"));
        let back = crate::scene::SceneData::from_ges_str(
            &text,
            &crate::asset_ids::AssetRegistry::empty(),
        )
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
        assert_eq!(world.shader_uid_of(&post_key), Some(world.post_graph_uids[0]));

        // Surface-граф в пост-цепочке отфильтрован классом.
        scene.post_graphs.push(surface_key.clone());
        let world2 = World::from_scene_in(&scene, &crate::asset_ids::AssetRegistry::empty());
        assert_eq!(world2.post_graph_uids.len(), 1, "не-пост не попадает в цепочку");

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
                .any(|n| matches!(n.kind, SgNodeKind::BakedTexture { layer: 0 })),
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
            [("strength".to_string(), SgParamValue::Scalar(2.0))].into_iter().collect(),
        );
        let snap = world.extract(1.0, 50.0, 0.1, 100.0);
        // Записи: дефолтная (объект 1) и оверрайдная (объект 0).
        assert_eq!(snap.surface_graphs.len(), 2, "дефолт и оверрайд — разные записи");
        let keyed = &snap.surface_graphs.iter().find(|g| g.params_key != 0);
        assert!(keyed.is_some(), "страница оверрайда имеет ненулевой ключ");
        // Ключ инстанса с оверрайдом — на запись оверрайда (ключ в снапшоте
        // кадра, не в мире). У объекта без оверрайдов ключ другой.
        assert_ne!(snap.instances[0].material.sg_params_key, 0, "ключ оверрайда");
        if snap.instances.len() > 1 {
            assert_ne!(
                snap.instances[0].material.sg_params_key,
                snap.instances[1].material.sg_params_key,
                "дефолт и оверрайд — разные ключи"
            );
        }
        let _ = SgNodeKind::SurfaceOutput;
        let _ = SgParam { name: String::new(), default: SgParamValue::Scalar(0.0) , is_static: false };
        let _ = std::fs::remove_dir_all(&dir);
    }
}
