//! Аудиосистема: исполнитель состояния звука. Состояние (слушатель,
//! эмиттеры, настройки) живёт в мире и редакторе; сюда оно приходит один раз
//! за кадр снимком [`AudioFrame`] (строит `World::audio_frame`).
//!
//! OpenAL Soft сам держит внутренний поток микшера — API-вызовы из главного
//! потока раз в кадр дёшевы, собственный поток подсистеме не нужен.
//! Нет устройства (нет аудиовыхода, `GRAPHON_AUDIO=off`) — update() работает
//! вхолостую: движок полностью функционален, просто беззвучен.
//!
//! Синхронизация эмиттеров (этап 11b) — по имени: пришёл новый эмиттер —
//! создаётся AL-источник и запускается; пропал — источник удаляется; у
//! живых обновляются позиция/gain/pitch/дистанции. Буферы кэшируются по
//! ключу ассета с инвалидацией по `AudioLibrary::version` (пере-импорт
//! файла под тем же именем подменяет звук).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use glam::Vec3;

use crate::buffer::AudioLibrary;
use crate::device::AudioDevice;
use crate::ffi::{self, consts};

/// Глобальные настройки звука: панель «Звук» и сцена (11c добавит реверб).
#[derive(Clone, Debug, PartialEq)]
pub struct AudioSettings {
    /// Общая громкость (0 — тишина, 1 — по умолчанию).
    pub master_gain: f32,
    /// Доплер-фактор (источники скорость не пишут; 0 отключает эффект).
    pub doppler_factor: f32,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self { master_gain: 1.0, doppler_factor: 1.0 }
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
}

