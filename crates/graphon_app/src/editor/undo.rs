//! Undo/redo: enum Command (28 вариантов), apply_command по семействам и
//! семейство push_* со слиянием цепочек ползунков.

use super::brush::StrokeVertex;
use super::*;
use crate::scene::GesGrassPoint;
use crate::world::{ReflectionProbeNode, SurfaceMat};
use graphon_render::mesh::MeshId;
use graphon_render::snapshot::{
    DitheringSettings, OcclusionSettings, SaoSettings, ShadowSettings, SsaoSettings,
};

/// A removed material no longer exists in the scene, so its parameter overrides
/// must travel with the undo entry rather than depend on the active World's cache.
#[derive(Clone)]
pub(crate) struct PostStackState {
    ids: Vec<u64>,
    refs: Vec<String>,
    params: std::collections::HashMap<u64, BTreeMap<String, SgParamValue>>,
}

impl PostStackState {
    fn capture(world: &World, ids: Vec<u64>, refs: Vec<String>) -> Self {
        let params = ids
            .iter()
            .filter_map(|uid| Some((*uid, world.post_sg_params.get(uid)?.clone())))
            .collect();
        Self { ids, params, refs }
    }

    fn apply(&self, world: &mut World) {
        world.post_graph_uids.clone_from(&self.ids);
        world.post_sg_params.clone_from(&self.params);
        world.touch();
    }
}

#[cfg(test)]
impl From<Vec<u64>> for PostStackState {
    fn from(ids: Vec<u64>) -> Self {
        Self {
            ids,
            refs: Vec::new(),
            params: Default::default(),
        }
    }
}

/// Команда undo/redo. Хранит полные снимки [`WorldObject`] — копия дешёвая
/// (строка + матрицы + материал), зато разворачивается любая правка
/// (трансформ, материал, имя) без знания её типа.
#[derive(Clone)]
pub(crate) struct FogControls {
    global: bool,
    explicit: Option<bool>,
    local: bool,
    settings: graphon_render::snapshot::FogSettingsSnapshot,
    noise: Option<crate::fog_noise::FogNoiseState>,
}
impl FogControls {
    pub(crate) fn capture(world: &World) -> Self {
        Self {
            global: world.fog_enabled,
            explicit: world.fog_authored.global_enabled,
            local: world.local_fog_enabled,
            settings: world.fog.clone(),
            noise: world.fog_noise.clone(),
        }
    }
    fn equivalent(&self, other: &Self) -> bool {
        self.global == other.global
            && self.explicit == other.explicit
            && self.local == other.local
            && self.settings == other.settings
            && self.noise.as_ref().map(|n| (&n.rel, n.key))
                == other.noise.as_ref().map(|n| (&n.rel, n.key))
    }
    fn apply(&self, world: &mut World) {
        world.fog_enabled = self.global;
        world.fog_authored.global_enabled = self.explicit;
        world.local_fog_enabled = self.local;
        world.fog = self.settings.clone();
        world.fog_noise = self.noise.clone();
        world.touch();
    }
}

#[derive(Clone)]
pub(crate) enum Command {
    /// Правка объекта: было → стало.
    Edit {
        idx: usize,
        before: WorldObject,
        after: WorldObject,
    },
    /// Правка точечного огня (этап 8): было → стало.
    Light {
        idx: usize,
        before: PointLight,
        after: PointLight,
    },
    /// Спавн точечного огня (этап 24c): undo — удалить, redo — вернуть.
    LightAdd { idx: usize, light: PointLight },
    /// Удаление точечного огня (этап 39, дерево «Иерархии»).
    LightDelete { idx: usize, light: PointLight },
    /// Спавн декали (этап 24c): undo — удалить, redo — вернуть.
    DecalAdd { idx: usize, node: DecalNode },
    /// Удаление декали (этап 39, дерево «Иерархии»).
    DecalDelete { idx: usize, node: DecalNode },
    /// Правка декали (этап 26): было → стало (id неизменен).
    Decal {
        idx: usize,
        before: DecalNode,
        after: DecalNode,
    },
    /// Пачка команд одной операцией (мультиселект-удаление 24e,
    /// вставка копипастом): redo — по порядку, undo — в обратном.
    Batch { cmds: Vec<Command> },
    FogControls {
        owner: super::scenes::SceneHandle,
        before: FogControls,
        after: FogControls,
        gesture: Option<u64>,
    },
    Weather {
        owner: super::scenes::SceneHandle,
        before: crate::world::weather::WeatherSettings,
        after: crate::world::weather::WeatherSettings,
    },
    TimeOfDay {
        owner: super::scenes::SceneHandle,
        before: Box<crate::world::time_of_day::TimeOfDaySettings>,
        after: Box<crate::world::time_of_day::TimeOfDaySettings>,
        gesture: Option<u64>,
    },
    SkyMode {
        before: crate::world::SkyMode,
        after: crate::world::SkyMode,
    },
    CloudThicknessMap {
        before: Option<crate::scene::GesRef>,
        after: Option<crate::scene::GesRef>,
    },
    Atmosphere {
        before: graphon_render::atmosphere::AtmosphereSnapshot,
        after: graphon_render::atmosphere::AtmosphereSnapshot,
    },
    /// Правка солнца (этап 8): было → стало.
    Sun {
        before: DirectionalSnapshot,
        after: DirectionalSnapshot,
    },
    /// Правка заполняющего света (этап 8): было → стало.
    Ambient {
        sky_before: Vec3,
        sky_after: Vec3,
        ground_before: Vec3,
        ground_after: Vec3,
    },
    /// Правка эмиттера звука (этап 11c): было → стало.
    Emitter {
        idx: usize,
        before: AudioEmitter,
        after: AudioEmitter,
    },
    /// Назначение шейдер-графа материалу (SG5): uid 0 = дефолтная поверхность.
    /// `surfaces_before` — оверрайды поверхностей до назначения (41b):
    /// назначение объекту их перекрывает, undo возвращает.
    ShaderAssign {
        idx: usize,
        before: u64,
        after: u64,
        surfaces_before: BTreeMap<u32, SurfaceMat>,
    },
    /// Материал поверхности (41b): None — оверрайд снят (поверхность снова
    /// рисует материал объекта).
    SurfaceAssign {
        idx: usize,
        surface: u32,
        before: Option<SurfaceMat>,
        after: Option<SurfaceMat>,
    },
    /// Назначение материала-ассета .gmat (43): uid 0 = inline-материал.
    /// Семантика ShaderAssign: назначение объекту перекрывает поверхности,
    /// `surfaces_before` — их снимок до назначения.
    MaterialAssign {
        idx: usize,
        before: u64,
        after: u64,
        surfaces_before: BTreeMap<u32, SurfaceMat>,
    },
    /// Назначение визуального скрипта сущности (23b): снимок списка
    /// скриптов (несколько .geb на сущность тикаются по порядку).
    BehaviorAssign {
        idx: usize,
        before: Vec<u64>,
        after: Vec<u64>,
    },
    /// Правка шейдер-графа (SG6): снапшоты YAML-текста .gsg по rel-пути.
    ShaderGraph {
        rel: String,
        before: String,
        after: String,
    },
    /// Changes only the working graph until the user explicitly saves.
    ShaderGraphDraft {
        rel: String,
        before: String,
        after: String,
        label: &'static str,
    },
    /// Правка материала-ассета (43): снапшоты YAML-текста .gmat.
    MaterialAsset {
        rel: String,
        before: String,
        after: String,
    },
    /// Правка визуального скрипта (23b): снапшоты YAML-текста .geb.
    BehaviorGraph {
        rel: String,
        before: String,
        after: String,
    },
    /// Правка последовательности (.geseq): снапшоты YAML-текста; жест
    /// drag'а схлопывает непрерывные правки в один шаг. Файл на диск
    /// пишет только явное «Сохранить» панели.
    Sequence {
        rel: String,
        gesture: u64,
        before: String,
        after: String,
    },
    /// Правка игрового UI (Этап 2, docs/ui.md): снапшоты YAML-текста .gui.
    /// Применение — пересборка рантайма активного документа (без диска;
    /// файл пишет кнопка «Сохранить» панели).
    UiDocument {
        rel: String,
        before: String,
        after: String,
        /// 0 — дискретная правка; одинаковый ненулевой ID — один жест/поле.
        group: u64,
    },
    /// Спавн эмиттера (этап 11d): undo — удалить по индексу, redo — вернуть.
    EmitterAdd { idx: usize, emitter: AudioEmitter },
    /// Удаление эмиттера (этап 39, дерево «Иерархии»).
    EmitterDelete { idx: usize, emitter: AudioEmitter },
    /// Правка партикл-системы (этап 17): было → стало.
    Particles {
        idx: usize,
        before: ParticlesNode,
        after: ParticlesNode,
    },
    /// Спавн партикл-системы (этап 17).
    ParticlesAdd { idx: usize, node: ParticlesNode },
    /// Удаление партикл-системы (этап 17).
    ParticlesDelete { idx: usize, node: ParticlesNode },
    /// Правка пустышки (этап 20): было → стало.
    Group {
        idx: usize,
        before: GroupNode,
        after: GroupNode,
    },
    /// Спавн пустышки (этап 20).
    GroupAdd { idx: usize, node: GroupNode },
    DeformableEdit {
        entity: u64,
        before: Option<crate::deformable_assets::SceneDeformableComponents>,
        after: Option<crate::deformable_assets::SceneDeformableComponents>,
    },
    /// Удаление пустышки (этап 20; дети остаются отвязанными — как у
    /// объектов, отвязка детей в историю не входит).
    GroupDelete { idx: usize, node: GroupNode },
    /// Правка камеры (этап 21): было → стало.
    Camera {
        idx: usize,
        before: CameraNode,
        after: CameraNode,
    },
    /// Спавн камеры (этап 21).
    CameraAdd { idx: usize, node: CameraNode },
    /// Удаление камеры (этап 21).
    CameraDelete { idx: usize, node: CameraNode },
    /// Правка пост-вольюма (локальный пост): было → стало.
    PostVolume {
        owner: super::scenes::SceneHandle,
        gesture: Option<u64>,
        before: PostVolumeNode,
        after: PostVolumeNode,
    },
    /// Спавн пост-вольюма.
    PostVolumeAdd { idx: usize, node: PostVolumeNode },
    /// Удаление пост-вольюма.
    PostVolumeDelete { idx: usize, node: PostVolumeNode },
    /// Правка туманного объёма (сфера-лист): было → стало.
    FogVolume {
        owner: super::scenes::SceneHandle,
        gesture: Option<u64>,
        before: FogVolumeNode,
        after: FogVolumeNode,
    },
    /// Спавн туманного объёма.
    FogVolumeAdd { idx: usize, node: FogVolumeNode },
    /// Удаление туманного объёма.
    FogVolumeDelete { idx: usize, node: FogVolumeNode },
    /// Правка reflection-пробы (сфера-лист): было → стало.
    ReflectionProbe {
        idx: usize,
        before: ReflectionProbeNode,
        after: ReflectionProbeNode,
    },
    /// Спавн reflection-пробы.
    ReflectionProbeAdd {
        idx: usize,
        node: ReflectionProbeNode,
    },
    /// Удаление reflection-пробы.
    ReflectionProbeDelete {
        idx: usize,
        node: ReflectionProbeNode,
    },
    /// Правка глобальных настроек звука (этап 11c): было → стало.
    AudioSettings {
        before: AudioSettings,
        after: AudioSettings,
    },
    /// Правка SSAO узла «Мир» (радиус/сила/степень/вкл): было → стало.
    Ssao {
        before: SsaoSettings,
        after: SsaoSettings,
    },
    /// Правка SAO узла «Мир» (второй AO, радиус/bias/сила/вкл): было → стало.
    Sao {
        before: SaoSettings,
        after: SaoSettings,
    },
    /// Правка окклюзионного куллинга узла «Мир» (вкл/порог кадров/запас/
    /// mip-сдвиг): было → стало.
    Occlusion {
        before: OcclusionSettings,
        after: OcclusionSettings,
    },
    /// Правка теней узла «Мир» (дальность/каскады/сплиты/разрешение/bias/
    /// мягкость/blur): было → стало.
    Shadows {
        before: ShadowSettings,
        after: ShadowSettings,
    },
    Dithering {
        before: DitheringSettings,
        after: DitheringSettings,
    },
    /// Правка списка объёмов проб узла «Мир» (APV этап 2, мультивольюмы):
    /// снимки всего списка записей до/после — целиком, чтобы add/delete/
    /// rename не ломали индексацию. Запечённые SH в команду не входят:
    /// применение переиспользует данные по совпавшему rel либо догружает
    /// .gepv с диска (файл бейка живёт своей жизнью). Само запекание не
    /// undoable (пишет файл).
    PlanarMaterialBinding {
        owner: super::scenes::SceneHandle,
        material: u64,
        before: Option<u64>,
        after: Option<u64>,
    },
    ProbeVolume {
        before: Vec<crate::scene::SceneProbeVolumeEntry>,
        after: Vec<crate::scene::SceneProbeVolumeEntry>,
    },
    /// Правка layout'а кастомных параметров (42a): было → стало. Смена
    /// layout — пересборка вариантов шейдеров (проектная настройка).
    CustomParams {
        before: crate::world::CustomParamsLayout,
        after: crate::world::CustomParamsLayout,
    },
    /// Правка пост-цепочки (SG7c): упорядоченные uid до/после (состав и
    /// порядок fullscreen-эффектов до тонмапа).
    PostStack {
        owner: super::scenes::SceneHandle,
        before: PostStackState,
        after: PostStackState,
        discrete: bool,
    },
    CameraPostStack {
        owner: super::scenes::SceneHandle,
        camera: u64,
        before: Vec<crate::scene::CameraPostEntry>,
        after: Vec<crate::scene::CameraPostEntry>,
        /// Only updates belonging to one uninterrupted pointer drag may coalesce.
        gesture: Option<(usize, String, u64)>,
    },
    AdvancedPost {
        owner: super::scenes::SceneHandle,
        before: Box<crate::scene::AdvancedPost>,
        after: Box<crate::scene::AdvancedPost>,
        gesture: Option<u64>,
    },
    PostOrder {
        owner: super::scenes::SceneHandle,
        before: graphon_render::snapshot::PostEffectOrder,
        after: graphon_render::snapshot::PostEffectOrder,
    },
    /// Стек compute-графов сцены (SG15): uid в порядке применения.
    ComputeStack { before: Vec<u64>, after: Vec<u64> },
    /// Оверрайды параметров пост-графа (SG9): карта до/после.
    PostParams {
        owner: super::scenes::SceneHandle,
        uid: u64,
        before: BTreeMap<String, SgParamValue>,
        after: BTreeMap<String, SgParamValue>,
    },
    /// Добавление (undo — удалить по индексу, redo — вставить обратно).
    Add { idx: usize, obj: WorldObject },
    /// Удаление (undo — вставить по индексу, redo — удалить).
    Delete { idx: usize, obj: WorldObject },
    /// Правка сущности префаб-инстанса (этап 14b): значение сущности +
    /// список патчей инстанса (diff против шаблона уже свёрнут в патчи).
    PatchEdit {
        slot: EntitySlot,
        before: EntityValue,
        after: EntityValue,
        instance: usize,
        patches_before: Vec<GesPatch>,
        patches_after: Vec<GesPatch>,
    },
    /// Exact before/after revisions of one published prefab and its scene instance.
    PrefabApply(crate::world::PrefabApplyTransaction),
    PrefabAudio(Box<crate::editor::prefab_overrides::PrefabAudioChange>),
    /// Структурное изменение префабов (этап 14b): спавн/создание/удаление
    /// инстанса, add/remove ноды внутри, обновление из префаба, apply.
    /// Вставки/удаления сущностей хранят слоты на момент операции —
    /// LIFO-порядок применения держится на порядке списков (removes
    /// снимаются по убыванию индексов внутри каждого вектора).
    PrefabStructural {
        inserts: Vec<(EntitySlot, EntityValue)>,
        removes: Vec<(EntitySlot, EntityValue)>,
        instances_before: Vec<PrefabInstance>,
        instances_after: Vec<PrefabInstance>,
    },
    /// Покраска вершин одним жестом кисти (П5b): адрес (уровень, вершина)
    /// → цвет до/после; уровень 0 — `cpu` ассета, 1.. — его LOD-уровни
    /// (П5d). Один мазок ЛКМ — одна команда; после undo/redo значения
    /// применяются к мешу библиотеки через [`MeshLibrary::paint_levels`].
    PaintStroke {
        mesh: MeshId,
        gesture: u64,
        before: BTreeMap<StrokeVertex, [f32; 4]>,
        after: BTreeMap<StrokeVertex, [f32; 4]>,
    },
    /// Мазок кисти расселения (Э1): точки одного жеста одного поля.
    /// paint=true — кусты посажены (undo выкидывает значения, redo
    /// добавляет); paint=false — вырваны (undo возвращает, redo выкидывает).
    /// Значения, не индексы: снимки терпят любые перестановки списка.
    /// created — поле появилось этим жестом: undo снимает его целиком.
    GrassStroke {
        idx: usize,
        gesture: u64,
        paint: bool,
        created: bool,
        points: Vec<GesGrassPoint>,
    },
    /// Мазок кисти расселения по слою scatter-хоста (Э7): точки одного
    /// жеста одного слоя. Семантика значений — как у GrassStroke; layer —
    /// индекс слоя в хосте; created — хост появился этим жестом (undo
    /// снимает его целиком, redo восстанавливает с дефолтным типом).
    ScatterStroke {
        idx: usize,
        layer: usize,
        gesture: u64,
        paint: bool,
        created: bool,
        points: Vec<GesGrassPoint>,
    },
    /// Заливка слоя расселения (Э7): снимки точек слоя «было → стало»
    /// целиком — заливка детерминирована, повтор не нужен.
    ScatterFill {
        idx: usize,
        layer: usize,
        before: Vec<GesGrassPoint>,
        after: Vec<GesGrassPoint>,
    },
    /// Procedural tile authoring: one discrete edit/erase is one reversible
    /// transaction. No generated GPU instance is stored in the Undo stack.
    ScatterProceduralTiles {
        idx: usize,
        layer: usize,
        before: Vec<crate::scene::GesScatterTile>,
        after: Vec<crate::scene::GesScatterTile>,
    },
    /// Правка стоящих точек слоя жестом Scale/Attraction (порт
    /// ObjectPainterWindow_v2): значения «было → стало» попарно — undo
    /// заменяет каждое «стало» на «было», redo — наоборот. Пары
    /// параллельны; значения, не индексы (снимки терпят перестановки).
    ScatterModify {
        idx: usize,
        layer: usize,
        gesture: u64,
        before: Vec<GesGrassPoint>,
        after: Vec<GesGrassPoint>,
    },
    /// Правка клипа скин-ассета (этап 53, редактор анимации): снимки
    /// «было → стало» целиком — любая правка ключей/событий/кривых
    /// разворачивается без знания её типа (как Edit для объектов). Файл
    /// .gean команда не трогает (сохранение — явное действие панели).
    AnimClip {
        mesh: MeshId,
        clip: usize,
        /// Жест drag'а (счётчик панели): уникальное значение — дискретная
        /// операция, одинаковое внутри одного drag — слияние в merge_push.
        gesture: u64,
        before: graphon_render::anim::Clip,
        after: graphon_render::anim::Clip,
    },
    /// Добавление клипа в конец набора (этап 53): undo — снять последний
    /// (имя сверяем, индексы остальных не тронуты); redo — вставить в конец.
    AnimClipAdd {
        mesh: MeshId,
        clip: graphon_render::anim::Clip,
        tags: Vec<String>,
    },
    /// Удаление последнего клипа набора (этап 53): redo — снять последний;
    /// undo — вернуть в конец с тегами.
    AnimClipRemove {
        mesh: MeshId,
        clip: graphon_render::anim::Clip,
        tags: Vec<String>,
    },
    /// Joint limits and IK chains are scene authoring, unlike .gean clips.
    /// Stable entity id keeps Undo independent of compacted instance indices.
    AnimRig {
        entity_id: u64,
        gesture: u64,
        before: crate::skeleton_editor::RigSnapshot,
        after: crate::skeleton_editor::RigSnapshot,
    },
    /// Порядок детей одного родителя (v2, реордер дерева): None — корни.
    /// before/after — полный явный список (id; снимок после resolve —
    /// undo/redo подменяет список целиком).
    ChildOrder {
        parent: Option<u64>,
        before: Vec<u64>,
        after: Vec<u64>,
    },
}

