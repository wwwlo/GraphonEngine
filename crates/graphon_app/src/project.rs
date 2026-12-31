//! Проект как сущность (ПР1): project.gproj в корне репозитория, рядом с
//! assets/ — имя проекта, стартовая сцена, список сцен билда, 16 слоёв,
//! симметричная матрица коллизий слоёв и словарь тегов (источник
//! автодополнения, без переименования по сценам). Правки проекта НЕ входят
//! в undo-историю сцены и пишутся на диск сразу (write-through, как .gmat
//! этапа 43).
//!
//! Формат — канонический YAML: serde_yaml_ng, дефолтные поля не пишутся
//! (байт-стабильные диффы, по образцу graphon_material.rs):
//!
//! ```yaml
//! name: GraphonProject
//! start_scene:
//!   uid: 12839945678901
//!   path: scenes/demo.ges
//! scenes:
//!   - uid: 12839945678901
//!     path: scenes/demo.ges
//! layers: [default, "", Игрок, Враги]
//! collision: [[true, false], [false, true]]
//! tags: [player, enemy, viewmodel]
//! ```
//!
//! Правила загрузки (fail-safe, как у настроек редактора): файла нет —
//! дефолтный проект с info-логом; битый — дефолт + текст ошибки в отчёт
//! загрузки. `GRAPHON_PROJECT=<путь>` подменяет файл (смоки/тесты).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::app::PlayerCfg;
use crate::scene::GesRef;

mod surface_profiles;
pub use surface_profiles::{SurfaceEvent, SurfacePhysics, SurfaceProfile};

/// Имя файла проекта в корне репозитория (рядом с assets/).
pub const PROJECT_FILE: &str = "project.gproj";
/// Слоёв ровно 16 (индекс u8 — в .ges, теле физики и матрице).
pub const LAYER_COUNT: usize = 16;

/// Настройки проекта (project.gproj).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ProjectSettings {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Стартовая сцена: семантика GesRef — uid в приоритете, путь фолбэк.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_scene: Option<GesRef>,
    /// User-selected material used by the Water Surface creation command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub water_material: Option<GesRef>,
    /// Сцены билда: порядок в списке — порядок в билде.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scenes: Vec<GesRef>,
    /// Имена слоёв по индексу. Пустое имя на экране — «Слой N».
    /// Чтение fail-safe: ручная правка с меньшим числом имён дополняется
    /// пустыми (не роняет файл — GUI-смоук 2026-10-31).
    #[serde(
        default = "default_layers",
        skip_serializing_if = "is_default_layers",
        deserialize_with = "de_layers"
    )]
    pub layers: [String; LAYER_COUNT],
    /// Симметричная матрица коллизий: collision[a][b] — сталкиваются ли
    /// слои. Дефолт — все true (поле не пишется). Чтение fail-safe:
    /// короткие ряды/столбцы дополняются дефолтом (true).
    #[serde(
        default = "default_collision",
        skip_serializing_if = "is_default_collision",
        deserialize_with = "de_collision"
    )]
    pub collision: [[bool; LAYER_COUNT]; LAYER_COUNT],
    /// Словарь тегов: источник автодополнения, переименования по сценам
    /// нет — теги остаются свободными строками в .ges.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Настройки сборки игры (Б4): папка вывода и версия. Пустые — дефолты
    /// (папка «build», версия из имени проекта), в файл не пишутся.
    #[serde(default, skip_serializing_if = "BuildSettings::is_default")]
    pub build: BuildSettings,
    /// Simulation LOD opt-in; legacy alife key is accepted.
    #[serde(
        default,
        rename = "simulation",
        alias = "alife",
        skip_serializing_if = "graphon_simulation::SimulationConfig::is_default"
    )]
    pub alife: graphon_simulation::SimulationConfig,
    /// Аудио-микшер: шины/группы источников (множитель громкости поверх
    /// master_gain). Пустой список — дефолт, в файл не пишется.
    #[serde(default, skip_serializing_if = "AudioMixerSettings::is_default")]
    pub audio: AudioMixerSettings,
    /// Звуковые поверхности: стабильные строковые ID и наборы шагов.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub surfaces: Vec<SurfaceDefinition>,
    /// Поверхность, если объект/submesh не переопределил её.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default_surface: String,
    /// Соответствие каналов Vertex paint R/G/B/A → surface ID.
    #[serde(
        default,
        skip_serializing_if = "is_default_vertex_surfaces",
        deserialize_with = "de_vertex_surfaces"
    )]
    pub vertex_surfaces: [String; 4],
    /// Бюджеты запросов и one-shot голосов шагов.
    #[serde(default, skip_serializing_if = "FootstepAudioSettings::is_default")]
    pub footsteps: FootstepAudioSettings,
    /// Активная карта ввода Play: rel-путь .geim от корня assets
    /// ("input/default.geim"). Не задана — встроенный дефолт (бывший
    /// хардкод действий/осей), в файл не пишется.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_map: Option<String>,
    /// Кастомный курсор игры: rel-путь PNG/.gtex от корня assets. Пусто —
    /// системный курсор (в файл не пишется). Смена в рантайме — нода
    /// ui-set-cursor; показ в Play — нода ui-cursor-captured.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cursor: String,
    /// Хот-спот курсора проекта в пикселях картинки (точка клика).
    #[serde(default, skip_serializing_if = "is_zero_hotspot")]
    pub cursor_hotspot: [i32; 2],
}

