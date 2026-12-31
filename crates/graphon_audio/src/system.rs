//! Аудиосистема: исполнитель состояния звука. Состояние (слушатель,
//! эмиттеры, настройки) живёт в мире и редакторе; сюда оно приходит один раз
//! за кадр снимком [`AudioFrame`] (строит `World::audio_frame`).
//!
//! OpenAL Soft сам держит внутренний поток микшера — API-вызовы из главного
//! потока раз в кадр дёшевы, собственный поток подсистеме не нужен.
//! Нет устройства (нет аудиовыхода, `GRAPHON_AUDIO=off`) — логические часы
//! продолжаются без AL-источников и без подтверждения физического playback.
//!
//! Синхронизация эмиттеров — по имени: пришёл новый эмиттер — создаётся
//! логический голос; ограниченный пул AL-источников выдаётся по приоритету.
//! Пропал — голос удаляется; у живых
//! обновляются позиция/gain/pitch/дистанции. Буферы кэшируются по ключу
//! ассета с инвалидацией по `AudioLibrary::version` (пере-импорт файла под
//! тем же именем подменяет звук).
//!
//! EFX (этап 11c): два вспомогательных слота — реверб (пресет сцены) и эхо
//! (задержка/обратная связь глобальны, громкость эха КАЖДОГО источника —
//! его personal lowpass-фильтр в сенде). Окклюзия глушит прямой канал
//! собственным lowpass-филтром источника. Настройки применяются к слотам
//! только при изменении (диф по `PartialEq`), сенды/фильтры источников —
//! каждый кадр (живые параметры).

use graphon_runtime_config::Key as RuntimeKey;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use glam::Vec3;

use crate::buffer::AudioLibrary;
use crate::device::AudioDevice;
use crate::effects::{EchoParams, ReverbParams, ReverbPreset};
use crate::ffi::{self, consts};
use crate::voice::{
    select_voices, LogicalVoice, OneShotCheckpoint, PhysicalVoiceState, VoiceCheckpoint,
    VoiceEvent, VoicePolicy, VoiceStatus,
};

/// Глобальные настройки звука: панель «Звук» и сцена.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioSettings {
    /// Общая громкость (0 — тишина, 1 — по умолчанию).
    pub master_gain: f32,
    /// Доплер-фактор (источники скорость не пишут; 0 отключает эффект).
    pub doppler_factor: f32,
    /// Реверб-слот: пресет + «мокрая» громкость слота (0..1).
    pub reverb_preset: ReverbPreset,
    pub reverb_wet: f32,
    /// Эхо-слот: «мокрая» громкость (0 — слот без эффекта) + параметры.
    pub echo_wet: f32,
    pub echo: EchoParams,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            master_gain: 1.0,
            doppler_factor: 1.0,
            reverb_preset: ReverbPreset::Off,
            reverb_wet: 0.4,
            echo_wet: 0.0,
            echo: EchoParams::default(),
        }
    }
}

impl AudioSettings {
    /// Кламп к диапазонам алгоритмов — единая точка: и аудиосистема, и диф
    /// «применённых настроек» работают с приведёнными значениями.
    pub fn clamped(mut self) -> Self {
        self.master_gain = self.master_gain.clamp(0.0, 4.0);
        self.doppler_factor = self.doppler_factor.max(0.0);
        self.reverb_wet = self.reverb_wet.clamp(0.0, 1.0);
        self.echo_wet = self.echo_wet.clamp(0.0, 1.0);
        self.echo = self.echo.clamped();
        self
    }
}

/// Снимок аудио-состояния мира на кадр. Владеющий (строки в эмиттерах) —
/// строится заново каждый кадр, аллокации копеечные.
#[derive(Clone, Debug)]
pub struct AudioFrame {
    pub listener_pos: Vec3,
    /// Единичный вектор взгляда слушателя.
    pub listener_forward: Vec3,
    /// Единичный вектор «вверх» слушателя (у движка — мировой Y).
    pub listener_up: Vec3,
    pub settings: AudioSettings,
    /// Библиотека ассетов этого кадра (Arc из мира): смена указателя =
    /// сцена перезагружена — кэш буферов и библиотека обновляются сами.
    pub library: Arc<AudioLibrary>,
    /// Эмиттеры кадра: мир и редактор решают, ЧТО звучит.
    pub emitters: Vec<EmitterFrame>,
}

impl Default for AudioFrame {
    fn default() -> Self {
        Self {
            listener_pos: Vec3::ZERO,
            listener_forward: -Vec3::Z,
            listener_up: Vec3::Y,
            settings: AudioSettings::default(),
            library: Arc::new(AudioLibrary::default()),
            emitters: Vec::new(),
        }
    }
}

/// Снимок одного эмиттера. `name` — ключ синхронизации (источник AL живёт,
/// пока эмиттер с этим именем приходит кадрами); `buffer` — ключ библиотеки.
#[derive(Clone, Debug)]
pub struct EmitterFrame {
    /// False uses a listener-relative, unattenuated 2D voice.
    pub spatial: bool,
    pub spatialize_stereo: bool,
    /// Keep the logical sample cursor but do not use a physical source while paused.
    pub paused: bool,
    pub name: String,
    pub buffer: String,
    pub pos: Vec3,
    pub gain: f32,
    pub pitch: f32,
    pub looping: bool,
    /// Дистанция начала затухания (до неё громкость полная).
    pub reference_distance: f32,
    /// Дистанция полной тишины (кламп обратной модели).
    pub max_distance: f32,
    /// Громкость сенда в реверб-слот (0..1); сенд = personal lowpass-фильтр
    /// источника с LOWPASS_GAIN = значение.
    pub send_reverb: f32,
    /// Громкость сенда в эхо-слот (0..1) — так «эхо дерева громче/тише».
    pub send_echo: f32,
    /// Окклюзия 0..1: прямой канал глушится lowpass (11e сделает фактор
    /// из raycast/BVH; сейчас — ручной ползунок редактора).
    pub occlusion: f32,
    /// Трим-регион воспроизведения, секунды; `(0.0, 0.0)` — целиком.
    pub trim: (f32, f32),
}

/// Called at creation and on a spatial update. 2D sources remain centered
/// even if the listener moves; simply reusing world origin would pan them.
unsafe fn apply_source_space(api: &ffi::Api, src: ffi::ALuint, emitter: &EmitterFrame) {
    let pos = if emitter.spatial { emitter.pos } else { Vec3::ZERO };
    unsafe {
        (api.alSourcei)(src, consts::AL_SOURCE_RELATIVE, (!emitter.spatial) as ffi::ALint);
        (api.alSourcef)(src, consts::AL_ROLLOFF_FACTOR, if emitter.spatial { 1.0 } else { 0.0 });
        (api.alSource3f)(src, consts::AL_POSITION, pos.x, pos.y, pos.z);
    }
}

impl EmitterFrame {
    /// Нейтральные звуковые параметры — мир задаёт только имя/буфер/позицию.
    pub fn neutral(name: String, buffer: String, pos: Vec3) -> Self {
        Self {
            spatial: true,
            spatialize_stereo: false,
            paused: false,
            name,
            buffer,
            pos,
            gain: 1.0,
            pitch: 1.0,
            looping: true,
            reference_distance: 1.0,
            max_distance: 100.0,
            send_reverb: 0.7,
            send_echo: 0.0,
            occlusion: 0.0,
            trim: (0.0, 0.0),
        }
    }
}

/// EFX-объекты контекста: два слота (реверб/эхо) с их эффектами.
struct FxSlots {
    reverb_slot: ffi::ALuint,
    reverb_effect: ffi::ALuint,
    echo_slot: ffi::ALuint,
    echo_effect: ffi::ALuint,
}

/// AL-объекты одного эмиттера: источник + персональные фильтры (создаются
/// лениво, только когда сенд/окклюзия включены).
struct SourceState {
    al: ffi::ALuint,
    reverb_filter: Option<ffi::ALuint>,
    echo_filter: Option<ffi::ALuint>,
    direct_filter: Option<ffi::ALuint>,
    /// Какой PCM сейчас привязан: ключ библиотеки + поколение на момент
    /// привязки. Смена любого — ребайнд: тёзка из другой сцены и пере-импорт
    /// файла под тем же именем обязаны подменить звук у живого источника.
    buffer_key: String,
    buffer_gen: u64,
    spatialize_stereo: bool,
    /// Трим-регион привязанного буфера (смена — тоже ребайнд).
    trim: (f32, f32),
}

impl SourceState {
    fn new(al: ffi::ALuint, emitter: &EmitterFrame, revision: u64) -> Self {
        Self {
            al,
            reverb_filter: None,
            echo_filter: None,
            direct_filter: None,
            buffer_key: emitter.buffer.clone(),
            buffer_gen: revision,
            spatialize_stereo: emitter.spatialize_stereo,
            trim: emitter.trim,
        }
    }
}

/// Аудиосистема: устройство + исполнитель кадра.
pub struct AudioSystem {
    device: Option<AudioDevice>,
    /// Библиотека ассетов последнего кадра (для сборки буферов).
    library: Arc<AudioLibrary>,
    /// AL-буферы по ключу ассета; (поколение библиотеки, имя буфера).
    buffers: HashMap<String, (u64, ffi::ALuint)>,
    /// Superseded buffers remain here until all OpenAL sources detach.
    retired_buffers: Vec<ffi::ALuint>,
    /// AL-объекты по имени эмиттера.
    sources: HashMap<String, SourceState>,
    /// Поколение библиотеки, после которого кэш буферов уже вычищался:
    /// смена — удалить записи прежней библиотеки (раньше висели до Drop).
    swept_gen: u64,
    /// Ключи с ненайденным буфером — warn один раз на ключ, не на кадр.
    missing_warned: HashSet<String>,
    /// Слоты EFX (None — нет расширения/символов).
    fx: Option<FxSlots>,
    /// Последние ПРИМЕНЁННЫЕ настройки слотов: ре-конфиг только при смене.
    applied: Option<AudioSettings>,
    /// Превью Content Browser: (ключ, источник); новый запрос гасит прежний.
    preview: Option<(String, ffi::ALuint)>,
    /// Transient logical one-shots share clocks and source allocation with emitters.
    oneshots: Vec<ActiveOneShot>,
    /// Порядковый номер следующего one-shot (возраст для oldest-eviction:
    /// swap_remove при вытеснении перемешивает Vec, seq не зависит от порядка).
    next_oneshot_seq: u64,
    voices: HashMap<String, LogicalVoice>,
    voice_policies: HashMap<String, VoicePolicy>,
    virtual_emitters: HashSet<String>,
    retained_voices: HashSet<String>,
    voice_events: VecDeque<VoiceEvent>,
    dropped_voice_events: u64,
    max_physical_sources: usize,
    buffer_budget_bytes: usize,
    /// Physical PCM allocations, including retired buffers until deletion succeeds.
    buffer_residency: HashMap<ffi::ALuint, (usize, u64)>,
    update_sequence: u64,
    last_update: Instant,
}

/// Одновременных one-shot не больше: при переполнении гасятся самые старые
/// (шторм «PlaySound каждый кадр» не должен выесть все AL-источники).
pub const MAX_ONESHOTS: usize = 24;

/// Группа one-shot. У [`OneShotGroup::Footstep`] собственный лимит
/// одновременных звуков и приоритет по слышимости, поведенческие звуки
/// (Behavior) шаги не вытесняют.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum OneShotGroup {
    #[default]
    Behavior,
    Footstep,
}

/// Параметры [`AudioSystem::play_oneshot_ex`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OneShotOptions {
    pub group: OneShotGroup,
    /// Потолок одновременных звуков этой группы (0 — без группового лимита).
    pub max_in_group: usize,
    /// AL_REFERENCE_DISTANCE, если Some.
    pub reference_distance: Option<f32>,
    /// AL_MAX_DISTANCE, если Some.
    pub max_distance: Option<f32>,
    /// Слышимость для вытеснения: больше — важнее. Обычно gain с поправкой
    /// на дистанцию; при равенстве новый звук проигрывает.
    pub audibility: f32,
}

impl Default for OneShotOptions {
    fn default() -> Self {
        Self {
            group: OneShotGroup::Behavior,
            max_in_group: 0,
            reference_distance: None,
            max_distance: None,
            audibility: 0.0,
        }
    }
}

/// Живой one-shot: метка буфера, AL-источник, группа и параметры вытеснения.
struct ActiveOneShot {
    /// Метка буфера: сохраняется для диагностики вытеснения и будущего
    /// сопоставления с эмиттером (сейчас в рантайме не читается).
    #[allow(dead_code)]
    key: String,
    emitter: EmitterFrame,
    group: OneShotGroup,
    audibility: f32,
    /// Возраст: меньший seq — раньше запущен.
    seq: u64,
}

/// Решение о приёме one-shot: принять (возможно, вытеснив запись по индексу)
/// или отбросить новый звук.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OneShotAdmission {
    Admit(Option<usize>),
    Rejected,
}