// ─── Примитивы списков для структурных команд ────────────────────────────

/// Команда меняет контент сцены (а не посторонний ассет-файл): только
/// такие правки помечают сцену грязной для стража мультисценности.
/// Граф-правки (.gsg/.geb/.gsm/.gmat), покраска вершин и клипы .gean
/// живут в своих файлах и в .ges не пишутся — сцена за них не отвечает.
/// Id сущностей, которые команда ДОБАВЛЯЕТ в мир (регистрация в активной
/// сцене реестра, МС-4). Удаления/правки id не несут — пусто. Batch
/// разворачивается рекурсивно (мульти-спавны одной командой).
fn spawned_ids(cmd: &Command) -> Vec<u64> {
    match cmd {
        Command::Add { obj, .. } => vec![obj.id],
        Command::LightAdd { light, .. } => vec![light.id],
        Command::DecalAdd { node, .. } => vec![node.id],
        Command::EmitterAdd { emitter, .. } => vec![emitter.id],
        Command::PrefabAudio(change) => change.spawned_id().into_iter().collect(),
        Command::ParticlesAdd { node, .. } => vec![node.id],
        Command::GroupAdd { node, .. } => vec![node.id],
        Command::CameraAdd { node, .. } => vec![node.id],
        Command::PostVolumeAdd { node, .. } => vec![node.id],
        Command::FogVolumeAdd { node, .. } => vec![node.id],
        Command::ReflectionProbeAdd { node, .. } => vec![node.id],
        Command::PrefabStructural { inserts, instances_before, instances_after, .. } => {
            let previous: std::collections::HashSet<_> = instances_before.iter().map(|p| p.instance_id).collect();
            inserts.iter().map(|(_, v)| v.id())
                .chain(instances_after.iter().map(|p| p.instance_id).filter(|id| !previous.contains(id)))
                .collect()
        }
        Command::Batch { cmds } => cmds.iter().flat_map(spawned_ids).collect(),
        _ => Vec::new(),
    }
}

