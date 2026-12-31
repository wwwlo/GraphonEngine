//! Секвенсор сцены (`.geseq`): Play-рантайм и применение треков.
//!
//! Применение — после физики/поведений и камерного LateUpdate, до финального
//! `recompute_hierarchy`: все трансформы одним `set_world_transform_batch`
//! (один пересчёт иерархии), затем камеры/свойства. В Play время идёт
//! фиксированными шагами [`PLAY_FIXED_DT`] (кап 4) — секвенция не зависит
//! от частоты кадров; пауза мира её замораживает.
//!
//! События и триггеры анимации срабатывают на пересечении `(prev, time]`;
//! скраббинг применяет только позы/свойства. Секвенция перекрывает
//! camera-графы: применяется последней и пишет `play_cam` активной камеры.

use glam::{Mat4, Vec3};

use super::camera::{camera_basis_roll, camera_pose_decompose, sun_angles, sun_dir_from_angles};
use super::hierarchy::trs;
use super::*;
use crate::asset_ids::AssetRegistry;
use crate::sequence::{
    anim_cues_between, events_between, property_path_known, sample_camera,
    sample_camera_shake_seeded, sample_property_for_path, sample_transform, CameraKey, SeqEase,
    SeqEvent, SeqTrack, SeqValue, SequenceAsset, TransformKey,
};

/// Плеер Play: время секвенции. Runtime-only, в снимок мира не входит.
#[derive(Clone, Copy, Debug, Default)]
pub struct SequencePlayback {
    pub time: f32,
    pub playing: bool,
    pub finished: bool,
    selection: SequenceSelection,
}

/// Independent Play transport for a single gameplay mechanism. The normal
/// cinematic timeline and other mechanisms keep their own fixed-step clocks.
/// Runtime-only: Stop Play discards these jobs, scene authoring is untouched.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct MechanismSequencePlayback {
    pub owner: u64,
    pub rel: String,
    pub time: f32,
    pub accum: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<[f32; 16]>,
}

const OWNER_BINDING: &str = "@owner";

fn owner_track(asset: &SequenceAsset, entity: u64) -> bool {
    asset
        .bindings
        .get(&entity)
        .is_some_and(|tag| tag == OWNER_BINDING)
}

/// Older saves only stored the current world pose and clock. Undo the
/// sampled local offset once so resuming does not apply the motion twice.
fn recover_owner_origin(pose: Mat4, pos: Vec3, rot: Vec3, scale: Vec3) -> Result<Mat4, String> {
    let (size, rotation, position) = pose.to_scale_rotation_translation();
    let delta = glam::Quat::from_euler(glam::EulerRot::YXZ, rot.y, rot.x, rot.z);
    let base = rotation * delta.inverse();
    let origin = Mat4::from_scale_rotation_translation(size / scale, base, position - base * pos);
    if !origin.is_finite() {
        return Err("invalid relative timeline transform".into());
    }
    Ok(origin)
}

/// One transport: the autoplay composition or the scene-selected file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SequenceSelection {
    #[default]
    Auto,
    Layer(usize),
    Direct,
}

impl SequenceSelection {
    fn includes(self, index: usize, asset: &SequenceAsset) -> bool {
        match self {
            Self::Auto => asset.autoplay,
            Self::Layer(selected) => index == selected,
            Self::Direct => false,
        }
    }

    fn includes_direct(self, asset: &SequenceAsset) -> bool {
        match self {
            Self::Auto => asset.autoplay,
            Self::Direct => true,
            Self::Layer(_) => false,
        }
    }
}

/// Загруженный слой композиции Play: файл сцены, его тейк и ассет.
/// Все файлы `sequence_refs` играют одновременно; порядок слоёв — порядок
/// списка сцены, поздний слой перекрывает ранний (last-wins), тряска
/// складывается. Runtime-only, в снимок мира не входит.
#[derive(Clone, Debug)]
pub struct SequenceLayer {
    pub rel: String,
    pub take: usize,
    pub asset: SequenceAsset,
}

/// Live-record из Play (этап Э7): позы камеры и сущностей → ключи.
/// Runtime-only, в снимок мира/`.gesave` не входит и Stop/restore не
/// ломает: готовые треки уходят в pending-поле мира, откуда их забирает
/// панель «Последовательность». Одна запись — один take.
#[derive(Clone, Debug, Default)]
pub struct SequenceRecord {
    pub active: bool,
    /// Черновик/файл, для которого писалась запись (rel `.geseq`).
    pub rel: String,
    /// Тейк, в который дописываются ключи (Э9).
    pub take: u32,
    /// Сцена на момент старта: результат не сливается в чужую сцену.
    pub scene_name: String,
    /// Путь сцены на момент старта: identity записи по файлу, а не по
    /// имени (две сцены могут называться одинаково). Пусто — новая сцена,
    /// тогда действует fallback на имя.
    pub scene_path: String,
    /// Время Play на старте записи (секунды сессии).
    pub start_time: f32,
    /// Длительность записи — сумма fixed-шагов, секунды.
    pub duration: f32,
    /// Камера на старте записи (только лог/статус): поза `play_cam` после
    /// `camera_cut` принадлежит уже другой камере, поэтому ключи на каждом
    /// шаге пишутся той камере, что активна сейчас (`play_source_camera_id`).
    pub camera: Option<u64>,
    /// Сущности, чьи мировые трансформы пишутся в Transform-треки.
    pub entities: Vec<u64>,
    /// Ключи по камере-сущности (как у transform_keys): кат в середине
    /// записи раскладывает позы по своим трекам.
    pub camera_keys: std::collections::BTreeMap<u64, Vec<CameraKey>>,
    pub transform_keys: std::collections::BTreeMap<u64, Vec<TransformKey>>,
    /// Число fixed-сэмплов.
    pub samples: usize,
}

/// Готовая запись в очереди pending: адрес (rel `.geseq` + сцена), чтобы
/// результат не слился в чужой черновик. Runtime-only.
#[derive(Clone, Debug)]
pub struct SequenceRecordPending {
    pub rel: String,
    pub scene_name: String,
    /// Путь сцены на момент записи (identity вместо имени).
    pub scene_path: String,
    /// Тейк записи (Э9): чужой тейк не сливается.
    pub take: u32,
    pub tracks: Vec<SeqTrack>,
}

/// Кап очереди pending: панель обычно забирает запись сразу; лимит не даёт
/// вечно неактивной панели копить takes.
pub(crate) const SEQUENCE_RECORD_PENDING_MAX: usize = 8;

/// Адрес записи совпал: нормализованный rel + сцена + тейк. Путь сцены —
/// identity (одинаковые имена у двух сцен не смешивают take); у новой
/// сцены путь пуст — тогда сравниваются имена (тесты/новая сцена).
fn record_address_matches(
    pending: &SequenceRecordPending,
    rel_key: &str,
    scene_name: &str,
    scene_path: &str,
    take: u32,
) -> bool {
    super::graph_rel_key(&pending.rel) == rel_key
        && pending.take == take
        && if !pending.scene_path.is_empty() && !scene_path.is_empty() {
            pending.scene_path == scene_path
        } else {
            pending.scene_name == scene_name
        }
}

impl World {
    /// Загруженная последовательность сцены.
    pub fn sequence_asset(&self) -> Option<&SequenceAsset> {
        self.sequence_asset.as_ref()
    }

    /// Состояние плеера Play: (время, играет, доиграла).
    pub fn sequence_playback(&self) -> Option<(f32, bool, bool)> {
        self.sequence_play.map(|p| (p.time, p.playing, p.finished))
    }

    /// Выбранный транспорт владеет видом, пока не закончился (включая
    /// паузу). Неактивные/ручные слои не захватывают управление.
    pub(crate) fn sequence_owns_camera(&self) -> bool {
        let Some(playback) = self.sequence_play else {
            return false;
        };
        if playback.finished {
            return false;
        }
        let active = self.play_source_camera_id();
        let controls_camera = |asset: &SequenceAsset, take: usize| {
            asset.take_tracks(take).iter().any(|track| match track {
                SeqTrack::Camera { entity, keys, .. } => {
                    !keys.is_empty() && active == Some(self.resolve_sequence_entity(asset, *entity))
                }
                SeqTrack::CameraCut { keys } => !keys.is_empty(),
                _ => false,
            })
        };
        if self.sequence_layers.is_empty() {
            self.sequence_asset.as_ref().is_some_and(|asset| {
                playback.selection.includes_direct(asset)
                    && controls_camera(asset, self.sequence_take)
            })
        } else {
            self.sequence_layers
                .iter()
                .enumerate()
                .any(|(index, layer)| {
                    playback.selection.includes(index, &layer.asset)
                        && controls_camera(&layer.asset, layer.take)
                })
        }
    }

    /// rel-путь загруженной последовательности (для панели/сейва).
    pub fn sequence_rel(&self) -> Option<&str> {
        self.sequence_rel.as_deref()
    }

    /// Авторское состояние секвенции для снимка мира/превью.
    pub(crate) fn sequence_authoring_state(&self) -> super::SequenceAuthoringState {
        super::SequenceAuthoringState {
            sequence_ref: self.sequence_ref.clone(),
            sequence_refs: self.sequence_refs.clone(),
            sequence_active: self.sequence_active,
            sequence_takes: self.sequence_takes.clone(),
            sequence_take: self.sequence_take,
            sequence_asset: self.sequence_asset.clone(),
            sequence_rel: self.sequence_rel.clone(),
            sequence_layers: self.sequence_layers.clone(),
        }
    }

    /// Вернуть авторское состояние секвенции (Stop/конец превью).
    pub(crate) fn restore_sequence_authoring(&mut self, s: super::SequenceAuthoringState) {
        self.sequence_ref = s.sequence_ref;
        self.sequence_refs = s.sequence_refs;
        self.sequence_active = s.sequence_active;
        self.sequence_takes = s.sequence_takes;
        self.sequence_take = s.sequence_take;
        self.sequence_asset = s.sequence_asset;
        self.sequence_rel = s.sequence_rel;
        self.sequence_layers = s.sequence_layers;
    }

    /// Загрузка `.geseq` в мир: uid из sidecar `.meta` (ensure_uid) —
    /// стабильный между перезапусками; повторная загрузка того же пути
    /// обновляет ассет по тому же uid. Ошибка наружу, старый ассет не
    /// затирается.
    pub fn load_sequence_asset(&mut self, path: &str) -> Result<u64, String> {
        let resolved = crate::gltf::resolve_asset_path(path);
        self.load_sequence_asset_file(&resolved, path)
    }

    /// То же с явным корнем ассетов (реимпорт/тесты): `path` считается
    /// относительным `root`, если файла нет от CWD.
    pub fn load_sequence_asset_in(
        &mut self,
        root: &std::path::Path,
        path: &str,
    ) -> Result<u64, String> {
        let resolved = crate::gltf::resolve_asset_path_in(root, path);
        self.load_sequence_asset_file(&resolved, path)
    }

    /// Реимпорт `.geseq` (docs/ASSETS.md): активный файл перечитывается в
    /// рантайм панели, неактивный файл списка — в свой слой композиции;
    /// чужой черновик мир не подменяет.
    pub fn reload_sequence_if_active(
        &mut self,
        root: &std::path::Path,
        rel: &str,
    ) -> Result<(), String> {
        let key = super::graph_rel_key(rel);
        if self.sequence_rel.as_deref() == Some(key.as_str()) {
            return self.load_sequence_asset_in(root, rel).map(|_| ());
        }
        // Композиция: реимпорт неактивного файла списка обновляет его слой.
        let in_list = self
            .sequence_refs
            .iter()
            .any(|r| super::graph_rel_key(&r.path) == key);
        if in_list {
            self.reload_sequence_file_in(root, rel)?;
        }
        Ok(())
    }

    fn load_sequence_asset_file(
        &mut self,
        resolved: &std::path::Path,
        path: &str,
    ) -> Result<u64, String> {
        let (uid, asset) = Self::read_sequence_asset_file(resolved, path)?;
        self.ensure_sequence_sounds(&asset);
        self.sequence_asset = Some(asset);
        self.sequence_rel = Some(super::graph_rel_key(path));
        self.clamp_sequence_take();
        self.sync_active_layer();
        self.sync_scene_takes();
        self.touch();
        Ok(uid)
    }

    /// Чтение `.geseq` без подмены активного рантайма: uid sidecar
    /// (`ensure_uid`) + разбор. Ошибка — наружу, мир не меняется.
    fn read_sequence_asset_file(
        resolved: &std::path::Path,
        path: &str,
    ) -> Result<(u64, SequenceAsset), String> {
        use crate::asset_ids::{ensure_uid, MetaKind};
        let uid = ensure_uid(resolved, MetaKind::Sequence)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let text = std::fs::read_to_string(resolved).map_err(|e| format!("{path}: {e}"))?;
        let asset = SequenceAsset::from_geseq_str(&text).map_err(|e| format!("{path}: {e}"))?;
        Ok((uid, asset))
    }

    /// Активный ассет → его слой композиции (если файл есть в списке).
    fn sync_active_layer(&mut self) {
        let Some(asset) = self.sequence_asset.clone() else {
            return;
        };
        let Some(rel) = self.sequence_rel.clone() else {
            return;
        };
        for layer in &mut self.sequence_layers {
            if super::graph_rel_key(&layer.rel) == super::graph_rel_key(&rel) {
                layer.asset = asset.clone();
                layer.take = self.sequence_take.min(asset.take_count().saturating_sub(1));
            }
        }
    }

    /// Собрать композицию Play: все файлы сцены с их тейками. Активный
    /// файл берётся из памяти (панель/undo), остальные — с диска. Ошибка
    /// файла — warn и слой пропускается, сцена живёт.
    pub(crate) fn rebuild_sequence_layers(&mut self) {
        self.normalize_sequence_refs();
        let mut layers: Vec<SequenceLayer> = Vec::new();
        for i in 0..self.sequence_refs.len() {
            let r = self.sequence_refs[i].clone();
            let rel = self.resolve_sequence_ref(&self.assets, &r);
            let rel = rel.strip_prefix("assets/").unwrap_or(&rel).to_string();
            let key = super::graph_rel_key(&rel);
            let take = self.sequence_takes.get(i).copied().unwrap_or(0);
            let asset = if self.sequence_rel.as_deref() == Some(key.as_str()) {
                self.sequence_asset.clone()
            } else {
                None
            }
            .or_else(|| {
                let resolved = crate::gltf::resolve_asset_path(&rel);
                match Self::read_sequence_asset_file(&resolved, &rel) {
                    Ok((uid, asset)) => {
                        if let Some(slot) = self.sequence_refs.get_mut(i) {
                            slot.uid = uid;
                            slot.path = rel.clone();
                        }
                        Some(asset)
                    }
                    Err(e) => {
                        log::warn!("последовательность «{rel}»: {e}");
                        None
                    }
                }
            });
            let Some(asset) = asset else {
                continue;
            };
            self.ensure_sequence_sounds(&asset);
            let take = take.min(asset.take_count().saturating_sub(1));
            layers.push(SequenceLayer { rel, take, asset });
        }
        // Фолбэк для прямых полей мира/тестов: активный ассет без списка.
        if layers.is_empty() {
            if let Some(asset) = self.sequence_asset.clone() {
                layers.push(SequenceLayer {
                    rel: self.sequence_rel.clone().unwrap_or_default(),
                    take: self.sequence_take.min(asset.take_count().saturating_sub(1)),
                    asset,
                });
            }
        }
        self.sequence_layers = layers;
        self.sync_scene_takes();
        if let Some(t) = self.sequence_takes.get(self.sequence_active) {
            self.sequence_take = *t;
        }
    }

    /// Клипы слоёв клампнули тейк по числу тейков файла — вернуть
    /// фактический тейк в параллельный вектор сцены.
    fn sync_scene_takes(&mut self) {
        if self.sequence_takes.len() < self.sequence_refs.len() {
            self.sequence_takes.resize(self.sequence_refs.len(), 0);
        }
        for layer in &self.sequence_layers {
            let key = super::graph_rel_key(&layer.rel);
            if let Some(i) = self
                .sequence_refs
                .iter()
                .position(|r| super::graph_rel_key(&r.path) == key)
            {
                if self.sequence_takes.len() <= i {
                    self.sequence_takes.resize(i + 1, 0);
                }
                self.sequence_takes[i] = layer.take;
            }
        }
    }

    /// Звуки событий всех тейков ассета — в аудиобиблиотеку мира:
    /// `buffer_for_region` ищет буфер по нормализованному ключу
    /// (`assets/...`), а `fire_sequence_events` кладёт именно его.
    /// Библиотека наполняется эмиттерами сцены, поэтому звуки секвенции
    /// грузятся при загрузке ассета. Повторная загрузка уже известного
    /// буфера — no-op.
    fn ensure_sequence_sounds(&mut self, asset: &SequenceAsset) {
        let mut keys: Vec<String> = Vec::new();
        for take in 0..asset.take_count() {
            for track in asset.take_tracks(take) {
                if let SeqTrack::Event { events } = track {
                    for ev in events {
                        if let Some(sound) = &ev.sound {
                            keys.push(sound.buffer.clone());
                        }
                    }
                }
            }
        }
        for key in keys {
            self.ensure_audio_buffer(&key);
        }
    }

    /// Активный тейк — к числу тейков загруженного ассета.
    fn clamp_sequence_take(&mut self) {
        let count = self
            .sequence_asset
            .as_ref()
            .map(|a| a.take_count())
            .unwrap_or(1);
        self.sequence_take = self.sequence_take.min(count.saturating_sub(1));
        if self.sequence_takes.len() < self.sequence_refs.len() {
            self.sequence_takes.resize(self.sequence_refs.len(), 0);
        }
        // Вектор тейков обновляет sync_scene_takes после того, как индекс
        // активного файла уже переставлен (assign/set_active/remove): иначе
        // загрузка нового файла перезаписала бы тейк старого активного.
    }

    /// Запись текста `.geseq` в библиотеку мира (undo/redo панели). uid
    /// не пересоздаётся: путь тот же, ассет обновляется на месте. Чужой
    /// rel (не входящий в список последовательностей сцены) — no-op: иначе
    /// undo чужого файла подменял бы постановку сцены. Рантайм: активный
    /// файл обновляет панель, неактивный — свой слой композиции.
    pub fn store_sequence_asset(&mut self, rel: &str, text: &str) -> Result<(), String> {
        let key = super::graph_rel_key(rel);
        let in_list = self
            .sequence_refs
            .iter()
            .any(|r| super::graph_rel_key(&r.path) == key)
            || self
                .sequence_ref
                .as_ref()
                .is_some_and(|r| super::graph_rel_key(&r.path) == key);
        if !in_list {
            return Ok(());
        }
        let asset = SequenceAsset::from_geseq_str(text).map_err(|e| e.to_string())?;
        let active_key = self
            .sequence_refs
            .get(self.sequence_active)
            .or(self.sequence_ref.as_ref())
            .map(|r| super::graph_rel_key(&r.path));
        // Композиция: правка любого файла списка обновляет его слой, не
        // только активного — иначе Play играл бы старый диск.
        for layer in &mut self.sequence_layers {
            if super::graph_rel_key(&layer.rel) == key {
                layer.take = layer.take.min(asset.take_count().saturating_sub(1));
                layer.asset = asset.clone();
            }
        }
        if active_key.as_deref() == Some(key.as_str()) {
            self.ensure_sequence_sounds(&asset);
            self.sequence_asset = Some(asset);
            self.sequence_rel = Some(key);
            self.clamp_sequence_take();
            self.sync_active_layer();
        } else {
            self.ensure_sequence_sounds(&asset);
        }
        self.sync_scene_takes();
        self.touch();
        Ok(())
    }

    /// Текущее значение свойства мира/света — для «⏺» панели.
    pub fn sequence_property_value(&self, entity: u64, path: &str) -> Option<SeqValue> {
        if entity == 0 {
            if path == "time_of_day.hours" {
                return Some(SeqValue::F32(self.displayed_local_hour()));
            }
            if self.time_of_day.mode != super::time_of_day::TimeMode::Manual
                && super::time_of_day::SunOverrides::is_light_path(path)
            {
                let v = self.resolved_daylight();
                return match path {
                    "sun.azimuth" => Some(SeqValue::F32(v.azimuth_deg)),
                    "sun.elevation" => Some(SeqValue::F32(v.elevation_deg)),
                    "sun.intensity" => Some(SeqValue::F32(v.sun.intensity)),
                    "sun.color" => Some(SeqValue::Vec3(v.sun.color.to_array())),
                    "ambient.sky" => Some(SeqValue::Vec3(v.ambient_sky.to_array())),
                    "ambient.ground" => Some(SeqValue::Vec3(v.ambient_ground.to_array())),
                    _ => None,
                };
            }
            return match path {
                "sun.azimuth" => {
                    let (az, _) = sun_angles(self.sun.dir_to_light);
                    Some(SeqValue::F32(az))
                }
                "sun.elevation" => {
                    let (_, el) = sun_angles(self.sun.dir_to_light);
                    Some(SeqValue::F32(el))
                }
                "sun.intensity" => Some(SeqValue::F32(self.sun.intensity)),
                "sun.color" => Some(SeqValue::Vec3(self.sun.color.to_array())),
                "ambient.sky" => Some(SeqValue::Vec3(self.ambient_sky.to_array())),
                "ambient.ground" => Some(SeqValue::Vec3(self.ambient_ground.to_array())),
                "post.exposure" => Some(SeqValue::F32(self.exposure)),
                "post.bloom_intensity" => Some(SeqValue::F32(self.post.bloom_intensity)),
                "post.dof_focus_dist" => Some(SeqValue::F32(self.post.dof_focus_dist)),
                "post.dof_max_coc" => Some(SeqValue::F32(self.post.dof_max_coc)),
                "post.frame_width" => Some(SeqValue::F32(self.post.frame_width)),
                "post.saturation" => Some(SeqValue::F32(self.post.saturation)),
                "post.contrast" => Some(SeqValue::F32(self.post.contrast)),
                "post.temperature" => Some(SeqValue::F32(self.post.temperature)),
                "fog.density" => Some(SeqValue::F32(self.fog.density)),
                "fog.height_falloff" => Some(SeqValue::F32(self.fog.height_falloff)),
                _ => None,
            };
        }
        if path == "entity.enabled" || path == "interactable.enabled" {
            let object = self.instances.iter().find(|o| o.id == entity)?;
            return match path {
                "entity.enabled" => Some(SeqValue::Bool(object.enabled)),
                _ => object
                    .interactable
                    .as_ref()
                    .map(|c| SeqValue::Bool(c.enabled)),
            };
        }
        let light = self.lights.iter().find(|l| l.id == entity)?;
        match path {
            "light.intensity" => Some(SeqValue::F32(light.intensity)),
            "light.color" => Some(SeqValue::Vec3(light.color.to_array())),
            "light.radius" => Some(SeqValue::F32(light.radius)),
            "light.cast_shadows" => Some(SeqValue::Bool(light.cast_shadows)),
            _ => None,
        }
    }

    /// Нормализация списка последовательностей мира (Э9): легаси
    /// `sequence_ref` мигрирует в список, активный индекс клампится,
    /// `sequence_ref` зеркалит активный. Реализация общая со сценой/`.ges`.
    fn normalize_sequence_refs(&mut self) {
        let mut takes: Vec<u32> = self.sequence_takes.iter().map(|t| *t as u32).collect();
        let mut active_take = self.sequence_take as u32;
        crate::scene::normalize_sequence_refs(
            &mut self.sequence_ref,
            &mut self.sequence_refs,
            &mut self.sequence_active,
            &mut takes,
            &mut active_take,
        );
        self.sequence_takes = takes.into_iter().map(|t| t as usize).collect();
        self.sequence_take = active_take as usize;
    }

    /// Путь ссылки списка последовательностей: uid из реестра приоритетнее
    /// сохранённого rel (файл мог переехать/переименоваться). Пусто/не
    /// найден — прежний rel.
    fn resolve_sequence_ref(&self, assets: &AssetRegistry, r: &crate::scene::GesRef) -> String {
        if r.uid == 0 {
            return r.path.clone();
        }
        assets
            .path_of(r.uid)
            .map(|p| p.to_string())
            .unwrap_or_else(|| r.path.clone())
    }

    /// Резолв активной ссылки `sequence_refs[sequence_active]` и чтение
    /// файла при загрузке сцены. Ошибка — warn, сцена живёт без секвенции.
    pub fn load_scene_sequence(&mut self, assets: &AssetRegistry) {
        self.normalize_sequence_refs();
        // Слои старой сцены не должны синхронизировать тейки новой.
        self.sequence_layers.clear();
        let Some(r) = self.sequence_ref.clone() else {
            self.sequence_asset = None;
            self.sequence_rel = None;
            self.sequence_take = 0;
            self.sequence_takes.clear();
            self.sequence_layers.clear();
            return;
        };
        let rel = self.resolve_sequence_ref(assets, &r);
        let rel = rel.strip_prefix("assets/").unwrap_or(&rel).to_string();
        match self.load_sequence_asset(&rel) {
            Ok(uid) => {
                if let Some(slot) = self.sequence_refs.get_mut(self.sequence_active) {
                    slot.uid = uid;
                    slot.path = rel.clone();
                }
                self.sequence_ref = Some(crate::scene::GesRef {
                    uid,
                    path: rel.clone(),
                });
                self.sequence_rel = Some(rel.clone());
                let (takes, tracks, duration) = self
                    .sequence_asset
                    .as_ref()
                    .map(|a| {
                        (
                            a.take_count(),
                            a.take_tracks(self.sequence_take).len(),
                            a.take_duration(self.sequence_take),
                        )
                    })
                    .unwrap_or((1, 0, 0.0));
                log::info!(
                    "последовательность «{rel}»: тейк {} из {} — {tracks} треков, {duration:.1} с",
                    self.sequence_take + 1,
                    takes
                );
            }
            Err(e) => {
                log::warn!("последовательность «{rel}»: {e}");
                self.sequence_asset = None;
                self.sequence_rel = None;
                // Зеркало активного тейка — из сцены, даже если файл битый.
                self.sequence_take = self
                    .sequence_takes
                    .get(self.sequence_active)
                    .copied()
                    .unwrap_or(0);
            }
        }
        // Композиция: остальные файлы списка тоже играют. Битый файл —
        // warn в rebuild, сцена живёт с остальными слоями.
        self.rebuild_sequence_layers();
    }