/// Чистое решение о приёме one-shot без устройства:
/// 1. групповой лимит Footstep: если группа полна, вытесняется самый тихий;
///    новый не громче тихого — отбрасывается;
/// 2. общий лимит [`MAX_ONESHOTS`]: Footstep вытесняет только худший Footstep
///    (нет такого — отбрасывается), Behavior — старейший one-shot.
fn plan_oneshot_admission(entries: &[ActiveOneShot], options: &OneShotOptions) -> OneShotAdmission {
    let mut victim = None;
    if options.group == OneShotGroup::Footstep && options.max_in_group > 0 {
        let group_len = entries
            .iter()
            .filter(|e| e.group == OneShotGroup::Footstep)
            .count();
        if group_len >= options.max_in_group {
            let Some((idx, worst)) = entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.group == OneShotGroup::Footstep)
                .min_by(|(_, a), (_, b)| a.audibility.total_cmp(&b.audibility))
            else {
                return OneShotAdmission::Rejected;
            };
            if options.audibility <= worst.audibility {
                return OneShotAdmission::Rejected;
            }
            victim = Some(idx);
        }
    }
    // Выбранная групповая жертва освобождает место и под общим лимитом.
    if entries.len() < MAX_ONESHOTS || victim.is_some() {
        return OneShotAdmission::Admit(victim);
    }
    match options.group {
        OneShotGroup::Footstep => {
            let worst = entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.group == OneShotGroup::Footstep)
                .min_by(|(_, a), (_, b)| a.audibility.total_cmp(&b.audibility))
                .map(|(idx, _)| idx);
            match worst {
                Some(idx) => OneShotAdmission::Admit(Some(idx)),
                None => OneShotAdmission::Rejected,
            }
        }
        OneShotGroup::Behavior => {
            let oldest = entries
                .iter()
                .enumerate()
                .min_by_key(|(_, e)| e.seq)
                .map(|(idx, _)| idx)
                .expect("entries непуст: общий лимит достигнут");
            OneShotAdmission::Admit(Some(oldest))
        }
    }
}

impl AudioSystem {
    /// Открытие устройства. Ни при каком исходе не паникует: отсутствие
    /// аудио — штатный режим движка (warn в лог).
    pub fn new() -> Self {
        Self::new_with_device(None)
    }

    /// Открывает выбранный выход, с откатом на системный при ошибке.
    pub fn new_with_device(name: Option<&str>) -> Self {
        let device = if !RuntimeKey::Audio.enabled() {
            log::info!("аудио: отключено (GRAPHON_AUDIO=off)");
            None
        } else {
            let opened = AudioDevice::open_named(name).or_else(|error| {
                if let Some(name) = name {
                    log::warn!("аудио: {name}: {error} — пробуем системное устройство");
                    AudioDevice::open()
                } else {
                    Err(error)
                }
            });
            match opened {
                Ok(d) => {
                    log::info!(
                        "аудио: {} · AL {} · HRTF {} · EFX {} · сендов на источник {}",
                        d.device_name,
                        d.al_version,
                        d.hrtf_status,
                        if d.supports_efx { "есть" } else { "нет" },
                        d.max_aux_sends
                    );
                    Some(d)
                }
                Err(e) => {
                    log::warn!("аудио недоступно: {e} — движок работает беззвучно");
                    None
                }
            }
        };
        Self::from_device(device)
    }

    fn from_device(device: Option<AudioDevice>) -> Self {
        let fx = device
            .as_ref()
            .filter(|d| d.supports_efx)
            .and_then(|_| FxSlots::create());
        if device.is_some() && fx.is_none() {
            log::warn!("аудио: EFX-слоты не создались — реверб/эхо недоступны");
        }
        Self {
            device,
            library: Arc::new(AudioLibrary::default()),
            buffers: HashMap::new(),
            retired_buffers: Vec::new(),
            sources: HashMap::new(),
            swept_gen: 0,
            missing_warned: HashSet::new(),
            fx,
            applied: None,
            preview: None,
            oneshots: Vec::new(),
            next_oneshot_seq: 0,
            voices: HashMap::new(),
            voice_policies: HashMap::new(),
            virtual_emitters: HashSet::new(),
            retained_voices: HashSet::new(),
            voice_events: VecDeque::new(),
            dropped_voice_events: 0,
            max_physical_sources: 64,
            buffer_budget_bytes: 64 * 1024 * 1024,
            buffer_residency: HashMap::new(),
            update_sequence: 0,
            last_update: Instant::now(),
        }
    }