fn is_zero_hotspot(h: &[i32; 2]) -> bool {
    h == &[0, 0]
}

/// Сборка/публикация (Б4): читается сборщиком (Б2–Б3) и фоновой сборкой
/// плеера. Правится в окне «Проект», пишется write-through в project.gproj.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct BuildSettings {
    /// Куда собирать игру. Пусто — «build» рядом с project.gproj.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output_dir: String,
    /// Версия билда: уходит в build manifest и (Б5) ресурсы exe.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    /// Конфиг плеера: package кладёт его в билд как data/player.cfg,
    /// когда хоть одно поле не дефолтное (Б5).
    #[serde(default, skip_serializing_if = "PlayerCfg::is_default")]
    pub player: PlayerCfg,
}

impl Default for BuildSettings {
    fn default() -> Self {
        Self {
            output_dir: String::new(),
            version: String::new(),
            player: PlayerCfg::default(),
        }
    }
}

impl BuildSettings {
    pub fn is_default(v: &Self) -> bool {
        v.output_dir.is_empty() && v.version.is_empty() && v.player.is_default()
    }

    /// Папка сборки: настройка или дефолт.
    pub fn output_dir(&self) -> &str {
        if self.output_dir.is_empty() {
            "build"
        } else {
            &self.output_dir
        }
    }
}

/// Одна шина аудио-микшера: множитель громкости группы источников
/// (применяется к AL_GAIN каждого источника шины). Имя — строковой
/// ключ: источники ссылаются на шину по имени из .ges/нод, удалённая
/// или переименованная «чужими» сценами шина даёт фолбэк 1.0.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct AudioBus {
    pub name: String,
    /// Линейный множитель (кламп UI 0..=2, рантайм — max(0.0)).
    #[serde(default = "default_bus_gain")]
    pub gain: f32,
    /// «M»: источники шины звучат с громкостью 0 (флаг хранится,
    /// слайдер не трогаем — как в микшерах DAW).
    #[serde(default)]
    pub muted: bool,
}

pub fn default_bus_gain() -> f32 {
    1.0
}

impl AudioBus {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            gain: 1.0,
            muted: false,
        }
    }

    /// Эффективный множитель шины: mute глушит целиком.
    pub fn effective_gain(&self) -> f32 {
        if self.muted {
            0.0
        } else {
            self.gain.max(0.0)
        }
    }
}

/// Секция `audio` project.gproj: список шин микшера. Глобального
/// «Мастера» здесь нет — это существующий master_gain (listener AL_GAIN);
/// источник без шины (пустое имя) звучит напрямую в мастер.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct AudioMixerSettings {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buses: Vec<AudioBus>,
}

impl AudioMixerSettings {
    pub fn is_default(v: &Self) -> bool {
        v.buses.is_empty()
    }

    /// Множитель шины по имени: пустое/неизвестное — 1.0 (мастер-прямой).
    pub fn gain_of(&self, bus: &str) -> f32 {
        if bus.is_empty() {
            return 1.0;
        }
        self.buses
            .iter()
            .find(|b| b.name == bus)
            .map(|b| b.effective_gain())
            .unwrap_or(1.0)
    }
}

fn default_one_f32() -> f32 {
    1.0
}

fn is_one_f32(v: &f32) -> bool {
    *v == 1.0
}

fn is_zero_f32(v: &f32) -> bool {
    *v == 0.0
}

fn default_step_ref_distance() -> f32 {
    2.0
}

fn is_default_step_ref_distance(v: &f32) -> bool {
    *v == default_step_ref_distance()
}

fn default_step_max_distance() -> f32 {
    30.0
}

fn is_default_step_max_distance(v: &f32) -> bool {
    *v == default_step_max_distance()
}

/// Один WAV/OGG/MP3/FLAC в наборе шагов поверхности.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SurfaceClip {
    pub source: GesRef,
    /// Относительная частота выбора в shuffle bag.
    #[serde(default = "default_one_f32", skip_serializing_if = "is_one_f32")]
    pub weight: f32,
    #[serde(default = "default_one_f32", skip_serializing_if = "is_one_f32")]
    pub gain: f32,
    #[serde(default = "default_one_f32", skip_serializing_if = "is_one_f32")]
    pub pitch: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub trim_start: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub trim_end: f32,
}

/// Набор вариантов одного действия на поверхности.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SurfaceSoundSet {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clips: Vec<SurfaceClip>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub bus: String,
    #[serde(default = "default_one_f32", skip_serializing_if = "is_one_f32")]
    pub gain: f32,
    #[serde(default = "default_one_f32", skip_serializing_if = "is_one_f32")]
    pub pitch: f32,
    /// Доли ±1: 0.05 означает диапазон 0.95..1.05 от базового значения.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub gain_variation: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub pitch_variation: f32,
    #[serde(
        default = "default_step_ref_distance",
        skip_serializing_if = "is_default_step_ref_distance"
    )]
    pub reference_distance: f32,
    #[serde(
        default = "default_step_max_distance",
        skip_serializing_if = "is_default_step_max_distance"
    )]
    pub max_distance: f32,
}

impl Default for SurfaceSoundSet {
    fn default() -> Self {
        Self {
            clips: Vec::new(),
            bus: String::new(),
            gain: 1.0,
            pitch: 1.0,
            gain_variation: 0.0,
            pitch_variation: 0.0,
            reference_distance: default_step_ref_distance(),
            max_distance: default_step_max_distance(),
        }
    }
}