    /// Назначить последовательность сцене (Э9): добавляет ref в список или
    /// обновляет существующий и делает его активным. Загрузка ассета;
    /// ошибка наружу, список не меняется.
    pub fn assign_sequence(&mut self, rel: String) -> Result<(), String> {
        let rel = rel.strip_prefix("assets/").unwrap_or(&rel).to_string();
        let key = super::graph_rel_key(&rel);
        let existing = self
            .sequence_refs
            .iter()
            .position(|x| super::graph_rel_key(&x.path) == key);
        // Тейк файла выбирается до его загрузки: `load_sequence_asset`
        // клампит `sequence_take` по числу тейков нового ассета.
        let old_take = self.sequence_take;
        if let Some(i) = existing {
            self.sequence_take = self.sequence_takes.get(i).copied().unwrap_or(0);
        } else {
            self.sequence_take = 0;
        }
        let uid = match self.load_sequence_asset(&rel) {
            Ok(uid) => uid,
            Err(e) => {
                // Активный файл и его тейк не менялись.
                self.sequence_take = old_take;
                return Err(e);
            }
        };
        let r = crate::scene::GesRef {
            uid,
            path: rel.clone(),
        };
        match existing {
            Some(i) => {
                self.sequence_refs[i] = r;
                self.sequence_active = i;
            }
            None => {
                self.sequence_refs.push(r);
                self.sequence_active = self.sequence_refs.len() - 1;
                self.sequence_takes.push(0);
            }
        }
        if self.sequence_takes.len() < self.sequence_refs.len() {
            self.sequence_takes.resize(self.sequence_refs.len(), 0);
        }
        self.sequence_ref = Some(self.sequence_refs[self.sequence_active].clone());
        self.clamp_sequence_take();
        self.rebuild_sequence_layers();
        self.touch();
        Ok(())
    }

    /// Снять последовательность со сцены (Э9). Удалённая активная →
    /// загружается новая активная (или рантайм очищается).
    pub fn remove_sequence(&mut self, rel: &str) {
        self.normalize_sequence_refs();
        let key = super::graph_rel_key(rel);
        let Some(i) = self
            .sequence_refs
            .iter()
            .position(|r| super::graph_rel_key(&r.path) == key)
        else {
            return;
        };
        let was_active = i == self.sequence_active;
        self.sequence_refs.remove(i);
        if i < self.sequence_takes.len() {
            self.sequence_takes.remove(i);
        }
        if self.sequence_refs.is_empty() {
            self.sequence_active = 0;
            self.sequence_ref = None;
            self.sequence_asset = None;
            self.sequence_rel = None;
            self.sequence_take = 0;
            self.sequence_takes.clear();
            self.sequence_layers.clear();
            self.sequence_play = None;
            self.release_daylight_tracks();
        } else {
            if i < self.sequence_active {
                self.sequence_active -= 1;
            }
            self.sequence_active = self.sequence_active.min(self.sequence_refs.len() - 1);
            self.sequence_takes.resize(self.sequence_refs.len(), 0);
            self.sequence_take = self.sequence_takes[self.sequence_active];
            self.sequence_ref = Some(self.sequence_refs[self.sequence_active].clone());
            if was_active {
                let active = self.sequence_refs[self.sequence_active].clone();
                // uid приоритетнее rel (как load_scene_sequence): удалённая
                // запись могла держать устаревший путь.
                let rel = self.resolve_sequence_ref(&self.assets, &active);
                let rel = rel.strip_prefix("assets/").unwrap_or(&rel).to_string();
                match self.load_sequence_asset(&rel) {
                    Ok(_) => {
                        if let Some(slot) = self.sequence_refs.get_mut(self.sequence_active) {
                            slot.path = rel.clone();
                        }
                        self.sequence_ref = Some(self.sequence_refs[self.sequence_active].clone());
                    }
                    Err(e) => log::warn!("последовательность «{rel}»: {e}"),
                }
                self.clamp_sequence_take();
            }
            self.rebuild_sequence_layers();
        }
        self.touch();
    }

    /// Сделать последовательность активной (перезагрузка ассета). Ошибка —
    /// если индекса нет или файл не читается; активный остаётся прежним.
    pub fn set_active_sequence(&mut self, idx: usize) -> Result<(), String> {
        self.normalize_sequence_refs();
        if idx >= self.sequence_refs.len() {
            return Err(format!("нет последовательности #{idx}"));
        }
        let rel = self.resolve_sequence_ref(&self.assets, &self.sequence_refs[idx]);
        let rel = rel.strip_prefix("assets/").unwrap_or(&rel).to_string();
        if self.sequence_takes.len() < self.sequence_refs.len() {
            self.sequence_takes.resize(self.sequence_refs.len(), 0);
        }
        let old_take = self.sequence_take;
        self.sequence_take = self.sequence_takes.get(idx).copied().unwrap_or(0);
        let uid = match self.load_sequence_asset(&rel) {
            Ok(uid) => uid,
            Err(e) => {
                // Активным остаётся прежний файл; его тейк не подменяем.
                self.sequence_take = old_take;
                return Err(e);
            }
        };
        self.sequence_active = idx;
        self.sequence_refs[idx].uid = uid;
        self.sequence_refs[idx].path = rel;
        self.sequence_ref = Some(self.sequence_refs[idx].clone());
        self.clamp_sequence_take();
        self.rebuild_sequence_layers();
        self.touch();
        Ok(())
    }

    /// Переключить активный тейк активной `.geseq` (индекс клампится).
    pub fn set_sequence_take(&mut self, idx: usize) {
        let count = self
            .sequence_asset
            .as_ref()
            .map(|a| a.take_count())
            .unwrap_or(1);
        self.sequence_take = idx.min(count.saturating_sub(1));
        if self.sequence_takes.len() < self.sequence_refs.len() {
            self.sequence_takes.resize(self.sequence_refs.len(), 0);
        }
        if let Some(t) = self.sequence_takes.get_mut(self.sequence_active) {
            *t = self.sequence_take;
        }
        if let Some(layer) = self
            .sequence_layers
            .iter_mut()
            .find(|l| self.sequence_rel.as_deref() == Some(super::graph_rel_key(&l.rel).as_str()))
        {
            layer.take = self.sequence_take;
        }
        self.touch();
    }

    /// Тейк файла сцены по rel (для панели: у каждого слоя свой выбор).
    pub fn sequence_take_for_rel(&self, rel: &str) -> Option<usize> {
        let key = super::graph_rel_key(rel);
        let i = self
            .sequence_refs
            .iter()
            .position(|r| super::graph_rel_key(&r.path) == key)?;
        self.sequence_takes.get(i).copied()
    }

    /// Перечитать файл композиции с диска (сохранение неактивного слоя):
    /// обновляет его слой, активный ассет — если файл активен. Чужой rel —
    /// no-op.
    pub fn reload_sequence_file(&mut self, rel: &str) -> Result<(), String> {
        let resolved = crate::gltf::resolve_asset_path(rel);
        self.reload_sequence_file_resolved(&resolved, rel)
    }

    /// То же с явным корнем ассетов (реимпорт).
    pub fn reload_sequence_file_in(
        &mut self,
        root: &std::path::Path,
        rel: &str,
    ) -> Result<(), String> {
        let resolved = crate::gltf::resolve_asset_path_in(root, rel);
        self.reload_sequence_file_resolved(&resolved, rel)
    }

    fn reload_sequence_file_resolved(
        &mut self,
        resolved: &std::path::Path,
        rel: &str,
    ) -> Result<(), String> {
        let key = super::graph_rel_key(rel);
        let (_, asset) = Self::read_sequence_asset_file(resolved, rel)?;
        self.ensure_sequence_sounds(&asset);
        let mut found = false;
        for layer in &mut self.sequence_layers {
            if super::graph_rel_key(&layer.rel) == key {
                layer.take = layer.take.min(asset.take_count().saturating_sub(1));
                layer.asset = asset.clone();
                found = true;
            }
        }
        let rel_is_active = self
            .sequence_rel
            .as_deref()
            .is_some_and(|r| super::graph_rel_key(r) == key);
        // Битый при загрузке активный файл: `sequence_rel` пуст, но ref
        // активного слота указывает сюда — это тоже активный путь.
        let ref_is_active = self.sequence_rel.is_none()
            && self
                .sequence_refs
                .get(self.sequence_active)
                .is_some_and(|r| super::graph_rel_key(&r.path) == key);
        if rel_is_active || ref_is_active {
            self.sequence_asset = Some(asset);
            self.sequence_rel = Some(key.clone());
            self.clamp_sequence_take();
            self.sync_active_layer();
            found = true;
        }
        if found {
            self.sync_scene_takes();
            self.touch();
        } else if self
            .sequence_refs
            .iter()
            .any(|r| super::graph_rel_key(&r.path) == key)
        {
            // Файл был битым/не загрузился на старте — реимпорт дособирает
            // слой в правильном порядке композиции.
            self.rebuild_sequence_layers();
            self.touch();
        }
        Ok(())
    }

    /// Тейк файла списка (в т.ч. неактивного): панель запоминает выбор для
    /// каждого слоя композиции. Возвращает фактический (клампнутый) тейк.
    pub fn set_sequence_take_for_rel(&mut self, rel: &str, idx: usize) -> usize {
        let key = super::graph_rel_key(rel);
        let Some(i) = self
            .sequence_refs
            .iter()
            .position(|r| super::graph_rel_key(&r.path) == key)
        else {
            return idx;
        };
        if self.sequence_takes.len() < self.sequence_refs.len() {
            self.sequence_takes.resize(self.sequence_refs.len(), 0);
        }
        let mut take = idx;
        if let Some(layer) = self
            .sequence_layers
            .iter_mut()
            .find(|l| super::graph_rel_key(&l.rel) == key)
        {
            take = idx.min(layer.asset.take_count().saturating_sub(1));
            layer.take = take;
        }
        self.sequence_takes[i] = take;
        if i == self.sequence_active {
            self.sequence_take = take;
            self.sync_active_layer();
        }
        self.touch();
        take
    }

    // ─── Live-record из Play (этап Э7) ───────────────────────────────────

    /// Старт записи поз из Play: активная камера (`play_cam`) и выбранные
    /// сущности. Запись привязана к `rel` черновика и имени сцены: готовый
    /// take не сливается в чужой `.geseq`/другую сцену. Вне Play — warn и
    /// no-op. Пустой выбор валиден (запись пустой): панель сама отсекает
    /// «нечего писать».
    pub fn start_sequence_record(
        &mut self,
        rel: &str,
        scene_name: &str,
        scene_path: &str,
        take: u32,
        camera: Option<u64>,
        entities: Vec<u64>,
    ) {
        if !self.playing {
            log::warn!("запись последовательности: доступна только в Play");
            return;
        }
        let mut entities = entities;
        entities.retain(|id| *id != 0);
        entities.sort_unstable();
        entities.dedup();
        self.sequence_record = Some(SequenceRecord {
            active: true,
            rel: rel.to_string(),
            take,
            scene_name: scene_name.to_string(),
            scene_path: scene_path.to_string(),
            start_time: self.play_time_s,
            camera,
            entities,
            ..SequenceRecord::default()
        });
        self.sequence_record_accum = 0.0;
        log::info!("запись последовательности: старт (камера {camera:?}, {rel}, тейк {take})");
    }

    /// Идёт ли запись: (относительное время, число ключей) — для UI.
    pub fn sequence_recording(&self) -> Option<(f32, usize)> {
        let rec = self.sequence_record.as_ref().filter(|r| r.active)?;
        let keys = rec.camera_keys.values().map(|v| v.len()).sum::<usize>()
            + rec.transform_keys.values().map(|v| v.len()).sum::<usize>();
        Some((rec.duration, keys))
    }

    /// Тейк активной записи для конкретного ассета. Панель использует исходный
    /// индекс при stop/merge и не даёт перестроить тейки до завершения записи.
    pub fn sequence_record_take_for(&self, rel: &str) -> Option<u32> {
        let rec = self.sequence_record.as_ref().filter(|r| r.active)?;
        (super::graph_rel_key(&rec.rel) == super::graph_rel_key(rel)).then_some(rec.take)
    }

    /// Стоп записи → готовые треки совпавшего `rel`/сцены (None — записи
    /// нет/пусто или запись принадлежит другому `.geseq`). Результат
    /// чужого адреса остаётся в pending до своего черновика; повторный
    /// стоп ничего не дублирует.
    pub fn stop_sequence_record(
        &mut self,
        rel: &str,
        scene_name: &str,
        scene_path: &str,
        take: u32,
    ) -> Option<Vec<SeqTrack>> {
        self.finish_sequence_record();
        self.take_sequence_record_pending(rel, scene_name, scene_path, take)
    }

    /// Забрать результат авто-финализации (стоп Play/конец секвенции) —
    /// только запись, совпавшую по rel (нормализуется `graph_rel_key`) и
    /// адресу сцены: путь сравнивается как identity (пусто — fallback на
    /// имя для новой сцены/тестов). Чужой pending остаётся ждать свой
    /// черновик.
    pub fn take_sequence_record_pending(
        &mut self,
        rel: &str,
        scene_name: &str,
        scene_path: &str,
        take: u32,
    ) -> Option<Vec<SeqTrack>> {
        let key = super::graph_rel_key(rel);
        let idx = self
            .sequence_record_pending
            .iter()
            .position(|p| record_address_matches(p, &key, scene_name, scene_path, take))?;
        Some(self.sequence_record_pending.remove(idx).tracks)
    }

    /// Pending-записи для других `.geseq`/сцен: панель показывает note и
    /// не сливает их в открытый черновик.
    pub fn sequence_record_pending_others(
        &self,
        rel: &str,
        scene_name: &str,
        scene_path: &str,
        take: u32,
    ) -> Vec<(String, String, String)> {
        let key = super::graph_rel_key(rel);
        self.sequence_record_pending
            .iter()
            .filter(|p| !record_address_matches(p, &key, scene_name, scene_path, take))
            .map(|p| (p.rel.clone(), p.scene_name.clone(), p.scene_path.clone()))
            .collect()
    }

    /// Шаг записи: свои fixed-шаги `PLAY_FIXED_DT`, независимо от плеера
    /// секвенции (сцена может быть без `.geseq`). Вызывается из
    /// [`World::sequence_update`] до применения кадра.
    pub(crate) fn sequence_record_update(&mut self, dt: f32) {
        if self.sequence_record.is_none() {
            return;
        }
        if !self.playing {
            // Play закончился без stop_play — запись не теряется.
            self.finish_sequence_record();
            return;
        }
        self.sequence_record_accum = (self.sequence_record_accum + dt).min(PLAY_FIXED_DT * 4.0);
        while self.sequence_record_accum >= PLAY_FIXED_DT {
            self.sequence_record_sample();
            self.sequence_record_accum -= PLAY_FIXED_DT;
            if self.sequence_record.is_none() {
                break;
            }
        }
    }

    /// Один сэмпл: камера (`play_cam` + fov ноды) и мировые трансформы
    /// выбранных сущностей. Время — накопленная длительность записи.
    /// Камера резолвится на каждом шаге: кат в середине записи даёт ключ
    /// той камере, чья поза сейчас в `play_cam`.
    fn sequence_record_sample(&mut self) {
        let Some(rec) = self.sequence_record.as_ref() else {
            return;
        };
        if !rec.active {
            return;
        }
        let t = rec.duration;
        let camera_key = self.play_source_camera_id().and_then(|id| {
            let node = self.cameras.iter().find(|c| c.id == id)?;
            Some((
                id,
                CameraKey {
                    t,
                    pos: self.play_cam.pos.to_array(),
                    yaw: self.play_cam.yaw,
                    pitch: self.play_cam.pitch,
                    roll: self.play_cam.roll,
                    fov: Some(node.fov),
                    look_at: 0,
                    ease: SeqEase::Linear,
                },
            ))
        });
        let transform_keys: Vec<(u64, TransformKey)> = rec
            .entities
            .iter()
            .filter_map(|id| {
                let m = self.world_transform_of(*id)?;
                let (pos, rot, scale) = crate::scene::decompose_trs(m);
                Some((
                    *id,
                    TransformKey {
                        t,
                        pos: pos.to_array(),
                        rot: rot.to_array(),
                        scale: scale.to_array(),
                        ease: SeqEase::Linear,
                    },
                ))
            })
            .collect();
        let Some(rec) = self.sequence_record.as_mut() else {
            return;
        };
        if let Some((id, key)) = camera_key {
            rec.camera_keys.entry(id).or_default().push(key);
        }
        for (id, key) in transform_keys {
            rec.transform_keys.entry(id).or_default().push(key);
        }
        rec.duration += PLAY_FIXED_DT;
        rec.samples += 1;
    }

    /// Закрыть запись: снять рантайм, собрать треки в pending. Trim —
    /// ключи в пределах длительности записи (сэмплы и так внутри неё).
    fn finish_sequence_record(&mut self) {
        self.sequence_record_accum = 0.0;
        let Some(rec) = self.sequence_record.take() else {
            return;
        };
        if rec.samples == 0 {
            return;
        }
        let take = rec.duration.max(PLAY_FIXED_DT);
        let mut tracks: Vec<SeqTrack> = Vec::new();
        for (entity, keys) in rec.camera_keys {
            let mut keys = keys;
            keys.retain(|k| k.t <= take + 1e-6);
            keys.sort_by(|a, b| a.t.total_cmp(&b.t));
            if !keys.is_empty() {
                tracks.push(SeqTrack::Camera {
                    entity,
                    spline: false,
                    keys,
                });
            }
        }
        for (entity, keys) in rec.transform_keys {
            let mut keys = keys;
            keys.retain(|k| k.t <= take + 1e-6);
            keys.sort_by(|a, b| a.t.total_cmp(&b.t));
            if !keys.is_empty() {
                tracks.push(SeqTrack::Transform { entity, keys });
            }
        }
        if tracks.is_empty() {
            return;
        }
        log::info!(
            "запись последовательности: {} треков, {:.2} с (старт Play {:.2}, камера {:?}, {})",
            tracks.len(),
            rec.duration,
            rec.start_time,
            rec.camera,
            rec.rel
        );
        if self.sequence_record_pending.len() >= SEQUENCE_RECORD_PENDING_MAX {
            log::warn!(
                "запись последовательности: очередь pending переполнена — старейшая запись отброшена"
            );
            self.sequence_record_pending.remove(0);
        }
        self.sequence_record_pending.push(SequenceRecordPending {
            rel: rec.rel,
            scene_name: rec.scene_name,
            scene_path: rec.scene_path,
            take: rec.take,
            tracks,
        });
    }

    /// Вход в Play: только слои с разрешённым автозапуском.
    pub(crate) fn start_sequence_play(&mut self) {
        self.sequence_play = None;
        self.release_daylight_tracks();
        self.mechanism_sequence_plays.clear();
        self.sequence_accum = 0.0;
        if let Some(asset) = self.sequence_asset.as_ref() {
            self.sequence_take = self.sequence_take.min(asset.take_count().saturating_sub(1));
        }
        let has_auto = if self.sequence_layers.is_empty() {
            self.sequence_asset
                .as_ref()
                .is_some_and(|asset| asset.autoplay)
        } else {
            self.sequence_layers
                .iter()
                .any(|layer| layer.asset.autoplay)
        };
        if has_auto {
            self.start_selected_sequence(SequenceSelection::Auto);
        }
    }

    /// Resolve a scene-assigned sequence by its canonical asset path.
    /// This does not change the active take or the editor's open document.
    fn mechanism_sequence_asset(&self, rel: &str) -> Option<(&SequenceAsset, usize)> {
        let key = super::graph_rel_key(rel);
        if !self.sequence_layers.is_empty() {
            self.sequence_layers
                .iter()
                .find(|layer| super::graph_rel_key(&layer.rel) == key)
                .map(|layer| (&layer.asset, layer.take))
        } else if self
            .sequence_rel
            .as_deref()
            .is_some_and(|path| super::graph_rel_key(path) == key)
        {
            self.sequence_asset
                .as_ref()
                .map(|asset| (asset, self.sequence_take))
        } else {
            None
        }
    }

    /// Mechanism tracks run independently of the cinematic transport.
    /// Camera and camera-cut tracks must use the exclusive cinematic player:
    /// parallel mechanisms must never steal the player's camera.
    pub(crate) fn validate_mechanism_sequence(&self, rel: &str) -> Result<(), String> {
        if !self.playing {
            return Err("Mechanism.timeline requires Play mode".into());
        }
        let (asset, take) = self
            .mechanism_sequence_asset(rel)
            .ok_or_else(|| format!("Mechanism.timeline '{}' is not loaded", rel))?;
        if asset.take_tracks(take).iter().any(|track| match track {
            SeqTrack::Camera { .. } | SeqTrack::CameraCut { .. } | SeqTrack::CameraShake { .. } => {
                true
            }
            SeqTrack::Transform { entity, .. } | SeqTrack::Anim { entity, .. } => {
                let target = self.resolve_sequence_entity(asset, *entity);
                self.cameras.iter().any(|camera| camera.id == target)
            }
            SeqTrack::Property { entity, path, .. } => {
                let target = self.resolve_sequence_entity(asset, *entity);
                path.starts_with("camera.") || self.cameras.iter().any(|camera| camera.id == target)
            }
            _ => false,
        }) {
            return Err(format!(
                "Mechanism.timeline '{}' contains camera tracks; use cinematic playback instead",
                rel
            ));
        }
        Ok(())
    }

    /// The scene snapshot already contains the pose. Starting playback here
    /// would rewind it and fire the initial cues a second time.
    pub(super) fn restore_mechanism_sequences(
        &mut self,
        plays: &[MechanismSequencePlayback],
    ) -> Result<(), String> {
        let mut owners = std::collections::HashSet::new();
        let mut restored = plays.to_vec();
        for play in &mut restored {
            let owner = play.owner;
            if !owners.insert(owner) {
                return Err(format!("duplicate mechanism timeline for #{owner}"));
            }
            let fields = self
                .instances
                .iter()
                .find(|o| o.id == owner)
                .and_then(|o| o.active_gameplay("Mechanism"))
                .ok_or_else(|| format!("missing mechanism for timeline #{owner}"))?;
            if self.mechanism_timeline(fields)?.as_deref() != Some(play.rel.as_str()) {
                return Err(format!("timeline mismatch for mechanism #{owner}"));
            }
            let (asset, take) = self
                .mechanism_sequence_asset(&play.rel)
                .ok_or_else(|| format!("missing timeline for mechanism #{owner}"))?;
            if !play.time.is_finite()
                || !(0.0..asset.take_duration(take)).contains(&play.time)
                || !(0.0..PLAY_FIXED_DT).contains(&play.accum)
            {
                return Err(format!("invalid timeline clock for mechanism #{owner}"));
            }
            if play
                .origin
                .is_some_and(|m| !Mat4::from_cols_array(&m).is_finite())
            {
                return Err(format!("invalid timeline origin for #{owner}"));
            }
            if play.origin.is_none() {
                let sample = asset
                    .take_tracks(take)
                    .iter()
                    .rev()
                    .find_map(|track| match track {
                        SeqTrack::Transform { entity, keys } if owner_track(asset, *entity) => {
                            sample_transform(keys, play.time)
                        }
                        _ => None,
                    });
                if let Some((pos, rot, scale)) = sample {
                    let pose = self
                        .world_transform_of(owner)
                        .ok_or("missing timeline owner")?;
                    play.origin =
                        Some(recover_owner_origin(pose, pos, rot, scale)?.to_cols_array());
                }
            }
        }
        self.mechanism_sequence_plays = restored;
        Ok(())
    }

    /// Start or restart one mechanism timeline. All other mechanisms and the
    /// scene cinematic timeline keep their own clocks and current poses.
    pub(crate) fn play_mechanism_sequence(&mut self, owner: u64, rel: &str) -> Result<(), String> {
        self.validate_mechanism_sequence(rel)?;
        let key = super::graph_rel_key(rel);
        self.mechanism_sequence_plays
            .retain(|playback| playback.owner != owner);
        let playback = MechanismSequencePlayback {
            owner,
            rel: key.clone(),
            time: 0.0,
            accum: 0.0,
            origin: self
                .world_transform_of(owner)
                .map(|pose| pose.to_cols_array()),
        };
        self.apply_mechanism_sequence_frame(&playback);
        self.mechanism_sequence_plays.push(playback);
        self.emit_mechanism_sequence_lifecycle(owner, &key, "sequence-started", 0.0);
        self.fire_mechanism_sequence_events(&key, -1e-4, 0.0);
        Ok(())
    }

    fn emit_mechanism_sequence_lifecycle(&mut self, owner: u64, rel: &str, event: &str, time: f32) {
        let name = format!("{event}:{rel}");
        let position = self.sequence_frame_camera_pos().to_array();
        let camera = self.play_source_camera_id().unwrap_or(0);
        self.post_event(&name, owner, time, false, position, camera);
    }

    /// Apply exactly one assigned non-camera sequence using the established
    /// transform/property batch, without touching editor authoring state.
    fn apply_mechanism_sequence_frame(&mut self, play: &MechanismSequencePlayback) {
        let rel = play.rel.as_str();
        let layers = std::mem::take(&mut self.sequence_layers);
        if !layers.is_empty() {
            if let Some(layer) = layers
                .iter()
                .find(|layer| super::graph_rel_key(&layer.rel) == rel)
            {
                self.apply_frame_with_owner(&[(layer.take, &layer.asset)], play.time, Some(play));
            }
            self.sequence_layers = layers;
        } else if let Some(asset) = self.sequence_asset.take() {
            if self
                .sequence_rel
                .as_deref()
                .is_some_and(|path| super::graph_rel_key(path) == rel)
            {
                self.apply_frame_with_owner(&[(self.sequence_take, &asset)], play.time, Some(play));
            }
            self.sequence_asset = Some(asset);
        }
    }

