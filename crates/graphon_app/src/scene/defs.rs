//! Данные сцены (этап 14a): SceneData/Scene* и Ges* — YAML-модель
//! формата .ges, serde-хелперы дефолтов/пропусков, нормализация -0.0.
//!
//! (этап R5: механический вынос из scene.rs без изменения логики)

use super::*;

/// Десериализация списка behavior-графов GesNode: одиночная ссылка
/// (старые .ges) → список из одного, YAML-последовательность → как есть,
/// null/нет — пусто.
fn deserialize_bg_refs<'de, D>(de: D) -> Result<Vec<GesRef>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct V;
    impl<'de> serde::de::Visitor<'de> for V {
        type Value = Vec<GesRef>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("ссылка {uid, path} или их список")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, a: A) -> Result<Self::Value, A::Error> {
            let r = GesRef::deserialize(serde::de::value::MapAccessDeserializer::new(a))?;
            Ok(vec![r])
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut a: A,
        ) -> Result<Self::Value, A::Error> {
            let mut out = Vec::new();
            while let Some(v) = a.next_element::<GesRef>()? {
                out.push(v);
            }
            Ok(out)
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
    }
    de.deserialize_any(V)
}

/// Сцена по умолчанию (путь относительно CWD; переопределяется
/// переменной `GRAPHON_SCENE`).
pub const DEFAULT_SCENE_PATH: &str = "assets/scenes/demo.ges";

// HOPPER_NAME/HOPPER_BEHAVIOR — рядом с фикстурой: crates/.../scene/demo.rs
// (реэкспорт crate::scene::{HOPPER_NAME, HOPPER_BEHAVIOR}).

/// Текущая версия формата .ges.
pub const GES_VERSION: u32 = 1;

// ─── Авторская модель (плоская, живёт в мире) ────────────────────────────

/// Сцена: объекты, свет, солнце, окружение и стартовая камера.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneData {
    pub prefab_packed: bool,
    /// A-Life authored scene components. Never contains live NPC records.
    pub alife_authoring: Option<graphon_alife::SceneAlifeAuthoring>,
    pub name: String,
    /// Стартовая орбитальная камера демо-режима.
    pub camera: SceneCamera,
    pub objects: Vec<SceneObject>,
    /// Scene-owned scatter fields; their frozen frames are not hierarchy nodes.
    pub scatter_fields: Vec<SceneScatterField>,
    /// Additive Stage 21 components, keyed by stable .ges node ID.
    pub deformables: BTreeMap<u64, crate::deformable_assets::SceneDeformableComponents>,
    pub lights: Vec<SceneLight>,
    pub time_of_day: crate::world::time_of_day::TimeOfDaySettings,
    pub weather: crate::world::weather::WeatherSettings,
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
    /// Пост-вольюмы (локальный пост): зоны с оверрайдами пост-параметров.
    pub post_volumes: Vec<ScenePostVolume>,
    /// Инстансы префабов (этап 14b).
    pub instances: Vec<SceneInstance>,
    /// Настройки физики (этап 22): гравитация Play-симуляции.
    pub physics: ScenePhysicsSettings,
    /// Туман сцены (этап 24d + ленты «река/слой»): глобальный exp-профиль,
    /// шум, ветер. Дефолт движка — settings.fog не пишется.
    pub fog: SceneFogSettings,
    /// SSAO (GTAO) сцены — секция «SSAO» узла «Мир» (как SSAO Godot
    /// WorldEnvironment). Дефолт (прежние константы gtao.wgsl) — в .ges
    /// не пишется.
    pub ssao: SsaoSettings,
    /// SAO (GShade AO_SAO) — независимый второй AO поверх GTAO, секция
    /// «SAO» узла «Мир». Дефолт (выключен) — в .ges не пишется.
    pub sao: SaoSettings,
    /// Окклюзионный куллинг (Hi-Z) — секция «Окклюзия» узла «Мир».
    /// Дефолт (выключен) — в .ges не пишется.
    pub occlusion: OcclusionSettings,
    /// Тени солнца — секция «Тени» узла «Мир» (аналог Shadows Unity:
    /// дальность/каскады/сплиты/bias/разрешение атласа/мягкость/blur).
    /// Дефолт (прежние константы движка) — в .ges не пишется.
    pub shadows: ShadowSettings,
    /// Небо (нода «Мир»): режим + rel-путь HDRI/sky-графа + яркость.
    /// В файле — settings.sky_mode/sky_env/sky_graph/sky_intensity;
    /// декод HDRI и uid графа — runtime, восстанавливаются при загрузке.
    pub sky_mode: crate::world::SkyMode,
    pub atmosphere: graphon_render::atmosphere::AtmosphereSnapshot,
    pub cloud_thickness_map: Option<GesRef>,
    pub sky_env_rel: Option<String>,
    pub sky_graph_rel: Option<String>,
    pub sky_env_intensity: f32,
    /// Навмеш (.genav): rel-путь запечённой сетки. Декод — при загрузке
    /// сцены (world/load.rs), в редакторе и Play одинаково.
    pub navmesh_rel: Option<String>,
    /// Игровой UI (Этап 1, docs/ui.md): rel-путь `.gui`-документа канваса
    /// уровня. None — UI нет; рантайм (шрифты+раскладка) собирается при
    /// загрузке сцены.
    pub ui_doc: Option<String>,
    /// Постановочная последовательность (.geseq): uid+путь. None — Play
    /// играет сцену как есть; загрузка — `world/load.rs`, рантайм —
    /// `world/sequence.rs`. Зеркалит активный ref из `sequences`.
    pub sequence: Option<GesRef>,
    /// Список последовательностей сцены (Э9): несколько `.geseq` на сцену.
    /// Пусто — секвенции нет. Легаси `sequence` мигрирует сюда при чтении.
    pub sequences: Vec<GesRef>,
    /// Активная последовательность (индекс в `sequences`) — файл, который
    /// открыт/правится; Play играет ВСЕ файлы списка слоями (порядок = приоритет).
    pub active_sequence: u32,
    /// Активный тейк внутри активной `.geseq` (0 — «Основной»). Зеркало
    /// `sequence_takes[active_sequence]`.
    pub active_take: u32,
    /// Тейк каждого файла списка `sequences` (параллельный вектор; длина
    /// нормализуется к числу refs). Пусто/0 — «Основной». Легаси-сцена без
    /// вектора: активный тейк берётся из `active_take`.
    pub sequence_takes: Vec<u32>,
    /// Язык локализации UI (Этап 4.8): словарь `assets/ui/loc/<ui_lang>.yaml`
    /// резолвит `@key` в Text/Button при rebuild_ui. Дефолт "ru".
    pub ui_lang: String,
    /// Объёмы световых проб (APV этап 2): именованный список — у каждого
    /// своя сетка, параметры бейка и запечённый .gepv. Пусто — запечённого
    /// GI нет.
    pub probe_volumes: Vec<SceneProbeVolumeEntry>,
    /// A named material may use a different reflection plane in each scene.
    pub planar_material_bindings: BTreeMap<u64, u64>,
    /// Reflection-пробы отражений (Unity-style, план «отражения объектами
    /// сцены»): ноды иерархии kind: reflection_probe. Пусто — проб нет.
    /// Легаси-список settings.reflection_probes читается при загрузке
    /// и мигрируется сюда (convert.rs), обратно не пишется.
    pub reflection_probes: Vec<SceneReflectionProbeNode>,
    /// Локальные туманные объёмы сцены (цветное свечение внутри тумана).
    pub fog_volumes: Vec<SceneFogVolume>,
    /// Экспозиция композита (этап 24d): дефолт 1.0 — settings.exposure
    /// не пишется.
    pub exposure: f32,
    /// Пост-цепочка (SG7c): ключи .gsg («assets/shader_graphs/x.gsg») в
    /// порядке применения. Пустая — пост-эффектов нет.
    pub post_graphs: Vec<String>,
    /// Scene-owned HDR processing and metering order; excludes fixed stage boundaries.
    pub post_effect_order: PostEffectOrder,
    pub advanced_post: AdvancedPost,
    /// Оверрайды параметров пост-графов (SG9): ключ .gsg → карта значений.
    pub post_params: BTreeMap<String, BTreeMap<String, SgParamValue>>,
    /// Стек compute-графов (SG15): ключи .gsg (класс Compute) в порядке
    /// применения; непустой стек заменяет built-in GTAO. Пустой — GTAO.
    pub compute_graphs: Vec<String>,
    /// Оверрайды параметров compute-графов (SG9): ключ .gsg → карта значений.
    pub compute_params: BTreeMap<String, BTreeMap<String, SgParamValue>>,
    /// Предупреждения последнего from_ges (uid-подмены, дубли id, ноды
    /// без разделов…) — редактор показывает сводкой после загрузки.
    /// Заполняется только из файла: from_world/demo начинают с пустой.
    pub warnings: Vec<String>,
    /// Кастомные параметры (42a): layout surface/material на проект.
    pub custom_params: GesCustomParams,
    /// Явный порядок детей иерархии (v2): из вложенности .ges при чтении,
    /// из мира — при from_world; to_ges раскладывает детей по нему.
    pub child_order: HierarchyOrder,
}

/// Явный порядок детей иерархии (v2): порядок корней и порядок детей по
/// каждому родителю — как в файле (вложенность) или как переставили
/// перетаскиванием в дереве. Читается с фильтром: записи о
/// несуществующих/переехавших id пропускаются, остальные дети остаются
/// в порядке пулов. Прямой сериализации нет: в .ges порядок уходит
/// вложенностью children (from_ges восстанавливает его при чтении).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HierarchyOrder {
    /// Порядок корней (верхний уровень дерева).
    pub roots: Vec<u64>,
    /// Порядок детей по id родителя.
    pub by_parent: std::collections::HashMap<u64, Vec<u64>>,
}

impl HierarchyOrder {
    /// Записей нет — порядок не задаётся явно (фолбэк — порядок пулов).
    pub fn is_empty(&self) -> bool {
        self.roots.is_empty() && self.by_parent.is_empty()
    }

    /// Ранг id в списке порядка: usize::MAX, если id в списке нет —
    /// стабильная сортировка держит такие в конце, не трогая их порядок.
    pub fn rank_of(list: &[u64], id: u64) -> usize {
        list.iter().position(|x| *x == id).unwrap_or(usize::MAX)
    }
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

pub(crate) fn splitmix64(z0: u64) -> u64 {
    let mut z = z0.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Тип действия объекта; не предписывает игровую логику предмета.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InteractionKind {
    #[default]
    Press,
    Pickup,
    Use,
    Inspect,
}

impl InteractionKind {
    pub fn event_name(self) -> &'static str {
        match self {
            Self::Press => "interaction-press",
            Self::Pickup => "interaction-pickup",
            Self::Use => "interaction-use",
            Self::Inspect => "interaction-inspect",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Press => "Нажать",
            Self::Pickup => "Взять",
            Self::Use => "Использовать",
            Self::Inspect => "Осмотреть",
        }
    }

    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Компонент физически доступного игрового объекта.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Interactable {
    #[serde(skip_serializing_if = "is_true")]
    pub enabled: bool,
    pub distance: f32,
    pub action: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub prompt: String,
    #[serde(skip_serializing_if = "is_false")]
    pub one_shot: bool,
    /// Semantics are provided by Behavior Graph, not hardcoded item scripts.
    #[serde(skip_serializing_if = "InteractionKind::is_default")]
    pub kind: InteractionKind,
    /// Optional bool variable on this object's Behavior Graph.
    /// A missing variable is not treated as an unlocked condition.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub require_var: String,
    #[serde(skip_serializing_if = "is_false")]
    pub invert_requirement: bool,
    /// Optional data-authored events on success and rejection.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub success_event: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub failure_event: String,
}

impl Default for Interactable {
    fn default() -> Self {
        Self {
            enabled: true,
            distance: 2.5,
            action: "interact".into(),
            prompt: String::new(),
            one_shot: false,
            kind: InteractionKind::Press,
            require_var: String::new(),
            invert_requirement: false,
            success_event: String::new(),
            failure_event: String::new(),
        }
    }
}

impl Interactable {
    /// Невалидная/нулевая дистанция отключает выбор объекта.
    pub fn reach(&self) -> f32 {
        if self.enabled && self.distance.is_finite() {
            self.distance.clamp(0.0, 100.0)
        } else {
            0.0
        }
    }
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
    /// Отдельная геометрия для navmesh (_walk): не рендер и не физика.
    pub nav_source: bool,
    /// Ragdoll (В2-15): в Play скин-нода становится физической куклой.
    pub ragdoll: bool,
    /// Визуальные скрипты (этап 23b): пути .geb относительно корня
    /// ассетов; пусто — скрипта нет. Несколько скриптов на сущность
    /// тикаются в порядке списка. В файле — uid-ссылки (GesRef).
    pub behavior_graph: Vec<String>,
    /// Игровой UI канваса (Этап 3, docs/ui.md): rel-путь .gui; None —
    /// канваса нет. Мир мержит документ в рантайм UI с префиксом `#<id>/`;
    /// события/свойства канваса адресуются сущности-носителю.
    pub canvas: Option<SceneCanvas>,
    /// Оверрайд стартовых значений переменных скрипта (этап 34d): имя
    /// переменной → значение. Пишутся только отличия от ассета .geb.
    pub script_params: std::collections::BTreeMap<String, crate::behavior_graph::BgValue>,
    /// Видимость (этап 24c): false — не рендерится и без физики в Play
    /// (глаз в «Иерархии»).
    pub enabled: bool,
    /// Отбрасывает тени (этап 38a): false — объект исключён из теневых пассов.
    pub cast_shadows: bool,
    /// Принудительный LOD-уровень (49g): Some(0..3) фиксация; None — пин
    /// из суффикса ссылки (49b), иначе авто.
    pub lod_override: Option<u8>,
    /// Режим reflection-проб объекта (этап Г; Unity ReflectionProbeUsage):
    /// «blend» (дефолт) | «off» | «simple» (только якорная проба).
    pub refl_probes: String,
    /// Якорная проба для «simple»: id ноды reflection_probe (0/None — нет).
    pub refl_probe_anchor: Option<u64>,
    /// Стартовые слои анимации (этап 31c); None — автоплей первого клипа.
    pub animation: Option<GesAnim>,
    /// NLA-композиция (.genla): монтаж поверх клипов скина — назначается
    /// аниматору объекта при загрузке. None — не пишется.
    pub animation_nla: Option<GesRef>,
    /// Анимационная машина (.geam): записи с кривыми смешивания —
    /// назначается аниматору объекта при загрузке (переходы гоняют скрипты).
    /// None — не пишется.
    pub animation_machine: Option<GesRef>,
    /// Скелет (.gskel/.gesk): явная привязка скелетного ассета поверх
    /// скелона скина (регдолл/ИК/NLA-оценка). None — скелет из скина меша.
    pub skeleton: Option<GesRef>,
    /// Поверхности (41b): оверрайды материалов по индексам поверхностей
    /// меша (Unigine-стиль — привязка живёт на ноде, не в меше). Пусто —
    /// все поверхности рисуются материалом объекта.
    pub surfaces: Vec<SceneSurface>,
    /// Поле расселения травы (Э1): None — без кустов. Точки локальные
    /// (ездиют с трансформом); куст рисуется мешем blade материалом объекта.
    pub grass: Option<GesGrassField>,
    /// Хост расселения (Э7): слои произвольных мешей и встроенной травы.
    /// None — хоста нет. Авторские данные — едут в undo-снимки и .ges.
    pub scatter: Option<SceneScatterHost>,
    /// Родитель в иерархии: id объекта сцены; None — корень. id, а не
    /// имя/индекс: переименования и перестановки его не ломают.
    pub parent: Option<u64>,
    /// Теги геймплея (этап 45): маркеры «player»/«enemy»/«target» —
    /// HasTag/FindByTag скриптов и цели AI. В файле пишется только непустой.
    pub tags: Vec<String>,
    /// Слой объекта (ПР2): индекс в слоях проекта (project.gproj), 0 —
    /// «default». Физика Play переводит его в collision_layer тела.
    pub layer: u8,
    /// Звуковые поверхности (footsteps): как у GesMesh — shared-модель.
    pub sound_surfaces: SurfaceBindings,
    /// Риг шагов (footsteps): None — система выключена.
    pub footsteps: Option<FootstepRig>,
    /// None — объект не участвует в игровом взаимодействии.
    pub interactable: Option<Interactable>,
    /// Type-safe components; names resolve to editable .gcs project schemas.
    pub gameplay: GameplayComponents,
    pub component_metadata: super::ComponentMetadata,
}

/// Оверрайд материала одной поверхности (41b): индекс в списке поверхностей
/// ассета + материал. Имя — из ассета при авторинге, в логике не участвует.
/// `params` (42c) — кастомные параметры поверхности: имя → значение,
/// пишутся только отличия от дефолтов layout'а «Мира».
#[derive(Clone, Debug, PartialEq)]
pub struct SceneSurface {
    pub index: u32,
    pub name: String,
    pub material: SceneMaterial,
    pub params: std::collections::BTreeMap<String, f32>,
}

/// Интерполяция пространственного сплайна. Компонент хранится на
/// transform-only GroupNode, поэтому точки задаются в локальном пространстве
/// группы и автоматически наследуют иерархию.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SplineInterpolation {
    Linear,
    #[default]
    CatmullRom,
    Bezier,
}

/// Контрольная точка сплайна. Bezier handles — локальные смещения от точки;
/// Catmull-Rom/Linear их игнорируют. roll применяется вокруг tangent.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct SplinePoint {
    #[serde(default)]
    pub position: [f32; 3],
    #[serde(default, skip_serializing_if = "is_zero3")]
    pub in_handle: [f32; 3],
    #[serde(default, skip_serializing_if = "is_zero3")]
    pub out_handle: [f32; 3],
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub roll: f32,
    #[serde(default = "default_one_f32", skip_serializing_if = "is_one_f32")]
    pub scale: f32,
}

