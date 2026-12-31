//! Сохранения рантайма (Э1 сейв-системы): формат `.gesave`.
//!
//! Сейв — это полный снимок контента мира в проверенном формате .ges
//! (переиспользуется round-trip `SceneData::from_world` → `to_ges_string`,
//! включая сущности, заспавненные за сессию Play) плюс секции рантайма.
//! Загрузка готовит отдельный мир с контентом и рантаймами перед заменой.
//! Редакторский снимок Play сохраняется для Stop.

use super::*;

/// Версия формата `.gesave`. Старые сейвы с версией выше — отказ чтением.
pub const GESAVE_VERSION: u32 = 2;

/// Файл сохранения (`.gesave`, YAML).
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct SaveFile {
    pub version: u32,
    /// Имя слота — человекочитаемая метка (показывается в списке сейвов).
    pub name: String,
    /// Путь активной сцены для определения UID. Контент берётся из ges.
    pub scene: String,
    /// Активные loose-моды на момент сейва (диагностика; загрузку не
    /// блокирует). Старые сейвы без поля читаются как пустой список.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mods: Vec<crate::mods::ModStamp>,
    /// Полный контент мира в формате .ges на момент сейва.
    pub ges: String,
    /// Рантайм-секции (время/камера Play; Э2/Э3 добавят графы/физику).
    pub runtime: RuntimeSave,
}

/// Слот сейва с датой — для списков (нода «Перечислить сейвы», меню LOAD).
pub struct SaveSlotInfo {
    /// Имя файла без «.gesave» — адресует параметр/пин ноды «Загрузить игру».
    pub slot: String,
    /// mtime файла в локальной зоне («ГГГГ-ММ-ДД ЧЧ:ММ», format_unix_local);
    /// в файле `.gesave` поля даты нет — только mtime.
    pub date: String,
}

/// Рантайм-состояние, не покрываемое .ges.
#[derive(serde::Serialize, serde::Deserialize, Debug, Default)]
pub struct RuntimeSave {
    #[serde(
        default,
        rename = "simulation",
        alias = "alife",
        skip_serializing_if = "Option::is_none"
    )]
    pub alife: Option<super::alife::AlifeSave>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_of_day: Option<super::time_of_day::clock::TimeState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weather: Option<super::weather::WeatherRuntime>,
    #[serde(default)]
    pub play_time_s: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub play_cam: Option<PlayCameraSave>,
    /// Глобальный темп кроссфейдов .geam (нода «Машина: темп фейдов»);
    /// replace_with_scene сбрасывает его в 1.0.
    #[serde(
        default = "default_fade_scale",
        skip_serializing_if = "fade_is_default"
    )]
    pub machine_fade_scale: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) mechanism_sequences: Vec<super::sequence::MechanismSequencePlayback>,
    /// Рантаймы визуальных скриптов Play (переменные, Delay, локальные
    /// состояния нод). Пусто вне Play.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bg: Vec<BgInstanceSave>,
    /// Тела физики Play: позы + скорости (Э3). Пусто вне Play.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub physics: Vec<PhysicsBodySave>,
    /// Куклы рэгдоллов: active/blend + костные позы (Э3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ragdolls: Vec<RagdollSave>,
    /// Часы эмиссии партикл-систем (живые частицы не сохраняются, Э3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub particles: Vec<crate::particles::ParticleSystemSave>,
    /// Плейбек аниматоров: стек клипов контроллера, NLA, машина (Э3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub animators: Vec<AnimatorSave>,
    /// Мутированный мега-документ UI (YAML): правки ui-set-*/ввода.
    /// None — UI отсутствует или не мутировался осмысленно.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph_cursor_capture: Option<bool>,
    /// Typed ViewModel state and observable collection identities; independent
    /// of the rendered UI document. Older .gesave files default to empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ui_view_models: Vec<graphon_ui::UiVmOwnerSnapshot>,
    /// Групповой blackboard отрядов Play (тег, ключ, значение).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bg_group_vars: Vec<BgGroupVarSave>,
    /// Заявки слотов вокруг целей: expires — абсолютное игровое время,
    /// поэтому восстанавливаются после play_time_s.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bg_slots: Vec<BgSlotSave>,
}

/// Групповая переменная отряда в сейве (ключ — пара тег/ключ).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
pub struct BgGroupVarSave {
    pub tag: String,
    pub key: String,
    pub value: BgValueSave,
}

/// Значение групповой переменной с явным типом: `BgValue` в YAML untagged,
/// и Entity-ссылка (число) иначе прочиталась бы как F32.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BgValueSave {
    F32 { value: f32 },
    Bool { value: bool },
    Vec3 { value: [f32; 3] },
    Entity { value: u64 },
    Str { value: String },
}

impl From<&crate::behavior_graph::BgValue> for BgValueSave {
    fn from(v: &crate::behavior_graph::BgValue) -> Self {
        use crate::behavior_graph::BgValue::*;
        match v {
            F32(v) => BgValueSave::F32 { value: *v },
            Bool(v) => BgValueSave::Bool { value: *v },
            Vec3(v) => BgValueSave::Vec3 { value: *v },
            Entity(v) => BgValueSave::Entity { value: *v },
            Str(v) => BgValueSave::Str { value: v.clone() },
        }
    }
}

impl From<BgValueSave> for crate::behavior_graph::BgValue {
    fn from(v: BgValueSave) -> Self {
        use crate::behavior_graph::BgValue;
        match v {
            BgValueSave::F32 { value } => BgValue::F32(value),
            BgValueSave::Bool { value } => BgValue::Bool(value),
            BgValueSave::Vec3 { value } => BgValue::Vec3(value),
            BgValueSave::Entity { value } => BgValue::Entity(value),
            BgValueSave::Str { value } => BgValue::Str(value),
        }
    }
}

/// Заявки слотов вокруг одной цели (target → claims).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
pub struct BgSlotSave {
    pub target: u64,
    pub claims: Vec<graphon_behavior::BgSlotClaim>,
}

fn default_fade_scale() -> f32 {
    1.0
}

fn fade_is_default(v: &f32) -> bool {
    (v - 1.0).abs() < 1e-6
}

fn is_zero_component_id(id:&u64)->bool{*id==0}

/// Рантайм одного назначенного графа (сущность × uid .geb).
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct BgInstanceSave {
    #[serde(default,skip_serializing_if="is_zero_component_id")]
    pub component_id:u64,
    pub entity: u64,
    pub graph_uid: u64,
    pub rt: crate::behavior_graph::BgRuntimeSave,
}

/// Путь слота сейва: `saves/<слот>.gesave` под CWD — плеер (chdir в data/)
/// пишет в `<exe>/data/saves/`, редактор — в корень проекта. Имя чистится
/// от символов пути (слеши и прочее → '_', длина ≤ 64); пустое — quicksave.
pub(crate) fn save_slot_path(slot: &str) -> std::path::PathBuf {
    let clean: String = slot
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    let clean = clean.trim();
    let name = if clean.is_empty() { "quicksave" } else { clean };
    std::path::Path::new("saves").join(format!("{name}.gesave"))
}

/// DTO [`PlayCamera`] (Vec3 → массив, формат сейва не тянет glam).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct PlayCameraSave {
    pub pos: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    /// Крен (радианы); старые сейвы без поля читаются с 0.
    #[serde(default, skip_serializing_if = "roll_is_zero")]
    pub roll: f32,
}

fn roll_is_zero(v: &f32) -> bool {
    *v == 0.0
}

impl From<PlayCamera> for PlayCameraSave {
    fn from(c: PlayCamera) -> Self {
        Self {
            pos: [c.pos.x, c.pos.y, c.pos.z],
            yaw: c.yaw,
            pitch: c.pitch,
            roll: c.roll,
        }
    }
}

impl From<PlayCameraSave> for PlayCamera {
    fn from(c: PlayCameraSave) -> Self {
        Self {
            pos: vec3(c.pos[0], c.pos[1], c.pos[2]),
            yaw: c.yaw,
            pitch: c.pitch,
            roll: c.roll,
        }
    }
}

// ─── Э3: физика ─────────────────────────────────────────────────────────────

/// Тело физики Play: матрица (16 f32, колонки — teleport_body разбирает сам)
/// и скорости. id — сущность-владелец (рэгдолл-кости — bone_body_id).
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct PhysicsBodySave {
    pub entity: u64,
    pub transform: [f32; 16],
    pub lin: [f32; 3],
    pub ang: [f32; 3],
}

/// Локальная поза кости куклы (t/r/s — как LocalTransform, r — кватернион).
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct BonePoseSave {
    pub t: [f32; 3],
    pub r: [f32; 4],
    pub s: [f32; 3],
}

/// Кукла рэгдолла: флаги + костные позы (последние written extract'ом).
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct RagdollSave {
    pub entity: u64,
    pub active: bool,
    pub blend: f32,
    pub pose: Vec<BonePoseSave>,
}

// ─── Э3: аниматоры ──────────────────────────────────────────────────────────

/// Играющий клип одного слоя контроллера (стек продолжается с времени).
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct ActiveClipSave {
    pub clip: usize,
    pub time: f32,
    pub speed: f32,
    pub looping: bool,
    pub weight: f32,
}

/// Оверрайд ИК-стрипа NLA (цель — serde-тип ассета .genla).
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct NlaIkSave {
    pub strip: String,
    pub target: graphon_render::nla::NlaIkTarget,
    pub weight: f32,
    pub active: bool,
}

/// Захваченный пин ИК-стрипа NLA.
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct NlaPinSave {
    pub strip: String,
    pub point: [f32; 3],
}

/// Плейбек NLA-композиции.
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct NlaSave {
    pub asset: u64,
    pub time: f32,
    pub playing: bool,
    pub speed: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ik: Vec<NlaIkSave>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<NlaPinSave>,
}

/// Плейбек анимационной машины: состояние графа + параметры + книжки
/// «уже отработало» (иначе переходы/маркеры сработали бы повторно).
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct MachineSave {
    pub asset: u64,
    pub current: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    pub params: std::collections::BTreeMap<String, crate::anim_machine::MachineParamValue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auto_fired: Vec<usize>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub exit_seen: std::collections::BTreeMap<String, f32>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub marker_seen: std::collections::BTreeMap<usize, f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child: Option<Box<MachineSave>>,
}

fn exit_seen_to_save(
    source: &std::collections::BTreeMap<super::AnimSource, f32>,
) -> std::collections::BTreeMap<String, f32> {
    source
        .iter()
        .map(|(source, phase)| {
            let key = match source {
                super::AnimSource::Clip(i) => format!("clip:{i}"),
                super::AnimSource::Space(i) => format!("space:{i}"),
            };
            (key, *phase)
        })
        .collect()
}

fn exit_seen_from_save(
    source: &std::collections::BTreeMap<String, f32>,
) -> std::collections::BTreeMap<super::AnimSource, f32> {
    source
        .iter()
        .filter_map(|(key, phase)| {
            let (kind, index) = key.split_once(':')?;
            let index = index.parse().ok()?;
            let source = match kind {
                "clip" => super::AnimSource::Clip(index),
                "space" => super::AnimSource::Space(index),
                _ => return None,
            };
            Some((source, *phase))
        })
        .collect()
}

fn machine_to_save(m: &super::MachinePlayback) -> MachineSave {
    MachineSave {
        asset: m.asset,
        current: m.current.clone(),
        previous: m.previous.clone(),
        params: m.params.clone(),
        auto_fired: m.auto_fired.clone(),
        exit_seen: exit_seen_to_save(&m.exit_seen),
        marker_seen: m.marker_seen.clone(),
        child: m.child.as_deref().map(machine_to_save).map(Box::new),
    }
}