    /// Replace the simulation mask, preserving user pause, priority and playback settings.
    pub fn set_virtual_emitters<'a>(&mut self, names: impl IntoIterator<Item = &'a str>) {
        self.virtual_emitters.clear();
        self.virtual_emitters
            .extend(names.into_iter().map(str::to_owned));
    }

    pub fn set_voice_policy(&mut self, name: &str, policy: VoicePolicy) {
        self.voice_policies.insert(name.to_owned(), policy);
    }

    pub fn clear_voice_policy(&mut self, name: &str) {
        self.voice_policies.remove(name);
    }

    /// Keep a region's last emitter snapshot and clock after it leaves AudioFrame.
    /// The caller must forget the voice when the entity is permanently removed.
    pub fn retain_virtual_voice(&mut self, name: &str) -> Result<(), String> {
        if !self.voices.contains_key(name) {
            return Err("logical voice unavailable".into());
        }
        self.retained_voices.insert(name.into());
        self.voice_policies
            .entry(name.into())
            .or_default()
            .allow_physical = false;
        if self.sources.contains_key(name) {
            let api = ffi::api().map_err(str::to_owned)?;
            if let Err(error) = self.remove_emitter_source(api, name) {
                self.fail_voice(name, error.clone());
                return Err(error);
            }
        }
        Ok(())
    }

    /// Stop retaining a snapshot; an absent emitter is forgotten next update.
    pub fn release_retained_voice(&mut self, name: &str) {
        self.retained_voices.remove(name);
    }

    /// Explicit final deletion, including region leases and transient bookkeeping.
    /// A failed backend removal preserves bookkeeping and reports the failure.
    pub fn forget_voice(&mut self, name: &str) -> Result<(), String> {
        if self.sources.contains_key(name) {
            let api = ffi::api().map_err(str::to_owned)?;
            if let Err(error) = self.remove_emitter_source(api, name) {
                self.fail_voice(name, error.clone());
                return Err(error);
            }
        }
        self.retained_voices.remove(name);
        self.voices.remove(name);
        self.voice_policies.remove(name);
        self.oneshots.retain(|shot| shot.emitter.name != name);
        Ok(())
    }

    /// Sample position relative to the loop, including the fractional frame.
    pub fn loop_progress(&self, name: &str, buffer: &str) -> Option<(f64, u32, u64)> {
        let v = self.voices.get(name)?;
        (v.emitter.looping && !v.finished && v.emitter.buffer == buffer).then_some((
            v.cursor,
            v.frequency,
            v.length as u64,
        ))
    }

    /// Restore a scene loop without replacing user-supplied mixer policy.
    pub fn restore_loop_progress(
        &mut self,
        emitter: EmitterFrame,
        library: &Arc<AudioLibrary>,
        cursor: f64,
        rate: u32,
        frames: u64,
    ) -> Result<(), String> {
        if !emitter.looping
            || emitter.trim != (0., 0.)
            || self
                .oneshots
                .iter()
                .any(|shot| shot.emitter.name == emitter.name)
        {
            return Err("invalid scene loop".into());
        }
        let policy = self
            .voice_policies
            .get(&emitter.name)
            .copied()
            .unwrap_or_default();
        self.import_voice_checkpoints(
            &[VoiceCheckpoint {
                emitter,
                policy,
                sample_cursor: cursor,
                sample_rate: rate,
                region_start_frame: 0,
                region_length_frames: frames,
                finished: false,
                waiting_seconds: 0.,
                retained: false,
                one_shot: None,
            }],
            library,
        )
    }

    pub fn export_voice_checkpoints(&self) -> Vec<VoiceCheckpoint> {
        let mut checkpoints: Vec<_> = self
            .voices
            .iter()
            .map(|(name, voice)| VoiceCheckpoint {
                emitter: voice.emitter.clone(),
                policy: self.voice_policies.get(name).copied().unwrap_or_default(),
                sample_cursor: voice.cursor,
                sample_rate: voice.frequency,
                region_start_frame: voice.region_start as u64,
                region_length_frames: voice.length as u64,
                finished: voice.finished,
                waiting_seconds: voice.waiting_seconds,
                retained: self.retained_voices.contains(name),
                one_shot: self
                    .oneshots
                    .iter()
                    .find(|shot| &shot.emitter.name == name)
                    .map(|shot| OneShotCheckpoint {
                        group: shot.group,
                        audibility: shot.audibility,
                        sequence: shot.seq,
                    }),
            })
            .collect();
        checkpoints.sort_by(|a, b| a.emitter.name.cmp(&b.emitter.name));
        checkpoints
    }

    /// Merge portable voices, validating the entire batch before changing state.
    /// Existing colliding physical sources are retired before any logical import.
    /// Backend failure leaves the old logical records intact; removals already
    /// acknowledged remain removed. Imported voices never assert physical playback.
    pub fn import_voice_checkpoints(
        &mut self,
        checkpoints: &[VoiceCheckpoint],
        library: &Arc<AudioLibrary>,
    ) -> Result<(), String> {
        let mut names = HashSet::new();
        let mut staged = Vec::with_capacity(checkpoints.len());
        for saved in checkpoints {
            if !names.insert(saved.emitter.name.as_str()) {
                return Err("duplicate checkpoint logical voice ID".into());
            }
            staged.push(LogicalVoice::from_checkpoint(saved, library)?);
        }
        let incoming_shots = checkpoints
            .iter()
            .filter(|saved| saved.one_shot.is_some())
            .count();
        let existing_shots = self
            .oneshots
            .iter()
            .filter(|shot| !names.contains(shot.emitter.name.as_str()))
            .count();
        if incoming_shots + existing_shots > MAX_ONESHOTS {
            return Err("checkpoint exceeds logical one-shot budget".into());
        }
        for saved in checkpoints {
            let name = &saved.emitter.name;
            if self.sources.contains_key(name) {
                let api = ffi::api().map_err(str::to_owned)?;
                if let Err(error) = self.remove_emitter_source(api, name) {
                    self.fail_voice(name, error.clone());
                    return Err(error);
                }
            }
        }
        self.library = Arc::clone(library);
        for (saved, voice) in checkpoints.iter().zip(staged) {
            let name = &saved.emitter.name;
            self.oneshots.retain(|shot| &shot.emitter.name != name);
            self.retained_voices.remove(name);
            if saved.retained {
                self.retained_voices.insert(name.clone());
            }
            if let Some(shot) = saved.one_shot {
                self.oneshots.push(ActiveOneShot {
                    key: saved.emitter.buffer.clone(),
                    emitter: saved.emitter.clone(),
                    group: shot.group,
                    audibility: shot.audibility,
                    seq: shot.sequence,
                });
                self.next_oneshot_seq = self.next_oneshot_seq.max(shot.sequence.saturating_add(1));
            }
            self.voice_policies.insert(name.clone(), saved.policy);
            self.voices.insert(name.clone(), voice);
        }
        Ok(())
    }

    /// Limits are independent: virtual voices do not reserve sources or PCM buffers.
    /// Lowering a budget retires unleased buffers on the next update; active leases
    /// remain valid and new allocations wait until the budget permits them.
    pub fn set_voice_limits(&mut self, max_physical_sources: usize, buffer_budget_bytes: usize) {
        self.max_physical_sources = max_physical_sources;
        self.buffer_budget_bytes = buffer_budget_bytes;
    }

    /// Logical voices (including currently virtualized ones); constant-time gauge.
    pub fn logical_voice_count(&self) -> usize {
        self.voices.len()
    }
    /// Allocated scene/one-shot backend sources. Does not include the editor preview slot.
    pub fn physical_source_count(&self) -> usize {
        self.sources.len()
    }
    pub fn voice_status(&self, name: &str) -> Option<VoiceStatus> {
        let voice = self.voices.get(name)?;
        Some(VoiceStatus {
            asset_key: voice.emitter.buffer.clone(),
            asset_revision: voice.revision,
            sample_cursor: voice.sample_cursor(),
            finished: voice.finished,
            source_allocated: self.sources.contains_key(name),
            physical: voice.physical.clone(),
        })
    }

    pub fn drain_voice_events(&mut self) -> impl Iterator<Item = VoiceEvent> + '_ {
        self.voice_events.drain(..)
    }

    /// Overflow is observable; current voice_status remains authoritative.
    pub fn dropped_voice_events(&self) -> u64 {
        self.dropped_voice_events
    }

    pub fn resident_buffer_bytes(&self) -> usize {
        self.buffer_residency
            .values()
            .map(|(bytes, _)| *bytes)
            .sum()
    }

    /// Release the entire backend while keeping logical playback clocks.
    /// Context destruction releases all physical leases, even after device loss.
    pub fn suspend_device(&mut self) {
        let names: Vec<_> = self.sources.keys().cloned().collect();
        self.device = None;
        self.sources.clear();
        self.buffers.clear();
        self.retired_buffers.clear();
        self.buffer_residency.clear();
        self.preview = None;
        self.fx = None;
        self.applied = None;
        for name in names {
            if let Some(voice) = self.voices.get_mut(&name) {
                voice.physical = PhysicalVoiceState::Virtual;
            }
            self.push_voice_event(VoiceEvent::SourceRemoved(name));
        }
    }

    /// Explicit owner-thread recovery; the next frame resumes selected voices
    /// from their logical cursor. No implicit retries open outputs every frame.
    pub fn reopen_device(&mut self, name: Option<&str>) -> Result<(), String> {
        self.suspend_device();
        let device = AudioDevice::open_named(name)?;
        self.fx = if device.supports_efx {
            FxSlots::create()
        } else {
            None
        };
        self.device = Some(device);
        Ok(())
    }

    fn push_voice_event(&mut self, event: VoiceEvent) {
        const MAX_VOICE_EVENTS: usize = 1024;
        if self.voice_events.len() == MAX_VOICE_EVENTS {
            self.voice_events.pop_front();
            self.dropped_voice_events = self.dropped_voice_events.saturating_add(1);
        }
        self.voice_events.push_back(event);
    }

    fn fail_voice(&mut self, name: &str, error: String) {
        if let Some(voice) = self.voices.get_mut(name) {
            voice.physical = PhysicalVoiceState::Failed(error.clone());
        }
        self.push_voice_event(VoiceEvent::BackendFailed {
            name: name.into(),
            error,
        });
    }

    /// Есть ли живое устройство (панель и смоук-тесты).
    pub fn is_available(&self) -> bool {
        self.device.is_some()
    }

    /// Сведения об устройстве для панели (None — звук недоступен).
    pub fn device(&self) -> Option<&AudioDevice> {
        self.device.as_ref()
    }

    /// Bind the latest World audio library before creating one-shot voices.
    /// A newly decoded asset would otherwise be absent from `self.library`
    /// until `update`, which runs after PlaySoundRequest dispatch in App.
    pub fn sync_library(&mut self, library: &Arc<AudioLibrary>) {
        if !Arc::ptr_eq(library, &self.library) {
            self.library = Arc::clone(library);
        }
    }

    /// Кадр: слушатель + общие параметры + эмиттеры. Главный поток, раз в
    /// кадр, после обновления камеры/мира.
    pub fn update(&mut self, frame: &AudioFrame) {
        let now = Instant::now();
        let delta = now.duration_since(self.last_update).as_secs_f64();
        self.last_update = now;
        self.update_with_delta(frame, delta);
    }

    /// Deterministic owner-thread clock, including headless/virtual playback.
    pub fn update_with_delta(&mut self, frame: &AudioFrame, delta_seconds: f64) {
        self.last_update = Instant::now();
        self.update_sequence = self.update_sequence.wrapping_add(1);
        // Библиотека мира поменялась (загрузка сцены, импорт) — подменяем;
        // буферы пересоздаются по поколению (buffer_for), а играющие
        // источники перепривязываются в sync_emitters (buffer_gen).
        self.sync_library(&frame.library);
        // Transient event voices use the same clocks, leases and allocation
        // ranking as scene emitters. No second source pool can exceed the cap.
        let retained: Vec<_> = self
            .retained_voices
            .iter()
            .filter(|name| {
                !frame.emitters.iter().any(|emitter| &emitter.name == *name)
                    && !self.oneshots.iter().any(|shot| &shot.emitter.name == *name)
            })
            .filter_map(|name| self.voices.get(name).map(|voice| voice.emitter.clone()))
            .collect();
        for emitter in &retained {
            self.voice_policies
                .entry(emitter.name.clone())
                .or_default()
                .allow_physical = false;
        }
        let combined_frame;
        let frame = if self.oneshots.is_empty() && retained.is_empty() {
            frame
        } else {
            combined_frame = AudioFrame {
                emitters: frame
                    .emitters
                    .iter()
                    .cloned()
                    .chain(self.oneshots.iter().map(|shot| shot.emitter.clone()))
                    .chain(retained)
                    .collect(),
                ..frame.clone()
            };
            &combined_frame
        };
        self.sync_logical_voices(frame, delta_seconds);
        if let Some(device) = &self.device {
            let connection = device.is_connected();
            if !matches!(connection, Ok(true)) {
                let error = connection
                    .err()
                    .unwrap_or_else(|| "audio device disconnected".into());
                self.suspend_device();
                let names: Vec<_> = self.voices.keys().cloned().collect();
                for name in names {
                    self.fail_voice(&name, error.clone());
                }
            }
        }
        if self.device.is_none() {
            self.retire_oneshots();
            return;
        }
        let api = match ffi::api() {
            Ok(api) => api,
            Err(_) => return,
        };
        unsafe {
            (api.alListenerf)(consts::AL_GAIN, frame.settings.master_gain);
            (api.alDopplerFactor)(frame.settings.doppler_factor);
            (api.alListener3f)(
                consts::AL_POSITION,
                frame.listener_pos.x,
                frame.listener_pos.y,
                frame.listener_pos.z,
            );
            let orient = [
                frame.listener_forward.x,
                frame.listener_forward.y,
                frame.listener_forward.z,
                frame.listener_up.x,
                frame.listener_up.y,
                frame.listener_up.z,
            ];
            (api.alListenerfv)(consts::AL_ORIENTATION, orient.as_ptr());
        }
        // Слоты переконфигурируются только при смене настроек (кадры без
        // правок не трогают эффекты вовсе).
        let settings = frame.settings.clone().clamped();
        if self.applied.as_ref() != Some(&settings) {
            self.apply_fx(api, &settings);
            self.applied = Some(settings);
        }
        self.retire_preview(api);
        self.sync_emitters(api, frame);
        self.retire_oneshots();
        self.collect_retired_buffers(api);
        self.make_buffer_room(api, 0);
    }

    fn sync_logical_voices(&mut self, frame: &AudioFrame, delta: f64) {
        let live: HashSet<_> = frame
            .emitters
            .iter()
            .map(|emitter| emitter.name.as_str())
            .collect();
        self.voices
            .retain(|name, _| live.contains(name.as_str()) || self.sources.contains_key(name));
        let delta = if delta.is_finite() {
            delta.max(0.0)
        } else {
            0.0
        };
        for emitter in &frame.emitters {
            let policy = self
                .voice_policies
                .get(&emitter.name)
                .copied()
                .unwrap_or_default();
            if let Some(voice) = self.voices.get_mut(&emitter.name) {
                if voice.emitter.spatial != emitter.spatial { voice.spatial_elapsed = f64::INFINITY; }
                voice.advance(delta, emitter, policy);
                if voice.emitter.buffer != emitter.buffer
                    || voice.revision != self.library.version()
                    || voice.emitter.trim != emitter.trim
                {
                    let mut replacement = LogicalVoice::new(emitter, &self.library);
                    if voice.emitter.buffer == emitter.buffer && voice.frequency > 0 {
                        // Preserve the absolute asset time across trim/reload, then
                        // express it relative to the new region at its new sample rate.
                        let time =
                            (voice.region_start as f64 + voice.cursor) / f64::from(voice.frequency);
                        replacement.cursor = (time * f64::from(replacement.frequency)
                            - replacement.region_start as f64)
                            .max(0.0);
                        replacement.advance(0.0, emitter, VoicePolicy::default());
                    }
                    *voice = replacement;
                } else {
                    voice.emitter.clone_from(emitter);
                }
                if self.sources.contains_key(&emitter.name) {
                    voice.waiting_seconds = 0.0;
                } else if !self.virtual_emitters.contains(&emitter.name)
                    && policy.allow_physical
                    && policy.playing
                    && !policy.paused
                    && !emitter.paused
                    && !voice.finished
                {
                    voice.waiting_seconds += delta;
                }
            } else {
                self.voices.insert(
                    emitter.name.clone(),
                    LogicalVoice::new(emitter, &self.library),
                );
            }
        }
    }

    fn attached_buffers(&self, api: &ffi::Api) -> Result<HashSet<ffi::ALuint>, String> {
        let mut attached = HashSet::new();
        for source in self
            .sources
            .values()
            .map(|s| s.al)
            .chain(self.preview.iter().map(|(_, src)| *src))
        {
            let mut buffer = 0;
            unsafe {
                (api.alGetError)();
                (api.alGetSourcei)(source, consts::AL_BUFFER, &mut buffer);
                let error = (api.alGetError)();
                if error != consts::AL_NO_ERROR {
                    return Err(format!("query buffer lease: {}", ffi::al_error_name(error)));
                }
            }
            if buffer != 0 {
                attached.insert(buffer as ffi::ALuint);
            }
        }
        Ok(attached)
    }

    fn collect_retired_buffers(&mut self, api: &ffi::Api) {
        if self.retired_buffers.is_empty() {
            return;
        }
        let Ok(attached) = self.attached_buffers(api) else {
            return;
        };
        self.retired_buffers.retain(|buffer| {
            if attached.contains(buffer) {
                return true;
            }
            let deleted = unsafe {
                (api.alGetError)();
                (api.alDeleteBuffers)(1, buffer);
                (api.alGetError)() == consts::AL_NO_ERROR
            };
            if deleted {
                self.buffer_residency.remove(buffer);
            }
            !deleted
        });
    }

    /// Only actual source bindings lease an AL buffer. Virtual logical clocks
    /// survive cache eviction; their decoded assets remain in the CPU library.
    fn make_buffer_room(&mut self, api: &ffi::Api, requested_bytes: usize) -> bool {
        if self.resident_buffer_bytes().saturating_add(requested_bytes) <= self.buffer_budget_bytes
        {
            return true;
        }
        let Ok(attached) = self.attached_buffers(api) else {
            return false;
        };
        let mut candidates: Vec<_> = self
            .buffer_residency
            .iter()
            .filter(|(buffer, _)| !attached.contains(buffer))
            .map(|(buffer, (_, used))| (*used, *buffer))
            .collect();
        candidates.sort_unstable();
        for (_, buffer) in candidates {
            unsafe {
                (api.alGetError)();
                (api.alDeleteBuffers)(1, &buffer);
                if (api.alGetError)() != consts::AL_NO_ERROR {
                    continue;
                }
            }
            self.buffer_residency.remove(&buffer);
            self.buffers.retain(|_, (_, cached)| *cached != buffer);
            self.retired_buffers.retain(|retired| *retired != buffer);
            if self.resident_buffer_bytes().saturating_add(requested_bytes)
                <= self.buffer_budget_bytes
            {
                return true;
            }
        }
        false
    }

    /// Превью Content Browser (11d): клик по тайлу — играть; повторный клик
    /// по тому же тайлу — стоп; другой тайл — перезапуск на нём.
    pub fn toggle_preview(&mut self, key: &str) {
        self.toggle_preview_impl(key, key, (0.0, 0.0));
    }

    /// Превью трим-региона (waveform-трим в теле ноды PlaySound): играет
    /// срезанный буфер; слот превью общий, метка — ключ+регион, чтобы
    /// повторный клик останавливал именно этот регион.
    pub fn toggle_preview_region(&mut self, key: &str, start: f32, end: f32) {
        let label = format!("{key}#{start:.3}~{end:.3}");
        self.toggle_preview_impl(&label, key, (start, end));
    }

    /// End editor audition without modifying authored emitters or a play voice.
    pub fn stop_preview(&mut self) {
        if self.preview.is_none() { return; }
        if let Ok(api) = ffi::api() { self.release_preview(api); }
    }

    fn release_preview(&mut self, api: &ffi::Api) -> Option<String> {
        let (label, src) = self.preview.take()?;
        unsafe {
            (api.alSourceStop)(src);
            (api.alSourcei)(src, consts::AL_BUFFER, 0);
            (api.alDeleteSources)(1, &src);
        }
        Some(label)
    }

    fn toggle_preview_impl(&mut self, label: &str, key: &str, trim: (f32, f32)) {
        if self.device.is_none() {
            return;
        }
        let Ok(api) = ffi::api() else { return };
        if self.release_preview(api).as_deref() == Some(label) {
            return;
        }
        if self.sources.len() >= self.max_physical_sources {
            return;
        }
        let Some(buf) = self.buffer_for_region(key, trim) else {
            return;
        };
        let mut src = 0u32;
        unsafe {
            (api.alGenSources)(1, &mut src);
            (api.alSourcei)(src, consts::AL_BUFFER, buf as ffi::ALint);
            (api.alSourcePlay)(src);
        }
        self.preview = Some((label.to_string(), src));
    }

    /// Окончавшее превью удаляется в очередном кадре.
    fn retire_preview(&mut self, api: &ffi::Api) {
        let Some((_, src)) = &self.preview else {
            return;
        };
        let mut state: ffi::ALint = 0;
        let error = unsafe {
            (api.alGetError)();
            (api.alGetSourcei)(*src, consts::AL_SOURCE_STATE, &mut state);
            (api.alGetError)()
        };
        if error != consts::AL_NO_ERROR {
            return;
        }
        if state == consts::AL_STOPPED || self.max_physical_sources == 0 {
            let error = unsafe {
                (api.alDeleteSources)(1, src);
                (api.alGetError)()
            };
            if error == consts::AL_NO_ERROR {
                self.preview = None;
            }
        }
    }

    /// Активные one-shot голоса группы (диагностика бюджета).
    pub fn active_oneshots(&self, group: OneShotGroup) -> usize {
        self.oneshots.iter().filter(|s| s.group == group).count()
    }

    /// Event voice in the shared logical/source pool. Starts on the next
    /// update, or advances virtually when no source/device is available.
    /// Трим — `(start, end)` секунды, `(0,0)` — целиком.
    /// Сигнатура и прежнее поведение сохранены; расширенные параметры —
    /// [`Self::play_oneshot_ex`].
    pub fn play_oneshot(
        &mut self,
        buffer_key: &str,
        pos: glam::Vec3,
        gain: f32,
        pitch: f32,
        trim: (f32, f32),
    ) {
        // Прежняя семантика: поведенческий one-shot без группового лимита,
        // дистанции — на дефолтах OpenAL, при общем переполнении — старейший.
        self.play_oneshot_ex(
            buffer_key,
            pos,
            gain,
            pitch,
            trim,
            OneShotOptions::default(),
        );
    }

    /// Расширенный one-shot: группа/лимит/дистанции/слышимость. При
    /// переполнении группы или общего потолка вытесняет запись по
    /// [`plan_oneshot_admission`] либо отбрасывает новый звук.
    pub fn play_oneshot_ex(
        &mut self,
        buffer_key: &str,
        pos: glam::Vec3,
        gain: f32,
        pitch: f32,
        trim: (f32, f32),
        options: OneShotOptions,
    ) {
        let victim = match plan_oneshot_admission(&self.oneshots, &options) {
            OneShotAdmission::Admit(victim) => victim,
            OneShotAdmission::Rejected => return,
        };
        if let Some(idx) = victim {
            if !self.evict_oneshot(idx) {
                return;
            }
        }
        let seq = self.next_oneshot_seq;
        self.next_oneshot_seq = self.next_oneshot_seq.wrapping_add(1);
        let name = format!("\0graphon_oneshot/{seq}");
        let mut emitter = EmitterFrame::neutral(name.clone(), buffer_key.into(), pos);
        emitter.gain = gain;
        emitter.pitch = pitch;
        emitter.trim = trim;
        emitter.looping = false;
        emitter.send_reverb = 0.0;
        emitter.reference_distance = options.reference_distance.unwrap_or(1.0);
        emitter.max_distance = options.max_distance.unwrap_or(f32::MAX);
        let voice = LogicalVoice::new(&emitter, &self.library);
        if voice.finished {
            return;
        }
        self.voices.insert(name.clone(), voice);
        self.set_voice_policy(
            &name,
            VoicePolicy {
                priority: options.audibility,
                ..Default::default()
            },
        );
        self.oneshots.push(ActiveOneShot {
            key: buffer_key.to_string(),
            emitter,
            group: options.group,
            audibility: options.audibility,
            seq,
        });
    }

    /// Вытеснение одной записи из `oneshots`: Footstep — swap_remove (порядок
    /// не важен, возраст хранится в seq), Behavior — remove, как раньше.
    fn evict_oneshot(&mut self, index: usize) -> bool {
        let name = self.oneshots[index].emitter.name.clone();
        if self.sources.contains_key(&name) {
            let Ok(api) = ffi::api() else {
                return false;
            };
            if let Err(error) = self.remove_emitter_source(api, &name) {
                self.fail_voice(&name, error);
                return false;
            }
        }
        let entry = if self.oneshots[index].group == OneShotGroup::Footstep {
            self.oneshots.swap_remove(index)
        } else {
            self.oneshots.remove(index)
        };
        self.voices.remove(&entry.emitter.name);
        self.voice_policies.remove(&entry.emitter.name);
        true
    }

    /// Completed logical one-shots retire even when they never had a source.
    fn retire_oneshots(&mut self) {
        for index in (0..self.oneshots.len()).rev() {
            let name = &self.oneshots[index].emitter.name;
            if self.voices.get(name).is_some_and(|voice| voice.finished) {
                self.evict_oneshot(index);
            }
        }
    }

    /// Применение настроек к эффект-слотам (реверб-пресет + wet, эхо).
    fn apply_fx(&mut self, api: &ffi::Api, s: &AudioSettings) {
        let (Some(fx), Some(efx)) = (self.fx.as_ref(), ffi::efx()) else {
            return;
        };
        unsafe {
            match s.reverb_preset.params() {
                Some(p) if s.reverb_wet > 0.0 => {
                    (efx.alEffecti)(
                        fx.reverb_effect,
                        consts::AL_EFFECT_TYPE,
                        consts::AL_EFFECT_REVERB,
                    );
                    let ReverbParams {
                        density,
                        diffusion,
                        gain,
                        gain_hf,
                        decay_time,
                        decay_hf_ratio,
                        reflections_gain,
                        reflections_delay,
                        late_gain,
                        late_delay,
                        air_absorption_hf,
                        room_rolloff,
                    } = p;
                    (efx.alEffectf)(fx.reverb_effect, consts::AL_REVERB_DENSITY, density);
                    (efx.alEffectf)(fx.reverb_effect, consts::AL_REVERB_DIFFUSION, diffusion);
                    (efx.alEffectf)(fx.reverb_effect, consts::AL_REVERB_GAIN, gain);
                    (efx.alEffectf)(fx.reverb_effect, consts::AL_REVERB_GAINHF, gain_hf);
                    (efx.alEffectf)(fx.reverb_effect, consts::AL_REVERB_DECAY_TIME, decay_time);
                    (efx.alEffectf)(
                        fx.reverb_effect,
                        consts::AL_REVERB_DECAY_HFRATIO,
                        decay_hf_ratio,
                    );
                    (efx.alEffectf)(
                        fx.reverb_effect,
                        consts::AL_REVERB_REFLECTIONS_GAIN,
                        reflections_gain,
                    );
                    (efx.alEffectf)(
                        fx.reverb_effect,
                        consts::AL_REVERB_REFLECTIONS_DELAY,
                        reflections_delay,
                    );
                    (efx.alEffectf)(
                        fx.reverb_effect,
                        consts::AL_REVERB_LATE_REVERB_GAIN,
                        late_gain,
                    );
                    (efx.alEffectf)(
                        fx.reverb_effect,
                        consts::AL_REVERB_LATE_REVERB_DELAY,
                        late_delay,
                    );
                    (efx.alEffectf)(
                        fx.reverb_effect,
                        consts::AL_REVERB_AIR_ABSORPTION_GAINHF,
                        air_absorption_hf,
                    );
                    (efx.alEffectf)(
                        fx.reverb_effect,
                        consts::AL_REVERB_ROOM_ROLLOFF_FACTOR,
                        room_rolloff,
                    );
                    (efx.alAuxiliaryEffectSlotf)(
                        fx.reverb_slot,
                        consts::AL_EFFECTSLOT_GAIN,
                        s.reverb_wet,
                    );
                    (efx.alAuxiliaryEffectSloti)(
                        fx.reverb_slot,
                        consts::AL_EFFECTSLOT_EFFECT,
                        fx.reverb_effect as i32,
                    );
                }
                _ => {
                    // Preset Off или нулевая мокрость — слот без эффекта.
                    (efx.alAuxiliaryEffectSloti)(
                        fx.reverb_slot,
                        consts::AL_EFFECTSLOT_EFFECT,
                        consts::AL_EFFECTSLOT_NULL,
                    );
                }
            }
            if s.echo_wet > 0.0 {
                (efx.alEffecti)(
                    fx.echo_effect,
                    consts::AL_EFFECT_TYPE,
                    consts::AL_EFFECT_ECHO,
                );
                (efx.alEffectf)(fx.echo_effect, consts::AL_ECHO_DELAY, s.echo.delay);
                (efx.alEffectf)(fx.echo_effect, consts::AL_ECHO_LRDELAY, s.echo.lr_delay);
                (efx.alEffectf)(fx.echo_effect, consts::AL_ECHO_DAMPING, s.echo.damping);
                (efx.alEffectf)(fx.echo_effect, consts::AL_ECHO_FEEDBACK, s.echo.feedback);
                (efx.alEffectf)(fx.echo_effect, consts::AL_ECHO_SPREAD, s.echo.spread);
                (efx.alAuxiliaryEffectSlotf)(fx.echo_slot, consts::AL_EFFECTSLOT_GAIN, s.echo_wet);
                (efx.alAuxiliaryEffectSloti)(
                    fx.echo_slot,
                    consts::AL_EFFECTSLOT_EFFECT,
                    fx.echo_effect as i32,
                );
            } else {
                (efx.alAuxiliaryEffectSloti)(
                    fx.echo_slot,
                    consts::AL_EFFECTSLOT_EFFECT,
                    consts::AL_EFFECTSLOT_NULL,
                );
            }
            let err = (api.alGetError)();
            if err != consts::AL_NO_ERROR {
                log::warn!("аудио: применение эффектов: {}", ffi::al_error_name(err));
            }
        }
    }

    /// Приведение AL-источников к эмиттерам кадра: создание/удаление/параметры
    /// + сенды в эффект-слоты и прямой фильтр окклюзии.
    fn create_emitter_source(&mut self, api: &ffi::Api, e: &EmitterFrame) -> Result<(), String> {
        if self.sources.contains_key(&e.name) {
            return Err("emitter source already exists".into());
        }
        if self.sources.len() + usize::from(self.preview.is_some()) >= self.max_physical_sources {
            return Err("physical source budget exhausted".into());
        }
        let buf = self
            .buffer_for_source(&e.buffer, e.trim, e.spatialize_stereo)
            .ok_or("missing emitter buffer")?;
        let cursor = self
            .voices
            .get(&e.name)
            .map_or(0, |voice| voice.sample_cursor());
        let mut src = 0;
        unsafe {
            (api.alGetError)();
            (api.alGenSources)(1, &mut src);
            let error = (api.alGetError)();
            if src == 0 || error != consts::AL_NO_ERROR {
                self.discard_failed_source(api, e, src);
                return Err(format!("allocate emitter: {}", ffi::al_error_name(error)));
            }
            (api.alSourcei)(src, consts::AL_BUFFER, buf as ffi::ALint);
            (api.alSourcef)(src, consts::AL_GAIN, e.gain.max(0.0));
            (api.alSourcef)(src, consts::AL_PITCH, e.pitch.max(0.01));
            apply_source_space(api, src, e);
            (api.alSourcei)(src, consts::AL_LOOPING, e.looping as ffi::ALint);
            (api.alSourcef)(
                src,
                consts::AL_REFERENCE_DISTANCE,
                e.reference_distance.max(0.0),
            );
            (api.alSourcef)(src, consts::AL_MAX_DISTANCE, e.max_distance.max(0.0));
            (api.alSourcei)(
                src,
                consts::AL_SAMPLE_OFFSET,
                cursor.min(i32::MAX as u64) as i32,
            );
            (api.alSourcePlay)(src);
            let mut state = 0;
            (api.alGetSourcei)(src, consts::AL_SOURCE_STATE, &mut state);
            let error = (api.alGetError)();
            if error != consts::AL_NO_ERROR || state != consts::AL_PLAYING {
                self.discard_failed_source(api, e, src);
                return Err(format!("start emitter: {}", ffi::al_error_name(error)));
            }
        }
        self.sources.insert(
            e.name.clone(),
            SourceState::new(src, e, self.library.version()),
        );
        if let Some(voice) = self.voices.get_mut(&e.name) {
            voice.physical = PhysicalVoiceState::Playing;
            voice.waiting_seconds = 0.0;
            voice.spatial_elapsed = f64::INFINITY;
            voice.occlusion_elapsed = f64::INFINITY;
        }
        self.push_voice_event(VoiceEvent::SourceAllocated(e.name.clone()));
        Ok(())
    }

    fn discard_failed_source(
        &mut self,
        api: &ffi::Api,
        emitter: &EmitterFrame,
        source: ffi::ALuint,
    ) {
        if source == 0 {
            return;
        }
        unsafe {
            (api.alGetError)();
            (api.alDeleteSources)(1, &source);
            if (api.alGetError)() != consts::AL_NO_ERROR {
                // Failed rollback still consumes a source and pins its buffer.
                self.sources.insert(
                    emitter.name.clone(),
                    SourceState::new(source, emitter, self.library.version()),
                );
            }
        }
    }

    fn remove_emitter_source(&mut self, api: &ffi::Api, name: &str) -> Result<(), String> {
        let Some(st) = self.sources.get(name) else {
            return Ok(());
        };
        // OpenAL deletes a playing source and releases its buffer reference.
        // Do not remove bookkeeping until the actual deletion succeeds.
        unsafe {
            (api.alGetError)();
            let mut cursor = 0;
            let mut state = 0;
            (api.alGetSourcei)(st.al, consts::AL_SAMPLE_OFFSET, &mut cursor);
            (api.alGetSourcei)(st.al, consts::AL_SOURCE_STATE, &mut state);
            let error = (api.alGetError)();
            if error != consts::AL_NO_ERROR {
                return Err(format!(
                    "capture emitter cursor: {}",
                    ffi::al_error_name(error)
                ));
            }
            if let Some(voice) = self.voices.get_mut(name).filter(|voice| {
                voice.emitter.buffer == st.buffer_key
                    && voice.revision == st.buffer_gen
                    && voice.emitter.trim == st.trim
            }) {
                if state == consts::AL_PLAYING && !voice.finished {
                    voice.cursor = f64::from(cursor.max(0));
                }
            }
            (api.alDeleteSources)(1, &st.al);
            let error = (api.alGetError)();
            if error != consts::AL_NO_ERROR {
                return Err(format!("delete emitter: {}", ffi::al_error_name(error)));
            }
        }
        let st = self.sources.remove(name).expect("deleted emitter source");
        if let Some(voice) = self.voices.get_mut(name) {
            voice.physical = PhysicalVoiceState::Virtual;
        }
        self.push_voice_event(VoiceEvent::SourceRemoved(name.into()));
        if let Some(efx) = ffi::efx() {
            unsafe {
                for f in [st.reverb_filter, st.echo_filter, st.direct_filter]
                    .into_iter()
                    .flatten()
                {
                    (efx.alDeleteFilters)(1, &f);
                }
            }
        }
        Ok(())
    }

    /// Check the real OpenAL source, not just the presence of a frame record.
    pub fn emitter_playing(&self, name: &str) -> Result<bool, String> {
        if self.device.is_none() {
            return Err("audio device unavailable".into());
        }
        let api = ffi::api().map_err(|e| e.to_string())?;
        let Some(source) = self.sources.get(name) else {
            return Ok(false);
        };
        let mut state = 0;
        unsafe {
            (api.alGetError)();
            (api.alGetSourcei)(source.al, consts::AL_SOURCE_STATE, &mut state);
            let error = (api.alGetError)();
            if error != consts::AL_NO_ERROR {
                return Err(format!("query emitter: {}", ffi::al_error_name(error)));
            }
        }
        Ok(state == consts::AL_PLAYING)
    }

    /// Owner-thread creation for an independent looping representation.
    /// The normal next AudioFrame applies EFX sends and listener settings.
    pub fn attach_loop_emitter(
        &mut self,
        e: &EmitterFrame,
        library: &Arc<AudioLibrary>,
    ) -> Result<(), String> {
        if self.device.is_none() {
            return Err("audio device unavailable".into());
        }
        if !e.looping {
            return Err("only loop emitters can be attached".into());
        }
        let api = ffi::api().map_err(|e| e.to_string())?;
        self.library = Arc::clone(library);
        self.voices
            .entry(e.name.clone())
            .or_insert_with(|| LogicalVoice::new(e, library));
        self.create_emitter_source(api, e)?;
        match self.emitter_playing(&e.name) {
            Ok(true) => Ok(()),
            result => {
                self.remove_emitter_source(api, &e.name)?;
                Err(result
                    .err()
                    .unwrap_or_else(|| "loop source did not start".into()))
            }
        }
    }

    /// Synchronously retire an independent emitter; absence is idempotent.
    pub fn detach_emitter(&mut self, name: &str) -> Result<(), String> {
        if self.device.is_none() {
            return Err("audio device unavailable".into());
        }
        let api = ffi::api().map_err(|e| e.to_string())?;
        self.remove_emitter_source(api, name)
    }

    fn sync_emitters(&mut self, api: &ffi::Api, frame: &AudioFrame) {
        let efx = ffi::efx();
        // Пропавшие эмиттеры — остановить и удалить источники (+ фильтры).
        let capacity = self
            .max_physical_sources
            .saturating_sub(usize::from(self.preview.is_some()));
        let selected = select_voices(
            &frame.emitters,
            &self.voices,
            &self.voice_policies,
            &self.virtual_emitters,
            frame.listener_pos,
            capacity,
        );
        let live: HashSet<&str> = selected.iter().map(String::as_str).collect();
        let dead: Vec<String> = self
            .sources
            .keys()
            .filter(|name| !live.contains(name.as_str()))
            .cloned()
            .collect();
        for name in dead {
            if let Err(error) = self.remove_emitter_source(api, &name) {
                self.fail_voice(&name, error);
            }
        }
        // Живые и новые. Буфер перепривязывается при смене ключа ИЛИ
        // поколения библиотеки: тёзка из другой сцены (имя то же, файл
        // другой) и пере-импорт под тем же именем обязаны подменить PCM
        // у живого источника — раньше буфер цеплялся один раз при создании
        // и старая сцена звучала вечно (аудит смены сцен №5).
        let version = self.library.version();
        for e in &frame.emitters {
            if !live.contains(e.name.as_str()) {
                continue;
            }
            let stale = self.sources.get(&e.name).is_some_and(|st| {
                st.buffer_key != e.buffer || st.buffer_gen != version || st.trim != e.trim
                    || st.spatialize_stereo != e.spatialize_stereo
            });
            if stale {
                if let Err(error) = self.remove_emitter_source(api, &e.name) {
                    self.fail_voice(&e.name, error);
                    continue;
                }
            }
            if !self.sources.contains_key(&e.name) {
                if let Err(error) = self.create_emitter_source(api, e) {
                    self.fail_voice(&e.name, error);
                    continue;
                }
            }
            match self.emitter_playing(&e.name) {
                Ok(true) => {
                    self.voices
                        .get_mut(&e.name)
                        .expect("logical voice")
                        .physical = PhysicalVoiceState::Playing
                }
                Ok(false) if !e.looping => {
                    let voice = self.voices.get_mut(&e.name).expect("logical voice");
                    voice.finished = true;
                    voice.cursor = voice.length as f64;
                    if let Err(error) = self.remove_emitter_source(api, &e.name) {
                        self.fail_voice(&e.name, error);
                    }
                    continue;
                }
                result => {
                    self.fail_voice(
                        &e.name,
                        result
                            .err()
                            .unwrap_or_else(|| "physical source is not playing".into()),
                    );
                    if let Err(error) = self.remove_emitter_source(api, &e.name) {
                        self.fail_voice(&e.name, error);
                    }
                    continue;
                }
            }
            let policy = self
                .voice_policies
                .get(&e.name)
                .copied()
                .unwrap_or_default();
            let voice = self.voices.get_mut(&e.name).expect("logical voice");
            let spatial_due = voice.spatial_due(e, policy, frame.listener_pos);
            let occlusion_interval = if policy.occlusion_interval_seconds > 0.0 {
                policy.occlusion_interval_seconds
            } else {
                0.1
            };
            let occlusion_due = voice.occlusion_elapsed >= occlusion_interval;
            if spatial_due {
                voice.spatial_elapsed = 0.0;
            }
            if occlusion_due {
                voice.occlusion_elapsed = 0.0;
            }
            let st = self
                .sources
                .get_mut(&e.name)
                .expect("источник только что создан");
            unsafe {
                (api.alGetError)();
                (api.alSourcef)(st.al, consts::AL_GAIN, e.gain.max(0.0));
                (api.alSourcef)(st.al, consts::AL_PITCH, e.pitch.max(0.01));
                if spatial_due {
                    apply_source_space(api, st.al, e);
                }
                (api.alSourcei)(st.al, consts::AL_LOOPING, e.looping as ffi::ALint);
                (api.alSourcef)(
                    st.al,
                    consts::AL_REFERENCE_DISTANCE,
                    e.reference_distance.max(0.0),
                );
                (api.alSourcef)(st.al, consts::AL_MAX_DISTANCE, e.max_distance.max(0.0));
                let error = (api.alGetError)();
                if error != consts::AL_NO_ERROR {
                    self.fail_voice(
                        &e.name,
                        format!("update emitter: {}", ffi::al_error_name(error)),
                    );
                    continue;
                }
            }
            if !occlusion_due {
                continue;
            }
            let st = self.sources.get_mut(&e.name).expect("physical voice");
            // Сенды и окклюзия — только там, где есть EFX (иначе заглушки).
            let (Some(fx), Some(efx)) = (self.fx.as_ref(), efx) else {
                continue;
            };
            unsafe {
                (api.alGetError)();
                // Реверб-сенд: слот #0, громкость = LOWPASS_GAIN фильтра.
                if e.send_reverb > 0.001 && frame.settings.reverb_wet > 0.001 {
                    let f = ensure_filter(&mut st.reverb_filter, efx);
                    set_lowpass(efx, f, e.send_reverb, 1.0);
                    (api.alSource3i)(
                        st.al,
                        consts::AL_AUXILIARY_SEND_FILTER,
                        fx.reverb_slot as i32,
                        0,
                        f as i32,
                    );
                } else {
                    (api.alSource3i)(
                        st.al,
                        consts::AL_AUXILIARY_SEND_FILTER,
                        consts::AL_EFFECTSLOT_NULL,
                        0,
                        0,
                    );
                }
                // Эхо-сенд: слот #1 (сенды независимы — их до 4 на источник).
                if e.send_echo > 0.001 && frame.settings.echo_wet > 0.001 {
                    let f = ensure_filter(&mut st.echo_filter, efx);
                    set_lowpass(efx, f, e.send_echo, 1.0);
                    (api.alSource3i)(
                        st.al,
                        consts::AL_AUXILIARY_SEND_FILTER,
                        fx.echo_slot as i32,
                        1,
                        f as i32,
                    );
                } else {
                    (api.alSource3i)(
                        st.al,
                        consts::AL_AUXILIARY_SEND_FILTER,
                        consts::AL_EFFECTSLOT_NULL,
                        1,
                        0,
                    );
                }
                // Прямой канал: окклюзия глушит lowpass (gain вниз + мутнеет).
                if e.occlusion > 0.001 {
                    let f = ensure_filter(&mut st.direct_filter, efx);
                    set_lowpass(efx, f, 1.0 - 0.4 * e.occlusion, 1.0 - 0.9 * e.occlusion);
                    (api.alSourcei)(st.al, consts::AL_DIRECT_FILTER, f as i32);
                } else {
                    (api.alSourcei)(st.al, consts::AL_DIRECT_FILTER, consts::AL_FILTER_NULL);
                }
                let error = (api.alGetError)();
                if error != consts::AL_NO_ERROR {
                    self.fail_voice(
                        &e.name,
                        format!("update emitter effects: {}", ffi::al_error_name(error)),
                    );
                }
            }
        }
        let live: HashSet<_> = frame
            .emitters
            .iter()
            .map(|emitter| emitter.name.as_str())
            .collect();
        self.voices
            .retain(|name, _| live.contains(name.as_str()) || self.sources.contains_key(name));
        // Смена поколения библиотеки — записи прежней больше не нужны:
        // играющим источникам буфер отвязал ребайнд, запись с тем же ключом
        // пересоздаст buffer_for. Вычищаем сразу (раньше висели до Drop).
        if version != self.swept_gen {
            let dead: Vec<ffi::ALuint> = self
                .buffers
                .values()
                .filter(|(gen, _)| *gen != version)
                .map(|(_, buf)| *buf)
                .collect();
            self.retired_buffers.extend(dead);
            self.buffers.retain(|_, (gen, _)| *gen == version);
            self.swept_gen = version;
        }
    }

    /// AL-буфер по ключу ассета: кэш с инвалидацией по поколению библиотеки.
    /// Стерео грузится, но не позиционируется (ограничение OpenAL) — warn.
    /// `trim != (0,0)` — буфер строится из среза PCM (трим-регион), кэш
    /// отдельный, ключ с суффиксом региона; `(0,0)` — прежний голый ключ.
    fn buffer_for_region(&mut self, key: &str, trim: (f32, f32)) -> Option<ffi::ALuint> {
        self.buffer_for_source(key, trim, false)
    }

    fn buffer_for_source(&mut self, key: &str, trim: (f32, f32), spatialize_stereo: bool) -> Option<ffi::ALuint> {
        let api = ffi::api().ok()?;
        let version = self.library.version();
        let Some(index) = self.library.id_of(key) else {
            if self.missing_warned.insert(key.to_string()) {
                log::warn!("аудио: буфер «{key}» не найден в библиотеке");
            }
            return None;
        };
        let asset = self.library.asset(index);
        let (start, end) = crate::buffer::region_frames(asset, trim.0, trim.1);
        let downmix = spatialize_stereo && asset.channels == 2;
        let cache_key = if downmix {
            format!("\0mono:{key}#{start}~{end}")
        } else if trim == (0.0, 0.0) {
            key.to_string()
        } else {
            format!("{key}#{start}~{end}")
        };
        if let Some(&(gen, buf)) = self.buffers.get(&cache_key) {
            if gen == version {
                if let Some((_, used)) = self.buffer_residency.get_mut(&buf) {
                    *used = self.update_sequence;
                }
                return Some(buf);
            }
        }
        if asset.channels > 2 {
            log::warn!(
                "аудио: «{key}» — {} каналов не поддерживается",
                asset.channels
            );
            return None;
        }
        if asset.channels >= 2 && !downmix {
            log::debug!("аудио: «{key}» стерео — без 3D-позиционирования (OpenAL: только mono)");
        }
        let float32 = self.device.as_ref().is_some_and(|d| d.supports_float32);
        if start >= end || asset.freq == 0 {
            return None;
        }
        let ch = asset.channels.max(1) as usize;
        let samples = &asset.samples[start * ch..end * ch];
        let (format, bytes) = encode_source_pcm(samples, asset.channels, float32, downmix);
        let frequency = asset.freq;
        if !self.make_buffer_room(api, bytes.len()) {
            return None;
        }
        let mut buf = 0u32;
        unsafe {
            (api.alGetError)();
            (api.alGenBuffers)(1, &mut buf);
            (api.alBufferData)(
                buf,
                format,
                bytes.as_ptr().cast(),
                bytes.len() as ffi::ALsizei,
                frequency as ffi::ALsizei,
            );
            let err = (api.alGetError)();
            if err != consts::AL_NO_ERROR {
                log::warn!("аудио: alBufferData «{key}»: {}", ffi::al_error_name(err));
                if buf != 0 {
                    (api.alDeleteBuffers)(1, &buf);
                    if (api.alGetError)() != consts::AL_NO_ERROR {
                        self.buffer_residency
                            .insert(buf, (bytes.len(), self.update_sequence));
                        self.retired_buffers.push(buf);
                    }
                }
                return None;
            }
        }
        self.buffer_residency
            .insert(buf, (bytes.len(), self.update_sequence));
        // Старый буфер того же имени (пере-импорт): буфер, играющий живым
        // источником, AL не удалит (вернёт ошибку) — штатная задержка.
        if let Some((_, old)) = self.buffers.insert(cache_key, (version, buf)) {
            self.retired_buffers.push(old);
        }
        Some(buf)
    }
}