    /// Existing event and Animator-cue dispatch, restricted to this timeline.
    fn fire_mechanism_sequence_events(&mut self, rel: &str, from: f32, to: f32) {
        let mut events: Vec<SeqEvent> = Vec::new();
        let mut cues: Vec<(f32, u64, String, f32, u32)> = Vec::new();
        if let Some((asset, take)) = self.mechanism_sequence_asset(rel) {
            for track in asset.take_tracks(take) {
                match track {
                    SeqTrack::Event { events: list } => {
                        events.extend(
                            events_between(list, from, to)
                                .into_iter()
                                .map(|event| self.resolve_sequence_event(asset, event)),
                        );
                    }
                    SeqTrack::Anim { entity, keys } => {
                        let entity = self.resolve_sequence_entity(asset, *entity);
                        cues.extend(
                            anim_cues_between(keys, from, to)
                                .into_iter()
                                .map(|cue| (cue.t, entity, cue.clip.clone(), cue.fade, cue.layer)),
                        );
                    }
                    _ => {}
                }
            }
        }
        events.sort_by(|a, b| a.t.total_cmp(&b.t));
        cues.sort_by(|a, b| a.0.total_cmp(&b.0));
        for event in events {
            self.play_sequence_event(&event);
        }
        for (_, entity, clip, fade, layer) in cues {
            self.play_sequence_clip(entity, &clip, fade, layer);
        }
    }

    /// Run all mechanism clocks after the cinematic sequence has applied its
    /// frame, so independently authored mechanism transforms stay authoritative.
    fn update_mechanism_sequence_plays(&mut self, dt: f32) {
        let mut survivors = Vec::new();
        for mut playback in std::mem::take(&mut self.mechanism_sequence_plays) {
            let Some((asset, take)) = self.mechanism_sequence_asset(&playback.rel) else {
                self.emit_mechanism_sequence_lifecycle(
                    playback.owner,
                    &playback.rel,
                    "sequence-stopped",
                    playback.time,
                );
                continue;
            };
            let duration = asset.take_duration(take);
            playback.accum = (playback.accum + dt.max(0.0)).min(PLAY_FIXED_DT * 4.0);
            while playback.accum >= PLAY_FIXED_DT && playback.time < duration {
                let next = (playback.time + PLAY_FIXED_DT).min(duration);
                if next <= playback.time {
                    playback.time = duration;
                    break;
                }
                self.fire_mechanism_sequence_events(&playback.rel, playback.time, next);
                playback.time = next;
                playback.accum -= PLAY_FIXED_DT;
            }
            self.apply_mechanism_sequence_frame(&playback);
            if playback.time >= duration {
                self.emit_mechanism_sequence_lifecycle(
                    playback.owner,
                    &playback.rel,
                    "sequence-finished",
                    playback.time,
                );
            } else {
                survivors.push(playback);
            }
        }
        self.mechanism_sequence_plays = survivors;
    }

    /// Запуск назначенного сцене файла по rel-пути, независимо от autoplay.
    /// Выбор тейка остаётся в настройках сцены. Не меняет authoring-слои.
    pub fn play_named_sequence(&mut self, rel: &str) -> bool {
        if !self.playing {
            return false;
        }
        let key = super::graph_rel_key(rel);
        if key.is_empty() {
            return false;
        }
        let selection = if let Some(index) = self
            .sequence_layers
            .iter()
            .position(|layer| super::graph_rel_key(&layer.rel) == key)
        {
            SequenceSelection::Layer(index)
        } else if self.sequence_layers.is_empty()
            && self.sequence_asset.is_some()
            && self
                .sequence_rel
                .as_deref()
                .is_some_and(|path| super::graph_rel_key(path) == key)
        {
            SequenceSelection::Direct
        } else {
            return false;
        };
        self.stop_current_sequence();
        self.start_selected_sequence(selection);
        true
    }

    fn start_selected_sequence(&mut self, selection: SequenceSelection) {
        self.sequence_accum = 0.0;
        self.sequence_play = Some(SequencePlayback {
            time: 0.0,
            playing: true,
            finished: false,
            selection,
        });
        if self.sequence_owns_camera() {
            self.play_cam_manual = false;
        }
        self.apply_play_sequence_time(0.0);
        self.emit_sequence_lifecycle("sequence-started");
        self.fire_sequence_events(-1e-4, 0.0);
    }

    pub fn pause_current_sequence(&mut self) -> bool {
        let Some(playback) = self.sequence_play.as_mut() else {
            return false;
        };
        if !playback.playing || playback.finished {
            return false;
        }
        playback.playing = false;
        self.sequence_accum = 0.0;
        true
    }

    pub fn resume_current_sequence(&mut self) -> bool {
        let Some(playback) = self.sequence_play.as_mut() else {
            return false;
        };
        if playback.playing || playback.finished {
            return false;
        }
        playback.playing = true;
        self.sequence_accum = 0.0;
        true
    }

    /// Seek поз/свойств, без событий и без повторного запуска клипов.
    pub fn seek_current_sequence(&mut self, time: f32) -> bool {
        let Some(playback) = self.sequence_play else {
            return false;
        };
        if playback.finished || !time.is_finite() {
            return false;
        }
        let time = time.clamp(0.0, self.play_sequence_duration(playback.selection));
        if let Some(playback) = self.sequence_play.as_mut() {
            playback.time = time;
        }
        self.sequence_accum = 0.0;
        self.apply_play_sequence_time(time);
        if self.time_overrides.hours.is_some() {
            self.time_state.invalidate_history();
        }
        true
    }

    /// Игровой Stop оставляет последнюю позу; выход из Play откатывает снимок.
    pub fn stop_current_sequence(&mut self) -> bool {
        if !self
            .sequence_play
            .is_some_and(|playback| !playback.finished)
        {
            return false;
        }
        self.emit_sequence_lifecycle("sequence-stopped");
        self.sequence_play = None;
        self.release_daylight_tracks();
        self.sequence_accum = 0.0;
        self.finish_sequence_record();
        true
    }

    fn release_daylight_tracks(&mut self) {
        if self.time_overrides.hours.is_some() {
            self.time_state.invalidate_history();
        }
        self.time_overrides = Default::default();
    }

    fn emit_sequence_lifecycle(&mut self, event: &str) {
        let Some(playback) = self.sequence_play else {
            return;
        };
        let rel = match playback.selection {
            SequenceSelection::Auto => None,
            SequenceSelection::Layer(index) => self
                .sequence_layers
                .get(index)
                .map(|layer| layer.rel.as_str()),
            SequenceSelection::Direct => self.sequence_rel.as_deref(),
        };
        let name = match rel {
            Some(rel) => format!("{event}:{}", super::graph_rel_key(rel)),
            None => event.to_string(),
        };
        let position = self.sequence_frame_camera_pos().to_array();
        let camera = self.play_source_camera_id().unwrap_or(0);
        self.post_event(&name, 0, playback.time, false, position, camera);
    }

    fn play_sequence_duration(&self, selection: SequenceSelection) -> f32 {
        if self.sequence_layers.is_empty() {
            self.sequence_asset
                .as_ref()
                .filter(|asset| selection.includes_direct(asset))
                .map(|asset| asset.take_duration(self.sequence_take))
                .unwrap_or(0.0)
        } else {
            self.sequence_layers
                .iter()
                .enumerate()
                .filter(|(index, layer)| selection.includes(*index, &layer.asset))
                .map(|(_, layer)| layer.asset.take_duration(layer.take))
                .fold(0.0f32, f32::max)
        }
    }

    fn apply_play_sequence_time(&mut self, time: f32) {
        let Some(playback) = self.sequence_play else {
            return;
        };
        let layers = std::mem::take(&mut self.sequence_layers);
        if !layers.is_empty() {
            let sources: Vec<(usize, &SequenceAsset)> = layers
                .iter()
                .enumerate()
                .filter(|(index, layer)| playback.selection.includes(*index, &layer.asset))
                .map(|(_, layer)| (layer.take, &layer.asset))
                .collect();
            if !sources.is_empty() {
                self.apply_sources_frame(&sources, time);
            }
            self.sequence_layers = layers;
        } else if let Some(asset) = self.sequence_asset.take() {
            if playback.selection.includes_direct(&asset) {
                self.apply_sequence_frame(&asset, self.sequence_take, time);
            }
            self.sequence_asset = Some(asset);
        }
    }

    /// Выход из Play: плеер снят (контент вернёт WorldSnapshot).
    pub(crate) fn stop_sequence_play(&mut self) {
        self.finish_sequence_record();
        self.sequence_play = None;
        self.release_daylight_tracks();
        self.mechanism_sequence_plays.clear();
        self.sequence_accum = 0.0;
    }

    /// Fixed-часы; поза применяется после камерных графов каждый кадр.
    pub(crate) fn sequence_update(&mut self, dt: f32) {
        self.sequence_record_update(dt);
        let Some(playback) = self.sequence_play else {
            self.update_mechanism_sequence_plays(dt);
            return;
        };
        if playback.finished {
            self.update_mechanism_sequence_plays(dt);
            return;
        }
        if !playback.playing {
            self.apply_play_sequence_time(playback.time);
            self.update_mechanism_sequence_plays(dt);
            return;
        }
        let duration = self.play_sequence_duration(playback.selection);
        self.sequence_accum = (self.sequence_accum + dt).min(PLAY_FIXED_DT * 4.0);
        let mut time = playback.time;
        while self.sequence_accum >= PLAY_FIXED_DT && time < duration {
            let next = (time + PLAY_FIXED_DT).min(duration);
            if next <= time {
                time = duration;
                break;
            }
            self.fire_sequence_events(time, next);
            time = next;
            self.sequence_accum -= PLAY_FIXED_DT;
        }
        let finished = time >= duration;
        if let Some(playback) = self.sequence_play.as_mut() {
            playback.time = time;
            playback.playing = !finished;
            playback.finished = finished;
        }
        self.apply_play_sequence_time(time);
        if finished {
            // Сначала финальный кадр/кат, только потом событие с позой камеры.
            self.emit_sequence_lifecycle("sequence-finished");
            self.release_daylight_tracks();
            self.finish_sequence_record();
            self.sequence_accum = 0.0;
        }
        self.update_mechanism_sequence_plays(dt);
    }

    /// Применить секвенцию в момент `t` (Play или превью редактора).
    /// Ассет временно вынимается: применение мутирует мир, заём поля не
    /// пересекается с `&mut self`.
    pub fn apply_sequence_time(&mut self, t: f32) {
        let t = t.max(0.0);
        let layers = std::mem::take(&mut self.sequence_layers);
        if !layers.is_empty() {
            self.apply_sequence_frame_layers(&layers, t);
            self.sequence_layers = layers;
            return;
        }
        let Some(asset) = self.sequence_asset.take() else {
            return;
        };
        let take = self.sequence_take.min(asset.take_count().saturating_sub(1));
        self.apply_sequence_frame(&asset, take, t);
        self.sequence_asset = Some(asset);
    }

    /// Скраббинг редактора: позы/свойства и точный seek аниматоров без
    /// событий и триггеров (Э11). Композиция — все слои сцены.
    pub fn sequence_seek(&mut self, t: f32) {
        let t = t.max(0.0);
        let layers = std::mem::take(&mut self.sequence_layers);
        if !layers.is_empty() {
            let sources: Vec<(usize, &SequenceAsset)> =
                layers.iter().map(|l| (l.take, &l.asset)).collect();
            self.apply_sequence_frame_layers(&layers, t);
            self.sequence_anim_scrub_sources(&sources, t);
            self.sequence_cut_base_restore_sources(&sources, t);
            self.sequence_layers = layers;
            return;
        }
        let Some(asset) = self.sequence_asset.take() else {
            return;
        };
        let take = self.sequence_take.min(asset.take_count().saturating_sub(1));
        self.apply_sequence_frame(&asset, take, t);
        self.sequence_anim_scrub_sources(&[(take, &asset)], t);
        self.sequence_cut_base_restore_sources(&[(take, &asset)], t);
        self.sequence_asset = Some(asset);
    }

    /// Применение ЧЕРНОВИКА панели (ассет не обязан быть в мире/сцене):
    /// позы/камеры/свойства и точный seek аниматоров в момент `t`
    /// выбранного тейка, события и триггеры не играют.
    pub fn sequence_apply_asset(&mut self, asset: &SequenceAsset, take: usize, t: f32) {
        let t = t.max(0.0);
        let layers = std::mem::take(&mut self.sequence_layers);
        let sources = compose_sources(&layers, None, asset, take);
        self.apply_sources_frame(&sources, t);
        self.sequence_anim_scrub_sources(&sources, t);
        self.sequence_cut_base_restore_sources(&sources, t);
        self.sequence_layers = layers;
    }

    /// Применение черновика панели поверх композиции сцены: слой открытого
    /// файла заменяется черновиком (если файл в списке), иначе черновик
    /// добавляется верхним слоем.
    pub fn sequence_apply_asset_composed(
        &mut self,
        rel: Option<&str>,
        asset: &SequenceAsset,
        take: usize,
        t: f32,
    ) {
        let t = t.max(0.0);
        let layers = std::mem::take(&mut self.sequence_layers);
        let sources = compose_sources(&layers, rel, asset, take);
        self.apply_sources_frame(&sources, t);
        self.sequence_anim_scrub_sources(&sources, t);
        self.sequence_cut_base_restore_sources(&sources, t);
        self.sequence_layers = layers;
    }

    /// Полный скраб превью (Э11): кадр в `to`, точный seek аниматоров и
    /// события/звуки на пересечении `(from, to]` — только вперёд. Клиповые
    /// Anim-cue событием не «стартуют»: состояние задаёт seek. Возвращает
    /// сработавшие события для лога панели.
    pub fn sequence_scrub_asset(
        &mut self,
        asset: &SequenceAsset,
        take: usize,
        from: f32,
        to: f32,
    ) -> Vec<SeqEvent> {
        let layers = std::mem::take(&mut self.sequence_layers);
        let sources = compose_sources(&layers, None, asset, take);
        let fired = self.sequence_scrub_sources(&sources, from, to);
        self.sequence_layers = layers;
        fired
    }

    /// Полный скраб черновика поверх композиции сцены (панель): поза/seek
    /// всех слоёв, события в `(from, to]` всех слоёв — только вперёд.
    pub fn sequence_scrub_asset_composed(
        &mut self,
        rel: Option<&str>,
        asset: &SequenceAsset,
        take: usize,
        from: f32,
        to: f32,
    ) -> Vec<SeqEvent> {
        let layers = std::mem::take(&mut self.sequence_layers);
        let sources = compose_sources(&layers, rel, asset, take);
        let fired = self.sequence_scrub_sources(&sources, from, to);
        self.sequence_layers = layers;
        fired
    }

    fn sequence_scrub_sources(
        &mut self,
        sources: &[(usize, &SequenceAsset)],
        from: f32,
        to: f32,
    ) -> Vec<SeqEvent> {
        let to = to.max(0.0);
        self.apply_sources_frame(sources, to);
        self.sequence_anim_scrub_sources(sources, to);
        self.sequence_cut_base_restore_sources(sources, to);
        if to <= from {
            return Vec::new();
        }
        let mut fired: Vec<(f32, usize, SeqEvent)> = Vec::new();
        for (slot, (take, asset)) in sources.iter().enumerate() {
            for track in asset.take_tracks(*take) {
                let SeqTrack::Event { events } = track else {
                    continue;
                };
                fired.extend(events_between(events, from, to).into_iter().map(|ev| {
                    let event = self.resolve_sequence_event(asset, ev);
                    (event.t, slot, event)
                }));
            }
        }
        fired.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let fired: Vec<SeqEvent> = fired.into_iter().map(|(.., ev)| ev).collect();
        for ev in &fired {
            self.play_sequence_event(ev);
        }
        fired
    }

    // ─── Скраб превью: точный seek аниматоров (Э11) ─────────────────────

    /// Старт скраба превью: бэкап аниматоров затронутых треком Anim
    /// инстансов, снятие NLA-оверлея и базовые камеры. Повторный вызов
    /// (смена тейка) сначала возвращает прежний скраб.
    pub fn sequence_scrub_begin(&mut self, asset: &SequenceAsset, take: usize) {
        self.sequence_scrub_begin_composed(None, asset, take);
    }

    /// Старт скраба превью поверх композиции сцены: черновик открытого
    /// файла заменяет свой слой (или добавляется сверху). Бэкап — по
    /// инстансу и отдельно по каждому затронутому слою аниматора.
    pub fn sequence_scrub_begin_composed(
        &mut self,
        rel: Option<&str>,
        asset: &SequenceAsset,
        take: usize,
    ) {
        if self.seq_scrub_active {
            self.reset_sequence_scrub();
        }
        self.seq_scrub_backup.clear();
        self.seq_scrub_layer_backup.clear();
        self.seq_scrub_nla_backup.clear();
        let layers = std::mem::take(&mut self.sequence_layers);
        let sources = compose_sources(&layers, rel, asset, take);
        // Звуки событий — один раз на старт превью, не на каждый шаг скраба.
        for (_, a) in &sources {
            self.ensure_sequence_sounds(a);
        }
        self.seq_scrub_view_camera = self.view_camera;
        self.seq_scrub_active_camera = self.cameras.iter().position(|c| c.active);
        let mut instances: Vec<usize> = Vec::new();
        let mut pairs: std::collections::BTreeSet<(usize, usize)> =
            std::collections::BTreeSet::new();
        for (take, a) in &sources {
            for track in a.take_tracks(*take) {
                let SeqTrack::Anim { entity, keys } = track else {
                    continue;
                };
                let entity = self.resolve_sequence_entity(a, *entity);
                if let Some(inst) = self.instances.iter().position(|o| o.id == entity) {
                    instances.push(inst);
                    for k in keys {
                        pairs.insert((inst, k.layer as usize));
                    }
                }
            }
        }
        instances.sort_unstable();
        instances.dedup();
        for inst in &instances {
            let Some(animator) = self.animators.iter().find(|a| a.instance == *inst) else {
                continue;
            };
            let mut backup = animator.clone();
            // На скрабе NLA не оценивается: позу задаёт seek клипа.
            self.seq_scrub_nla_backup.insert(*inst, backup.nla.take());
            self.seq_scrub_backup.insert(*inst, backup);
        }
        // Бэкап конкретных слоёв: изменившийся слой восстанавливается
        // поштучно, остальные слои того же инстанса не сбрасываются.
        for (inst, layer) in &pairs {
            let backup = self
                .animators
                .iter()
                .find(|a| a.instance == *inst)
                .and_then(|a| a.controller.layer(*layer))
                .cloned();
            self.seq_scrub_layer_backup.insert((*inst, *layer), backup);
        }
        for inst in &instances {
            if let Some(animator) = self.animators.iter_mut().find(|a| a.instance == *inst) {
                animator.nla = None;
            }
        }
        self.sequence_layers = layers;
        self.seq_scrub_instances = instances;
        self.seq_scrub_applied_layers.clear();
        self.seq_scrub_warned_clips.clear();
        self.seq_scrub_active = true;
    }

    /// Конец скраба: аниматоры/NLA/камеры возвращаются из бэкапа. Полный
    /// restore мира — `stop_preview` (WorldSnapshot), кадры Play не
    /// перетираются: зовётся до/вместо restore при входе в Play.
    pub fn sequence_scrub_end(&mut self) {
        if !self.seq_scrub_active {
            return;
        }
        self.reset_sequence_scrub();
        self.seq_scrub_view_camera = None;
        self.seq_scrub_active_camera = None;
    }

    /// Снять скраб без восстановления поз/камер: вход в Play уже владеет
    /// миром, restore поверх Play недопустим. NLA возвращается (Play его
    /// тикает), бэкап позы отбрасывается.
    pub fn sequence_scrub_cancel(&mut self) {
        if !self.seq_scrub_active {
            return;
        }
        for (inst, nla) in std::mem::take(&mut self.seq_scrub_nla_backup) {
            if let Some(animator) = self.animators.iter_mut().find(|a| a.instance == inst) {
                animator.nla = nla;
            }
        }
        self.seq_scrub_backup.clear();
        self.seq_scrub_layer_backup.clear();
        self.seq_scrub_instances.clear();
        self.seq_scrub_applied_layers.clear();
        self.seq_scrub_warned_clips.clear();
        self.seq_scrub_active = false;
        self.release_daylight_tracks();
        self.seq_scrub_view_camera = None;
        self.seq_scrub_active_camera = None;
    }

    /// Возврат аниматоров/NLA/камер скраба к базе и снятие флагов.
    fn reset_sequence_scrub(&mut self) {
        let backups = std::mem::take(&mut self.seq_scrub_backup);
        for (inst, backup) in backups {
            if let Some(animator) = self.animators.iter_mut().find(|a| a.instance == inst) {
                *animator = backup;
            }
            if let Some(nla) = self.seq_scrub_nla_backup.remove(&inst) {
                if let Some(animator) = self.animators.iter_mut().find(|a| a.instance == inst) {
                    animator.nla = nla;
                }
            }
        }
        self.seq_scrub_nla_backup.clear();
        self.seq_scrub_layer_backup.clear();
        self.seq_scrub_instances.clear();
        self.seq_scrub_applied_layers.clear();
        self.seq_scrub_warned_clips.clear();
        self.seq_scrub_active = false;
        self.release_daylight_tracks();
        // База `None` — тоже валидное состояние (активной камеры нет).
        let base = self.seq_scrub_active_camera;
        for (i, c) in self.cameras.iter_mut().enumerate() {
            c.active = base == Some(i);
        }
        self.view_camera = self.seq_scrub_view_camera;
    }