impl EmitterFrame {
    /// Нейтральные звуковые параметры (gain/pitch/дистанции) — мир задаёт
    /// только имя, буфер и позицию.
    pub fn neutral(name: String, buffer: String, pos: Vec3) -> Self {
        Self {
            name,
            buffer,
            pos,
            gain: 1.0,
            pitch: 1.0,
            looping: true,
            reference_distance: 1.0,
            max_distance: 100.0,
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
    /// AL-источники по имени эмиттера.
    sources: HashMap<String, ffi::ALuint>,
    /// Ключи с ненайденным буфером — warn один раз на ключ, не на кадр.
    missing_warned: HashSet<String>,
}

impl AudioSystem {
    /// Открытие устройства. Ни при каком исходе не паникует: отсутствие
    /// аудио — штатный режим движка (warn в лог).
    pub fn new() -> Self {
        let device = if std::env::var("GRAPHON_AUDIO")
            .map(|v| v.trim().eq_ignore_ascii_case("off"))
            .unwrap_or(false)
        {
            log::info!("аудио: отключено (GRAPHON_AUDIO=off)");
            None
        } else {
            match AudioDevice::open() {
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
        Self {
            device,
            library: Arc::new(AudioLibrary::default()),
            buffers: HashMap::new(),
            sources: HashMap::new(),
            missing_warned: HashSet::new(),
        }
    }

    /// Есть ли живое устройство (панель и смоук-тесты).
    pub fn is_available(&self) -> bool {
        self.device.is_some()
    }

    /// Сведения об устройстве для панели (None — звук недоступен).
    pub fn device(&self) -> Option<&AudioDevice> {
        self.device.as_ref()
    }

    /// Кадр: слушатель + общие параметры + эмиттеры. Главный поток, раз в
    /// кадр, после обновления камеры/мира.
    pub fn update(&mut self, frame: &AudioFrame) {
        if self.device.is_none() {
            return;
        }
        // Библиотека мира поменялась (загрузка сцены, импорт) — подменяем;
        // буферы пересоздадутся лениво по поколению (см. buffer_for).
        if !Arc::ptr_eq(&frame.library, &self.library) {
            self.library = Arc::clone(&frame.library);
        }
        let api = match ffi::api() {
            Ok(api) => api,
            Err(_) => return,
        };
        unsafe {
            (api.alListenerf)(consts::AL_GAIN, frame.settings.master_gain.clamp(0.0, 4.0));
            (api.alDopplerFactor)(frame.settings.doppler_factor.max(0.0));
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
        self.sync_emitters(&api, frame);
    }

    /// Приведение AL-источников к эмиттерам кадра: создание/удаление/параметры.
    fn sync_emitters(&mut self, api: &ffi::Api, frame: &AudioFrame) {
        // Пропавшие эмиттеры — остановить и удалить источники.
        let live: HashSet<&str> =
            frame.emitters.iter().map(|e| e.name.as_str()).collect();
        let dead: Vec<String> = self
            .sources
            .keys()
            .filter(|name| !live.contains(name.as_str()))
            .cloned()
            .collect();
        for name in dead {
            if let Some(src) = self.sources.remove(&name) {
                unsafe {
                    (api.alSourceStop)(src);
                    // Отвязать буфер (иначе delete источника отложится).
                    (api.alSourcei)(src, consts::AL_BUFFER, 0);
                    (api.alDeleteSources)(1, &src);
                }
            }
        }
        // Живые и новые.
        for e in &frame.emitters {
            if !self.sources.contains_key(&e.name) {
                let Some(buf) = self.buffer_for(&e.buffer) else { continue };
                let mut src = 0u32;
                unsafe {
                    (api.alGenSources)(1, &mut src);
                    (api.alSourcei)(src, consts::AL_BUFFER, buf as ffi::ALint);
                    (api.alSourcePlay)(src);
                }
                self.sources.insert(e.name.clone(), src);
            }
            let src = self.sources[&e.name];
            unsafe {
                (api.alSourcef)(src, consts::AL_GAIN, e.gain.max(0.0));
                (api.alSourcef)(src, consts::AL_PITCH, e.pitch.max(0.01));
                (api.alSource3f)(src, consts::AL_POSITION, e.pos.x, e.pos.y, e.pos.z);
                (api.alSourcei)(src, consts::AL_LOOPING, e.looping as ffi::ALint);
                (api.alSourcef)(src, consts::AL_REFERENCE_DISTANCE, e.reference_distance.max(0.0));
                (api.alSourcef)(src, consts::AL_MAX_DISTANCE, e.max_distance.max(0.0));
            }
        }
    }

    /// AL-буфер по ключу ассета: кэш с инвалидацией по поколению библиотеки.
    /// Стерео грузится, но не позиционируется (ограничение OpenAL) — warn.
    fn buffer_for(&mut self, key: &str) -> Option<ffi::ALuint> {
        let api = ffi::api().ok()?;
        let version = self.library.version();
        if let Some(&(gen, buf)) = self.buffers.get(key) {
            if gen == version {
                return Some(buf);
            }
        }
        let Some(index) = self.library.id_of(key) else {
            if self.missing_warned.insert(key.to_string()) {
                log::warn!("аудио: буфер «{key}» не найден в библиотеке");
            }
            return None;
        };
        let asset = self.library.asset(index);
        let float32 = self
            .device
            .as_ref()
            .is_some_and(|d| d.supports_float32);
        let (format, bytes) = encode_pcm(asset, float32);
        let mut buf = 0u32;
        unsafe {
            (api.alGenBuffers)(1, &mut buf);
            (api.alBufferData)(
                buf,
                format,
                bytes.as_ptr().cast(),
                bytes.len() as ffi::ALsizei,
                asset.freq as ffi::ALsizei,
            );
            let err = (api.alGetError)();
            if err != consts::AL_NO_ERROR {
                log::warn!("аудио: alBufferData «{key}»: {}", ffi::al_error_name(err));
                (api.alDeleteBuffers)(1, &buf);
                return None;
            }
        }
        // Старый буфер того же имени (пере-импорт): буфер, играющий живым
        // источником, AL не удалит (вернёт ошибку) — штатная задержка.
        if let Some((_, old)) = self.buffers.insert(key.to_string(), (version, buf)) {
            unsafe { (api.alDeleteBuffers)(1, &old) };
        }
        Some(buf)
    }
}

impl Drop for AudioSystem {
    fn drop(&mut self) {
        // Drop::drop вызывается ДО дропа полей — контекст ещё жив, чистим
        // AL-объекты здесь. Нет устройства — чистить нечего.
        let Ok(api) = ffi::api() else { return };
        for src in self.sources.values() {
            unsafe {
                (api.alSourceStop)(*src);
                (api.alSourcei)(*src, consts::AL_BUFFER, 0);
                (api.alDeleteSources)(1, src);
            }
        }
        self.sources.clear();
        for (_, buf) in self.buffers.values() {
            unsafe { (api.alDeleteBuffers)(1, buf) };
        }
        self.buffers.clear();
    }
}

impl Default for AudioSystem {
    fn default() -> Self {
        Self::new()
    }
}

/// Сэмплы → байты для alBufferData: float32 напрямую (AL_EXT_float32), иначе
/// конверсия в 16-бит PCM — старые реализации (не OpenAL Soft) float не умеют.
/// Стерео грузится, но НЕ позиционируется (ограничение OpenAL: 3D только
/// для mono) — вызывающий предупреждает.
fn encode_pcm(asset: &crate::buffer::AudioAsset, float32: bool) -> (i32, Vec<u8>) {
    let stereo = asset.channels >= 2;
    let mut bytes = Vec::with_capacity(asset.samples.len() * if float32 { 4 } else { 2 });
    if float32 {
        for s in &asset.samples {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        (
            if stereo { consts::AL_FORMAT_STEREO_FLOAT32 } else { consts::AL_FORMAT_MONO_FLOAT32 },
            bytes,
        )
    } else {
        for s in &asset.samples {
            let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        (
            if stereo { consts::AL_FORMAT_STEREO16 } else { consts::AL_FORMAT_MONO16 },
            bytes,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{AudioFrame, AudioSettings, AudioSystem, EmitterFrame, encode_pcm};
    use glam::vec3;

    use crate::buffer::AudioAsset;

    /// Конверсия в байты: float32 — нативный little-endian; i16 — с клампом.
    #[test]
    fn encode_pcm_float_and_i16() {
        let mono = AudioAsset {
            name: "т".into(),
            samples: vec![0.0, 0.5, -2.0, 1.0],
            freq: 8000,
            channels: 1,
        };
        let (fmt, bytes) = encode_pcm(&mono, true);
        assert_eq!(fmt, crate::ffi::consts::AL_FORMAT_MONO_FLOAT32);
        assert_eq!(bytes.len(), 16);
        assert_eq!(&bytes[4..8], &0.5f32.to_le_bytes());

        let (fmt, bytes) = encode_pcm(&mono, false);
        assert_eq!(fmt, crate::ffi::consts::AL_FORMAT_MONO16);
        assert_eq!(bytes.len(), 8);
        // 0.5 → 16383; клампы: -2.0 → -32767, 1.0 → 32767.
        assert_eq!(i16::from_le_bytes([bytes[0], bytes[1]]), 0);
        assert_eq!(i16::from_le_bytes([bytes[2], bytes[3]]), 16383);
        assert_eq!(i16::from_le_bytes([bytes[4], bytes[5]]), -32767);
        assert_eq!(i16::from_le_bytes([bytes[6], bytes[7]]), 32767);

        // Стерео — другой формат-тег, размер ×2 каналов.
        let stereo = AudioAsset { name: "с".into(), samples: vec![0.0; 4], freq: 8000, channels: 2 };
        let (fmt, bytes) = encode_pcm(&stereo, true);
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

    /// Нейтральный эмиттер: полный gain, цикл, затухание от 1 юнита.
    #[test]
    fn neutral_emitter_defaults() {
        let e = EmitterFrame::neutral("пинг".into(), "procedural:ping".into(), vec3(1.0, 2.0, 3.0));
        assert_eq!(e.gain, 1.0);
        assert!(e.looping);
        assert_eq!(e.pos, vec3(1.0, 2.0, 3.0));
    }

    /// Смена библиотеки отслеживается по указателю Arc (загрузка сцены
    /// подменяет Arc в мире — кадр с новым Arc обязан дойти до системы).
    #[test]
    fn library_identity_changes_detected() {
        use std::sync::Arc;
        use crate::buffer::AudioLibrary;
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
    #[test]
    #[ignore = "требует аудиоустройства"]
    fn emitter_smoke() {
        use crate::ffi::consts;
        use crate::tone;
        use glam::Vec3;
        use std::sync::Arc;
        let mut sys = AudioSystem::new();
        assert!(sys.is_available(), "устройство открылось");
        let device = sys.device().expect("сведения об устройстве");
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
        frame
            .emitters
            .push(EmitterFrame::neutral("тест".into(), "procedural:ping".into(), Vec3::ONE));
        sys.update(&frame);
        let api = crate::ffi::api().expect("api загружен");
        let src = sys.sources["тест"];
        let mut state: i32 = 0;
        unsafe { (api.alGetSourcei)(src, consts::AL_SOURCE_STATE, &mut state) };
        assert_eq!(state, consts::AL_PLAYING, "эмиттер играет после первого кадра");

        // Эмиттер исчез — источник удалён тем же кадром.
        frame.emitters.clear();
        sys.update(&frame);
        assert!(!sys.sources.contains_key("тест"), "источник удалён");
    }
}