fn machine_from_save(m: &MachineSave) -> super::MachinePlayback {
    let mut pb = super::MachinePlayback::new(m.asset);
    pb.current = m.current.clone();
    pb.previous = m.previous.clone();
    pb.params = m.params.clone();
    pb.auto_fired = m.auto_fired.clone();
    pb.exit_seen = exit_seen_from_save(&m.exit_seen);
    pb.marker_seen = m.marker_seen.clone();
    pb.child = m.child.as_deref().map(machine_from_save).map(Box::new);
    pb
}

/// Аниматор сущности: слои контроллера (индекс = индекс слоя) + NLA +
/// машина. Animators без контента (пустой стек, нет nla/machine) не пишутся.
#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub struct AnimatorSave {
    pub entity: u64,
    pub layers: Vec<Vec<ActiveClipSave>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nla: Option<NlaSave>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<MachineSave>,
}

fn stamp_list(stamps: &[crate::mods::ModStamp]) -> String {
    if stamps.is_empty() {
        "—".into()
    } else {
        stamps
            .iter()
            .map(|s| format!("{} {}", s.id, s.version))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

impl SaveFile {
    /// Validate basic runtime invariants before any destructive world swap.
    /// The caller may construct SaveFile directly, bypassing YAML parsing.
    fn validate_runtime_header(&self) -> Result<(), String> {
        let runtime = &self.runtime;
        let invalid_camera = runtime.play_cam.as_ref().is_some_and(|camera| {
            !camera.pos.iter().all(|v| v.is_finite())
                || !camera.yaw.is_finite()
                || !camera.pitch.is_finite()
                || !camera.roll.is_finite()
        });
        if runtime.weather.is_some_and(|w| !w.valid()) {
            return Err("Некорректная погода в сейве".into());
        }
        if runtime
            .time_of_day
            .as_ref()
            .is_some_and(|clock| !clock.is_valid())
        {
            return Err("некорректные часы в сейве".into());
        }
        if !runtime.play_time_s.is_finite()
            || runtime.play_time_s < 0.
            || !runtime.machine_fade_scale.is_finite()
            || runtime.machine_fade_scale < 0.
            || invalid_camera
        {
            return Err("некорректное время, скорость перехода или камера сейва".into());
        }
        // Callers can construct SaveFile directly. Reject malformed late-applied
        // runtime sections before any destructive replacement of the live world.
        let valid_id = |id: u64| id != 0 && id != u64::MAX;
        if let Some(ui) = runtime.ui.as_deref() {
            serde_yaml_ng::from_str::<graphon_ui::UiDocument>(ui)
                .map_err(|e| format!("некорректный UI-документ сейва: {e}"))?;
        }
        if runtime.physics.iter().any(|body| {
            !valid_id(body.entity)
                || !body
                    .transform
                    .iter()
                    .chain(&body.lin)
                    .chain(&body.ang)
                    .all(|v| v.is_finite())
        }) {
            return Err("некорректное физическое тело сейва".into());
        }
        if runtime.ragdolls.iter().any(|ragdoll| {
            !valid_id(ragdoll.entity)
                || !ragdoll.blend.is_finite()
                || !(0.0..=1.0).contains(&ragdoll.blend)
                || ragdoll.pose.iter().any(|pose| {
                    !pose
                        .t
                        .iter()
                        .chain(&pose.r)
                        .chain(&pose.s)
                        .all(|v| v.is_finite())
                })
        }) {
            return Err("некорректная кукла сейва".into());
        }
        if runtime.animators.iter().any(|animator| {
            !valid_id(animator.entity)
                || animator.layers.iter().flatten().any(|clip| {
                    !clip.time.is_finite() || !clip.speed.is_finite() || !clip.weight.is_finite()
                })
        }) {
            return Err("некорректный аниматор сейва".into());
        }
        if runtime.particles.iter().any(|particle| {
            !valid_id(particle.node)
                || !particle.time.is_finite()
                || particle.time < 0.0
                || !particle.spawn_acc.is_finite()
                || particle.spawn_acc < 0.0
        }) {
            return Err("некорректное состояние частиц сейва".into());
        }
        if runtime.bg_slots.iter().any(|slot| {
            !valid_id(slot.target)
                || slot
                    .claims
                    .iter()
                    .any(|claim| !valid_id(claim.claimant) || !claim.expires.is_finite())
        }) {
            return Err("некорректная заявка слота Behavior сейва".into());
        }
        Ok(())
    }

    /// Сериализация в YAML.
    pub fn to_yaml(&self) -> Result<String, String> {
        self.validate_runtime_header()?;
        serde_yaml_ng::to_string(self).map_err(|e| format!("сериализация сейва: {e}"))
    }

    /// Разбор YAML с проверкой версии.
    pub fn from_yaml(src: &str) -> Result<Self, String> {
        let mut f: Self = serde_yaml_ng::from_str(src).map_err(|e| format!("разбор сейва: {e}"))?;
        if f.version > GESAVE_VERSION {
            return Err(format!(
                "сейв версии {} — редактор понимает до {GESAVE_VERSION}",
                f.version
            ));
        }
        if f.runtime
            .alife
            .as_ref()
            .is_some_and(|a| a.schema > 3 || a.logical.schema > 2)
        {
            return Err("unsupported Simulation LOD save schema".into());
        }
        f.validate_runtime_header()?;
        let active = crate::mods::stamps();
        if f.mods != active {
            log::warn!(
                "сейв: набор модов не совпадает с активным (сейв [{}], сейчас [{}]) — загрузка продолжается",
                stamp_list(&f.mods),
                stamp_list(&active)
            );
        }
        f.version = GESAVE_VERSION;
        if let Some(simulation) = &mut f.runtime.alife {
            simulation.schema = 3;
        }
        Ok(f)
    }

    /// Запись в файл (родительский каталог создаётся).
    pub fn save_to_file(&self, path: &std::path::Path) -> Result<(), String> {
        let body = self.to_yaml()?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| format!("создание {parent:?}: {e}"))?;
            }
        }
        use std::io::Write;
        static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let suffix = NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let temp = path.with_extension(format!("gesave.tmp-{}-{suffix}", std::process::id()));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|e| format!("save temp {temp:?}: {e}"))?;
        let write = file
            .write_all(body.as_bytes())
            .and_then(|_| file.sync_all());
        drop(file);
        if let Err(e) = write {
            let _ = std::fs::remove_file(&temp);
            return Err(format!("save sync {temp:?}: {e}"));
        }
        if let Err(e) = std::fs::rename(&temp, path) {
            let _ = std::fs::remove_file(&temp);
            return Err(format!("atomic save replace {path:?}: {e}"));
        }
        Ok(())
    }

    /// Чтение из файла.
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let src = std::fs::read_to_string(path).map_err(|e| format!("чтение {path:?}: {e}"))?;
        Self::from_yaml(&src).map_err(|e| format!("{path:?}: {e}"))
    }
}

impl World {
    /// Снимок текущего состояния в [`SaveFile`]. Работает и в Play, и в
    /// редакторе: контент берётся из пулов как есть (включая мутации Play),
    /// рантаймы скриптов — только в Play (вне его play_bg пуст).
    /// Persist only the regional runtimes, without the global A-Life
    /// checkpoint or unrelated loaded entities.
    pub(super) fn capture_alife_region_runtime(
        &self,
        ids: &std::collections::BTreeSet<u64>,
    ) -> Result<String, String> {
        let reg = crate::behavior_graph::bg_registry();
        let state = RuntimeSave {
            play_time_s: self.play_time_s,
            bg: self
                .play_bg
                .iter()
                .filter(|p| ids.contains(&p.entity))
                .map(|p| BgInstanceSave {
                    component_id: p.component_id,
                    entity: p.entity,
                    graph_uid: p.graph_uid,
                    rt: crate::behavior_graph::save_runtime(
                        &p.rt,
                        &p.plan.graph,
                        &reg,
                        "A-Life dormant region",
                    ),
                })
                .collect(),
            animators: self
                .capture_animators()
                .into_iter()
                .filter(|a| ids.contains(&a.entity))
                .collect(),
            particles: self
                .particle_sim
                .save_states()
                .into_iter()
                .filter(|p| ids.contains(&p.node))
                .collect(),
            ..Default::default()
        };
        serde_yaml_ng::to_string(&state).map_err(|e| format!("region runtime: {e}"))
    }

    pub(super) fn parse_alife_region_runtime(
        text: &str,
        ids: &std::collections::BTreeSet<u64>,
    ) -> Result<RuntimeSave, String> {
        if text.is_empty() {
            return Ok(RuntimeSave::default());
        }
        let state: RuntimeSave =
            serde_yaml_ng::from_str(text).map_err(|e| format!("region runtime: {e}"))?;
        let mut graphs = std::collections::BTreeSet::new();
        let mut animators = std::collections::BTreeSet::new();
        let mut particles = std::collections::BTreeSet::new();
        if !state.play_time_s.is_finite()
            || state.play_time_s < 0.
            || state.alife.is_some()
            || !state.physics.is_empty()
            || !state.ragdolls.is_empty()
            || state.bg.iter().any(|g| {
                !ids.contains(&g.entity)
                    || !graphs.insert((g.entity, g.graph_uid, g.component_id))
                    || g.rt.pending.iter().any(|(due, _)| !due.is_finite())
            })
            || state
                .animators
                .iter()
                .any(|a| !ids.contains(&a.entity) || !animators.insert(a.entity))
            || state.particles.iter().any(|p| {
                !ids.contains(&p.node)
                    || !particles.insert(p.node)
                    || !p.time.is_finite()
                    || !p.spawn_acc.is_finite()
            })
        {
            return Err("invalid regional runtime ownership".into());
        }
        Ok(state)
    }

    pub(super) fn restore_alife_region_runtime(&mut self, mut state: RuntimeSave) {
        for g in &mut state.bg {
            for (due, _) in &mut g.rt.pending {
                *due = self.play_time_s + (*due - state.play_time_s).max(0.);
            }
        }
        let save = SaveFile {
            version: GESAVE_VERSION,
            name: "A-Life dormant region".into(),
            scene: String::new(),
            mods: Vec::new(),
            ges: String::new(),
            runtime: state,
        };
        self.apply_save_bg(&save);
        self.apply_save_anim(&save);
        self.apply_save_particles(&save);
    }

    pub fn capture_save(&self, name: &str) -> Result<SaveFile, String> {
        if self.alife_gameplay_active()
            && self.play_bg.iter().any(|p| p.rt.async_pending_count() != 0)
        {
            return Err(
                "A-Life save requires a safe point: Behavior async tasks are still running".into(),
            );
        }
        let scene = SceneData::from_world(self);
        let ges = scene.to_ges_string(Some(&self.assets))?;
        let reg = crate::behavior_graph::bg_registry();
        let bg = self
            .play_bg
            .iter()
            .map(|p| BgInstanceSave {
                component_id: p.component_id,
                    entity: p.entity,
                graph_uid: p.graph_uid,
                rt: crate::behavior_graph::save_runtime(&p.rt, &p.plan.graph, &reg, name),
            })
            .collect();
        Ok(SaveFile {
            version: GESAVE_VERSION,
            name: name.to_string(),
            scene: self.active_scene_path().to_owned(),
            mods: crate::mods::stamps(),
            ges,
            runtime: RuntimeSave {
                alife: self.alife_capture()?,
                weather: (self.playing
                    && (self.weather_runtime.active() || self.weather.manual.is_some()))
                .then_some(self.weather_runtime),
                time_of_day: self.playing.then(|| self.time_state.clone()),
                play_time_s: self.play_time_s,
                play_cam: Some(
                    self.inspect_session
                        .as_ref()
                        .map_or(self.play_cam, |s| s.original_camera)
                        .into(),
                ),
                machine_fade_scale: self.machine_fade_scale,
                mechanism_sequences: self.mechanism_sequence_plays.clone(),
                bg,
                physics: self.capture_physics(),
                ragdolls: self.capture_ragdolls(),
                particles: self.particle_sim.save_states(),
                animators: self.capture_animators(),
                ui: self.capture_ui()?,
                graph_cursor_capture: self.graph_cursor_capture,
                ui_view_models: self.capture_ui_view_models()?,
                bg_group_vars: self
                    .bg_group_vars
                    .iter()
                    .map(|((tag, key), value)| BgGroupVarSave {
                        tag: tag.clone(),
                        key: key.clone(),
                        value: value.into(),
                    })
                    .collect(),
                bg_slots: {
                    let mut slots: Vec<BgSlotSave> = self
                        .bg_slots
                        .iter()
                        .map(|(target, claims)| BgSlotSave {
                            target: *target,
                            claims: claims.clone(),
                        })
                        .collect();
                    slots.sort_by_key(|s| s.target);
                    slots
                },
            },
        })
    }