/// Фильтр сенда создаётся лениво и живёт до смерти источника.
unsafe fn ensure_filter(slot: &mut Option<ffi::ALuint>, efx: &ffi::EfxApi) -> ffi::ALuint {
    if let Some(f) = *slot {
        return f;
    }
    let mut f = 0;
    (efx.alGenFilters)(1, &mut f);
    (efx.alFilteri)(f, consts::AL_FILTER_TYPE, consts::AL_FILTER_LOWPASS);
    *slot = Some(f);
    f
}

/// Lowpass-фильтр как регулятор громкости/тембра: GAINHF < 1 — «глухо».
unsafe fn set_lowpass(efx: &ffi::EfxApi, f: ffi::ALuint, gain: f32, gain_hf: f32) {
    (efx.alFilterf)(f, consts::AL_LOWPASS_GAIN, gain.clamp(0.0, 1.0));
    (efx.alFilterf)(f, consts::AL_LOWPASS_GAINHF, gain_hf.clamp(0.0, 1.0));
}

impl FxSlots {
    /// Слоты + эффекты; любая ошибка — None (подсистема живёт без эффектов).
    fn create() -> Option<Self> {
        let api = ffi::api().ok()?;
        let efx = ffi::efx()?;
        let mut fx = Self {
            reverb_slot: 0,
            reverb_effect: 0,
            echo_slot: 0,
            echo_effect: 0,
        };
        unsafe {
            (efx.alGenAuxiliaryEffectSlots)(1, &mut fx.reverb_slot);
            (efx.alGenEffects)(1, &mut fx.reverb_effect);
            (efx.alGenAuxiliaryEffectSlots)(1, &mut fx.echo_slot);
            (efx.alGenEffects)(1, &mut fx.echo_effect);
            let err = (api.alGetError)();
            if err != consts::AL_NO_ERROR || fx.reverb_slot == 0 || fx.echo_slot == 0 {
                log::warn!("аудио: создание EFX-объектов: {}", ffi::al_error_name(err));
                return None;
            }
        }
        Some(fx)
    }
}