impl Default for SplinePoint {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            in_handle: [0.0; 3],
            out_handle: [0.0; 3],
            roll: 0.0,
            scale: 1.0,
        }
    }
}

pub(crate) fn default_spline_samples_per_segment() -> u16 {
    24
}
pub(crate) fn is_default_spline_samples_per_segment(v: &u16) -> bool {
    *v == default_spline_samples_per_segment()
}

/// Scene-level spline component. Данные не зависят от редактора и
/// одинаково используются Play, Behavior и authoring.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SceneSpline {
    #[serde(default)]
    pub interpolation: SplineInterpolation,
    #[serde(default, skip_serializing_if = "is_false")]
    pub closed: bool,
    #[serde(
        default = "default_spline_samples_per_segment",
        skip_serializing_if = "is_default_spline_samples_per_segment"
    )]
    pub samples_per_segment: u16,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<SplinePoint>,
}

impl Default for SceneSpline {
    fn default() -> Self {
        Self {
            interpolation: SplineInterpolation::CatmullRom,
            closed: false,
            samples_per_segment: default_spline_samples_per_segment(),
            points: vec![
                SplinePoint {
                    position: [0.0, 0.0, 0.0],
                    ..Default::default()
                },
                SplinePoint {
                    position: [3.0, 0.0, 0.0],
                    ..Default::default()
                },
                SplinePoint {
                    position: [6.0, 0.0, 0.0],
                    ..Default::default()
                },
            ],
        }
    }
}

/// Capture settings for a scene-owned mirror. Its local XZ plane is transformed by the node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SceneReflectionPlane {
    pub enabled: bool,
    pub scale: f32,
    pub shadows: bool,
    /// Absent in older scenes, whose captures extend over the entire plane.
    #[serde(default, skip_serializing_if = "is_false")]
    pub bounded: bool,
}

impl Default for SceneReflectionPlane {
    fn default() -> Self {
        Self { enabled: true, scale: 0.5, shadows: true, bounded: false }
    }
}

/// Пустышка (этап 20): transform-only нода — группирует детей и несёт
/// трансформ, ничего не рисует. Аналог dummy-ноды Unigine; в файле —
/// kind: group без payload-раздела. Родитель — id объекта или пустышки.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneGroup {
    pub id: u64,
    pub name: String,

    /// Теги геймплея (как у SceneObject).
    pub tags: Vec<String>,
    pub pos: [f32; 3],
    pub rot_x: f32,
    pub rot_y: f32,
    pub rot_z: f32,
    pub scale: [f32; 3],
    pub parent: Option<u64>,
    /// Визуальные скрипты .geb (пути ассетов — как у объектов; несколько
    /// на сущность тикаются в порядке списка).
    pub behavior_graph: Vec<String>,
    /// Параметры скрипта — как у объектов.
    pub script_params: std::collections::BTreeMap<String, crate::behavior_graph::BgValue>,
    /// Игровой UI канваса (Этап 4): как у объектов.
    pub canvas: Option<SceneCanvas>,
    /// Пространственный сплайн в локальном пространстве группы.
    pub spline: Option<SceneSpline>,
    pub reflection_plane: Option<SceneReflectionPlane>,
}

/// One authored effect instance. Its reference and named overrides survive missing assets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraPostEntry {
    pub graph: GesRef,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, SgParamValue>,
}

/// Камера сцены (этап 21a): позиция + Эйлеров поворот (YXZ) — куда смотрит
/// Play. Параметры проекции и флаг «летящей» камеры (поведение Play —
/// WASD+мышь). С этапа 35a поза — ЛОКАЛЬНАЯ: parent — объект/пустышка
/// (камера — лист иерархии, как у Unity/Unigine), у корней local = мировой.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneCameraNode {
    pub post_stack: Vec<CameraPostEntry>,
    pub id: u64,
    pub name: String,

    /// Теги геймплея (как у SceneObject).
    pub tags: Vec<String>,
    /// Родитель по id — объект ИЛИ пустышка; None — корень. В файле
    /// выражается вложенностью ноды (как у объектов).
    pub parent: Option<u64>,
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
    /// Перспектива (дефолт) или ортография — см. `ortho_size`.
    pub projection: CamProjection,
    /// Полувысота видимой области ортокамеры, м.
    pub ortho_size: f32,
    /// Активная камера Play (35b) — эксклюзивно, как «Main Camera» Unity.
    pub active: bool,
    /// Визуальные скрипты .geb (пути ассетов — как у объектов, 35b).
    pub behavior_graph: Vec<String>,
    /// Параметры скрипта — как у объектов.
    pub script_params: std::collections::BTreeMap<String, crate::behavior_graph::BgValue>,
    /// Игровой UI канваса (Этап 4): как у объектов.
    pub canvas: Option<SceneCanvas>,
}

/// Пост-вольюм сцены (локальный пост): бокс-зона (масштаб = полные
/// размеры) или unbound, с sparse-оверрайдами пост-параметров. Поза —
/// локальная (лист иерархии, как у камер 35a).
#[derive(Clone, Debug, PartialEq)]
pub struct ScenePostVolume {
    pub shape: super::PostVolumeShape,
    pub profile: super::LocalPostProfile,
    pub id: u64,
    pub name: String,

    /// Теги геймплея (как у SceneObject).
    pub tags: Vec<String>,
    /// Родитель по id — объект ИЛИ пустышка; None — корень.
    pub parent: Option<u64>,
    pub pos: [f32; 3],
    pub rot_x: f32,
    pub rot_y: f32,
    pub rot_z: f32,
    /// Полные размеры бокса (юнит-куб масштабируется).
    pub scale: [f32; 3],
    /// Действовать на весь уровень.
    pub unbound: bool,
    /// Выше — применяется позже и выигрывает.
    pub priority: f32,
    /// Ширина фоллау за пределами бокса (мировые единицы).
    pub blend_radius: f32,
    /// Общий множитель силы (0 — выключен).
    pub blend_weight: f32,
    /// Переопределённые пост-параметры: имя поля PostSettingsSnapshot →
    /// значение (vignette_color — Vec3).
    pub settings: std::collections::BTreeMap<String, SgParamValue>,
}

/// Дефолты полей камеры в файле (skip_serializing_if по значению).
pub(crate) const DEFAULT_CAM_FOV: f32 = 50.0;
pub(crate) const DEFAULT_CAM_NEAR: f32 = 0.1;
pub(crate) const DEFAULT_CAM_FAR: f32 = 80.0;
pub(crate) const DEFAULT_CAM_SPEED: f32 = 6.0;
/// rad/px × 1000 — как MOUSE_SENS редактора (0.0022 rad/px).
pub(crate) const DEFAULT_CAM_SENSITIVITY: f32 = 2.2;
/// Полувысота видимой области ортокамеры по умолчанию, м.
pub(crate) const DEFAULT_CAM_ORTHO_SIZE: f32 = 5.0;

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
    /// Сила просвета (backlight, ткань): множитель маски SSS, 1.0 —
    /// максимум (SSS_GAIN в light.wgsl). В .ges не пишется при дефолте.
    pub sss_gain: f32,
    pub ior: f32,
    pub glass_depth: bool,
    /// Raster face selection for stock PBR. Shader Graph uses its own render state.
    pub cull: graphon_render::shader_graph::SgCull,
    /// Ключ альбедо-текстуры в библиотеке ("assets/textures/x.png");
    /// None — без текстуры.
    pub texture: Option<String>,
    /// Карты материала (44b): нормали и металл-шероховатость — ключи
    /// ЛИНЕЙНОЙ data-библиотеки, emissive — цветной; None — карты нет.
    pub texture_normal: Option<String>,
    pub texture_mr: Option<String>,
    pub texture_emissive: Option<String>,
    /// Карта высот для тесселяции: ключ ЛИНЕЙНОЙ data-библиотеки (как
    /// normal/MR); None — выдавливания нет (тесселяция без неё не планируется).
    pub texture_height: Option<String>,
    /// Тесселяция: подразделение треугольников сеткой factor×factor и
    /// выдавливание по texture_height вдоль нормали; None — выключена.
    pub tess: Option<graphon_render::tess::TessSettings>,
    /// Шейдер-граф (SG5): путь .gsg относительно корня ассетов; None —
    /// дефолтная поверхность.
    pub shader: Option<String>,
    /// Материал-ассет (.gmat, этап 43): путь относительно корня ассетов.
    /// Задан — поверхность объекта/поверхности полностью определяется
    /// ассетом, inline-поля не используются (как назначенный материал
    /// в Unity).
    pub material: Option<String>,
    /// Порог среза альфы (листва): альфа-канал альбедо-текстуры ниже
    /// порога отбрасывается. 0 — выключен.
    pub alpha_cutoff: f32,
    /// Рендер-путь поверхности: false — deferred (gbuffer), true — forward
    /// (пасс forward_lit). Зеркало MaterialSnapshot.forward.
    pub forward: bool,
    /// Режим среза альфы в forward-пути (hashed alpha test, Wyman'17).
    /// Зеркало MaterialSnapshot.alpha_hashed.
    pub alpha_hashed: bool,
    /// Mesh blend (depth fade): дистанция в метрах, на которой покрытие
    /// альфы гасится у пересечения с чужой геометрией. 0 — выключен.
    /// Зеркало MaterialSnapshot.fade_distance.
    pub fade_distance: f32,
    /// Оверрайды параметров шейдер-графа (SG9): только отличия от дефолтов
    /// ассета (аналог MaterialPropertyBlock у Unity).
    pub sg_params: BTreeMap<String, SgParamValue>,
    /// Значения кастомных параметров материального набора (42d): только
    /// отличия от дефолтов layout'а «Мира»; в файле — ключ `custom_params`
    /// (имя `params` занято sg_params). Мировое зеркало —
    /// [`crate::world::MeshInstance::material_params`].
    pub params: BTreeMap<String, f32>,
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
            material: None,
            alpha_cutoff: 0.0,
            forward: false,
            alpha_hashed: false,
            fade_distance: 0.0,
            sg_params: BTreeMap::new(),
            params: BTreeMap::new(),
        }
    }
}

/// Точечный свет: цвет хранится до умножения на intensity — слайдеры
/// редактора двигают их независимо.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneLight {
    pub id: u64,
    pub name: String,

    /// Теги геймплея (как у SceneObject).
    pub tags: Vec<String>,
    /// Родитель — объект/пустышка (этап 39, вложенность нод в .ges);
    /// None — корень. pos локальный (у корней = мировой).
    pub parent: Option<u64>,
    pub pos: [f32; 3],
    pub color: [f32; 3],
    pub intensity: f32,
    pub radius: f32,
    /// Прожектор (этап 36); None — всенаправленный точечный.
    pub spot: Option<SceneSpot>,
    /// Отбрасывает тени (этап 38a).
    pub cast_shadows: bool,
    /// Визуальные скрипты .geb (пути ассетов — как у объектов; несколько
    /// на сущность тикаются в порядке списка).
    pub behavior_graph: Vec<String>,
    /// Параметры скрипта — как у объектов.
    pub script_params: std::collections::BTreeMap<String, crate::behavior_graph::BgValue>,
}

/// Параметры прожектора сцены (мировое зеркало — world::SpotParams): углы
/// в конвенции солнца; внутренний конус = угол × (1 − soft).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct SceneSpot {
    pub yaw: f32,
    pub pitch: f32,
    pub angle: f32,
    pub soft: f32,
}

/// Размер источника солнца по умолчанию — tan углового радиуса (прежняя
/// константа SOFT PCSS-марча теней).
pub const DEFAULT_SUN_SIZE: f32 = 0.14;

/// Солнце. `dir` — от сцены К солнцу, нормализуется при сборке мира.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct SceneSun {
    pub dir: [f32; 3],
    pub color: [f32; 3],
    pub intensity: f32,
    /// Размер источника для PCSS (tan углового радиуса); 0 — жёсткие тени.
    /// Дефолт = прежний вид (константа SOFT марча); старые .ges без поля
    /// грузятся с ним, дефолтный не пишется (канонический дамп стабилен).
    #[serde(
        default = "default_sun_size",
        skip_serializing_if = "is_default_sun_size"
    )]
    pub size: f32,
}

/// serde-дефолт `SceneSun::size`.
pub(crate) fn default_sun_size() -> f32 {
    DEFAULT_SUN_SIZE
}