impl SurfaceSoundSet {
    pub fn is_default(v: &Self) -> bool {
        *v == Self::default()
    }
}

/// Звуки walk/run/land одной физической поверхности.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct SurfaceDefinition {
    pub name: String,
    #[serde(default, skip_serializing_if = "SurfaceProfile::is_empty")]
    pub profile: SurfaceProfile,
    #[serde(default, skip_serializing_if = "SurfaceSoundSet::is_default")]
    pub walk: SurfaceSoundSet,
    #[serde(default, skip_serializing_if = "SurfaceSoundSet::is_default")]
    pub run: SurfaceSoundSet,
    #[serde(default, skip_serializing_if = "SurfaceSoundSet::is_default")]
    pub land: SurfaceSoundSet,
}

fn default_footstep_query_distance() -> f32 {
    40.0
}

fn is_default_footstep_query_distance(v: &f32) -> bool {
    *v == default_footstep_query_distance()
}

fn default_footstep_frame_voices() -> usize {
    8
}

fn is_default_footstep_frame_voices(v: &usize) -> bool {
    *v == default_footstep_frame_voices()
}

fn default_footstep_voices() -> usize {
    12
}

fn is_default_footstep_voices(v: &usize) -> bool {
    *v == default_footstep_voices()
}

/// Ограничения стоимости footsteps; нули отключают соответствующий предел.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FootstepAudioSettings {
    #[serde(
        default = "default_footstep_query_distance",
        skip_serializing_if = "is_default_footstep_query_distance"
    )]
    pub max_query_distance: f32,
    #[serde(
        default = "default_footstep_frame_voices",
        skip_serializing_if = "is_default_footstep_frame_voices"
    )]
    pub max_new_voices_per_frame: usize,
    #[serde(
        default = "default_footstep_voices",
        skip_serializing_if = "is_default_footstep_voices"
    )]
    pub max_voices: usize,
}

impl Default for FootstepAudioSettings {
    fn default() -> Self {
        Self {
            max_query_distance: default_footstep_query_distance(),
            max_new_voices_per_frame: default_footstep_frame_voices(),
            max_voices: default_footstep_voices(),
        }
    }
}

impl FootstepAudioSettings {
    pub fn is_default(v: &Self) -> bool {
        *v == Self::default()
    }
}

fn is_default_vertex_surfaces(v: &[String; 4]) -> bool {
    v.iter().all(String::is_empty)
}

pub fn default_layers() -> [String; LAYER_COUNT] {
    let mut l = std::array::from_fn(|_| String::new());
    l[0] = "default".to_string();
    l
}

pub fn is_default_layers(v: &[String; LAYER_COUNT]) -> bool {
    *v == default_layers()
}

pub fn default_collision() -> [[bool; LAYER_COUNT]; LAYER_COUNT] {
    [[true; LAYER_COUNT]; LAYER_COUNT]
}

/// Fail-safe чтение слоёв: Vec любой длины → ровно 16 (обрезка/дополнение).
fn de_layers<'de, D>(d: D) -> Result<[String; LAYER_COUNT], D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v: Vec<String> = Vec::deserialize(d)?;
    let mut v = v;
    v.truncate(LAYER_COUNT);
    v.resize(LAYER_COUNT, String::new());
    Ok(v.try_into().unwrap_or_else(|_| unreachable!("длина выше")))
}

/// Fail-safe чтение палитры поверхностей: любая длина → ровно RGBA.
fn de_vertex_surfaces<'de, D>(d: D) -> Result<[String; 4], D::Error>
where
    D: serde::Deserializer<'de>,
{
    let mut values = Vec::<String>::deserialize(d)?;
    values.truncate(4);
    values.resize(4, String::new());
    Ok(values
        .try_into()
        .unwrap_or_else(|_| unreachable!("длина RGBA")))
}

/// Fail-safe чтение матрицы: ряды/столбцы короче 16 дополняются дефолтом.
fn de_collision<'de, D>(d: D) -> Result<[[bool; LAYER_COUNT]; LAYER_COUNT], D::Error>
where
    D: serde::Deserializer<'de>,
{
    let rows: Vec<Vec<bool>> = Vec::deserialize(d)?;
    let mut out = default_collision();
    for (a, row) in rows.iter().take(LAYER_COUNT).enumerate() {
        for (b, on) in row.iter().take(LAYER_COUNT).enumerate() {
            out[a][b] = *on;
        }
    }
    Ok(out)
}

pub fn is_default_collision(v: &[[bool; LAYER_COUNT]; LAYER_COUNT]) -> bool {
    v.iter().all(|row| row.iter().all(|b| *b))
}

impl Default for ProjectSettings {
    fn default() -> Self {
        Self {
            name: String::new(),
            start_scene: None,
            water_material: None,
            scenes: Vec::new(),
            layers: default_layers(),
            collision: default_collision(),
            tags: Vec::new(),
            build: BuildSettings::default(),
            alife: graphon_simulation::SimulationConfig::default(),
            audio: AudioMixerSettings::default(),
            surfaces: Vec::new(),
            default_surface: String::new(),
            vertex_surfaces: std::array::from_fn(|_| String::new()),
            footsteps: FootstepAudioSettings::default(),
            input_map: None,
            cursor: String::new(),
            cursor_hotspot: [0, 0],
        }
    }
}