    /// Тела физики Play: поза + скорости каждого тела мира (id — сущность,
    /// у кукол — bone_body_id). Вне Play — пусто.
    fn capture_physics(&self) -> Vec<PhysicsBodySave> {
        let Some(phys) = self.play_physics.as_ref() else {
            return Vec::new();
        };
        phys.body_ids()
            .iter()
            .filter_map(|&id| {
                let t = phys.body_transform(id)?;
                let (lin, ang) = phys.body_velocities(id)?;
                Some(PhysicsBodySave {
                    entity: id,
                    transform: t.to_cols_array(),
                    lin: [lin.x, lin.y, lin.z],
                    ang: [ang.x, ang.y, ang.z],
                })
            })
            .collect()
    }

    /// Куклы рэгдоллов: флаги + актуальные костные позы (карта extract'а,
    /// фолбэк — поза самой куклы).
    fn capture_ragdolls(&self) -> Vec<RagdollSave> {
        self.ragdolls
            .iter()
            .filter_map(|(idx, rd)| {
                let entity = self.instances.get(*idx)?.id;
                let pose = self
                    .ragdoll_poses
                    .get(idx)
                    .unwrap_or(&rd.pose)
                    .iter()
                    .map(|p| BonePoseSave {
                        t: p.t.to_array(),
                        r: [p.r.x, p.r.y, p.r.z, p.r.w],
                        s: p.s.to_array(),
                    })
                    .collect();
                Some(RagdollSave {
                    entity,
                    active: rd.active,
                    blend: rd.blend,
                    pose,
                })
            })
            .collect()
    }

    /// Аниматоры: стек клипов по слоям + NLA + машина; аниматоры без
    /// играющего контента не пишутся (статичные сцены не шумят в сейве).
    pub(super) fn capture_animators(&self) -> Vec<AnimatorSave> {
        self.animators
            .iter()
            .filter_map(|a| {
                let entity = self.instances.get(a.instance)?.id;
                let layers: Vec<Vec<ActiveClipSave>> = a
                    .controller
                    .layers()
                    .iter()
                    .map(|l| {
                        l.controller
                            .active_clips()
                            .iter()
                            .map(|c| ActiveClipSave {
                                clip: c.clip,
                                time: c.time,
                                speed: c.speed,
                                looping: c.looping,
                                weight: c.weight,
                            })
                            .collect()
                    })
                    .collect();
                let nla = a.nla.as_ref().map(|n| NlaSave {
                    asset: n.asset,
                    time: n.time,
                    playing: n.playing,
                    speed: n.speed,
                    ik: n
                        .ik_overrides
                        .iter()
                        .map(|(s, o)| NlaIkSave {
                            strip: s.clone(),
                            target: o.target.clone(),
                            weight: o.weight,
                            active: o.active,
                        })
                        .collect(),
                    pins: n
                        .pins
                        .iter()
                        .map(|(s, p)| NlaPinSave {
                            strip: s.clone(),
                            point: p.to_array(),
                        })
                        .collect(),
                });
                let machine = a.machine.as_ref().map(machine_to_save);
                if layers.iter().all(|l| l.is_empty()) && nla.is_none() && machine.is_none() {
                    return None;
                }
                Some(AnimatorSave {
                    entity,
                    layers,
                    nla,
                    machine,
                })
            })
            .collect()
    }

    /// Persist the complete mutated UI document, or reject the save instead
    /// of silently dropping player-visible state when serialization fails.
    fn capture_ui(&self) -> Result<Option<String>, String> {
        let ui = self.ui.borrow();
        let Some(runtime) = ui.as_ref() else {
            return Ok(None);
        };
        serde_yaml_ng::to_string(&runtime.persistent_document())
            .map(Some)
            .map_err(|error| format!("UI document save: {error}"))
    }

    /// Persist committed ViewModel values and flush any same-frame Behavior
    /// collection commands before taking the snapshot.
    fn capture_ui_view_models(&self) -> Result<Vec<graphon_ui::UiVmOwnerSnapshot>, String> {
        let mut ui = self.ui.borrow_mut();
        let Some(runtime) = ui.as_mut() else {
            return Ok(Vec::new());
        };
        for result in runtime.view_models_mut().flush_collection_commands() {
            result.map_err(|error| format!("UI collection save: {error}"))?;
        }
        Ok(runtime.view_models().snapshots())
    }

    /// Снимок + запись в файл (удобство для нод .geb и плеера).
    pub fn save_to_file(&self, path: &std::path::Path, name: &str) -> Result<(), String> {
        self.capture_save(name)?.save_to_file(path)
    }

    /// Путь слота сейва (секция «Сохранения» редактора, плеер) —
    /// `saves/<слот>.gesave` под CWD.
    pub fn save_slot_path(slot: &str) -> std::path::PathBuf {
        save_slot_path(slot)
    }