impl Drop for AudioSystem {
    fn drop(&mut self) {
        // Drop::drop вызывается ДО дропа полей — контекст ещё жив, чистим
        // AL-объекты здесь. Нет устройства — чистить нечего.
        if self.device.is_none() {
            return;
        }
        let Ok(api) = ffi::api() else { return };
        let efx = ffi::efx();
        for st in self.sources.values() {
            unsafe {
                (api.alSourceStop)(st.al);
                (api.alSourcei)(st.al, consts::AL_BUFFER, 0);
                (api.alDeleteSources)(1, &st.al);
                if let Some(efx) = efx {
                    for f in [st.reverb_filter, st.echo_filter, st.direct_filter]
                        .into_iter()
                        .flatten()
                    {
                        (efx.alDeleteFilters)(1, &f);
                    }
                }
            }
        }
        self.sources.clear();
        self.oneshots.clear();
        if let Some((_, src)) = self.preview.take() {
            unsafe {
                (api.alSourceStop)(src);
                (api.alSourcei)(src, consts::AL_BUFFER, 0);
                (api.alDeleteSources)(1, &src);
            }
        }
        for (_, (_, buf)) in self.buffers.drain() {
            unsafe {
                (api.alDeleteBuffers)(1, &buf);
            }
        }
        for buf in self.retired_buffers.drain(..) {
            unsafe {
                (api.alDeleteBuffers)(1, &buf);
            }
        }
        if let (Some(fx), Some(efx)) = (self.fx.as_ref(), efx) {
            unsafe {
                (efx.alAuxiliaryEffectSloti)(
                    fx.reverb_slot,
                    consts::AL_EFFECTSLOT_EFFECT,
                    consts::AL_EFFECTSLOT_NULL,
                );
                (efx.alAuxiliaryEffectSloti)(
                    fx.echo_slot,
                    consts::AL_EFFECTSLOT_EFFECT,
                    consts::AL_EFFECTSLOT_NULL,
                );
                (efx.alDeleteEffects)(1, &fx.reverb_effect);
                (efx.alDeleteEffects)(1, &fx.echo_effect);
                (efx.alDeleteAuxiliaryEffectSlots)(1, &fx.reverb_slot);
                (efx.alDeleteAuxiliaryEffectSlots)(1, &fx.echo_slot);
            }
        }
        self.fx = None;
    }
}