impl ProjectSettings {
    /// Имя слоя для UI: пустое имя — «Слой N» (индекс как в матрице).
    pub fn layer_label(&self, i: usize) -> String {
        match self.layers.get(i) {
            Some(n) if !n.is_empty() => n.clone(),
            _ => format!("Слой {i}"),
        }
    }

    /// Сталкиваются ли слои a и b (матрица симметрична — читаем [a][b]).
    pub fn layers_collide(&self, a: u8, b: u8) -> bool {
        self.collision[a as usize][b as usize]
    }

    /// Строка матрицы слоя в битмаску (ПР3): бит b = collision[layer][b].
    /// Лучи/капсулы с этой маской видят только отмеченные слои.
    pub fn layer_bitmask(&self, layer: u8) -> u16 {
        let mut mask = 0u16;
        for (b, on) in self.collision[layer as usize].iter().enumerate() {
            if *on {
                mask |= 1 << b;
            }
        }
        mask
    }

    /// Матрица целиком строками-битмасками (старт Play передаёт её ядру).
    pub fn layer_bitmasks(&self) -> [u16; LAYER_COUNT] {
        std::array::from_fn(|i| self.layer_bitmask(i as u8))
    }

    /// Уникальные ссылки всех наборов поверхностей для preload/build closure.
    pub fn surface_audio_refs(&self) -> Vec<GesRef> {
        let mut out = Vec::new();
        for set in self
            .surfaces
            .iter()
            .flat_map(|s| [&s.walk, &s.run, &s.land, &s.profile.impact])
        {
            for clip in &set.clips {
                if (clip.source.uid == 0 && clip.source.path.is_empty())
                    || out
                        .iter()
                        .any(|r: &GesRef| r.uid == clip.source.uid && r.path == clip.source.path)
                {
                    continue;
                }
                out.push(clip.source.clone());
            }
        }
        out
    }

    /// Каноническая форма: serde_yaml_ng — байт-стабильные диффы.
    pub fn to_gproj_string(&self) -> Result<String, serde_yaml_ng::Error> {
        serde_yaml_ng::to_string(self)
    }

    /// Парсинг + нормализация: матрица коллизий симметрична — ручная правка
    /// файла не может оставить (a,b)=(b,a) в рассинхроне (fail-safe: OR).
    pub fn from_gproj_str(s: &str) -> Result<Self, serde_yaml_ng::Error> {
        let mut p: Self = serde_yaml_ng::from_str(s)?;
        for a in 0..LAYER_COUNT {
            for b in (a + 1)..LAYER_COUNT {
                let v = p.collision[a][b] || p.collision[b][a];
                p.collision[a][b] = v;
                p.collision[b][a] = v;
            }
        }
        Ok(p)
    }

    /// Write-through на диск (правки проекта не ждут сохранения сцены).
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let text = self
            .to_gproj_string()
            .map_err(|e| format!("{path:?}: сериализация: {e}"))?;
        std::fs::write(path, text).map_err(|e| format!("{path:?}: запись: {e}"))
    }

    /// Загрузка файла проекта. Файла нет — дефолт + info-лог (файл
    /// материализуется первой правкой, write-through); битый/нечитаемый —
    /// дефолт + текст ошибки для окна отчёта загрузки.
    pub fn load(path: &Path) -> (Self, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(text) => match Self::from_gproj_str(&text) {
                Ok(p) => (p, None),
                Err(e) => (Self::default(), Some(format!("{}: {e}", path.display()))),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                log::info!("{} не найден — дефолтный проект", path.display());
                (Self::default(), None)
            }
            Err(e) => (Self::default(), Some(format!("{}: {e}", path.display()))),
        }
    }
}

/// Разрешить ссылку на сцену в путь относительно корня assets/ (ПР4):
/// uid в приоритете (как у ассетов), путь — фолбэк. None — ссылка пуста.
pub fn resolve_scene_path(r: &GesRef, assets: &crate::asset_ids::AssetRegistry) -> Option<String> {
    if r.uid != 0 {
        if let Some(p) = assets.path_of(r.uid) {
            return Some(p.to_string());
        }
    }
    if r.path.is_empty() {
        None
    } else {
        Some(r.path.clone())
    }
}

/// Путь сцены билда в полный путь файла (assets/…), как ждёт загрузчик.
pub fn scene_file_path(rel_or_abs: &str) -> String {
    let p = std::path::Path::new(rel_or_abs);
    if p.is_absolute() || rel_or_abs.replace('\\', "/").starts_with("assets/") {
        rel_or_abs.to_string()
    } else {
        format!("{}/{}", crate::content_browser::ROOT, rel_or_abs)
    }
}

/// Валидация иерархического имени тега (GameplayTags-модель): сегменты
/// через точку, каждый непустой, без пробелов и запятых (имя тега — не
/// свободная фраза). Потолок длины — имя живёт в чипах и ComboBox.
pub fn tag_path_valid(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 64
        && tag
            .split('.')
            .all(|s| !s.is_empty() && !s.contains(char::is_whitespace) && !s.contains(','))
}

/// Совпадение тега с запросом (семантика префиксов): точное равенство
/// или, в иерархическом режиме, тег под префиксом запроса — «ai.enemy»
/// захватывает «ai.enemy.ranged», но не «ai.enemy2» (граница по точке).
pub fn tag_matches(query: &str, tag: &str, include_children: bool) -> bool {
    if tag == query {
        return true;
    }
    include_children
        && tag.len() > query.len()
        && tag.starts_with(query)
        && tag.as_bytes()[query.len()] == b'.'
}