/// Не писать `size:`, равный дефолту (как cast_shadows: true у огней).
pub(crate) fn is_default_sun_size(v: &f32) -> bool {
    *v == DEFAULT_SUN_SIZE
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

    /// Теги геймплея (как у SceneObject).
    pub tags: Vec<String>,
    /// Родитель — объект/пустышка (этап 39, вложенность нод); None — корень.
    pub parent: Option<u64>,
    pub center: [f32; 3],
    /// Поворот пятна (Эйлер YXZ, радианы) — 39: сохраняется в transform
    /// ноды (раньше терялся при save/load).
    pub rot: [f32; 3],
    pub diameter: f32,
    pub color: [f32; 3],
    pub alpha: f32,
    pub roughness: f32,
    /// Материал декали (.gdm, 50b): None — цветное пятно (прежний вид).
    pub material: Option<GesRef>,
}

/// Частицы (этап 17, зеркало [`ParticlesNode`]): поведение —
/// [`ParticleParams`] целиком; текстура — ключ библиотеки.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneParticles {
    pub id: u64,
    pub name: String,

    /// Теги геймплея (как у SceneObject).
    pub tags: Vec<String>,
    /// Родитель — объект/пустышка (этап 39; бывший attach с полным
    /// локальным трансформом); None — свободная система.
    pub parent: Option<u64>,
    /// Позиция без родителя (мир); с родителем — ЛОКАЛЬНЫЙ offset.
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

/// Authoring options shared by scene, prefab and runtime emitters. Older scenes
/// were always active (including edit mode), distance-attenuated and autoplayed.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct AudioSourceSettings {
    pub enabled: bool,
    pub spatial: bool,
    pub play_on_awake: bool,
    pub editor_autoplay: bool,
    /// Force a spatialized mono upload of stereo clips instead of legacy stereo.
    pub spatialize_stereo: bool,
}

impl Default for AudioSourceSettings {
    fn default() -> Self {
        Self { enabled: true, spatial: true, play_on_awake: true, editor_autoplay: true, spatialize_stereo: false }
    }
}

impl AudioSourceSettings {
    pub fn is_legacy(&self) -> bool { *self == Self::default() }
    pub fn component() -> Self { Self { editor_autoplay: false, spatialize_stereo: true, ..Self::default() } }
}

/// Эмиттер звука (зеркало [`AudioEmitter`]): буфер — ключ библиотеки
/// звука («procedural:имя» или путь WAV); parent — объект/пустышка
/// (этап 39; бывший attach), в файле выражен вложенностью ноды.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneAudioEmitter {
    pub source: AudioSourceSettings,
    pub id: u64,
    pub name: String,

    /// Теги геймплея (как у SceneObject).
    pub tags: Vec<String>,
    pub buffer: String,
    /// Шина микшера (имя из project.gproj; пусто — мастер).
    pub bus: String,
    pub parent: Option<u64>,
    /// Позиция без родителя (мир).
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scatter_fields: Vec<GesSceneScatterField>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instance_files: Vec<GesInstanceFile>,
    pub settings: GesSettings,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<GesNode>,
}

/// Кастомный параметр (42a): имя (латиница/цифры/_ — станет полем
/// WGSL-структуры), тип и дефолт.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesCustomParam {
    pub name: String,
    /// "f32" | "i32" | "u32".
    #[serde(default = "default_param_kind")]
    pub kind: String,
    #[serde(default)]
    pub default: f64,
}

/// Три независимых layout'а кастомных параметров (42a/42b/42e, как в
/// Unigine 2.20): поверхностные (у каждой поверхности свои), материальные
/// (общие для всех поверхностей материала) и глобальные (слова Frame
/// uniform, видны всем графам).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct GesCustomParams {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub surface: Vec<GesCustomParam>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub material: Vec<GesCustomParam>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub global: Vec<GesCustomParam>,
}

pub(crate) fn default_param_kind() -> String {
    "f32".to_string()
}

pub(crate) fn is_default_custom_params(p: &GesCustomParams) -> bool {
    p.surface.is_empty() && p.material.is_empty() && p.global.is_empty()
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesHeader {
    #[serde(default, skip_serializing_if = "is_false")]
    pub prefab_packed: bool,
    pub version: u32,
    pub name: String,
}

/// Глобальные настройки (всё, что не нода): камера, солнце, окружение, звук.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alife_authoring: Option<graphon_alife::SceneAlifeAuthoring>,
    pub camera: SceneCamera,
    #[serde(
        default,
        skip_serializing_if = "crate::world::time_of_day::TimeOfDaySettings::is_default"
    )]
    pub time_of_day: crate::world::time_of_day::TimeOfDaySettings,
    #[serde(
        default,
        skip_serializing_if = "crate::world::weather::WeatherSettings::is_default"
    )]
    pub weather: crate::world::weather::WeatherSettings,
    pub sun: SceneSun,
    pub ambient: SceneAmbient,
    #[serde(default)]
    pub audio: SceneAudioSettings,
    #[serde(default, skip_serializing_if = "is_default_physics")]
    pub physics: ScenePhysicsSettings,
    /// Плотность тумана (этап 24d): дефолт движка не пишется.
    #[serde(default, skip_serializing_if = "is_default_fog")]
    pub fog: SceneFogSettings,
    /// Legacy scene-wide switch written by tools predating independent fog sources.
    #[serde(default, rename = "fog_enabled", skip_serializing)]
    pub(crate) legacy_fog_enabled: Option<bool>,
    /// SSAO (GTAO) из узла «Мир»: радиус/сила/степень/вкл. Дефолт —
    /// прежние константы gtao.wgsl — не пишется (старые .ges грузятся
    /// с прежним видом).
    #[serde(default, skip_serializing_if = "SsaoSettings::is_default")]
    pub ssao: SsaoSettings,
    /// SAO (GShade AO_SAO) из узла «Мир»: вкл/радиус/bias/сила. Дефолт
    /// (выключен) не пишется — старые .ges грузятся без SAO.
    #[serde(default, skip_serializing_if = "SaoSettings::is_default")]
    pub sao: SaoSettings,
    /// Окклюзионный куллинг из узла «Мир»: вкл/порог кадров/запас/mip-сдвиг.
    /// Дефолт (выключен) не пишется — старые .ges грузятся без окклюзии.
    #[serde(default, skip_serializing_if = "OcclusionSettings::is_default")]
    pub occlusion: OcclusionSettings,
    /// Тени солнца из узла «Мир»: дальность/каскады/сплиты/разрешение/bias/
    /// мягкость/blur. Дефолт (прежние константы движка) не пишется —
    /// старые .ges грузятся с прежним видом теней.
    #[serde(default, skip_serializing_if = "ShadowSettings::is_default")]
    pub shadows: ShadowSettings,
    /// Небо (нода «Мир»): режим/файл HDRI/sky-граф/яркость. Дефолт
    /// (процедурное, без файлов, яркость 1.0) не пишется — старые .ges
    /// грузятся с процедурным небом.
    #[serde(
        default,
        skip_serializing_if = "graphon_render::atmosphere::AtmosphereSnapshot::is_default"
    )]
    pub atmosphere: graphon_render::atmosphere::AtmosphereSnapshot,
    #[serde(default, skip_serializing_if = "is_default_sky_mode")]
    pub sky_mode: crate::world::SkyMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_thickness_map: Option<GesRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sky_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sky_graph: Option<String>,
    /// Игровой UI: rel-путь `.gui` (settings.ui_doc).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_doc: Option<String>,
    /// Постановочная последовательность `.geseq` (uid+путь): Play
    /// разыгрывает таймлайн; нет — сцена играется как есть. Канонически
    /// пишется активный ref; старая версия читает только его.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<GesRef>,
    /// Список последовательностей сцены (Э9): >1 пишется, один — только
    /// `sequence` (совместимость старых движков).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sequences: Vec<GesRef>,
    /// Активная последовательность (индекс); 0 не пишется.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub active_sequence: u32,
    /// Активный тейк активной `.geseq`; 0 — «Основной», не пишется.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub active_take: u32,
    /// Тейки по файлам `sequences` (параллельный вектор). Пишется, только
    /// если хотя бы один тейк не «Основной»; длина на чтении дополняется
    /// нулями до числа refs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sequence_takes: Vec<u32>,
    /// Локализация UI (Этап 4.8): код языка — словарь `assets/ui/loc/<lang>.yaml`
    /// резолвит `@key` в Text/Button. Дефолт "ru" — в .ges не пишется.
    #[serde(
        default = "default_ui_lang",
        skip_serializing_if = "is_default_ui_lang"
    )]
    pub ui_lang: String,
    #[serde(default = "default_exposure", skip_serializing_if = "is_one_exposure")]
    pub sky_intensity: f32,
    /// Запечённый навмеш сцены: rel-путь от `assets/` до `.genav`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub navmesh: Option<String>,
    /// ЛЕГАСИ (APV этап 1), читается из старых .ges: единственный объём
    /// проб. При чтении мигрирует в probe_volumes одной записью; при записи
    /// не пишется (авторинг ходит только через probe_volumes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_volume: Option<SceneProbeVolume>,
    /// ЛЕГАСИ (APV этап 1): .gepv единственного объёма — мигрирует в
    /// probe_volumes[0].rel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_volume_rel: Option<String>,
    /// ЛЕГАСИ (APV этап 1): параметры бейка единственного объёма —
    /// мигрируют в probe_volumes[0].bake.
    #[serde(
        default,
        skip_serializing_if = "crate::probes::ProbeBakeConfig::is_default"
    )]
    pub probe_bake: crate::probes::ProbeBakeConfig,
    /// Мультивольюмы APV (этап 2): именованный список объёмов; у каждого
    /// своя сетка, бейк и .gepv. Пустой список не пишется.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub probe_volumes: Vec<SceneProbeVolumeEntry>,
    /// Reflection-пробы (план «аналог HDRP», Этап 4): список в settings.
    /// Пустой не пишется — старые .ges читаются без проб.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reflection_probes: Vec<SceneReflectionProbe>,
    /// Material asset UID -> scene node ID (never the transient capture slot).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub planar_material_bindings: BTreeMap<u64, u64>,
    /// Кастомные параметры (42a): layout на проект — шейдеры читают по
    /// Surface ID/Material ID. Пусто — секция не пишется.
    #[serde(default, skip_serializing_if = "is_default_custom_params")]
    pub custom_params: GesCustomParams,
    /// Экспозиция композита (этап 24d): 1.0 не пишется.
    #[serde(default = "default_exposure", skip_serializing_if = "is_one_exposure")]
    pub exposure: f32,
    /// Пост-цепочка (SG7c): упорядоченные ссылки на .gsg (класс Post) —
    /// fullscreen-пассы до тонмапа. Пустая не пишется.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub post_graphs: Vec<GesRef>,
    #[serde(
        default,
        with = "post_effect_order",
        skip_serializing_if = "post_effect_order::is_default"
    )]
    pub post_effect_order: PostEffectOrder,
    #[serde(default, skip_serializing_if = "advanced_post::is_default")]
    pub advanced_post: AdvancedPost,
    /// Оверрайды параметров пост-графов (SG9): rel-путь → карта значений.
    /// Пустая не пишется.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub post_params: BTreeMap<String, BTreeMap<String, SgParamValue>>,
    /// Стек compute-графов (SG15): упорядоченные ссылки на .gsg (класс
    /// Compute). Пустой не пишется.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compute_graphs: Vec<GesRef>,
    /// Оверрайды параметров compute-графов (SG9): rel-путь → карта значений.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub compute_params: BTreeMap<String, BTreeMap<String, SgParamValue>>,
    /// Локальные туманные объёмы: ЛЕГАСИ (до переезда в ноды иерархии
    /// kind: fog_volume). Читается в from_ges и конвертируется в ноды,
    /// при записи не пишется. Пустой список не пишется.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fog_volumes: Vec<GesFogVolumeLegacy>,
}

/// Туман сцены: глобальный exp-профиль (плотность у земли + высотный
/// спад), ветер/шум и ленты «река/слой». Дефолт движка не пишется.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SceneFogSettings {
    /// Mean scattering cosine of illuminated fog; legacy scenes are isotropic.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub anisotropy: f32,
    /// Absent in older scenes: the legacy editor preference supplies this switch.
    #[serde(
        default,
        alias = "fog_enabled",
        skip_serializing_if = "Option::is_none"
    )]
    pub global_enabled: Option<bool>,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub local_enabled: bool,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub base_height: f32,
    /// Fraction of current frame in temporal accumulation; 1 disables history.
    #[serde(
        default = "default_fog_temporal_alpha",
        skip_serializing_if = "is_default_fog_temporal_alpha"
    )]
    pub temporal_alpha: f32,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub spatial_filter: bool,
    #[serde(
        default = "default_fog_volume_tint",
        skip_serializing_if = "is_default_fog_volume_tint"
    )]
    pub tint: [f32; 3],
    /// Плотность у земли (1/м).
    #[serde(default = "default_fog_density")]
    pub density: f32,
    /// Высотный спад глобального профиля (1/м; рендерная константа 0.15
    /// переехала в сцену).
    #[serde(default = "default_fog_height_falloff")]
    pub height_falloff: f32,
    /// Ветер (скорость прокрутки шума по xz, м/с).
    #[serde(default)]
    pub wind: [f32; 2],
    #[serde(
        default,
        skip_serializing_if = "graphon_render::snapshot::FogNoiseMode::is_auto"
    )]
    pub noise_mode: graphon_render::snapshot::FogNoiseMode,
    /// Масштаб шума в м⁻¹. Для старого PNG это повторы по XZ.
    #[serde(default = "default_fog_noise_scale")]
    pub noise_scale: f32,
    /// Сила шума 0..1 (0 — выкл).
    #[serde(default)]
    pub noise_strength: f32,
    /// Дальность тома тумана (м): froxel-сетка по Z маппится на
    /// [near, min(cam_far, max_distance)] — с игровыми дальностями камеры
    /// шаг срезов не растягивается (TLoU2-стиль). Дефолт — рендерная
    /// константа FOG_MAX_DISTANCE_DEFAULT.
    #[serde(default = "default_fog_max_distance")]
    pub max_distance: f32,
    /// Наложение тумана на env-небо (HDRI/шейдер-граф; строка
    /// off/blend/full — процедурное небо туманится всегда). Дефолт off —
    /// поведение до появления режимов.
    #[serde(default, skip_serializing_if = "is_default_fog_sky_mode")]
    pub sky_mode: graphon_render::snapshot::FogSkyMode,
    /// Доля тумана в режиме смешивания (0..1).
    #[serde(
        default = "default_fog_sky_blend",
        skip_serializing_if = "is_default_fog_sky_blend"
    )]
    pub sky_blend: f32,
    /// Rel-путь текстуры шума (паттерн sky_env; декод — при загрузке сцены).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noise: Option<String>,
    /// Карта высот для ленты «рельеф» (luma8: 0..1 → высота·heightmap_height;
    /// декод — при загрузке сцены). None — рельефа нет, река не маскируется.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heightmap: Option<String>,
    /// Мировой угол покрытия карты высот (м, xz).
    #[serde(default, skip_serializing_if = "is_zero_fog_hm_offset")]
    pub heightmap_offset: [f32; 2],
    /// Размер покрытия карты высот (м по x/z; uv = (world − offset)/size).
    #[serde(
        default = "default_fog_hm_size",
        skip_serializing_if = "is_default_fog_hm_size"
    )]
    pub heightmap_size: [f32; 2],
    /// Мировая высота рельефа: H = tex.r · heightmap_height.
    #[serde(
        default = "default_fog_hm_height",
        skip_serializing_if = "is_default_fog_hm_height"
    )]
    pub heightmap_height: f32,
    /// Ленты плотности (рендер вмещает MAX_FOG_BANDS = 8 — лишние режем).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bands: Vec<SceneFogBand>,
}