impl Default for AudioSystem {
    fn default() -> Self {
        Self::new()
    }
}

/// Сэмплы → байты для alBufferData: float32 напрямую (AL_EXT_float32), иначе
/// конверсия в 16-бит PCM — старые реализации (не OpenAL Soft) float не умеют.
/// `samples` — interleaved-срез (трим-регион или целый файл), каналы — из ассета.
fn encode_source_pcm(samples: &[f32], channels: u32, float32: bool, downmix: bool) -> (i32, Vec<u8>) {
    if channels == 2 && downmix {
        let mono: Vec<f32> = samples.chunks_exact(2).map(|lr| 0.5 * lr[0] + 0.5 * lr[1]).collect();
        encode_pcm(&mono, 1, float32)
    } else {
        encode_pcm(samples, channels, float32)
    }
}

fn encode_pcm(samples: &[f32], channels: u32, float32: bool) -> (i32, Vec<u8>) {
    let stereo = channels >= 2;
    let mut bytes = Vec::with_capacity(samples.len() * if float32 { 4 } else { 2 });
    if float32 {
        for s in samples {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        (
            if stereo {
                consts::AL_FORMAT_STEREO_FLOAT32
            } else {
                consts::AL_FORMAT_MONO_FLOAT32
            },
            bytes,
        )
    } else {
        for s in samples {
            let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        (
            if stereo {
                consts::AL_FORMAT_STEREO16
            } else {
                consts::AL_FORMAT_MONO16
            },
            bytes,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        encode_pcm, encode_source_pcm, plan_oneshot_admission, ActiveOneShot, AudioFrame, AudioSettings, AudioSystem,
        EmitterFrame, OneShotAdmission, OneShotGroup, OneShotOptions, MAX_ONESHOTS,
    };
    use glam::{vec3, Vec3};
    use crate::ffi::consts;

    use crate::buffer::AudioAsset;
    use crate::effects::{EchoParams, ReverbPreset};

    /// Конверсия в байты: float32 — нативный little-endian; i16 — с клампом.
    #[test]
    fn audio_source_spatial_stereo_mix_does_not_mutate_original() {
        let stereo = [1.0, -0.5, 0.2, 0.8];
        let (format, mono) = encode_source_pcm(&stereo, 2, true, true);
        assert_eq!(format, consts::AL_FORMAT_MONO_FLOAT32);
        let samples: Vec<_> = mono.chunks_exact(4).map(|v| f32::from_ne_bytes(v.try_into().unwrap())).collect();
        assert_eq!(samples, [0.25, 0.5]);
        let (format, original) = encode_source_pcm(&stereo, 2, true, false);
        assert_eq!(format, consts::AL_FORMAT_STEREO_FLOAT32);
        assert_eq!(original.len(), 16);
        assert_eq!(stereo, [1.0, -0.5, 0.2, 0.8]);
    }

    #[test]
    #[ignore = "run with ALSOFT_DRIVERS=null using the bundled OpenAL Soft backend"]
    fn audio_source_scene_transition_releases_audition_but_not_authored_voice() {
        assert_eq!(std::env::var("ALSOFT_DRIVERS").as_deref(), Ok("null"));
        let mut sys = AudioSystem::new();
        assert!(sys.device().is_some(), "OpenAL Soft null endpoint unavailable");
        let mut frame = AudioFrame {
            library: std::sync::Arc::new(crate::tone::procedural_library()),
            ..Default::default()
        };
        frame.settings.master_gain = 0.0;
        let mut authored = EmitterFrame::neutral("scene:source".into(), "procedural:ping".into(), Vec3::ZERO);
        authored.looping = true;
        frame.emitters.push(authored);
        sys.update_with_delta(&frame, 0.0);
        sys.toggle_preview("procedural:ping");
        assert!(sys.preview.is_some());
        // The editor calls this on scene / Play transition. It must not
        // implicitly toggle an absent preview on, nor stop a matching clip's voice.
        sys.stop_preview();
        sys.stop_preview();
        assert!(sys.preview.is_none());
        assert_eq!(sys.emitter_playing("scene:source"), Ok(true));
    }

    #[test]
    fn audio_source_pause_freezes_cursor_and_remove_releases_voice() {
        let mut sys = AudioSystem::from_device(None);
        let mut frame = AudioFrame {
            library: std::sync::Arc::new(crate::tone::procedural_library()),
            ..Default::default()
        };
        let mut e = EmitterFrame::neutral("scene:aa:7".into(), "procedural:ping".into(), Vec3::ZERO);
        e.paused = true;
        frame.emitters.push(e);
        sys.update_with_delta(&frame, 0.0);
        sys.update_with_delta(&frame, 0.1);
        assert_eq!(sys.voice_status("scene:aa:7").unwrap().sample_cursor, 0);
        frame.emitters[0].paused = false;
        sys.update_with_delta(&frame, 0.05);
        assert!(sys.voice_status("scene:aa:7").unwrap().sample_cursor > 0);
        frame.emitters.clear();
        sys.update_with_delta(&frame, 0.0);
        assert!(sys.voice_status("scene:aa:7").is_none());
    }

    #[test]
    fn encode_pcm_float_and_i16() {
        let mono = AudioAsset {
            name: "т".into(),
            samples: vec![0.0, 0.5, -2.0, 1.0],
            freq: 8000,
            channels: 1,
        };
        let (fmt, bytes) = encode_pcm(&mono.samples, mono.channels, true);
        assert_eq!(fmt, crate::ffi::consts::AL_FORMAT_MONO_FLOAT32);
        assert_eq!(bytes.len(), 16);
        assert_eq!(&bytes[4..8], &0.5f32.to_le_bytes());

        let (fmt, bytes) = encode_pcm(&mono.samples, mono.channels, false);
        assert_eq!(fmt, crate::ffi::consts::AL_FORMAT_MONO16);
        assert_eq!(bytes.len(), 8);
        // 0.5 → 16383; клампы: -2.0 → -32767, 1.0 → 32767.
        assert_eq!(i16::from_le_bytes([bytes[0], bytes[1]]), 0);
        assert_eq!(i16::from_le_bytes([bytes[2], bytes[3]]), 16383);
        assert_eq!(i16::from_le_bytes([bytes[4], bytes[5]]), -32767);
        assert_eq!(i16::from_le_bytes([bytes[6], bytes[7]]), 32767);

        // Стерео — другой формат-тег, размер ×2 каналов.
        let stereo = AudioAsset {
            name: "с".into(),
            samples: vec![0.0; 4],
            freq: 8000,
            channels: 2,
        };
        let (fmt, bytes) = encode_pcm(&stereo.samples, stereo.channels, true);
        assert_eq!(fmt, crate::ffi::consts::AL_FORMAT_STEREO_FLOAT32);
        assert_eq!(bytes.len(), 16);
    }

    /// Дефолтный кадр слышим (master 1.0) и смотрит в -Z (конвенция камеры).
    #[test]
    fn default_frame_is_audible() {
        let f = AudioFrame::default();
        assert_eq!(f.settings, AudioSettings::default());
        assert_eq!(f.listener_forward, -glam::Vec3::Z);
        assert_eq!(f.listener_up, glam::Vec3::Y);
        assert!(f.emitters.is_empty());
    }

    /// Нейтральный эмиттер: полный gain, цикл, реверб-сенд умеренный,
    /// эхо/окклюзия выключены.
    #[test]
    fn neutral_emitter_defaults() {
        let e = EmitterFrame::neutral("пинг".into(), "procedural:ping".into(), vec3(1.0, 2.0, 3.0));
        assert_eq!(e.gain, 1.0);
        assert!(e.looping);
        assert_eq!(e.pos, vec3(1.0, 2.0, 3.0));
        assert_eq!(e.send_reverb, 0.7);
        assert_eq!(e.send_echo, 0.0);
        assert_eq!(e.occlusion, 0.0);
    }

    /// Кламп настроек: за пределами диапазонов — граничные значения, диф
    /// «применённых» после клампа стабилен.
    #[test]
    fn settings_clamp_is_stable() {
        let wild = AudioSettings {
            master_gain: 100.0,
            doppler_factor: -1.0,
            reverb_preset: ReverbPreset::Hall,
            reverb_wet: 7.0,
            echo_wet: -2.0,
            echo: EchoParams {
                delay: 1.0,
                ..EchoParams::default()
            },
        };
        let c1 = wild.clone().clamped();
        let c2 = c1.clone().clamped();
        assert_eq!(c1, c2, "кламп идемпотентен");
        assert_eq!(c1.master_gain, 4.0);
        assert_eq!(c1.doppler_factor, 0.0);
        assert_eq!(c1.reverb_wet, 1.0);
        assert_eq!(c1.echo_wet, 0.0);
        assert_eq!(c1.echo.delay, 0.207);
    }

    /// Смена библиотеки отслеживается по указателю Arc (загрузка сцены
    /// подменяет Arc в мире — кадр с новым Arc обязан дойти до системы).
    #[test]
    fn library_identity_changes_detected() {
        use crate::buffer::AudioLibrary;
        use std::sync::Arc;
        let a = Arc::new(AudioLibrary::default());
        let b = Arc::new(AudioLibrary::default());
        assert!(Arc::ptr_eq(&a, &a));
        assert!(!Arc::ptr_eq(&a, &b));
    }

    /// Единый смоук на устройстве (запуск из корня репозитория — DLL в
    /// vendor/): устройство с HRTF/EFX + эмиттер реально ИГРАЕТ + удаление
    /// эмиттера убирает источник. Один тест, не параллелится сам с собой —
    /// два конкурентных контекста на WASAPI дают ALC_INVALID_CONTEXT.
    /// `cargo test -p graphon_audio --lib -- --ignored --nocapture`
    /// One-shot (37b): без устройства — no-op без паники (headless-ветка).
    #[test]
    fn logical_update_without_device_tracks_library() {
        let mut sys = AudioSystem::from_device(None);
        let frame = AudioFrame::default();
        sys.update(&frame);
        assert!(std::sync::Arc::ptr_eq(&sys.library, &frame.library));
    }

    #[test]
    fn virtualized_emitter_advances_without_claiming_physical_playback() {
        let mut sys = AudioSystem::from_device(None);
        let mut frame = AudioFrame {
            library: std::sync::Arc::new(crate::tone::procedural_library()),
            ..Default::default()
        };
        frame.emitters.push(EmitterFrame::neutral(
            "loop".into(),
            "procedural:ping".into(),
            glam::Vec3::ZERO,
        ));
        sys.update_with_delta(&frame, 0.0);
        sys.update_with_delta(&frame, 0.1);
        let status = sys.voice_status("loop").unwrap();
        assert_eq!(status.sample_cursor, 4410);
        assert!(!status.source_allocated);
        assert_eq!(status.physical, crate::voice::PhysicalVoiceState::Virtual);
        sys.set_voice_policy(
            "loop",
            crate::voice::VoicePolicy {
                paused: true,
                ..Default::default()
            },
        );
        sys.update_with_delta(&frame, 0.2);
        assert_eq!(sys.voice_status("loop").unwrap().sample_cursor, 4410);
    }

    #[test]
    fn virtual_oneshot_finishes_and_does_not_restart_on_promotion() {
        let mut sys = AudioSystem::from_device(None);
        let mut frame = AudioFrame {
            library: std::sync::Arc::new(crate::tone::procedural_library()),
            ..Default::default()
        };
        let mut emitter =
            EmitterFrame::neutral("shot".into(), "procedural:ping".into(), glam::Vec3::ZERO);
        emitter.looping = false;
        frame.emitters.push(emitter);
        sys.set_voice_policy(
            "shot",
            crate::voice::VoicePolicy {
                allow_physical: false,
                ..Default::default()
            },
        );
        sys.update_with_delta(&frame, 0.0);
        sys.update_with_delta(&frame, 1.0);
        assert!(sys.voice_status("shot").unwrap().finished);
        sys.set_voice_policy("shot", crate::voice::VoicePolicy::default());
        sys.update_with_delta(&frame, 1.0);
        assert!(sys.voice_status("shot").unwrap().finished);
        frame.emitters.clear();
        sys.update_with_delta(&frame, 0.0);
        assert!(sys.voice_status("shot").is_none());
    }

    #[test]
    fn transient_oneshot_uses_logical_clock_without_a_source() {
        let mut sys = AudioSystem::from_device(None);
        let frame = AudioFrame {
            library: std::sync::Arc::new(crate::tone::procedural_library()),
            ..Default::default()
        };
        sys.update_with_delta(&frame, 0.0);
        sys.set_voice_limits(0, 0);
        sys.play_oneshot("procedural:ping", glam::Vec3::ZERO, 1.0, 1.0, (0.0, 0.0));
        assert_eq!(sys.active_oneshots(OneShotGroup::Behavior), 1);
        sys.update_with_delta(&frame, 0.2);
        assert_eq!(sys.voices.values().next().unwrap().sample_cursor(), 8820);
        assert!(sys.sources.is_empty());
        sys.update_with_delta(&frame, 0.5);
        assert_eq!(sys.active_oneshots(OneShotGroup::Behavior), 0);
        assert!(sys.voices.is_empty());
    }

    #[test]
    fn trim_and_revision_changes_preserve_absolute_asset_time() {
        let mut sys = AudioSystem::from_device(None);
        let mut library = crate::AudioLibrary::default();
        library.push("clip".into(), vec![0.0; 100], 100, 1);
        let mut frame = AudioFrame {
            library: std::sync::Arc::new(library),
            ..Default::default()
        };
        frame.emitters.push(EmitterFrame::neutral(
            "loop".into(),
            "clip".into(),
            glam::Vec3::ZERO,
        ));
        sys.update_with_delta(&frame, 0.0);
        sys.update_with_delta(&frame, 0.3);
        frame.emitters[0].trim = (0.2, 0.8);
        sys.update_with_delta(&frame, 0.0);
        assert_eq!(sys.voice_status("loop").unwrap().sample_cursor, 10);
        let previous_revision = sys.voice_status("loop").unwrap().asset_revision;
        std::sync::Arc::make_mut(&mut frame.library).replace("clip", vec![0.0; 200], 200, 1);
        sys.update_with_delta(&frame, 0.0);
        let status = sys.voice_status("loop").unwrap();
        assert_eq!(status.sample_cursor, 20);
        assert_ne!(status.asset_revision, previous_revision);
        sys.suspend_device();
        sys.update_with_delta(&frame, 0.1);
        assert_eq!(sys.voice_status("loop").unwrap().sample_cursor, 40);
    }

    #[test]
    fn retained_region_voice_survives_absent_frame_until_explicit_forget() {
        let mut sys = AudioSystem::from_device(None);
        let mut frame = AudioFrame {
            library: std::sync::Arc::new(crate::tone::procedural_library()),
            ..Default::default()
        };
        frame.emitters.push(EmitterFrame::neutral(
            "region-loop".into(),
            "procedural:ping".into(),
            glam::Vec3::ZERO,
        ));
        sys.update_with_delta(&frame, 0.0);
        sys.retain_virtual_voice("region-loop").unwrap();
        frame.emitters.clear();
        sys.update_with_delta(&frame, 0.1);
        assert_eq!(sys.voice_status("region-loop").unwrap().sample_cursor, 4410);
        sys.forget_voice("region-loop").unwrap();
        sys.update_with_delta(&frame, 0.1);
        assert!(sys.voice_status("region-loop").is_none());
    }

    #[test]
    fn voice_checkpoint_roundtrip_keeps_fractional_loop_and_oneshot_clocks() {
        let mut sys = AudioSystem::from_device(None);
        let mut library = crate::AudioLibrary::default();
        library.push("clip".into(), vec![0.0; 100], 100, 1);
        let mut frame = AudioFrame {
            library: std::sync::Arc::new(library),
            ..Default::default()
        };
        let mut emitter =
            EmitterFrame::neutral("saved-loop".into(), "clip".into(), glam::Vec3::ZERO);
        emitter.pitch = 1.5;
        emitter.trim = (0.1, 0.8);
        frame.emitters.push(emitter);
        sys.update_with_delta(&frame, 0.0);
        sys.retain_virtual_voice("saved-loop").unwrap();
        sys.play_oneshot("clip", glam::Vec3::ZERO, 0.4, 1.0, (0.1, 0.5));
        sys.update_with_delta(&frame, 0.005);
        let checkpoints = sys.export_voice_checkpoints();
        let saved_loop = checkpoints
            .iter()
            .find(|saved| saved.emitter.name == "saved-loop")
            .unwrap();
        assert_eq!(saved_loop.sample_cursor, 0.75);
        assert!(saved_loop.retained);
        let mut restored = AudioSystem::from_device(None);
        restored
            .import_voice_checkpoints(&checkpoints, &frame.library)
            .unwrap();
        frame.emitters.clear();
        restored.update_with_delta(&frame, 0.005);
        let after = restored.export_voice_checkpoints();
        assert_eq!(
            after
                .iter()
                .find(|saved| saved.emitter.name == "saved-loop")
                .unwrap()
                .sample_cursor,
            1.5
        );
        assert_eq!(restored.active_oneshots(OneShotGroup::Behavior), 1);
        restored.update_with_delta(&frame, 0.5);
        assert_eq!(restored.active_oneshots(OneShotGroup::Behavior), 0);
        assert!(
            !restored
                .voice_status("saved-loop")
                .unwrap()
                .source_allocated
        );
    }

    #[test]
    fn invalid_checkpoint_batch_does_not_partially_import() {
        let mut sys = AudioSystem::from_device(None);
        let mut frame = AudioFrame {
            library: std::sync::Arc::new(crate::tone::procedural_library()),
            ..Default::default()
        };
        frame.emitters.push(EmitterFrame::neutral(
            "valid".into(),
            "procedural:ping".into(),
            glam::Vec3::ZERO,
        ));
        sys.update_with_delta(&frame, 0.0);
        let mut checkpoints = sys.export_voice_checkpoints();
        let mut invalid = checkpoints[0].clone();
        invalid.emitter.name = "invalid".into();
        invalid.sample_cursor = f64::NAN;
        checkpoints.push(invalid);
        let mut restored = AudioSystem::from_device(None);
        assert!(restored
            .import_voice_checkpoints(&checkpoints, &frame.library)
            .is_err());
        assert!(restored.voices.is_empty());
        checkpoints.pop();
        checkpoints[0].emitter.buffer = "missing".into();
        assert!(restored
            .import_voice_checkpoints(&checkpoints, &frame.library)
            .is_err());
        assert!(restored.voices.is_empty());
    }

    #[test]
    fn synced_library_admits_first_frame_one_shot_before_update() {
        let mut audio = AudioSystem::from_device(None);
        audio.play_oneshot("procedural:ping", glam::Vec3::ZERO, 1.0, 1.0, (0.0, 0.0));
        assert_eq!(
            audio.active_oneshots(OneShotGroup::Behavior),
            0,
            "a missing buffer cannot create a logical voice"
        );

        let library = std::sync::Arc::new(crate::tone::procedural_library());
        audio.sync_library(&library);
        audio.play_oneshot("procedural:ping", glam::Vec3::ZERO, 1.0, 1.0, (0.0, 0.0));
        assert_eq!(audio.active_oneshots(OneShotGroup::Behavior), 1);

        let frame = AudioFrame {
            library,
            ..AudioFrame::default()
        };
        audio.update_with_delta(&frame, 0.01);
        assert_eq!(
            audio.active_oneshots(OneShotGroup::Behavior),
            1,
            "the first-frame sound must survive the audio update"
        );
    }

    #[test]
    fn oneshot_without_device_is_noop() {
        let mut sys = AudioSystem::from_device(None);
        sys.play_oneshot("procedural:ping", glam::Vec3::ZERO, 1.0, 1.0, (0.0, 0.0));
        // Трим-ветка — тот же no-op без устройства.
        sys.play_oneshot("procedural:ping", glam::Vec3::ZERO, 1.0, 1.0, (0.1, 0.5));
        // Расширенная ветка (footstep-опции) — тоже no-op без устройства.
        sys.play_oneshot_ex(
            "procedural:ping",
            glam::Vec3::ZERO,
            1.0,
            1.0,
            (0.0, 0.0),
            footstep_options(0, 0.5),
        );
        sys.toggle_preview_region("procedural:ping", 0.1, 0.5);
        assert!(!sys.is_available());
    }

    /// Запись one-shot для чистых тестов вытеснения (без AL-устройства).
    fn entry(src: u32, group: OneShotGroup, audibility: f32, seq: u64) -> ActiveOneShot {
        ActiveOneShot {
            key: "procedural:ping".into(),
            emitter: EmitterFrame::neutral(
                src.to_string(),
                "procedural:ping".into(),
                glam::Vec3::ZERO,
            ),
            group,
            audibility,
            seq,
        }
    }

    fn footstep_options(max_in_group: usize, audibility: f32) -> OneShotOptions {
        OneShotOptions {
            group: OneShotGroup::Footstep,
            max_in_group,
            audibility,
            ..OneShotOptions::default()
        }
    }

    #[test]
    fn oneshot_options_default_is_behavior() {
        let o = OneShotOptions::default();
        assert_eq!(o.group, OneShotGroup::Behavior);
        assert_eq!(o.max_in_group, 0);
        assert_eq!(o.reference_distance, None);
        assert_eq!(o.max_distance, None);
        assert_eq!(o.audibility, 0.0);
    }

    /// Групповой лимит footstep: новый не громче худшего — отбрасывается.
    #[test]
    fn footstep_group_cap_drops_quieter_new() {
        let entries = vec![
            entry(1, OneShotGroup::Footstep, 1.0, 0),
            entry(2, OneShotGroup::Footstep, 0.5, 1),
        ];
        assert_eq!(
            plan_oneshot_admission(&entries, &footstep_options(2, 0.4)),
            OneShotAdmission::Rejected
        );
        // Равенство — тоже отказ: «не громче/ближе».
        assert_eq!(
            plan_oneshot_admission(&entries, &footstep_options(2, 0.5)),
            OneShotAdmission::Rejected
        );
    }

    /// Групповой лимит footstep: более слышимый заменяет худший.
    #[test]
    fn footstep_group_cap_replaces_worst() {
        let entries = vec![
            entry(1, OneShotGroup::Footstep, 1.0, 0),
            entry(2, OneShotGroup::Footstep, 0.5, 1),
            entry(3, OneShotGroup::Footstep, 0.7, 2),
        ];
        assert_eq!(
            plan_oneshot_admission(&entries, &footstep_options(3, 0.9)),
            OneShotAdmission::Admit(Some(1)),
            "вытесняется самый тихий footstep"
        );
    }

    /// `max_in_group = 0` — группового лимита нет.
    #[test]
    fn footstep_group_cap_zero_is_unlimited() {
        let entries: Vec<_> = (0..4)
            .map(|i| entry(i, OneShotGroup::Footstep, 0.1, u64::from(i)))
            .collect();
        assert_eq!(
            plan_oneshot_admission(&entries, &footstep_options(0, 0.0)),
            OneShotAdmission::Admit(None)
        );
    }

    /// Общий потолок: без footstep новый footstep отбрасывается, Behavior
    /// не вытесняется.
    #[test]
    fn total_cap_footstep_never_evicts_behavior() {
        let entries: Vec<_> = (0..MAX_ONESHOTS as u32)
            .map(|i| entry(i, OneShotGroup::Behavior, 1.0, u64::from(i)))
            .collect();
        assert_eq!(entries.len(), MAX_ONESHOTS);
        assert_eq!(
            plan_oneshot_admission(&entries, &footstep_options(0, 1.0)),
            OneShotAdmission::Rejected
        );
    }

    /// Общий потолок: footstep вытесняет худший footstep, Behavior остаётся.
    #[test]
    fn total_cap_footstep_evicts_worst_footstep() {
        let mut entries: Vec<_> = (0..(MAX_ONESHOTS as u32 - 2))
            .map(|i| entry(i, OneShotGroup::Behavior, 1.0, u64::from(i)))
            .collect();
        entries.push(entry(1000, OneShotGroup::Footstep, 0.2, 1000));
        entries.push(entry(1001, OneShotGroup::Footstep, 0.8, 1001));
        assert_eq!(entries.len(), MAX_ONESHOTS);
        assert_eq!(
            plan_oneshot_admission(&entries, &footstep_options(0, 0.05)),
            OneShotAdmission::Admit(Some(MAX_ONESHOTS - 2)),
            "худший (тишайший) footstep вытесняется даже более тихим новым"
        );
    }

    /// Behavior при общем переполнении — прежний oldest eviction по seq,
    /// а не по позиции в Vec (swap_remove перемешивает порядок).
    #[test]
    fn total_cap_behavior_evicts_oldest_by_seq() {
        let mut entries: Vec<_> = (0..MAX_ONESHOTS as u64)
            .map(|i| entry(i as u32, OneShotGroup::Behavior, 1.0, i + 1))
            .collect();
        // Самый старый (seq 1) лежит в конце Vec — вытесняется именно он.
        entries.swap(0, MAX_ONESHOTS - 1);
        assert_eq!(
            plan_oneshot_admission(&entries, &OneShotOptions::default()),
            OneShotAdmission::Admit(Some(MAX_ONESHOTS - 1))
        );
    }

    /// Ниже общего потолка Behavior принимается без вытеснения.
    #[test]
    fn behavior_below_capacity_admits_without_victim() {
        let entries = vec![entry(1, OneShotGroup::Behavior, 1.0, 0)];
        assert_eq!(
            plan_oneshot_admission(&entries, &OneShotOptions::default()),
            OneShotAdmission::Admit(None)
        );
    }

    #[test]
    #[ignore = "требует аудиоустройства"]
    fn emitter_smoke() {
        use crate::ffi::consts;
        use crate::tone;
        use glam::Vec3;
        use std::sync::Arc;
        let requested = std::env::var("GRAPHON_AUDIO_DEVICE").ok();
        let mut sys = AudioSystem::new_with_device(requested.as_deref());
        assert!(sys.is_available(), "устройство открылось");
        let device = sys.device().expect("сведения об устройстве");
        if let Some(requested) = requested.as_deref() {
            assert_eq!(device.device_name, requested, "открыт выбранный выход");
        }
        println!(
            "устройство: {} · AL {} · HRTF: {} · EFX: {} · сендов: {}",
            device.device_name,
            device.al_version,
            device.hrtf_status,
            device.supports_efx,
            device.max_aux_sends
        );

        let mut frame = AudioFrame {
            library: Arc::new(tone::procedural_library()),
            ..Default::default()
        };
        let mut ping = EmitterFrame::neutral("тест".into(), "procedural:ping".into(), Vec3::ONE);
        ping.send_echo = 0.5;
        ping.occlusion = 0.3;
        frame.emitters.push(ping);
        // Настройки с эффектами: смоук заодно гоняет apply_fx (если EFX есть).
        frame.settings.reverb_preset = ReverbPreset::Room;
        frame.settings.echo_wet = 0.6;
        sys.update(&frame);
        let api = crate::ffi::api().expect("api загружен");
        let src = sys.sources["тест"].al;
        let mut state: i32 = 0;
        unsafe { (api.alGetSourcei)(src, consts::AL_SOURCE_STATE, &mut state) };
        assert_eq!(
            state,
            consts::AL_PLAYING,
            "эмиттер играет после первого кадра"
        );

        // Тёзка из другой сцены (аудит смены сцен №5): библиотека сменилась
        // на новую с тем же составом (раньше совпадала и числовая версия),
        // эмиттер тот же — живой источник обязан перепривязаться к свежему
        // буферу, перезапуститься; прежнее поколение — вычищено из кэша.
        let mut buf_a: i32 = 0;
        unsafe { (api.alGetSourcei)(src, consts::AL_BUFFER, &mut buf_a) };
        assert_ne!(buf_a, 0, "буфер привязан");
        let mut frame = AudioFrame {
            library: Arc::new(tone::procedural_library()),
            ..Default::default()
        };
        frame.emitters.push(EmitterFrame::neutral(
            "тест".into(),
            "procedural:ping".into(),
            Vec3::ONE,
        ));
        sys.update(&frame);
        let src = sys.sources["тест"].al;
        let mut buf_b: i32 = 0;
        unsafe { (api.alGetSourcei)(src, consts::AL_BUFFER, &mut buf_b) };
        assert_ne!(
            buf_b, buf_a,
            "тёзка перепривязана к буферу новой библиотеки"
        );
        let mut state_rb: i32 = 0;
        unsafe { (api.alGetSourcei)(src, consts::AL_SOURCE_STATE, &mut state_rb) };
        assert_eq!(
            state_rb,
            consts::AL_PLAYING,
            "после ребайнда источник играет"
        );
        assert!(
            sys.buffers
                .values()
                .all(|(gen, _)| *gen == sys.library.version()),
            "буферы прежней библиотеки вычищены"
        );

        // Эмиттер исчез — источник удалён тем же кадром.
        frame.emitters.clear();
        sys.update(&frame);
        assert!(!sys.sources.contains_key("тест"), "источник удалён");

        // Independent source lifecycle, including actual backend status.
        let loop_emitter =
            EmitterFrame::neutral("lod-loop".into(), "procedural:ping".into(), Vec3::ONE);
        sys.attach_loop_emitter(&loop_emitter, &frame.library)
            .unwrap();
        assert_eq!(sys.emitter_playing("lod-loop"), Ok(true));
        assert!(sys
            .attach_loop_emitter(&loop_emitter, &frame.library)
            .is_err());
        sys.detach_emitter("lod-loop").unwrap();
        assert_eq!(sys.emitter_playing("lod-loop"), Ok(false));
        sys.detach_emitter("lod-loop").unwrap();
        let mut missing = loop_emitter.clone();
        missing.buffer = "missing-lod-probe".into();
        assert!(sys.attach_loop_emitter(&missing, &frame.library).is_err());
        assert_eq!(sys.emitter_playing("lod-loop"), Ok(false));
        sys.attach_loop_emitter(&loop_emitter, &frame.library)
            .unwrap();
        assert_eq!(sys.emitter_playing("lod-loop"), Ok(true));
        sys.detach_emitter("lod-loop").unwrap();
        println!("AUDIO_INDEPENDENT_SOURCE PASS");

        // One-shot (37b): играет и сам удаляется в очередном кадре.
        sys.play_oneshot("procedural:ping", Vec3::ONE, 1.0, 1.0, (0.0, 0.0));
        assert_eq!(sys.oneshots.len(), 1, "one-shot заведён");
        sys.update(&frame);
        let mut state: i32 = 0;
        unsafe {
            (api.alGetSourcei)(
                sys.sources[&sys.oneshots[0].emitter.name].al,
                consts::AL_SOURCE_STATE,
                &mut state,
            )
        };
        assert_eq!(state, consts::AL_PLAYING, "one-shot играет");
        // Дождаться конца буфера (пинг короткий) и retire в очередном кадре.
        for _ in 0..120 {
            sys.update(&frame);
            if sys.oneshots.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(sys.oneshots.is_empty(), "отработавший one-shot удалён");

        // One physical slot, two stable clocks; promotion seeks into PCM.
        sys.set_voice_limits(1, 1024 * 1024);
        frame.emitters = vec![
            EmitterFrame::neutral("lod-a".into(), "procedural:ping".into(), Vec3::ONE),
            EmitterFrame::neutral("lod-b".into(), "procedural:ping".into(), Vec3::splat(30.0)),
        ];
        sys.update_with_delta(&frame, 0.0);
        assert_eq!(sys.sources.len(), 1);
        assert!(sys.emitter_playing("lod-a").unwrap());
        assert!(!sys.voice_status("lod-b").unwrap().source_allocated);
        let resident_before_virtualization = sys.resident_buffer_bytes();
        sys.set_voice_policy(
            "lod-a",
            crate::VoicePolicy {
                allow_physical: false,
                ..Default::default()
            },
        );
        sys.update_with_delta(&frame, 0.25);
        assert!(!sys.sources.contains_key("lod-a"));
        assert!(sys.emitter_playing("lod-b").unwrap());
        let mut offset = 0;
        unsafe {
            (api.alGetSourcei)(
                sys.sources["lod-b"].al,
                consts::AL_SAMPLE_OFFSET,
                &mut offset,
            );
        }
        assert!(
            offset >= 11025,
            "promoted voice resumed from virtual sample cursor: {offset}"
        );
        assert_eq!(
            sys.resident_buffer_bytes(),
            resident_before_virtualization,
            "source retirement does not evict the shared buffer"
        );

        // Pause releases its source, preserves samples, then resumes.
        sys.set_voice_policy(
            "lod-b",
            crate::VoicePolicy {
                paused: true,
                ..Default::default()
            },
        );
        sys.update_with_delta(&frame, 0.0);
        let paused_cursor = sys.voice_status("lod-b").unwrap().sample_cursor;
        sys.update_with_delta(&frame, 0.1);
        assert_eq!(
            sys.voice_status("lod-b").unwrap().sample_cursor,
            paused_cursor
        );
        assert!(!sys.voice_status("lod-b").unwrap().source_allocated);
        sys.set_voice_policy("lod-b", crate::VoicePolicy::default());
        sys.update_with_delta(&frame, 0.0);
        assert!(sys.emitter_playing("lod-b").unwrap());

        // Context teardown is a real loss/recovery path, not a headless mock.
        sys.suspend_device();
        assert!(!sys.is_available());
        assert!(!sys.voice_status("lod-b").unwrap().source_allocated);
        sys.update_with_delta(&frame, 0.1);
        sys.reopen_device(requested.as_deref()).unwrap();
        sys.update_with_delta(&frame, 0.0);
        assert!(sys.emitter_playing("lod-b").unwrap());

        frame.emitters.clear();
        sys.set_voice_limits(0, 0);
        sys.update_with_delta(&frame, 0.0);
        assert!(sys.sources.is_empty());
        assert_eq!(sys.resident_buffer_bytes(), 0);
        assert!(sys
            .drain_voice_events()
            .any(|event| matches!(event, crate::VoiceEvent::SourceRemoved(_))));
        println!("AUDIO_VIRTUALIZATION PASS");
    }
}