impl Command {
    pub(crate) fn remap_post_assets(&mut self, remap: &impl Fn(&mut Option<crate::scene::GesRef>)) {
        match self {
            Self::AdvancedPost { before, after, .. } => {
                for s in [before, after] {
                    remap(&mut s.lut_asset);
                    remap(&mut s.dirt_mask);
                }
            }
            Self::Batch { cmds } => {
                for cmd in cmds {
                    cmd.remap_post_assets(remap);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn remap_local_post_assets(
        &mut self,
        f: &impl Fn(&mut crate::scene::LocalPostResources),
    ) {
        let entity = |v: &mut EntityValue| {
            if let EntityValue::PostVolume(v) = v {
                f(&mut v.profile.resources);
            }
        };
        match self {
            Self::PostVolume { before, after, .. } => {
                f(&mut before.profile.resources);
                f(&mut after.profile.resources);
            }
            Self::PostVolumeAdd { node, .. } | Self::PostVolumeDelete { node, .. } => {
                f(&mut node.profile.resources)
            }
            Self::PatchEdit { before, after, .. } => {
                entity(before);
                entity(after);
            }
            Self::PrefabStructural {
                inserts, removes, ..
            } => {
                for (_, v) in inserts.iter_mut().chain(removes) {
                    entity(v);
                }
            }
            Self::Batch { cmds } => {
                for cmd in cmds {
                    cmd.remap_local_post_assets(f);
                }
            }
            _ => {}
        }
    }

    /// Retarget both histories after a successful asset move. Camera and scene IDs
    /// identify the owner; they are not asset UIDs and must never be remapped.
    pub(crate) fn remap_camera_post_assets(
        &mut self,
        remap: &impl Fn(&mut [crate::scene::CameraPostEntry]),
    ) {
        match self {
            Self::CameraPostStack { before, after, .. } => {
                remap(before);
                remap(after);
            }
            Self::Camera { before, after, .. } => {
                remap(&mut before.post_stack);
                remap(&mut after.post_stack);
            }
            Self::CameraAdd { node, .. } | Self::CameraDelete { node, .. } => {
                remap(&mut node.post_stack)
            }
            Self::Batch { cmds } => {
                for cmd in cmds {
                    cmd.remap_camera_post_assets(remap);
                }
            }
            _ => {}
        }
    }
}

/// A batch is applied in reverse on undo: its earliest stack command then owns the final list.
fn restored_post_refs(cmd: &Command, undo: bool) -> Option<&[String]> {
    match cmd {
        Command::PostStack { before, after, .. } => {
            Some(if undo { &before.refs } else { &after.refs })
        }
        Command::Batch { cmds } if undo => cmds.iter().find_map(|c| restored_post_refs(c, undo)),
        Command::Batch { cmds } => cmds.iter().rev().find_map(|c| restored_post_refs(c, undo)),
        _ => None,
    }
}

fn any_post_owner(cmd: &Command, test: &impl Fn(super::scenes::SceneHandle) -> bool) -> bool {
    match cmd {
        Command::PlanarMaterialBinding { owner, .. }
        | Command::PostStack { owner, .. }
        | Command::PostParams { owner, .. }
        | Command::PostOrder { owner, .. }
        | Command::AdvancedPost { owner, .. }
        | Command::FogControls { owner, .. }
        | Command::Weather { owner, .. }
        | Command::TimeOfDay { owner, .. } => test(*owner),
        Command::Batch { cmds } => cmds.iter().any(|c| any_post_owner(c, test)),
        _ => false,
    }
}

pub(super) fn cmd_touches_scene(cmd: &Command) -> bool {
    match cmd {
        Command::ShaderGraph { .. }
        | Command::ShaderGraphDraft { .. }
        | Command::BehaviorGraph { .. }
        | Command::MaterialAsset { .. }
        | Command::Sequence { .. }
        | Command::PaintStroke { .. }
        | Command::AnimClip { .. }
        | Command::AnimClipAdd { .. }
        | Command::AnimClipRemove { .. } => false,
        Command::Batch { cmds } => cmds.iter().any(cmd_touches_scene),
        _ => true,
    }
}

/// Откат спавна: снять вставленное по индексу. Индекс валиден, только
/// если элемент всё ещё в списке (LIFO-порядок гарантирует это).
fn remove_at<T>(list: &mut Vec<T>, idx: usize, what: &str) -> Result<(), String> {
    if idx >= list.len() {
        return Err(format!("{what} вне сцены"));
    }
    list.remove(idx);
    Ok(())
}

/// Повтор спавна / откат удаления: вставить по индексу. Вставка на конец
/// списка (idx == len) разрешена — снимки это допускают.
fn insert_at<T: Clone>(list: &mut Vec<T>, idx: usize, value: &T, what: &str) -> Result<(), String> {
    if idx > list.len() {
        return Err(format!("{what} вне сцены"));
    }
    list.insert(idx, value.clone());
    Ok(())
}

/// Правка-замена: целиком подменить элемент по индексу (undo — «было»).
fn replace_at<T: Clone>(
    list: &mut [T],
    idx: usize,
    before: &T,
    after: &T,
    what: &str,
    undo: bool,
) -> Result<(), String> {
    let slot = list
        .get_mut(idx)
        .ok_or_else(|| format!("{what} вне сцены"))?;
    *slot = if undo { before.clone() } else { after.clone() };
    Ok(())
}

/// Применение команды (undo=false) или её разворот (undo=true). Ошибки
/// индексов не паникуют — история может ссылаться на мир после загрузки.
///
/// Консистентность индексов держится на LIFO-порядке: каждый разворот
/// восстанавливает ровно то состояние, в котором записывался индекс
/// следующей команды (структурные Add/Delete при развороте сдвигают
/// индексы ровно обратно).
pub(crate) fn apply_command(world: &mut World, cmd: &Command, undo: bool) -> Result<(), String> {
    if matches!(cmd, Command::PostVolume { .. }) {
        // Leaf-only edit; rebuilding all world transforms/RT geometry would reset unrelated histories.
        return apply_edit(world, cmd, undo);
    }
    if let Command::CameraPostStack {
        camera,
        before,
        after,
        ..
    } = cmd
    {
        let index = world
            .cameras
            .iter()
            .position(|c| c.id == *camera)
            .ok_or("Камера пост-стека больше не загружена")?;
        let stack = if undo { before } else { after };
        // Reordering a stack, or dragging a scalar, must not re-read shaders/textures.
        let old = &world.cameras[index].post_stack;
        let to_load: Vec<_> = stack
            .iter()
            .filter(|entry| {
                !old.iter().any(|e| {
                    e.graph == entry.graph
                        && entry.params.iter().all(|(k, v)| {
                            !matches!(v, SgParamValue::Texture(_)) || e.params.get(k) == Some(v)
                        })
                })
            })
            .cloned()
            .collect();
        if !to_load.is_empty() {
            world.preload_camera_post_stack(&to_load);
        }
        world.cameras[index].post_stack.clone_from(stack);
        return Ok(());
    }
    if let Command::AdvancedPost { before, after, .. } = cmd {
        world.apply_advanced_post(if undo { before } else { after });
        return Ok(());
    }
    if let Command::PostOrder { before, after, .. } = cmd {
        world.post.order = if undo { *before } else { *after };
        // HDR evaluation order is downstream of all temporal lighting.
        return Ok(());
    }
    if let Command::Batch { cmds } = cmd {
        if undo {
            for c in cmds.iter().rev() {
                apply_command(world, c, true)?;
            }
        } else {
            for c in cmds {
                apply_command(world, c, false)?;
            }
        }
    } else {
        apply_single(world, cmd, undo)?;
    }
    // Иерархия (этап 10): восстановленные/сдвинутые объекты получают свежие
    // мировые матрицы из local — дети едут за восстановленным родителем.
    world.recompute_hierarchy();
    world.touch();
    Ok(())
}

/// Одиночная команда: семейства-обработчики пробуются по очереди.
fn apply_single(world: &mut World, cmd: &Command, undo: bool) -> Result<(), String> {
    apply_child_order(world, cmd, undo)
        .or_else(|| apply_structural(world, cmd, undo))
        .or_else(|| apply_graph(world, cmd, undo))
        .or_else(|| apply_prefab(world, cmd, undo))
        .unwrap_or_else(|| apply_edit(world, cmd, undo))
}

/// Порядок детей одного родителя (v2): подмена списка целиком. Нюанс undo:
/// если явной записи до жеста не было, undo оставляет запись со списком
/// «фактического порядка» — чтение даёт тот же порядок, семантика та же.
fn apply_child_order(world: &mut World, cmd: &Command, undo: bool) -> Option<Result<(), String>> {
    let Command::ChildOrder {
        parent,
        before,
        after,
    } = cmd
    else {
        return None;
    };
    let list = if undo { before } else { after };
    match parent {
        Some(p) => {
            world.child_order.by_parent.insert(*p, list.clone());
        }
        None => {
            world.child_order.roots = list.clone();
        }
    }
    Some(Ok(()))
}

/// Структурные команды (спавн/удаление с индексами). None — не её вариант.
fn apply_structural(world: &mut World, cmd: &Command, undo: bool) -> Option<Result<(), String>> {
    let is_structural = matches!(
        *cmd,
        Command::Add { .. }
            | Command::Delete { .. }
            | Command::LightAdd { .. }
            | Command::LightDelete { .. }
            | Command::DecalAdd { .. }
            | Command::DecalDelete { .. }
            | Command::EmitterAdd { .. }
            | Command::EmitterDelete { .. }
            | Command::ParticlesAdd { .. }
            | Command::ParticlesDelete { .. }
            | Command::GroupAdd { .. }
            | Command::GroupDelete { .. }
            | Command::CameraAdd { .. }
            | Command::CameraDelete { .. }
            | Command::PostVolumeAdd { .. }
            | Command::PostVolumeDelete { .. }
            | Command::FogVolumeAdd { .. }
            | Command::FogVolumeDelete { .. }
            | Command::ReflectionProbeAdd { .. }
            | Command::ReflectionProbeDelete { .. }
    );
    if !is_structural {
        return None;
    }
    let result = (|| -> Result<(), String> {
        match *cmd {
            Command::Add { idx, ref obj } => {
                // Аниматоры индексные (instance = слот instances): вставка
                // сдвигает слоты — компенсируем, иначе аниматор едет на
                // чужую сущность/за границу списка (паника в World::update).
                if undo {
                    remove_at(&mut world.instances, idx, "индекс")?;
                    world.note_instance_removed(idx, obj.id);
                } else {
                    insert_at(&mut world.instances, idx, obj, "индекс")?;
                    world.note_instance_inserted(idx);
                }
                world.tag_version += 1;
            }
            Command::Delete { idx, ref obj } => {
                // Симметрично Add: удаление сдвигает слоты вниз, undo
                // возвращает обратно. Аниматор удалённой сущности теряется
                // (снимок WorldObject аниматор не несёт).
                if undo {
                    insert_at(&mut world.instances, idx, obj, "индекс")?;
                    world.note_instance_inserted(idx);
                } else {
                    remove_at(&mut world.instances, idx, "индекс")?;
                    world.note_instance_removed(idx, obj.id);
                }
                world.tag_version += 1;
            }
            Command::LightAdd { idx, ref light } => {
                if undo {
                    remove_at(&mut world.lights, idx, "индекс огня")?;
                } else {
                    insert_at(&mut world.lights, idx, light, "индекс огня")?;
                }
            }
            Command::LightDelete { idx, ref light } => {
                if undo {
                    insert_at(&mut world.lights, idx, light, "индекс огня")?;
                } else {
                    remove_at(&mut world.lights, idx, "индекс огня")?;
                }
            }
            Command::DecalDelete { idx, ref node } => {
                if undo {
                    insert_at(&mut world.decals, idx, node, "индекс декали")?;
                } else {
                    remove_at(&mut world.decals, idx, "индекс декали")?;
                }
            }
            Command::EmitterDelete { idx, ref emitter } => {
                if undo {
                    insert_at(&mut world.emitters, idx, emitter, "индекс эмиттера")?;
                } else {
                    remove_at(&mut world.emitters, idx, "индекс эмиттера")?;
                }
            }
            Command::DecalAdd { idx, ref node } => {
                if undo {
                    remove_at(&mut world.decals, idx, "индекс декали")?;
                } else {
                    insert_at(&mut world.decals, idx, node, "индекс декали")?;
                }
            }
            Command::EmitterAdd { idx, ref emitter } => {
                if undo {
                    remove_at(&mut world.emitters, idx, "индекс эмиттера")?;
                } else {
                    insert_at(&mut world.emitters, idx, emitter, "индекс эмиттера")?;
                }
            }
            Command::ParticlesAdd { idx, ref node } => {
                if undo {
                    remove_at(&mut world.particles, idx, "индекс частиц")?;
                } else {
                    insert_at(&mut world.particles, idx, node, "индекс частиц")?;
                }
            }
            Command::ParticlesDelete { idx, ref node } => {
                if undo {
                    insert_at(&mut world.particles, idx, node, "индекс частиц")?;
                } else {
                    remove_at(&mut world.particles, idx, "индекс частиц")?;
                }
            }
            Command::GroupAdd { idx, ref node } => {
                if undo {
                    remove_at(&mut world.groups, idx, "индекс пустышки")?;
                } else {
                    insert_at(&mut world.groups, idx, node, "индекс пустышки")?;
                }
            }
            Command::GroupDelete { idx, ref node } => {
                if undo {
                    insert_at(&mut world.groups, idx, node, "индекс пустышки")?;
                } else {
                    remove_at(&mut world.groups, idx, "индекс пустышки")?;
                }
            }
            Command::CameraAdd { idx, ref node } => {
                if undo {
                    remove_at(&mut world.cameras, idx, "индекс камеры")?;
                } else {
                    insert_at(&mut world.cameras, idx, node, "индекс камеры")?;
                }
            }
            Command::CameraDelete { idx, ref node } => {
                if undo {
                    insert_at(&mut world.cameras, idx, node, "индекс камеры")?;
                } else {
                    remove_at(&mut world.cameras, idx, "индекс камеры")?;
                }
            }
            Command::PostVolumeAdd { idx, ref node } => {
                if undo {
                    remove_at(&mut world.post_volumes, idx, "индекс вольюма")?;
                } else {
                    insert_at(&mut world.post_volumes, idx, node, "индекс вольюма")?;
                }
                world.preload_camera_post_stack(&node.profile.resources.post_stack);
                world.sync_local_post_inputs();
            }
            Command::PostVolumeDelete { idx, ref node } => {
                if undo {
                    insert_at(&mut world.post_volumes, idx, node, "индекс вольюма")?;
                } else {
                    remove_at(&mut world.post_volumes, idx, "индекс вольюма")?;
                }
                world.preload_camera_post_stack(&node.profile.resources.post_stack);
                world.sync_local_post_inputs();
            }
            Command::FogVolumeAdd { idx, ref node } => {
                if undo {
                    remove_at(&mut world.fog_volume_nodes, idx, "индекс туманного объёма")?;
                } else {
                    insert_at(
                        &mut world.fog_volume_nodes,
                        idx,
                        node,
                        "индекс туманного объёма",
                    )?;
                }
            }
            Command::FogVolumeDelete { idx, ref node } => {
                if undo {
                    insert_at(
                        &mut world.fog_volume_nodes,
                        idx,
                        node,
                        "индекс туманного объёма",
                    )?;
                } else {
                    remove_at(&mut world.fog_volume_nodes, idx, "индекс туманного объёма")?;
                }
            }
            Command::ReflectionProbeAdd { idx, ref node } => {
                if undo {
                    remove_at(
                        &mut world.reflection_probe_nodes,
                        idx,
                        "индекс reflection-пробы",
                    )?;
                } else {
                    insert_at(
                        &mut world.reflection_probe_nodes,
                        idx,
                        node,
                        "индекс reflection-пробы",
                    )?;
                }
            }
            Command::ReflectionProbeDelete { idx, ref node } => {
                if undo {
                    insert_at(
                        &mut world.reflection_probe_nodes,
                        idx,
                        node,
                        "индекс reflection-пробы",
                    )?;
                } else {
                    remove_at(
                        &mut world.reflection_probe_nodes,
                        idx,
                        "индекс reflection-пробы",
                    )?;
                }
            }
            _ => unreachable!("is_structural отсёк чужие варианты"),
        }
        Ok(())
    })();
    Some(result)
}

/// Правки-графы: снапшоты текста ассета по rel-пути. None — не её вариант.
fn apply_graph(world: &mut World, cmd: &Command, undo: bool) -> Option<Result<(), String>> {
    let is_graph = matches!(
        *cmd,
        Command::ShaderGraph { .. }
            | Command::ShaderGraphDraft { .. }
            | Command::BehaviorGraph { .. }
            | Command::UiDocument { .. }
            | Command::MaterialAsset { .. }
            | Command::Sequence { .. }
    );
    if !is_graph {
        return None;
    }
    let result = (|| -> Result<(), String> {
        match *cmd {
            Command::ShaderGraphDraft { .. } => {}
            Command::ShaderGraph {
                ref rel,
                ref before,
                ref after,
            } => {
                // У нового графа ещё нет ассета и UID. Снимок восстановит
                // refresh_shader_graph_panel без обращения к .meta.
                if rel.is_empty() {
                    return Ok(());
                }
                let text = if undo { before } else { after };
                if rel.ends_with(".gsf") {
                    world.store_shader_function(rel, text)?;
                } else {
                    world.store_shader_graph(rel, text)?;
                }
            }
            Command::BehaviorGraph {
                ref rel,
                ref before,
                ref after,
            } => {
                world.store_behavior_graph(rel, if undo { before } else { after })?;
            }
            Command::UiDocument {
                ref rel,
                ref before,
                ref after,
                ..
            } => {
                // Активный документ сцены или канвас сущности (объект/
                // пустышка/камера) — пересборка рантайма из текста; чужой
                // .gui мир не держит, команда — no-op (паритет reimport-arm,
                // world/assets.rs).
                let known =
                    world.ui_doc.as_deref() == Some(rel.as_str()) || world.canvas_of_any(rel);
                if known {
                    world.apply_ui_source_str(rel, if undo { before } else { after })?;
                }
            }
            Command::MaterialAsset {
                ref rel,
                ref before,
                ref after,
            } => {
                world.store_material_asset(rel, if undo { before } else { after })?;
            }
            Command::Sequence {
                ref rel,
                gesture: _,
                ref before,
                ref after,
            } => {
                world.store_sequence_asset(rel, if undo { before } else { after })?;
            }
            _ => unreachable!("is_graph отсёк чужие варианты"),
        }
        Ok(())
    })();
    Some(result)
}

/// Команды префабов (этап 14b). None — не её вариант.
fn apply_prefab(world: &mut World, cmd: &Command, undo: bool) -> Option<Result<(), String>> {
    let is_prefab = matches!(
        *cmd,
        Command::PatchEdit { .. } | Command::PrefabStructural { .. } | Command::PrefabApply(_) | Command::PrefabAudio(_)
    );
    if !is_prefab {
        return None;
    }
    let result = (|| -> Result<(), String> {
        match *cmd {
            Command::PatchEdit {
                slot,
                ref before,
                ref after,
                instance,
                ref patches_before,
                ref patches_after,
            } => {
                let target = if undo {before} else {after};
                let id = target.id();
                let valid = world.prefab_instances.get(instance).is_some_and(|p| p.entity_ids.contains(&id))
                    && world.get_entity(slot).is_some_and(|e| e.id() == id);
                if !valid { return Err("слот или инстанс префаба изменились".into()); }
                let tags = world.tags_of(id).map(<[String]>::to_vec);
                world.set_entity(slot, target.clone());
                if tags.as_deref() != world.tags_of(id) {
                    world.tag_version = world.tag_version.wrapping_add(1);
                }
                world.prefab_instances[instance].patches = if undo {
                    patches_before.clone()
                } else {
                    patches_after.clone()
                };
            }
            Command::PrefabStructural {
                ref inserts,
                ref removes,
                ref instances_before,
                ref instances_after,
            } => {
                let (first, second, target) = if undo {
                    // Undo: снять вставленное (в обратном порядке), вернуть
                    // удалённое (в обратном порядке списку — исходные
                    // индексы), откатить список инстансов.
                    (inserts, removes, instances_before)
                } else {
                    // Redo: снять удалённое (в порядке списка), вставить
                    // вставленное, применить список инстансов.
                    (removes, inserts, instances_after)
                };
                for (slot, _) in first.iter() {
                    world.remove_entity(*slot);
                }
                for (slot, value) in second.iter().rev() {
                    world.insert_entity(*slot, value.clone());
                }
                world.prefab_instances = target.clone();
                world.rebuild_prefab_links();
            }
            Command::PrefabApply(ref change) => change.apply(world, undo)?,
            Command::PrefabAudio(ref change) => change.apply(world, undo)?,
            _ => unreachable!("is_prefab отсёк чужие варианты"),
        }
        Ok(())
    })();
    Some(result)
}

/// Правки-замены (было → стало) и глобальные настройки. Замыкающий
/// обработчик: его вариант — любой не попавший в семейства выше.
fn apply_edit(world: &mut World, cmd: &Command, undo: bool) -> Result<(), String> {
    match *cmd {
        Command::DeformableEdit {
            entity,
            ref before,
            ref after,
        } => {
            match if undo { before } else { after } {
                Some(c) => {
                    world.deformable_scene.insert(entity, c.clone());
                }
                None => {
                    world.deformable_scene.remove(&entity);
                }
            }
            world.touch();
        }
        Command::Edit {
            idx,
            ref before,
            ref after,
        } => {
            if world.simulation_behavior_assignment_locked(before.id)
                && (before.behavior_graph!=after.behavior_graph || before.active_graph_slots()!=after.active_graph_slots()
                        || world.linked_component_assignment_changed(before,after)) {
                return Err("Назначение графа заблокировано переходом A-Life".into());
            }
            replace_at(&mut world.instances, idx, before, after, "индекс", undo)?;
            if world.playing && (before.behavior_graph != after.behavior_graph
                || before.component_metadata != after.component_metadata || before.gameplay != after.gameplay
                || before.interactable != after.interactable) {
                let owner=world.instances[idx].id;
                world.sync_object_components(owner);
            }
            // Теговый слой: WorldObject заменён целиком — кэш find_by_tag
            // протух (теги могли измениться в любую сторону).
            world.tag_version += 1;
        }
        Command::Light {
            idx,
            ref before,
            ref after,
        } => replace_at(&mut world.lights, idx, before, after, "огонь", undo)?,
        Command::Decal {
            idx,
            ref before,
            ref after,
        } => replace_at(&mut world.decals, idx, before, after, "декаль", undo)?,
        Command::Emitter {
            idx,
            ref before,
            ref after,
        } => replace_at(&mut world.emitters, idx, before, after, "эмиттер", undo)?,
        Command::Particles {
            idx,
            ref before,
            ref after,
        } => replace_at(&mut world.particles, idx, before, after, "частицы", undo)?,
        Command::Group {
            idx,
            ref before,
            ref after,
        } => replace_at(&mut world.groups, idx, before, after, "пустышка", undo)?,
        Command::Camera {
            idx,
            ref before,
            ref after,
        } => replace_at(&mut world.cameras, idx, before, after, "камера", undo)?,
        Command::PostVolume {
            ref before,
            ref after,
            ..
        } => {
            let idx = world
                .post_volumes
                .iter()
                .position(|v| v.id == before.id)
                .ok_or("Пост-вольюм больше не загружен")?;
            let mut next = if undo { before.clone() } else { after.clone() };
            next.transform = world
                .entity_parent_world_of(next.parent, next.id)
                .map_or(next.local, |p| p * next.local);
            world.set_entity(EntitySlot::PostVolume(idx), EntityValue::PostVolume(next));
            if before.tags != after.tags {
                world.tag_version += 1;
            }
        }
        Command::FogVolume {
            ref before,
            ref after,
            ..
        } => {
            let idx = world
                .fog_volume_nodes
                .iter()
                .position(|v| v.id == before.id)
                .ok_or("Туманный объём больше не загружен")?;
            let mut next = if undo { before.clone() } else { after.clone() };
            next.transform = world
                .entity_parent_world_of(next.parent, next.id)
                .map_or(next.local, |p| p * next.local);
            world.set_entity(EntitySlot::FogVolume(idx), EntityValue::FogVolume(next));
            if before.tags != after.tags {
                world.tag_version += 1;
            }
            world.touch();
        }
        Command::ReflectionProbe {
            idx,
            ref before,
            ref after,
        } => replace_at(
            &mut world.reflection_probe_nodes,
            idx,
            before,
            after,
            "reflection-проба",
            undo,
        )?,
        Command::FogControls {
            ref before,
            ref after,
            ..
        } => {
            (if undo { before } else { after }).apply(world);
        }
        Command::Weather { before, after, .. } => {
            world.set_weather_settings(if undo { before } else { after })
        }
        Command::TimeOfDay {
            ref before,
            ref after,
            ..
        } => {
            let settings = if undo { before } else { after };
            if &world.time_of_day != settings.as_ref()
                && !world.set_time_of_day_settings(settings.as_ref().clone())
            {
                return Err("Настройки времени суток не восстановлены".into());
            }
        }
        Command::SkyMode { before, after } => {
            if let Err(e) = world.set_sky_mode(if undo { before } else { after }) {
                log::warn!("Restore sky: {e}");
            }
            world.touch();
        }
        Command::CloudThicknessMap {
            ref before,
            ref after,
        } => {
            world.set_cloud_thickness(if undo { before } else { after }.clone());
            world.touch();
        }
        Command::Atmosphere { before, after } => {
            world.atmosphere = if undo { before } else { after };
            world.sync_cloud_thickness();
            world.touch();
        }
        Command::Sun {
            ref before,
            ref after,
        } => {
            world.sun = if undo { *before } else { *after };
        }
        Command::Ambient {
            sky_before,
            sky_after,
            ground_before,
            ground_after,
        } => {
            world.ambient_sky = if undo { sky_before } else { sky_after };
            world.ambient_ground = if undo { ground_before } else { ground_after };
        }
        Command::AudioSettings {
            ref before,
            ref after,
        } => {
            world.audio = if undo { before.clone() } else { after.clone() };
        }
        Command::Ssao {
            ref before,
            ref after,
        } => {
            world.ssao = if undo { *before } else { *after };
        }
        Command::Sao {
            ref before,
            ref after,
        } => {
            world.sao = if undo { *before } else { *after };
        }
        Command::Occlusion {
            ref before,
            ref after,
        } => {
            world.occlusion = if undo { *before } else { *after };
        }
        Command::Shadows {
            ref before,
            ref after,
        } => {
            let dithering = world.shadows.dithering;
            world.shadows = if undo { *before } else { *after };
            world.shadows.dithering = dithering;
        }
        Command::Dithering {
            ref before,
            ref after,
        } => {
            world.shadows.dithering = if undo { *before } else { *after };
        }
        Command::PlanarMaterialBinding { material, before, after, .. } => {
            world.set_planar_material_binding(material, if undo { before } else { after });
        }
        Command::ProbeVolume {
            ref before,
            ref after,
        } => {
            let entries = if undo { before } else { after };
            world.apply_probe_volume_entries(entries.clone());
        }
        Command::CustomParams {
            ref before,
            ref after,
        } => {
            world.custom_params = if undo { before.clone() } else { after.clone() };
            world.touch();
        }
        Command::PostStack {
            ref before,
            ref after,
            ..
        } => {
            (if undo { before } else { after }).apply(world);
        }
        Command::PostParams {
            uid,
            ref before,
            ref after,
            ..
        } => {
            let map = if undo { before.clone() } else { after.clone() };
            world.post_sg_params.insert(uid, map);
            world.touch();
        }
        Command::ComputeStack {
            ref before,
            ref after,
        } => {
            world.compute_graph_uids = if undo { before.clone() } else { after.clone() };
            world.touch();
        }
        Command::ShaderAssign {
            idx,
            before,
            after,
            ref surfaces_before,
        } => {
            let slot = world.instances.get_mut(idx).ok_or("индекс вне сцены")?;
            slot.instance.material.shader = if undo { before } else { after };
            // Назначение материалу объекта перекрывает поверхности (41b):
            // redo чистит оверрайды, undo возвращает снимок до назначения.
            if undo {
                slot.instance.surface_mats = surfaces_before.clone();
            } else {
                slot.instance.surface_mats.clear();
            }
            world.touch();
        }
        Command::SurfaceAssign {
            idx,
            surface,
            ref before,
            ref after,
        } => {
            let slot = world.instances.get_mut(idx).ok_or("индекс вне сцены")?;
            match if undo { before } else { after } {
                Some(sm) => {
                    slot.instance.surface_mats.insert(surface, sm.clone());
                }
                None => {
                    slot.instance.surface_mats.remove(&surface);
                }
            }
            world.touch();
        }
        Command::MaterialAssign {
            idx,
            before,
            after,
            ref surfaces_before,
        } => {
            let slot = world.instances.get_mut(idx).ok_or("индекс вне сцены")?;
            slot.instance.material_asset = if undo { before } else { after };
            // Как ShaderAssign: redo чистит оверрайды поверхностей, undo
            // возвращает снимок до назначения.
            if undo {
                slot.instance.surface_mats = surfaces_before.clone();
            } else {
                slot.instance.surface_mats.clear();
            }
            world.touch();
        }
        Command::BehaviorAssign {
            idx,
            ref before,
            ref after,
        } => {
            let slot = world.instances.get_mut(idx).ok_or("индекс вне сцены")?;
            slot.behavior_graph = if undo { before.clone() } else { after.clone() };
            world.touch();
        }
        Command::PaintStroke {
            mesh,
            gesture: _,
            ref before,
            ref after,
        } => {
            // Кисть красит CPU-меш на месте; поколение меша растёт внутри
            // paint_levels — рендер перезаливает вершинные буферы. Карта
            // сгруппирована по уровням (П5d): один подыровень ростов меша.
            let map = if undo { before } else { after };
            let mut by_level: BTreeMap<usize, Vec<(u32, [f32; 4])>> = BTreeMap::new();
            for (sv, color) in map {
                by_level
                    .entry(sv.level as usize)
                    .or_default()
                    .push((sv.vertex, *color));
            }
            let levels: BTreeMap<usize, &[(u32, [f32; 4])]> =
                by_level.iter().map(|(k, v)| (*k, v.as_slice())).collect();
            let meshes = std::sync::Arc::make_mut(&mut world.meshes);
            if !meshes.paint_levels(mesh, &levels) {
                return Err("меш кисти вне библиотеки".into());
            }
            world.touch();
            // Sidecar должен отражать состояние ПОСЛЕ отката/возврата:
            // иначе undo-шный белый воскреснет после рестарта (П5c).
            if let Err(e) = world.sync_paint_sidecar(mesh) {
                log::warn!("{e} — файл остался за прошлым состоянием");
            }
        }
        Command::GrassStroke {
            idx,
            gesture: _,
            paint,
            created,
            ref points,
        } => {
            // Расселение (Э1): точки внутри WorldObject.grass — правка
            // разворачивается значениями (не индексами): undo посадки
            // выкидывает по одному вхождению каждого значения, undo
            // вырывания возвращает их в конец. Порядок после undo может
            // отличаться от исходного — допустимо (расстановка).
            let obj = world.scatter_carrier_mut(idx).ok_or("поле вне сцены")?;
            let adding = paint != undo;
            if created && undo {
                obj.grass = None;
            } else {
                let field = obj.grass.get_or_insert_with(Default::default);
                if adding {
                    field.points.extend(points.iter().copied());
                } else {
                    for p in points {
                        if let Some(at) = field.points.iter().position(|q| q == p) {
                            field.points.remove(at);
                        }
                    }
                }
            }
            world.touch();
        }
        Command::ScatterStroke {
            idx,
            layer,
            gesture: _,
            paint,
            created,
            ref points,
        } => {
            // Слой scatter-хоста (Э7): правка значениями, как у GrassStroke.
            // Хост, снятый undo жеста-создателя, при redo восстанавливается
            // с тем же дефолтным типом «трава» — жест-создатель всегда
            // целит слой 0 свежего хоста.
            let obj = world.scatter_carrier_mut(idx).ok_or("хост вне сцены")?;
            let adding = paint != undo;
            if created && undo {
                obj.scatter = None;
            } else {
                if obj.scatter.is_none() {
                    obj.scatter = Some(crate::world::ScatterHost {
                        types: vec![crate::world::default_grass_type()],
                        layers: vec![Default::default()],
                    });
                }
                let host = obj.scatter.as_mut().expect("хост вставлен выше");
                if host.layers.len() <= layer {
                    host.layers.resize_with(layer + 1, Default::default);
                }
                let pts = &mut host.layers[layer].points;
                if adding {
                    pts.extend(points.iter().copied());
                } else {
                    for p in points {
                        if let Some(at) = pts.iter().position(|q| q == p) {
                            pts.remove(at);
                        }
                    }
                }
            }
            world.touch();
        }
        Command::ScatterFill {
            idx,
            layer,
            ref before,
            ref after,
        } => {
            // Заливка слоя (Э7): снимки целиком, как у Edit-команд.
            let obj = world.scatter_carrier_mut(idx).ok_or("хост вне сцены")?;
            let host = obj.scatter.get_or_insert_with(Default::default);
            if host.layers.len() <= layer {
                host.layers.resize_with(layer + 1, Default::default);
            }
            host.layers[layer].points = if undo { before.clone() } else { after.clone() };
            world.touch();
        }
        Command::ScatterProceduralTiles {
            idx,
            layer,
            ref before,
            ref after,
        } => {
            let object = world
                .scatter_carrier_mut(idx)
                .ok_or("scatter host not found")?;
            let host = object
                .scatter
                .as_mut()
                .ok_or("scatter component not found")?;
            let target = host
                .layers
                .get_mut(layer)
                .ok_or("scatter layer not found")?;
            target.procedural_tiles = if undo { before.clone() } else { after.clone() };
            world.touch();
        }
        Command::ScatterModify {
            idx,
            layer,
            gesture: _,
            ref before,
            ref after,
        } => {
            // Scale/Attraction: попарная замена значений. Промах поиска
            // (точку уже переставили/удалили) — пропуск пары, остальные
            // применяются (толерантность к внешним правкам слоя).
            let obj = world.scatter_carrier_mut(idx).ok_or("хост вне сцены")?;
            let host = obj.scatter.get_or_insert_with(Default::default);
            if host.layers.len() <= layer {
                host.layers.resize_with(layer + 1, Default::default);
            }
            let pts = &mut host.layers[layer].points;
            for (b, a) in before.iter().zip(after.iter()) {
                let (from, to) = if undo { (a, b) } else { (b, a) };
                if let Some(at) = pts.iter().position(|q| q == from) {
                    pts[at] = *to;
                }
            }
            world.touch();
        }
        Command::AnimRig {
            entity_id,
            gesture: _,
            ref before,
            ref after,
        } => {
            (if undo { before } else { after }).restore(world, entity_id)?;
        }
        Command::AnimClip {
            mesh,
            clip,
            gesture: _,
            ref before,
            ref after,
        } => {
            // make_mut, как у кисти: рендер-поток держит Arc-снапшот до
            // конца кадра; клипы живут только на CPU, поколение не бьётся.
            let meshes = std::sync::Arc::make_mut(&mut world.meshes);
            let clips = meshes
                .skin_clips_mut(mesh)
                .ok_or("меш клипа вне библиотеки")?;
            let slot = clips.get_mut(clip).ok_or("клип вне набора")?;
            *slot = if undo { before.clone() } else { after.clone() };
        }
        Command::AnimClipAdd {
            mesh,
            ref clip,
            ref tags,
        } => {
            let meshes = std::sync::Arc::make_mut(&mut world.meshes);
            if undo {
                let popped = meshes
                    .skin_pop_clip(mesh)
                    .ok_or("меш клипа вне библиотеки")?;
                if popped.name != clip.name {
                    return Err("набор клипов разошёлся с историей".into());
                }
            } else {
                meshes
                    .skin_push_clip(mesh, clip.clone(), tags.clone())
                    .ok_or("меш клипа вне библиотеки")?;
            }
        }
        Command::AnimClipRemove {
            mesh,
            ref clip,
            ref tags,
        } => {
            let meshes = std::sync::Arc::make_mut(&mut world.meshes);
            if undo {
                meshes
                    .skin_push_clip(mesh, clip.clone(), tags.clone())
                    .ok_or("меш клипа вне библиотеки")?;
            } else {
                let popped = meshes
                    .skin_pop_clip(mesh)
                    .ok_or("меш клипа вне библиотеки")?;
                if popped.name != clip.name {
                    return Err("набор клипов разошёлся с историей".into());
                }
            }
        }
        _ => unreachable!("все варианты Command разобраны семействами"),
    }
    Ok(())
}

/// Имя по мешу для спавна.
pub(crate) fn mesh_name_ru(mesh: &str) -> &'static str {
    match mesh {
        "plane" => "Плоскость",
        "cube" => "Куб",
        "sphere" => "Сфера",
        "cylinder" => "Цилиндр",
        "cone" => "Конус",
        "torus" => "Тор",
        _ => "Меш",
    }
}

impl EditorSession {
    /// Обычная команда (структурная): история вперёд, redo сбрасывается.
    /// Контентные команды помечают сцену грязной (страж мультисценности).
    pub(crate) fn push(&mut self, cmd: Command) {
        if let Command::CameraPostStack { owner, .. }
        | Command::PostVolume { owner, .. }
        | Command::FogVolume { owner, .. } = &cmd
        {
            if let Some(i) = self.scene_index(*owner) {
                self.scenes[i].dirty = true;
            }
        } else if cmd_touches_scene(&cmd) {
            self.mark_dirty();
        }
        // Реестр мультисцены: спавны регистрируются в активной сцене.
        // Снятие спавна undo/redo сет не трогает — мёртвые id в сете
        // безвредны (сейв фильтрует живой мир, дедуп used-сета лишь
        // консервативнее).
        let ids = spawned_ids(&cmd);
        self.undo.push(cmd);
        self.redo.clear();
        self.register_scene_entities(&ids);
    }

    /// Слияние непрерывной цепочки правок (ползунки/драги меняют объект
    /// каждый кадр — без слияния история захлёбывается микрокомандами).
    /// Единый протокол: если последняя команда истории — та же правка
    /// (`is_same`), её «стало» правится на месте (`replace_after`); иначе
    /// добавляется новая (`make`), redo сбрасывается.
    fn merge_push(
        &mut self,
        is_same: impl FnOnce(&Command) -> bool,
        replace_after: impl FnOnce(&mut Command),
        make: impl FnOnce() -> Command,
    ) {
        if let Some(last) = self.undo.last_mut() {
            if is_same(last) {
                replace_after(last);
                self.redo.clear();
                return;
            }
        }
        self.push(make());
    }

    /// Правка объекта с поглощением цепочки. Признак цепочки: тот же индекс
    /// И непрерывность содержимого («стало» прошлой команды == «было» новой
    /// по имени и трансформу).
    pub(crate) fn push_edit(&mut self, idx: usize, before: WorldObject, after: WorldObject) {
        self.merge_push(
            |c| {
                matches!(c, Command::Edit { idx: last_idx, after: last_after, .. }
                if *last_idx == idx
                    && last_after.name == before.name
                    && last_after.instance.transform == before.instance.transform)
            },
            |c| {
                if let Command::Edit {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::Edit {
                idx,
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Правка огня с поглощением непрерывной цепочки (ползунки кадр за
    /// кадром). Снимки нормализуют pulse=1.0 — дыхание огней анимируется
    /// само и в историю не попадает.
    pub(crate) fn push_light(&mut self, idx: usize, before: PointLight, after: PointLight) {
        let (before, after) = (
            PointLight {
                pulse: 1.0,
                ..before
            },
            PointLight {
                pulse: 1.0,
                ..after
            },
        );
        self.merge_push(
            |c| matches!(c, Command::Light { idx: last_idx, .. } if *last_idx == idx),
            |c| {
                if let Command::Light {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::Light {
                idx,
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Правка декали с поглощением непрерывной цепочки (этап 26, гизмо и
    /// «Параметры»): слияние по индексу, как у огней.
    pub(crate) fn push_decal(&mut self, idx: usize, before: DecalNode, after: DecalNode) {
        self.merge_push(
            |c| matches!(c, Command::Decal { idx: last_idx, .. } if *last_idx == idx),
            |c| {
                if let Command::Decal {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::Decal {
                idx,
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Правка камеры с поглощением непрерывной цепочки (ползунки fov и пр.).
    pub(crate) fn push_camera(&mut self, idx: usize, before: CameraNode, after: CameraNode) {
        self.merge_push(
            |c| matches!(c, Command::Camera { idx: last_idx, .. } if *last_idx == idx),
            |c| {
                if let Command::Camera {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::Camera {
                idx,
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Покраска вершин (П5b, кисть): слияние по (меш, жест) — мазки одного
    /// ЛКМ-жеста поглощаются одной командой, «было» первого мазка
    /// сохраняется в before, «стало» последнего перезаписывает after.
    /// Ключи — вершины с уровнем (П5d).
    pub(crate) fn push_paint_stroke(
        &mut self,
        mesh: MeshId,
        gesture: u64,
        before: BTreeMap<StrokeVertex, [f32; 4]>,
        after: BTreeMap<StrokeVertex, [f32; 4]>,
    ) {
        self.merge_push(
            |c| {
                matches!(c, Command::PaintStroke {
                    mesh: last_mesh, gesture: last_gesture, ..
                } if *last_mesh == mesh && *last_gesture == gesture)
            },
            |c| {
                if let Command::PaintStroke {
                    before: last_before,
                    after: last_after,
                    ..
                } = c
                {
                    // Слияние в обе стороны: «было» — по первому заходу,
                    // «стало» перезаписывается последним мазком.
                    for (sv, color) in &before {
                        last_before.entry(*sv).or_insert(*color);
                    }
                    for (sv, color) in &after {
                        last_after.insert(*sv, *color);
                    }
                }
            },
            || Command::PaintStroke {
                mesh,
                gesture,
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Мазок кисти расселения (Э1): слияние по (поле, жест, режим) — драг
    /// кадр за кадром поглощается одной командой, точки накапливаются.
    pub(crate) fn push_grass_stroke(
        &mut self,
        idx: usize,
        gesture: u64,
        paint: bool,
        created: bool,
        points: Vec<GesGrassPoint>,
    ) {
        self.merge_push(
            |c| {
                matches!(c, Command::GrassStroke {
                    idx: last_idx,
                    gesture: last_gesture,
                    paint: last_paint,
                    created: last_created,
                    ..
                } if *last_idx == idx
                    && *last_gesture == gesture
                    && *last_paint == paint
                    && *last_created == created)
            },
            |c| {
                if let Command::GrassStroke {
                    points: last_points,
                    ..
                } = c
                {
                    last_points.extend(points.iter().copied());
                }
            },
            || Command::GrassStroke {
                idx,
                gesture,
                paint,
                created,
                points: points.clone(),
            },
        );
    }

    /// Мазок кисти расселения по слою scatter-хоста (Э7): слияние по
    /// (хост, слой, жест, режим) — как у GrassStroke.
    pub(crate) fn push_scatter_stroke(
        &mut self,
        idx: usize,
        layer: usize,
        gesture: u64,
        paint: bool,
        created: bool,
        points: Vec<GesGrassPoint>,
    ) {
        self.merge_push(
            |c| {
                matches!(c, Command::ScatterStroke {
                    idx: last_idx,
                    layer: last_layer,
                    gesture: last_gesture,
                    paint: last_paint,
                    created: last_created,
                    ..
                } if *last_idx == idx
                    && *last_layer == layer
                    && *last_gesture == gesture
                    && *last_paint == paint
                    && *last_created == created)
            },
            |c| {
                if let Command::ScatterStroke {
                    points: last_points,
                    ..
                } = c
                {
                    last_points.extend(points.iter().copied());
                }
            },
            || Command::ScatterStroke {
                idx,
                layer,
                gesture,
                paint,
                created,
                points: points.clone(),
            },
        );
    }

    /// Заливка слоя расселения (Э7): одна команда на нажатие кнопки,
    /// слияния нет (следующая заливка — другая операция).
    pub(crate) fn push_scatter_fill(
        &mut self,
        idx: usize,
        layer: usize,
        before: Vec<GesGrassPoint>,
        after: Vec<GesGrassPoint>,
    ) {
        self.push(Command::ScatterFill {
            idx,
            layer,
            before,
            after,
        });
    }

    /// Procedural GPU tile changes retain only compact tile descriptors.
    pub(crate) fn push_scatter_procedural_tiles(
        &mut self,
        idx: usize,
        layer: usize,
        before: Vec<crate::scene::GesScatterTile>,
        after: Vec<crate::scene::GesScatterTile>,
    ) {
        if before != after {
            self.push(Command::ScatterProceduralTiles {
                idx,
                layer,
                before,
                after,
            });
        }
    }

    /// Правка стоящих точек слоя жестом Scale/Attraction: слияние по
    /// (хост, слой, жест) — дабы одного драга поглощаются одной командой.
    pub(crate) fn push_scatter_modify(
        &mut self,
        idx: usize,
        layer: usize,
        gesture: u64,
        before: Vec<GesGrassPoint>,
        after: Vec<GesGrassPoint>,
    ) {
        self.merge_push(
            |c| {
                matches!(c, Command::ScatterModify {
                    idx: last_idx,
                    layer: last_layer,
                    gesture: last_gesture,
                    ..
                } if *last_idx == idx
                    && *last_layer == layer
                    && *last_gesture == gesture)
            },
            |c| {
                if let Command::ScatterModify {
                    before: last_before,
                    after: last_after,
                    ..
                } = c
                {
                    last_before.extend(before.iter().copied());
                    last_after.extend(after.iter().copied());
                }
            },
            || Command::ScatterModify {
                idx,
                layer,
                gesture,
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Правка клипа анимации (этап 53): слияние по (меш, клип, жест) —
    /// drag ключа/метки одного жеста поглощается одной командой: «было»
    /// первого кадра жеста сохраняется, «стало» перезаписывается последним.
    /// Уникальный жест у дискретных операций — слияния не происходит.
    pub(crate) fn push_anim_clip(
        &mut self,
        mesh: MeshId,
        clip: usize,
        gesture: u64,
        before: graphon_render::anim::Clip,
        after: graphon_render::anim::Clip,
    ) {
        self.merge_push(
            |c| {
                matches!(c, Command::AnimClip {
                    mesh: last_mesh,
                    clip: last_clip,
                    gesture: last_gesture,
                    ..
                } if *last_mesh == mesh && *last_clip == clip && *last_gesture == gesture)
            },
            |c| {
                if let Command::AnimClip {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::AnimClip {
                mesh,
                clip,
                gesture,
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Store a single rig authoring change; repeated drag frames for the
    /// same actor and gesture merge into one undo step.
    pub(crate) fn push_anim_rig(
        &mut self,
        entity_id: u64,
        gesture: u64,
        before: crate::skeleton_editor::RigSnapshot,
        after: crate::skeleton_editor::RigSnapshot,
    ) {
        self.merge_push(
            |c| {
                matches!(c, Command::AnimRig {
                entity_id: id,
                gesture: g,
                ..
            } if *id == entity_id && *g == gesture)
            },
            |c| {
                if let Command::AnimRig { after: slot, .. } = c {
                    *slot = after.clone();
                }
            },
            || Command::AnimRig {
                entity_id,
                gesture,
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Новый клип в конце набора (этап 53): запись после вставки в скин.
    pub(crate) fn push_anim_clip_add(
        &mut self,
        mesh: MeshId,
        clip: graphon_render::anim::Clip,
        tags: Vec<String>,
    ) {
        self.push(Command::AnimClipAdd { mesh, clip, tags });
    }

    /// Удаление последнего клипа (этап 53): запись после снятия со скина.
    pub(crate) fn push_anim_clip_remove(
        &mut self,
        mesh: MeshId,
        clip: graphon_render::anim::Clip,
        tags: Vec<String>,
    ) {
        self.push(Command::AnimClipRemove { mesh, clip, tags });
    }

    /// Правка пост-вольюма с поглощением непрерывной цепочки (как камера).
    pub(crate) fn push_post_volume(
        &mut self,
        before: PostVolumeNode,
        after: PostVolumeNode,
        gesture: Option<u64>,
    ) {
        let owner = self
            .scene_of_entity(before.id)
            .unwrap_or_else(|| self.active_scene());
        self.merge_push(
            |c| {
                matches!(c, Command::PostVolume { owner:o, gesture:g, after:last, .. }
                if *o==owner && *g==gesture && gesture.is_some() && last==&before)
            },
            |c| {
                if let Command::PostVolume { after: last, .. } = c {
                    *last = after.clone();
                }
            },
            || Command::PostVolume {
                owner,
                gesture,
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Правка туманного объёма с поглощением непрерывной цепочки (как
    /// пост-вольюм).
    pub(crate) fn push_fog_volume(
        &mut self,
        idx: usize,
        before: FogVolumeNode,
        after: FogVolumeNode,
    ) {
        let _ = idx;
        self.fog_node_step(before, after, None);
    }
    pub(crate) fn fog_node_step(
        &mut self,
        before: FogVolumeNode,
        after: FogVolumeNode,
        gesture: Option<u64>,
    ) {
        let owner = self
            .scene_of_entity(before.id)
            .unwrap_or_else(|| self.active_scene());
        self.merge_push(
            |c|gesture.is_some() && matches!(c,Command::FogVolume {owner:o,gesture:g,after:last,..} if *o==owner && *g==gesture && last.id==before.id),
            |c|if let Command::FogVolume {after:last,..}=c{*last=after.clone();},
            ||Command::FogVolume {owner,gesture,before:before.clone(),after:after.clone()});
    }

    /// Правка reflection-пробы с поглощением непрерывной цепочки (как
    /// туманный объём).
    pub(crate) fn push_reflection_probe(
        &mut self,
        idx: usize,
        before: ReflectionProbeNode,
        after: ReflectionProbeNode,
    ) {
        self.merge_push(
            |c| matches!(c, Command::ReflectionProbe { idx: last_idx, .. } if *last_idx == idx),
            |c| {
                if let Command::ReflectionProbe {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::ReflectionProbe {
                idx,
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    pub(crate) fn finish_fog_controls(
        &mut self,
        world: &mut World,
        before: FogControls,
        gesture: Option<u64>,
    ) {
        let owner = self.active_scene();
        let after = FogControls::capture(world);
        if after.equivalent(&before) {
            return;
        }
        world.touch();
        self.merge_push(
            |c| gesture.is_some() && matches!(c,Command::FogControls{owner:o,after:last,gesture:g,..} if *o==owner && *g==gesture && last.equivalent(&before)),
            |c| if let Command::FogControls{after:last,..}=c{*last=after.clone();},
            ||Command::FogControls{owner,before:before.clone(),after:after.clone(),gesture},
        );
    }
    pub(crate) fn push_weather(
        &mut self,
        before: crate::world::weather::WeatherSettings,
        after: crate::world::weather::WeatherSettings,
    ) {
        self.push(Command::Weather {
            owner: self.active_scene(),
            before,
            after,
        });
    }

    pub(crate) fn push_time_of_day(
        &mut self,
        before: crate::world::time_of_day::TimeOfDaySettings,
        after: crate::world::time_of_day::TimeOfDaySettings,
        gesture: Option<u64>,
    ) {
        if before == after {
            return;
        }
        let owner = self.active_scene();
        self.merge_push(
            |c| gesture.is_some() && matches!(c, Command::TimeOfDay { owner:o, after:last, gesture:g, .. } if *o==owner && *g==gesture && last.as_ref()==&before),
            |c| if let Command::TimeOfDay { after:last, .. } = c { **last = after.clone(); },
            || Command::TimeOfDay { owner, before: Box::new(before.clone()), after: Box::new(after.clone()), gesture },
        );
    }
    pub(crate) fn push_sky_mode(
        &mut self,
        before: crate::world::SkyMode,
        after: crate::world::SkyMode,
    ) {
        self.push(Command::SkyMode { before, after });
    }

    pub(crate) fn push_atmosphere(
        &mut self,
        before: graphon_render::atmosphere::AtmosphereSnapshot,
        after: graphon_render::atmosphere::AtmosphereSnapshot,
    ) {
        self.merge_push(
            |c| matches!(c, Command::Atmosphere { after, .. } if *after == before),
            |c| {
                if let Command::Atmosphere { after: last, .. } = c {
                    *last = after;
                }
            },
            || Command::Atmosphere { before, after },
        );
    }

    /// Правка солнца с поглощением непрерывной цепочки.
    pub(crate) fn push_sun(&mut self, before: DirectionalSnapshot, after: DirectionalSnapshot) {
        self.merge_push(
            |c| matches!(c, Command::Sun { .. }),
            |c| {
                if let Command::Sun {
                    after: last_after, ..
                } = c
                {
                    *last_after = after;
                }
            },
            || Command::Sun { before, after },
        );
    }

    /// Правка заполняющего света с поглощением непрерывной цепочки.
    pub(crate) fn push_ambient(
        &mut self,
        sky_before: Vec3,
        sky_after: Vec3,
        ground_before: Vec3,
        ground_after: Vec3,
    ) {
        self.merge_push(
            |c| matches!(c, Command::Ambient { .. }),
            |c| {
                if let Command::Ambient {
                    sky_after: last_sky,
                    ground_after: last_ground,
                    ..
                } = c
                {
                    *last_sky = sky_after;
                    *last_ground = ground_after;
                }
            },
            || Command::Ambient {
                sky_before,
                sky_after,
                ground_before,
                ground_after,
            },
        );
    }

    /// Правка эмиттера звука с поглощением непрерывной цепочки (этап 11c).
    pub(crate) fn push_emitter(&mut self, idx: usize, before: AudioEmitter, after: AudioEmitter) {
        self.merge_push(
            |c| matches!(c, Command::Emitter { idx: last_idx, .. } if *last_idx == idx),
            |c| {
                if let Command::Emitter {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::Emitter {
                idx,
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Правка партикл-системы с поглощением непрерывной цепочки (этап 17).
    /// Кривые тянут много микроправок — слияние по индексу без сравнения
    /// содержимого (как push_light).
    pub(crate) fn push_particles(
        &mut self,
        idx: usize,
        before: ParticlesNode,
        after: ParticlesNode,
    ) {
        self.merge_push(
            |c| matches!(c, Command::Particles { idx: last_idx, .. } if *last_idx == idx),
            |c| {
                if let Command::Particles {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::Particles {
                idx,
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Назначение шейдер-графа материалу с поглощением цепочки (SG5):
    /// драги на тот же объект сливаются в одну команду.
    pub(crate) fn push_shader_assign(
        &mut self,
        idx: usize,
        before: u64,
        after: u64,
        surfaces_before: BTreeMap<u32, SurfaceMat>,
    ) {
        self.merge_push(
            |c| matches!(c, Command::ShaderAssign { idx: last_idx, .. } if *last_idx == idx),
            |c| {
                if let Command::ShaderAssign {
                    after: last_after, ..
                } = c
                {
                    *last_after = after;
                }
            },
            || Command::ShaderAssign {
                idx,
                before,
                after,
                surfaces_before,
            },
        );
    }

    /// Назначение материала поверхности с поглощением цепочки (41b).
    pub(crate) fn push_surface_assign(
        &mut self,
        idx: usize,
        surface: u32,
        before: Option<SurfaceMat>,
        after: Option<SurfaceMat>,
    ) {
        self.merge_push(
            |c| {
                matches!(c, Command::SurfaceAssign { idx: last_idx, surface: last_s, .. }
                    if *last_idx == idx && *last_s == surface)
            },
            |c| {
                if let Command::SurfaceAssign {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::SurfaceAssign {
                idx,
                surface,
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Назначение скрипта с merge подряд идущих правок одной сущности.
    pub(crate) fn push_behavior_assign(&mut self, idx: usize, before: Vec<u64>, after: Vec<u64>) {
        self.merge_push(
            |c| matches!(c, Command::BehaviorAssign { idx: last_idx, .. } if *last_idx == idx),
            |c| {
                if let Command::BehaviorAssign {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::BehaviorAssign {
                idx,
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Вешает визуальный скрипт на сущность (uid Some — дописать в
    /// список, None — снять все). Undo — снимок списка целиком.
    pub fn assign_behavior(&mut self, world: &mut World, instance: usize, uid: Option<u64>) {
        let Some(slot) = world.instances.get(instance) else {
            return;
        };
        let mut after = slot.behavior_graph.clone();
        match uid {
            Some(uid) => {
                if after.contains(&uid) {
                    return;
                }
                after.push(uid);
            }
            None => {
                if after.is_empty() {
                    return;
                }
                after.clear();
            }
        }
        self.set_behavior_list(world, instance, after);
    }

    /// Убрать ОДИН скрипт из списка сущности («Снять» в строке секции).
    pub fn remove_behavior(&mut self, world: &mut World, instance: usize, uid: u64) {
        let Some(slot) = world.instances.get(instance) else {
            return;
        };
        if !slot.behavior_graph.contains(&uid) {
            return;
        }
        let after: Vec<u64> = slot
            .behavior_graph
            .iter()
            .copied()
            .filter(|&u| u != uid)
            .collect();
        self.set_behavior_list(world, instance, after);
    }

    /// Замена списка скриптов сущности (undo-команда — снимок списка).
    pub fn set_behavior_list(&mut self, world: &mut World, instance: usize, after: Vec<u64>) {
        let Some(slot) = world.instances.get(instance) else {
            return;
        };
        let before = slot.behavior_graph.clone();
        if before == after {
            return;
        }
        if let Some(slot) = world.instances.get_mut(instance) {
            slot.behavior_graph = after.clone();
        }
        world.touch();
        self.push_behavior_assign(instance, before, after);
    }

    /// Правка шейдер-графа с поглощением цепочки (SG6): последовательные
    /// правки одного ассета сливаются в одну команду.
    pub(crate) fn push_shader_graph(&mut self, rel: String, before: String, after: String) {
        self.merge_push(
            |c| matches!(c, Command::ShaderGraph { rel: last_rel, .. } if *last_rel == rel),
            |c| {
                if let Command::ShaderGraph {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::ShaderGraph {
                rel: rel.clone(),
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Ctrl+Z отменяет команду над узлами отдельно от предшествующего драга.
    pub(crate) fn push_shader_graph_step(&mut self, rel: String, before: String, after: String) {
        self.push(Command::ShaderGraph { rel, before, after });
    }

    pub(crate) fn push_shader_graph_migration(
        &mut self,
        rel: String,
        before: String,
        after: String,
    ) {
        self.push_shader_graph_draft_step(rel, before, after, "Миграция текстур шейдер-графа");
    }

    pub(crate) fn push_shader_graph_draft_step(
        &mut self,
        rel: String,
        before: String,
        after: String,
        label: &'static str,
    ) {
        self.push(Command::ShaderGraphDraft {
            rel,
            before,
            after,
            label,
        });
    }

    /// Одноразовая правка визуального скрипта БЕЗ слияния с цепочкой
    /// (раскладка «Упорядочить» в панели скриптов): жест самостоятельный —
    /// Ctrl+Z не должен откатывать вместе с ним предшествующий драг нод.
    pub(crate) fn push_behavior_graph_step(&mut self, rel: String, before: String, after: String) {
        self.push(Command::BehaviorGraph { rel, before, after });
    }

    /// Правка визуального скрипта с merge подряд идущих правок одного .geb.
    pub(crate) fn push_behavior_graph(&mut self, rel: String, before: String, after: String) {
        self.merge_push(
            |c| matches!(c, Command::BehaviorGraph { rel: last_rel, .. } if *last_rel == rel),
            |c| {
                if let Command::BehaviorGraph {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::BehaviorGraph {
                rel: rel.clone(),
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Правка игрового UI: merge только внутри одного жеста/поля (`group`).
    pub(crate) fn push_ui_document(
        &mut self,
        rel: String,
        before: String,
        after: String,
        group: u64,
    ) {
        self.merge_push(
            |c| {
                group != 0
                    && matches!(c, Command::UiDocument { rel: last_rel, group: last_group, .. } if *last_rel == rel && *last_group == group)
            },
            |c| {
                if let Command::UiDocument {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::UiDocument {
                rel: rel.clone(),
                before: before.clone(),
                after: after.clone(),
                group,
            },
        );
    }

    /// Правка материала-ассета (43): непрерывные правки .gmat схлопываются
    /// в один шаг.
    pub(crate) fn push_material_asset(&mut self, rel: String, before: String, after: String) {
        self.merge_push(
            |c| matches!(c, Command::MaterialAsset { rel: last_rel, .. } if *last_rel == rel),
            |c| {
                if let Command::MaterialAsset {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::MaterialAsset {
                rel: rel.clone(),
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Правка последовательности (.geseq): merge по (rel, gesture) —
    /// drag ключа/поля поглощается одной командой.
    pub(crate) fn push_sequence(
        &mut self,
        rel: String,
        gesture: u64,
        before: String,
        after: String,
    ) {
        self.merge_push(
            |c| {
                matches!(c, Command::Sequence { rel: last_rel, gesture: last_g, after: last_after, .. }
                    if *last_rel == rel && *last_g == gesture && last_after.as_str() == before.as_str())
            },
            |c| {
                if let Command::Sequence {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::Sequence {
                rel: rel.clone(),
                gesture,
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Назначить шейдер-граф объекту (SG5): cmd + touch. Перекрывает
    /// оверрайды поверхностей (41b) — undo их возвращает.
    pub fn assign_shader(&mut self, world: &mut World, instance: usize, uid: u64) {
        let Some(slot) = world.instances.get(instance) else {
            return;
        };
        let before = slot.instance.material.shader;
        let surfaces_before = slot.instance.surface_mats.clone();
        if before == uid && surfaces_before.is_empty() {
            return;
        }
        if let Some(slot) = world.instances.get_mut(instance) {
            slot.instance.material.shader = uid;
            slot.instance.surface_mats.clear();
        }
        world.touch();
        self.push_shader_assign(instance, before, uid, surfaces_before);
    }

    /// Назначить шейдер-граф поверхности (41b): .gsm/.gsg поверх материала
    /// объекта — база PBR наследуется, шейдер назначенный; uid 0 снимает
    /// оверрайд.
    pub fn assign_surface_shader(
        &mut self,
        world: &mut World,
        instance: usize,
        surface: u32,
        uid: u64,
    ) {
        let Some(slot) = world.instances.get(instance) else {
            return;
        };
        let before = slot.instance.surface_mats.get(&surface).cloned();
        if uid == 0 {
            if before.is_none() {
                return;
            }
            if let Some(slot) = world.instances.get_mut(instance) {
                slot.instance.surface_mats.remove(&surface);
            }
            world.touch();
            self.push_surface_assign(instance, surface, before, None);
            return;
        }
        // Повторное назначение того же шейдера — no-op.
        if before.as_ref().is_some_and(|b| b.material.shader == uid) {
            return;
        }
        let (source_asset, inline_transparent) = before.as_ref().map_or(
            (slot.instance.material_asset, slot.instance.transparent),
            |surface| (surface.material_asset, surface.transparent),
        );
        let transparent = if source_asset == 0 {
            inline_transparent
        } else {
            world
                .resolve_material_asset(source_asset)
                .map_or(inline_transparent, |a| a.transparent)
        };
        let mut material = slot.instance.material;
        material.shader = uid;
        material.sg_params_key = 0;
        material.sg_statics_key = 0;
        let after = SurfaceMat {
            material,
            sg_params: BTreeMap::new(),
            material_asset: 0,
            material_params: BTreeMap::new(),
            transparent,
        };
        if let Some(slot) = world.instances.get_mut(instance) {
            slot.instance.surface_mats.insert(surface, after.clone());
        }
        world.touch();
        self.push_surface_assign(instance, surface, before, Some(after));
    }

    /// Назначить материал-ассет .gmat объекту (43): поверхность полностью
    /// определяется ассетом (как назначенный материал в Unity); uid 0
    /// возвращает inline-материал. Назначение чистит оверрайды поверхностей
    /// (undo возвращает) — семантика assign_shader.
    pub fn assign_material(&mut self, world: &mut World, instance: usize, uid: u64) {
        let Some(slot) = world.instances.get(instance) else {
            return;
        };
        let before = slot.instance.material_asset;
        if before == uid {
            return;
        }
        let surfaces_before = slot.instance.surface_mats.clone();
        if let Some(slot) = world.instances.get_mut(instance) {
            slot.instance.material_asset = uid;
            slot.instance.surface_mats.clear();
        }
        world.touch();
        self.push(Command::MaterialAssign {
            idx: instance,
            before,
            after: uid,
            surfaces_before,
        });
    }

    /// Назначить материал-ассет .gmat поверхности (43): секция полностью
    /// определяется ассетом; uid 0 — обычный оверрайд снят.
    pub fn assign_surface_material(
        &mut self,
        world: &mut World,
        instance: usize,
        surface: u32,
        uid: u64,
    ) {
        let Some(slot) = world.instances.get(instance) else {
            return;
        };
        let before = slot.instance.surface_mats.get(&surface).cloned();
        if uid == 0 {
            // Снять можно только оверрайд с назначенным ассетом; оверрайд
            // шейдера/inline снимается assign_surface_shader (не путать).
            if before.as_ref().is_some_and(|b| b.material_asset == 0) {
                return;
            }
            if let Some(slot) = world.instances.get_mut(instance) {
                slot.instance.surface_mats.remove(&surface);
            }
            world.touch();
            self.push_surface_assign(instance, surface, before, None);
            return;
        }
        // Повторное назначение того же материала — no-op.
        if before.as_ref().is_some_and(|b| b.material_asset == uid) {
            return;
        }
        let after = SurfaceMat {
            material: slot.instance.material,
            sg_params: BTreeMap::new(),
            material_asset: uid,
            material_params: BTreeMap::new(),
            transparent: false,
        };
        if let Some(slot) = world.instances.get_mut(instance) {
            slot.instance.surface_mats.insert(surface, after.clone());
        }
        world.touch();
        self.push_surface_assign(instance, surface, before, Some(after));
    }

    /// Layout кастомных параметров (42a): правки окна «Мир» сливаются
    /// в одну команду (как аудио-настройки).
    pub(crate) fn push_custom_params(
        &mut self,
        before: crate::world::CustomParamsLayout,
        after: crate::world::CustomParamsLayout,
    ) {
        self.merge_push(
            |c| matches!(c, Command::CustomParams { .. }),
            |c| {
                if let Command::CustomParams {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::CustomParams {
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Правка глобальных настроек звука с поглощением цепочки (этап 11c).
    /// Как у солнца: сливается с последней командой настроек независимо
    /// от вклинившихся правок эмиттеров.
    pub(crate) fn push_audio(&mut self, before: AudioSettings, after: AudioSettings) {
        self.merge_push(
            |c| matches!(c, Command::AudioSettings { .. }),
            |c| {
                if let Command::AudioSettings {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::AudioSettings {
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Правка SSAO узла «Мир»: цепочка ползунков схлопывается в один шаг.
    pub(crate) fn push_ssao(&mut self, before: SsaoSettings, after: SsaoSettings) {
        self.merge_push(
            |c| matches!(c, Command::Ssao { .. }),
            |c| {
                if let Command::Ssao {
                    after: last_after, ..
                } = c
                {
                    *last_after = after;
                }
            },
            || Command::Ssao { before, after },
        );
    }

    /// Правка SAO узла «Мир» (второй AO): как push_ssao.
    pub(crate) fn push_sao(&mut self, before: SaoSettings, after: SaoSettings) {
        self.merge_push(
            |c| matches!(c, Command::Sao { .. }),
            |c| {
                if let Command::Sao {
                    after: last_after, ..
                } = c
                {
                    *last_after = after;
                }
            },
            || Command::Sao { before, after },
        );
    }

    /// Правка теней узла «Мир» (как push_ssao): цепочка ползунков схлопывается
    /// в один шаг.
    pub(crate) fn push_shadow(&mut self, before: ShadowSettings, after: ShadowSettings) {
        self.merge_push(
            |c| matches!(c, Command::Shadows { .. }),
            |c| {
                if let Command::Shadows {
                    after: last_after, ..
                } = c
                {
                    *last_after = after;
                }
            },
            || Command::Shadows { before, after },
        );
    }

    pub(crate) fn push_dithering(&mut self, before: DitheringSettings, after: DitheringSettings) {
        self.merge_push(
            |c| matches!(c, Command::Dithering { .. }),
            |c| {
                if let Command::Dithering {
                    after: last_after, ..
                } = c
                {
                    *last_after = after;
                }
            },
            || Command::Dithering { before, after },
        );
    }

    /// Правка окклюзионного куллинга узла «Мир» (как push_ssao).
    pub(crate) fn push_occlusion(&mut self, before: OcclusionSettings, after: OcclusionSettings) {
        self.merge_push(
            |c| matches!(c, Command::Occlusion { .. }),
            |c| {
                if let Command::Occlusion {
                    after: last_after, ..
                } = c
                {
                    *last_after = after;
                }
            },
            || Command::Occlusion { before, after },
        );
    }

    /// Правка списка объёмов проб узла «Мир» (этап 2): цепочка правок
    /// схлопывается в один шаг (как push_ssao) — снимки списка целиком.
    pub(crate) fn push_probe_volume(
        &mut self,
        before: Vec<crate::scene::SceneProbeVolumeEntry>,
        after: Vec<crate::scene::SceneProbeVolumeEntry>,
    ) {
        let after_merge = after.clone();
        self.merge_push(
            |c| matches!(c, Command::ProbeVolume { .. }),
            |c| {
                if let Command::ProbeVolume { after: last, .. } = c {
                    *last = after_merge.clone();
                }
            },
            || Command::ProbeVolume { before, after },
        );
    }

    /// Оверрайды параметров пост-графа (SG9): непрерывные правки
    /// схлопываются в один шаг.
    pub fn push_post_params(
        &mut self,
        world: &mut World,
        uid: u64,
        after: BTreeMap<String, SgParamValue>,
    ) {
        let before = world.post_sg_params.get(&uid).cloned().unwrap_or_default();
        if before == after {
            return;
        }
        world.set_post_sg_params(uid, after.clone());
        let owner = self.active_scene();
        self.mark_dirty(); // a previous edit may have been saved before the next slider tick
        self.merge_push(
            |c| matches!(c, Command::PostParams { owner: old, uid: target, .. } if *old == owner && *target == uid),
            |c| {
                if let Command::PostParams {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::PostParams {
                owner,
                uid,
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Правка пост-цепочки (SG7c): состав и порядок fullscreen-графов.
    /// Один клик — одна команда (слитно с соседней, если это тоже стек —
    /// последовательные правки списка схлопываются в одну).
    pub fn push_compute_stack(&mut self, world: &mut World, after: Vec<u64>) {
        let before = world.compute_graph_uids.clone();
        if before == after {
            return;
        }
        world.compute_graph_uids = after.clone();
        world.touch();
        self.merge_push(
            |c| matches!(c, Command::ComputeStack { .. }),
            |c| {
                if let Command::ComputeStack {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::ComputeStack {
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// One camera edit never changes the inspected scene's global chain, active
    /// scene, render camera or upstream lighting history.
    pub(crate) fn edit_advanced_post(
        &mut self,
        world: &mut World,
        state: crate::scene::AdvancedPost,
        gesture: Option<u64>,
    ) {
        if !self.can_switch_active_scene(world) {
            return;
        }
        let before = world.advanced_post_state();
        if before == state {
            return;
        }
        let owner = self.active_scene();
        world.apply_advanced_post(&state);
        let after = world.advanced_post_state();
        if let Some(Command::AdvancedPost {
            owner: previous,
            after: last,
            gesture: old,
            ..
        }) = self.undo.last_mut()
        {
            if gesture.is_some()
                && gesture == *old
                && owner == *previous
                && last.as_ref() == &before
            {
                **last = after;
                self.redo.clear();
                self.mark_dirty();
                return;
            }
        }
        self.push(Command::AdvancedPost {
            owner,
            before: Box::new(before),
            after: Box::new(after),
            gesture,
        });
    }

    pub(crate) fn edit_camera_post(
        &mut self,
        world: &mut World,
        camera: u64,
        after: Vec<crate::scene::CameraPostEntry>,
        gesture: Option<(usize, String, u64)>,
    ) {
        if !self.can_switch_active_scene(world) {
            return;
        }
        let Some(owner) = self.scene_of_entity(camera) else {
            return;
        };
        let Some(c) = world.cameras.iter().find(|c| c.id == camera) else {
            return;
        };
        if c.post_stack == after {
            return;
        }
        // Over-limit legacy stacks remain editable/removable but cannot grow.
        if after.len() > graphon_render::resources::MAX_POST_STACK_ENTRIES
            && after.len() > c.post_stack.len()
        {
            self.add_toast(crate::toast::Kind::Warn, "Пост-стек камеры заполнен");
            return;
        }
        let cmd = Command::CameraPostStack {
            owner,
            camera,
            before: c.post_stack.clone(),
            after,
            gesture,
        };
        if let Err(e) = apply_command(world, &cmd, false) {
            self.add_toast(crate::toast::Kind::Error, e);
            return;
        }
        if let Some(i) = self.scene_index(owner) {
            self.scenes[i].dirty = true;
        }
        if let (
            Command::CameraPostStack {
                after,
                gesture: Some(key),
                ..
            },
            Some(Command::CameraPostStack {
                owner: old_owner,
                camera: id,
                after: last,
                gesture: Some(old_key),
                ..
            }),
        ) = (&cmd, self.undo.last_mut())
        {
            if *old_owner == owner && *id == camera && key == old_key {
                last.clone_from(after);
                self.redo.clear();
                return;
            }
        }
        self.push(cmd);
    }

    pub fn push_post(&mut self, world: &mut World, after: Vec<u64>) {
        self.edit_post_stack(world, after, false);
    }

    pub(crate) fn drop_post(&mut self, world: &mut World, after: Vec<u64>) {
        self.edit_post_stack(world, after, true);
    }

    fn edit_post_stack(&mut self, world: &mut World, after: Vec<u64>, discrete: bool) {
        if world.post_graph_uids == after {
            return;
        }
        let scene = self.active_scene_ref();
        let refs = scene.edited_post_refs(world, &world.post_graph_uids, &after);
        let before = PostStackState::capture(
            world,
            world.post_graph_uids.clone(),
            scene.source.post_graphs.clone(),
        );
        let after = PostStackState::capture(world, after, refs);
        after.apply(world);
        self.active_scene_mut().set_post_refs(world, &after.refs);
        let owner = self.active_scene();
        self.mark_dirty();
        self.merge_push(
            |c| !discrete && matches!(c, Command::PostStack { owner: old, discrete: false, .. } if *old == owner),
            |c| {
                if let Command::PostStack {
                    after: last_after, ..
                } = c
                {
                    *last_after = after.clone();
                }
            },
            || Command::PostStack {
                owner,
                discrete,
                before: before.clone(),
                after: after.clone(),
            },
        );
    }

    /// Добавить .gsg в конец пост-цепочки (SG7c; контекст-меню тайла).
    /// Не пост-граф — отказ с сообщением.
    pub fn add_post_graph(&mut self, world: &mut World, rel: &str) {
        if world.playing || self.sequence_editor.preview {
            self.add_toast(
                crate::toast::Kind::Warn,
                "Остановите Play или предпросмотр перед правкой стека",
            );
            return;
        }
        if !rel.ends_with(".gsg") && !rel.ends_with(".wgsl") {
            self.add_toast(
                crate::toast::Kind::Warn,
                "Выберите Post Graph (.gsg) или Post shader (.wgsl)",
            );
            return;
        }
        let limit = graphon_render::resources::MAX_POST_STACK_ENTRIES;
        if world.post_graph_uids.len() >= limit {
            self.add_toast(
                crate::toast::Kind::Warn,
                format!("Пост-цепочка заполнена: максимум {limit} графов"),
            );
            return;
        }
        match world.load_shader_any(rel) {
            Ok(uid) => {
                let kind = world.shader_kind_of(uid);
                if kind == Some(graphon_render::SgKind::Post) {
                    if world.post_graph_uids.contains(&uid) {
                        self.add_toast(
                            crate::toast::Kind::Warn,
                            "Этот материал уже в глобальном стеке сцены",
                        );
                        return;
                    }
                    let mut after = world.post_graph_uids.clone();
                    after.push(uid);
                    self.push_post(world, after);
                    log::info!("«{rel}» добавлен в пост-цепочку");
                } else {
                    self.add_toast(
                        crate::toast::Kind::Warn,
                        format!("«{rel}»: нужен шейдер класса Post"),
                    );
                }
            }
            Err(e) => self.add_toast(crate::toast::Kind::Error, e),
        }
    }

    /// Добавить .gsg в конец стека compute-графов (SG15; контекст-меню
    /// тайла). Не compute-граф — отказ с сообщением.
    pub fn add_compute_graph(&mut self, world: &mut World, rel: &str) {
        use graphon_render::resources::MAX_SG_COMPUTE_STACK;
        match world.load_shader_graph(rel) {
            Ok(uid) => {
                let kind = world.shader_graphs.get(&uid).map(|g| g.kind);
                if kind == Some(graphon_render::SgKind::Compute) {
                    if world.compute_graph_uids.contains(&uid) {
                        log::info!("«{rel}» уже в стеке compute");
                        return;
                    }
                    if world.compute_graph_uids.len() >= MAX_SG_COMPUTE_STACK {
                        log::info!("стек compute полон ({MAX_SG_COMPUTE_STACK})");
                        return;
                    }
                    let mut after = world.compute_graph_uids.clone();
                    after.push(uid);
                    self.push_compute_stack(world, after);
                    log::info!("«{rel}» добавлен в стек compute");
                } else {
                    log::info!("«{rel}» — не compute-граф ({kind:?}): нужен класс Compute");
                }
            }
            Err(e) => log::warn!("{e}"),
        }
    }

    /// Единая точка правки сущности (этап 14b): обычные уходят в прежние
    /// Edit/Light/Emitter, сущности префаб-инстанса — в PatchEdit со
    /// свежим диффом против шаблона (иначе Ctrl+S, пишущий патчи, потерял
    /// бы правку). Непрерывные цепочки ползунков сливаются в обоих случаях.
    pub(crate) fn push_entity_edit(
        &mut self,
        world: &mut World,
        slot: EntitySlot,
        before: EntityValue,
        after: EntityValue,
    ) {
        let Some(link) = world.link_of(before.id()) else {
            match (slot, before, after) {
                (EntitySlot::Object(i), EntityValue::Object(b), EntityValue::Object(a)) => {
                    self.push_edit(i, b, a);
                }
                (EntitySlot::Light(i), EntityValue::Light(b), EntityValue::Light(a)) => {
                    self.push_light(i, b, a);
                }
                (EntitySlot::Emitter(i), EntityValue::Emitter(b), EntityValue::Emitter(a)) => {
                    self.push_emitter(i, b, a);
                }
                (
                    EntitySlot::Particles(i),
                    EntityValue::Particles(b),
                    EntityValue::Particles(a),
                ) => {
                    self.push_particles(i, b, a);
                }
                (EntitySlot::Decal(i), EntityValue::Decal(b), EntityValue::Decal(a)) => {
                    self.push_decal(i, b, a);
                }
                (EntitySlot::Group(i), EntityValue::Group(b), EntityValue::Group(a)) => {
                    self.push(Command::Group {
                        idx: i,
                        before: b,
                        after: a,
                    });
                }
                (EntitySlot::Camera(i), EntityValue::Camera(b), EntityValue::Camera(a)) => {
                    self.push_camera(i, b, a);
                }
                (
                    EntitySlot::PostVolume(_),
                    EntityValue::PostVolume(b),
                    EntityValue::PostVolume(a),
                ) => {
                    self.push_post_volume(b, a, None);
                }
                (
                    EntitySlot::FogVolume(i),
                    EntityValue::FogVolume(b),
                    EntityValue::FogVolume(a),
                ) => {
                    self.push_fog_volume(i, b, a);
                }
                (
                    EntitySlot::ReflectionProbe(i),
                    EntityValue::ReflectionProbe(b),
                    EntityValue::ReflectionProbe(a),
                ) => {
                    self.push_reflection_probe(i, b, a);
                }
                _ => log::warn!("push_entity_edit: слот и значение разных типов"),
            }
            return;
        };
        let Some(instance) = world.instance_index(link.instance_id) else {
            log::warn!("push_entity_edit: инстанс {} не найден", link.instance_id);
            return;
        };
        let diffs = world.entity_template_diff(link, &after);
        let patches_before = world.prefab_instances[instance].patches.clone();
        let mut patches_after = patches_before.clone();
        let base=&world.prefab_instances[instance].template;
        if base.node_kind(link.template_id).is_some() {
            // Fields not understood by this editor must survive a change to an unrelated component.
            patches_after.retain(|p| !matches!(p, GesPatch::Set{node,prop,..} if *node==link.template_id
                && (base.prefab_field(*node,prop).is_some() || diffs.iter().any(|(key,_)|key==prop))));
            patches_after.extend(diffs.into_iter().map(|(prop,value)|GesPatch::Set{node:link.template_id,prop,value}));
        } else {
            crate::scene::upsert_set_patches(&mut patches_after, link.template_id, diffs);
        }
        // Живые патчи обновляются СРАЗУ (Ctrl+S пишет их), команда — для undo.
        if let Some(inst) = world.prefab_instances.get_mut(instance) {
            inst.patches = patches_after.clone();
        }
        if let Some(Command::PatchEdit {
            slot: last_slot,
            after: last_after,
            patches_after: last_patches,
            ..
        }) = self.undo.last_mut()
        {
            if *last_slot == slot {
                *last_after = after;
                *last_patches = patches_after;
                return;
            }
        }
        self.push(Command::PatchEdit {
            slot,
            before,
            after,
            instance,
            patches_before,
            patches_after,
        });
    }

    /// Пачка правок мультиселекта одним шагом истории (PM5): каждая правка
    /// идёт через обычный push_entity_edit (коалесинг и живые патчи
    /// префабов живут там), затем новые команды дрейфуются в один Batch —
    /// как у мульти-драга гизмо (25c). Непрерывный драг поля (последняя
    /// история — Batch из тех же слотов, по правилу «тот же индекс», как
    /// у односущностных push_*) правит «стало» на месте — пачка не плодится
    /// за каждый кадр драга.
    pub(crate) fn push_multi_edit(
        &mut self,
        world: &mut World,
        edits: &[(EntitySlot, EntityValue, EntityValue)],
    ) {
        if edits.is_empty() {
            return;
        }
        if let Some(Command::Batch { cmds }) = self.undo.last_mut() {
            if cmds.len() == edits.len()
                && cmds
                    .iter()
                    .zip(edits.iter())
                    .all(|(c, (slot, _, _))| batch_command_slot(c) == Some(*slot))
            {
                for (c, (_, _, after)) in cmds.iter_mut().zip(edits.iter()) {
                    batch_replace_after(c, after.clone());
                }
                return;
            }
        }
        let hist = self.undo.len();
        for (slot, before, after) in edits {
            self.push_entity_edit(world, *slot, before.clone(), after.clone());
        }
        let pushed = self.undo.len() - hist;
        if pushed > 1 {
            let cmds: Vec<Command> = self.undo.drain(hist..).collect();
            self.push(Command::Batch { cmds });
        }
    }

    /// То же + порядок детей (v2): жест дропа «над/под строкой» при смене
    /// родителя ест одной undo-записью — пачка правок оборачивается в Batch
    /// вместе с ChildOrder (undo разворачивает в обратном порядке).
    pub(crate) fn push_multi_edit_with_order(
        &mut self,
        world: &mut World,
        edits: &[(EntitySlot, EntityValue, EntityValue)],
        order: Command,
    ) {
        if edits.is_empty() {
            self.push(order);
            return;
        }
        self.push_multi_edit(world, edits);
        let last = self.undo.pop();
        match last {
            Some(cmd) => self.push(Command::Batch {
                cmds: vec![cmd, order],
            }),
            None => self.push(order),
        }
    }

    // A field belongs to its scene even if the user switches the active tab
    // before undoing a stroke. Saving had cleared that scene's dirty flag.
    fn dirty_scatter_command(&mut self, world: &World, cmd: &Command) {
        let key = match cmd {
            Command::GrassStroke { idx, .. }
            | Command::ScatterStroke { idx, .. }
            | Command::ScatterFill { idx, .. }
            | Command::ScatterModify { idx, .. }
            | Command::ScatterProceduralTiles { idx, .. } => *idx,
            Command::Batch { cmds } => {
                for cmd in cmds {
                    self.dirty_scatter_command(world, cmd);
                }
                return;
            }
            _ => return,
        };
        if let Some(id) = world.scatter_carrier(key).map(|o| o.id) {
            if let Some(scene) = self.scenes.iter_mut().find(|s| s.entity_ids.contains(&id)) {
                scene.dirty = true;
            }
        }
    }

    /// Never apply a scene-local post edit to a different world stack on Undo or Redo.
    fn post_history_blocked(&self, world: &World, cmd: &Command) -> bool {
        if let Command::FogVolume { owner, before, .. } = cmd {
            return !self.can_switch_active_scene(world)
                || self.scene_of_entity(before.id).is_some_and(|o| o != *owner)
                || !world.fog_volume_nodes.iter().any(|v| v.id == before.id);
        }
        if let Command::PostVolume { owner, before, .. } = cmd {
            return !self.can_switch_active_scene(world)
                || self.scene_of_entity(before.id).is_some_and(|o| o != *owner)
                || !world.post_volumes.iter().any(|v| v.id == before.id);
        }
        if let Command::CameraPostStack { owner, camera, .. } = cmd {
            return !self.can_switch_active_scene(world)
                || self.scene_of_entity(*camera) != Some(*owner)
                || !world.cameras.iter().any(|c| c.id == *camera);
        }
        any_post_owner(cmd, &|owner| {
            owner != self.active_scene() || !self.can_switch_active_scene(world)
        })
    }

    /// Отмена последней команды.
    pub fn undo(&mut self, world: &mut World) {
        if self
            .undo
            .last()
            .is_some_and(|c| self.post_history_blocked(world, c))
        {
            self.add_toast(
                crate::toast::Kind::Warn,
                "Остановите предпросмотр или Play и выберите сцену, в которой менялись настройки.",
            );
            return;
        }
        if let Some(Command::Sequence { rel, .. }) = self.undo.last() {
            if world.sequence_record_take_for(rel).is_some() {
                self.add_toast(
                    crate::toast::Kind::Warn,
                    "Undo последовательности недоступно во время записи: сначала нажмите «■ Стоп»",
                );
                return;
            }
        }
        let Some(cmd) = self.undo.pop() else {
            log::info!("undo: история пуста");
            return;
        };
        match apply_command(world, &cmd, true) {
            Ok(()) => {
                if let Some(refs) = restored_post_refs(&cmd, true) {
                    self.active_scene_mut().set_post_refs(world, refs);
                }
                if let Command::CameraPostStack { owner, .. }
                | Command::PostVolume { owner, .. }
                | Command::FogVolume { owner, .. } = &cmd
                {
                    if let Some(i) = self.scene_index(*owner) {
                        self.scenes[i].dirty = true;
                    }
                }
                self.dirty_scatter_command(world, &cmd);
                if any_post_owner(&cmd, &|_| true) {
                    self.mark_dirty();
                }
                match &cmd {
                    Command::UiDocument { rel, before, .. } => {
                        // Мультидок дизайнера (2v хвост): активная вкладка
                        // пересобирается из текста команды; неактивная — в стэше.
                        self.refresh_ui_doc_panel(rel, before);
                    }
                    Command::ShaderGraph { rel, before, .. }
                    | Command::ShaderGraphDraft { rel, before, .. } => {
                        self.refresh_shader_graph_panel(rel, before);
                    }
                    Command::Sequence { rel, before, .. } => {
                        self.refresh_sequence_draft(rel, before);
                    }
                    _ => {}
                }
                self.redo.push(cmd);
                self.sync_selection(world);
                log::info!(
                    "undo ({} назад, {} вперёд)",
                    self.undo.len(),
                    self.redo.len()
                );
            }
            Err(e) => {
                if matches!(cmd, Command::PrefabApply(_)) {
                    self.undo.push(cmd);
                }
                log::warn!("undo: {e}");
                self.add_toast(crate::toast::Kind::Error, format!("Undo не удался: {e}"));
            }
        }
    }

    /// Повтор отменённой команды.
    pub fn redo(&mut self, world: &mut World) {
        if self
            .redo
            .last()
            .is_some_and(|c| self.post_history_blocked(world, c))
        {
            self.add_toast(
                crate::toast::Kind::Warn,
                "Остановите предпросмотр или Play и выберите сцену, в которой менялись настройки.",
            );
            return;
        }
        if let Some(Command::Sequence { rel, .. }) = self.redo.last() {
            if world.sequence_record_take_for(rel).is_some() {
                self.add_toast(
                    crate::toast::Kind::Warn,
                    "Redo последовательности недоступно во время записи: сначала нажмите «■ Стоп»",
                );
                return;
            }
        }
        let Some(cmd) = self.redo.pop() else {
            log::info!("redo: нечего возвращать");
            return;
        };
        match apply_command(world, &cmd, false) {
            Ok(()) => {
                if let Some(refs) = restored_post_refs(&cmd, false) {
                    self.active_scene_mut().set_post_refs(world, refs);
                }
                if let Command::CameraPostStack { owner, .. }
                | Command::PostVolume { owner, .. }
                | Command::FogVolume { owner, .. } = &cmd
                {
                    if let Some(i) = self.scene_index(*owner) {
                        self.scenes[i].dirty = true;
                    }
                }
                self.dirty_scatter_command(world, &cmd);
                if any_post_owner(&cmd, &|_| true) {
                    self.mark_dirty();
                }
                match &cmd {
                    Command::UiDocument { rel, after, .. } => {
                        self.refresh_ui_doc_panel(rel, after);
                    }
                    Command::ShaderGraph { rel, after, .. }
                    | Command::ShaderGraphDraft { rel, after, .. } => {
                        self.refresh_shader_graph_panel(rel, after);
                    }
                    Command::Sequence { rel, after, .. } => {
                        self.refresh_sequence_draft(rel, after);
                    }
                    _ => {}
                }
                self.undo.push(cmd);
                self.sync_selection(world);
                log::info!(
                    "redo ({} назад, {} вперёд)",
                    self.undo.len(),
                    self.redo.len()
                );
            }
            Err(e) => {
                if matches!(cmd, Command::PrefabApply(_)) {
                    self.redo.push(cmd);
                }
                log::warn!("redo: {e}");
                self.add_toast(crate::toast::Kind::Error, format!("Redo не удался: {e}"));
            }
        }
    }

    /// Save As / первое сохранение нового документа: история следует за
    /// identity файла, иначе команды старого rel становятся no-op.
    pub(crate) fn remap_ui_document_rel(&mut self, old: &str, new: &str) {
        if old == new {
            return;
        }
        for command in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            if let Command::UiDocument { rel, .. } = command {
                if rel == old {
                    *rel = new.to_string();
                }
            }
        }
    }

    /// Активный Shader Graph перечитывается из снапшота команды: apply_graph
    /// обновляет World, но без этого открытая панель продолжала бы показывать
    /// старый Snarl. Вид подграфа и стек drill-down функций сохраняются.
    fn refresh_shader_graph_panel(&mut self, rel: &str, text: &str) {
        let Ok(graph) = graphon_render::ShaderGraph::from_gsg_str(text) else {
            log::warn!("undo/redo: снапшот шейдер-графа «{rel}» не читается");
            return;
        };
        // Неактивные уровни drill-down тоже должны соответствовать истории:
        // иначе выход/повторный вход вернёт отменённую версию поверх World.
        for frame in &mut self.shader_panel.fn_drill {
            if frame.loaded.as_deref() == Some(rel) {
                frame.graph = graph.clone();
                frame.dirty = true;
            }
        }
        if let Some((cached, dirty, _mtime)) = self.shader_panel.fn_reentry.get_mut(rel) {
            *cached = graph.clone();
            *dirty = true;
        }
        if self.shader_panel.loaded.as_deref() != Some(rel) {
            return;
        }
        let open_subgraph = self.shader_panel.open_subgraph;
        let loaded_mtime = self.shader_panel.loaded_mtime;
        let conflict = self.shader_panel.conflict;
        self.shader_panel.load_from(graph, rel);
        if let Some(subgraph) = open_subgraph {
            self.shader_panel.enter_subgraph(subgraph);
        }
        self.shader_panel.selected.clear();
        self.shader_panel.defaults_edit = None;
        self.shader_panel.separate_undo_step = false;
        self.shader_panel.fn_reentry.remove(rel);
        // Undo/redo меняют только рабочую копию и World, не файл на диске.
        // Точку отсчёта внешних изменений и конфликт нельзя сбрасывать:
        // иначе следующее сохранение молча перезапишет чужую версию.
        self.shader_panel.loaded_mtime = loaded_mtime;
        self.shader_panel.conflict = conflict;
        self.shader_panel.dirty = true;
        self.shader_panel.mat_preview_seq += 1;
    }

    /// Открытый черновик «Последовательности» по rel перечитывается из
    /// снапшота undo/redo-команды: apply_command меняет World, но без этого
    /// панель продолжала бы показывать отменённую версию. `sequence_saved_text`
    /// не трогаем — dirty-маркер обязан отразить расхождение с диском.
    fn refresh_sequence_draft(&mut self, rel: &str, text: &str) {
        if self.sequence_draft_rel.as_deref() != Some(rel) {
            return;
        }
        match crate::sequence::SequenceAsset::from_geseq_str(text) {
            Ok(asset) => {
                self.sequence_editor.sanitize_after_external_edit(&asset);
                self.sequence_draft = Some(asset);
                self.sequence_editor.dirty_text = None;
            }
            Err(e) => {
                log::warn!("undo/redo: снапшот последовательности «{rel}» не читается: {e}")
            }
        }
    }

    /// Вкладка дизайнера UI по rel (активная или в стэше): пересбор
    /// рантайма из текста undo/redo-команды. Открытого документа нет —
    /// мир уже обновлён apply_command, здесь нечего делать.
    fn refresh_ui_doc_panel(&mut self, rel: &str, text: &str) {
        if self.ui_panel.loaded.as_deref() == Some(rel) {
            self.ui_panel.reload_from_text(text);
        } else if let Some(st) = self.ui_stash.get_mut(rel) {
            st.reload_from_text(text);
        }
    }
}

/// Слот обычной правки в команде (для непрерывности пачки мультиселекта,
/// PM5). Структурные/префаб-команды — None: их непрерывность не сворачивается.
fn batch_command_slot(c: &Command) -> Option<EntitySlot> {
    match c {
        Command::Edit { idx, .. } => Some(EntitySlot::Object(*idx)),
        Command::Light { idx, .. } => Some(EntitySlot::Light(*idx)),
        Command::Decal { idx, .. } => Some(EntitySlot::Decal(*idx)),
        Command::Emitter { idx, .. } => Some(EntitySlot::Emitter(*idx)),
        Command::Particles { idx, .. } => Some(EntitySlot::Particles(*idx)),
        Command::Group { idx, .. } => Some(EntitySlot::Group(*idx)),
        Command::Camera { idx, .. } => Some(EntitySlot::Camera(*idx)),
        _ => None,
    }
}

/// Замена «стало» обычной правки (непрерывный драг поля в мультиселекте).
fn batch_replace_after(c: &mut Command, after: EntityValue) {
    match (c, after) {
        (Command::Edit { after: a, .. }, EntityValue::Object(v)) => *a = v,
        (Command::Light { after: a, .. }, EntityValue::Light(v)) => *a = v,
        (Command::Decal { after: a, .. }, EntityValue::Decal(v)) => *a = v,
        (Command::Emitter { after: a, .. }, EntityValue::Emitter(v)) => *a = v,
        (Command::Particles { after: a, .. }, EntityValue::Particles(v)) => *a = v,
        (Command::Group { after: a, .. }, EntityValue::Group(v)) => *a = v,
        (Command::Camera { after: a, .. }, EntityValue::Camera(v)) => *a = v,
        _ => log::warn!("batch_replace_after: команда и значение разных типов"),
    }
}

/// Краткая метка команды для списка истории ленты (ribbon.rs): без обращений
/// к миру — индексы в подписях не разыменовываем (мир мог уехать).
pub(crate) fn describe_command(cmd: &Command) -> String {
    use Command::*;
    match cmd {
        ChildOrder { .. } => "Порядок детей иерархии".into(),
        Edit { .. } => "Правка объекта".into(),
        Light { .. } => "Правка света".into(),
        LightAdd { .. } => "Спавн света".into(),
        LightDelete { .. } => "Удаление света".into(),
        Decal { .. } => "Правка декали".into(),
        DecalAdd { .. } => "Спавн декали".into(),
        DecalDelete { .. } => "Удаление декали".into(),
        Batch { cmds } => format!("Пачка правок ({} команд)", cmds.len()),
        FogControls { .. } => "Настройки тумана".into(),
        Weather { .. } => "Динамическая погода".into(),
        TimeOfDay { .. } => "Время суток и астрономия".into(),
        SkyMode { .. } => "Источник неба".into(),
        CloudThicknessMap { .. } => "Карта толщины облаков".into(),
        Atmosphere { .. } => "Атмосфера".into(),
        Sun { .. } => "Правка солнца".into(),
        Ambient { .. } => "Правка ambient".into(),
        Emitter { .. } => "Правка эмиттера".into(),
        EmitterAdd { .. } => "Спавн эмиттера".into(),
        EmitterDelete { .. } => "Удаление эмиттера".into(),
        ShaderAssign { .. } => "Шейдер объекту".into(),
        SurfaceAssign { .. } => "Материал поверхности".into(),
        MaterialAssign { .. } => "Материал-ассет объекту".into(),
        BehaviorAssign { .. } => "Скрипт сущности".into(),
        ShaderGraph { .. } => "Правка шейдер-графа".into(),
        ShaderGraphDraft { label, .. } => (*label).into(),
        MaterialAsset { .. } => "Правка материала .gmat".into(),
        Sequence { .. } => "Правка последовательности".into(),
        BehaviorGraph { .. } => "Правка визуального скрипта".into(),
        UiDocument { .. } => "Правка интерфейса".into(),
        Particles { .. } => "Правка частиц".into(),
        ParticlesAdd { .. } => "Спавн частиц".into(),
        ParticlesDelete { .. } => "Удаление частиц".into(),
        Group { .. } => "Правка пустышки".into(),
        GroupAdd { .. } => "Спавн пустышки".into(),
        DeformableEdit { .. } => "Деформируемая физика".into(),
        GroupDelete { .. } => "Удаление пустышки".into(),
        Camera { .. } => "Правка камеры".into(),
        CameraAdd { .. } => "Спавн камеры".into(),
        CameraDelete { .. } => "Удаление камеры".into(),
        PostVolume { .. } => "Правка пост-вольюма".into(),
        PostVolumeAdd { .. } => "Спавн пост-вольюма".into(),
        PostVolumeDelete { .. } => "Удаление пост-вольюма".into(),
        FogVolume { .. } => "Правка туманного объёма".into(),
        FogVolumeAdd { .. } => "Спавн туманного объёма".into(),
        FogVolumeDelete { .. } => "Удаление туманного объёма".into(),
        ReflectionProbe { .. } => "Правка reflection-пробы".into(),
        ReflectionProbeAdd { .. } => "Спавн reflection-пробы".into(),
        ReflectionProbeDelete { .. } => "Удаление reflection-пробы".into(),
        AudioSettings { .. } => "Звук: глобальные настройки".into(),
        Ssao { .. } => "Правка SSAO".into(),
        Shadows { .. } => "Правка теней".into(),
        Dithering { .. } => "Правка Dithering".into(),
        Sao { .. } => "Правка SAO".into(),
        Occlusion { .. } => "Правка окклюзии".into(),
        PlanarMaterialBinding { .. } => "Плоскость отражения материала".into(),
        ProbeVolume { .. } => "Правка объёма проб".into(),
        CustomParams { .. } => "Кастомные параметры проекта".into(),
        CameraPostStack { .. } => "Пост-материалы камеры".into(),
        PostStack { .. } => "Пост-цепочка".into(),
        AdvancedPost { .. } => "Параметры пост-обработки".into(),
        PostOrder { .. } => "Порядок HDR-эффектов".into(),
        ComputeStack { .. } => "Compute-стек сцены".into(),
        PostParams { .. } => "Параметры пост-графа".into(),
        Add { .. } => "Спавн объекта".into(),
        Delete { .. } => "Удаление объекта".into(),
        PatchEdit { .. } => "Правка ноды префаба".into(),
        PrefabAudio(_) => "Источник звука префаба".into(),
        PrefabStructural { .. } => "Структура префабов".into(),
        PrefabApply(_) => "Применить изменения к префабу".into(),
        PaintStroke { .. } => "Мазок кисти".into(),
        GrassStroke { paint: true, .. } => "Расселение: посадка".into(),
        GrassStroke { paint: false, .. } => "Расселение: вырывание".into(),
        ScatterStroke { paint: true, .. } => "Расселение: посадка слоя".into(),
        ScatterStroke { paint: false, .. } => "Расселение: вырывание слоя".into(),
        ScatterFill { .. } => "Расселение: заливка слоя".into(),
        ScatterProceduralTiles { .. } => "Расселение: GPU-тайлы".into(),
        ScatterModify { .. } => "Расселение: правка точек".into(),
        AnimRig { .. } => "Риг: ограничения и IK".into(),
        AnimClip { .. } => "Правка клипа анимации".into(),
        AnimClipAdd { .. } => "Новый клип анимации".into(),
        AnimClipRemove { .. } => "Удаление клипа анимации".into(),
    }
}

#[cfg(test)]
mod dithering_undo_tests {
    use super::*;

    #[test]
    fn dithering_undo_is_independent_of_shadow_undo() {
        let mut world = World::new();
        let mut session = crate::editor::test_session();
        let before = world.shadows;
        world.shadows.dithering.complementary_alpha = true;
        world.shadows.dithering.camera_two_frame = true;
        let dithering = world.shadows.dithering;
        session.push_dithering(before.dithering, dithering);
        let before_shadow = world.shadows;
        world.shadows.denoiser.enabled = true;
        world.shadows.denoiser.apply_quality(3);
        let after_shadow = world.shadows;
        session.push_shadow(before_shadow, after_shadow);
        session.undo(&mut world);
        assert_eq!(world.shadows.dithering, dithering);
        assert_eq!(world.shadows.denoiser, before.denoiser);
        session.undo(&mut world);
        assert_eq!(world.shadows, before);
        session.redo(&mut world);
        assert_eq!(world.shadows.dithering, dithering);
        assert_eq!(world.shadows.denoiser, before.denoiser);
        session.redo(&mut world);
        assert_eq!(world.shadows, after_shadow);
    }
}