fn default_fog_temporal_alpha() -> f32 {
    0.06
}
fn is_default_fog_temporal_alpha(v: &f32) -> bool {
    *v == default_fog_temporal_alpha()
}
fn default_fog_density() -> f32 {
    0.004
}
fn default_fog_height_falloff() -> f32 {
    0.15
}
fn default_fog_noise_scale() -> f32 {
    1.0
}
fn is_zero_fog_hm_offset(v: &[f32; 2]) -> bool {
    *v == [0.0; 2]
}
fn is_default_fog_hm_size(v: &[f32; 2]) -> bool {
    *v == default_fog_hm_size()
}
fn is_default_fog_hm_height(v: &f32) -> bool {
    *v == default_fog_hm_height()
}
fn default_fog_hm_size() -> [f32; 2] {
    [100.0; 2]
}
fn default_fog_hm_height() -> f32 {
    50.0
}
fn default_fog_max_distance() -> f32 {
    graphon_render::snapshot::FOG_MAX_DISTANCE_DEFAULT
}
fn default_fog_sky_blend() -> f32 {
    0.5
}
pub(crate) fn is_default_fog_sky_mode(m: &graphon_render::snapshot::FogSkyMode) -> bool {
    *m == graphon_render::snapshot::FogSkyMode::default()
}
pub(crate) fn is_default_fog_sky_blend(b: &f32) -> bool {
    *b == default_fog_sky_blend()
}

impl Default for SceneFogSettings {
    fn default() -> Self {
        Self {
            global_enabled: None,
            local_enabled: true,
            base_height: 0.0,
            tint: [1.0; 3],
            temporal_alpha: default_fog_temporal_alpha(),
            spatial_filter: true,
            density: default_fog_density(),
            anisotropy: 0.0,
            height_falloff: default_fog_height_falloff(),
            wind: [0.0; 2],
            noise_scale: default_fog_noise_scale(),
            noise_mode: Default::default(),
            noise_strength: 0.0,
            max_distance: default_fog_max_distance(),
            sky_mode: graphon_render::snapshot::FogSkyMode::default(),
            sky_blend: default_fog_sky_blend(),
            noise: None,
            heightmap: None,
            heightmap_offset: [0.0; 2],
            heightmap_size: default_fog_hm_size(),
            heightmap_height: default_fog_hm_height(),
            bands: Vec::new(),
        }
    }
}

/// Туманная лента: добавка плотности с профилем по высоте. Река —
/// экспоненциальный спад от уровня воды; слой — гауссова полоса.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct SceneFogBand {
    pub kind: FogBandKind,
    /// Пиковая плотность (1/м).
    pub density: f32,
    /// Река — уровень воды (м); слой — центр полосы (м).
    pub level: f32,
    /// Река — спад k (1/м); слой — ширина w (м).
    pub softness: f32,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum FogBandKind {
    River,
    Layer,
    Terrain,
}

impl SceneFogBand {
    /// Маппинг в снапшот рендера.
    pub fn to_snapshot(&self) -> graphon_render::snapshot::FogBandSnapshot {
        use graphon_render::snapshot::FogBandKind as K;
        graphon_render::snapshot::FogBandSnapshot {
            kind: match self.kind {
                FogBandKind::River => K::River,
                FogBandKind::Layer => K::Layer,
                FogBandKind::Terrain => K::Terrain,
            },
            density: self.density,
            level: self.level,
            softness: self.softness,
        }
    }

    pub fn from_snapshot(b: &graphon_render::snapshot::FogBandSnapshot) -> Self {
        use graphon_render::snapshot::FogBandKind as K;
        Self {
            kind: match b.kind {
                K::River => FogBandKind::River,
                K::Layer => FogBandKind::Layer,
                K::Terrain => FogBandKind::Terrain,
            },
            density: b.density,
            level: b.level,
            softness: b.softness,
        }
    }
}

impl SceneFogSettings {
    /// Маппинг в снапшот рендера (рендерные дефолты — в Default там).
    pub fn to_snapshot(&self) -> graphon_render::snapshot::FogSettingsSnapshot {
        graphon_render::snapshot::FogSettingsSnapshot {
            anisotropy: graphon_render::snapshot::fog_anisotropy(self.anisotropy),
            density: self.density,
            height_falloff: self.height_falloff,
            wind: self.wind,
            noise_scale: self.noise_scale,
            noise_mode: self.noise_mode,
            noise_strength: self.noise_strength,
            max_distance: self.max_distance,
            sky_mode: self.sky_mode,
            sky_blend: self.sky_blend,
            temporal_alpha: self.temporal_alpha,
            spatial_filter: self.spatial_filter,
            base_height: self.base_height,
            tint: Vec3::from_array(self.tint),
            bands: self
                .bands
                .iter()
                .filter(|b| b.kind == FogBandKind::Layer)
                .map(SceneFogBand::to_snapshot)
                .collect(),
        }
    }

    /// Restore disabled legacy entries at their authored positions without allowing them
    /// into a renderer snapshot. Layer edits/deletes are merged back on explicit save.
    pub fn from_world_fog(world: &World) -> Self {
        let s = &world.fog;
        let old = &world.fog_authored;
        let mut edited = s.bands.iter().map(SceneFogBand::from_snapshot);
        let mut bands = Vec::new();
        for b in &old.bands {
            if b.kind == FogBandKind::Layer {
                bands.extend(edited.next());
            } else {
                bands.push(*b);
            }
        }
        bands.extend(edited);
        Self {
            global_enabled: old.global_enabled.map(|_| world.fog_enabled).or_else(|| {
                (!world.fog_enabled || world.fog_enabled != world.legacy_fog_pref)
                    .then_some(world.fog_enabled)
            }),
            local_enabled: world.local_fog_enabled,
            temporal_alpha: s.temporal_alpha,
            spatial_filter: s.spatial_filter,
            base_height: s.base_height,
            tint: s.tint.to_array(),
            density: s.density,
            anisotropy: graphon_render::snapshot::fog_anisotropy(s.anisotropy),
            height_falloff: s.height_falloff,
            wind: s.wind,
            noise_scale: s.noise_scale,
            noise_mode: s.noise_mode,
            noise_strength: s.noise_strength,
            max_distance: s.max_distance,
            sky_mode: s.sky_mode,
            sky_blend: s.sky_blend,
            noise: world.fog_noise.as_ref().map(|n| n.rel.clone()),
            bands,
            ..old.clone()
        }
    }

    pub(crate) fn migration_warning(&self) -> Option<String> {
        let mut retired = Vec::new();
        for (kind, name) in [
            (FogBandKind::River, "River"),
            (FogBandKind::Terrain, "Terrain"),
        ] {
            if self.bands.iter().any(|b| b.kind == kind) {
                retired.push(name);
            }
        }
        // Transform metadata may survive after the old heightmap was cleared.
        // Warn only for an assigned resource, not its dormant settings.
        if self
            .heightmap
            .as_deref()
            .is_some_and(|path| !path.trim().is_empty())
        {
            retired.push("fog heightmap");
        }
        (!retired.is_empty()).then(|| format!(
            "Туман: {} отключены; данные сохранены. Для эффекта у поверхности используйте Baked Volume с правилом Above Surface.",
            retired.join(", ")))
    }
}

/// Локальный туманный объём сцены: сфера с локальной плотностью и цветным
/// инскаттером (эмиссивное свечение, от света не зависит). Нода иерархии
/// (лист, как пост-вольюмы): центр = transform.pos, родитель — объект или
/// пустышка.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SceneFogVolume {
    #[serde(default, skip_serializing_if = "FogMediumSettings::is_default")]
    pub medium: FogMediumSettings,
    pub id: u64,
    pub name: String,

    /// Теги геймплея (как у SceneObject).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Родитель по id — объект ИЛИ пустышка; None — корень (лист иерархии,
    /// родителем волюм быть не может).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u64>,
    #[serde(default = "default_fog_volume_tint", skip_serializing_if = "is_one3")]
    pub scale: [f32; 3],
    pub pos: [f32; 3],
    pub rot_x: f32,
    pub rot_y: f32,
    pub rot_z: f32,
    /// Радиус сферы (м). Legacy froxel и Sphere Volume.
    pub radius: f32,
    /// "sphere" (default) либо "box".
    #[serde(
        default = "default_volume_shape",
        skip_serializing_if = "is_default_volume_shape"
    )]
    pub shape: String,
    /// Полуразмеры ориентированного Box bounds, м.
    #[serde(
        default = "default_volume_box_extents",
        skip_serializing_if = "is_default_volume_box_extents"
    )]
    pub box_half_extents: [f32; 3],
    /// Цвет инскаттера (линейный, альбедо тумана).
    pub tint: [f32; 3],
    /// Пиковая плотность в центре (1/м).
    pub density: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shader: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<String>,
    #[serde(
        default = "default_volume_atlas",
        skip_serializing_if = "is_default_volume_atlas"
    )]
    pub atlas: [u32; 2],
    #[serde(
        default = "default_volume_steps",
        skip_serializing_if = "is_default_volume_steps"
    )]
    pub steps: u32,
    #[serde(default, skip_serializing_if = "is_default_volume_shadow_steps")]
    pub shadow_steps: u32,
    #[serde(
        default = "default_volume_shadow_distance",
        skip_serializing_if = "is_default_volume_shadow_distance"
    )]
    pub shadow_distance: f32,
}

/// Легаси-формат локальных туманных объёмов в `settings.fog_volumes`
/// (до переезда в ноды иерархии kind: fog_volume): читается при загрузке
/// и конвертируется в корневые ноды; при записи не пишется. Формат полей
/// не менять — это контракт со старыми .ges.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct GesFogVolumeLegacy {
    pub center: [f32; 3],
    pub radius: f32,
    pub tint: [f32; 3],
    pub density: f32,
}

/// Легаси-формат reflection-проб в `settings.reflection_probes` (план
/// «аналог HDRP», Этап 4 — до переезда в ноды иерархии
/// kind: reflection_probe): читается при загрузке и конвертируется в
/// корневые ноды; при записи не пишется. Формат полей не менять — это
/// контракт со старыми .ges.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct SceneReflectionProbe {
    pub pos: [f32; 3],
    /// Радиус сферы влияния, м. Не пишется дефолт 10.
    #[serde(
        default = "default_reflection_probe_radius",
        skip_serializing_if = "is_default_reflection_probe_radius"
    )]
    pub radius: f32,
    /// Ширина кромки бленда у границы сферы, м (0 — жёсткая граница).
    /// Не пишется дефолт 1.
    #[serde(
        default = "default_reflection_probe_blend",
        skip_serializing_if = "is_default_reflection_probe_blend"
    )]
    pub blend_distance: f32,
    /// Множитель радианса проб (0 — проба выключена). 1.0 не пишется.
    #[serde(default = "default_one_f32", skip_serializing_if = "is_one_f32")]
    pub intensity: f32,
}

pub(crate) fn default_reflection_probe_radius() -> f32 {
    10.0
}
pub(crate) fn is_default_reflection_probe_radius(v: &f32) -> bool {
    *v == 10.0
}
pub(crate) fn default_reflection_probe_blend() -> f32 {
    1.0
}
pub(crate) fn is_default_reflection_probe_blend(v: &f32) -> bool {
    *v == 1.0
}

impl SceneReflectionProbe {
    /// Маппинг в снапшот рендера.
    pub fn to_snapshot(&self) -> graphon_render::snapshot::ReflectionProbeSnapshot {
        graphon_render::snapshot::ReflectionProbeSnapshot {
            position: glam::Vec3::from_array(self.pos),
            radius: self.radius,
            blend_distance: self.blend_distance,
            intensity: self.intensity,
            ..Default::default()
        }
    }

    /// Обратно, из мира.
    pub fn from_snapshot(s: &graphon_render::snapshot::ReflectionProbeSnapshot) -> Self {
        Self {
            pos: s.position.to_array(),
            radius: s.radius,
            blend_distance: s.blend_distance,
            intensity: s.intensity,
        }
    }
}

/// Reflection-проба сцены (Unity-style): нода-лист иерархии; центр сферы
/// влияния = pos, радиус — поле (масштаб трансформа не используется).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SceneReflectionProbeNode {
    pub id: u64,
    pub name: String,

    /// Теги геймплея (как у SceneObject).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Родитель по id — объект ИЛИ пустышка; None — корень (лист
    /// иерархии, родителем проба быть не может).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u64>,
    pub pos: [f32; 3],
    pub rot_x: f32,
    pub rot_y: f32,
    pub rot_z: f32,
    /// Радиус сферы влияния (м; только форма «sphere»).
    pub radius: f32,
    /// Ширина кромки бленда у границы объёма, м (0 — жёсткая граница).
    pub blend_distance: f32,
    /// Множитель радианса пробы (яркость отражения; 1.0 — нейтраль).
    pub intensity: f32,
    /// Форма объёма: «sphere» (дефолт) | «box» (Unity Reflection Probe).
    pub shape: String,
    /// Полуразмеры бокса (м; только «box»).
    pub box_half_extents: [f32; 3],
    /// Смещение центра бокса от точки захвата в локальных осях ноды (м).
    pub box_offset: [f32; 3],
    /// Box projection (параллакс-коррекция сэмпла; только «box»).
    pub box_projection: bool,
    /// Важность (Unity Importance) — при переполнении бюджета кадра
    /// выживают более важные.
    pub importance: i32,
    /// Режим захвата: «realtime» (дефолт) | «baked» | «custom».
    pub mode: String,
    /// Запечённая кубмапа .gecube (rel под assets/); только baked/custom.
    pub baked_rel: Option<String>,
}

/// Объём световых проб (запечённый GI): мировой бокс + разрешение
/// равномерной сетки. «Адаптивность» — валидность и сдвиг проб при бейке
/// (флаг в .gepv), деление на брики — следующие этапы. Сцена несёт список
/// таких объёмов (SceneProbeVolumeEntry), шейдерный сэмплинг блендит
/// перекрывающиеся боксы кроссфейдом.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct SceneProbeVolume {
    /// Мировой центр бокса сетки.
    pub center: [f32; 3],
    /// Полные размеры бокса (м).
    pub size: [f32; 3],
    /// Число проб по осям (≥2 — угловые пробы на границах бокса).
    pub resolution: [u32; 3],
}

impl Default for SceneProbeVolume {
    fn default() -> Self {
        Self {
            center: [0.0, 1.5, 0.0],
            size: [20.0, 6.0, 20.0],
            resolution: [16, 6, 16],
        }
    }
}

/// Ручной бокс плотности проб (этап 4): подобласть объёма, где счётчик
/// плотности ячейки умножается на `mul`. mul > 1 — плотнее (больше
/// вставок уточнения), 0 < mul < 1 — реже, mul = 0 — exclusion (вставок
/// нет; базовая сетка бокс всё равно покрывает). Вложенные боксы:
/// действует самый внутренний (наименьший объём). Мировые координаты.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct ProbeDensityBox {
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub mul: f32,
}

