//! Аудиосистема: исполнитель состояния звука. Состояние (слушатель,
//! эмиттеры, настройки) живёт в мире и редакторе; сюда оно приходит один раз
//! за кадр снимком [`AudioFrame`] (строит `World::audio_frame`).
//!
//! OpenAL Soft сам держит внутренний поток микшера — API-вызовы из главного
//! потока раз в кадр дёшевы, собственный поток подсистеме не нужен.
//! Нет устройства (нет аудиовыхода, `GRAPHON_AUDIO=off`) — update() работает
//! вхолостую: движок полностью функционален, просто беззвучен.

use glam::Vec3;

use crate::device::AudioDevice;
use crate::ffi::{self, consts};

/// Снимок аудио-состояния мира на кадр. Владеющий (строки в эмиттерах) —
/// строится заново каждый кадр, аллокации копеечные.
#[derive(Clone, Debug)]
pub struct AudioFrame {
    pub listener_pos: Vec3,
    /// Единичный вектор взгляда слушателя.
    pub listener_forward: Vec3,
    /// Единичный вектор «вверх» слушателя (у движка — мировой Y).
    pub listener_up: Vec3,
    /// Общая громкость (0 — тишина, 1 — по умолчанию).
    pub master_gain: f32,
    /// Доплер-фактор (источники скорость не пишут — фактически 0..2,
    /// 0 отключает эффект вовсе).
    pub doppler_factor: f32,
    /// Эмиттеры кадра (11b): мир и редактор решают, ЧТО звучит.
    pub emitters: Vec<EmitterFrame>,
}

impl Default for AudioFrame {
    fn default() -> Self {
        Self {
            listener_pos: Vec3::ZERO,
            listener_forward: -Vec3::Z,
            listener_up: Vec3::Y,
            master_gain: 1.0,
            doppler_factor: 1.0,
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
        Self { device }
    }

    /// Есть ли живое устройство (панель и смоук-тесты).
    pub fn is_available(&self) -> bool {
        self.device.is_some()
    }

    /// Сведения об устройстве для панели (None — звук недоступен).
    pub fn device(&self) -> Option<&AudioDevice> {
        self.device.as_ref()
    }

    /// Кадр: слушатель + общие параметры. Вызывается из главного потока,
    /// один раз за кадр, после обновления камеры.
    pub fn update(&mut self, frame: &AudioFrame) {
        let Some(_) = &self.device else { return };
        let api = match ffi::api() {
            Ok(api) => api,
            Err(_) => return,
        };
        unsafe {
            (api.alListenerf)(consts::AL_GAIN, frame.master_gain.clamp(0.0, 4.0));
            (api.alDopplerFactor)(frame.doppler_factor.max(0.0));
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
        // Эмиттеры приходят этапом 11b: sync_emitters(frame).
    }
}

impl Default for AudioSystem {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{AudioFrame, EmitterFrame};
    use glam::vec3;

    /// Дефолтный кадр слышим (master 1.0) и смотрит в -Z (конвенция камеры).
    #[test]
    fn default_frame_is_audible() {
        let f = AudioFrame::default();
        assert_eq!(f.master_gain, 1.0);
        assert_eq!(f.listener_forward, -glam::Vec3::Z);
        assert_eq!(f.listener_up, glam::Vec3::Y);
    }

    /// Нейтральный эмиттер: полный gain, цикл, затухание от 1 юнита.
    #[test]
    fn neutral_emitter_defaults() {
        let e = EmitterFrame::neutral("пинг".into(), "procedural:ping".into(), vec3(1.0, 2.0, 3.0));
        assert_eq!(e.gain, 1.0);
        assert!(e.looping);
        assert_eq!(e.pos, vec3(1.0, 2.0, 3.0));
    }
}