/// Теги сцены вне словаря проекта (закрытый реестр) — строки для
/// сводки предупреждений загрузки. Сканирует ВСЕ виды сущностей
/// (теги несут объекты, огни, камеры, пустышки, эмиттеры, частицы,
/// декали, пост-вольюмы).
pub fn unknown_scene_tags(
    scene: &crate::scene::SceneData,
    project: &ProjectSettings,
) -> Vec<String> {
    let mut unknown: Vec<String> = Vec::new();
    let mut check = |tags: &[String]| {
        for t in tags {
            let known = project.tags.iter().any(|r| r == t);
            if !known && !unknown.contains(t) {
                unknown.push(t.clone());
            }
        }
    };
    for o in &scene.objects {
        check(&o.tags);
    }
    for l in &scene.lights {
        check(&l.tags);
    }
    for c in &scene.cameras {
        check(&c.tags);
    }
    for g in &scene.groups {
        check(&g.tags);
    }
    for e in &scene.audio {
        check(&e.tags);
    }
    for p in &scene.particles {
        check(&p.tags);
    }
    for d in &scene.decals {
        check(&d.tags);
    }
    for v in &scene.post_volumes {
        check(&v.tags);
    }
    unknown
        .iter()
        .map(|t| format!("тег «{t}» не в словаре проекта — HasTag/FindByTag дадут пусто"))
        .collect()
}

/// Валидация ссылок проекта при открытии (ПР4): неразрешённый uid сцены —
/// предупреждение в сводку загрузки (путь-фолбэк читается, но автор видит).
pub fn validate_refs(p: &ProjectSettings, assets: &crate::asset_ids::AssetRegistry) -> Vec<String> {
    let mut out = Vec::new();
    let mut check = |r: &GesRef, what: &str| {
        if r.uid != 0 && assets.path_of(r.uid).is_none() {
            out.push(format!(
                "{what} «{}»: uid {} не разрешён в assets — работает путь",
                r.path, r.uid
            ));
        }
    };
    if let Some(s) = &p.start_scene {
        check(s, "Стартовая сцена");
    }
    if let Some(material) = &p.water_material {
        check(material, "Материал воды");
    }
    for s in &p.scenes {
        check(s, "Сцена билда");
    }
    for surface in &p.surfaces {
        for set in [&surface.walk, &surface.run, &surface.land, &surface.profile.impact] {
            for clip in &set.clips {
                check(&clip.source, "Звук поверхности");
            }
        }
    }
    out
}