/// Именованный объём проб списка сцены (APV этап 2): геометрия сетки +
/// собственные параметры бейка + привязанный .gepv. Имя — подпись в UI и
/// часть имени файла `probes/<сцена>__<имя>.gepv`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SceneProbeVolumeEntry {
    pub name: String,
    pub volume: SceneProbeVolume,
    /// Параметры бейка вольюма; дефолт в .ges не пишется.
    #[serde(
        default,
        skip_serializing_if = "crate::probes::ProbeBakeConfig::is_default"
    )]
    pub bake: crate::probes::ProbeBakeConfig,
    /// Запечённый ассет (.gepv): rel-путь; декод — при загрузке сцены
    /// (world/load.rs). None — вольюм ещё не пекли.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rel: Option<String>,
    /// Множитель плотности адаптивной сетки (счётчики ячеек ×density):
    /// > 1 — больше вставок уточнения, < 1 — реже. Вход планировщика
    /// кирпичей (bricks.rs), действует при adaptive-бейке. Дефолт в .ges
    /// не пишется.
    #[serde(
        default = "default_probe_density",
        skip_serializing_if = "is_default_probe_density"
    )]
    pub density: f32,
    /// Ручные боксы плотности (adjustment/exclusion) — тоже вход
    /// планировщика; пустой список в .ges не пишется.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub density_boxes: Vec<ProbeDensityBox>,
}

pub(crate) fn default_probe_density() -> f32 {
    1.0
}

pub(crate) fn is_default_probe_density(d: &f32) -> bool {
    *d == 1.0
}

pub(crate) fn is_default_fog(f: &SceneFogSettings) -> bool {
    *f == SceneFogSettings::default()
}

/// Процедурное небо — дефолт: в .ges не пишется (режим сериализуется
/// строкой: procedural/hdri/graph — см. SkyMode).
pub(crate) fn is_default_sky_mode(m: &crate::world::SkyMode) -> bool {
    *m == crate::world::SkyMode::default()
}

pub(crate) fn is_one_exposure(e: &f32) -> bool {
    *e == 1.0
}

/// serde-дефолт экспозиции (f32::default = 0.0 не годится).
pub(crate) fn default_exposure() -> f32 {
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
    /// Локальный пост-вольюм (UE PostProcessVolume): зона с оверрайдами
    /// пост-параметров.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_volume: Option<GesPostVolume>,
    /// Локальный туманный объём: сфера с цветным инскаттером (центр —
    /// transform.pos ноды, радиус — поле раздела).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fog_volume: Option<GesFogVolume>,
    /// Reflection-проба: сфера влияния (центр — transform.pos ноды,
    /// радиус/кромка/интенсивность — поля раздела).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reflection_probe: Option<GesReflectionProbe>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physics: Option<GesPhysics>,
    /// Stage 21: optional deformable component bundle on any .ges node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deformable: Option<crate::deformable_assets::SceneDeformableComponents>,
    /// Источник navmesh из импортированной ноды/меша с суффиксом `_walk`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub nav_source: bool,
    /// Ragdoll (В2-15): у скин-ноды в Play по скелету строятся капсульные
    /// тела + spherical-джойнты (kinematic, ждут активации через
    /// World::set_ragdoll_active). false не пишется — сцены без рэгдоллов
    /// остаются без нового ключа.
    #[serde(default, skip_serializing_if = "is_false")]
    pub ragdoll: bool,
    /// Визуальные скрипты (23b): uid-ссылки (несколько на сущность;
    /// старые файлы с одиночной — читаются как список из одного).
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_bg_refs"
    )]
    pub behavior_graph: Vec<GesRef>,
    /// Игровой UI на сущности (Этап 3, docs/ui.md): .gui-документ канваса,
    /// мержится в рантайм UI с префиксом `#<id>/` (см. graphon_ui
    /// append_prefixed). Пока — только у объектов (kind: mesh); None — не
    /// пишется, сцены без канвасов остаются без нового ключа.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas: Option<GesCanvas>,
    /// Пространственный spline-компонент. Авторится на kind: group; поле
    /// оставлено в общей ноде для аддитивной совместимости формата.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spline: Option<SceneSpline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reflection_plane: Option<SceneReflectionPlane>,
    /// Оверрайд переменных скрипта на ноде (34d): пишутся только отличия
    /// от стартовых значений ассета.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub script_params: std::collections::BTreeMap<String, crate::behavior_graph::BgValue>,
    /// Видимость ноды (этап 24c): false пишется, true (дефолт) — нет —
    /// сцены без скрытых нод остаются без нового ключа.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// Теги геймплея (этап 45): маркеры «player»/«enemy»/«target» для
    /// скриптов (HasTag/FindByTag) и AI. Пустой список не пишется — сцены
    /// без тегов остаются без нового ключа.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Слой объекта (ПР2): индекс в слоях проекта (0 — «default»). 0 не
    /// пишется — сцены без слоёв остаются без нового ключа.
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub layer: u8,
    /// Стартовые слои анимации (этап 31c, меш-ноды); None — не пишется.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animation: Option<GesAnim>,
    /// NLA-композиция (.genla, меш-ноды): монтаж поверх клипов скина —
    /// назначается аниматору объекта при загрузке. None — не пишется.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animation_nla: Option<GesRef>,
    /// Анимационная машина (.geam, меш-ноды): записи с кривыми смешивания —
    /// назначается аниматору объекта при загрузке. None — не пишется.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animation_machine: Option<GesRef>,
    /// Скелет (.gskel/.gesk, меш-ноды): явная привязка скелетного ассета
    /// поверх скелона скина (регдолл/ИК/NLA-оценка). None — не пишется.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skeleton: Option<GesRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<GesInstance>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<GesNode>,
}

impl GesNode {
    /// Нода-болванка: трансформа заполнена, компоненты пусты, нода
    /// включена. Писатели (`to_ges`) дозаполняют своё поле — вместо
    /// россыпи 18-полевых литералов.
    pub(crate) fn bare(id: u64, name: &str, kind: GesKind, transform: GesTransform) -> Self {
        Self {
            id,
            name: name.to_string(),
            kind,
            transform,
            mesh: None,
            light: None,
            decal: None,
            audio: None,
            particles: None,
            camera: None,
            post_volume: None,
            fog_volume: None,
            reflection_probe: None,
            physics: None,
            deformable: None,
            nav_source: false,
            ragdoll: false,
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: Vec::new(),
            canvas: None,
            spline: None,
            reflection_plane: None,
            enabled: true,
            tags: Vec::new(),
            animation: None,
            animation_nla: None,
            animation_machine: None,
            skeleton: None,
            instance: None,
            layer: 0,
            children: Vec::new(),
        }
    }
}

/// Дефолт поля `enabled` — включена (serde default-функция).
pub(crate) fn default_true() -> bool {
    true
}

/// Сериализовать false (true — дефолт, не пишется).
pub(crate) fn is_true(b: &bool) -> bool {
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
    Set {
        node: u64,
        prop: String,
        value: serde_yaml_ng::Value,
    },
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
    /// Локальный пост-процесс (UE PostProcessVolume): бокс/unbound-зона с
    /// переопределёнными пост-параметрами. Аддитивное расширение.
    #[serde(rename = "post_volume")]
    PostVolume,
    /// Локальный туманный объём: сфера с цветным инскаттером. Аддитивное
    /// расширение (центр — transform.pos ноды).
    #[serde(rename = "fog_volume")]
    FogVolume,
    /// Reflection-проба (Unity-style Reflection Probe): сфера влияния,
    /// realtime-захват кубмапы. Аддитивное расширение (центр —
    /// transform.pos ноды).
    #[serde(rename = "reflection_probe")]
    ReflectionProbe,
    #[serde(rename = "reflection_plane")]
    ReflectionPlane,
}

/// Reflection-проба в файле: радиус/кромка/интенсивность сферы влияния;
/// центр — transform.pos ноды. Дефолты не пишутся (канонический дамп
/// стабилен).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesReflectionProbe {
    /// Радиус сферы влияния (м). Не пишется дефолт 10.
    #[serde(
        default = "default_reflection_probe_radius",
        skip_serializing_if = "is_default_reflection_probe_radius"
    )]
    pub radius: f32,
    /// Ширина кромки бленда у границы сферы, м (0 — жёсткая граница).
    /// Не пишется дефолт 1.
    #[serde(
        default = "default_reflection_probe_blend",
        skip_serializing_if = "is_default_reflection_probe_blend"
    )]
    pub blend_distance: f32,
    /// Множитель радианса пробы (0 — проба выключена). 1.0 не пишется.
    #[serde(default = "default_one_f32", skip_serializing_if = "is_one_f32")]
    pub intensity: f32,
    /// Форма объёма влияния: «box» пишется, дефолт «sphere» — нет
    /// (старые сцены — сферы, поведение v1).
    #[serde(
        default = "default_probe_shape",
        skip_serializing_if = "is_default_probe_shape"
    )]
    pub shape: String,
    /// Полуразмеры бокса (м; только «box»). Дефолт [2, 2, 2] не пишется.
    #[serde(
        default = "default_probe_box_extents",
        skip_serializing_if = "is_default_probe_box_extents"
    )]
    pub box_half_extents: [f32; 3],
    /// Смещение центра бокса от точки захвата (м). Нулевое не пишется.
    #[serde(default, skip_serializing_if = "is_zero3")]
    pub box_offset: [f32; 3],
    /// Box projection (параллакс-коррекция). false не пишется.
    #[serde(default, skip_serializing_if = "is_false")]
    pub box_projection: bool,
    /// Важность (Unity Importance). 0 не пишется.
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub importance: i32,
    /// Режим захвата: «baked»/«custom» пишутся, дефолт «realtime» — нет.
    #[serde(
        default = "default_probe_mode",
        skip_serializing_if = "is_default_probe_mode"
    )]
    pub mode: String,
    /// Запечённая кубмапа .gecube (rel под assets/). None не пишется.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baked_rel: Option<String>,
}

pub(crate) fn default_probe_mode() -> String {
    "realtime".to_string()
}
pub(crate) fn is_default_probe_mode(v: &str) -> bool {
    v == "realtime"
}

pub(crate) fn default_probe_shape() -> String {
    "sphere".to_string()
}
pub(crate) fn is_default_probe_shape(v: &str) -> bool {
    v == "sphere"
}
pub(crate) fn default_probe_box_extents() -> [f32; 3] {
    [2.0, 2.0, 2.0]
}
pub(crate) fn is_default_probe_box_extents(v: &[f32; 3]) -> bool {
    *v == [2.0, 2.0, 2.0]
}
impl Default for GesReflectionProbe {
    fn default() -> Self {
        Self {
            radius: default_reflection_probe_radius(),
            blend_distance: default_reflection_probe_blend(),
            intensity: default_one_f32(),
            shape: default_probe_shape(),
            box_half_extents: default_probe_box_extents(),
            box_offset: [0.0; 3],
            box_projection: false,
            importance: 0,
            mode: default_probe_mode(),
            baked_rel: None,
        }
    }
}

/// Туманный объём в файле: радиус/цвет/плотность сферы; центр — transform.pos
/// ноды. Дефолты не пишутся (канонический дамп стабилен).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesFogVolume {
    #[serde(default, skip_serializing_if = "FogMediumSettings::is_default")]
    pub medium: FogMediumSettings,
    /// Радиус сферы (м). Не пишется дефолт 2.0.
    #[serde(
        default = "default_fog_volume_radius",
        skip_serializing_if = "is_default_fog_volume_radius"
    )]
    pub radius: f32,
    #[serde(
        default = "default_volume_shape",
        skip_serializing_if = "is_default_volume_shape"
    )]
    pub shape: String,
    #[serde(
        default = "default_volume_box_extents",
        skip_serializing_if = "is_default_volume_box_extents"
    )]
    pub box_half_extents: [f32; 3],
    /// Цвет инскаттера (линейный). Белый не пишется.
    #[serde(
        default = "default_fog_volume_tint",
        skip_serializing_if = "is_default_fog_volume_tint"
    )]
    pub tint: [f32; 3],
    /// Пиковая плотность в центре (1/м). Не пишется дефолт 0.1.
    #[serde(
        default = "default_fog_volume_density",
        skip_serializing_if = "is_default_fog_volume_density"
    )]
    pub density: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shader: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<String>,
    #[serde(
        default = "default_volume_atlas",
        skip_serializing_if = "is_default_volume_atlas"
    )]
    pub atlas: [u32; 2],
    #[serde(
        default = "default_volume_steps",
        skip_serializing_if = "is_default_volume_steps"
    )]
    pub steps: u32,
    #[serde(default, skip_serializing_if = "is_default_volume_shadow_steps")]
    pub shadow_steps: u32,
    #[serde(
        default = "default_volume_shadow_distance",
        skip_serializing_if = "is_default_volume_shadow_distance"
    )]
    pub shadow_distance: f32,
}

pub(crate) fn default_volume_shape() -> String {
    "sphere".to_string()
}
pub(crate) fn is_default_volume_shape(v: &str) -> bool {
    v == "sphere"
}
pub(crate) fn default_volume_box_extents() -> [f32; 3] {
    [2.0, 2.0, 2.0]
}
pub(crate) fn is_default_volume_box_extents(v: &[f32; 3]) -> bool {
    *v == [2.0, 2.0, 2.0]
}
pub(crate) fn default_volume_atlas() -> [u32; 2] {
    [8, 8]
}
pub(crate) fn is_default_volume_atlas(v: &[u32; 2]) -> bool {
    *v == [8, 8]
}
pub(crate) fn default_volume_steps() -> u32 {
    48
}
pub(crate) fn is_default_volume_steps(v: &u32) -> bool {
    *v == 48
}
pub(crate) fn is_default_volume_shadow_steps(v: &u32) -> bool {
    *v == 0
}
pub(crate) fn default_volume_shadow_distance() -> f32 {
    8.0
}
pub(crate) fn is_default_volume_shadow_distance(v: &f32) -> bool {
    *v == 8.0
}

pub(crate) fn default_fog_volume_radius() -> f32 {
    2.0
}
pub(crate) fn is_default_fog_volume_radius(v: &f32) -> bool {
    *v == 2.0
}
pub(crate) fn default_fog_volume_tint() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}
pub(crate) fn is_default_fog_volume_tint(v: &[f32; 3]) -> bool {
    *v == [1.0, 1.0, 1.0]
}
pub(crate) fn default_fog_volume_density() -> f32 {
    0.1
}
pub(crate) fn is_default_fog_volume_density(v: &f32) -> bool {
    *v == 0.1
}

/// Пост-вольюм в файле: семантика полей — UE (unbound/priority/
/// blend_radius/blend_weight) + sparse-оверрайды настроек. Имена ключей
/// settings = поля PostSettingsSnapshot (bloom_intensity, vignette_color…).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct GesPostVolume {
    #[serde(default, skip_serializing_if = "super::PostVolumeShape::is_box")]
    pub shape: super::PostVolumeShape,
    #[serde(default, skip_serializing_if = "super::LocalPostProfile::is_empty")]
    pub profile: super::LocalPostProfile,
    /// Действовать на весь уровень (границы и фоллау игнорируются).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unbound: bool,
    /// Выше — применяется позже и выигрывает конфликт. 0 не пишется.
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub priority: f32,
    /// Ширина фоллау за пределами бокса (мировые единицы). Не пишется
    /// дефолт 2.0.
    #[serde(
        default = "default_blend_radius",
        skip_serializing_if = "is_default_blend_radius"
    )]
    pub blend_radius: f32,
    /// Общий множитель силы (0 — выключен). 1.0 не пишется.
    #[serde(
        default = "default_blend_weight",
        skip_serializing_if = "is_default_blend_weight"
    )]
    pub blend_weight: f32,
    /// Переопределённые пост-параметры: имя → значение. Пусто не пишется.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub settings: std::collections::BTreeMap<String, SgParamValue>,
}