    /// Список слотов с датами, свежайший первым. Нет каталога saves/ — пусто.
    pub fn list_save_infos() -> Vec<SaveSlotInfo> {
        let Ok(entries) = std::fs::read_dir("saves") else {
            return Vec::new();
        };
        let mut slots: Vec<(std::time::SystemTime, String)> = entries
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let slot = name.strip_suffix(".gesave")?.to_string();
                let mtime = e.metadata().ok()?.modified().ok()?;
                Some((mtime, slot))
            })
            .collect();
        slots.sort_by(|a, b| b.0.cmp(&a.0));
        slots
            .into_iter()
            .map(|(mtime, slot)| SaveSlotInfo {
                slot,
                date: crate::content_browser::mtime_text(Some(mtime)),
            })
            .collect()
    }

    /// Список слотов сейва: имя файла без «.gesave», свежайший первым.
    /// Нет каталога saves/ — пусто.
    pub fn list_save_slots() -> Vec<String> {
        Self::list_save_infos()
            .into_iter()
            .map(|i| i.slot)
            .collect()
    }

    /// Свежайший сейв (по mtime) — «Продолжить» плеера.
    pub fn latest_save() -> Option<std::path::PathBuf> {
        let slot = Self::list_save_slots().into_iter().next()?;
        Some(save_slot_path(&slot))
    }

    /// Удалить слот сейва.
    pub fn delete_save_slot(slot: &str) -> Result<(), String> {
        let path = save_slot_path(slot);
        std::fs::remove_file(&path).map_err(|e| format!("удаление {path:?}: {e}"))
    }

    /// Применение сейва: замена контента + (в Play) пересбор рантайма.
    /// Путь/имя текущей сцены сохраняются: контент сейва самодостаточен, а
    /// в редакторе Stop всё равно откатывает редакторский снимок.
    pub fn apply_save(&mut self, save: &SaveFile) -> Result<(), String> {
        save.validate_runtime_header()?;
        if save.version > GESAVE_VERSION {
            return Err(format!(
                "сейв версии {} — редактор понимает до {GESAVE_VERSION}",
                save.version
            ));
        }
        let scene = SceneData::from_ges_str(&save.ges, &self.assets)
            .map_err(|e| format!("контент сейва: {e}"))?;
        let was_playing = self.playing;
        let mut world = Self::from_scene_in(&scene, &self.assets);
        world.adopt_component_catalog(self);
        world.project = self.project.clone();
        world.project_path = self.project_path.clone();
        world.scene_path = self.scene_path.clone();
        world.scene_name = self.scene_name.clone();
        if was_playing && !save.scene.is_empty() {
            world.play_scene_path = Some(save.scene.clone());
        }
        world.paused = self.paused;
        world.apply_render_prefs(&self.render_prefs());
        if was_playing {
            // The save replaces the simulation, but Stop returns to this editor view.
            world.apply_editor_camera_prefs(&self.editor_camera_prefs());
            world.editor_cam_near = self.editor_cam_near;
            world.editor_cam_far = self.editor_cam_far;
        }
        world.reload_surface_audio();
        let prepared_alife = if let Some(alife) = &save.runtime.alife {
            if alife.suspended_physics.values().any(|state| {
                save.runtime
                    .physics
                    .iter()
                    .any(|body| body.entity == state.node_uid)
            }) {
                return Err("suspended physics conflicts with saved live body".into());
            }
            if alife.suspended_animation.values().any(|state| {
                save.runtime
                    .animators
                    .iter()
                    .any(|a| a.entity == state.node_uid)
            }) {
                return Err("suspended animation conflicts with saved live controller".into());
            }
            if alife
                .suspended_behavior
                .values()
                .any(|state| save.runtime.bg.iter().any(|b| b.entity == state.node_uid))
            {
                return Err("suspended Behavior conflicts with saved live runtime".into());
            }
            world.simulation_preload_billboard_assets(&alife.billboard_materials)?;
            let session = world.prepare_alife_restore(alife.clone())?;
            if was_playing {
                for path in alife.region_ui.values() {
                    if !world.ui_src.contains_key(path) {
                        world.load_ui_source(path)?;
                    }
                }
            }
            Some(session)
        } else {
            None
        };
        if was_playing {
            world.start_play_with_simulation(false);
            if let Some(error) = &world.deformable_load_error {
                return Err(format!("deformable Play restore: {error}"));
            }
            world.validate_restore_targets(&save.runtime)?;
            world.restore_mechanism_sequences(&save.runtime.mechanism_sequences)?;
            world.apply_save_bg(save);
            // Куклы до тел: активация pose-match'ит по свежей позе аниматора,
            // секция физики сразу после кладёт тела в сохранённые позы.
            world.apply_save_ragdolls(save);
            world.apply_save_physics(save);
            world.apply_save_particles(save);
            world.apply_save_anim(save);
            if let Some(session) = prepared_alife {
                world.install_alife_restore(session);
                if let Some(alife) = &save.runtime.alife {
                    world.restore_representation_queue(
                        &alife.queued_representations,
                        &alife.failed_representations,
                    )?;
                }
            } else {
                world.start_scene_simulation()?;
            }
        }
        // Мутации UI-документа: и в Play (правки ui-set-*), и в редакторе
        // (док пересобран из тех же ui_src — замена эквивалентна).
        world.apply_save_ui(save)?;
        world.graph_cursor_capture = save.runtime.graph_cursor_capture;
        world.cursor_capture_request = world.graph_cursor_capture;
        // start_play ставит время/камеру по умолчанию — кладём сейв-поверх.
        if was_playing {
            world.weather_runtime = save
                .runtime
                .weather
                .unwrap_or_else(|| world.weather.runtime());
            if let Some(clock) = &save.runtime.time_of_day {
                world.time_state = clock.clone();
                world.time_state.invalidate_history();
            }
            world.bind_time_of_day_source();
        }
        world.play_time_s = save.runtime.play_time_s;
        world.machine_fade_scale = save.runtime.machine_fade_scale;
        if let Some(c) = save.runtime.play_cam {
            world.play_cam = c.into();
            world.play_cam_manual = false;
        }
        // Отряды: групповой blackboard и TTL-заявки слотов — поверх
        // сброшенных start_play. expires абсолютны, play_time_s уже
        // восстановлен выше — заявки живут свой остаток, а не с t=0.
        if was_playing {
            world.bg_group_vars = save
                .runtime
                .bg_group_vars
                .iter()
                .map(|g| ((g.tag.clone(), g.key.clone()), g.value.clone().into()))
                .collect();
            world.bg_slots = save
                .runtime
                .bg_slots
                .iter()
                .map(|s| (s.target, s.claims.clone()))
                .collect();
        }
        // Nothing above this point mutates the running world. Keep editor-owned
        // state and commit only after the last runtime section succeeds.
        self.install_prepared_world(world);
        log::info!(
            "сейв «{}» применён (контент: {} объектов, время {:.2} с)",
            save.name,
            self.instances.len(),
            self.play_time_s
        );
        Ok(())
    }

    fn validate_restore_targets(&self, runtime: &RuntimeSave) -> Result<(), String> {
        use std::collections::BTreeSet;
        let mut seen = BTreeSet::new();
        for body in &runtime.physics {
            if !seen.insert(body.entity)
                || self
                    .play_physics
                    .as_ref()
                    .and_then(|p| p.body_transform(body.entity))
                    .is_none()
            {
                return Err(format!("missing or duplicate physics body {}", body.entity));
            }
        }
        seen.clear();
        for state in &runtime.ragdolls {
            let doll = self
                .instances
                .iter()
                .position(|o| o.id == state.entity)
                .and_then(|idx| self.ragdolls.get(&idx));
            if !seen.insert(state.entity) || doll.is_none_or(|d| d.pose.len() != state.pose.len()) {
                return Err(format!("invalid ragdoll target {}", state.entity));
            }
        }
        seen.clear();
        for state in &runtime.animators {
            let animator = self.animators.iter().find(|a| {
                self.instances
                    .get(a.instance)
                    .is_some_and(|o| o.id == state.entity)
            });
            if !seen.insert(state.entity)
                || animator.is_none_or(|a| state.layers.len() > a.controller.layers().len())
            {
                return Err(format!("invalid animator target {}", state.entity));
            }
        }
        seen.clear();
        for state in &runtime.particles {
            if !seen.insert(state.node) || !self.particles.iter().any(|p| p.id == state.node) {
                return Err(format!("invalid particle target {}", state.node));
            }
        }
        let mut graphs = BTreeSet::new();
        for state in &runtime.bg {
            if !graphs.insert((state.entity, state.graph_uid, state.component_id))
                || state.rt.pending.iter().any(|(due, _)| !due.is_finite())
            {
                return Err(format!("invalid Behavior instance {}", state.entity));
            }
        }
        Ok(())
    }

    /// «Загрузить сцену» (Б6): смена контента мира нодой .geb в Play.
    /// Механика — как у apply_save: replace_with_scene + заново старт
    /// Play (рантайм снесён заменой контента — физика/графы/UI
    /// пересобираются из новых пулов). Путь сцены редактора сохраняется:
    /// Stop возвращает редакторскую сцену (снапшот Stop не трогается),
    /// Ctrl+S после Stop не должен писать в файл ноды.
    pub fn load_play_scene(&mut self, rel: &str) {
        if self.alife_gameplay_active() {
            log::warn!(
                "A-Life: use region streaming instead of destructive scene replacement: {rel}"
            );
            return;
        }
        let path = crate::gltf::resolve_asset_path(rel);
        let path = path.to_string_lossy().to_string();
        match crate::scene::SceneData::load(&path, &self.assets) {
            Ok(scene) => {
                let was_playing = self.playing;
                let paused = self.paused;
                // Фейд (11-20): replace_with_scene пересоздаёт весь мир —
                // фаза In перехода переживает своп (квад над новой сценой).
                let scene_fade = self.scene_fade.take();
                let scene_path = std::mem::take(&mut self.scene_path);
                let scene_name = std::mem::take(&mut self.scene_name);
                self.replace_with_scene(&scene);
                self.scene_fade = scene_fade;
                self.scene_path = scene_path;
                self.scene_name = scene_name;
                self.paused = paused;
                if was_playing {
                    self.play_scene_path = Some(rel.to_owned());
                    self.start_play();
                }
                log::info!(
                    "сцена «{rel}» загружена нодой «Загрузить сцену» ({} объектов)",
                    self.instances.len()
                );
            }
            Err(e) => log::warn!("«Загрузить сцену» {rel}: {e}"),
        }
    }

    /// Наложение рантаймов скриптов сейва на живой Play (вынесено из
    /// apply_save: тестируется отдельно от пересборки контента). Инстанс
    /// ищется по (сущность, uid графа); отсутствующий — создаётся, если
    /// граф загружен в мир и сущность жива (граф, добавленный за сессию
    /// Play, в .ges не попал). play_bg отсоединён на время: хостом
    /// apply_runtime_save выступает сам мир (персистентный RunGraph
    /// резолвит план подграфа).
    pub(crate) fn apply_save_bg(&mut self, save: &SaveFile) {
        if save.runtime.bg.is_empty() {
            return;
        }
        use crate::scene::object_components::{is_schema_slot,matches_saved_component};
        let reg = crate::behavior_graph::bg_registry();
        let mut play_bg = std::mem::take(&mut self.play_bg);
        for inst in &save.runtime.bg {
            if let Some(idx)=self.vehicle_object_index(inst.entity) {
                let o=&self.instances[idx];
                if (inst.component_id!=0 || o.behavior_graph.contains(&inst.graph_uid) || self.has_linked_graph(o,inst.graph_uid))
                    && !self.authored_runtime_slots(o).iter().any(|slot|slot.uid==inst.graph_uid
                        && matches_saved_component(slot.id,inst.component_id)) {
                    continue;
                }
            } else if is_schema_slot(inst.component_id) {
                continue; // A camera/group may not adopt an old mesh component runtime.
            }
            if !play_bg
                .iter()
                .any(|p| p.entity == inst.entity && p.graph_uid == inst.graph_uid && matches_saved_component(p.component_id,inst.component_id))
            {
                if self.behavior_graphs.contains_key(&inst.graph_uid)
                    && self.entity_exists(inst.entity)
                {
                    if let Some(plan) = self.bg_plan(inst.graph_uid) {
                        play_bg.push_back(crate::world::PlayBg {
                            component_id: inst.component_id,
                            entity: inst.entity,
                            graph_uid: inst.graph_uid,
                            rt: crate::behavior_graph::BgRuntime::from_graph(&plan.graph),
                            plan,
                            tick_accum: 0.0,
                            pending_events: Vec::new(),
                            skipped_frame: false,
                        });
                    }
                } else {
                    log::warn!(
                        "сейв «{}»: граф {:#x} сущности {} недоступен — рантайм пропущен",
                        save.name,
                        inst.graph_uid,
                        inst.entity
                    );
                    continue;
                }
            }
            let Some(p) = play_bg
                .iter_mut()
                .find(|p| p.entity == inst.entity && p.graph_uid == inst.graph_uid && matches_saved_component(p.component_id,inst.component_id))
            else {
                continue;
            };
            crate::behavior_graph::apply_runtime_save(
                &mut p.rt,
                &p.plan.graph,
                &reg,
                self,
                &inst.rt,
                &save.name,
            );
        }
        self.play_bg = play_bg;
    }

    /// Тела физики: телепорт в сохранённые позы (он же гасит скорости) +
    /// скорости поверх. Вне Play — физики нет, секция не нужна.
    pub(crate) fn apply_save_physics(&mut self, save: &SaveFile) {
        let Some(phys) = self.play_physics.as_mut() else {
            return;
        };
        for b in &save.runtime.physics {
            let m = Mat4::from_cols_array(&b.transform);
            phys.teleport_body(b.entity, m);
            phys.set_body_velocities(
                b.entity,
                vec3(b.lin[0], b.lin[1], b.lin[2]),
                vec3(b.ang[0], b.ang[1], b.ang[2]),
            );
        }
    }

    /// Куклы рэгдоллов: активные проходят штатную активацию (pose-match по
    /// текущей анимации + перевод тел в dynamic — тела тут же переложит
    /// секция физики), затем флаги и костные позы из сейва.
    pub(crate) fn apply_save_ragdolls(&mut self, save: &SaveFile) {
        for r in &save.runtime.ragdolls {
            let Some(idx) = self.instances.iter().position(|o| o.id == r.entity) else {
                continue;
            };
            let Some(rd) = self.ragdolls.get(&idx) else {
                continue; // кукла исчезла из сцены (контент сейва расходится)
            };
            let entity = rd.node_id();
            if r.active && !rd.active {
                self.set_ragdoll_active(entity, true);
            }
            let Some(rd) = self.ragdolls.get_mut(&idx) else {
                continue;
            };
            rd.blend = r.blend;
            self.ragdoll_poses.insert(
                idx,
                r.pose
                    .iter()
                    .map(|p| graphon_render::anim::LocalTransform {
                        t: vec3(p.t[0], p.t[1], p.t[2]),
                        r: glam::Quat::from_xyzw(p.r[0], p.r[1], p.r[2], p.r[3]),
                        s: vec3(p.s[0], p.s[1], p.s[2]),
                    })
                    .collect(),
            );
        }
    }

    /// Часы эмиссии партикл-систем (живые частицы не восстанавливаются).
    pub(crate) fn apply_save_particles(&mut self, save: &SaveFile) {
        if save.runtime.particles.is_empty() {
            return;
        }
        self.particle_sim
            .apply_states(&self.particles, &save.runtime.particles);
    }

    /// Догрузить цепочку вложенных `.geam` по сохранённым current. После
    /// replace_with_scene в мире есть корневая машина, но её дочерние ассеты
    /// ещё не загружались; без этого восстановленный child был бы заморожен.
    fn load_saved_machine_children(&mut self, saved: &MachineSave, actual_uid: u64) {
        let Some(child_save) = saved.child.as_deref() else {
            return;
        };
        let Some(parent) = self.machines.get(&actual_uid).cloned() else {
            log::warn!("сейв: родительская машина {actual_uid} не загружена");
            return;
        };
        let Some(entry) = saved.current.as_deref().and_then(|name| parent.entry(name)) else {
            log::warn!("сейв: состояние машины {actual_uid} не найдено");
            return;
        };
        let Some(reference) = &entry.submachine else {
            log::warn!(
                "сейв: состояние «{}» не содержит вложенную машину",
                entry.name
            );
            return;
        };
        let loaded = self
            .machine_uid_of(&reference.asset)
            .filter(|uid| self.machines.contains_key(uid));
        let uid = match loaded {
            Some(uid) => uid,
            None => match self.load_machine_asset(&reference.asset) {
                Ok(uid) => uid,
                Err(error) => {
                    log::warn!("сейв: вложенная машина «{}»: {}", reference.asset, error);
                    return;
                }
            },
        };
        if uid != child_save.asset {
            log::warn!(
                "сейв: вложенная машина «{}» сменила uid ({} → {})",
                reference.asset,
                child_save.asset,
                uid
            );
        }
        self.load_saved_machine_children(child_save, uid);
    }

    /// После загрузки выровнять сохранённые uid по фактическим путям. Это
    /// нужно при переносе сейва без старых .meta, а не только при смене uid.
    fn align_nested_machine_uids(&self, pb: &mut MachinePlayback, actual_uid: u64) {
        pb.asset = actual_uid;
        let actual = self
            .machines
            .get(&actual_uid)
            .and_then(|asset| pb.current.as_deref().and_then(|name| asset.entry(name)))
            .and_then(|entry| entry.submachine.as_ref())
            .and_then(|reference| self.machine_uid_of(&reference.asset));
        if let (Some(child), Some(uid)) = (pb.child.as_deref_mut(), actual) {
            self.align_nested_machine_uids(child, uid);
        }
    }

    /// Аниматоры: стек клипов слоёв (play_full создаёт запись, время/скорость/
    /// вес поверх; фейды с 0-длительностью ставят вес сразу), NLA и машина —
    /// цельным плейбеком (bone_speeds/prev_pose — производные, пересчитаются
    /// первым тиком). Сущность без аниматора (контент разошёлся) — warn.
    pub(crate) fn apply_save_anim(&mut self, save: &SaveFile) {
        self.restore_animators(&save.runtime.animators, &save.name);
    }

    pub(super) fn restore_animators(&mut self, states: &[AnimatorSave], name: &str) {
        for a in states {
            let Some(idx) = self.instances.iter().position(|o| o.id == a.entity) else {
                continue;
            };
            let restored_machine = a.machine.as_ref().map(|m| {
                let actual_root = self
                    .animators
                    .iter()
                    .find(|an| an.instance == idx)
                    .and_then(|an| an.machine.as_ref())
                    .map_or(m.asset, |pb| pb.asset);
                self.load_saved_machine_children(m, actual_root);
                let mut pb = machine_from_save(m);
                self.align_nested_machine_uids(&mut pb, actual_root);
                pb
            });
            let Some(an) = self.animators.iter_mut().find(|an| an.instance == idx) else {
                log::warn!(
                    "сейв «{}»: аниматор сущности {} не восстановлен — аниматора нет",
                    name,
                    a.entity
                );
                continue;
            };
            for (i, clips) in a.layers.iter().enumerate() {
                let Some(l) = an.controller.layer_mut(i) else {
                    continue;
                };
                for c in clips {
                    l.controller.play_full(
                        c.clip,
                        0.0,
                        graphon_render::anim::BlendCurve::Smoothstep,
                        c.looping,
                    );
                    l.controller.set_time(c.clip, c.time);
                    l.controller.set_speed(c.clip, c.speed);
                    l.controller.fade_to(c.clip, c.weight, 0.0);
                }
            }
            if let Some(n) = &a.nla {
                let mut pb = NlaPlayback::new(n.asset);
                pb.time = n.time;
                pb.playing = n.playing;
                pb.speed = n.speed;
                pb.ik_overrides =
                    n.ik.iter()
                        .map(|o| {
                            (
                                o.strip.clone(),
                                graphon_render::nla::NlaIkOverride {
                                    target: o.target.clone(),
                                    weight: o.weight,
                                    active: o.active,
                                },
                            )
                        })
                        .collect();
                pb.pins = n
                    .pins
                    .iter()
                    .map(|p| (p.strip.clone(), vec3(p.point[0], p.point[1], p.point[2])))
                    .collect();
                an.nla = Some(pb);
            }
            if let Some(pb) = restored_machine {
                an.machine = Some(pb);
            }
        }
    }

    /// Restore the author UI document and independent typed ViewModel state.
    /// Invalid collection identities abort the prepared-world transaction.
    pub(crate) fn apply_save_ui(&mut self, save: &SaveFile) -> Result<(), String> {
        let doc = save
            .runtime
            .ui
            .as_deref()
            .map(|yaml| {
                serde_yaml_ng::from_str::<graphon_ui::UiDocument>(yaml)
                    .map_err(|error| format!("saved UI document: {error}"))
            })
            .transpose()?;
        if doc.is_none() && save.runtime.ui_view_models.is_empty() {
            return Ok(());
        }
        let mut ui = self.ui.borrow_mut();
        let Some(rt) = ui.as_mut() else {
            if save.runtime.ui_view_models.is_empty() {
                return Ok(());
            }
            return Err("saved ViewModel has no UI runtime".into());
        };
        rt.view_models_mut()
            .restore_snapshots(&save.runtime.ui_view_models)?;
        if let Some(doc) = doc {
            rt.restore_document(doc);
        }
        for error in rt.sync_view_model_bindings() {
            log::warn!("saved UI binding: {error}");
        }
        for error in rt.sync_item_templates().0 {
            log::warn!("saved UI item template: {error}");
        }
        Ok(())
    }
}

