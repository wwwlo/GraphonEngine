//! Аудиоустройство: OpenAL Soft device + context, запрос HRTF и EFX.
//!
//! Контекст делается текущим на создавшем потоке и живёт там же —
//! [`crate::system::AudioSystem`] обязан создаваться и использоваться из
//! одного потока (главного). Drop корректно уничтожает контекст и устройство.

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};
use std::ptr;

use crate::ffi::{self, consts, ALCcontext, ALCdevice};

/// Аудиоустройство с текущим контекстом. RAII: Drop гасит контекст.
pub struct AudioDevice {
    device: *mut ALCdevice,
    context: *mut ALCcontext,
    /// Имя фактического устройства вывода.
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
    /// AL_EXT_float32: alBufferData принимает float-сэмплы напрямую.
    /// Нет расширения (старые реализации) — конверсия в 16-бит PCM при
    /// загрузке буфера.
    pub supports_float32: bool,
    /// Вспомогательных сендов на источник (для сендов в эффект-слоты).
    pub max_aux_sends: i32,
}

// Хэндлы — непрозрачные указатели; тип не Sync, использование — только с
// создавшего потока (см. выше). Send оставляем: AudioSystem живёт полем App.
unsafe impl Send for AudioDevice {}

impl AudioDevice {
    /// ALC_EXT_disconnect reports unplugged outputs. Older implementations
    /// without the extension continue to use per-operation AL error checks.
    pub fn is_connected(&self) -> Result<bool, String> {
        let api = ffi::api().map_err(str::to_owned)?;
        unsafe {
            if (api.alcIsExtensionPresent)(self.device, c"ALC_EXT_disconnect".as_ptr()) == 0 {
                return Ok(true);
            }
            (api.alcGetError)(self.device);
            let mut connected = 0;
            (api.alcGetIntegerv)(self.device, consts::ALC_CONNECTED, 1, &mut connected);
            let error = (api.alcGetError)(self.device);
            if error != consts::ALC_NO_ERROR {
                return Err(format!(
                    "query device connection: {}",
                    ffi::alc_error_name(error)
                ));
            }
            Ok(connected != 0)
        }
    }

    /// Открытие устройства по умолчанию + контекст с запросом HRTF.
    /// Ошибка — нормальный исход (нет аудиовыхода/занято): вызывающий
    /// переходит в режим «движок без звука».
    pub fn open() -> Result<Self, String> {
        Self::open_named(None)
    }

    /// Список устройств вывода без открытия устройства или контекста.
    pub fn output_devices() -> Result<Vec<String>, String> {
        let api = ffi::api().map_err(|e| e.to_string())?;
        unsafe {
            let device = ptr::null_mut();
            let specifier =
                if (api.alcIsExtensionPresent)(device, c"ALC_ENUMERATE_ALL_EXT".as_ptr()) != 0 {
                    consts::ALC_ALL_DEVICES_SPECIFIER
                } else if (api.alcIsExtensionPresent)(device, c"ALC_ENUMERATION_EXT".as_ptr()) != 0
                {
                    consts::ALC_DEVICE_SPECIFIER
                } else {
                    return Err("перечисление устройств OpenAL недоступно".into());
                };
            let list = (api.alcGetString)(device, specifier);
            if list.is_null() {
                return Err("OpenAL не вернул список устройств".into());
            }
            Ok(parse_device_list(list))
        }
    }

    /// None выбирает системное устройство; Some — точное имя из списка.
    pub fn open_named(name: Option<&str>) -> Result<Self, String> {
        let name_c = name
            .map(CString::new)
            .transpose()
            .map_err(|_| "имя аудиоустройства содержит NUL".to_string())?;
        let api = ffi::api().map_err(|e| e.to_string())?;
        unsafe {
            let device =
                (api.alcOpenDevice)(name_c.as_ref().map_or(ptr::null(), |name| name.as_ptr()));
            if device.is_null() {
                let e = (api.alcGetError)(device);
                return Err(format!(
                    "alcOpenDevice: устройство «{}» не открылось ({})",
                    name.unwrap_or("по умолчанию"),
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
                return Err(format!("alcMakeContextCurrent: {}", ffi::alc_error_name(e)));
            }

            let specifier =
                if (api.alcIsExtensionPresent)(ptr::null_mut(), c"ALC_ENUMERATE_ALL_EXT".as_ptr())
                    != 0
                {
                    consts::ALC_ALL_DEVICES_SPECIFIER
                } else {
                    consts::ALC_DEVICE_SPECIFIER
                };
            let device_name = c_string((api.alcGetString)(device, specifier))
                .unwrap_or_else(|| "<без имени>".into());
            let al_version = c_string((api.alGetString)(consts::AL_VERSION))
                .unwrap_or_else(|| "<без версии>".into());

            let mut hrtf_status = consts::ALC_HRTF_DISABLED_SOFT;
            (api.alcGetIntegerv)(device, consts::ALC_HRTF_STATUS_SOFT, 1, &mut hrtf_status);

            let efx_ext = (api.alcIsExtensionPresent)(device, c"ALC_EXT_EFX".as_ptr()) != 0;
            let float32 = (api.alcIsExtensionPresent)(device, c"AL_EXT_float32".as_ptr()) != 0;
            let mut max_aux_sends = 0;
            (api.alcGetIntegerv)(
                device,
                consts::ALC_MAX_AUXILIARY_SENDS,
                1,
                &mut max_aux_sends,
            );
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
                supports_float32: float32,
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

/// OpenAL возвращает последовательность C-строк с дополнительным NUL в конце.
/// Указатель должен быть действительным до конца списка (контракт ALC).
unsafe fn parse_device_list(mut list: *const c_char) -> Vec<String> {
    let mut names = Vec::new();
    while !list.is_null() && *list != 0 {
        let name = CStr::from_ptr(list);
        if let Ok(name) = name.to_str() {
            if !names.iter().any(|entry| entry == name) {
                names.push(name.to_owned());
            }
        }
        list = list.add(name.to_bytes_with_nul().len());
    }
    names
}

/// C-строка → String (null-указатель → None).
fn c_string(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    Some(
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned(),
    )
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
    use super::{hrtf_status_name, parse_device_list};
    use crate::ffi::consts;

    #[test]
    fn output_device_list_parses_utf8_and_deduplicates() {
        let bytes = "Speakers\0Наушники\0Speakers\0\0";
        let names = unsafe { parse_device_list(bytes.as_ptr().cast()) };
        assert_eq!(names, ["Speakers", "Наушники"]);
        let empty = unsafe { parse_device_list(c"".as_ptr()) };
        assert!(empty.is_empty());
    }

    #[test]
    fn invalid_device_name_is_rejected_without_opening() {
        assert!(super::AudioDevice::open_named(Some("bad\0name")).is_err());
    }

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
}