pub(crate) fn default_blend_radius() -> f32 {
    2.0
}
pub(crate) fn is_default_blend_radius(v: &f32) -> bool {
    *v == 2.0
}
pub(crate) fn default_blend_weight() -> f32 {
    1.0
}
pub(crate) fn is_default_blend_weight(v: &f32) -> bool {
    *v == 1.0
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

pub(crate) fn default_scale() -> [f32; 3] {
    [1.0; 3]
}

pub(crate) fn default_up3() -> [f32; 3] {
    [0.0, 1.0, 0.0]
}

pub(crate) fn is_up3(v: &[f32; 3]) -> bool {
    *v == [0.0, 1.0, 0.0]
}

impl Default for GesTransform {
    fn default() -> Self {
        Self {
            pos: [0.0; 3],
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [1.0; 3],
        }
    }
}

/// Точка расстановки куста травы (Э1, расселение): позиция + нормаль
/// поверхности в ЛОКАЛЬНОМ пространстве объекта-поля. Запекаются кистью
/// при покраске — поверхность-источник после расстановки не нужна (модель
/// Nature Instances: садим по любой геометрии, рендер одним бакетом).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct GesGrassPoint {
    #[serde(default)]
    pub pos: [f32; 3],
    /// Нормаль поверхности в точке (ориентация куста); +Y не пишется.
    #[serde(default = "default_up3", skip_serializing_if = "is_up3")]
    pub normal: [f32; 3],
    /// Масштаб инстанса, запечённый кистью (фоллофф × маска × базовый
    /// рандом). 0 — легаси-точка: масштаб дерётся из диапазона типа
    /// по хэшу в extract (прежнее поведение). Позитивен всегда — 0 как
    /// «не задан» безопасен.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub scale: f32,
    /// Индекс варианта меша типа (мультимеш-слой, порт Unity-референса).
    /// 0 — первая запись/легаси-точка.
    #[serde(default, skip_serializing_if = "is_zero_u16")]
    pub variant: u16,
}

pub(crate) fn is_zero_f32(v: &f32) -> bool {
    *v == 0.0
}

pub(crate) fn is_zero_u16(v: &u16) -> bool {
    *v == 0
}

/// Поле расселения (Э1): куст = процедурный меш blade (MeshId::BLADE),
/// материал — материал объекта-поля. Точки локальные — поле ездит
/// вместе с трансформом объекта.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct GesGrassField {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<GesGrassPoint>,
}

/// Дефолты типов расселения (Э7): как у встроенной травы — те же значения
/// стоят при создании хоста и не пишутся в файл.
pub(crate) fn default_scatter_density() -> f32 {
    50.0
}
pub(crate) fn default_scatter_spacing() -> f32 {
    0.15
}
pub(crate) fn default_scatter_slope() -> f32 {
    90.0
}
pub(crate) fn default_scatter_scale_min() -> f32 {
    0.75
}
pub(crate) fn default_scatter_scale_max() -> f32 {
    1.25
}

// Дефолты новых полей типа (порт ObjectPainterWindow_v2): значения = старое
// поведение GE, чтобы легаси-сцены выглядели без изменений. Нейтральные
// значения в файл не пишутся (skip_serializing_if ниже).
pub(crate) fn default_scatter_rot_range() -> [f32; 3] {
    // ±180° вокруг нормали — прежний полный случайный yaw.
    [0.0, 180.0, 0.0]
}
pub(crate) fn is_full_yaw3(v: &[f32; 3]) -> bool {
    *v == [0.0, 180.0, 0.0]
}
pub(crate) fn default_scatter_noise_tile() -> f32 {
    25.0
}

/// Sparse procedural density/exclusion painting. Every stamp is a small
/// authoring event, not an array of generated grass instances.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct GesScatterMaskStroke {
    pub center_xz: [f32; 2],
    pub radius: f32,
    pub strength: f32,
    /// 0 = paint density, 1 = erase density, 2 = exclude.
    pub mode: u32,
}
impl Default for GesScatterMaskStroke {
    fn default() -> Self {
        Self {
            center_xz: [0.0, 0.0],
            radius: 1.0,
            strength: 1.0,
            mode: 0,
        }
    }
}

/// Optional edit for a virtual (TileId, LocalId) instance. Only edited
/// instances acquire CPU records, not the rest of the generated vegetation.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct GesScatterVirtualOverride {
    pub local_id: u32,
    pub offset: [f32; 3],
    pub scale_multiplier: f32,
    pub yaw_offset: f32,
    pub excluded: bool,
}
impl Default for GesScatterVirtualOverride {
    fn default() -> Self {
        Self {
            local_id: 0,
            offset: [0.0; 3],
            scale_multiplier: 1.0,
            yaw_offset: 0.0,
            excluded: false,
        }
    }
}

/// Data-driven scatter tile in world space. Tiles store authored density,
/// surface limits and a stable seed; generated transforms live on the GPU.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct GesScatterTile {
    pub id: u64,
    pub seed: u32,
    pub generation: u32,
    /// Number of deterministic candidate slots (before density rejection).
    pub candidate_count: u32,
    /// Probability in [0,1] applied after height/slope restrictions.
    pub density: f32,
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    pub slope_min_deg: f32,
    pub slope_max_deg: f32,
    /// Persistent sparse density/exclusion brush stamps.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mask_strokes: Vec<GesScatterMaskStroke>,
    /// Overrides are keyed by stable virtual LocalId.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overrides: Vec<GesScatterVirtualOverride>,
}
impl Default for GesScatterTile {
    fn default() -> Self {
        Self {
            id: 0,
            seed: 0,
            generation: 0,
            candidate_count: 0,
            density: 1.0,
            bounds_min: [-5.0, 0.0, -5.0],
            bounds_max: [5.0, 0.0, 5.0],
            slope_min_deg: 0.0,
            slope_max_deg: 90.0,
            mask_strokes: Vec::new(),
            overrides: Vec::new(),
        }
    }
}

/// One scatter type and its authoring overrides. Legacy point placement
/// remains editable; procedural tiles never require one CPU entity per blade.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct GesScatterLayer {
    /// Index into SceneScatterHost::types / GesScatterHost::types.
    #[serde(default)]
    pub type_index: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<GesGrassPoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub procedural_tiles: Vec<GesScatterTile>,
}

/// Хост расселения на объекте (Э7, модель ScatterHost): слои произвольных
/// мешей и встроенной травы поверх одного объекта-поля. Кисть/заливка
/// сажают на ЛЮБУЮ поверхность сцены (хост после расстановки не нужен).
/// Авторский вид: меш — ключ библиотеки, материал — SceneMaterial.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneScatterHost {
    pub types: Vec<SceneScatterType>,
    pub layers: Vec<GesScatterLayer>,
}

/// Вариант меша типа (авторский вид): запись мультимеш-слоя. Кисть выбирает
/// вариант на точку (детерминированный хэш), точка запоминает индекс.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SceneScatterVariant {
    /// Ключ меша в библиотеке ("plane" | "file:путь#имя"); None — трава.
    pub mesh: Option<String>,
    pub material: Option<SceneMaterial>,
}

/// Тип слоя (авторский вид): `variants` — меши инстансов слоя (мультимеш,
/// порт референса: префабы кисти); пустой список недопустим в рантайме —
/// загрузчик нормализует легаси-ключи `mesh`/`material` в один вариант.
/// Числа слоя общие на все варианты (плотность/фоллофф/повороты/маска).
#[derive(Clone, Debug, PartialEq)]
pub struct SceneScatterType {
    /// Мультимеш: 1..N мешей со своими материалами. Кисть тянет вариант
    /// на точку; первая запись — легаси-одномешный тип.
    pub variants: Vec<SceneScatterVariant>,
    /// Неотрицательные вероятностные веса, 0 исключает вариант.
    pub variant_weights: Vec<f32>,
    /// Целевая плотность кисти/заливки, шт/м².
    pub density: f32,
    /// Минимальная дистанция между точками, м.
    pub spacing: f32,
    /// Фильтр наклона: кандидаты круче (нормаль к +Y) отвергаются; 90° —
    /// без фильтра.
    pub slope_max_deg: f32,
    /// Нижний порог наклона (порт minPaintAngle): кандидаты ПЛОСКИЕ
    /// порога не проходят; 0 — без фильтра.
    pub slope_min_deg: f32,
    /// Случайный масштаб инстанса (хэш точки).
    pub scale_min: f32,
    pub scale_max: f32,
    /// Начальный поворот инстанса, ° (порт initialRotation): применяется
    /// после align-to-normal, до случайного разброса.
    pub rot_init: [f32; 3],
    /// Случайный поворот ±°, по осям (порт randomRotation); дефолт
    /// [0,180,0] — прежний полный yaw вокруг нормали.
    pub rot_range: [f32; 3],
    /// Ориентировать +Y инстанса по нормали поверхности (порт
    /// rotateToNormal; дефолт true — прежнее поведение GE).
    pub align_to_normal: bool,
    /// Масштаб точки в центре кисти (порт brushCenterScale).
    pub brush_center_scale: f32,
    /// Масштаб точки на краю кисти (порт brushEdgeScale).
    pub brush_edge_scale: f32,
    /// Экспонента радиального фоллофф-масштаба (порт brushScaleExponent):
    /// t=(d/R)^exp, масштаб = lerp(center, edge, t).
    pub brush_scale_exp: f32,
    /// Добавка ± к масштабу точки (порт randomScaleOffset, 0..1).
    pub rand_scale_offset: f32,
    /// Маска масштаба от шум-текстуры (порт textureForScaling): мировая
    /// трипланарная проекция по доминантной оси нормали, uv = позиция/тайл.
    /// None — маска выключена (множитель 1). Мин/макс — диапазон множителя
    /// (порт minTextureScale/maxTextureScale): 1/1 — выкл.
    pub noise_texture: Option<String>,
    pub noise_min: f32,
    pub noise_max: f32,
    /// Метров в тайле шума (порт noiseTileSize).
    pub noise_tile: f32,
    /// Сдвиг по высоте, м (UE Z Offset): детерминированный lerp в extract.
    /// 0/0 — без сдвига.
    pub z_offset_min: f32,
    pub z_offset_max: f32,
}

/// Тип слоя (файловый вид): ссылка на меш + материал-нода. Легаси-ключи
/// `mesh`/`material` не пишутся (всегда None при сохранении) — читаются из
/// старых сцен, загрузчик складывает их в `variants` (один вариант).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesScatterVariant {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh: Option<GesRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<GesMaterial>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesScatterType {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh: Option<GesRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<GesMaterial>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variants: Vec<GesScatterVariant>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variant_weights: Vec<f32>,
    #[serde(default = "default_scatter_density")]
    pub density: f32,
    #[serde(default = "default_scatter_spacing")]
    pub spacing: f32,
    #[serde(default = "default_scatter_slope")]
    pub slope_max_deg: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub slope_min_deg: f32,
    #[serde(default = "default_scatter_scale_min")]
    pub scale_min: f32,
    #[serde(default = "default_scatter_scale_max")]
    pub scale_max: f32,
    #[serde(default, skip_serializing_if = "is_zero3")]
    pub rot_init: [f32; 3],
    #[serde(
        default = "default_scatter_rot_range",
        skip_serializing_if = "is_full_yaw3"
    )]
    pub rot_range: [f32; 3],
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub align_to_normal: bool,
    #[serde(default = "default_one_f32", skip_serializing_if = "is_one_f32")]
    pub brush_center_scale: f32,
    #[serde(default = "default_one_f32", skip_serializing_if = "is_one_f32")]
    pub brush_edge_scale: f32,
    #[serde(default = "default_one_f32", skip_serializing_if = "is_one_f32")]
    pub brush_scale_exp: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub rand_scale_offset: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noise_texture: Option<String>,
    #[serde(default = "default_one_f32", skip_serializing_if = "is_one_f32")]
    pub noise_min: f32,
    #[serde(default = "default_one_f32", skip_serializing_if = "is_one_f32")]
    pub noise_max: f32,
    #[serde(
        default = "default_scatter_noise_tile",
        skip_serializing_if = "is_one_f32"
    )]
    pub noise_tile: f32,
    /// Сдвиг по высоте, м (UE Z Offset); 0/0 — без сдвига (легаси-сцены).
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub z_offset_min: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub z_offset_max: f32,
}

/// Хост расселения (файловый вид): ключ `scatter:` на меш-ноде.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct GesScatterHost {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<GesScatterType>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<GesScatterLayer>,
}

/// Привязки поверхностей меша к звуковым поверхностям (footsteps):
/// материал шага выбирается по умолчанию, по имени/индексу поверхности
/// или из карты vertex paint. Shared-модель: живёт в SceneObject/
/// WorldObject и в GesMesh; это НЕ [`crate::world::SurfaceMat`] и не
/// рендер-материал поверхности.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct SurfaceBindings {
    /// Звуковая поверхность для неописанных поверхностей.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default: String,
    /// Имя поверхности меша → звуковая поверхность.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub by_name: BTreeMap<String, String>,
    /// Индекс поверхности меша → звуковая поверхность.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub by_index: BTreeMap<u32, String>,
    /// Использовать карту vertex paint как выбор звуковой поверхности.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub vertex_paint: bool,
}

impl SurfaceBindings {
    /// Привязок нет — поле целиком не пишется.
    pub fn is_empty(&self) -> bool {
        self.default.is_empty()
            && self.by_name.is_empty()
            && self.by_index.is_empty()
            && !self.vertex_paint
    }
}

/// Риг шагов (footsteps): кости стоп и параметры детекта шага. None у
/// меш-ноды — система выключена. Дефолтные числовые значения в .ges не
/// пишутся.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FootstepRig {
    /// Кость левой стопы.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub left_bone: String,
    /// Кость правой стопы.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub right_bone: String,
    /// Минимальная скорость для шага, м/с.
    #[serde(
        default = "default_min_step_speed",
        skip_serializing_if = "is_min_step_speed"
    )]
    pub min_step_speed: f32,
    /// Верхняя граница ходьбы, м/с.
    #[serde(
        default = "default_walk_max_speed",
        skip_serializing_if = "is_walk_max_speed"
    )]
    pub walk_max_speed: f32,
    /// Нижняя граница бега, м/с.
    #[serde(
        default = "default_run_min_speed",
        skip_serializing_if = "is_run_min_speed"
    )]
    pub run_min_speed: f32,
    /// Длина шага, м.
    #[serde(
        default = "default_stride_length",
        skip_serializing_if = "is_stride_length"
    )]
    pub stride_length: f32,
    /// Минимальное время в воздухе между шагами, с.
    #[serde(
        default = "default_min_land_air_time",
        skip_serializing_if = "is_min_land_air_time"
    )]
    pub min_land_air_time: f32,
}