/// Путь по умолчанию: project.gproj рядом с assets/.
pub fn default_project_path() -> PathBuf {
    Path::new(crate::asset_ids::ASSETS_ROOT)
        .parent()
        .map(|p| p.join(PROJECT_FILE))
        .unwrap_or_else(|| PROJECT_FILE.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn water_material_project_roundtrip() {
        let project = ProjectSettings {
            water_material: Some(GesRef {
                uid: 42,
                path: "materials/custom.gmat".into(),
            }),
            ..Default::default()
        };
        let serialized = serde_yaml_ng::to_string(&project).unwrap();
        let restored: ProjectSettings = serde_yaml_ng::from_str(&serialized).unwrap();
        assert_eq!(restored.water_material, project.water_material);
        let old: ProjectSettings = serde_yaml_ng::from_str("{}").unwrap();
        assert!(old.water_material.is_none());
    }

    fn rich_project() -> ProjectSettings {
        let mut p = ProjectSettings {
            name: "GraphonProject".to_string(),
            start_scene: Some(GesRef {
                uid: 42,
                path: "scenes/demo.ges".into(),
            }),
            scenes: vec![
                GesRef {
                    uid: 42,
                    path: "scenes/demo.ges".into(),
                },
                GesRef {
                    uid: 0,
                    path: "scenes/level2.ges".into(),
                },
            ],
            tags: vec!["player".into(), "enemy".into()],
            input_map: Some("input/default.geim".into()),
            ..Default::default()
        };
        p.layers[2] = "Игрок".to_string();
        p.layers[3] = "Враги".to_string();
        // Одна выключенная пара — зеркалим руками, как пишет UI.
        p.collision[2][3] = false;
        p.collision[3][2] = false;
        p
    }

    /// Каноничность: round-trip бит-в-байт, дефолтные поля не пишутся.
    #[test]
    fn gproj_round_trip_is_canonical() {
        let p = rich_project();
        let text = p.to_gproj_string().unwrap();
        let parsed = ProjectSettings::from_gproj_str(&text).unwrap();
        assert_eq!(parsed, p, "round-trip не меняет модель");
        let text2 = parsed.to_gproj_string().unwrap();
        assert_eq!(text, text2, "каноническая форма бит-в-бит стабильна");
        assert!(text.contains("name: GraphonProject"));
        assert!(text.contains("start_scene:") && text.contains("uid: 42"));
        assert!(text.contains("Игрок") && text.contains("Враги"));
        assert!(text.contains("player") && text.contains("enemy"));
        assert!(
            text.contains("input_map: input/default.geim"),
            "карта ввода пишется: {text}"
        );
    }

    /// Дефолтный проект не пишет лишнего: все поля — дефолты, YAML пустой.
    #[test]
    fn gproj_default_writes_nothing() {
        let text = ProjectSettings::default().to_gproj_string().unwrap();
        assert_eq!(
            text.trim(),
            "{}",
            "дефолт сериализуется в пустую мапу: {text}"
        );
        assert!(!text.contains("layers") && !text.contains("collision"));
        // Матрица/слои дефолта читаются обратно без полей.
        let parsed = ProjectSettings::from_gproj_str(&text).unwrap();
        assert_eq!(parsed, ProjectSettings::default());
        // Б5: player-секция дефолта не пишется; не-дефолтная — round-trip.
        let mut p = ProjectSettings::default();
        p.build.player.autosave_on_exit = true;
        let text = p.to_gproj_string().unwrap();
        assert!(
            text.contains("autosave_on_exit: true"),
            "player-секция пишется: {text}"
        );
        let parsed = ProjectSettings::from_gproj_str(&text).unwrap();
        assert!(parsed.build.player.autosave_on_exit);
        assert!(!parsed.build.player.continue_last_save);
    }

    #[test]
    fn gproj_alife_opt_in_round_trip_and_legacy_default() {
        let old = ProjectSettings::from_gproj_str("name: Legacy").unwrap();
        assert!(!old.alife.is_enabled());
        assert!(!old.to_gproj_string().unwrap().contains("simulation:"));
        assert!(!old.to_gproj_string().unwrap().contains("alife:"));
        let enabled =
            ProjectSettings::from_gproj_str("name: New\nalife:\n  enabled: true\n  seed: 123\n")
                .unwrap();
        assert!(enabled.alife.is_enabled());
        assert_eq!(enabled.alife.seed(), 123);
        let canonical = enabled.to_gproj_string().unwrap();
        assert!(canonical.contains("simulation:"));
        assert!(!canonical.contains("alife:"));
        assert_eq!(
            ProjectSettings::from_gproj_str(&canonical).unwrap().alife,
            enabled.alife
        );
        assert!(ProjectSettings::from_gproj_str(
            "alife: { enabled: true }\nsimulation: { enabled: false }"
        )
        .is_err());
        let serialized = enabled.to_gproj_string().unwrap();
        assert_eq!(
            ProjectSettings::from_gproj_str(&serialized).unwrap(),
            enabled
        );
    }

    #[test]
    fn gproj_alife_invalid_values_report_error() {
        let err = ProjectSettings::from_gproj_str("alife:\n  enabled: true\n  tick_micros: 0\n")
            .unwrap_err();
        assert!(err.to_string().contains("simulation.tick_micros"));
        assert!(ProjectSettings::from_gproj_str("alife:\n  tick_micros: .nan").is_err());
    }

    /// Отсутствующий файл — дефолтный проект без ошибки.
    #[test]
    fn missing_file_gives_silent_default() {
        let path = std::env::temp_dir().join(format!(
            "graphon_gproj_missing_{}_{}.gproj",
            std::process::id(),
            "test"
        ));
        let _ = std::fs::remove_file(&path);
        let (p, err) = ProjectSettings::load(&path);
        assert_eq!(p, ProjectSettings::default());
        assert!(err.is_none(), "нет файла — не ошибка: {err:?}");
    }

    /// Битый файл — дефолтный проект + текст ошибки для окна отчёта.
    #[test]
    fn broken_file_reports_error() {
        let path =
            std::env::temp_dir().join(format!("graphon_gproj_broken_{}.gproj", std::process::id()));
        std::fs::write(&path, "{{{ не yaml").unwrap();
        let (p, err) = ProjectSettings::load(&path);
        let _ = std::fs::remove_file(&path);
        assert_eq!(p, ProjectSettings::default(), "битый файл — дефолт");
        let err = err.expect("ошибка заполнена");
        assert!(err.contains("graphon_gproj_broken"), "{err}");
    }

    /// Матрица коллизий симметрична: ручная правка (a,b) без (b,a)
    /// нормализуется OR-ом при загрузке.
    #[test]
    fn collision_matrix_normalizes_symmetric() {
        // Асимметричный ввод: (1,5)=false, (5,1)=true — fail-safe OR
        // оставляет коллизию включённой: оба true.
        let mut hand = ProjectSettings::default();
        hand.collision[1][5] = false;
        hand.collision[5][1] = true;
        let parsed = ProjectSettings::from_gproj_str(&hand.to_gproj_string().unwrap()).unwrap();
        assert!(
            parsed.collision[1][5] && parsed.collision[5][1],
            "OR-симметрия"
        );
        // Симметричный ввод не меняется.
        let mut p = ProjectSettings::default();
        p.collision[1][5] = false;
        p.collision[5][1] = false;
        let parsed2 = ProjectSettings::from_gproj_str(&p.to_gproj_string().unwrap()).unwrap();
        assert!(!parsed2.collision[1][5] && !parsed2.collision[5][1]);
    }

    /// Имена слоёв: слой 0 — «default», пустое имя — «Слой N».
    #[test]
    fn layer_labels() {
        let p = ProjectSettings::default();
        assert_eq!(p.layer_label(0), "default");
        assert_eq!(p.layer_label(1), "Слой 1");
        assert_eq!(p.layer_label(15), "Слой 15");
        assert!(p.layers_collide(0, 15), "дефолт матрицы — всё true");
    }

    /// GUI-смоук 2026-10-31: ручная правка с короткими массивами не роняет
    /// файл — слои дополняются пустыми, матрица — дефолтом (true).
    #[test]
    fn short_arrays_read_fail_safe() {
        let text = r#"
name: Ручная правка
layers: [default, "", Игрок]
collision:
  - [true, false]
  - [false]
"#;
        let p = ProjectSettings::from_gproj_str(text).unwrap();
        assert_eq!(p.name, "Ручная правка");
        assert_eq!(p.layers[0], "default");
        assert_eq!(p.layers[2], "Игрок");
        assert_eq!(p.layers[3], "", "дополнено пустым");
        assert_eq!(p.layers[15], "");
        assert!(!p.collision[0][1], "заданное читается");
        assert!(p.collision[0][2], "не заданное — дефолт true");
        assert!(p.collision[5][5], "вне рядов — дефолт true");
        // Канонический вывод после чтения стабилен.
        let p2 = ProjectSettings::from_gproj_str(&p.to_gproj_string().unwrap()).unwrap();
        assert_eq!(p, p2, "round-trip после fail-safe чтения");
    }

    /// ПР4: валидация ссылок — неразрешённый uid предупреждает
    /// (путь-фолбэк читается), uid 0 — авторский путь, без варнинга.
    #[test]
    fn validate_refs_warns_on_unknown_uid() {
        let mut p = ProjectSettings::default();
        p.start_scene = Some(GesRef {
            uid: 12345,
            path: "scenes/gone.ges".into(),
        });
        p.scenes.push(GesRef {
            uid: 0,
            path: "scenes/ok.ges".into(),
        });
        let w = validate_refs(&p, &crate::asset_ids::AssetRegistry::empty());
        assert_eq!(w.len(), 1, "один неразрешённый uid: {w:?}");
        assert!(w[0].contains("12345"), "uid в тексте: {}", w[0]);
        assert!(w[0].contains("Стартовая"), "роль в тексте: {}", w[0]);
        // Пустой проект — чисто.
        assert!(validate_refs(
            &ProjectSettings::default(),
            &crate::asset_ids::AssetRegistry::empty()
        )
        .is_empty());
    }

    /// Аудио-микшер: шины round-trip'ят, дефолт (пустой список) в файл
    /// не пишется, mute/gain читаются обратно канонично.
    #[test]
    fn gproj_audio_buses_round_trip() {
        let mut p = ProjectSettings::default();
        p.audio.buses = vec![
            AudioBus::new("Музыка"),
            AudioBus {
                name: "SFX".into(),
                gain: 0.65,
                muted: true,
            },
        ];
        let text = p.to_gproj_string().unwrap();
        assert!(text.contains("audio:") && text.contains("buses:"), "{text}");
        assert!(text.contains("Музыка") && text.contains("SFX"));
        assert!(text.contains("muted: true"));
        let parsed = ProjectSettings::from_gproj_str(&text).unwrap();
        assert_eq!(parsed, p, "round-trip не меняет шины");
        assert_eq!(parsed.audio.gain_of("SFX"), 0.0, "mute → 0");
        assert_eq!(parsed.audio.gain_of("Музыка"), 1.0);
        assert_eq!(parsed.audio.gain_of(""), 1.0, "прямой в мастер");
        assert_eq!(parsed.audio.gain_of("нет такой"), 1.0, "фолбэк");
        // Каноническая стабильность.
        assert_eq!(parsed.to_gproj_string().unwrap(), text);
        // Дефолтный микшер не пишет секцию.
        let d = ProjectSettings::default().to_gproj_string().unwrap();
        assert!(!d.contains("audio"), "{d}");
    }

    /// Каталог поверхностей: клипы/палитра/бюджеты round-trip'ят, дефолты не
    /// загрязняют старый project.gproj, ссылки собираются без дубликатов.
    #[test]
    fn project_surfaces_round_trip_and_skip() {
        let clip = |path: &str| SurfaceClip {
            source: GesRef {
                uid: 0,
                path: path.into(),
            },
            weight: 1.0,
            gain: 1.0,
            pitch: 1.0,
            trim_start: 0.0,
            trim_end: 0.0,
        };
        let mut p = ProjectSettings::default();
        p.default_surface = "concrete".into();
        p.vertex_surfaces = ["soil".into(), "grass".into(), "rock".into(), "sand".into()];
        p.surfaces = vec![SurfaceDefinition {
            name: "concrete".into(),
            profile: SurfaceProfile::default(),
            walk: SurfaceSoundSet {
                clips: vec![clip("sounds/step_a.wav"), clip("sounds/step_b.wav")],
                bus: "SFX".into(),
                gain: 0.8,
                gain_variation: 0.1,
                pitch_variation: 0.05,
                ..Default::default()
            },
            run: SurfaceSoundSet::default(),
            land: SurfaceSoundSet {
                clips: vec![clip("sounds/step_a.wav")],
                ..Default::default()
            },
        }];
        p.footsteps.max_new_voices_per_frame = 5;
        let text = p.to_gproj_string().unwrap();
        assert!(text.contains("default_surface: concrete"), "{text}");
        assert!(text.contains("vertex_surfaces:"), "{text}");
        assert!(text.contains("gain_variation: 0.1"), "{text}");
        assert!(text.contains("max_new_voices_per_frame: 5"), "{text}");
        assert!(!text.contains("run:"), "пустой набор не пишется: {text}");
        let parsed = ProjectSettings::from_gproj_str(&text).unwrap();
        assert_eq!(parsed, p);
        assert_eq!(parsed.to_gproj_string().unwrap(), text);
        assert_eq!(
            parsed.surface_audio_refs().len(),
            2,
            "дубликат WAV исключён"
        );
        assert_eq!(parsed.surface_definition("concrete"), p.surfaces.first());

        let defaults = ProjectSettings::default().to_gproj_string().unwrap();
        assert!(!defaults.contains("surfaces:"), "{defaults}");
        assert!(!defaults.contains("default_surface:"), "{defaults}");
        assert!(!defaults.contains("vertex_surfaces:"), "{defaults}");
        assert!(!defaults.contains("footsteps:"), "{defaults}");
    }

    #[test]
    fn vertex_surfaces_short_array_is_fail_safe() {
        let p = ProjectSettings::from_gproj_str("name: Сохранён\nvertex_surfaces: [soil, grass]\n")
            .unwrap();
        assert_eq!(p.name, "Сохранён");
        assert_eq!(
            p.vertex_surfaces,
            [
                String::from("soil"),
                String::from("grass"),
                String::new(),
                String::new()
            ]
        );
        let long =
            ProjectSettings::from_gproj_str("vertex_surfaces: [a, b, c, d, ignored]\n").unwrap();
        assert_eq!(
            long.vertex_surfaces,
            [
                String::from("a"),
                String::from("b"),
                String::from("c"),
                String::from("d")
            ]
        );
    }

    #[test]
    fn surface_audio_refs_accepts_uid_only() {
        let mut p = ProjectSettings::default();
        p.surfaces.push(SurfaceDefinition {
            name: "test".into(),
            walk: SurfaceSoundSet {
                clips: vec![SurfaceClip {
                    source: GesRef {
                        uid: 77,
                        path: String::new(),
                    },
                    weight: 1.0,
                    gain: 1.0,
                    pitch: 1.0,
                    trim_start: 0.0,
                    trim_end: 0.0,
                }],
                ..Default::default()
            },
            ..Default::default()
        });
        let refs = p.surface_audio_refs();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].uid, 77);
    }

    /// gain_of: mute глушит, отрицательный gain зажат в 0, неизвестное
    /// имя — нейтральный 1.0 (удалённая шина не должна глушить сцену).
    #[test]
    fn bus_gain_semantics() {
        let mut m = AudioMixerSettings::default();
        m.buses.push(AudioBus {
            name: "громкая".into(),
            gain: -3.0,
            muted: false,
        });
        m.buses.push(AudioBus {
            name: "тихая".into(),
            gain: 0.4,
            muted: true,
        });
        assert_eq!(m.gain_of("громкая"), 0.0, "отрицательный зажат");
        assert_eq!(m.gain_of("тихая"), 0.0, "mute → 0");
        assert_eq!(m.gain_of(""), 1.0);
        assert_eq!(m.gain_of("пропавшая"), 1.0);
    }

    /// Иерархические имена тегов: сегменты через точку, без пробелов/запятых,
    /// без пустых сегментов (двойные точки, ведущая/хвостовая точка).
    #[test]
    fn tag_path_valid_boundaries() {
        for ok in ["player", "ai.enemy.ranged", "a", "оружие.ствол"] {
            assert!(tag_path_valid(ok), "должно проходить: {ok:?}");
        }
        for bad in [
            "",
            ".",
            "..",
            "a..b",
            ".a",
            "a.",
            "a b",
            " a",
            "a ",
            "a,b",
            "a,\tb",
            &"x".repeat(65),
        ] {
            assert!(!tag_path_valid(bad), "должно отвергаться: {bad:?}");
        }
    }

    /// Семантика префиксов: иерархический режим захватывает потомков по
    /// точке-границе, точный — нет; «ai.enemy» не трогает «ai.enemy2».
    #[test]
    fn tag_matches_prefix_semantics() {
        use tag_matches as m;
        assert!(m("ai.enemy", "ai.enemy", false));
        assert!(!m("ai.enemy", "ai.enemy.ranged", false), "точный режим");
        assert!(m("ai.enemy", "ai.enemy.ranged", true));
        assert!(m("ai", "ai.enemy", true));
        assert!(!m("ai.enemy", "ai.enemy2", true), "граница по точке");
        assert!(!m("ai.enemy", "ai", true), "предок запросу не подходит");
        assert!(!m("ai.enemy", "other.ai.enemy", true));
        assert!(m("player", "player", true));
    }

    /// Теги сцены вне словаря — в сводке (дубли тега схлопываются).
    /// Системных тегов из кода нет — «player» вне словаря ворнится
    /// как любой другой.
    #[test]
    fn unknown_scene_tags_skips_dictionary() {
        let src = r"
scene: { version: 1, name: 'теги' }
settings:
  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }
  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }
  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }
nodes:
  - id: 1
    name: А
    tags: [player, goblin]
    mesh:
      source: { path: procedural:cube }
  - id: 2
    name: Б
    tags: [goblin]
    mesh:
      source: { path: procedural:cube }
";
        let scene =
            crate::scene::SceneData::from_ges_str(src, &crate::asset_ids::AssetRegistry::empty())
                .unwrap();
        let mut project = ProjectSettings::default();
        project.tags = vec!["orc".into()];
        let warnings = unknown_scene_tags(&scene, &project);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(
            warnings.iter().any(|w| w.contains("goblin")),
            "goblin вне словаря ворнится: {warnings:?}"
        );
        assert!(
            warnings.iter().any(|w| w.contains("player")),
            "player вне словаря ворнится: {warnings:?}"
        );
    }
}
