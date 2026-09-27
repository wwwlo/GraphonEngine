//! Аудиоустройство: OpenAL Soft device + context, запрос HRTF и EFX.
//!
//! Контекст делается текущим на создавшем потоке и живёт там же —
//! [`crate::system::AudioSystem`] обязан создаваться и использоваться из
//! одного потока (главного). Drop корректно уничтожает контекст и устройство.

use std::ffi::CStr;
use std::os::raw::{c_char, c_int};
use std::ptr;

use crate::ffi::{self, consts, ALCcontext, ALCdevice};

/// Аудиоустройство с текущим контекстом. RAII: Drop гасит контекст.
pub struct AudioDevice {
    device: *mut ALCdevice,
    context: *mut ALCcontext,
    /// Имя устройства вывода (ALC_DEVICE_SPECIFIER).
    pub device_name: String,
    /// Строка версии AL (driver/реализация).
    pub al_version: String,
    /// HRTF реально включён (статус ALC_HRTF_ENABLED_SOFT или
    /// HEADPHONES_DETECTED после запроса).
    pub hrtf_enabled: bool,
    /// Человекочитаемый статус HRTF — для панели и лога.
    pub hrtf_status: &'static str,
    /// Расширение ALC_EXT_EFX доступно (и EFX-символы нашлись в DLL).
    pub supports_efx: bool,
    /// Вспомогательных сендов на источник (для сендов в эффект-слоты).
    pub max_aux_sends: i32,
}

// Хэндлы — непрозрачные указатели; тип не Sync, использование — только с
// создавшего потока (см. выше). Send оставляем: AudioSystem живёт полем App.
unsafe impl Send for AudioDevice {}

impl AudioDevice {
    /// Открытие устройства по умолчанию + контекст с запросом HRTF.
    /// Ошибка — нормальный исход (нет аудиовыхода/занято): вызывающий
    /// переходит в режим «движок без звука».
    pub fn open() -> Result<Self, String> {
        let api = ffi::api().map_err(|e| e.to_string())?;
        unsafe {
            let device = (api.alcOpenDevice)(ptr::null());
            if device.is_null() {
                let e = (api.alcGetError)(device);
                return Err(format!(
                    "alcOpenDevice: устройство по умолчанию не открылось ({})",
                    ffi::alc_error_name(e)
                ));
            }
            // Контекст пробуем с HRTF (ALC_SOFT_HRTF); если реализация не
            // знает атрибут — повтор без атрибутов, звук всё равно нужен.
            let hrtf_attrs = [consts::ALC_HRTF_SOFT, consts::ALC_TRUE, 0];
            let context = (api.alcCreateContext)(device, hrtf_attrs.as_ptr());
            let context = if context.is_null() {
                let plain = [0];
                (api.alcCreateContext)(device, plain.as_ptr())
            } else {
                context
            };
            if context.is_null() {
                let e = (api.alcGetError)(device);
                (api.alcCloseDevice)(device);
                return Err(format!("alcCreateContext: {}", ffi::alc_error_name(e)));
            }
            if (api.alcMakeContextCurrent)(context) == 0 {
                let e = (api.alcGetError)(device);
                (api.alcDestroyContext)(context);
                (api.alcCloseDevice)(device);
                return Err(format!(
                    "alcMakeContextCurrent: {}",
                    ffi::alc_error_name(e)
                ));
            }

            let device_name = c_string((api.alcGetString)(device, consts::ALC_DEVICE_SPECIFIER))
                .unwrap_or_else(|| "<без имени>".into());
            let al_version = c_string((api.alGetString)(consts::AL_VERSION))
                .unwrap_or_else(|| "<без версии>".into());

            let mut hrtf_status = consts::ALC_HRTF_DISABLED_SOFT;
            (api.alcGetIntegerv)(device, consts::ALC_HRTF_STATUS_SOFT, 1, &mut hrtf_status);

            let efx_ext = (api.alcIsExtensionPresent)(device, c"ALC_EXT_EFX".as_ptr()) != 0;
            let mut max_aux_sends = 0;
            (api.alcGetIntegerv)(device, consts::ALC_MAX_AUXILIARY_SENDS, 1, &mut max_aux_sends);
            let supports_efx = efx_ext && ffi::efx().is_some();

            // Модель затухания — на весь контекст (обратная с клампом:
            // за reference_distance громкость падает, после max_distance
            // звук не слышен; до reference — без усиления).
            (api.alDistanceModel)(consts::AL_INVERSE_DISTANCE_CLAMPED);

            Ok(Self {
                device,
                context,
                device_name,
                al_version,
                hrtf_enabled: matches!(
                    hrtf_status,
                    consts::ALC_HRTF_ENABLED_SOFT | consts::ALC_HRTF_HEADPHONES_DETECTED_SOFT
                ),
                hrtf_status: hrtf_status_name(hrtf_status),
                supports_efx,
                max_aux_sends,
            })
        }
    }
}

impl Drop for AudioDevice {
    fn drop(&mut self) {
        // Api не может пропасть, пока жив AudioDevice: он создан вместе с ним.
        if let Ok(api) = ffi::api() {
            unsafe {
                (api.alcMakeContextCurrent)(ptr::null_mut());
                (api.alcDestroyContext)(self.context);
                (api.alcCloseDevice)(self.device);
            }
        }
    }
}

/// C-строка → String (null-указатель и невалидная UTF-8 → None).
fn c_string(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    Some(unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned())
}

fn hrtf_status_name(status: c_int) -> &'static str {
    match status {
        consts::ALC_HRTF_ENABLED_SOFT => "вкл",
        consts::ALC_HRTF_HEADPHONES_DETECTED_SOFT => "вкл (обнаружены наушники)",
        consts::ALC_HRTF_DENIED_SOFT => "запрещён устройством",
        consts::ALC_HRTF_UNSUPPORTED_FORMAT_SOFT => "формат вывода не поддерживается",
        _ => "выкл",
    }
}

#[cfg(test)]
mod tests {
    use super::hrtf_status_name;
    use crate::ffi::consts;

    /// Все статусы HRTF из заголовка дают не-panic имя (панель показывает).
    #[test]
    fn hrtf_status_names_cover_all() {
        for s in [
            consts::ALC_HRTF_DISABLED_SOFT,
            consts::ALC_HRTF_ENABLED_SOFT,
            consts::ALC_HRTF_DENIED_SOFT,
            consts::ALC_HRTF_REQUIRED_SOFT,
            consts::ALC_HRTF_HEADPHONES_DETECTED_SOFT,
            consts::ALC_HRTF_UNSUPPORTED_FORMAT_SOFT,
        ] {
            assert!(!hrtf_status_name(s).is_empty());
        }
    }

    /// Открытие устройства (нужен аудиовыход — на CI нет): ручной смоук
    /// `cargo test -p graphon_audio -- --ignored --nocapture`.
    #[test]
    #[ignore = "требует аудиоустройства"]
    fn device_opens_and_reports() {
        let device = super::AudioDevice::open().expect("устройство открылось");
        println!(
            "устройство: {} · AL {} · HRTF: {} · EFX: {} · сендов: {}",
            device.device_name,
            device.al_version,
            device.hrtf_status,
            device.supports_efx,
            device.max_aux_sends
        );
    }
}