impl Default for FootstepRig {
    fn default() -> Self {
        Self {
            left_bone: String::new(),
            right_bone: String::new(),
            min_step_speed: default_min_step_speed(),
            walk_max_speed: default_walk_max_speed(),
            run_min_speed: default_run_min_speed(),
            stride_length: default_stride_length(),
            min_land_air_time: default_min_land_air_time(),
        }
    }
}

pub(crate) fn default_min_step_speed() -> f32 {
    0.15
}

pub(crate) fn is_min_step_speed(v: &f32) -> bool {
    *v == default_min_step_speed()
}

pub(crate) fn default_walk_max_speed() -> f32 {
    2.5
}

pub(crate) fn is_walk_max_speed(v: &f32) -> bool {
    *v == default_walk_max_speed()
}

pub(crate) fn default_run_min_speed() -> f32 {
    4.0
}

pub(crate) fn is_run_min_speed(v: &f32) -> bool {
    *v == default_run_min_speed()
}

pub(crate) fn default_stride_length() -> f32 {
    1.6
}

pub(crate) fn is_stride_length(v: &f32) -> bool {
    *v == default_stride_length()
}

pub(crate) fn default_min_land_air_time() -> f32 {
    0.12
}

pub(crate) fn is_min_land_air_time(v: &f32) -> bool {
    *v == default_min_land_air_time()
}

/// Меш-нода: ссылка на ассет + материал.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesMesh {
    pub source: GesRef,
    #[serde(default)]
    pub transparent: bool,
    /// Отбрасывает тени (этап 38a): true (дефолт) не пишется — сцены без
    /// исключённых из теней объектов остаются без нового ключа.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub cast_shadows: bool,
    #[serde(default)]
    pub material: GesMaterial,
    /// Поверхности (41b): только переопределённые — пусто = материал
    /// объекта на всех поверхностях (быстрый путь отрисовки).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub surfaces: Vec<GesSurface>,
    /// Принудительный LOD-уровень (49g): 0..3 — фиксация; None — авто.
    /// Ссылка на группу нормализуется при сохранении (base-ключ библиотеки),
    /// поэтому пин ссылки после первого сохранения живёт здесь явно.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lod_override: Option<u8>,
    /// Режим reflection-проб (этап Г): «off»/«simple» пишутся, дефолт
    /// «blend» — нет.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub refl_probes: String,
    /// Якорная проба для «simple» (id ноды reflection_probe). None не
    /// пишется.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refl_probe_anchor: Option<u64>,
    /// Поле расселения травы (Э1): точки в локальном пространстве ноды.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grass: Option<GesGrassField>,
    /// Хост расселения (Э7): слои произвольных мешей, точки локальные.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scatter: Option<GesScatterHost>,
    /// Звуковые поверхности (footsteps): привязки поверхностей меша к
    /// звуковым материалам. Пусто — не пишется.
    #[serde(default, skip_serializing_if = "SurfaceBindings::is_empty")]
    pub sound_surfaces: SurfaceBindings,
    /// Риг шагов (footsteps): кости стоп и параметры шага. None — система
    /// выключена, поле не пишется.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footsteps: Option<FootstepRig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interactable: Option<Interactable>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub gameplay: GameplayComponents,
    #[serde(default, skip_serializing_if = "super::ComponentMetadata::is_empty")]
    pub component_metadata: super::ComponentMetadata,
}

/// Оверрайд материала поверхности в файле (41b). Прозрачность PBR-импорта
/// (alpha blend) живёт здесь: у GesMaterial её нет, а ветка forward её
/// требует.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesSurface {
    pub index: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default)]
    pub material: GesMaterial,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub transparent: bool,
    /// Кастомные параметры поверхности (42c): только отличия от дефолтов.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: std::collections::BTreeMap<String, f32>,
}

/// Стартовый слой анимации инстанса (этап 31c): клип по имени + скорость,
/// луп и фейд входа. Значения — авторские дефолты, не состояние плейбека
/// (состояние в файл не пишется, как pulse у огней — но Ctrl+S выгружает
/// текущий плейбек как новые стартовые слои).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesAnimLayer {
    pub clip: String,
    #[serde(default = "default_one_f32", skip_serializing_if = "is_one_f32")]
    pub weight: f32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub additive: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub inertialize: bool,
    #[serde(default = "default_one_f32", skip_serializing_if = "is_one_f32")]
    pub speed: f32,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub looping: bool,
    #[serde(default = "default_anim_fade", skip_serializing_if = "is_anim_fade")]
    pub fade: f32,
    /// nStartBone (51c): слой перезаписывает кость и её поддерево, а не
    /// всё покрытие каналов. None (и старая сцена без поля) — как раньше.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bone: Option<String>,
}

/// Rotation limits stored with an object's animation data. Bone names
/// survive import reorderings; degrees are relative to the rest pose.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesBoneLimit {
    pub bone: String,
    pub min_deg: [f32; 3],
    pub max_deg: [f32; 3],
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
}

/// Authored two-bone IK chain. Target and pole are positions in the
/// character's skeleton/model space, not world-space coordinates.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesIkChain {
    pub root: String,
    pub middle: String,
    pub tip: String,
    pub target: [f32; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pole: Option<[f32; 3]>,
    #[serde(default = "default_one_f32", skip_serializing_if = "is_one_f32")]
    pub weight: f32,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
}

/// Multiple direct-parent joints ending in an effector, solved by
/// deterministic CCD. Indices are serialized by name for glTF reimports.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesMultiIk {
    pub bones: Vec<String>,
    pub target: [f32; 3],
    #[serde(default = "default_one_f32", skip_serializing_if = "is_one_f32")]
    pub weight: f32,
    #[serde(default = "default_ik_iterations")]
    pub iterations: u8,
    #[serde(default = "default_ik_tolerance")]
    pub tolerance: f32,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
}
pub(crate) fn default_ik_iterations() -> u8 {
    12
}
pub(crate) fn default_ik_tolerance() -> f32 {
    0.01
}

/// A three-joint leg that finds the ground surface every Play update.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesFootPlacement {
    pub bones: [String; 3],
    #[serde(default)]
    pub offset: f32,
    #[serde(default = "default_foot_step")]
    pub max_step: f32,
    #[serde(default = "default_foot_slope")]
    pub slope_limit_deg: f32,
    #[serde(default = "default_one_f32", skip_serializing_if = "is_one_f32")]
    pub weight: f32,
    #[serde(default = "default_foot_smoothing")]
    pub smoothing: f32,
    #[serde(default = "default_one_f32", skip_serializing_if = "is_one_f32")]
    pub align_to_ground: f32,
    #[serde(default = "default_foot_pelvis")]
    pub pelvis_weight: f32,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
}
pub(crate) fn default_foot_step() -> f32 {
    0.4
}
pub(crate) fn default_foot_slope() -> f32 {
    50.0
}
pub(crate) fn default_foot_smoothing() -> f32 {
    12.0
}
pub(crate) fn default_foot_pelvis() -> f32 {
    0.5
}

/// Анимация меш-ноды (этап 31c): стартовые слои (снизу вверх). None —
/// дефолтный автоплей первого клипа. Пустой список оставляет автоплей для рига.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct GesAnim {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<GesAnimLayer>,
    #[serde(
        default,
        skip_serializing_if = "graphon_render::anim::SkeletonLod::is_empty"
    )]
    pub skeleton_lod: graphon_render::anim::SkeletonLod,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<GesBoneLimit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ik_chains: Vec<GesIkChain>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub multi_ik: Vec<GesMultiIk>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub feet: Vec<GesFootPlacement>,
}

/// Дефолт скорости слоя — 1.0 (serde default-функция).
pub(crate) fn default_one_f32() -> f32 {
    1.0
}

/// Сериализовать скорость, отличную от 1 (1 — дефолт, не пишется).
pub(crate) fn is_one_f32(v: &f32) -> bool {
    *v == 1.0
}

/// Дефолт фейда слоя — 0.5 с (как автоплей загрузки).
pub(crate) fn default_anim_fade() -> f32 {
    0.5
}

/// Сериализовать фейд, отличный от 0.5.
pub(crate) fn is_anim_fade(v: &f32) -> bool {
    *v == 0.5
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
    /// Сила просвета (backlight, ткань): множитель маски SSS; 1.0 —
    /// максимум (SSS_GAIN в light.wgsl). В файле не пишется — дефолт.
    #[serde(default = "default_one", skip_serializing_if = "is_one_f32")]
    pub sss_gain: f32,
    #[serde(default = "default_ior")]
    pub ior: f32,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub glass_depth: bool,
    /// Raster face selection for stock PBR. Shader Graph uses its own render state.
    #[serde(default, skip_serializing_if = "crate::graphon_material::is_cull_off")]
    pub cull: graphon_render::shader_graph::SgCull,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<GesRef>,
    /// Карты материала (44b): нормали / металл-шероховатость (G=rough,
    /// B=metal) / emissive; отсутствуют — не пишутся.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_normal: Option<GesRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_mr: Option<GesRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_emissive: Option<GesRef>,
    /// Карта высот для тесселяции (data-библиотека); отсутствует — не пишется.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_height: Option<GesRef>,
    /// Тесселяция: подразделение + выдавливание по texture_height.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tess: Option<graphon_render::tess::TessSettings>,
    /// Шейдер-граф (SG5): uid-ссылка на .gsg.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shader: Option<GesRef>,
    /// Материал-ассет (.gmat, этап 43): uid-ссылка; задан — поверхность
    /// определяется ассетом.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<GesRef>,
    /// Порог среза альфы (листва); 0 — выключен, не пишется.
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub alpha_cutoff: f32,
    /// Рендер-путь: false — deferred (дефолт, не пишется), true — forward.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub forward: bool,
    /// Hashed alpha test в forward-пути (Wyman'17); дефолт false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alpha_hashed: bool,
    /// Mesh blend (depth fade): дистанция затухания покрытия у пересечения
    /// с геометрией, метры; 0 — выключен, не пишется.
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub fade_distance: f32,
    /// Оверрайды параметров графа (SG9); пустая — не пишется.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", rename = "params")]
    pub sg_params: BTreeMap<String, SgParamValue>,
    /// Значения кастомных параметров материального набора (42d); пустая —
    /// не пишется. Ключ `custom_params`: `params` занят sg_params.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub custom_params: BTreeMap<String, f32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesLight {
    #[serde(default = "default_white3")]
    pub color: [f32; 3],
    #[serde(default = "default_one")]
    pub intensity: f32,
    #[serde(default = "default_one")]
    pub radius: f32,
    /// Прожектор (этап 36); отсутствует у всенаправленных точечных.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spot: Option<GesSpot>,
    /// Отбрасывает тени (этап 38a): true (дефолт) не пишется — как у мешей.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub cast_shadows: bool,
}

/// Раздел `spot:` свет-ноды: углы конуса в конвенции солнца. Дефолты
/// соответствуют world::SpotParams::default() (вниз, 30°, мягкость 0.5).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct GesSpot {
    #[serde(default)]
    pub yaw: f32,
    #[serde(default = "default_minus_ninety")]
    pub pitch: f32,
    #[serde(default = "default_spot_angle")]
    pub angle: f32,
    #[serde(default = "default_spot_soft")]
    pub soft: f32,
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
    /// Материал декали (.gdm, 50b): None — цветное пятно (прежний вид);
    /// color/alpha остаются множителями поверх материала.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<GesRef>,
}

/// Эмиттер в файле: буфер — uid-ссылка; хозяин выражен вложенностью в
/// меш-ноду (attach).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesAudio {
    #[serde(default, skip_serializing_if = "AudioSourceSettings::is_legacy")]
    pub source: AudioSourceSettings,
    pub buffer: GesRef,
    /// Шина микшера (имя из project.gproj; пусто/нет поля — мастер).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub bus: String,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_texture: Option<GesRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_texture: Option<GesRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distortion_texture: Option<GesRef>,
    /// Particle Shader Graph через материал-ассет (.gmat → .gsg).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<GesRef>,
}

impl Default for GesParticles {
    fn default() -> Self {
        Self {
            params: ParticleParams::default(),
            texture: None,
            normal_texture: None,
            flow_texture: None,
            distortion_texture: None,
            material: None,
        }
    }
}

/// Проекция камеры (расширение настроек камеры): перспективная (все сцены
/// до этого дня — дефолт) или ортографическая (ortho_size — полувысота
/// видимой области в м, как orthographicSize у Unity).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum CamProjection {
    #[default]
    Perspective,
    Orthographic,
}

/// Камера в файле (этап 21): проекция + поведение Play. Позиция/поворот —
/// в transform ноды. fov — вертикальный, градусы.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesCamera {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub post_stack: Vec<CameraPostEntry>,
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
    /// Активная камера Play (35b, эксклюзивно). false не пишется.
    #[serde(default, skip_serializing_if = "is_false")]
    pub active: bool,
    #[serde(default = "default_cam_speed")]
    pub speed: f32,
    #[serde(default = "default_cam_sensitivity")]
    pub sensitivity: f32,
    /// Ортографическая проекция. Perspective не пишется — старые .ges без
    /// ключа грузятся перспективными.
    #[serde(default, skip_serializing_if = "is_perspective")]
    pub projection: CamProjection,
    /// Полувысота видимой области ортокамеры, м. Дефолт не пишется.
    #[serde(
        default = "default_cam_ortho_size",
        skip_serializing_if = "is_default_ortho_size"
    )]
    pub ortho_size: f32,
}

impl Default for GesCamera {
    fn default() -> Self {
        Self {
            post_stack: Vec::new(),
            fov: default_cam_fov(),
            near: default_cam_near(),
            far: default_cam_far(),
            fly: false,
            active: false,
            speed: default_cam_speed(),
            sensitivity: default_cam_sensitivity(),
            projection: CamProjection::Perspective,
            ortho_size: default_cam_ortho_size(),
        }
    }
}

pub(crate) fn default_cam_fov() -> f32 {
    DEFAULT_CAM_FOV
}

pub(crate) fn default_cam_near() -> f32 {
    DEFAULT_CAM_NEAR
}

pub(crate) fn default_cam_far() -> f32 {
    DEFAULT_CAM_FAR
}

pub(crate) fn default_cam_speed() -> f32 {
    DEFAULT_CAM_SPEED
}

pub(crate) fn default_cam_sensitivity() -> f32 {
    DEFAULT_CAM_SENSITIVITY
}

/// serde-дефолт `GesCamera::ortho_size`.
pub(crate) fn default_cam_ortho_size() -> f32 {
    DEFAULT_CAM_ORTHO_SIZE
}

/// Perspective — дефолт, в файл не пишется (миграция старых .ges).
pub(crate) fn is_perspective(p: &CamProjection) -> bool {
    *p == CamProjection::Perspective
}

/// Не писать `ortho_size`, равный дефолту.
pub(crate) fn is_default_ortho_size(v: &f32) -> bool {
    *v == DEFAULT_CAM_ORTHO_SIZE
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
    /// Цилиндр: радиус 0.4 × масштаб X, полувысота 0.5 × масштаб Y.
    Cylinder,
    /// Конус: базовый круг радиуса 0.4 × масштаб X внизу, apex вверху.
    Cone,
    /// Выпуклая оболочка вершин меша ноды (грубейший LOD) — дешевле
    /// trimesh для выпуклых пропсов.
    Hull,
    /// Треугольная сетка меша ноды (этап 48): точная геометрия уровней.
    /// Вид тела любой (52a), статика предпочтительна — движущаяся большая
    /// сетка дорога в узкой фазе физики.
    Mesh,
}