    /// Точный seek клипа по имени на слое (Э11): резолв как у
    /// `play_sequence_clip` (регистронезависимо), `play_on` с fade 0,
    /// `update` для весов и только ПОСЛЕ него `set_time` — sync-группа не
    /// перетирает время. Шаг dt=0 не спамит события клипа.
    pub fn anim_seek_clip_on(
        &mut self,
        instance: usize,
        layer: usize,
        clip_name: &str,
        local_t: f32,
    ) -> bool {
        let Some(animator) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return false;
        };
        let Some(skin) = self.meshes.skin_of(animator.mesh) else {
            return false;
        };
        let Some(ci) = skin
            .clips
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(clip_name))
        else {
            log::warn!("секвенция: у инстанса {instance} нет клипа «{clip_name}» для скраба");
            return false;
        };
        animator.controller.ensure_layer(layer);
        let Some(l) = animator.controller.layer_mut(layer) else {
            return false;
        };
        // Прочие клипы слоя гасятся мгновенно: один прямой клип слоя —
        // детерминированная поза (как play_clip), а не бленд с прошлым cue.
        let others: Vec<usize> = l
            .controller
            .active_clips()
            .iter()
            .map(|c| c.clip)
            .filter(|c| *c != ci)
            .collect();
        for c in others {
            l.controller.stop(c, 0.0);
        }
        l.controller.play(ci, 0.0);
        animator
            .controller
            .update(&skin.clips, &skin.blend_spaces, 0.0, &self.sync_groups);
        if let Some(l) = animator.controller.layer_mut(layer) {
            l.controller.set_time(ci, local_t);
        }
        // События/кривые шага dt=0 — в шину аниматора не отдаём (скраб).
        animator.controller.take_events();
        animator.controller.take_curves();
        if let Some(id) = self.instances.get(instance).map(|o| o.id) {
            self.footsteps.reset_entity(id);
        }
        true
    }

    /// Состояние Anim-треков тейка в момент `t`: у каждого трека последний
    /// cue <= t; `local_t` — время внутри клипа (Play играет loop).
    /// Инстанс, чей набор `(слой, клип)` изменился или опустел, сначала
    /// возвращается из бэкапа: иначе клип будущего cue оставался бы на
    /// слое, которого в желаемом состоянии больше нет.
    fn sequence_anim_scrub_sources(&mut self, sources: &[(usize, &SequenceAsset)], t: f32) {
        // Желаемое состояние по (инстанс, слой аниматора): слой источников
        // композиции идёт по порядку, поздний перекрывает ранний; внутри
        // источника побеждает последний трек. local_t — у победителя.
        let mut desired: Vec<(usize, usize, String, f32)> = Vec::new();
        for (take, asset) in sources {
            for track in asset.take_tracks(*take) {
                let SeqTrack::Anim { entity, keys } = track else {
                    continue;
                };
                let entity = self.resolve_sequence_entity(asset, *entity);
                let Some(inst) = self.instances.iter().position(|o| o.id == entity) else {
                    continue;
                };
                let Some(cue) = keys
                    .iter()
                    .filter(|k| k.t <= t)
                    .max_by(|a, b| a.t.total_cmp(&b.t))
                else {
                    continue;
                };
                let Some(animator) = self.animators.iter().find(|a| a.instance == inst) else {
                    continue;
                };
                let Some(skin) = self.meshes.skin_of(animator.mesh) else {
                    continue;
                };
                let Some(clip) = skin
                    .clips
                    .iter()
                    .find(|c| c.name.eq_ignore_ascii_case(&cue.clip))
                else {
                    // Один warn на клип за превью: скраб зовёт это каждый шаг.
                    let key = format!("{entity}:{}", cue.clip);
                    if self.seq_scrub_warned_clips.insert(key) {
                        log::warn!(
                            "секвенция: у сущности {entity} нет клипа «{}» для скраба",
                            cue.clip
                        );
                    }
                    continue;
                };
                let local_t = if clip.duration > 0.0 {
                    (t - cue.t).rem_euclid(clip.duration)
                } else {
                    0.0
                };
                let want = (inst, cue.layer as usize, cue.clip.clone(), local_t);
                if let Some(slot) = desired
                    .iter_mut()
                    .find(|(i, l, ..)| *i == inst && *l == cue.layer as usize)
                {
                    *slot = want;
                } else {
                    desired.push(want);
                }
            }
        }

        // Состояние по ключу (инстанс, слой): изменившиеся ключи
        // восстанавливают ТОЛЬКО свой слой из бэкапа.
        let mut state: std::collections::BTreeMap<(usize, usize), String> =
            std::collections::BTreeMap::new();
        for (inst, layer, name, _) in &desired {
            state.insert((*inst, *layer), name.clone());
        }
        let mut prev: std::collections::BTreeMap<(usize, usize), String> =
            std::collections::BTreeMap::new();
        for (inst, layer, name) in &self.seq_scrub_applied_layers {
            prev.insert((*inst, *layer), name.clone());
        }
        let mut changed: std::collections::BTreeSet<(usize, usize)> =
            std::collections::BTreeSet::new();
        changed.extend(prev.keys().copied());
        changed.extend(state.keys().copied());
        for key in changed {
            if prev.get(&key) == state.get(&key) {
                continue;
            }
            let (inst, layer) = key;
            match self.seq_scrub_layer_backup.get(&key).cloned() {
                Some(Some(backup)) => {
                    if let Some(animator) = self.animators.iter_mut().find(|a| a.instance == inst) {
                        if let Some(slot) = animator.controller.layer_mut(layer) {
                            *slot = backup;
                        }
                    }
                }
                Some(None) => {
                    // Слоя на старте не было (создан скрабом): сброс
                    // инстанса целиком, затем все желаемые клипы заново.
                    if let Some(backup) = self.seq_scrub_backup.get(&inst).cloned() {
                        if let Some(animator) =
                            self.animators.iter_mut().find(|a| a.instance == inst)
                        {
                            *animator = backup;
                            animator.nla = None;
                        }
                    }
                }
                None => {}
            }
        }

        self.seq_scrub_applied_layers = state
            .iter()
            .map(|((inst, layer), name)| (*inst, *layer, name.clone()))
            .collect();
        for (inst, layer, name, local_t) in desired {
            self.anim_seek_clip_on(inst, layer, &name, local_t);
        }
    }

    /// Кат назад в превью: кат-трек есть, но ключа <= t нет — возвращаем
    /// базовые `view_camera`/активную камеру вместо будущего ката.
    /// Вне скраба (Play) — no-op.
    fn sequence_cut_base_restore_sources(&mut self, sources: &[(usize, &SequenceAsset)], t: f32) {
        if !self.seq_scrub_active {
            return;
        }
        let mut has_cut = false;
        let mut any_le = false;
        for (take, asset) in sources {
            for tr in asset.take_tracks(*take) {
                if let SeqTrack::CameraCut { keys } = tr {
                    has_cut = true;
                    if keys.iter().any(|k| k.t <= t) {
                        any_le = true;
                    }
                }
            }
        }
        if !has_cut || any_le {
            return;
        }
        self.view_camera = self.seq_scrub_view_camera;
        let base = self.seq_scrub_active_camera;
        for (i, c) in self.cameras.iter_mut().enumerate() {
            c.active = base == Some(i);
        }
    }

    /// Применение треков тейка `take`: трансформы, камеры, кат, свойства.
    pub fn apply_sequence_frame(&mut self, asset: &SequenceAsset, take: usize, t: f32) {
        let take = take.min(asset.take_count().saturating_sub(1));
        self.apply_sources_frame(&[(take, asset)], t);
    }

    /// Применение скомпонованного кадра всех слоёв.
    fn apply_sequence_frame_layers(&mut self, layers: &[SequenceLayer], t: f32) {
        let sources: Vec<(usize, &SequenceAsset)> =
            layers.iter().map(|l| (l.take, &l.asset)).collect();
        self.apply_sources_frame(&sources, t);
    }

    /// Кадр композиции: треки источников идут по порядку, поздний слой
    /// перекрывает ранний (трансформы/камеры/каты/свойства last-wins),
    /// тряска камер складывается.
    fn apply_sources_frame(&mut self, sources: &[(usize, &SequenceAsset)], t: f32) {
        self.apply_frame_with_owner(sources, t, None);
    }

    fn apply_frame_with_owner(
        &mut self,
        sources: &[(usize, &SequenceAsset)],
        t: f32,
        playback: Option<&MechanismSequencePlayback>,
    ) {
        let mut batch: Vec<(EntitySlot, Mat4)> = Vec::new();
        let mut camera_poses: Vec<(usize, Vec3, f32, f32, f32)> = Vec::new();
        let mut look_at_cameras: Vec<(usize, Vec3, f32, u64)> = Vec::new();

        // 1) Трансформы объектов/пустышек/света.
        for (take, asset) in sources {
            for track in asset.take_tracks(*take) {
                if let SeqTrack::Transform { entity, keys } = track {
                    let Some((pos, rot, scale)) = sample_transform(keys, t) else {
                        continue;
                    };
                    if owner_track(asset, *entity) {
                        let Some(play) = playback else { continue };
                        let (Some(origin), Some(slot)) =
                            (play.origin, self.slot_of_any(play.owner))
                        else {
                            continue;
                        };
                        // Translation is in local metres. Keep nonuniform scale after rotation.
                        let (size, rotation, position) =
                            Mat4::from_cols_array(&origin).to_scale_rotation_translation();
                        let base = Mat4::from_rotation_translation(rotation, position);
                        batch.push((slot, base * trs(pos, rot, size * scale)));
                    } else if let Some(slot) =
                        self.slot_of_any(self.resolve_sequence_entity(asset, *entity))
                    {
                        batch.push((slot, trs(pos, rot, scale)));
                    }
                }
            }
        }

        // 2) Камеры: поза и FOV. Binding резолвится до last-wins.
        let mut camera_plans: Vec<(usize, crate::sequence::CameraSample, Option<u64>)> = Vec::new();
        for (take, asset) in sources {
            for track in asset.take_tracks(*take) {
                let SeqTrack::Camera {
                    entity,
                    spline,
                    keys,
                } = track
                else {
                    continue;
                };
                let sampled = if *spline {
                    crate::sequence::sample_camera_spline(keys, t)
                } else {
                    sample_camera(keys, t)
                };
                let Some(sample) = sampled else {
                    continue;
                };
                let entity = self.resolve_sequence_entity(asset, *entity);
                let Some(idx) = self.cameras.iter().position(|c| c.id == entity) else {
                    continue;
                };
                let look_at = if sample.look_at == 0 {
                    None
                } else {
                    let target = self.resolve_sequence_entity(asset, sample.look_at);
                    (target != 0).then_some(target)
                };
                let plan = (idx, sample, look_at);
                if let Some(slot) = camera_plans.iter_mut().find(|(i, ..)| *i == idx) {
                    *slot = plan;
                } else {
                    camera_plans.push(plan);
                }
            }
        }
        for (idx, sample, look_at) in camera_plans {
            if let Some(fov) = sample.fov {
                self.cameras[idx].fov = fov.clamp(1.0, 170.0);
            }
            if let Some(look_at) = look_at {
                look_at_cameras.push((idx, sample.pos, sample.roll, look_at));
            } else {
                let camera_id = self.cameras[idx].id;
                let (off_pos, off_yaw, off_pitch, off_roll) =
                    self.sequence_shake_offset(sources, camera_id, t);
                let pos = sample.pos + off_pos;
                let yaw = sample.yaw + off_yaw;
                let pitch = sample.pitch + off_pitch;
                let roll = sample.roll + off_roll;
                camera_poses.push((idx, pos, yaw, pitch, roll));
                batch.push((
                    EntitySlot::Camera(idx),
                    camera_basis_roll(pos, yaw, pitch, roll),
                ));
            }
        }
        if !batch.is_empty() {
            self.apply_transform_batch_ordered(batch);
        }

        // 3) look_at: цель уже в текущей позе.
        if !look_at_cameras.is_empty() {
            let mut second: Vec<(EntitySlot, Mat4)> = Vec::new();
            for (idx, pos, roll, target) in look_at_cameras {
                let Some(target_pos) = self.world_transform_of(target).map(|m| m.w_axis.truncate())
                else {
                    continue;
                };
                let camera_id = self.cameras.get(idx).map(|c| c.id).unwrap_or(0);
                let (off_pos, off_yaw, off_pitch, off_roll) =
                    self.sequence_shake_offset(sources, camera_id, t);
                let pos = pos + off_pos;
                let dir = target_pos - pos;
                if dir.length_squared() < 1e-8 {
                    continue;
                }
                let dir = dir.normalize();
                let yaw = dir.z.atan2(dir.x) + off_yaw;
                let pitch = dir.y.clamp(-1.0, 1.0).asin() + off_pitch;
                let roll = roll + off_roll;
                camera_poses.push((idx, pos, yaw, pitch, roll));
                second.push((
                    EntitySlot::Camera(idx),
                    camera_basis_roll(pos, yaw, pitch, roll),
                ));
            }
            if !second.is_empty() {
                self.apply_transform_batch_ordered(second);
            }
        }

        // 4) Кат: активная камера; camera в ключе тоже является слотом.
        let mut cut_id: Option<u64> = None;
        let mut cut_best = f32::NEG_INFINITY;
        for (take, asset) in sources {
            for track in asset.take_tracks(*take) {
                let SeqTrack::CameraCut { keys } = track else {
                    continue;
                };
                for k in keys {
                    if k.t <= t && k.t >= cut_best {
                        cut_best = k.t;
                        let camera = self.resolve_sequence_entity(asset, k.camera);
                        cut_id = (camera != 0).then_some(camera);
                    }
                }
            }
        }
        if let Some(cut_id) = cut_id {
            if let Some(idx) = self.cameras.iter().position(|c| c.id == cut_id) {
                if !self.cameras[idx].active {
                    self.set_active_camera(Some(idx));
                }
                if !self.playing {
                    self.view_camera = Some(cut_id);
                }
            }
        }

        // 5) Активная камера.
        if let Some(active_id) = self.play_source_camera_id() {
            let track_pose = camera_poses
                .iter()
                .find(|(idx, ..)| self.cameras.get(*idx).map(|c| c.id) == Some(active_id))
                .copied();
            if self.playing {
                if let Some((_, pos, yaw, pitch, roll)) = track_pose {
                    self.play_cam = PlayCamera {
                        pos,
                        yaw,
                        pitch,
                        roll,
                    };
                } else if cut_id == Some(active_id) {
                    self.sync_play_cam_from_node(active_id);
                }
            }
        }

        // 6) Свойства: last-wins.
        let had_hours = self.time_overrides.hours.is_some();
        // Independent mechanisms run after the cinematic pass in the same frame.
        if playback.is_none() {
            self.time_overrides = Default::default();
        }
        let mut enabled_values = BTreeMap::new();
        for (take, asset) in sources {
            for track in asset.take_tracks(*take) {
                let SeqTrack::Property { entity, path, keys } = track else {
                    continue;
                };
                // Clamped legacy tracks remain untouched. In automatic mode an
                // inactive layer must not hold daylight after its take ends.
                let automatic_channel = self.time_of_day.mode
                    != super::time_of_day::TimeMode::Manual
                    && super::time_of_day::SunOverrides::is_light_path(path);
                if (path == "time_of_day.hours" || automatic_channel)
                    && (playback.is_some()
                        || t > asset.take_duration(*take)
                        || keys.first().is_none_or(|key| t < key.t))
                {
                    continue;
                }
                let Some(value) = sample_property_for_path(keys, path, t) else {
                    continue;
                };
                let entity = self.resolve_sequence_entity(asset, *entity);
                if !property_path_known(entity, path) {
                    continue;
                }
                if path == "entity.enabled" || path == "interactable.enabled" {
                    enabled_values.insert((entity, path.as_str()), value);
                } else {
                    self.apply_sequence_property(entity, path, value);
                }
            }
        }
        for ((entity, path), value) in enabled_values {
            self.apply_sequence_property(entity, path, value);
        }
        if had_hours != self.time_overrides.hours.is_some() {
            self.time_state.invalidate_history();
        }
    }

    /// id сущности по слоту (для глубины иерархии).
    pub(crate) fn slot_entity_id(&self, slot: EntitySlot) -> Option<u64> {
        match slot {
            EntitySlot::Object(i) => self.instances.get(i).map(|o| o.id),
            EntitySlot::Light(i) => self.lights.get(i).map(|o| o.id),
            EntitySlot::Decal(i) => self.decals.get(i).map(|o| o.id),
            EntitySlot::Emitter(i) => self.emitters.get(i).map(|o| o.id),
            EntitySlot::Particles(i) => self.particles.get(i).map(|o| o.id),
            EntitySlot::Group(i) => self.groups.get(i).map(|o| o.id),
            EntitySlot::Camera(i) => self.cameras.get(i).map(|o| o.id),
            EntitySlot::PostVolume(i) => self.post_volumes.get(i).map(|o| o.id),
            EntitySlot::FogVolume(i) => self.fog_volume_nodes.get(i).map(|o| o.id),
            EntitySlot::ReflectionProbe(i) => self.reflection_probe_nodes.get(i).map(|o| o.id),
        }
    }

    /// Глубина сущности в иерархии: число предков. Циклы/сам-родитель
    /// обрываются (как recompute_hierarchy).
    fn slot_depth(&self, slot: EntitySlot) -> usize {
        let Some(id) = self.slot_entity_id(slot) else {
            return 0;
        };
        let mut depth = 0;
        let mut cur = id;
        let mut seen = std::collections::BTreeSet::new();
        while seen.insert(cur) {
            match self.parent_of_id(cur) {
                Some(p) if p != cur => {
                    depth += 1;
                    cur = p;
                }
                _ => break,
            }
        }
        depth
    }

    /// Пакет мировых трансформов с учётом иерархии: `set_world_transform_batch`
    /// переводит world→local по ТЕКУЩЕМУ миру родителя, поэтому предок и
    /// потомок в одной пачке дали бы потомку ошибку на дельту предка.
    fn apply_sequence_transforms(&mut self, batch: &[(EntitySlot, Mat4)]) {
        self.set_world_transform_batch(batch);
        if let Some(physics) = &mut self.play_physics {
            for &(slot, _) in batch {
                if let EntitySlot::Object(index) = slot {
                    let object = &self.instances[index];
                    if physics.body_kind(object.id) == Some(graphon_physics::BodyKind::Kinematic) {
                        physics.set_kinematic_pose(object.id, object.instance.transform);
                    }
                }
            }
        }
    }

    /// Пачка применяется по уровням глубины с recompute между уровнями.
    fn apply_transform_batch_ordered(&mut self, batch: Vec<(EntitySlot, Mat4)>) {
        if batch.is_empty() {
            return;
        }
        if batch.len() == 1 {
            self.apply_sequence_transforms(&batch);
            return;
        }
        let mut levels: std::collections::BTreeMap<usize, Vec<(EntitySlot, Mat4)>> =
            std::collections::BTreeMap::new();
        for item in batch {
            levels
                .entry(self.slot_depth(item.0))
                .or_default()
                .push(item);
        }
        for (_, chunk) in levels {
            self.apply_sequence_transforms(&chunk);
        }
    }

    /// Свойство секвенции: сцена (солнце/амбиент/пост/туман) или свет.
    fn apply_sequence_property(&mut self, entity: u64, path: &str, value: SeqValue) {
        if entity == 0 {
            if (path == "time_of_day.hours"
                || self.time_of_day.mode != super::time_of_day::TimeMode::Manual)
                && self.time_overrides.apply(path, value)
            {
                return;
            }
            match (path, value) {
                ("sun.azimuth", SeqValue::F32(az)) => {
                    let (_, el) = sun_angles(self.sun.dir_to_light);
                    self.sun.dir_to_light = sun_dir_from_angles(az, el);
                }
                ("sun.elevation", SeqValue::F32(el)) => {
                    let (az, _) = sun_angles(self.sun.dir_to_light);
                    self.sun.dir_to_light = sun_dir_from_angles(az, el);
                }
                ("sun.intensity", SeqValue::F32(v)) => self.sun.intensity = v.max(0.0),
                ("sun.color", SeqValue::Vec3(c)) => {
                    self.sun.color = Vec3::from_array(c);
                }
                ("ambient.sky", SeqValue::Vec3(c)) => {
                    self.ambient_sky = Vec3::from_array(c);
                }
                ("ambient.ground", SeqValue::Vec3(c)) => {
                    self.ambient_ground = Vec3::from_array(c);
                }
                ("post.exposure", SeqValue::F32(v)) => self.exposure = v.max(0.0),
                ("post.bloom_intensity", SeqValue::F32(v)) => {
                    self.post.bloom_intensity = v.max(0.0);
                }
                ("post.dof_focus_dist", SeqValue::F32(v)) => {
                    self.post.dof_focus_dist = v.max(0.0);
                }
                ("post.dof_max_coc", SeqValue::F32(v)) => {
                    self.post.dof_max_coc = v.max(0.0);
                }
                ("post.frame_width", SeqValue::F32(v)) => {
                    self.post.frame_width = v.clamp(0.0, 1.0);
                }
                ("post.saturation", SeqValue::F32(v)) => self.post.saturation = v,
                ("post.contrast", SeqValue::F32(v)) => self.post.contrast = v,
                ("post.temperature", SeqValue::F32(v)) => self.post.temperature = v,
                ("fog.density", SeqValue::F32(v)) => self.fog.density = v.max(0.0),
                ("fog.height_falloff", SeqValue::F32(v)) => {
                    self.fog.height_falloff = v.max(0.0);
                }
                _ => {}
            }
            return;
        }
        match (path, value) {
            ("entity.enabled", SeqValue::Bool(enabled)) => {
                self.bg_set_enabled(entity, enabled);
                return;
            }
            ("interactable.enabled", SeqValue::Bool(enabled)) => {
                if let Some(component) = self
                    .instances
                    .iter_mut()
                    .find(|o| o.id == entity)
                    .and_then(|o| o.interactable.as_mut())
                {
                    component.enabled = enabled;
                }
                return;
            }
            _ => {}
        }
        let Some(light) = self.lights.iter_mut().find(|l| l.id == entity) else {
            return;
        };
        match (path, value) {
            ("light.intensity", SeqValue::F32(v)) => light.intensity = v.max(0.0),
            ("light.color", SeqValue::Vec3(c)) => light.color = Vec3::from_array(c),
            ("light.radius", SeqValue::F32(v)) => light.radius = v.max(0.01),
            ("light.cast_shadows", SeqValue::Bool(v)) => light.cast_shadows = v,
            _ => {}
        }
    }

    /// Поза ноды активной камеры → play_cam (после ката без трека).
    fn sync_play_cam_from_node(&mut self, camera_id: u64) {
        let Some(c) = self.cameras.iter().find(|c| c.id == camera_id) else {
            return;
        };
        let (pos, yaw, pitch, roll) = camera_pose_decompose(c.transform);
        self.play_cam = PlayCamera {
            pos,
            yaw,
            pitch,
            roll,
        };
    }

    /// События и триггеры клипов активного тейка на пересечении `(from, to]`.
    fn fire_sequence_events(&mut self, from: f32, to: f32) {
        let mut events: Vec<(f32, usize, SeqEvent)> = Vec::new();
        let mut cues: Vec<(f32, usize, u64, String, f32, u32)> = Vec::new();
        let selection = self.sequence_play.map(|playback| playback.selection);
        let layers = std::mem::take(&mut self.sequence_layers);
        if layers.is_empty() {
            let Some(asset) = self.sequence_asset.take() else {
                return;
            };
            if selection.is_some_and(|selection| !selection.includes_direct(&asset)) {
                self.sequence_asset = Some(asset);
                return;
            }
            let take = self.sequence_take.min(asset.take_count().saturating_sub(1));
            for track in asset.take_tracks(take) {
                match track {
                    SeqTrack::Event { events: list } => {
                        events.extend(events_between(list, from, to).into_iter().map(|ev| {
                            let event = self.resolve_sequence_event(&asset, ev);
                            (event.t, 0, event)
                        }));
                    }
                    SeqTrack::Anim { entity, keys } => {
                        let entity = self.resolve_sequence_entity(&asset, *entity);
                        cues.extend(
                            anim_cues_between(keys, from, to)
                                .into_iter()
                                .map(|c| (c.t, 0, entity, c.clip.clone(), c.fade, c.layer)),
                        );
                    }
                    _ => {}
                }
            }
            self.sequence_asset = Some(asset);
        } else {
            for (slot, layer) in layers.iter().enumerate() {
                if selection.is_some_and(|selection| !selection.includes(slot, &layer.asset)) {
                    continue;
                }
                for track in layer.asset.take_tracks(layer.take) {
                    match track {
                        SeqTrack::Event { events: list } => {
                            events.extend(events_between(list, from, to).into_iter().map(|ev| {
                                let event = self.resolve_sequence_event(&layer.asset, ev);
                                (event.t, slot, event)
                            }));
                        }
                        SeqTrack::Anim { entity, keys } => {
                            let entity = self.resolve_sequence_entity(&layer.asset, *entity);
                            cues.extend(
                                anim_cues_between(keys, from, to)
                                    .into_iter()
                                    .map(|c| (c.t, slot, entity, c.clip.clone(), c.fade, c.layer)),
                            );
                        }
                        _ => {}
                    }
                }
            }
            self.sequence_layers = layers;
        }
        events.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        cues.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        for (.., ev) in events {
            self.play_sequence_event(&ev);
        }
        for (.., entity, clip, fade, layer) in cues {
            self.play_sequence_clip(entity, &clip, fade, layer);
        }
    }

    /// Позиция камеры кадра для событий `at: 0`: в Play — `play_cam`;
    /// в превью — камера, через которую реально смотрим (`view_camera`),
    /// иначе редакторский глаз. `play_cam` вне Play — прошлый кадр.
    fn sequence_frame_camera_pos(&self) -> Vec3 {
        if self.playing {
            return self.play_cam.pos;
        }
        if let Some(id) = self.view_camera {
            if let Some(c) = self.cameras.iter().find(|c| c.id == id) {
                return camera_pose_decompose(c.transform).0;
            }
        }
        self.camera_position()
    }

    /// Одно событие таймлайна: one-shot звук и `GameEvent::Custom`
    /// (позиция — трансформ `at` или камера кадра). Общая часть Play и
    /// полного скраба превью.
    fn play_sequence_event(&mut self, ev: &SeqEvent) {
        let camera_pos = self.sequence_frame_camera_pos();
        let pos = if ev.at != 0 {
            self.world_transform_of(ev.at)
                .map(|m| m.w_axis.truncate())
                .unwrap_or(camera_pos)
        } else {
            camera_pos
        };
        if let Some(sound) = &ev.sound {
            // Тот же нормализованный ключ, что загружен в библиотеку;
            // procedural:* остаётся как есть, пустой ключ — не звук.
            let raw = sound.buffer.trim();
            let buffer =
                super::load::normalize_audio_buffer_key(raw).unwrap_or_else(|| raw.to_string());
            if !buffer.is_empty() {
                self.play_sound_requests.push(PlaySoundRequest {
                    buffer,
                    bus: sound.bus.clone(),
                    pos,
                    gain: sound.gain.max(0.0),
                    pitch: sound.pitch.max(0.01),
                    trim: (0.0, 0.0),
                    options: graphon_audio::OneShotOptions::default(),
                });
            }
        }
        if !ev.name.is_empty() {
            self.queue_play_event(GameEvent::Custom {
                name: ev.name.clone(),
                sender: 0,
                target: ev.at,
                f32: 0.0,
                flag: false,
                vec3: pos.to_array(),
                entity: ev.at,
            });
        }
    }

    /// Триггер клипа скелетной анимации по имени/тегу.
    fn play_sequence_clip(&mut self, entity: u64, clip: &str, fade: f32, layer: u32) {
        let Some(idx) = self.instances.iter().position(|o| o.id == entity) else {
            return;
        };
        let mesh = self.instances[idx].instance.mesh;
        let Some(skin) = self.meshes.skin_of(mesh) else {
            return;
        };
        let Some(ci) = skin
            .clips
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(clip))
        else {
            log::warn!("секвенция: у сущности {entity} нет клипа «{clip}»");
            return;
        };
        if layer == 0 {
            self.play_clip(idx, ci, fade);
        } else {
            let layer = layer as usize;
            if let Some(a) = self.animators.iter_mut().find(|a| a.instance == idx) {
                a.controller.ensure_layer(layer);
            }
            self.play_clip_on(idx, layer, ci, fade);
        }
    }

    /// Резолв локального слота секвенции в сущность текущей сцены.
    /// Без binding число остаётся legacy-id. Нулевой слот не биндуется.
    pub(crate) fn resolve_sequence_entity(&self, asset: &SequenceAsset, entity: u64) -> u64 {
        if entity == 0 {
            return 0;
        }
        let Some(tag) = asset.bindings.get(&entity) else {
            return entity;
        };
        if tag == OWNER_BINDING {
            return 0;
        }
        self.find_by_tag(tag, false).into_iter().next().unwrap_or(0)
    }

    fn resolve_sequence_event(&self, asset: &SequenceAsset, event: &SeqEvent) -> SeqEvent {
        let mut event = event.clone();
        event.at = self.resolve_sequence_entity(asset, event.at);
        event
    }

    fn sequence_shake_offset(
        &self,
        sources: &[(usize, &SequenceAsset)],
        entity: u64,
        t: f32,
    ) -> (Vec3, f32, f32, f32) {
        let mut acc = (Vec3::ZERO, 0.0f32, 0.0f32, 0.0f32);
        for (take, asset) in sources {
            for track in asset.take_tracks(*take) {
                let SeqTrack::CameraShake { entity: slot, keys } = track else {
                    continue;
                };
                if self.resolve_sequence_entity(asset, *slot) != entity {
                    continue;
                }
                if let Some((pos, yaw, pitch, roll)) = sample_camera_shake_seeded(keys, t, entity) {
                    acc.0 += pos;
                    acc.1 += yaw;
                    acc.2 += pitch;
                    acc.3 += roll;
                }
            }
        }
        acc
    }

    /// Слот сущности любого пула по стабильному id (трансформы секвенции).
    fn slot_of_any(&self, id: u64) -> Option<EntitySlot> {
        if let Some(i) = self.instances.iter().position(|o| o.id == id) {
            return Some(EntitySlot::Object(i));
        }
        if let Some(i) = self.groups.iter().position(|o| o.id == id) {
            return Some(EntitySlot::Group(i));
        }
        if let Some(i) = self.cameras.iter().position(|o| o.id == id) {
            return Some(EntitySlot::Camera(i));
        }
        if let Some(i) = self.lights.iter().position(|o| o.id == id) {
            return Some(EntitySlot::Light(i));
        }
        if let Some(i) = self.emitters.iter().position(|o| o.id == id) {
            return Some(EntitySlot::Emitter(i));
        }
        if let Some(i) = self.particles.iter().position(|o| o.id == id) {
            return Some(EntitySlot::Particles(i));
        }
        if let Some(i) = self.decals.iter().position(|o| o.id == id) {
            return Some(EntitySlot::Decal(i));
        }
        if let Some(i) = self.post_volumes.iter().position(|o| o.id == id) {
            return Some(EntitySlot::PostVolume(i));
        }
        if let Some(i) = self.fog_volume_nodes.iter().position(|o| o.id == id) {
            return Some(EntitySlot::FogVolume(i));
        }
        self.reflection_probe_nodes
            .iter()
            .position(|o| o.id == id)
            .map(EntitySlot::ReflectionProbe)
    }
}