// ─── Тесты ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// Полный цикл: мутации мира → сейв → YAML → разбор → apply во второй
    /// мир → контент и рантайм совпадают. Покрывает добавленное/удалённое
    /// за Play, трансформ, теги, время и камеру.
    #[test]
    fn save_round_trip_preserves_state() {
        let base = crate::scene::SceneData::demo();
        let mut w1 = World::from_scene(&base);
        let mut w2 = World::from_scene(&base);
        assert!(!w1.instances.is_empty(), "демо-сцена даёт объекты");

        // Мутации «за сессию Play»: автор пишет мировую матрицу (так
        // from_world её и читает); у корневого объекта local совпадает.
        let m = Mat4::from_translation(vec3(5.0, 2.0, -3.0));
        w1.instances[0].instance.transform = m;
        w1.instances[0].local = m;
        w1.instances[0].tags.push("wounded".into());
        let mut extra = w1.instances[0].clone();
        extra.id = 999_001;
        extra.name = "Спавн-плей".into();
        extra.parent = None;
        extra.tags.clear();
        w1.instances.push(extra);
        w1.instances.remove(w1.instances.len() - 2);
        w1.play_time_s = 42.5;
        w1.play_cam = PlayCamera {
            pos: vec3(1.0, 2.0, 3.0),
            yaw: 0.7,
            pitch: -0.2,
            roll: 0.15,
        };

        let save = w1.capture_save("slot1").unwrap();
        let yaml = save.to_yaml().unwrap();
        let save = SaveFile::from_yaml(&yaml).unwrap();
        w2.apply_save(&save).unwrap();

        // Контент: тот же набор id/имён/тегов, включая спавн и удаление.
        let sig = |w: &World| -> Vec<(u64, String, Vec<String>)> {
            w.instances
                .iter()
                .map(|o| (o.id, o.name.clone(), o.tags.clone()))
                .collect()
        };
        assert_eq!(sig(&w2), sig(&w1), "набор объектов (вкл. спавн/удаление)");
        let a = w2.instances.iter().find(|o| o.id == 999_001).unwrap();
        assert_eq!(a.name, "Спавн-плей");
        // Позиция: local round-trip через .ges (сдвиг на [5, 2, −3]).
        let moved = w2
            .instances
            .iter()
            .find(|o| o.id == w1.instances[0].id)
            .unwrap();
        let p = moved.local.to_scale_rotation_translation().2;
        assert!(
            (p - vec3(5.0, 2.0, -3.0)).length() < 1e-4,
            "позиция из сейва: {p:?}"
        );
        assert_eq!(w2.instances[0].tags, w1.instances[0].tags);
        // Рантайм.
        assert_eq!(w2.play_time_s, 42.5);
        assert_eq!(w2.play_cam, w1.play_cam);
    }

    /// Disk-backed escape-room progress must survive a fresh World and keep
    /// authoritative inventory, pickup, lock and mechanism state in sync.
    #[test]
    fn escape_room_disk_save_restores_pickup_lock_and_mechanism() {
        use crate::scene::{
            GameplaySchemaRegistry, GameplayValue, GesRef, Interactable, InteractionKind,
        };

        let schemas = GameplaySchemaRegistry::load_dir(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/gameplay_components"),
        )
        .unwrap();
        let mut scene = SceneData::demo();
        let player = scene.objects[0].id;
        let pickup_id = 9_970_101;
        let door_id = 9_970_102;
        let key = GesRef {
            uid: 9_970_103,
            path: "assets/items/test-escape-key.gprefab".into(),
        };

        scene.objects[0].gameplay.insert(
            "ItemContainer".into(),
            schemas.instantiate("ItemContainer").unwrap(),
        );
        let mut pickup = scene.objects[0].clone();
        pickup.id = pickup_id;
        pickup.name = "Pickup".into();
        pickup.gameplay.clear();
        let mut pickup_fields = schemas.instantiate("Pickup").unwrap();
        pickup_fields.insert("item".into(), GameplayValue::Asset(key.clone()));
        pickup.gameplay.insert("Pickup".into(), pickup_fields);
        pickup.gameplay.insert(
            "InventoryItem".into(),
            schemas.instantiate("InventoryItem").unwrap(),
        );
        pickup.interactable = Some(Interactable::default());

        let mut door = scene.objects[0].clone();
        door.id = door_id;
        door.name = "Door".into();
        door.gameplay.clear();
        let mut lock = schemas.instantiate("Lock").unwrap();
        lock.insert("key_item".into(), GameplayValue::Asset(key.clone()));
        door.gameplay.insert("Lock".into(), lock);
        let mut mechanism = schemas.instantiate("Mechanism").unwrap();
        mechanism.insert(
            "initial_state".into(),
            GameplayValue::String("closed".into()),
        );
        mechanism.insert(
            "active_state".into(),
            GameplayValue::String("opened".into()),
        );
        door.gameplay.insert("Mechanism".into(), mechanism);
        door.interactable = Some(Interactable {
            kind: InteractionKind::Press,
            ..Default::default()
        });
        scene.objects.push(pickup);
        scene.objects.push(door);

        let mut playing = World::from_scene(&scene);
        playing.start_play();
        playing.inventory_pickup(player, pickup_id).unwrap();
        playing.inventory_select(player, Some(key.clone())).unwrap();
        playing.inventory_unlock(player, door_id, false).unwrap();
        let activation = playing
            .prepare_mechanism_interaction(door_id, InteractionKind::Press)
            .unwrap()
            .unwrap();
        playing.activate_mechanism(activation).unwrap();
        playing.play_time_s = 83.5;

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "graphon_escape_room_{}_{}.gesave",
            std::process::id(),
            nonce
        ));
        playing.save_to_file(&path, "escape-room").unwrap();
        let reopened = SaveFile::load(&path);
        std::fs::remove_file(&path).unwrap();
        let reopened = reopened.unwrap();
        let mut restored = World::from_scene(&scene);
        restored.apply_save(&reopened).unwrap();

        assert_eq!(restored.play_time_s, 83.5);
        assert!(restored.inventory_has(player, &key, 1));
        assert_eq!(
            restored.inventory_state(player).unwrap().selected,
            Some(key)
        );
        let picked = restored
            .instances
            .iter()
            .find(|o| o.id == pickup_id)
            .unwrap();
        assert_eq!(
            picked.gameplay["Pickup"]["picked"],
            GameplayValue::Bool(true)
        );
        assert!(!picked.interactable.as_ref().unwrap().enabled);
        let door = restored.instances.iter().find(|o| o.id == door_id).unwrap();
        assert_eq!(door.gameplay["Lock"]["locked"], GameplayValue::Bool(false));
        assert_eq!(
            door.gameplay["Mechanism"]["state"],
            GameplayValue::String("opened".into())
        );
        assert_eq!(
            door.gameplay["Mechanism"]["activated"],
            GameplayValue::Bool(true)
        );
        assert!(restored.inventory_pickup(player, pickup_id).is_err());
        assert!(restored
            .prepare_mechanism_interaction(door_id, InteractionKind::Press)
            .is_err());

        // Corrupt runtime data must not replace the current, valid World.
        let mut corrupt = reopened;
        corrupt.runtime.play_time_s = f32::NAN;
        assert!(restored.apply_save(&corrupt).is_err());
        assert!(restored.inventory_has(
            player,
            &GesRef {
                uid: 9_970_103,
                path: String::new(),
            },
            1
        ));
        assert_eq!(restored.play_time_s, 83.5);
    }

    /// Сейв без поля roll (старый формат) читается с креном 0; нулевой roll
    /// при обратной записи не появляется.
    #[test]
    fn play_camera_save_without_roll_defaults_zero() {
        let yaml = format!(
            "version: {}\nname: legacy\nscene: \"\"\nges: \"{{}}\"\n\
             runtime:\n  play_time_s: 1.0\n  play_cam:\n    pos: [1.0, 2.0, 3.0]\n    yaw: 0.5\n    pitch: -0.1\n",
            GESAVE_VERSION
        );
        let save = SaveFile::from_yaml(&yaml).unwrap();
        let cam: PlayCamera = save.runtime.play_cam.expect("камера в сейве").into();
        assert_eq!(cam.roll, 0.0);
        let out = save.to_yaml().unwrap();
        assert!(!out.contains("roll:"), "нулевой roll не пишется: {out}");
        // Ненулевой roll переживает round-trip.
        let mut save = save;
        save.runtime.play_cam = Some(PlayCameraSave {
            pos: [1.0, 2.0, 3.0],
            yaw: 0.5,
            pitch: -0.1,
            roll: 0.3,
        });
        let back = SaveFile::from_yaml(&save.to_yaml().unwrap()).unwrap();
        let cam: PlayCamera = back.runtime.play_cam.unwrap().into();
        assert!((cam.roll - 0.3).abs() < 1e-6);
    }

    /// Сейв будущей версии читается отказом, а не тихим искажением.
    #[test]
    fn legacy_save_is_upgraded_on_rewrite() {
        let yaml = "version: 1\nname: legacy\nscene: \"\"\nges: \"{}\"\nruntime:\n  alife: null\n";
        let save = SaveFile::from_yaml(yaml).unwrap();
        assert_eq!(save.version, GESAVE_VERSION);
        assert!(save.to_yaml().unwrap().starts_with("version: 2\n"));
        assert!(SaveFile::from_yaml("version: 1\nname: x\nscene: \"\"\nges: \"{}\"\nruntime: { alife: null, simulation: null }\n").is_err());
    }

    #[test]
    fn late_restore_errors_preserve_live_play_session() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.start_play();
        world.paused = true;
        world.play_time_s = 17.;
        let serial = world.scene_serial;
        let before = world.capture_save("before").unwrap();
        for stage in 0..6 {
            let mut save = world.capture_save("bad").unwrap();
            save.runtime.play_time_s = 42.;
            match stage {
                0 => save.runtime.ui = Some("[".into()),
                1 => save.runtime.physics.push(PhysicsBodySave {
                    entity: u64::MAX - 1,
                    transform: Mat4::IDENTITY.to_cols_array(),
                    lin: [0.; 3],
                    ang: [0.; 3],
                }),
                2 => save.runtime.ragdolls.push(RagdollSave {
                    entity: u64::MAX - 1,
                    active: true,
                    blend: 0.5,
                    pose: vec![],
                }),
                3 => save.runtime.animators.push(AnimatorSave {
                    entity: u64::MAX - 1,
                    layers: vec![],
                    nla: None,
                    machine: None,
                }),
                4 => save.runtime.bg_slots.push(BgSlotSave {
                    target: 1,
                    claims: vec![graphon_behavior::BgSlotClaim {
                        claimant: 2,
                        index: 0,
                        expires: f32::NAN,
                    }],
                }),
                _ => save
                    .runtime
                    .particles
                    .push(crate::particles::ParticleSystemSave {
                        node: u64::MAX - 1,
                        time: 0.,
                        spawn_acc: 0.,
                        burst_pending: false,
                        rng: 42,
                    }),
            }
            assert!(world.apply_save(&save).is_err(), "stage {stage}");
            assert_eq!(world.scene_serial, serial);
            assert!(world.playing && world.paused);
            assert_eq!(world.play_time_s, 17.);
            assert_eq!(world.capture_save("before").unwrap().ges, before.ges);
        }
    }

    #[test]
    fn invalid_runtime_header_rejected_before_world_replacement() {
        let scene = crate::scene::SceneData::demo();
        let mut world = World::from_scene(&scene);
        let before = world.capture_save("before").unwrap().ges;
        let initial_cam = world.play_cam;
        let initial_time = world.play_time_s;
        for variant in 0..5 {
            let mut save = world.capture_save("bad").unwrap();
            match variant {
                0 => save.runtime.play_time_s = f32::NAN,
                1 => save.runtime.play_time_s = -1.,
                2 => save.runtime.machine_fade_scale = f32::INFINITY,
                3 => {
                    save.runtime.play_cam = Some(PlayCameraSave {
                        pos: [f32::NAN, 0., 0.],
                        yaw: 0.,
                        pitch: 0.,
                        roll: 0.,
                    })
                }
                _ => {
                    save.runtime.play_cam = Some(PlayCameraSave {
                        pos: [0.; 3],
                        yaw: f32::INFINITY,
                        pitch: 0.,
                        roll: 0.,
                    })
                }
            }
            assert!(save.to_yaml().is_err(), "variant {variant}");
            assert!(world.apply_save(&save).is_err(), "variant {variant}");
            assert_eq!(world.capture_save("after").unwrap().ges, before);
            assert_eq!(world.play_time_s, initial_time);
            assert_eq!(world.play_cam, initial_cam);
            if let Ok(source) = serde_yaml_ng::to_string(&save) {
                assert!(SaveFile::from_yaml(&source).is_err(), "variant {variant}");
            }
        }
    }

    #[test]
    fn future_version_rejected() {
        let yaml = "version: 999\nname: x\nscene: \"\"\nges: \"{}\"\nruntime: {}\n";
        let err = SaveFile::from_yaml(yaml).unwrap_err();
        assert!(err.contains("версии"), "отказ с пояснением: {err}");
    }

    /// apply в активном Play пересобирает рантайм и кладёт время/камеру
    /// сейва поверх дефолтов start_play.
    #[test]
    fn apply_during_play_keeps_playing() {
        let base = crate::scene::SceneData::demo();
        let mut w1 = World::from_scene(&base);
        let mut w2 = World::from_scene(&base);
        w1.play_time_s = 7.25;
        w1.play_cam.pos = vec3(9.0, 8.0, 7.0);
        let save = w1.capture_save("s").unwrap();

        w2.start_play();
        assert!(w2.playing);
        w2.apply_save(&save).unwrap();
        assert!(w2.playing, "Play продолжается после загрузки сейва");
        assert_eq!(w2.play_time_s, 7.25);
        assert_eq!(w2.play_cam.pos, vec3(9.0, 8.0, 7.0));
    }

    /// Рантайм скриптов Play: переменные, отложенный Delay, боезапас
    /// Weapon (включая результат последнего выстрела) и кулдаун Chase
    /// переживают save/load через полный цикл YAML.
    #[test]
    fn save_preserves_behavior_runtime() {
        use crate::behavior_graph::{
            BgNode, BgParamValue, BgRayHit, BgRuntime, BgValue, BgVar, WeaponState,
        };
        use std::collections::BTreeMap;
        let f32p = |v: f32| BgParamValue::F32(v);
        // Граф: переменная hp + ноды weapon (10) и chase (11) без рёбер —
        // compile валидирует портаж рёбер, пустой граф валиден.
        let mut g = crate::behavior_graph::BehaviorGraph::new("save-test");
        g.vars.push(BgVar {
            name: "hp".into(),
            value: BgValue::F32(100.0),
        });
        let mut wparams = BTreeMap::new();
        for (k, v) in [
            ("damage", 10.0),
            ("rpm", 600.0),
            ("magazine", 30.0),
            ("reserve", 90.0),
            ("reload_time", 2.0),
            ("spread_deg", 1.0),
        ] {
            wparams.insert(k.to_string(), f32p(v));
        }
        wparams.insert("tracer".to_string(), BgParamValue::Bool(false));
        let mut cparams = BTreeMap::new();
        cparams.insert("target_tag".to_string(), BgParamValue::Str("enemy".into()));
        for (k, v) in [
            ("speed", 3.0),
            ("attack_range", 1.5),
            ("attack_damage", 5.0),
            ("attack_rate", 1.0),
            ("radius", 0.4),
            ("half_height", 0.5),
        ] {
            cparams.insert(k.to_string(), f32p(v));
        }
        g.nodes.push(BgNode {
            id: 10,
            pos: [0.0; 2],
            kind: "weapon".into(),
            params: wparams,
        });
        g.nodes.push(BgNode {
            id: 11,
            pos: [0.0; 2],
            kind: "chase".into(),
            params: cparams,
        });
        let plan = std::sync::Arc::new(g.compile(&crate::behavior_graph::bg_registry()).unwrap());
        let graph_uid = 777u64;

        let base = crate::scene::SceneData::demo();
        let mut w1 = World::from_scene(&base);
        let mut w2 = World::from_scene(&base);
        // Назначение графа — в обе миры напрямую (без диска: uid в
        // behavior_graphs, start_play компилирует план из кеша).
        for w in [&mut w1, &mut w2] {
            w.behavior_graphs.insert(graph_uid, g.clone());
            w.instances[0].behavior_graph = vec![graph_uid];
            w.start_play();
        }
        // Мутации рантайма «за сессию Play».
        let p = w1
            .play_bg
            .iter_mut()
            .find(|p| p.graph_uid == graph_uid)
            .unwrap();
        p.rt.vars[0] = BgValue::F32(42.0);
        p.rt.pending.push((3.5, 10));
        p.rt.started = true;
        p.rt.local.insert(
            10,
            Box::new(WeaponState {
                in_mag: 3.0,
                reserve: 10.0,
                last_shot: 1.25,
                reload_until: 2.5,
                hit: Some(BgRayHit {
                    target: 99,
                    dist: 4.5,
                    point: vec3(1.0, 2.0, 3.0),
                    normal: vec3(0.0, 1.0, 0.0),
                }),
            }),
        );
        p.rt.local.insert(11, Box::new(2.75f32));
        w1.play_time_s = 7.0;

        let save = w1.capture_save("bg-test").unwrap();
        let yaml = save.to_yaml().unwrap();
        let save = SaveFile::from_yaml(&yaml).unwrap();
        // Наложение на живой Play без пересборки контента (она покрыта
        // другими тестами).
        w2.apply_save_bg(&save);

        let p = w2
            .play_bg
            .iter()
            .find(|p| p.graph_uid == graph_uid)
            .expect("инстанс графа восстановлен");
        assert_eq!(p.rt.vars, vec![BgValue::F32(42.0)]);
        assert_eq!(p.rt.pending, vec![(3.5, 10)]);
        assert!(p.rt.started);
        let w =
            p.rt.local
                .get(&10)
                .unwrap()
                .downcast_ref::<WeaponState>()
                .unwrap();
        assert_eq!(w.in_mag, 3.0);
        assert_eq!(w.reserve, 10.0);
        assert_eq!(w.last_shot, 1.25);
        assert_eq!(w.reload_until, 2.5);
        let h = w.hit.as_ref().unwrap();
        assert_eq!(h.target, 99);
        assert!((h.point - vec3(1.0, 2.0, 3.0)).length() < 1e-6);
        let cd = p.rt.local.get(&11).unwrap().downcast_ref::<f32>().unwrap();
        assert_eq!(*cd, 2.75);
    }

    /// Групповой blackboard отрядов и TTL-заявки слотов переживают полный
    /// цикл YAML: Entity-ссылки не теряют тип, expires — абсолютное время.
    #[test]
    fn save_preserves_group_vars_and_slots() {
        use crate::behavior_graph::BgValue;
        use graphon_behavior::{BgHost, BgSlotClaim};
        let base = crate::scene::SceneData::demo();
        let mut w1 = World::from_scene(&base);
        let mut w2 = World::from_scene(&base);
        w1.start_play();
        w2.start_play();
        w1.play_time_s = 7.0;
        let target = w1.instances[1].id;
        w1.bg_group_vars
            .insert(("enemy".into(), "target".into()), BgValue::Entity(target));
        w1.bg_group_vars
            .insert(("enemy".into(), "wave".into()), BgValue::F32(2.0));
        w1.bg_group_vars.insert(
            ("enemy".into(), "name".into()),
            BgValue::Str("волна".into()),
        );
        w1.bg_slots.insert(
            target,
            vec![
                BgSlotClaim {
                    claimant: 7,
                    index: 1,
                    expires: 9.5,
                },
                BgSlotClaim {
                    claimant: 8,
                    index: 0,
                    expires: 8.0,
                },
            ],
        );

        let save = w1.capture_save("groups").unwrap();
        let yaml = save.to_yaml().unwrap();
        let save = SaveFile::from_yaml(&yaml).unwrap();
        assert_eq!(save.runtime.bg_group_vars.len(), 3);
        assert_eq!(save.runtime.bg_slots.len(), 1);

        w2.apply_save(&save).unwrap();
        assert_eq!(w2.play_time_s, 7.0);
        assert_eq!(
            w2.bg_group_vars.get(&("enemy".into(), "target".into())),
            Some(&BgValue::Entity(target)),
            "Entity-ссылка сохранила тип"
        );
        assert_eq!(
            w2.bg_group_vars.get(&("enemy".into(), "wave".into())),
            Some(&BgValue::F32(2.0))
        );
        assert_eq!(
            w2.bg_group_vars.get(&("enemy".into(), "name".into())),
            Some(&BgValue::Str("волна".into()))
        );
        let claims = w2.bg_slots.get(&target).expect("заявки восстановлены");
        assert_eq!(claims.len(), 2);
        assert_eq!(claims[0].expires, 9.5);
        assert_eq!(claims[1].claimant, 8);

        // TTL считается от восстановленного play_time: заявка 8.0 уже
        // истекла на 7.0? нет — живёт до 8.0; на 8.5 снимается.
        w2.play_time_s = 7.5;
        assert!(BgHost::claim_slot(&mut w2, target, 3, 2.0, 5.0, 99).is_some());
        assert_eq!(w2.bg_slots.get(&target).map(Vec::len), Some(3));
        w2.play_time_s = 10.0;
        assert!(BgHost::claim_slot(&mut w2, target, 3, 2.0, 5.0, 99).is_some());
        let live = w2.bg_slots.get(&target).expect("слоты");
        assert_eq!(
            live.len(),
            1,
            "истёкшие по абсолютному expires сняты: {live:?}"
        );
        assert_eq!(live[0].claimant, 99);
    }

    /// Старые сейвы без секций отрядов читаются с пустыми дефолтами.
    #[test]
    fn runtime_save_defaults_without_group_fields() {
        let yaml = "version: 1\nname: x\nscene: \"\"\nges: \"{}\"\nruntime:\n  play_time_s: 1.5\n";
        let f = SaveFile::from_yaml(yaml).unwrap();
        assert_eq!(f.runtime.play_time_s, 1.5);
        assert!(f.runtime.bg_group_vars.is_empty());
        assert!(f.runtime.bg_slots.is_empty());
    }

    /// Имя слота чистится от символов пути; пустое имя — quicksave.
    #[test]
    fn save_slot_sanitizes_name() {
        let p = save_slot_path("../../etc/passwd");
        assert_eq!(p, std::path::Path::new("saves/______etc_passwd.gesave"));
        let p = save_slot_path("   ");
        assert_eq!(p, std::path::Path::new("saves/quicksave.gesave"));
        let p = save_slot_path("Конец 1-й главы");
        assert_eq!(p, std::path::Path::new("saves/Конец 1-й главы.gesave"));
    }

    /// Список слотов / свежайший / удаление (Э4, окно «Сохранения» и
    /// «Продолжить» плеера). CWD под общим замком — параллельные cwd-тесты
    /// не подкладывают друг другу saves/.
    #[test]
    fn save_slots_list_latest_delete() {
        let _lock = crate::content_browser::sg22i_material_files::CWD_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::current_dir().unwrap();
        let tmp = std::env::temp_dir().join(format!("graphon_save_slots_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        std::env::set_current_dir(&tmp).unwrap();
        struct CwdGuard(std::path::PathBuf);
        impl Drop for CwdGuard {
            fn drop(&mut self) {
                let _ = std::env::set_current_dir(&self.0);
            }
        }
        let _cwd = CwdGuard(prev);

        assert!(World::list_save_slots().is_empty(), "saves/ ещё нет");
        let mk = |name: &str| SaveFile {
            version: GESAVE_VERSION,
            name: name.to_string(),
            scene: String::new(),
            mods: Vec::new(),
            ges: "{}".into(),
            runtime: RuntimeSave::default(),
        };
        mk("старый")
            .save_to_file(&World::save_slot_path("старый"))
            .unwrap();
        // mtime различить: разрешение записи на Windows высоко, но две
        // записи подряд могут попасть в один тик.
        std::thread::sleep(std::time::Duration::from_millis(30));
        mk("новый")
            .save_to_file(&World::save_slot_path("новый"))
            .unwrap();

        let slots = World::list_save_slots();
        assert_eq!(slots, vec!["новый".to_string(), "старый".to_string()]);
        let latest = World::latest_save().unwrap();
        assert_eq!(latest, World::save_slot_path("новый"));

        World::delete_save_slot("старый").unwrap();
        assert_eq!(World::list_save_slots(), vec!["новый".to_string()]);
        let err = World::delete_save_slot("старый").unwrap_err();
        assert!(err.contains("удаление"), "{err}");
    }

    /// Э3, физика: тело с payload `physics` в Play получает скорости; они
    /// переживают полный цикл YAML (позы идут и через .ges, скорости —
    /// только рантайм-секцией).
    #[test]
    fn save_preserves_physics_velocities() {
        let base = crate::scene::SceneData::demo();
        let mut w1 = World::from_scene(&base);
        let mut w2 = World::from_scene(&base);
        for w in [&mut w1, &mut w2] {
            w.instances[0].physics = Some(graphon_physics::BodyParams {
                kind: graphon_physics::BodyKind::Dynamic,
                ..Default::default()
            });
            w.start_play();
        }
        let entity = w1.instances[0].id;
        {
            let phys = w1.play_physics.as_mut().unwrap();
            phys.set_body_velocities(entity, vec3(7.0, -1.0, 2.0), vec3(0.0, 3.0, 0.0));
        }

        let save = w1.capture_save("phys").unwrap();
        let yaml = save.to_yaml().unwrap();
        let save = SaveFile::from_yaml(&yaml).unwrap();
        w2.apply_save(&save).unwrap();

        let (lin, ang) = w2
            .play_physics
            .as_ref()
            .unwrap()
            .body_velocities(entity)
            .expect("тело восстановлено");
        assert!((lin - vec3(7.0, -1.0, 2.0)).length() < 1e-5, "lin: {lin:?}");
        assert!((ang - vec3(0.0, 3.0, 0.0)).length() < 1e-5, "ang: {ang:?}");
    }

    /// Э3, партиклы: часы эмиссии/аккумулятор/rng системы переживают полный
    /// цикл YAML (живые частицы сознательно не сохраняются).
    #[test]
    fn save_preserves_particle_emission() {
        use crate::particles::ViewBasis;
        let base = crate::scene::SceneData::demo();
        let mut w1 = World::from_scene(&base);
        let mut w2 = World::from_scene(&base);
        let node = crate::world::ParticlesNode {
            id: 7001,
            name: "дым".into(),
            tags: Vec::new(),
            parent: None,
            local: Mat4::IDENTITY,
            transform: Mat4::IDENTITY,
            params: Default::default(),
        };
        w1.particles.push(node);
        let view = ViewBasis {
            eye: Vec3::ZERO,
            forward: -Vec3::Z,
            right: Vec3::X,
            up: Vec3::Y,
        };
        let tex = graphon_render::textures::TextureLibrary::with_white_layer();
        let curves: std::collections::HashMap<u64, crate::curve::CurveAsset> =
            std::collections::HashMap::new();
        let _ = w1.particle_sim.update(
            &w1.particles,
            &[Mat4::IDENTITY],
            view,
            &tex,
            &tex,
            &curves,
            0.5,
        );
        let before = w1
            .particle_sim
            .save_states()
            .into_iter()
            .find(|s| s.node == 7001)
            .expect("система заведена");
        assert!((before.time - 0.5).abs() < 1e-5, "часы идут: {before:?}");

        let save = w1.capture_save("ptc").unwrap();
        let yaml = save.to_yaml().unwrap();
        let save = SaveFile::from_yaml(&yaml).unwrap();
        // Сейв несёт контент сам — нода партиклов приходит через .ges.
        w2.start_play();
        w2.apply_save(&save).unwrap();

        let after = w2
            .particle_sim
            .save_states()
            .into_iter()
            .find(|s| s.node == 7001)
            .expect("состояние системы восстановлено");
        assert_eq!(after, before, "часы/rng продолжаются с сейва");
    }

    /// Э3, аниматоры: стек клипов контроллера (время/скорость/вес) и NLA
    /// переживают наложение рантайма.
    #[test]
    fn save_preserves_animator_playback() {
        use graphon_render::anim::{BlendCurve, LayeredAnimator, LocalTransform};
        let base = crate::scene::SceneData::demo();
        let mut w1 = World::from_scene(&base);
        let mut w2 = World::from_scene(&base);
        let rest = vec![LocalTransform::default(); 2];
        let mut mk = || crate::world::Animator {
            instance: 0,
            mesh: graphon_render::mesh::MeshId::CUBE,
            controller: LayeredAnimator::new(rest.clone()),
            nla: Some(crate::world::NlaPlayback::new(555)),
            machine: None,
            skeleton_asset: None,
        };
        let mut a1 = mk();
        let l = a1.controller.layer_mut(0).unwrap();
        l.controller.play_full(0, 0.0, BlendCurve::Smoothstep, true);
        l.controller.set_time(0, 3.25);
        l.controller.set_speed(0, 1.5);
        a1.nla.as_mut().unwrap().time = 12.5;
        w1.animators.push(a1);
        w2.animators.push(mk());

        let save = w1.capture_save("anim").unwrap();
        let yaml = save.to_yaml().unwrap();
        let save = SaveFile::from_yaml(&yaml).unwrap();
        w2.apply_save_anim(&save);

        let a = &w2.animators[0];
        let clip = a.controller.layers()[0].controller.active_clips()[0].clone();
        assert_eq!(clip.clip, 0);
        assert!(
            (clip.time - 3.25).abs() < 1e-5,
            "время клипа: {}",
            clip.time
        );
        assert!((clip.speed - 1.5).abs() < 1e-5);
        let nla = a.nla.as_ref().unwrap();
        assert_eq!(nla.asset, 555);
        assert!((nla.time - 12.5).abs() < 1e-5, "время NLA: {}", nla.time);
    }

    /// Э3, UI: мутация свойства элемента (ui-set-*) переживает полный цикл
    /// YAML — сохранённый мега-документ заменяет свежепересобранный.
    #[test]
    fn save_preserves_ui_mutations() {
        use graphon_ui::{CosmicFonts, UiRuntime, UiValue};
        let base = crate::scene::SceneData::demo();
        let mut w1 = World::from_scene(&base);
        let mut w2 = World::from_scene(&base);
        let doc: graphon_ui::UiDocument = serde_yaml_ng::from_str(
            "version: 1\nelements:\n  - name: hp\n    components:\n      - text: { value: \"100\" }\n",
        )
        .unwrap();
        for w in [&mut w1, &mut w2] {
            *w.ui.borrow_mut() = Some(UiRuntime::new(doc.clone(), CosmicFonts::new()));
        }
        w1.ui
            .borrow_mut()
            .as_mut()
            .unwrap()
            .set_property("hp.text.value", UiValue::Str("42".into()))
            .unwrap();

        let save = w1.capture_save("ui").unwrap();
        let yaml = save.to_yaml().unwrap();
        let save = SaveFile::from_yaml(&yaml).unwrap();
        // Наложение на живой рантайм без пересборки контента: apply_save
        // через replace_with_scene пересобрал бы UI из demo (без .gui) —
        // полный цикл контента покрыт другими тестами.
        w2.apply_save_ui(&save).unwrap();

        let got = w2
            .ui
            .borrow()
            .as_ref()
            .unwrap()
            .get_property("hp.text.value")
            .unwrap();
        assert_eq!(got, UiValue::Str("42".into()), "мутация UI восстановлена");
    }

    /// Quest inventory ViewModels are independent of widget YAML and keep
    /// collection identities across a serialized .gesave round trip.
    #[test]
    fn save_preserves_typed_inventory_and_legacy_compatibility() {
        use graphon_ui::{
            CosmicFonts, UiCollectionCommand, UiCollectionItem, UiItemId, UiRuntime,
            UiViewModelSchema, UiVmValue,
        };
        use std::collections::BTreeMap;

        let base = crate::scene::SceneData::demo();
        let mut source = World::from_scene(&base);
        let mut restored = World::from_scene(&base);
        let owner = source.instances[0].id;
        let doc: graphon_ui::UiDocument =
            serde_yaml_ng::from_str("version: 1\nelements: []\n").unwrap();
        let schema = UiViewModelSchema::from_yaml(
            "name: Inventory\nproperties:\n  items: {type: list, default: []}\n  selected: {type: entity_ref, default: 0}\n",
        )
        .unwrap();
        for world in [&mut source, &mut restored] {
            let mut runtime = UiRuntime::new(doc.clone(), CosmicFonts::new());
            runtime
                .view_models_mut()
                .register(owner, schema.clone())
                .unwrap();
            *world.ui.borrow_mut() = Some(runtime);
        }

        {
            let mut ui = source.ui.borrow_mut();
            let inventory = ui
                .as_mut()
                .unwrap()
                .view_models_mut()
                .instance_mut(owner)
                .unwrap();
            inventory.set_collection_key_field("items", "id").unwrap();
            inventory
                .mutate_collection(
                    "items",
                    UiCollectionCommand::Insert {
                        index: 0,
                        item: UiCollectionItem {
                            id: UiItemId(204),
                            value: UiVmValue::Object(BTreeMap::from([
                                ("id".to_string(), UiVmValue::Int(204)),
                                ("name".to_string(), UiVmValue::String("Bronze Key".into())),
                            ])),
                        },
                    },
                )
                .unwrap();
            inventory.set("selected", UiVmValue::Int(204)).unwrap();
        }

        let save = source.capture_save("inventory").unwrap();
        let save = SaveFile::from_yaml(&save.to_yaml().unwrap()).unwrap();
        assert_eq!(save.runtime.ui_view_models.len(), 1);
        restored.apply_save_ui(&save).unwrap();

        let ui = restored.ui.borrow();
        let model = ui.as_ref().unwrap().view_models().instance(owner).unwrap();
        assert_eq!(model.get("selected"), Some(&UiVmValue::Int(204)));
        let items = model.collection("items").unwrap();
        assert_eq!(items.items()[0].id, UiItemId(204));
        assert_eq!(items.key_field(), Some("id"));
        assert_eq!(
            items.items()[0].value,
            UiVmValue::Object(BTreeMap::from([
                ("id".to_string(), UiVmValue::Int(204)),
                ("name".to_string(), UiVmValue::String("Bronze Key".into())),
            ]))
        );
        drop(ui);

        let mut legacy = save;
        legacy.runtime.ui_view_models.clear();
        let old_format = SaveFile::from_yaml(&legacy.to_yaml().unwrap()).unwrap();
        assert!(old_format.runtime.ui_view_models.is_empty());
    }

    /// Б6: «Загрузить сцену» в Play — контент заменён и Play продолжается
    /// (пересбор рантайма из новых пулов); путь/имя редакторской сцены
    /// сохранены. Снимок держит сессия (EditorSession.play_snapshot) — в
    /// тесте роль сессии делает w.snapshot()/restore: Stop возвращает
    /// редакторскую сцену.
    #[test]
    fn load_play_scene_swaps_content_in_play_and_stop_restores() {
        let mut w = World::from_scene(&SceneData::demo());
        w.scene_path = "assets/scenes/demo.ges".into();
        w.scene_name = "Демо".into();
        let snap = w.snapshot();
        w.start_play();
        let before = w.instances.len();
        assert!(before > 0, "демо-сцена даёт объекты");

        // «Уровень 2» — пустая сцена: замена видна по пустому контенту.
        let tmp = std::env::temp_dir().join(format!(
            "graphon_load_scene_swap_{}.ges",
            std::process::id()
        ));
        SceneData::empty()
            .save_ges(tmp.to_str().unwrap(), None)
            .unwrap();

        w.load_play_scene(tmp.to_str().unwrap());
        assert!(w.playing, "Play продолжается после смены сцены");
        assert!(w.instances.is_empty(), "контент заменён");
        assert_eq!(w.scene_path, "assets/scenes/demo.ges", "путь сохранён");
        assert_eq!(w.scene_name, "Демо");

        w.stop_play();
        w.restore(snap);
        assert_eq!(w.instances.len(), before, "снимок сессии вернул сцену");
        let _ = std::fs::remove_file(&tmp);
    }

    /// Фейд смены сцены (11-20): load-scene с «фейд, с» >0 — затемнение,
    /// своп ровно на чёрной точке (Out→In), проявление новой сцены,
    /// к финалу фейд снят и UI-альфа ноль. Мир до свопа жив.
    #[test]
    fn load_scene_fade_swaps_at_black_point() {
        use graphon_behavior::BgHost;
        let mut w = World::from_scene(&SceneData::demo());
        w.start_play();
        let before = w.instances.len();
        assert!(before > 0, "демо-сцена даёт объекты");
        // UI-рантайм нужен для проверки альфы: пустой, если у сцены нет UI.
        if w.ui.borrow().is_none() {
            *w.ui.borrow_mut() = Some(graphon_ui::UiRuntime::new(
                graphon_ui::UiDocument {
                    version: 1,
                    params: Vec::new(),
                    elements: Vec::new(),
                    animations: Vec::new(),
                },
                graphon_ui::CosmicFonts::new(),
            ));
        }

        // «Уровень 2» — пустая сцена: замена видна по пустому контенту.
        let tmp = std::env::temp_dir().join(format!(
            "graphon_load_scene_fade_{}.ges",
            std::process::id()
        ));
        SceneData::empty()
            .save_ges(tmp.to_str().unwrap(), None)
            .unwrap();

        w.load_scene_request(tmp.to_str().unwrap(), 0.5);
        assert!(w.scene_fade.is_some(), "фейд заведён");
        assert_eq!(w.instances.len(), before, "свопа ещё нет");

        // Середина Out: альфа 0.5, контент прежний.
        w.play_bg_tick(0.25);
        assert_eq!(w.instances.len(), before, "до чёрной точки — старая сцена");
        assert!(
            (w.ui.borrow().as_ref().unwrap().fade()[3] - 0.5).abs() < 1e-6,
            "альфа на середине затемнения"
        );

        // Чёрная точка: этим же тиком своп, первый кадр новой сцены — 1.0.
        w.play_bg_tick(0.25);
        assert!(w.instances.is_empty(), "своп на чёрной точке");
        assert!(
            (w.ui.borrow().as_ref().unwrap().fade()[3] - 1.0).abs() < 1e-6,
            "новая сцена под полным чёрным"
        );

        // Финал In: фейд снят, квад погашен (синтетический пустой рантайм
        // убран — None).
        w.play_bg_tick(0.5);
        assert!(w.scene_fade.is_none(), "фейд завершён");
        assert_eq!(
            w.ui.borrow().as_ref().map(|rt| rt.fade()[3]).unwrap_or(0.0),
            0.0,
            "квад погашен"
        );

        // fade 0 — прежнее мгновенное поведение (без SceneFade): тот же
        // тик свопает, фейд не заводится.
        w.load_scene_request(tmp.to_str().unwrap(), 0.0);
        assert!(w.scene_fade.is_none(), "мгновенный путь — без фейда");
        w.play_bg_tick(0.016);
        assert!(w.instances.is_empty(), "мгновенный своп тем же тиком");

        w.stop_play();
        assert!(w.scene_fade.is_none(), "стоп гасит недошедший фейд");
        let _ = std::fs::remove_file(&tmp);
    }

    /// Этап H: рекурсивный playback вложенной машины сохраняет состояния,
    /// параметры и книжки обоих уровней; transient live-подсветка не пишется.
    #[test]
    fn machine_save_round_trip_preserves_nested_playback() {
        let mut root = super::MachinePlayback::new(10);
        root.current = Some("container".into());
        root.previous = Some("idle".into());
        root.params.insert(
            "go".into(),
            crate::anim_machine::MachineParamValue::Bool(true),
        );
        root.exit_seen.insert(super::AnimSource::Clip(0), 0.25);
        root.last_transition = Some(3);
        let mut child = super::MachinePlayback::new(20);
        child.current = Some("attack".into());
        child.auto_fired.push(2);
        child.marker_seen.insert(2, 0.75);
        root.child = Some(Box::new(child));

        let saved = super::machine_to_save(&root);
        let text = serde_yaml_ng::to_string(&saved).unwrap();
        assert!(!text.contains("last_transition"));
        let decoded: super::MachineSave = serde_yaml_ng::from_str(&text).unwrap();
        let restored = super::machine_from_save(&decoded);
        assert_eq!(restored.current.as_deref(), Some("container"));
        assert_eq!(
            restored.exit_seen.get(&super::AnimSource::Clip(0)),
            Some(&0.25)
        );
        let child = restored.child.as_deref().unwrap();
        assert_eq!(child.asset, 20);
        assert_eq!(child.current.as_deref(), Some("attack"));
        assert_eq!(child.auto_fired, vec![2]);
        assert_eq!(child.marker_seen.get(&2), Some(&0.75));
        assert_eq!(restored.last_transition, None);
    }

    /// Этап H: Load догружает двухуровневую цепочку по фактическим uid,
    /// начиная с root, назначенного сценой; старые uid из сейва не нужны.
    #[test]
    fn machine_save_loads_nested_asset_by_parent_reference() {
        let dir = std::env::temp_dir().join(format!(
            "graphon_machine_nested_save_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let child_path = dir.join("child.geam");
        let grand_path = dir.join("grand.geam");
        let mut grand = crate::anim_machine::MachineAsset::new_empty();
        grand.entries.push(crate::anim_machine::MachineEntry {
            name: "hit".into(),
            clip: "hit".into(),
            ..Default::default()
        });
        std::fs::write(&grand_path, grand.to_geam_string().unwrap()).unwrap();
        let mut child = crate::anim_machine::MachineAsset::new_empty();
        child.entries.push(crate::anim_machine::MachineEntry {
            name: "attack".into(),
            submachine: Some(crate::anim_machine::MachineSubmachine {
                asset: grand_path.to_string_lossy().into_owned(),
                entry: "hit".into(),
            }),
            ..Default::default()
        });
        std::fs::write(&child_path, child.to_geam_string().unwrap()).unwrap();

        let mut world = World::from_scene_in(
            &SceneData::demo(),
            &crate::asset_ids::AssetRegistry::empty(),
        );
        let mut parent = crate::anim_machine::MachineAsset::new_empty();
        parent.entries.push(crate::anim_machine::MachineEntry {
            name: "container".into(),
            submachine: Some(crate::anim_machine::MachineSubmachine {
                asset: child_path.to_string_lossy().into_owned(),
                entry: "attack".into(),
            }),
            ..Default::default()
        });
        world.machines.insert(10, parent);
        let mut saved = super::MachinePlayback::new(999); // старый root uid
        saved.current = Some("container".into());
        let mut child = super::MachinePlayback::new(20);
        child.current = Some("attack".into());
        child.child = Some(Box::new(super::MachinePlayback::new(30)));
        saved.child = Some(Box::new(child));
        let saved = super::machine_to_save(&saved);

        world.load_saved_machine_children(&saved, 10);
        let child_uid = world
            .machine_uid_of(child_path.to_string_lossy().as_ref())
            .expect("дочерний путь зарегистрирован");
        let grand_uid = world
            .machine_uid_of(grand_path.to_string_lossy().as_ref())
            .expect("grandchild загружен по фактическому child uid");
        assert!(world
            .machines
            .get(&grand_uid)
            .unwrap()
            .entry("hit")
            .is_some());
        let mut restored = super::machine_from_save(&saved);
        world.align_nested_machine_uids(&mut restored, 10);
        assert_eq!(restored.asset, 10);
        let child = restored.child.as_deref().unwrap();
        assert_eq!(child.asset, child_uid);
        assert_eq!(child.child.as_deref().unwrap().asset, grand_uid);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