/// Tire grip type in the .ges physics payload.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum GesVehicleSurface {
    #[default]
    Generic,
    Asphalt,
    WetAsphalt,
    Dirt,
    Gravel,
    Grass,
    Ice,
}
pub(crate) fn is_generic_vehicle_surface(value: &GesVehicleSurface) -> bool {
    *value == GesVehicleSurface::Generic
}

/// Физика ноды в файле (этап 22): вид тела + коллайдер + масса. Дефолты
/// не пишутся: `physics: {body: dynamic}` = динамический бокс 1 кг.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct GesPhysics {
    #[serde(default)]
    pub body: GesBodyKind,
    #[serde(default)]
    pub collider: GesColliderKind,
    /// Масса динамического тела (кг); 0 — масса из объёма коллайдера
    /// (плотность 1.0, 52b).
    #[serde(default = "default_mass", skip_serializing_if = "is_one_f")]
    pub mass: f32,
    /// Трение коллайдера. None не пишется (глобальный дефолт движка, 52b).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub friction: Option<f32>,
    #[serde(default, skip_serializing_if = "is_generic_vehicle_surface")]
    pub vehicle_surface: GesVehicleSurface,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle_grip_longitudinal: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle_grip_lateral: Option<f32>,
    /// Упругость отскока 0..1 (None не пишется — без отскока, 52b).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restitution: Option<f32>,
    /// Авторский размер коллайдера (None не пишется — размер выводится
    /// из масштаба ноды; визуальное редактирование физики): box —
    /// полуразмеры, sphere — радиус в x, capsule/cylinder/cone — радиус
    /// в x и полувысота в y. На mesh и hull не действует.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<[f32; 3]>,
    /// Сенсор/триггер: тело не сопротивляется проникновению, события
    /// столкновений продолжают fire. false не пишется.
    #[serde(default, skip_serializing_if = "is_false")]
    pub sensor: bool,
}

impl Default for GesPhysics {
    fn default() -> Self {
        Self {
            body: GesBodyKind::default(),
            collider: GesColliderKind::default(),
            mass: 1.0,
            friction: None,
            vehicle_surface: GesVehicleSurface::Generic,
            vehicle_grip_longitudinal: None,
            vehicle_grip_lateral: None,
            restitution: None,
            size: None,
            sensor: false,
        }
    }
}

pub(crate) fn default_mass() -> f32 {
    1.0
}

pub(crate) fn is_false(b: &bool) -> bool {
    !*b
}

pub(crate) fn is_one_f(v: &f32) -> bool {
    *v == 1.0
}

/// Вид джойнта (52d): fixed / шарнир / сферический; В2-14:
/// slider (призматическая, ось+ход в axis/limits) и distance (пределы
/// расстояния в limits).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum GesJointKind {
    #[default]
    Fixed,
    Revolute,
    Spherical,
    Slider,
    Distance,
}

/// Джойнт между двумя телами в файле (52d): id сущностей, вид, ось и
/// лимиты шарнира, якоря в локале тел. `axis` — только для revolute.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct GesJoint {
    pub a: u64,
    pub b: u64,
    pub kind: GesJointKind,
    #[serde(default, skip_serializing_if = "is_zero3")]
    pub axis: [f32; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<[f32; 2]>,
    #[serde(default, skip_serializing_if = "is_zero3")]
    pub anchor_a: [f32; 3],
    #[serde(default, skip_serializing_if = "is_zero3")]
    pub anchor_b: [f32; 3],
}

/// Настройки физики сцены: гравитация (м/с²), джойнты (52d). Дефолты не
/// пишутся — demo.ges остаётся байт-в-байт.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ScenePhysicsSettings {
    #[serde(default = "default_gravity", skip_serializing_if = "is_zero_gravity")]
    pub gravity: [f32; 3],
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub joints: Vec<GesJoint>,
}

impl Default for ScenePhysicsSettings {
    fn default() -> Self {
        Self {
            gravity: default_gravity(),
            joints: Vec::new(),
        }
    }
}

pub(crate) fn default_gravity() -> [f32; 3] {
    [0.0, -9.81, 0.0]
}

pub(crate) fn is_zero_gravity(v: &[f32; 3]) -> bool {
    *v == default_gravity()
}

pub(crate) fn is_default_physics(v: &ScenePhysicsSettings) -> bool {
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

impl GesRef {
    /// Preserve a known asset identity if its old path is reused by another file.
    pub(crate) fn refresh_asset_identity(&mut self, registry: &crate::asset_ids::AssetRegistry) {
        if self.uid != 0 {
            if let Some(rel) = registry.path_of(self.uid) {
                self.path = rel.to_owned();
            }
        } else {
            let rel = self.path.strip_prefix("assets/").unwrap_or(&self.path);
            if let Some(uid) = registry.uid_of(rel) {
                self.uid = uid;
                self.path = rel.to_owned();
            }
        }
    }
}

/// Игровой UI на сущности (Этап 3): ссылка на .gui-документ канваса.
/// Авторская модель хранит rel-путь; в файле — uid+path (тот же GesRef,
/// что у behavior-ссылок).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesCanvas {
    pub doc: GesRef,
    /// Порядок перекрытия канвасов (Этап 4): выше order — выше в z.
    /// 0 не пишется — сцены Этапа 3 без order остаются без нового ключа.
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub order: i32,
    /// Data-binding (Этап 4, волна 4.2): переменные графа → свойства
    /// элементов. Пусто — не пишется.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<CanvasBinding>,
    /// Optional typed schema asset, relative to assets/; empty is legacy inference.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub view_model: String,
    /// Reusable item templates hosted by elements inside this canvas.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub item_templates: Vec<graphon_ui::UiItemTemplateMount>,
}

pub(crate) fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

pub(crate) fn default_ui_lang() -> String {
    "ru".to_string()
}

pub(crate) fn is_default_ui_lang(v: &str) -> bool {
    v == "ru"
}

/// Data-binding (Этап 4): декларативный мост «переменная графа сущности →
/// свойство элемента её канваса» — HP-бары/счётчики без нод ui-set-*.
/// `path` — «элемент.компонент.поле» внутри документа канваса (префикс
/// `#<id>/` ставит синхронизатор). Значение читается каждый кадр после
/// тиков графов; тип BgValue конвертируется в UiValue по типу.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct CanvasBinding {
    /// Имя переменной графа сущности-носителя («hp», «score»…).
    pub var: String,
    /// Путь свойства («bar.progress_bar.value», «title.text.value»…).
    pub path: String,
    /// Legacy files remain one-way without an explicit mode.
    #[serde(default, skip_serializing_if = "graphon_ui::UiBindingMode::is_one_way")]
    pub mode: graphon_ui::UiBindingMode,
    /// The point at which interactive input writes back to the Behavior variable.
    #[serde(
        default,
        skip_serializing_if = "graphon_ui::UiBindingTrigger::is_on_commit"
    )]
    pub update_trigger: graphon_ui::UiBindingTrigger,
}

/// Игровой UI канваса — авторская модель (Этап 3/4): rel-путь .gui +
/// порядок перекрытия. `doc` в памяти после чтения .ges несёт assets/-
/// префикс (паритет behavior_graph), писатель его снимает.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneCanvas {
    pub doc: String,
    /// Порядок перекрытия: выше — выше в z (при равных — по id сущности).
    pub order: i32,
    /// Data-binding — как в файле, см. [`CanvasBinding`].
    pub bindings: Vec<CanvasBinding>,
    /// Optional .guivm schema to validate bound values before rendering.
    pub view_model: String,
    /// Item presenters use stable ItemIds from a list-valued ViewModel property.
    pub item_templates: Vec<graphon_ui::UiItemTemplateMount>,
}

impl Default for SceneCanvas {
    fn default() -> Self {
        Self {
            doc: String::new(),
            order: 0,
            bindings: Vec::new(),
            view_model: String::new(),
            item_templates: Vec::new(),
        }
    }
}

pub(crate) fn is_zero_u(v: &u64) -> bool {
    *v == 0
}

pub(crate) fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

/// Нормализация ссылок на последовательности (Э9): легаси `sequence`
/// мигрирует в список из одного, активный индекс клампится, `sequence`
/// зеркалит активный ref. Одна реализация для сцены, писателя `.ges` и
/// мира — иначе миграция/кламп расходятся между чтением, записью и
/// рантаймом.
pub(crate) fn normalize_sequence_refs(
    sequence: &mut Option<GesRef>,
    sequences: &mut Vec<GesRef>,
    active_sequence: &mut usize,
    sequence_takes: &mut Vec<u32>,
    active_take: &mut u32,
) {
    if sequences.is_empty() {
        if let Some(r) = sequence.as_ref() {
            if !r.path.is_empty() {
                sequences.push(r.clone());
            }
        }
    }
    if sequences.is_empty() {
        *active_sequence = 0;
        *sequence = None;
        sequence_takes.clear();
        *active_take = 0;
        return;
    }
    let idx = (*active_sequence).min(sequences.len() - 1);
    *active_sequence = idx;
    *sequence = Some(sequences[idx].clone());
    // Тейки по файлам композиции: легаси-сцена без вектора берёт активный
    // тейк из `active_take`; вектор на чтении дополняется нулями.
    if sequence_takes.is_empty() {
        sequence_takes.resize(sequences.len(), 0);
        if *active_take > 0 {
            sequence_takes[idx] = *active_take;
        }
    } else {
        sequence_takes.resize(sequences.len(), 0);
        *active_take = sequence_takes[idx];
    }
    sequence_takes.truncate(sequences.len());
}

impl SceneData {
    /// Нормализация списка последовательностей (Э9): легаси `sequence`
    /// мигрирует в список из одного, активный индекс клампится, `sequence`
    /// зеркалит активный ref. Один источник истины — `sequences`, `sequence`
    /// остаётся производным зеркалом для старого формата/рантайма.
    pub fn normalize_sequences(&mut self) {
        let mut idx = self.active_sequence as usize;
        normalize_sequence_refs(
            &mut self.sequence,
            &mut self.sequences,
            &mut idx,
            &mut self.sequence_takes,
            &mut self.active_take,
        );
        self.active_sequence = idx as u32;
    }
}

pub(crate) fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

pub(crate) fn is_zero_f(v: &f32) -> bool {
    *v == 0.0
}

pub(crate) fn is_zero3(v: &[f32; 3]) -> bool {
    *v == [0.0; 3]
}

pub(crate) fn is_one3(v: &[f32; 3]) -> bool {
    *v == [1.0; 3]
}

pub(crate) fn default_roughness() -> f32 {
    1.0
}

pub(crate) fn default_ior() -> f32 {
    1.5
}

/// Прожектор (GesSpot): ось по умолчанию — строго вниз.
pub(crate) fn default_minus_ninety() -> f32 {
    -90.0
}

/// Прожектор (GesSpot): внешний угол 30°, мягкость кромки 0.5 — как
/// world::SpotParams::default().
pub(crate) fn default_spot_angle() -> f32 {
    30.0
}

pub(crate) fn default_spot_soft() -> f32 {
    0.5
}

/// serde-дефолты обязательных-было полей: material.albedo, light, decal —
/// значения те же, что у Default типов (fallback «раздела нет»). Частично
/// записанный раздел больше не отвергает весь файл.
pub(crate) fn default_white3() -> [f32; 3] {
    [1.0; 3]
}

pub(crate) fn default_one() -> f32 {
    1.0
}

pub(crate) fn default_half() -> f32 {
    0.5
}

pub(crate) fn default_audio_gain() -> f32 {
    1.0
}

pub(crate) fn default_audio_pitch() -> f32 {
    1.0
}

pub(crate) fn default_audio_looping() -> bool {
    true
}

pub(crate) fn default_ref_distance() -> f32 {
    1.0
}

pub(crate) fn default_max_distance() -> f32 {
    100.0
}

pub(crate) fn default_doppler() -> f32 {
    1.0
}

pub(crate) fn default_send_reverb() -> f32 {
    0.7
}

pub(crate) fn default_send_echo() -> f32 {
    0.0
}

pub(crate) fn default_reverb_preset() -> String {
    "off".to_string()
}

pub(crate) fn default_reverb_wet() -> f32 {
    0.4
}

pub(crate) fn default_echo_delay() -> f32 {
    0.09
}

pub(crate) fn default_echo_feedback() -> f32 {
    0.35
}

pub(crate) fn default_echo_damping() -> f32 {
    0.3
}

impl Default for SceneEchoParams {
    fn default() -> Self {
        Self {
            delay: 0.09,
            feedback: 0.35,
            damping: 0.3,
        }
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
            grass: None,
            scatter: None,
            source: GesRef {
                uid: 0,
                path: "procedural:cube".to_string(),
            },
            transparent: false,
            cast_shadows: true,
            material: GesMaterial::default(),
            surfaces: Vec::new(),
            lod_override: None,
            refl_probes: String::new(),
            refl_probe_anchor: None,
            sound_surfaces: SurfaceBindings::default(),
            footsteps: None,
            interactable: None,
            component_metadata: Default::default(),
            gameplay: Default::default(),
        }
    }
}

impl Default for GesLight {
    fn default() -> Self {
        Self {
            color: [1.0; 3],
            intensity: 1.0,
            radius: 1.0,
            spot: None,
            cast_shadows: true,
        }
    }
}

impl Default for GesDecal {
    fn default() -> Self {
        Self {
            diameter: 1.0,
            color: [1.0; 3],
            alpha: 1.0,
            roughness: 0.5,
            material: None,
        }
    }
}

impl Default for GesAudio {
    fn default() -> Self {
        Self {
            source: AudioSourceSettings::default(),
            buffer: GesRef {
                uid: 0,
                path: "procedural:silence".to_string(),
            },
            bus: String::new(),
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
            material: None,
            alpha_cutoff: 0.0,
            forward: false,
            alpha_hashed: false,
            fade_distance: 0.0,
            sg_params: BTreeMap::new(),
            custom_params: BTreeMap::new(),
        }
    }
}

// ─── Ссылки: ключи библиотек ↔ GesRef ────────────────────────────────────

/// Нормализация -0.0 → 0.0: разбор матриц даёт −0 в компонентах, а
/// сериализатор честно пишет «−0.0» — шум в git-диффах.
pub(crate) fn trim_zero(v: f32) -> f32 {
    if v == 0.0 {
        0.0
    } else {
        v
    }
}

pub(crate) fn trim_zero3(v: [f32; 3]) -> [f32; 3] {
    [trim_zero(v[0]), trim_zero(v[1]), trim_zero(v[2])]
}

/// Appearance and paint coordinates are independent of any live object.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneScatterField {
    pub owner: SceneObject,
    pub basis: [f32; 16],
    pub seed_id: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesSceneScatterField {
    pub owner: GesNode,
    pub basis: [f32; 16],
    pub seed_id: u64,
}

/// A published immutable extent in a versioned per-mesh file.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GesInstanceFile {
    pub path: String,
    pub mesh_key: u64,
    pub offset: u64,
    pub count: u32,
    pub checksum: u64,
}