/// Источники скомпонованного кадра: слои сцены по порядку + черновик
/// панели. `rel` — файл черновика: его слой заменяется черновиком (иначе
/// черновик добавляется верхним). Без `rel` — черновик поверх всех слоёв.
fn compose_sources<'a>(
    layers: &'a [SequenceLayer],
    rel: Option<&str>,
    asset: &'a SequenceAsset,
    take: usize,
) -> Vec<(usize, &'a SequenceAsset)> {
    let take = take.min(asset.take_count().saturating_sub(1));
    let mut out: Vec<(usize, &'a SequenceAsset)> = Vec::new();
    let mut replaced = false;
    if let Some(rel) = rel {
        let key = super::graph_rel_key(rel);
        for layer in layers {
            if super::graph_rel_key(&layer.rel) == key {
                out.push((take, asset));
                replaced = true;
            } else {
                out.push((layer.take, &layer.asset));
            }
        }
        if !replaced {
            out.push((take, asset));
        }
    } else {
        for layer in layers {
            out.push((layer.take, &layer.asset));
        }
        out.push((take, asset));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sequence::{
        AnimCue, CameraKey, CutKey, PropertyKey, SeqEase, SeqSound, SeqTake, ShakeKey,
        TransformKey, SEQ_VERSION,
    };

    fn push_camera(world: &mut World, id: u64, pos: Vec3) {
        world.cameras.push(crate::world::CameraNode {
            tags: Vec::new(),
            id,
            name: format!("cam{id}"),
            parent: None,
            local: Mat4::from_translation(pos),
            transform: Mat4::from_translation(pos),
            fov: 50.0,
            near: 0.1,
            far: 100.0,
            projection: crate::scene::CamProjection::Perspective,
            post_stack: Vec::new(),
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            fly: false,
            speed: 6.0,
            sensitivity: 2.2,
            active: false,
            behavior_graph: Vec::new(),
            script_params: std::collections::BTreeMap::new(),
            canvas: None,
        });
    }

    fn shake_asset(amplitude: f32, rotation: f32, roll: f32) -> SequenceAsset {
        let shake_keys = vec![ShakeKey {
            t: 0.0,
            amplitude,
            frequency: 12.0,
            rotation,
            roll,
            ease: SeqEase::Linear,
        }];
        SequenceAsset {
            autoplay: true,
            version: SEQ_VERSION,
            bindings: std::collections::BTreeMap::new(),
            takes: Vec::new(),
            name: "shake".into(),
            duration: 2.0,
            tracks: vec![
                SeqTrack::Camera {
                    entity: 200,
                    spline: false,
                    keys: vec![CameraKey {
                        t: 0.0,
                        pos: [0.0, 2.0, -5.0],
                        yaw: 0.0,
                        pitch: 0.0,
                        roll: 0.0,
                        fov: None,
                        look_at: 0,
                        ease: SeqEase::Linear,
                    }],
                },
                SeqTrack::CameraCut {
                    keys: vec![CutKey {
                        t: 0.0,
                        camera: 200,
                    }],
                },
                SeqTrack::CameraShake {
                    entity: 200,
                    keys: shake_keys,
                },
            ],
        }
    }

    fn asset() -> SequenceAsset {
        SequenceAsset {
            autoplay: true,
            version: SEQ_VERSION,
            bindings: std::collections::BTreeMap::new(),
            takes: Vec::new(),
            name: "test".into(),
            duration: 2.0,
            tracks: vec![
                SeqTrack::Transform {
                    entity: 100,
                    keys: vec![
                        TransformKey {
                            t: 0.0,
                            pos: [0.0; 3],
                            rot: [0.0; 3],
                            scale: [1.0; 3],
                            ease: SeqEase::Linear,
                        },
                        TransformKey {
                            t: 2.0,
                            pos: [4.0, 0.0, 0.0],
                            rot: [0.0; 3],
                            scale: [1.0; 3],
                            ease: SeqEase::Linear,
                        },
                    ],
                },
                SeqTrack::Camera {
                    entity: 200,
                    spline: false,
                    keys: vec![CameraKey {
                        t: 0.0,
                        pos: [0.0, 2.0, -5.0],
                        yaw: 0.0,
                        pitch: 0.0,
                        roll: 0.0,
                        fov: Some(40.0),
                        look_at: 0,
                        ease: SeqEase::Linear,
                    }],
                },
                SeqTrack::CameraCut {
                    keys: vec![CutKey {
                        t: 0.0,
                        camera: 200,
                    }],
                },
                SeqTrack::Property {
                    entity: 0,
                    path: "post.exposure".into(),
                    keys: vec![
                        PropertyKey {
                            t: 0.0,
                            value: SeqValue::F32(1.0),
                            ease: SeqEase::Linear,
                        },
                        PropertyKey {
                            t: 2.0,
                            value: SeqValue::F32(2.0),
                            ease: SeqEase::Linear,
                        },
                    ],
                },
            ],
        }
    }

    fn world_with_sequence() -> World {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.sequence_asset = Some(asset());
        world.sequence_ref = Some(crate::scene::GesRef {
            uid: 0,
            path: "sequences/test.geseq".into(),
        });
        world.sequence_rel = Some("sequences/test.geseq".into());
        world
    }

    #[test]
    fn sequence_apply_moves_object_and_property() {
        let mut world = world_with_sequence();
        // Демо: первый объект id 1? Возьмём реальный id первого объекта.
        let id = world.instances[0].id;
        let mut a = asset();
        if let SeqTrack::Transform { entity, .. } = &mut a.tracks[0] {
            *entity = id;
        }
        world.sequence_asset = Some(a);
        world.apply_sequence_time(1.0);
        let pos = world.instances[0].instance.transform.w_axis.truncate();
        assert!((pos.x - 2.0).abs() < 1e-4, "pos={pos:?}");
        assert!((world.exposure - 1.5).abs() < 1e-4);
    }

    #[test]
    fn sequence_cut_sets_active_camera_and_play_pose() {
        let mut world = world_with_sequence();
        // Демо-сцена камер не имеет — добавим две.
        let cam = |id: u64, pos: Vec3| crate::world::CameraNode {
            tags: Vec::new(),
            id,
            name: format!("cam{id}"),
            parent: None,
            local: Mat4::from_translation(pos),
            transform: Mat4::from_translation(pos),
            fov: 50.0,
            near: 0.1,
            far: 100.0,
            projection: crate::scene::CamProjection::Perspective,
            post_stack: Vec::new(),
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            fly: false,
            speed: 6.0,
            sensitivity: 2.2,
            active: false,
            behavior_graph: Vec::new(),
            script_params: std::collections::BTreeMap::new(),
            canvas: None,
        };
        world.cameras.push(cam(200, Vec3::new(0.0, 2.0, -5.0)));
        world.cameras.push(cam(201, Vec3::new(5.0, 2.0, -5.0)));
        world.playing = true;
        world.apply_sequence_time(0.0);
        assert_eq!(world.play_source_camera_id(), Some(200));
        assert!((world.play_cam.pos - Vec3::new(0.0, 2.0, -5.0)).length() < 1e-4);
        assert_eq!(world.cameras[0].fov, 40.0);
    }

    /// Дубли Camera-трека одной камеры: поза последнего трека уходит и в
    /// ноду (batch), и в `play_cam` (раньше play_cam брал первый).
    #[test]
    fn duplicate_camera_tracks_last_wins_for_node_and_play_cam() {
        let mut world = world_with_sequence();
        push_camera(&mut world, 200, Vec3::new(0.0, 2.0, -5.0));
        world.set_active_camera(Some(0));
        world.playing = true;
        let key = |pos: Vec3| CameraKey {
            t: 0.0,
            pos: pos.to_array(),
            yaw: 0.0,
            pitch: 0.0,
            roll: 0.0,
            fov: Some(50.0),
            look_at: 0,
            ease: SeqEase::Linear,
        };
        let a_pos = Vec3::new(0.0, 2.0, -5.0);
        let b_pos = Vec3::new(7.0, 3.0, -2.0);
        world.sequence_asset = Some(SequenceAsset {
            autoplay: true,
            version: SEQ_VERSION,
            bindings: std::collections::BTreeMap::new(),
            takes: Vec::new(),
            name: "dup-camera".into(),
            duration: 2.0,
            tracks: vec![
                SeqTrack::Camera {
                    entity: 200,
                    spline: false,
                    keys: vec![key(a_pos)],
                },
                SeqTrack::Camera {
                    entity: 200,
                    spline: false,
                    keys: vec![key(b_pos)],
                },
            ],
        });
        world.apply_sequence_time(0.0);
        assert!(
            (world.play_cam.pos - b_pos).length() < 1e-4,
            "play_cam обязан взять последний трек: {:?}",
            world.play_cam.pos
        );
        let node = world.cameras.iter().find(|c| c.id == 200).unwrap();
        assert!(
            (node.transform.w_axis.truncate() - b_pos).length() < 1e-4,
            "нода обязана взять последний трек: {:?}",
            node.transform.w_axis.truncate()
        );
    }

    /// D6: fov дублей Camera-трека — last-wins по камере. `None` у финального
    /// трека не подхватывает fov раннего.
    #[test]
    fn duplicate_camera_tracks_last_fov_wins() {
        let mut world = world_with_sequence();
        push_camera(&mut world, 200, Vec3::new(0.0, 2.0, -5.0));
        assert_eq!(world.cameras[0].fov, 50.0, "стартовый fov");
        let camera_track = |fov: Option<f32>, pos: Vec3| SeqTrack::Camera {
            entity: 200,
            spline: false,
            keys: vec![CameraKey {
                t: 0.0,
                pos: pos.to_array(),
                yaw: 0.0,
                pitch: 0.0,
                roll: 0.0,
                fov,
                look_at: 0,
                ease: SeqEase::Linear,
            }],
        };
        let asset = |second_fov: Option<f32>| SequenceAsset {
            autoplay: true,
            version: SEQ_VERSION,
            bindings: std::collections::BTreeMap::new(),
            takes: Vec::new(),
            name: "dup-fov".into(),
            duration: 2.0,
            tracks: vec![
                camera_track(Some(30.0), Vec3::ZERO),
                camera_track(second_fov, Vec3::ZERO),
            ],
        };
        // Второй трек без fov: секвенция fov не меняет (не 30 от первого).
        world.sequence_asset = Some(asset(None));
        world.apply_sequence_time(0.0);
        assert_eq!(
            world.cameras[0].fov, 50.0,
            "None у последнего = fov прежний"
        );
        // Второй трек с fov: побеждает финальный план.
        world.sequence_asset = Some(asset(Some(60.0)));
        world.apply_sequence_time(0.0);
        assert_eq!(world.cameras[0].fov, 60.0, "fov финального трека");
    }

    #[test]
    fn sequence_events_fire_on_play_but_not_on_scrub() {
        let mut world = world_with_sequence();
        let mut a = asset();
        a.tracks.push(SeqTrack::Event {
            events: vec![SeqEvent {
                t: 0.5,
                name: "boom".into(),
                sound: Some(SeqSound {
                    buffer: "assets/sounds/boom.wav".into(),
                    bus: String::new(),
                    gain: 1.0,
                    pitch: 1.0,
                }),
                at: 0,
            }],
        });
        world.sequence_asset = Some(a);
        // Скраб события не стреляет.
        world.sequence_seek(0.5);
        assert!(world.play_sound_requests.is_empty());
        assert!(world.drain_game_events().is_empty());
        // Play: событие на 0.5 с.
        world.playing = true;
        world.start_sequence_play();
        for _ in 0..31 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        assert!(world
            .play_sound_requests
            .iter()
            .any(|r| r.buffer == "assets/sounds/boom.wav"));
        let events = world.drain_game_events();
        assert!(events.iter().any(|e| matches!(
            e,
            GameEvent::Custom { name, .. } if name == "boom"
        )));
    }

    #[test]
    fn camera_shake_offsets_play_pose_and_node() {
        let mut world = world_with_sequence();
        push_camera(&mut world, 200, Vec3::new(0.0, 2.0, -5.0));
        world.playing = true;
        world.sequence_asset = Some(shake_asset(0.2, 0.1, 0.1));
        let t = 0.3;
        world.apply_sequence_time(t);
        let (off, off_yaw, off_pitch, off_roll) = crate::sequence::sample_camera_shake_seeded(
            &[ShakeKey {
                t: 0.0,
                amplitude: 0.2,
                frequency: 12.0,
                rotation: 0.1,
                roll: 0.1,
                ease: SeqEase::Linear,
            }],
            t,
            200,
        )
        .unwrap();
        assert!(
            off.length() > 1e-6 || off_yaw.abs() > 1e-6 || off_roll.abs() > 1e-6,
            "шум должен быть ненулевым: {off:?} {off_yaw} {off_pitch} {off_roll}"
        );
        let base = Vec3::new(0.0, 2.0, -5.0);
        assert!((world.play_cam.pos - (base + off)).length() < 1e-4);
        assert!((world.play_cam.yaw - off_yaw).abs() < 1e-4);
        assert!((world.play_cam.pitch - off_pitch).abs() < 1e-4);
        assert!((world.play_cam.roll - off_roll).abs() < 1e-4);
        world.recompute_hierarchy();
        let node = world.cameras.iter().find(|c| c.id == 200).unwrap();
        assert!((node.transform.w_axis.truncate() - (base + off)).length() < 1e-4);
        // Повторное применение — та же поза (детерминизм).
        let (pos, yaw, pitch) = (world.play_cam.pos, world.play_cam.yaw, world.play_cam.pitch);
        world.apply_sequence_time(t);
        assert_eq!(world.play_cam.pos, pos);
        assert_eq!(world.play_cam.yaw, yaw);
        assert_eq!(world.play_cam.pitch, pitch);
    }

    #[test]
    fn zero_camera_shake_keeps_pose() {
        let mut world = world_with_sequence();
        push_camera(&mut world, 200, Vec3::new(0.0, 2.0, -5.0));
        world.playing = true;
        world.sequence_asset = Some(shake_asset(0.0, 0.0, 0.0));
        world.apply_sequence_time(0.3);
        assert!((world.play_cam.pos - Vec3::new(0.0, 2.0, -5.0)).length() < 1e-6);
        assert!(world.play_cam.yaw.abs() < 1e-6 && world.play_cam.pitch.abs() < 1e-6);
        world.recompute_hierarchy();
        let node = world.cameras.iter().find(|c| c.id == 200).unwrap();
        assert!((node.transform.w_axis.truncate() - Vec3::new(0.0, 2.0, -5.0)).length() < 1e-6);
    }

    #[test]
    fn camera_shake_applies_to_inactive_camera_node() {
        let mut world = world_with_sequence();
        push_camera(&mut world, 200, Vec3::new(0.0, 2.0, -5.0));
        push_camera(&mut world, 201, Vec3::new(5.0, 2.0, -5.0));
        world.playing = true;
        let mut a = shake_asset(0.2, 0.1, 0.0);
        a.tracks.push(SeqTrack::Camera {
            entity: 201,
            spline: false,
            keys: vec![CameraKey {
                t: 0.0,
                pos: [5.0, 2.0, -5.0],
                yaw: 0.0,
                pitch: 0.0,
                roll: 0.0,
                fov: None,
                look_at: 0,
                ease: SeqEase::Linear,
            }],
        });
        a.tracks.push(SeqTrack::CameraShake {
            entity: 201,
            keys: vec![ShakeKey {
                t: 0.0,
                amplitude: 0.2,
                frequency: 12.0,
                rotation: 0.1,
                roll: 0.0,
                ease: SeqEase::Linear,
            }],
        });
        world.sequence_asset = Some(a);
        let t = 0.3;
        world.apply_sequence_time(t);
        world.recompute_hierarchy();
        let (off, ..) = crate::sequence::sample_camera_shake_seeded(
            &[ShakeKey {
                t: 0.0,
                amplitude: 0.2,
                frequency: 12.0,
                rotation: 0.1,
                roll: 0.0,
                ease: SeqEase::Linear,
            }],
            t,
            201,
        )
        .unwrap();
        assert!(off.length() > 1e-6, "шум должен быть ненулевым");
        let node = world.cameras.iter().find(|c| c.id == 201).unwrap();
        assert!(!node.active, "камера не активна");
        assert!(
            (node.transform.w_axis.truncate() - (Vec3::new(5.0, 2.0, -5.0) + off)).length() < 1e-4
        );
    }

    /// Э8: roll-ключ не ломает направление look_at: forward смотрит на цель,
    /// крен наклоняет up, и play_cam получает тот же roll.
    #[test]
    fn look_at_with_roll_keeps_direction_and_tilts_up() {
        let mut world = world_with_sequence();
        push_camera(&mut world, 200, Vec3::new(0.0, 2.0, -5.0));
        let target = world.instances[0].id;
        let target_pos = world.instances[0].instance.transform.w_axis.truncate();
        world.set_active_camera(Some(0));
        world.playing = true;
        world.sequence_asset = Some(SequenceAsset {
            autoplay: true,
            version: SEQ_VERSION,
            bindings: std::collections::BTreeMap::new(),
            takes: Vec::new(),
            name: "roll-look".into(),
            duration: 1.0,
            tracks: vec![SeqTrack::Camera {
                entity: 200,
                spline: false,
                keys: vec![CameraKey {
                    t: 0.0,
                    pos: [0.0, 2.0, -5.0],
                    yaw: 0.0,
                    pitch: 0.0,
                    roll: 0.6,
                    fov: None,
                    look_at: target,
                    ease: SeqEase::Linear,
                }],
            }],
        });
        world.apply_sequence_time(0.0);
        world.recompute_hierarchy();
        let node = world.cameras.iter().find(|c| c.id == 200).unwrap();
        let eye = Vec3::new(0.0, 2.0, -5.0);
        let forward = -node.transform.z_axis.truncate().normalize();
        let expected = (target_pos - eye).normalize();
        assert!(
            (forward - expected).length() < 1e-4,
            "look_at задаёт направление: {forward:?} vs {expected:?}"
        );
        let up = node.transform.y_axis.truncate();
        assert!(
            up.dot(Vec3::Y).abs() < 0.95,
            "крен наклоняет up (не мировой Y): {up:?}"
        );
        assert!((world.play_cam.roll - 0.6).abs() < 1e-4);
    }

    /// Э8: start_play берёт крен из ноды-камеры, live-record пишет его в ключи.
    #[test]
    fn live_record_writes_camera_roll_from_play_pose() {
        let mut world = play_world_with_camera();
        let m = camera_basis_roll(Vec3::new(1.0, 2.0, -5.0), 0.3, -0.1, 0.4);
        let cam = world.cameras.iter_mut().find(|c| c.id == 200).unwrap();
        cam.local = m;
        cam.transform = m;
        world.start_play();
        assert!(
            (world.play_cam.roll - 0.4).abs() < 1e-4,
            "start_play decompose: {}",
            world.play_cam.roll
        );
        start_rec(&mut world, Some(200), Vec::new());
        for _ in 0..5 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        let tracks = stop_rec(&mut world).expect("запись");
        let keys = tracks
            .iter()
            .find_map(|t| match t {
                SeqTrack::Camera { entity, keys, .. } if *entity == 200 => Some(keys),
                _ => None,
            })
            .expect("Camera-трек");
        assert!(!keys.is_empty());
        assert!(
            keys.iter().all(|k| (k.roll - 0.4).abs() < 1e-4),
            "live-record пишет крен: {:?}",
            keys.first().map(|k| k.roll)
        );
        world.stop_play();
    }

    #[test]
    fn mechanism_owner_tracks_preserve_two_independent_rotated_instances() {
        for (rel, source, delta, angle) in [
            (
                "sequences/escape_exit.geseq",
                include_str!("../../../../assets/sequences/escape_exit.geseq"),
                3.3,
                0.0,
            ),
            (
                "sequences/escape_lever.geseq",
                include_str!("../../../../assets/sequences/escape_lever.geseq"),
                0.0,
                1.15,
            ),
        ] {
            let mut world = World::from_scene(&crate::scene::SceneData::demo());
            world.playing = true;
            let asset = SequenceAsset::from_geseq_str(source).unwrap();
            world.sequence_layers = vec![SequenceLayer {
                rel: rel.into(),
                take: 0,
                asset,
            }];
            let size = Vec3::new(1.2, 2.4, 0.5);
            let rotation = Vec3::new(0.0, 0.7, 0.3);
            let mut expected = Vec::new();
            for index in 0..2 {
                let owner = world.instances[index].id;
                let pos = Vec3::new(12.0 + index as f32 * 8.0, 4.0, -9.0);
                let start = trs(pos, rotation, size);
                world.set_world_transform(index, start);
                world.play_mechanism_sequence(owner, rel).unwrap();
                assert!(world
                    .world_transform_of(owner)
                    .unwrap()
                    .abs_diff_eq(start, 1e-4));
                expected.push((
                    owner,
                    trs(pos, rotation, Vec3::ONE) * trs(Vec3::Y * delta, Vec3::X * angle, size),
                ));
            }
            for _ in 0..90 {
                world.update_mechanism_sequence_plays(PLAY_FIXED_DT);
            }
            for (owner, pose) in expected {
                assert!(world
                    .world_transform_of(owner)
                    .unwrap()
                    .abs_diff_eq(pose, 1e-4));
            }
        }
    }

    #[test]
    fn mechanism_timelines_advance_independently_without_replacing_cinematic_playback() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        assert!(world.instances.len() >= 2);
        let first = world.instances[0].id;
        let second = world.instances[1].id;
        let make_mechanism = |name: &str, target: u64, distance: f32, event: &str| {
            let mut asset = SequenceAsset::new_empty(name);
            asset.autoplay = false;
            asset.duration = 0.5;
            asset.tracks = vec![
                SeqTrack::Transform {
                    entity: target,
                    keys: vec![
                        TransformKey {
                            t: 0.0,
                            pos: [0.0; 3],
                            rot: [0.0; 3],
                            scale: [1.0; 3],
                            ease: SeqEase::Linear,
                        },
                        TransformKey {
                            t: 0.5,
                            pos: [distance, 0.0, 0.0],
                            rot: [0.0; 3],
                            scale: [1.0; 3],
                            ease: SeqEase::Linear,
                        },
                    ],
                },
                SeqTrack::Event {
                    events: vec![SeqEvent {
                        t: 0.2,
                        name: event.into(),
                        sound: None,
                        at: target,
                    }],
                },
            ];
            asset
        };
        let mut cinematic = SequenceAsset::new_empty("cinematic");
        cinematic.autoplay = true;
        cinematic.duration = 2.0;
        cinematic.tracks.push(SeqTrack::Property {
            entity: 0,
            path: "time_of_day.hours".into(),
            keys: vec![PropertyKey {
                t: 0.,
                value: SeqValue::F32(6.),
                ease: SeqEase::Linear,
            }],
        });
        world.sequence_layers = vec![
            SequenceLayer {
                rel: "sequences/cinematic.geseq".into(),
                take: 0,
                asset: cinematic,
            },
            SequenceLayer {
                rel: "sequences/first.geseq".into(),
                take: 0,
                asset: make_mechanism("first", first, 5.0, "door-one"),
            },
            SequenceLayer {
                rel: "sequences/second.geseq".into(),
                take: 0,
                asset: make_mechanism("second", second, -7.0, "door-two"),
            },
        ];
        world.playing = true;
        world.start_sequence_play();
        assert_eq!(world.sequence_playback(), Some((0.0, true, false)));
        world
            .play_mechanism_sequence(first, "assets/sequences/first.geseq")
            .unwrap();
        for _ in 0..4 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        let first_time = world.mechanism_sequence_plays[0].time;
        assert!(first_time > 0.0);
        assert_eq!(world.time_overrides.hours, Some(6.));
        world
            .play_mechanism_sequence(second, "sequences/second.geseq")
            .unwrap();
        assert_eq!(world.mechanism_sequence_plays.len(), 2);
        assert_eq!(world.mechanism_sequence_plays[1].time, 0.0);
        assert!(world.sequence_playback().unwrap().1);
        for _ in 0..16 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        assert!(world.mechanism_sequence_plays[0].time > world.mechanism_sequence_plays[1].time);
        let first_x = world.instances[0].instance.transform.w_axis.x;
        let second_x = world.instances[1].instance.transform.w_axis.x;
        assert!(
            first_x > 0.0 && second_x < 0.0,
            "first={first_x}, second={second_x}"
        );
        assert!(
            world.stop_current_sequence(),
            "cinematic Stop must remain independent"
        );
        assert_eq!(world.sequence_playback(), None);
        assert_eq!(world.mechanism_sequence_plays.len(), 2);
        for _ in 0..40 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        assert!(world.mechanism_sequence_plays.is_empty());
        assert!((world.instances[0].instance.transform.w_axis.x - 5.0).abs() < 1e-4);
        assert!((world.instances[1].instance.transform.w_axis.x + 7.0).abs() < 1e-4);
        let events = world.drain_game_events();
        for name in [
            "door-one",
            "door-two",
            "sequence-finished:sequences/first.geseq",
            "sequence-finished:sequences/second.geseq",
        ] {
            assert_eq!(
                events
                    .iter()
                    .filter(|event| matches!(
                        event, GameEvent::Custom { name: actual, .. } if actual == name
                    ))
                    .count(),
                1,
                "{name} must fire exactly once"
            );
        }
        world.stop_sequence_play();
        assert!(world.mechanism_sequence_plays.is_empty());
    }

    #[test]
    fn mechanism_timelines_reject_camera_tracks_before_start_and_restart_only_owner() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let first = world.instances[0].id;
        let second = world.instances[1].id;
        let mut plain = SequenceAsset::new_empty("plain");
        plain.duration = 0.4;
        plain.autoplay = false;
        let mut cinematic = asset();
        cinematic.autoplay = false;
        world.sequence_layers = vec![
            SequenceLayer {
                rel: "sequences/plain.geseq".into(),
                take: 0,
                asset: plain,
            },
            SequenceLayer {
                rel: "sequences/camera.geseq".into(),
                take: 0,
                asset: cinematic,
            },
        ];
        world.playing = true;
        assert!(world
            .validate_mechanism_sequence("sequences/camera.geseq")
            .is_err());
        assert!(world
            .play_mechanism_sequence(first, "sequences/camera.geseq")
            .is_err());
        assert!(world.mechanism_sequence_plays.is_empty());
        assert!(world
            .play_mechanism_sequence(first, "sequences/plain.geseq")
            .is_ok());
        world.sequence_update(PLAY_FIXED_DT);
        world
            .play_mechanism_sequence(second, "sequences/plain.geseq")
            .unwrap();
        let other_time = world.mechanism_sequence_plays[1].time;
        world
            .play_mechanism_sequence(first, "sequences/plain.geseq")
            .unwrap();
        assert_eq!(world.mechanism_sequence_plays.len(), 2);
        assert_eq!(world.mechanism_sequence_plays[0].owner, second);
        assert_eq!(world.mechanism_sequence_plays[0].time, other_time);
        assert_eq!(world.mechanism_sequence_plays[1].owner, first);
        assert_eq!(world.mechanism_sequence_plays[1].time, 0.0);
    }

    #[test]
    fn manual_sequence_isolated_and_finishes_with_final_camera() {
        let mut world = world_with_sequence();
        push_camera(&mut world, 200, Vec3::ZERO);
        world.playing = true;
        let mut manual = asset();
        manual.autoplay = false;
        if let SeqTrack::Camera { keys, .. } = &mut manual.tracks[1] {
            let mut last = keys[0].clone();
            last.t = 2.0;
            last.pos = [9.0, 3.0, -2.0];
            keys.push(last);
        }
        manual.tracks.push(SeqTrack::Event {
            events: vec![SeqEvent {
                t: 0.0,
                name: "manual-cue".into(),
                sound: None,
                at: 0,
            }],
        });
        let mut auto = SequenceAsset::new_empty("auto");
        auto.duration = 0.25;
        auto.tracks.push(SeqTrack::Event {
            events: vec![SeqEvent {
                t: 0.0,
                name: "auto-cue".into(),
                sound: None,
                at: 0,
            }],
        });
        world.sequence_layers = vec![
            SequenceLayer {
                rel: "sequences/auto.geseq".into(),
                take: 0,
                asset: auto,
            },
            SequenceLayer {
                rel: "sequences/manual.geseq".into(),
                take: 0,
                asset: manual,
            },
        ];
        world.start_sequence_play();
        assert_eq!(world.play_sequence_duration(SequenceSelection::Auto), 0.25);
        let events = world.drain_game_events();
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::Custom { name, .. } if name == "auto-cue"
        )));
        assert!(!events.iter().any(|event| matches!(
            event,
            GameEvent::Custom { name, .. } if name == "manual-cue"
        )));
        assert!(world.play_named_sequence("assets/sequences/manual.geseq"));
        let events = world.drain_game_events();
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::Custom { name, .. } if name == "manual-cue"
        )));
        assert!(!events.iter().any(|event| matches!(
            event,
            GameEvent::Custom { name, .. } if name == "auto-cue"
        )));
        assert!(!world.play_named_sequence("sequences/missing.geseq"));
        assert!(world.pause_current_sequence());
        world.sequence_update(PLAY_FIXED_DT);
        assert_eq!(world.sequence_playback(), Some((0.0, false, false)));
        assert!(world.seek_current_sequence(1.0));
        assert!(world.resume_current_sequence());
        for _ in 0..120 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        assert_eq!(world.sequence_playback(), Some((2.0, false, true)));
        let events = world.drain_game_events();
        let finished: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::Custom { name, vec3, .. }
                    if name == "sequence-finished:sequences/manual.geseq" =>
                {
                    Some(*vec3)
                }
                _ => None,
            })
            .collect();
        assert_eq!(finished, vec![[9.0, 3.0, -2.0]]);
        world.sequence_update(PLAY_FIXED_DT);
        assert!(world.drain_game_events().is_empty());
        assert!(world.play_named_sequence("sequences/manual.geseq"));
        assert!(world.stop_current_sequence());
        assert_eq!(world.sequence_playback(), None);
        assert!(!world.resume_current_sequence());
    }

    #[test]
    fn manual_only_asset_does_not_autoplay() {
        let mut world = world_with_sequence();
        world.playing = true;
        world.sequence_asset.as_mut().unwrap().autoplay = false;
        world.start_sequence_play();
        assert_eq!(world.sequence_playback(), None);
        assert!(world.play_named_sequence("sequences/test.geseq"));
        assert_eq!(world.sequence_playback(), Some((0.0, true, false)));
    }

    #[test]
    fn sequence_fixed_step_advances_and_finishes() {
        let mut world = world_with_sequence();
        world.playing = true;
        world.start_sequence_play();
        assert_eq!(world.sequence_playback().unwrap().0, 0.0);
        // 30 fixed-шагов, по одному на кадр.
        for _ in 0..30 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        let (t, playing, finished) = world.sequence_playback().unwrap();
        assert!((t - 0.5).abs() < 1e-4, "t={t}");
        assert!(playing && !finished);
        // Доигрываем до конца: 2.0 с.
        for _ in 0..200 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        let (t, playing, finished) = world.sequence_playback().unwrap();
        assert!((t - 2.0).abs() < 1e-4, "t={t}");
        assert!(!playing && finished);
    }

    // ─── Live-record из Play (Э7) ────────────────────────────────────────

    fn play_world_with_camera() -> World {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        push_camera(&mut world, 200, Vec3::new(1.0, 2.0, -5.0));
        world
    }

    /// Запись в тестовый черновик текущей сцены.
    const REC_REL: &str = "sequences/rec.geseq";

    fn start_rec(world: &mut World, camera: Option<u64>, entities: Vec<u64>) {
        let scene_name = world.scene_name.clone();
        let scene_path = world.scene_path.clone();
        world.start_sequence_record(REC_REL, &scene_name, &scene_path, 0, camera, entities);
    }

    fn stop_rec(world: &mut World) -> Option<Vec<SeqTrack>> {
        let scene_name = world.scene_name.clone();
        let scene_path = world.scene_path.clone();
        world.stop_sequence_record(REC_REL, &scene_name, &scene_path, 0)
    }

    fn take_rec_pending(world: &mut World) -> Option<Vec<SeqTrack>> {
        let scene_name = world.scene_name.clone();
        let scene_path = world.scene_path.clone();
        world.take_sequence_record_pending(REC_REL, &scene_name, &scene_path, 0)
    }

    #[test]
    fn live_record_samples_camera_and_entity_in_play() {
        let mut world = play_world_with_camera();
        let obj = world.instances[0].id;
        world.start_play();
        assert!(world.playing);
        start_rec(&mut world, Some(200), vec![obj]);
        assert!(world.sequence_recording().is_some());
        for _ in 0..30 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        let (rec_t, keys) = world.sequence_recording().unwrap();
        assert_eq!(keys, 60, "30 ключей камеры + 30 объекта");
        assert!((rec_t - 30.0 * PLAY_FIXED_DT).abs() < 1e-4);

        let tracks = stop_rec(&mut world).expect("запись есть");
        assert!(world.sequence_recording().is_none());
        let cam = tracks
            .iter()
            .find_map(|t| match t {
                SeqTrack::Camera { entity, keys, .. } if *entity == 200 => Some(keys),
                _ => None,
            })
            .expect("Camera-трек");
        assert_eq!(cam.len(), 30);
        assert!((cam[0].t - 0.0).abs() < 1e-6);
        assert!((cam[29].t - 29.0 * PLAY_FIXED_DT).abs() < 1e-4);
        assert!((Vec3::from_array(cam[0].pos) - Vec3::new(1.0, 2.0, -5.0)).length() < 1e-4);
        assert_eq!(cam[0].fov, Some(50.0));
        assert!(cam.iter().all(|k| k.ease == SeqEase::Linear));

        let tr = tracks
            .iter()
            .find_map(|t| match t {
                SeqTrack::Transform { entity, keys } if *entity == obj => Some(keys),
                _ => None,
            })
            .expect("Transform-трек");
        assert_eq!(tr.len(), 30);
        let m = world.world_transform_of(obj).unwrap();
        assert!((Vec3::from_array(tr[0].pos) - m.w_axis.truncate()).length() < 1e-4);

        // Повторный стоп ничего не отдаёт.
        assert!(stop_rec(&mut world).is_none());
        world.stop_play();
    }

    #[test]
    fn live_record_requires_play() {
        let mut world = play_world_with_camera();
        assert!(!world.playing);
        start_rec(&mut world, Some(200), vec![1]);
        assert!(world.sequence_recording().is_none());
        assert!(stop_rec(&mut world).is_none());
        assert!(take_rec_pending(&mut world).is_none());
    }

    #[test]
    fn live_record_finalizes_on_stop_play() {
        let mut world = play_world_with_camera();
        let obj = world.instances[0].id;
        world.start_play();
        start_rec(&mut world, Some(200), vec![obj]);
        for _ in 0..10 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        world.stop_play();
        assert!(world.sequence_recording().is_none());
        let tracks = take_rec_pending(&mut world).expect("стоп Play финализирует запись");
        assert_eq!(tracks.len(), 2);
        assert!(take_rec_pending(&mut world).is_none());
    }

    #[test]
    fn live_record_finalizes_when_sequence_ends() {
        let mut world = world_with_sequence();
        push_camera(&mut world, 200, Vec3::new(0.0, 2.0, -5.0));
        world.start_play();
        start_rec(&mut world, Some(200), Vec::new());
        // Ассет тестов — 2.0 с: 130 шагов гарантированно доигрывают.
        for _ in 0..130 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        assert!(world.sequence_recording().is_none());
        let tracks = take_rec_pending(&mut world).expect("конец секвенции финализирует запись");
        assert!(tracks.iter().any(|t| matches!(t, SeqTrack::Camera { .. })));
        world.stop_play();
    }

    /// Запись привязана к rel/пути сцены: чужой .geseq или другая сцена с
    /// тем же именем не забирают pending; свой адрес получает результат
    /// один раз.
    #[test]
    fn live_record_is_bound_to_its_rel_and_scene_path() {
        let mut world = play_world_with_camera();
        world.scene_path = "scenes/a.ges".into();
        world.start_play();
        let scene_name = world.scene_name.clone();
        let scene_path = world.scene_path.clone();
        world.start_sequence_record(
            "sequences/a.geseq",
            &scene_name,
            &scene_path,
            0,
            Some(200),
            Vec::new(),
        );
        for _ in 0..10 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        // Стоп чужого rel не забирает и не теряет: результат ждёт свой rel.
        assert!(world
            .stop_sequence_record("sequences/b.geseq", &scene_name, &scene_path, 0)
            .is_none());
        // Другая сцена с ТЕМ ЖЕ именем, но другим путём — не забирает.
        assert!(world
            .take_sequence_record_pending("sequences/a.geseq", &scene_name, "scenes/b.ges", 0)
            .is_none());
        // Путь — identity: другое имя с тем же путём забирает.
        // Нормализация (assets/) — тот же rel.
        let tracks = world
            .take_sequence_record_pending(
                "assets/sequences/a.geseq",
                "Переименована",
                &scene_path,
                0,
            )
            .expect("pending своего rel");
        assert!(!tracks.is_empty());
        assert!(world
            .take_sequence_record_pending("sequences/a.geseq", &scene_name, &scene_path, 0)
            .is_none());
        world.stop_play();
    }

    /// Смена сцены (`replace_with_scene`) не теряет незабранный take:
    /// pending вне контента сцены и переживает подмену мира.
    #[test]
    fn live_record_pending_survives_scene_change() {
        let mut world = play_world_with_camera();
        world.scene_path = "scenes/a.ges".into();
        world.start_play();
        let scene_name = world.scene_name.clone();
        let scene_path = world.scene_path.clone();
        world.start_sequence_record(
            "sequences/a.geseq",
            &scene_name,
            &scene_path,
            0,
            Some(200),
            Vec::new(),
        );
        for _ in 0..10 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        world.stop_play();
        assert_eq!(world.sequence_record_pending.len(), 1);
        world.replace_with_scene(&crate::scene::SceneData::empty());
        assert_eq!(
            world.sequence_record_pending.len(),
            1,
            "смена сцены теряет pending"
        );
        let tracks = world
            .take_sequence_record_pending("sequences/a.geseq", &scene_name, &scene_path, 0)
            .expect("take по адресу прежней сцены");
        assert!(!tracks.is_empty());
    }

    /// Pending чужого адреса виден панели и не подмешивается.
    #[test]
    fn live_record_pending_others_reported() {
        let mut world = play_world_with_camera();
        world.scene_path = "scenes/a.ges".into();
        world.start_play();
        let scene_name = world.scene_name.clone();
        let scene_path = world.scene_path.clone();
        world.start_sequence_record(
            "sequences/a.geseq",
            &scene_name,
            &scene_path,
            0,
            Some(200),
            Vec::new(),
        );
        for _ in 0..10 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        world.stop_play();
        let others =
            world.sequence_record_pending_others("sequences/b.geseq", &scene_name, &scene_path, 0);
        assert_eq!(others.len(), 1);
        assert_eq!(others[0].0, "sequences/a.geseq");
        assert_eq!(others[0].2, "scenes/a.ges", "note несёт путь сцены");
        assert!(world
            .sequence_record_pending_others("sequences/a.geseq", &scene_name, &scene_path, 0)
            .is_empty());
        assert!(world
            .take_sequence_record_pending("sequences/a.geseq", &scene_name, &scene_path, 0)
            .is_some());
    }

    /// Кат в середине записи: ключи позы A до ката, B — после; позы B в
    /// треке A быть не должно (камера резолвится на каждом шаге).
    #[test]
    fn live_record_follows_active_camera_after_cut() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        push_camera(&mut world, 200, Vec3::new(0.0, 2.0, -5.0));
        push_camera(&mut world, 201, Vec3::new(5.0, 2.0, -5.0));
        world.sequence_asset = Some(SequenceAsset {
            autoplay: true,
            version: SEQ_VERSION,
            bindings: std::collections::BTreeMap::new(),
            takes: Vec::new(),
            name: "cut".into(),
            duration: 5.0,
            tracks: vec![SeqTrack::CameraCut {
                keys: vec![
                    CutKey {
                        t: 0.0,
                        camera: 200,
                    },
                    CutKey {
                        t: 1.0,
                        camera: 201,
                    },
                ],
            }],
        });
        world.sequence_ref = Some(crate::scene::GesRef {
            uid: 0,
            path: "sequences/cut.geseq".into(),
        });
        world.sequence_rel = Some("sequences/cut.geseq".into());
        world.start_play();
        let scene_name = world.scene_name.clone();
        let scene_path = world.scene_path.clone();
        world.start_sequence_record(
            "sequences/cut.geseq",
            &scene_name,
            &scene_path,
            0,
            Some(200),
            Vec::new(),
        );
        // 90 шагов ≈ 1.5 с: кат на 1.0 попадает внутрь.
        for _ in 0..90 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        let tracks = world
            .stop_sequence_record("sequences/cut.geseq", &scene_name, &scene_path, 0)
            .expect("запись есть");
        let cam_a = tracks
            .iter()
            .find_map(|t| match t {
                SeqTrack::Camera { entity, keys, .. } if *entity == 200 => Some(keys),
                _ => None,
            })
            .expect("Camera-трек A");
        let cam_b = tracks
            .iter()
            .find_map(|t| match t {
                SeqTrack::Camera { entity, keys, .. } if *entity == 201 => Some(keys),
                _ => None,
            })
            .expect("Camera-трек B");
        assert!(!cam_a.is_empty() && !cam_b.is_empty());
        assert!(
            cam_a
                .iter()
                .all(|k| (Vec3::from_array(k.pos) - Vec3::new(0.0, 2.0, -5.0)).length() < 1e-4),
            "трек A получил чужую позу: {:?}",
            cam_a.iter().map(|k| k.pos).collect::<Vec<_>>()
        );
        assert!(
            cam_b
                .iter()
                .all(|k| (Vec3::from_array(k.pos) - Vec3::new(5.0, 2.0, -5.0)).length() < 1e-4),
            "трек B получил чужую позу: {:?}",
            cam_b.iter().map(|k| k.pos).collect::<Vec<_>>()
        );
        assert!(
            cam_a.iter().all(|k| k.t <= 1.0 + 1e-4),
            "ключи A после ката: {:?}",
            cam_a.iter().map(|k| k.t).collect::<Vec<_>>()
        );
        assert!(
            cam_b.iter().all(|k| k.t >= 1.0 - 1e-4),
            "ключи B до ката: {:?}",
            cam_b.iter().map(|k| k.t).collect::<Vec<_>>()
        );
    }

    #[test]
    fn time_of_day_resolve_releases_tracks_without_altering_authored_values() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.time_of_day.mode = super::super::time_of_day::TimeMode::Curve;
        world.time_state.utc_micros = 12 * 3_600_000_000;
        world.time_of_day.clock.utc_offset_minutes = 0;
        let base = world.sun;
        let pre = world.resolved_daylight();
        let exposure = world.exposure;
        let mut a = asset();
        a.tracks = [
            ("sun.azimuth", 14.),
            ("sun.intensity", 3.5),
            ("time_of_day.hours", 6.),
        ]
        .into_iter()
        .map(|(path, v)| SeqTrack::Property {
            entity: 0,
            path: path.into(),
            keys: vec![PropertyKey {
                t: 0.,
                value: SeqValue::F32(v),
                ease: SeqEase::Linear,
            }],
        })
        .collect();
        world.apply_sequence_frame(&a, 0, 0.);
        let changed = world.extract(1., 60., 0.1, 100.);
        let sun = changed.sun.unwrap();
        assert_eq!(sun.intensity, 3.5);
        assert!(sun
            .dir_to_light
            .abs_diff_eq(sun_dir_from_angles(14., 0.), 1e-5));
        assert_eq!(world.time_state.utc_micros(), 12 * 3_600_000_000);
        assert_eq!(world.sun.dir_to_light, base.dir_to_light);
        assert_eq!(world.sun.intensity, base.intensity);
        world.stop_sequence_play();
        let after = world.resolved_daylight();
        assert_eq!(after.sun.dir_to_light, pre.sun.dir_to_light);
        assert_eq!(after.sun.intensity, pre.sun.intensity);
        assert_eq!(world.exposure, exposure);
        assert_eq!(world.time_overrides, Default::default());
    }

    #[test]
    fn snapshot_restore_returns_scene_properties() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let sun_dir = world.sun.dir_to_light;
        let sun_intensity = world.sun.intensity;
        let sun_color = world.sun.color;
        let ambient_sky = world.ambient_sky;
        let ambient_ground = world.ambient_ground;
        let exposure = world.exposure;
        let bloom = world.post.bloom_intensity;
        let fog_density = world.fog.density;
        let (_, elevation) = sun_angles(world.sun.dir_to_light);
        let snap = world.snapshot();
        let key = |v: SeqValue| {
            vec![PropertyKey {
                t: 0.0,
                value: v,
                ease: SeqEase::Linear,
            }]
        };
        let mut a = asset();
        a.tracks.extend([
            SeqTrack::Property {
                entity: 0,
                path: "sun.elevation".into(),
                keys: key(SeqValue::F32(elevation + 0.4)),
            },
            SeqTrack::Property {
                entity: 0,
                path: "sun.intensity".into(),
                keys: key(SeqValue::F32(3.5)),
            },
            SeqTrack::Property {
                entity: 0,
                path: "sun.color".into(),
                keys: key(SeqValue::Vec3([1.0, 0.0, 0.0])),
            },
            SeqTrack::Property {
                entity: 0,
                path: "ambient.sky".into(),
                keys: key(SeqValue::Vec3([0.1, 0.2, 0.3])),
            },
            SeqTrack::Property {
                entity: 0,
                path: "ambient.ground".into(),
                keys: key(SeqValue::Vec3([0.4, 0.5, 0.6])),
            },
            SeqTrack::Property {
                entity: 0,
                path: "post.bloom_intensity".into(),
                keys: key(SeqValue::F32(2.0)),
            },
            SeqTrack::Property {
                entity: 0,
                path: "fog.density".into(),
                keys: key(SeqValue::F32(0.02)),
            },
        ]);
        world.sequence_asset = Some(a);
        world.sequence_seek(1.0);
        assert!((world.exposure - 1.5).abs() < 1e-4);
        assert!((world.sun.intensity - 3.5).abs() < 1e-5);
        assert!((world.sun.color - Vec3::new(1.0, 0.0, 0.0)).length() < 1e-6);
        assert!(
            (world.sun.dir_to_light - sun_dir).length() > 1e-3,
            "элевация не применилась"
        );
        assert!((world.ambient_sky - Vec3::new(0.1, 0.2, 0.3)).length() < 1e-6);
        assert!((world.ambient_ground - Vec3::new(0.4, 0.5, 0.6)).length() < 1e-6);
        assert!((world.post.bloom_intensity - 2.0).abs() < 1e-5);
        assert!((world.fog.density - 0.02).abs() < 1e-6);

        world.restore(snap);
        assert!(
            (world.exposure - exposure).abs() < 1e-6,
            "exposure не вернулся"
        );
        assert!((world.sun.dir_to_light - sun_dir).length() < 1e-6);
        assert!((world.sun.intensity - sun_intensity).abs() < 1e-6);
        assert!((world.sun.color - sun_color).length() < 1e-6);
        assert!((world.ambient_sky - ambient_sky).length() < 1e-6);
        assert!((world.ambient_ground - ambient_ground).length() < 1e-6);
        assert!((world.post.bloom_intensity - bloom).abs() < 1e-6);
        assert!((world.fog.density - fog_density).abs() < 1e-6);
    }

    #[test]
    fn store_sequence_asset_only_updates_assigned_rel() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let a = asset();
        world.sequence_asset = Some(a.clone());
        world.sequence_ref = Some(crate::scene::GesRef {
            uid: 0,
            path: "sequences/assigned.geseq".into(),
        });
        world.sequence_rel = Some("sequences/assigned.geseq".into());
        let mut edited = a.clone();
        edited.name = "foreign".into();
        world
            .store_sequence_asset("sequences/other.geseq", &edited.to_geseq_string().unwrap())
            .unwrap();
        // Чужой rel — no-op: назначенная сцена не подменяется.
        assert_eq!(world.sequence_rel(), Some("sequences/assigned.geseq"));
        assert_eq!(world.sequence_asset().unwrap().name, "test");

        edited.name = "assigned".into();
        world
            .store_sequence_asset(
                "assets/sequences/assigned.geseq",
                &edited.to_geseq_string().unwrap(),
            )
            .unwrap();
        assert_eq!(world.sequence_rel(), Some("sequences/assigned.geseq"));
        assert_eq!(world.sequence_asset().unwrap().name, "assigned");
    }

    #[test]
    fn audio_buffer_keys_normalize_and_skip_procedural() {
        use crate::world::load::normalize_audio_buffer_key as n;
        assert_eq!(
            n("assets/sounds/a.wav").as_deref(),
            Some("assets/sounds/a.wav")
        );
        assert_eq!(n("sounds/a.wav").as_deref(), Some("assets/sounds/a.wav"));
        assert_eq!(n("procedural:ping"), None);
        assert_eq!(n("   "), None);
    }

    #[test]
    fn sequence_event_sound_uses_normalized_buffer_key() {
        let mut world = world_with_sequence();
        let mut a = asset();
        a.tracks.push(SeqTrack::Event {
            events: vec![
                SeqEvent {
                    t: 0.5,
                    name: String::new(),
                    sound: Some(SeqSound {
                        buffer: "sounds/door.wav".into(),
                        bus: String::new(),
                        gain: 1.0,
                        pitch: 1.0,
                    }),
                    at: 0,
                },
                SeqEvent {
                    t: 0.6,
                    name: String::new(),
                    sound: Some(SeqSound {
                        buffer: "procedural:ping".into(),
                        bus: String::new(),
                        gain: 1.0,
                        pitch: 1.0,
                    }),
                    at: 0,
                },
            ],
        });
        world.sequence_asset = Some(a);
        world.playing = true;
        world.start_sequence_play();
        for _ in 0..40 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        assert!(
            world
                .play_sound_requests
                .iter()
                .any(|r| r.buffer == "assets/sounds/door.wav"),
            "событие обязано класть нормализованный ключ: {:?}",
            world
                .play_sound_requests
                .iter()
                .map(|r| r.buffer.clone())
                .collect::<Vec<_>>()
        );
        assert!(world
            .play_sound_requests
            .iter()
            .any(|r| r.buffer == "procedural:ping"));
    }

    #[test]
    fn duplicate_cut_tracks_choose_latest_key() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        push_camera(&mut world, 200, Vec3::new(0.0, 2.0, -5.0));
        push_camera(&mut world, 201, Vec3::new(5.0, 2.0, -5.0));
        world.sequence_asset = Some(SequenceAsset {
            autoplay: true,
            version: SEQ_VERSION,
            bindings: std::collections::BTreeMap::new(),
            takes: Vec::new(),
            name: "cuts".into(),
            duration: 3.0,
            tracks: vec![
                SeqTrack::CameraCut {
                    keys: vec![CutKey {
                        t: 0.5,
                        camera: 200,
                    }],
                },
                SeqTrack::CameraCut {
                    keys: vec![CutKey {
                        t: 1.0,
                        camera: 201,
                    }],
                },
            ],
        });
        world.apply_sequence_time(1.5);
        // Побеждает более поздний ключ из второго трека, а не первый трек.
        assert_eq!(world.view_camera, Some(201));
        assert_eq!(world.play_source_camera_id(), Some(201));
    }

    #[test]
    fn duplicate_shake_tracks_sum_offsets() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        push_camera(&mut world, 200, Vec3::new(0.0, 2.0, -5.0));
        let keys = vec![ShakeKey {
            t: 0.0,
            amplitude: 0.2,
            frequency: 12.0,
            rotation: 0.1,
            roll: 0.0,
            ease: SeqEase::Linear,
        }];
        let mut a = shake_asset(0.2, 0.1, 0.0);
        a.tracks.push(SeqTrack::CameraShake {
            entity: 200,
            keys: keys.clone(),
        });
        world.sequence_asset = Some(a);
        world.playing = true;
        let t = 0.3;
        world.apply_sequence_time(t);
        let (single, single_yaw, single_pitch, single_roll) =
            crate::sequence::sample_camera_shake_seeded(&keys, t, 200).unwrap();
        let base = Vec3::new(0.0, 2.0, -5.0);
        assert!((world.play_cam.pos - (base + single * 2.0)).length() < 1e-4);
        assert!((world.play_cam.yaw - single_yaw * 2.0).abs() < 1e-4);
        assert!((world.play_cam.pitch - single_pitch * 2.0).abs() < 1e-4);
        assert!((world.play_cam.roll - single_roll * 2.0).abs() < 1e-4);
    }

    // ─── Список последовательностей сцены и тейки (Э9) ──────────────────

    struct TempSeqDir(std::path::PathBuf);
    impl TempSeqDir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("graphon_seq_{}_{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn write(&self, name: &str, text: &str) -> String {
            let p = self.0.join(name);
            std::fs::write(&p, text).unwrap();
            p.to_string_lossy().into_owned()
        }
    }
    impl Drop for TempSeqDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn multi_take_text(name: &str, takes: usize) -> String {
        let mut asset = SequenceAsset::new_empty(name);
        asset.duration = 2.0;
        asset.tracks = vec![SeqTrack::Property {
            entity: 0,
            path: "post.exposure".into(),
            keys: vec![PropertyKey {
                t: 0.0,
                value: SeqValue::F32(1.0),
                ease: SeqEase::Linear,
            }],
        }];
        for i in 1..takes {
            asset.takes.push(SeqTake {
                name: format!("Тейк {i}"),
                duration: 3.0 + i as f32,
                tracks: Vec::new(),
            });
        }
        asset.to_geseq_string().unwrap()
    }

    #[test]
    fn sequence_list_assign_switch_remove_and_take() {
        let dir = TempSeqDir::new("assign");
        let a = dir.write("a.geseq", &multi_take_text("a", 3));
        let b = dir.write("b.geseq", &multi_take_text("b", 1));
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        // Назначение добавляет, а не заменяет.
        world.assign_sequence(a.clone()).unwrap();
        assert_eq!(world.sequence_refs.len(), 1);
        assert_eq!(world.sequence_active, 0);
        assert_eq!(world.sequence_asset().unwrap().take_count(), 3);
        world.assign_sequence(b.clone()).unwrap();
        assert_eq!(world.sequence_refs.len(), 2);
        assert_eq!(world.sequence_active, 1);
        assert_eq!(
            world.sequence_rel(),
            Some(super::graph_rel_key(&b).as_str())
        );
        // Переключение на файл с одним тейком клампит активный тейк.
        world.set_sequence_take(2);
        assert_eq!(world.sequence_take, 0);
        world.set_active_sequence(0).unwrap();
        assert_eq!(
            world.sequence_rel(),
            Some(super::graph_rel_key(&a).as_str())
        );
        assert_eq!(world.sequence_asset().unwrap().take_count(), 3);
        world.set_sequence_take(5);
        assert_eq!(world.sequence_take, 2, "тейк клампится числом тейков");
        // Удаление активного файла перезагружает нового активного.
        world.remove_sequence(&a);
        assert_eq!(world.sequence_refs.len(), 1);
        assert_eq!(world.sequence_active, 0);
        assert_eq!(
            world.sequence_rel(),
            Some(super::graph_rel_key(&b).as_str())
        );
        assert_eq!(world.sequence_asset().unwrap().take_count(), 1);
        world.remove_sequence(&b);
        assert!(world.sequence_refs.is_empty());
        assert!(world.sequence_ref.is_none());
        assert!(world.sequence_asset().is_none());
        assert!(world.sequence_rel().is_none());
    }

    /// Композиция: все файлы сцены играют слоями, поздний перекрывает
    /// ранний, длительность Play — максимум по слоям.
    #[test]
    fn composition_plays_all_scene_files_last_wins_and_max_duration() {
        let dir = TempSeqDir::new("compose");
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let id = world.instances[0].id;
        let tf = |x: f32| SeqTrack::Transform {
            entity: id,
            keys: vec![TransformKey {
                t: 0.0,
                pos: [x, 0.0, 0.0],
                rot: [0.0; 3],
                scale: [1.0; 3],
                ease: SeqEase::Linear,
            }],
        };
        let prop = |v: f32| SeqTrack::Property {
            entity: 0,
            path: "post.exposure".into(),
            keys: vec![PropertyKey {
                t: 0.0,
                value: SeqValue::F32(v),
                ease: SeqEase::Linear,
            }],
        };
        let mut a = SequenceAsset::new_empty("a");
        a.duration = 2.0;
        a.tracks = vec![tf(1.0), prop(1.5)];
        let mut b = SequenceAsset::new_empty("b");
        b.duration = 4.0;
        b.tracks = vec![tf(2.0), prop(2.5)];
        let pa = dir.write("a.geseq", &a.to_geseq_string().unwrap());
        let pb = dir.write("b.geseq", &b.to_geseq_string().unwrap());
        world.assign_sequence(pa).unwrap();
        world.assign_sequence(pb).unwrap();
        assert_eq!(world.sequence_layers.len(), 2, "оба файла — слои");
        world.playing = true;
        world.start_sequence_play();
        assert!((world.exposure - 2.5).abs() < 1e-4, "поздний слой перекрыл");
        let x = world.world_transform_of(id).unwrap().w_axis.x;
        assert!((x - 2.0).abs() < 1e-4, "трансформ позднего слоя");
        // 2.5 с: слой A (2 с) уже кончился, но B играет до 4 с.
        for _ in 0..150 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        let (t, playing, finished) = world.sequence_playback().unwrap();
        assert!(playing && !finished, "2.5 с < 4 с: {t}");
        assert!((world.exposure - 2.5).abs() < 1e-4);
        for _ in 0..110 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        let (t, playing, finished) = world.sequence_playback().unwrap();
        assert!(finished && !playing, "конец композиции");
        assert!((t - 4.0).abs() < 1e-4, "длительность = максимум слоёв: {t}");
    }

    /// У каждого файла композиции свой тейк: неактивный слой играет
    /// выбранный тейк, тейк активного файла не меняется.
    #[test]
    fn composition_uses_take_per_scene_file() {
        let dir = TempSeqDir::new("comp_take");
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let contrast = |v: f32| SeqTrack::Property {
            entity: 0,
            path: "post.contrast".into(),
            keys: vec![PropertyKey {
                t: 0.0,
                value: SeqValue::F32(v),
                ease: SeqEase::Linear,
            }],
        };
        let mut a = SequenceAsset::new_empty("a");
        a.duration = 2.0;
        a.tracks = vec![contrast(1.0)];
        a.takes = vec![SeqTake {
            name: "второй".into(),
            duration: 2.0,
            tracks: vec![contrast(1.7)],
        }];
        let mut b = SequenceAsset::new_empty("b");
        b.duration = 2.0;
        b.tracks = vec![SeqTrack::Property {
            entity: 0,
            path: "post.exposure".into(),
            keys: vec![PropertyKey {
                t: 0.0,
                value: SeqValue::F32(3.0),
                ease: SeqEase::Linear,
            }],
        }];
        let pa = dir.write("a.geseq", &a.to_geseq_string().unwrap());
        let pb = dir.write("b.geseq", &b.to_geseq_string().unwrap());
        world.assign_sequence(pa.clone()).unwrap();
        world.assign_sequence(pb).unwrap();
        assert_eq!(world.sequence_take, 0, "активен B");
        assert_eq!(world.set_sequence_take_for_rel(&pa, 1), 1);
        assert_eq!(world.sequence_take, 0, "тейк активного B не тронут");
        world.playing = true;
        world.start_sequence_play();
        assert!(
            (world.post.contrast - 1.7).abs() < 1e-4,
            "слой A играет второй тейк"
        );
        assert!((world.exposure - 3.0).abs() < 1e-4, "слой B играет");
    }

    /// WorldSnapshot возвращает секвенцию редакторской сцены после Stop:
    /// «Играть из стартовой»/нода «Загрузить сцену» подменяют мир целиком.
    #[test]
    fn snapshot_restore_returns_sequence_scene_state() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let r = crate::scene::GesRef {
            uid: 0,
            path: "sequences/a.geseq".into(),
        };
        let asset = SequenceAsset::new_empty("a");
        world.sequence_refs = vec![r.clone()];
        world.sequence_ref = Some(r.clone());
        world.sequence_active = 0;
        world.sequence_takes = vec![1];
        world.sequence_take = 1;
        world.sequence_asset = Some(asset.clone());
        world.sequence_rel = Some("sequences/a.geseq".into());
        world.sequence_layers = vec![SequenceLayer {
            rel: "sequences/a.geseq".into(),
            take: 1,
            asset,
        }];
        let snap = world.snapshot();
        // Имитация подмены мира стартовой сценой — чужая секвенция.
        world.sequence_refs.clear();
        world.sequence_ref = None;
        world.sequence_active = 0;
        world.sequence_takes.clear();
        world.sequence_take = 0;
        world.sequence_asset = None;
        world.sequence_rel = None;
        world.sequence_layers.clear();
        world.restore(snap);
        assert_eq!(world.sequence_refs, vec![r.clone()]);
        assert_eq!(world.sequence_ref, Some(r));
        assert_eq!(world.sequence_active, 0);
        assert_eq!(world.sequence_takes, vec![1]);
        assert_eq!(world.sequence_take, 1);
        assert_eq!(world.sequence_asset().unwrap().name, "a");
        assert_eq!(world.sequence_rel(), Some("sequences/a.geseq"));
        assert_eq!(world.sequence_layers.len(), 1);
    }

    /// Трансформы предка и потомка в одном кадре: потомок остаётся в
    /// заданной мировой позе (пачка применяется по уровням иерархии).
    #[test]
    fn sequence_parent_child_transforms_stay_in_place() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let gid = 9100u64;
        let oid = world.instances[0].id;
        world.groups.push(crate::world::GroupNode {
            id: gid,
            name: "группа".into(),
            ..Default::default()
        });
        world.instances[0].parent = Some(gid);
        world.instances[0].local = Mat4::IDENTITY;
        world.recompute_hierarchy();
        let key = |x: f32, y: f32| TransformKey {
            t: 0.0,
            pos: [x, y, 0.0],
            rot: [0.0; 3],
            scale: [1.0; 3],
            ease: SeqEase::Linear,
        };
        let asset = SequenceAsset {
            autoplay: true,
            version: SEQ_VERSION,
            bindings: std::collections::BTreeMap::new(),
            takes: Vec::new(),
            name: "иерархия".into(),
            duration: 1.0,
            tracks: vec![
                SeqTrack::Transform {
                    entity: gid,
                    keys: vec![key(10.0, 0.0)],
                },
                SeqTrack::Transform {
                    entity: oid,
                    keys: vec![key(0.0, 2.0)],
                },
            ],
        };
        world.apply_sequence_frame(&asset, 0, 0.0);
        let p = world.world_transform_of(oid).unwrap().w_axis.truncate();
        assert!(
            p.x.abs() < 1e-4 && (p.y - 2.0).abs() < 1e-4,
            "потомок не должен уехать на дельту предка: {p:?}"
        );
    }

    /// Неудачная загрузка/назначение не меняет активный файл и его тейк.
    #[test]
    fn failed_active_switch_keeps_previous_take() {
        let dir = TempSeqDir::new("comp_fail_switch");
        let pa = dir.write("a.geseq", &multi_take_text("a", 2));
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.assign_sequence(pa.clone()).unwrap();
        world.set_sequence_take(1);
        assert_eq!(world.sequence_take, 1);
        // Битый второй файл.
        world.sequence_refs.push(crate::scene::GesRef {
            uid: 0,
            path: "sequences/missing.geseq".into(),
        });
        world.sequence_takes.push(0);
        assert!(world.set_active_sequence(1).is_err());
        assert_eq!(world.sequence_active, 0, "активный файл не сменился");
        assert_eq!(world.sequence_take, 1, "тейк активного файла сохранён");
        assert_eq!(world.sequence_take_for_rel(&pa), Some(1));
        assert!(world
            .assign_sequence("sequences/missing.geseq".into())
            .is_err());
        assert_eq!(
            world.sequence_take, 1,
            "неудачное назначение не сменило тейк"
        );
    }

    /// Переключение активного файла/назначение нового не перезаписывает
    /// тейк прежнего активного слоя.
    #[test]
    fn switching_active_keeps_per_file_takes() {
        let dir = TempSeqDir::new("comp_keep_take");
        let pa = dir.write("a.geseq", &multi_take_text("a", 2));
        let pb = dir.write("b.geseq", &multi_take_text("b", 2));
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.assign_sequence(pa.clone()).unwrap();
        world.set_sequence_take(1);
        assert_eq!(world.sequence_take_for_rel(&pa), Some(1));
        // Назначение B: тейк A остаётся 1, B новый — 0.
        world.assign_sequence(pb.clone()).unwrap();
        assert_eq!(world.sequence_take, 0, "B стартует с основного тейка");
        assert_eq!(world.sequence_take_for_rel(&pa), Some(1));
        assert_eq!(world.sequence_take_for_rel(&pb), Some(0));
        // B — тейк 1, A — снова 0.
        world.set_sequence_take(1);
        assert_eq!(world.set_sequence_take_for_rel(&pa, 0), 0);
        assert_eq!(world.sequence_take_for_rel(&pb), Some(1));
        // Переключение активного на A: его тейк 0, тейк B 1 сохранён.
        world.set_active_sequence(0).unwrap();
        assert_eq!(world.sequence_take, 0);
        assert_eq!(world.sequence_take_for_rel(&pb), Some(1));
    }

    /// Превью черновика: его слой заменяется черновиком, остальные слои
    /// композиции остаются в кадре; чужой файл добавляется сверху.
    #[test]
    fn composition_preview_draft_replaces_its_layer() {
        let dir = TempSeqDir::new("comp_preview");
        let prop = |path: &str, v: f32| SeqTrack::Property {
            entity: 0,
            path: path.into(),
            keys: vec![PropertyKey {
                t: 0.0,
                value: SeqValue::F32(v),
                ease: SeqEase::Linear,
            }],
        };
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut a = SequenceAsset::new_empty("a");
        a.duration = 2.0;
        a.tracks = vec![prop("post.contrast", 1.0)];
        let mut b = SequenceAsset::new_empty("b");
        b.duration = 2.0;
        b.tracks = vec![prop("post.exposure", 2.0)];
        let pa = dir.write("a.geseq", &a.to_geseq_string().unwrap());
        let pb = dir.write("b.geseq", &b.to_geseq_string().unwrap());
        world.assign_sequence(pa.clone()).unwrap();
        world.assign_sequence(pb).unwrap();
        let mut draft = a.clone();
        draft.tracks = vec![prop("post.contrast", 5.0)];
        world.sequence_apply_asset_composed(Some(&pa), &draft, 0, 0.0);
        assert!(
            (world.post.contrast - 5.0).abs() < 1e-4,
            "черновик заменил слой A"
        );
        assert!(
            (world.exposure - 2.0).abs() < 1e-4,
            "слой B остался в кадре"
        );
        // Чужой (не назначенный сцене) черновик — верхним слоем.
        world.sequence_apply_asset_composed(Some("sequences/foreign.geseq"), &draft, 0, 0.0);
        assert!((world.post.contrast - 5.0).abs() < 1e-4);
        assert!((world.exposure - 2.0).abs() < 1e-4);
    }

    /// Реимпорт файла, которого не было при загрузке сцены, дособирает
    /// слой композиции, а не остаётся «файл есть, слоя нет».
    #[test]
    fn reimport_adds_previously_missing_layer() {
        let dir = TempSeqDir::new("comp_missing");
        let prop = |path: &str, v: f32| SeqTrack::Property {
            entity: 0,
            path: path.into(),
            keys: vec![PropertyKey {
                t: 0.0,
                value: SeqValue::F32(v),
                ease: SeqEase::Linear,
            }],
        };
        let mut b = SequenceAsset::new_empty("b");
        b.duration = 2.0;
        b.tracks = vec![prop("post.exposure", 2.0)];
        let pb = dir.write("b.geseq", &b.to_geseq_string().unwrap());
        let pa = dir.0.join("a.geseq").to_string_lossy().into_owned();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.assign_sequence(pb).unwrap();
        world.sequence_refs.push(crate::scene::GesRef {
            uid: 0,
            path: pa.clone(),
        });
        world.sequence_takes.push(0);
        world.rebuild_sequence_layers();
        assert_eq!(world.sequence_layers.len(), 1, "битый A пропущен");
        let mut a = SequenceAsset::new_empty("a");
        a.duration = 2.0;
        a.tracks = vec![prop("post.contrast", 4.0)];
        std::fs::write(&pa, a.to_geseq_string().unwrap()).unwrap();
        world.reload_sequence_if_active(&dir.0, &pa).unwrap();
        assert_eq!(world.sequence_layers.len(), 2, "слой A дособран");
        world.start_sequence_play();
        assert!((world.post.contrast - 4.0).abs() < 1e-4);
        assert!((world.exposure - 2.0).abs() < 1e-4);
    }

    /// Реимпорт неактивного файла обновляет его слой композиции.
    #[test]
    fn reimport_reloads_non_active_layer() {
        let dir = TempSeqDir::new("comp_reimport");
        let prop = |path: &str, v: f32| SeqTrack::Property {
            entity: 0,
            path: path.into(),
            keys: vec![PropertyKey {
                t: 0.0,
                value: SeqValue::F32(v),
                ease: SeqEase::Linear,
            }],
        };
        let mut a = SequenceAsset::new_empty("a");
        a.duration = 2.0;
        a.tracks = vec![prop("post.contrast", 1.0)];
        let mut b = SequenceAsset::new_empty("b");
        b.duration = 2.0;
        b.tracks = vec![prop("post.exposure", 2.0)];
        let pa = dir.write("a.geseq", &a.to_geseq_string().unwrap());
        let pb = dir.write("b.geseq", &b.to_geseq_string().unwrap());
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.assign_sequence(pa.clone()).unwrap();
        world.assign_sequence(pb).unwrap();
        a.tracks = vec![prop("post.contrast", 4.0)];
        std::fs::write(&pa, a.to_geseq_string().unwrap()).unwrap();
        world.reload_sequence_if_active(&dir.0, &pa).unwrap();
        world.start_sequence_play();
        assert!(
            (world.post.contrast - 4.0).abs() < 1e-4,
            "неактивный слой перечитан"
        );
        assert!((world.exposure - 2.0).abs() < 1e-4);
    }

    /// События всех слоёв композиции срабатывают в порядке времени/слоя.
    #[test]
    fn composition_fires_events_from_all_layers() {
        let dir = TempSeqDir::new("comp_events");
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let ev = |name: &str| SeqTrack::Event {
            events: vec![SeqEvent {
                t: 1.0,
                name: name.into(),
                sound: None,
                at: 0,
            }],
        };
        let mut a = SequenceAsset::new_empty("a");
        a.duration = 2.0;
        a.tracks = vec![ev("a")];
        let mut b = SequenceAsset::new_empty("b");
        b.duration = 2.0;
        b.tracks = vec![ev("b")];
        let pa = dir.write("a.geseq", &a.to_geseq_string().unwrap());
        let pb = dir.write("b.geseq", &b.to_geseq_string().unwrap());
        world.assign_sequence(pa).unwrap();
        world.assign_sequence(pb).unwrap();
        world.start_sequence_play();
        world.fire_sequence_events(0.5, 1.5);
        let names: Vec<String> = world
            .drain_game_events()
            .into_iter()
            .filter_map(|e| match e {
                GameEvent::Custom { name, .. } => Some(name),
                _ => None,
            })
            .collect();
        assert!(names.contains(&"a".into()), "событие слоя A: {names:?}");
        assert!(names.contains(&"b".into()), "событие слоя B: {names:?}");
    }

    #[test]
    fn store_sequence_asset_membership_and_active_only() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let a = crate::scene::GesRef {
            uid: 0,
            path: "sequences/a.geseq".into(),
        };
        let b = crate::scene::GesRef {
            uid: 0,
            path: "sequences/b.geseq".into(),
        };
        world.sequence_refs = vec![a, b.clone()];
        world.sequence_active = 1;
        world.sequence_ref = Some(b.clone());
        world.sequence_rel = Some("sequences/b.geseq".into());
        let mut active = SequenceAsset::new_empty("active");
        active.takes = vec![SeqTake {
            name: "t".into(),
            duration: 2.0,
            tracks: Vec::new(),
        }];
        world.sequence_asset = Some(active);
        // Правка неактивного файла списка: runtime активного не подменяется.
        let mut other = SequenceAsset::new_empty("other");
        other.duration = 5.0;
        world
            .store_sequence_asset("sequences/a.geseq", &other.to_geseq_string().unwrap())
            .unwrap();
        assert_eq!(world.sequence_asset().unwrap().name, "active");
        assert_eq!(world.sequence_rel(), Some("sequences/b.geseq"));
        // Правка активного — runtime обновляется, тейк клампится.
        world.sequence_take = 1;
        world
            .store_sequence_asset("sequences/b.geseq", &other.to_geseq_string().unwrap())
            .unwrap();
        assert_eq!(world.sequence_asset().unwrap().name, "other");
        assert_eq!(world.sequence_take, 0, "у нового ассета один тейк");
        // Чужой файл — no-op.
        world
            .store_sequence_asset("sequences/foreign.geseq", &other.to_geseq_string().unwrap())
            .unwrap();
        assert_eq!(world.sequence_asset().unwrap().name, "other");
    }

    #[test]
    fn play_uses_active_take() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let prop = |v: f32| SeqTrack::Property {
            entity: 0,
            path: "post.exposure".into(),
            keys: vec![PropertyKey {
                t: 0.0,
                value: SeqValue::F32(v),
                ease: SeqEase::Linear,
            }],
        };
        let mut asset = SequenceAsset::new_empty("takes");
        asset.duration = 2.0;
        asset.tracks = vec![prop(1.0)];
        asset.takes = vec![SeqTake {
            name: "второй".into(),
            duration: 4.0,
            tracks: vec![prop(2.5)],
        }];
        world.sequence_asset = Some(asset);
        world.sequence_ref = Some(crate::scene::GesRef {
            uid: 0,
            path: "sequences/takes.geseq".into(),
        });
        world.sequence_rel = Some("sequences/takes.geseq".into());
        world.sequence_take = 1;
        world.playing = true;
        world.start_sequence_play();
        assert!((world.exposure - 2.5).abs() < 1e-4, "играет активный тейк");
        // Длительность плеера — тейка, не корня.
        for _ in 0..260 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        let (t, playing, finished) = world.sequence_playback().unwrap();
        assert!((t - 4.0).abs() < 1e-3, "t={t}");
        assert!(!playing && finished);
        // Переключение на корневой тейк применяет его свойства.
        world.set_sequence_take(0);
        world.apply_sequence_time(0.0);
        assert!((world.exposure - 1.0).abs() < 1e-4);
    }

    #[test]
    fn live_record_take_in_address_and_foreign_take_not_merged() {
        let mut world = play_world_with_camera();
        world.start_play();
        let scene_name = world.scene_name.clone();
        let scene_path = world.scene_path.clone();
        world.start_sequence_record(REC_REL, &scene_name, &scene_path, 1, Some(200), Vec::new());
        for _ in 0..10 {
            world.sequence_update(PLAY_FIXED_DT);
        }
        // Стоп чужого тейка не забирает и не теряет запись.
        assert!(world
            .stop_sequence_record(REC_REL, &scene_name, &scene_path, 0)
            .is_none());
        let others = world.sequence_record_pending_others(REC_REL, &scene_name, &scene_path, 0);
        assert_eq!(others.len(), 1, "pending своего тейка виден как чужой");
        assert_eq!(world.sequence_record_pending[0].take, 1);
        let tracks = world
            .take_sequence_record_pending(REC_REL, &scene_name, &scene_path, 1)
            .expect("pending своего тейка");
        assert!(!tracks.is_empty());
        assert!(world
            .take_sequence_record_pending(REC_REL, &scene_name, &scene_path, 1)
            .is_none());
        world.stop_play();
    }

    // ─── Скраб превью: точный seek аниматоров и события (Э11) ───────────

    /// Мини-скин с двумя клипами (Walk 2 с, Run 1 с): трансляция джойнта 1
    /// от 0 к (x, 0, 0) — поза различима по времени.
    fn skinned_world() -> (World, usize, u64) {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let rest = vec![graphon_render::anim::LocalTransform::default(); 2];
        let mk_clip = |name: &str, duration: f32, x: f32| graphon_render::anim::Clip {
            name: name.into(),
            duration,
            channels: vec![graphon_render::anim::Channel {
                joint: 1,
                target: graphon_render::anim::ChannelTarget::Translation,
                interp: graphon_render::anim::Interpolation::Linear,
                times: vec![0.0, duration],
                values: graphon_render::anim::ChannelValues::Vec3(vec![
                    Vec3::ZERO,
                    Vec3::new(x, 0.0, 0.0),
                ]),
            }],
            events: Vec::new(),
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
        };
        let skin = graphon_render::mesh::SkinAsset {
            joints: vec![[0, 0, 0, 0]],
            weights: vec![[1.0; 4]],
            skeleton: std::sync::Arc::new(graphon_render::anim::Skeleton {
                name: "мини".into(),
                parents: vec![-1, 0],
                names: vec!["корень".into(), "кончик".into()],
                rest_local: rest.clone(),
                inverse_binds: vec![Mat4::IDENTITY; 2],
            }),
            clips: std::sync::Arc::new(vec![mk_clip("Walk", 2.0, 1.0), mk_clip("Run", 1.0, 2.0)]),
            modifiers: Vec::new(),
            blend_spaces: Vec::new(),
            sections: Vec::new(),
            clip_tags: vec![Vec::new(), Vec::new()],
        };
        let meshes = std::sync::Arc::make_mut(&mut world.meshes);
        let mesh = meshes.push_skinned("мини".into(), graphon_render::mesh::cube(), skin);
        world.instances[0].instance.mesh = mesh;
        world.animators.push(Animator {
            instance: 0,
            mesh,
            controller: graphon_render::anim::LayeredAnimator::new(rest),
            nla: None,
            machine: None,
            skeleton_asset: None,
        });
        let id = world.instances[0].id;
        (world, 0, id)
    }

    fn anim_asset(entity: u64, cues: Vec<AnimCue>) -> SequenceAsset {
        SequenceAsset {
            autoplay: true,
            version: SEQ_VERSION,
            bindings: std::collections::BTreeMap::new(),
            takes: Vec::new(),
            name: "scrub".into(),
            duration: 4.0,
            tracks: vec![SeqTrack::Anim { entity, keys: cues }],
        }
    }

    fn clip_time(world: &World, instance: usize, layer: usize) -> Option<f32> {
        world
            .anim_layers(instance)?
            .get(layer)?
            .controller
            .active_clips()
            .iter()
            .rfind(|c| c.weight > 1e-4)
            .map(|c| c.time)
    }

    /// Поза джойнта 1 (x) после seek.
    fn pose_x(world: &World, instance: usize) -> f32 {
        let mesh = world
            .animators
            .iter()
            .find(|a| a.instance == instance)
            .unwrap()
            .mesh;
        let skin = world.meshes.skin_of(mesh).unwrap();
        let animator = world
            .animators
            .iter()
            .find(|a| a.instance == instance)
            .unwrap();
        let pose = animator
            .controller
            .local_pose(&skin.clips, &skin.blend_spaces, &skin.skeleton);
        pose[1].t.x
    }

    #[test]
    fn anim_seek_clip_on_sets_exact_time_and_pose() {
        let (mut world, instance, _) = skinned_world();
        assert!(world.anim_seek_clip_on(instance, 0, "walk", 0.5));
        assert!((clip_time(&world, instance, 0).unwrap() - 0.5).abs() < 1e-5);
        assert!((pose_x(&world, instance) - 0.25).abs() < 1e-4);
        // Повтор того же seek детерминирован (без накопления времени).
        assert!(world.anim_seek_clip_on(instance, 0, "Walk", 0.5));
        assert!((clip_time(&world, instance, 0).unwrap() - 0.5).abs() < 1e-5);
        // Более позднее время — другая поза.
        assert!(world.anim_seek_clip_on(instance, 0, "Walk", 1.5));
        assert!((pose_x(&world, instance) - 0.75).abs() < 1e-4);
        // Верхний слой: клип и время именно на слое 1.
        assert!(world.anim_seek_clip_on(instance, 1, "Run", 0.25));
        assert!((clip_time(&world, instance, 1).unwrap() - 0.25).abs() < 1e-5);
        assert!((clip_time(&world, instance, 0).unwrap() - 1.5).abs() < 1e-5);
        // Неизвестный клип — false, состояние не меняется.
        assert!(!world.anim_seek_clip_on(instance, 0, "нет", 0.0));
    }

    #[test]
    fn sequence_anim_scrub_uses_last_cue_and_restores_backwards() {
        let (mut world, instance, entity) = skinned_world();
        let asset = anim_asset(
            entity,
            vec![
                AnimCue {
                    t: 0.5,
                    clip: "Walk".into(),
                    fade: 0.2,
                    layer: 0,
                },
                AnimCue {
                    t: 2.0,
                    clip: "Run".into(),
                    fade: 0.2,
                    layer: 1,
                },
            ],
        );
        world.sequence_scrub_begin(&asset, 0);
        // cue 0.5 + 0.5 с → локальное 0.5.
        world.sequence_scrub_asset(&asset, 0, -1e-4, 1.0);
        assert!((clip_time(&world, instance, 0).unwrap() - 0.5).abs() < 1e-5);
        assert!(clip_time(&world, instance, 1).is_none());
        // Последний cue выигрывает, слой из ключа.
        world.sequence_scrub_asset(&asset, 0, 1.0, 2.5);
        assert!((clip_time(&world, instance, 1).unwrap() - 0.5).abs() < 1e-5);
        // Назад до первого cue: аниматор восстановлен из бэкапа.
        world.sequence_scrub_asset(&asset, 0, 2.5, 0.2);
        assert!(
            world.anim_layers(instance).unwrap()[0]
                .controller
                .active_clips()
                .iter()
                .all(|c| c.weight <= 1e-4),
            "клип от будущего cue снят"
        );
        assert!(
            world
                .anim_layers(instance)
                .unwrap()
                .iter()
                .all(|layer| layer
                    .controller
                    .active_clips()
                    .iter()
                    .all(|c| c.weight <= 1e-4)),
            "все слои восстановлены из бэкапа"
        );
        // Повторный скраб даёт то же состояние.
        world.sequence_scrub_asset(&asset, 0, 0.2, 1.0);
        assert!((clip_time(&world, instance, 0).unwrap() - 0.5).abs() < 1e-5);
        // Заморозка: тик мира не двигает время скраба.
        let before = clip_time(&world, instance, 0).unwrap();
        world.update(0.25);
        assert!((clip_time(&world, instance, 0).unwrap() - before).abs() < 1e-6);
        world.sequence_scrub_end();
        assert!(!world.seq_scrub_active);
    }

    /// Смена клипа одного слоя восстанавливает только этот слой: соседний
    /// слой того же инстанса (вес, клип, время) не сбрасывается.
    #[test]
    fn scrub_restores_only_changed_anim_layer() {
        let (mut world, instance, entity) = skinned_world();
        // Отдельные дорожки: два слоя одного инстанса живут одновременно.
        let asset = SequenceAsset {
            autoplay: true,
            version: SEQ_VERSION,
            bindings: std::collections::BTreeMap::new(),
            takes: Vec::new(),
            name: "layers".into(),
            duration: 4.0,
            tracks: vec![
                SeqTrack::Anim {
                    entity,
                    keys: vec![
                        AnimCue {
                            t: 0.0,
                            clip: "Walk".into(),
                            fade: 0.2,
                            layer: 0,
                        },
                        // Слой 0 меняет клип в t=2.0 — только он восстановится.
                        AnimCue {
                            t: 2.0,
                            clip: "Run".into(),
                            fade: 0.2,
                            layer: 0,
                        },
                    ],
                },
                SeqTrack::Anim {
                    entity,
                    keys: vec![AnimCue {
                        t: 0.0,
                        clip: "Run".into(),
                        fade: 0.2,
                        layer: 1,
                    }],
                },
            ],
        };
        world.sequence_scrub_begin(&asset, 0);
        world.sequence_scrub_asset(&asset, 0, -1e-4, 0.5);
        assert!((clip_time(&world, instance, 0).unwrap() - 0.5).abs() < 1e-5);
        assert!((clip_time(&world, instance, 1).unwrap() - 0.5).abs() < 1e-5);
        // Маркер на «чужом» слое: проверка изоляции восстановления.
        world.anim_layer_mut(instance, 1).unwrap().weight = 0.7;
        world.sequence_scrub_asset(&asset, 0, 0.5, 2.5);
        assert!(
            (world.anim_layers(instance).unwrap()[1].weight - 0.7).abs() < 1e-6,
            "соседний слой не сброшен"
        );
        assert!((clip_time(&world, instance, 1).unwrap() - 0.5).abs() < 1e-5);
        assert!((clip_time(&world, instance, 0).unwrap() - 0.5).abs() < 1e-5);
        world.sequence_scrub_end();
    }

    #[test]
    fn scrub_fires_events_forward_only_and_sounds() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let asset = SequenceAsset {
            autoplay: true,
            version: SEQ_VERSION,
            bindings: std::collections::BTreeMap::new(),
            takes: Vec::new(),
            name: "events".into(),
            duration: 2.0,
            tracks: vec![SeqTrack::Event {
                events: vec![
                    SeqEvent {
                        t: 0.0,
                        name: "start".into(),
                        sound: None,
                        at: 0,
                    },
                    SeqEvent {
                        t: 0.5,
                        name: "boom".into(),
                        sound: Some(SeqSound {
                            buffer: "procedural:ping".into(),
                            bus: String::new(),
                            gain: 1.0,
                            pitch: 1.0,
                        }),
                        at: 0,
                    },
                ],
            }],
        };
        world.sequence_scrub_begin(&asset, 0);
        // Событие t=0 срабатывает на первом шаге.
        let fired = world.sequence_scrub_asset(&asset, 0, -1e-4, 0.0);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].name, "start");
        assert!(world
            .drain_game_events()
            .iter()
            .any(|e| matches!(e, GameEvent::Custom { name, .. } if name == "start")));
        // Вперёд: одно событие/звук.
        world.play_sound_requests.clear();
        let fired = world.sequence_scrub_asset(&asset, 0, 0.0, 1.0);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].name, "boom");
        assert!(world
            .play_sound_requests
            .iter()
            .any(|r| r.buffer == "procedural:ping"));
        assert!(world
            .drain_game_events()
            .iter()
            .any(|e| matches!(e, GameEvent::Custom { name, .. } if name == "boom")));
        // Назад — тишина.
        world.play_sound_requests.clear();
        let fired = world.sequence_scrub_asset(&asset, 0, 1.0, 0.1);
        assert!(fired.is_empty());
        assert!(world.play_sound_requests.is_empty());
        assert!(world.drain_game_events().is_empty());
        // to <= from — без событий.
        assert!(world.sequence_scrub_asset(&asset, 0, 1.0, 1.0).is_empty());
        world.sequence_scrub_end();
    }

    #[test]
    fn scrub_cut_back_restores_base_camera_and_nla() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        push_camera(&mut world, 201, Vec3::new(5.0, 2.0, -5.0));
        push_camera(&mut world, 202, Vec3::new(-5.0, 2.0, -5.0));
        let cam_key = |t: f32, pos: [f32; 3]| CameraKey {
            t,
            pos,
            yaw: 0.0,
            pitch: 0.0,
            roll: 0.0,
            fov: None,
            look_at: 0,
            ease: SeqEase::Linear,
        };
        let asset = SequenceAsset {
            autoplay: true,
            version: SEQ_VERSION,
            bindings: std::collections::BTreeMap::new(),
            takes: Vec::new(),
            name: "cut".into(),
            duration: 4.0,
            tracks: vec![
                SeqTrack::Camera {
                    entity: 201,
                    spline: false,
                    keys: vec![cam_key(0.0, [5.0, 2.0, -5.0])],
                },
                SeqTrack::Camera {
                    entity: 202,
                    spline: false,
                    keys: vec![cam_key(0.0, [-5.0, 2.0, -5.0])],
                },
                SeqTrack::CameraCut {
                    keys: vec![CutKey {
                        t: 1.0,
                        camera: 202,
                    }],
                },
            ],
        };
        let base_view = world.view_camera;
        let base_active = world.cameras.iter().position(|c| c.active);
        world.sequence_scrub_begin(&asset, 0);
        world.sequence_scrub_asset(&asset, 0, 0.0, 2.0);
        assert_eq!(world.view_camera, Some(202), "кат вперёд");
        assert!(world.cameras.iter().any(|c| c.active && c.id == 202));
        // Назад до первого кат-ключа — базовая камера, не будущая.
        world.sequence_scrub_asset(&asset, 0, 2.0, 0.5);
        assert_eq!(world.view_camera, base_view);
        assert_eq!(world.cameras.iter().position(|c| c.active), base_active);
        world.sequence_scrub_end();
        assert_eq!(world.view_camera, base_view);
        assert_eq!(world.cameras.iter().position(|c| c.active), base_active);
    }

    #[test]
    fn scrub_begin_disables_nla_and_end_restores_it() {
        let (mut world, _, entity) = skinned_world();
        world.animators[0].nla = Some(crate::world::NlaPlayback {
            asset: 1,
            time: 0.0,
            playing: true,
            speed: 1.0,
            bone_speeds: std::collections::HashMap::new(),
            ik_overrides: std::collections::HashMap::new(),
            pins: std::collections::HashMap::new(),
            prev_pose: Some(Vec::new()),
        });
        let asset = anim_asset(
            entity,
            vec![AnimCue {
                t: 0.0,
                clip: "Walk".into(),
                fade: 0.2,
                layer: 0,
            }],
        );
        world.sequence_scrub_begin(&asset, 0);
        assert!(world.animators[0].nla.is_none(), "NLA снят на скрабе");
        world.sequence_scrub_asset(&asset, 0, 0.0, 1.0);
        world.sequence_scrub_end();
        assert!(world.animators[0].nla.is_some(), "NLA возвращён");
    }

    /// E1-2: при уходе назад набор `(слой, клип)` меняется — инстанс
    /// восстанавливается из бэкапа, клип будущего cue второго слоя не
    /// остаётся.
    #[test]
    fn scrub_back_drops_future_cue_on_other_layer() {
        let (mut world, instance, entity) = skinned_world();
        let asset = SequenceAsset {
            autoplay: true,
            version: SEQ_VERSION,
            bindings: std::collections::BTreeMap::new(),
            takes: Vec::new(),
            name: "layers".into(),
            duration: 4.0,
            tracks: vec![
                SeqTrack::Anim {
                    entity,
                    keys: vec![AnimCue {
                        t: 0.0,
                        clip: "Walk".into(),
                        fade: 0.2,
                        layer: 0,
                    }],
                },
                SeqTrack::Anim {
                    entity,
                    keys: vec![AnimCue {
                        t: 2.0,
                        clip: "Run".into(),
                        fade: 0.2,
                        layer: 1,
                    }],
                },
            ],
        };
        world.sequence_scrub_begin(&asset, 0);
        // 0→3: Walk на слое 0 и Run на слое 1.
        world.sequence_scrub_asset(&asset, 0, -1e-4, 3.0);
        assert!(clip_time(&world, instance, 0).is_some(), "Walk на слое 0");
        assert!(clip_time(&world, instance, 1).is_some(), "Run на слое 1");
        // 3→1.0: Run ещё не начался — слой 1 обязан очиститься.
        world.sequence_scrub_asset(&asset, 0, 3.0, 1.0);
        assert!(clip_time(&world, instance, 0).is_some(), "Walk остался");
        assert!(
            clip_time(&world, instance, 1).is_none(),
            "клип будущего cue на слое 1 снят"
        );
        // Поза — Walk (локальное 1.0 → x=0.5), а не Run.
        assert!((pose_x(&world, instance) - 0.5).abs() < 1e-4);
        world.sequence_scrub_end();
    }

    /// E1-4: событие `at: 0` в превью позиционируется в камеру кадра
    /// (`view_camera`), а не в прошлый `play_cam`.
    #[test]
    fn preview_event_at_zero_uses_view_camera_position() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        push_camera(&mut world, 777, Vec3::new(3.0, 2.0, 1.0));
        world.view_camera = Some(777);
        let asset = SequenceAsset {
            autoplay: true,
            version: SEQ_VERSION,
            bindings: std::collections::BTreeMap::new(),
            takes: Vec::new(),
            name: "event_pos".into(),
            duration: 1.0,
            tracks: vec![SeqTrack::Event {
                events: vec![SeqEvent {
                    t: 0.0,
                    name: "ping".into(),
                    sound: None,
                    at: 0,
                }],
            }],
        };
        world.sequence_scrub_begin(&asset, 0);
        world.sequence_scrub_asset(&asset, 0, -1e-4, 0.1);
        let events = world.drain_game_events();
        let Some(GameEvent::Custom { vec3, .. }) = events
            .iter()
            .find(|e| matches!(e, GameEvent::Custom { name, .. } if name == "ping"))
        else {
            panic!("событие ping не сработало: {events:?}");
        };
        assert!(
            (Vec3::from_array(*vec3) - Vec3::new(3.0, 2.0, 1.0)).length() < 1e-4,
            "позиция события: {vec3:?}"
        );
        world.sequence_scrub_end();
    }

    /// E3-1: звук, появившийся после неудачной загрузки, подхватывается
    /// реимпортом: ключ снимается из `missing_audio_buffers`, буфер грузится,
    /// а `ensure_sequence_sounds` после этого молчит.
    #[test]
    fn reimport_clears_missing_audio_key() {
        let dir = std::env::temp_dir().join(format!("graphon_seq_audio_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // Корень с именем `assets`: ключ реимпорта совпадает с ключом
        // нормализованного события секвенции.
        let root = dir.join("assets");
        std::fs::create_dir_all(root.join("sounds")).unwrap();
        write_test_wav(&root.join("sounds/e31.wav"));
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let key = "assets/sounds/e31.wav";
        world.missing_audio_buffers.insert(key.into());
        world
            .reimport_asset_in(&root, "sounds/e31.wav")
            .expect("реимпорт звука");
        assert!(
            world.audio_buffers.id_of(key).is_some(),
            "появившийся файл загружен"
        );
        assert!(
            !world.missing_audio_buffers.contains(key),
            "пометка missing снята"
        );
        let asset = SequenceAsset {
            autoplay: true,
            version: SEQ_VERSION,
            bindings: std::collections::BTreeMap::new(),
            takes: Vec::new(),
            name: "sound".into(),
            duration: 1.0,
            tracks: vec![SeqTrack::Event {
                events: vec![SeqEvent {
                    t: 0.0,
                    name: String::new(),
                    sound: Some(SeqSound {
                        buffer: key.into(),
                        bus: String::new(),
                        gain: 1.0,
                        pitch: 1.0,
                    }),
                    at: 0,
                }],
            }],
        };
        world.ensure_sequence_sounds(&asset);
        assert!(
            !world.missing_audio_buffers.contains(key),
            "ensure_sequence_sounds видит загруженный буфер"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Минимальный валидный WAV (16-bit PCM mono) для тестов реимпорта.
    fn write_test_wav(path: &std::path::Path) {
        let samples: [i16; 4] = [0, 1000, -1000, 0];
        let data_len = (samples.len() * 2) as u32;
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&8000u32.to_le_bytes());
        bytes.extend_from_slice(&16000u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    /// E1-5: скраб не догружает звуки покадрово, отсутствующий буфер не
    /// перечитывается, неизвестный клип warn-ится один раз за превью.
    #[test]
    fn scrub_warns_and_loads_once() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let missing = "assets/sounds/__e15_missing__.wav";
        let asset = SequenceAsset {
            autoplay: true,
            version: SEQ_VERSION,
            bindings: std::collections::BTreeMap::new(),
            takes: Vec::new(),
            name: "sound".into(),
            duration: 1.0,
            tracks: vec![SeqTrack::Event {
                events: vec![SeqEvent {
                    t: 0.0,
                    name: String::new(),
                    sound: Some(SeqSound {
                        buffer: missing.into(),
                        bus: String::new(),
                        gain: 1.0,
                        pitch: 1.0,
                    }),
                    at: 0,
                }],
            }],
        };
        // Звуки — на старте превью (begin), а не в покадровом scrub.
        world.sequence_scrub_begin(&asset, 0);
        assert!(world.missing_audio_buffers.contains(missing));
        world.missing_audio_buffers.clear();
        world.sequence_scrub_asset(&asset, 0, -1e-4, 0.1);
        assert!(
            world.missing_audio_buffers.is_empty(),
            "scrub не перечитывает отсутствующий звук"
        );
        assert!(world
            .play_sound_requests
            .iter()
            .any(|r| r.buffer == missing));
        world.sequence_scrub_end();

        // Неизвестный клип: один warn за превью.
        let (mut world, instance, entity) = skinned_world();
        let asset = anim_asset(
            entity,
            vec![AnimCue {
                t: 0.0,
                clip: "Нет клипа".into(),
                fade: 0.2,
                layer: 0,
            }],
        );
        world.sequence_scrub_begin(&asset, 0);
        world.sequence_scrub_asset(&asset, 0, -1e-4, 0.5);
        assert_eq!(world.seq_scrub_warned_clips.len(), 1);
        world.sequence_scrub_asset(&asset, 0, 0.5, 1.0);
        assert_eq!(
            world.seq_scrub_warned_clips.len(),
            1,
            "повторный шаг не warn-ит"
        );
        assert!(clip_time(&world, instance, 0).is_none());
        world.sequence_scrub_end();
    }

    /// E1-8: реимпорт активного `.geseq` перечитывает рантайм мира.
    #[test]
    fn reimport_active_sequence_reloads_runtime() {
        let dir = TempSeqDir::new("reimport_active");
        dir.write("a.geseq", &multi_take_text("first", 1));
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.load_sequence_asset_in(&dir.0, "a.geseq").unwrap();
        assert_eq!(world.sequence_asset().unwrap().name, "first");
        // Внешняя правка файла + реимпорт.
        dir.write("a.geseq", &multi_take_text("second", 2));
        world.reimport_asset_in(&dir.0, "a.geseq").unwrap();
        assert_eq!(world.sequence_asset().unwrap().name, "second");
        assert_eq!(world.sequence_asset().unwrap().take_count(), 2);
    }

    // ─── Хвост Э9: перезагрузка по uid приоритетнее пути ────────────────

    #[test]
    fn set_active_sequence_prefers_uid_over_stale_path() {
        let dir = TempSeqDir::new("uid_set_active");
        let a = dir.write("a.geseq", &multi_take_text("a", 2));
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let uid = 42u64;
        world.assets.insert_test(uid, a.clone());
        world.sequence_refs = vec![
            crate::scene::GesRef {
                uid: 0,
                path: "sequences/a.geseq".into(),
            },
            crate::scene::GesRef {
                uid,
                path: "sequences/stale.geseq".into(),
            },
        ];
        world.sequence_active = 0;
        world.sequence_ref = Some(world.sequence_refs[0].clone());
        // path устарел, uid указывает на реальный файл.
        world.set_active_sequence(1).unwrap();
        assert_eq!(world.sequence_active, 1);
        assert_eq!(world.sequence_asset().unwrap().take_count(), 2);
        assert_eq!(
            world.sequence_rel(),
            Some(super::graph_rel_key(&a).as_str())
        );
        assert_eq!(
            super::graph_rel_key(&world.sequence_refs[1].path),
            super::graph_rel_key(&a)
        );
    }

    #[test]
    fn remove_sequence_reloads_new_active_by_uid() {
        let dir = TempSeqDir::new("uid_remove");
        let a = dir.write("a.geseq", &multi_take_text("a", 1));
        let b = dir.write("b.geseq", &multi_take_text("b", 3));
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let uid_b = 43u64;
        world.assets.insert_test(uid_b, b.clone());
        world.sequence_refs = vec![
            crate::scene::GesRef {
                uid: 0,
                path: a.clone(),
            },
            crate::scene::GesRef {
                uid: uid_b,
                path: "sequences/stale_b.geseq".into(),
            },
        ];
        world.sequence_active = 0;
        world.sequence_ref = Some(world.sequence_refs[0].clone());
        world.sequence_asset = Some(SequenceAsset::new_empty("old"));
        // Удаление активного перезагружает нового по uid, а не по rel.
        world.remove_sequence(&a);
        assert_eq!(world.sequence_active, 0);
        assert_eq!(world.sequence_asset().unwrap().take_count(), 3);
        assert_eq!(
            world.sequence_rel(),
            Some(super::graph_rel_key(&b).as_str())
        );
    }
}

#[cfg(test)]
mod gameplay_property_tests {
    use super::*;
    use crate::sequence::PropertyKey;

    #[test]
    fn sequence_entity_enabled_steps_and_restores_snapshot() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let id = world.instances[0].id;
        let snapshot = world.snapshot();
        let mut asset = SequenceAsset::new_empty("visibility");
        asset.duration = 2.0;
        asset.tracks = vec![SeqTrack::Property {
            entity: id,
            path: "entity.enabled".into(),
            keys: vec![
                PropertyKey {
                    t: 0.0,
                    value: SeqValue::Bool(false),
                    ease: SeqEase::Step,
                },
                PropertyKey {
                    t: 1.0,
                    value: SeqValue::Bool(true),
                    ease: SeqEase::Step,
                },
            ],
        }];
        world.sequence_asset = Some(asset);
        world.apply_sequence_time(0.5);
        assert!(!world.instances[0].enabled);
        world.apply_sequence_time(1.0);
        assert!(world.instances[0].enabled);
        world.apply_sequence_time(0.0);
        assert!(!world.instances[0].enabled);
        world.restore(snapshot);
        assert!(world.instances[0].enabled);
    }
}
