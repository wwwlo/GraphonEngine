//! FFI-слой OpenAL: библиотека грузится в рантайме, линковки нет.
//!
//! Ни один символ не линкуется статически: DLL (OpenAL32.dll / soft_oal.dll,
//! поставляется в `vendor/openal-soft/`) ищется в известных местах и
//! загружается `LoadLibraryW`, все функции достаются `GetProcAddress` —
//! в том числе EFX (`alGenEffects` и пр., OpenAL Soft экспортирует их
//! напрямую). Нет DLL или символа — `api()` возвращает ошибку, подсистема
//! деградирует до «движок без звука», ничего не паникует.
//!
//! Значения констант сверены с официальными заголовками
//! `vendor/openal-soft/include/AL` (al.h, alc.h, alext.h, efx.h).
//! НЕ править «по памяти»: часть значений неочевидна
//! (например, `AL_DISTANCE_MODEL = 0xD000`, а не 0xC000).

#![allow(clippy::upper_case_acronyms)]

#[cfg(unix)]
use std::ffi::CString;
use std::os::raw::{c_char, c_float, c_int, c_void};
use std::sync::OnceLock;

pub type ALuint = u32;
pub type ALint = i32;
pub type ALsizei = i32;
pub type ALenum = i32;
/// ALboolean в C — однобайтовый (typedef char).
pub type ALboolean = c_char;
pub type ALCdevice = c_void;
pub type ALCcontext = c_void;

/// Константы OpenAL/ALC/EFX — значения из официальных заголовков.
pub mod consts {
    // ---- al.h ----
    pub const AL_FALSE: i32 = 0;
    pub const AL_TRUE: i32 = 1;
    pub const AL_SOURCE_RELATIVE: i32 = 0x202;
    pub const AL_PITCH: i32 = 0x1003;
    pub const AL_POSITION: i32 = 0x1004;
    pub const AL_VELOCITY: i32 = 0x1006;
    pub const AL_LOOPING: i32 = 0x1007;
    pub const AL_BUFFER: i32 = 0x1009;
    pub const AL_GAIN: i32 = 0x100A;
    pub const AL_ORIENTATION: i32 = 0x100F;
    pub const AL_SOURCE_STATE: i32 = 0x1010;
    pub const AL_PLAYING: i32 = 0x1012;
    pub const AL_STOPPED: i32 = 0x1014;
    pub const AL_REFERENCE_DISTANCE: i32 = 0x1020;
    pub const AL_ROLLOFF_FACTOR: i32 = 0x1021;
    pub const AL_MAX_DISTANCE: i32 = 0x1023;
    pub const AL_SAMPLE_OFFSET: i32 = 0x1025;
    pub const AL_FORMAT_MONO8: i32 = 0x1100;
    pub const AL_FORMAT_MONO16: i32 = 0x1101;
    pub const AL_FORMAT_STEREO8: i32 = 0x1102;
    pub const AL_FORMAT_STEREO16: i32 = 0x1103;
    // ---- alext.h: AL_EXT_float32 (в al.h их НЕТ — расширение) ----
    pub const AL_FORMAT_MONO_FLOAT32: i32 = 0x10010;
    pub const AL_FORMAT_STEREO_FLOAT32: i32 = 0x10011;
    pub const AL_VENDOR: i32 = 0xB001;
    pub const AL_VERSION: i32 = 0xB002;
    pub const AL_RENDERER: i32 = 0xB003;
    pub const AL_DOPPLER_FACTOR: i32 = 0xC000;
    pub const AL_SPEED_OF_SOUND: i32 = 0xC003;
    pub const AL_DISTANCE_MODEL: i32 = 0xD000;
    pub const AL_INVERSE_DISTANCE_CLAMPED: i32 = 0xD002;
    pub const AL_NO_ERROR: i32 = 0;
    pub const AL_INVALID_NAME: i32 = 0xA001;
    pub const AL_INVALID_ENUM: i32 = 0xA002;
    pub const AL_INVALID_VALUE: i32 = 0xA003;
    pub const AL_INVALID_OPERATION: i32 = 0xA004;
    pub const AL_OUT_OF_MEMORY: i32 = 0xA005;

    // ---- alc.h ----
    pub const ALC_FALSE: i32 = 0;
    pub const ALC_CONNECTED: i32 = 0x313;
    pub const ALC_TRUE: i32 = 1;
    pub const ALC_MAJOR_VERSION: i32 = 0x1000;
    pub const ALC_MINOR_VERSION: i32 = 0x1001;
    pub const ALC_DEFAULT_DEVICE_SPECIFIER: i32 = 0x1004;
    pub const ALC_DEVICE_SPECIFIER: i32 = 0x1005;
    pub const ALC_ALL_DEVICES_SPECIFIER: i32 = 0x1013;
    pub const ALC_NO_ERROR: i32 = 0;
    pub const ALC_INVALID_DEVICE: i32 = 0xA001;
    pub const ALC_INVALID_CONTEXT: i32 = 0xA002;
    pub const ALC_INVALID_ENUM: i32 = 0xA003;
    pub const ALC_INVALID_VALUE: i32 = 0xA004;
    pub const ALC_OUT_OF_MEMORY: i32 = 0xA005;

    // ---- alext.h: ALC_SOFT_HRTF ----
    pub const ALC_HRTF_SOFT: i32 = 0x1992;
    pub const ALC_HRTF_STATUS_SOFT: i32 = 0x1993;
    pub const ALC_HRTF_DISABLED_SOFT: i32 = 0x0000;
    pub const ALC_HRTF_ENABLED_SOFT: i32 = 0x0001;
    pub const ALC_HRTF_DENIED_SOFT: i32 = 0x0002;
    pub const ALC_HRTF_REQUIRED_SOFT: i32 = 0x0003;
    pub const ALC_HRTF_HEADPHONES_DETECTED_SOFT: i32 = 0x0004;
    pub const ALC_HRTF_UNSUPPORTED_FORMAT_SOFT: i32 = 0x0005;

    // ---- efx.h ----
    pub const ALC_MAX_AUXILIARY_SENDS: i32 = 0x20003;
    pub const AL_DIRECT_FILTER: i32 = 0x20005;
    pub const AL_AUXILIARY_SEND_FILTER: i32 = 0x20006;
    pub const AL_EFFECTSLOT_EFFECT: i32 = 0x0001;
    pub const AL_EFFECTSLOT_GAIN: i32 = 0x0002;
    pub const AL_EFFECTSLOT_NULL: i32 = 0x0000;
    pub const AL_EFFECT_TYPE: i32 = 0x8001;
    pub const AL_EFFECT_NULL: i32 = 0x0000;
    pub const AL_EFFECT_REVERB: i32 = 0x0001;
    pub const AL_EFFECT_ECHO: i32 = 0x0004;
    pub const AL_EFFECT_EAXREVERB: i32 = 0x8000;
    pub const AL_FILTER_NULL: i32 = 0x0000;
    pub const AL_FILTER_LOWPASS: i32 = 0x0001;
    pub const AL_FILTER_TYPE: i32 = 0x8001;
    pub const AL_LOWPASS_GAIN: i32 = 0x0001;
    pub const AL_LOWPASS_GAINHF: i32 = 0x0002;
    pub const AL_REVERB_DENSITY: i32 = 0x0001;
    pub const AL_REVERB_DIFFUSION: i32 = 0x0002;
    pub const AL_REVERB_GAIN: i32 = 0x0003;
    pub const AL_REVERB_GAINHF: i32 = 0x0004;
    pub const AL_REVERB_DECAY_TIME: i32 = 0x0005;
    pub const AL_REVERB_DECAY_HFRATIO: i32 = 0x0006;
    pub const AL_REVERB_REFLECTIONS_GAIN: i32 = 0x0007;
    pub const AL_REVERB_REFLECTIONS_DELAY: i32 = 0x0008;
    pub const AL_REVERB_LATE_REVERB_GAIN: i32 = 0x0009;
    pub const AL_REVERB_LATE_REVERB_DELAY: i32 = 0x000A;
    pub const AL_REVERB_AIR_ABSORPTION_GAINHF: i32 = 0x000B;
    pub const AL_REVERB_ROOM_ROLLOFF_FACTOR: i32 = 0x000C;
    pub const AL_ECHO_DELAY: i32 = 0x0001;
    pub const AL_ECHO_LRDELAY: i32 = 0x0002;
    pub const AL_ECHO_DAMPING: i32 = 0x0003;
    pub const AL_ECHO_FEEDBACK: i32 = 0x0004;
    pub const AL_ECHO_SPREAD: i32 = 0x0005;
}

/// Таблица функций ядра ALC/AL. Все указатели ненулевые: загрузчик
/// отказывается собирать таблицу, если хоть один символ не найден.
// Имена полей = имена C-функций (читаются 1-в-1 с документацией OpenAL).
#[allow(non_snake_case)]
#[derive(Clone, Copy)]
pub struct Api {
    pub alcOpenDevice: unsafe extern "C" fn(*const c_char) -> *mut ALCdevice,
    pub alcCloseDevice: unsafe extern "C" fn(*mut ALCdevice) -> ALboolean,
    pub alcCreateContext: unsafe extern "C" fn(*mut ALCdevice, *const c_int) -> *mut ALCcontext,
    pub alcDestroyContext: unsafe extern "C" fn(*mut ALCcontext),
    pub alcMakeContextCurrent: unsafe extern "C" fn(*mut ALCcontext) -> ALboolean,
    pub alcGetError: unsafe extern "C" fn(*mut ALCdevice) -> ALenum,
    pub alcGetIntegerv: unsafe extern "C" fn(*mut ALCdevice, ALenum, ALsizei, *mut c_int),
    pub alcGetString: unsafe extern "C" fn(*mut ALCdevice, ALenum) -> *const c_char,
    pub alcIsExtensionPresent: unsafe extern "C" fn(*mut ALCdevice, *const c_char) -> ALboolean,

    pub alGetError: unsafe extern "C" fn() -> ALenum,
    pub alGetString: unsafe extern "C" fn(ALenum) -> *const c_char,
    pub alDistanceModel: unsafe extern "C" fn(ALenum),
    pub alDopplerFactor: unsafe extern "C" fn(c_float),
    pub alListenerf: unsafe extern "C" fn(ALenum, c_float),
    pub alListener3f: unsafe extern "C" fn(ALenum, c_float, c_float, c_float),
    pub alListenerfv: unsafe extern "C" fn(ALenum, *const c_float),
    pub alGenSources: unsafe extern "C" fn(ALsizei, *mut ALuint),
    pub alDeleteSources: unsafe extern "C" fn(ALsizei, *const ALuint),
    pub alIsSource: unsafe extern "C" fn(ALuint) -> ALboolean,
    pub alSourcef: unsafe extern "C" fn(ALuint, ALenum, c_float),
    pub alSource3f: unsafe extern "C" fn(ALuint, ALenum, c_float, c_float, c_float),
    pub alSourcefv: unsafe extern "C" fn(ALuint, ALenum, *const c_float),
    pub alSourcei: unsafe extern "C" fn(ALuint, ALenum, ALint),
    pub alSource3i: unsafe extern "C" fn(ALuint, ALenum, ALint, ALint, ALint),
    pub alSourcePlay: unsafe extern "C" fn(ALuint),
    pub alSourceStop: unsafe extern "C" fn(ALuint),
    pub alGetSourcei: unsafe extern "C" fn(ALuint, ALenum, *mut ALint),
    pub alGenBuffers: unsafe extern "C" fn(ALsizei, *mut ALuint),
    pub alDeleteBuffers: unsafe extern "C" fn(ALsizei, *const ALuint),
    pub alIsBuffer: unsafe extern "C" fn(ALuint) -> ALboolean,
    pub alBufferData: unsafe extern "C" fn(ALuint, ALenum, *const c_void, ALsizei, ALsizei),
}

/// Таблица функций EFX (ALC_EXT_EFX). Загружается отдельно: у альтернативных
/// реализаций OpenAL этих символов может не быть — это не фатально.
#[allow(non_snake_case)]
#[derive(Clone, Copy)]
pub struct EfxApi {
    pub alGenEffects: unsafe extern "C" fn(ALsizei, *mut ALuint),
    pub alDeleteEffects: unsafe extern "C" fn(ALsizei, *const ALuint),
    pub alEffecti: unsafe extern "C" fn(ALuint, ALenum, ALint),
    pub alEffectf: unsafe extern "C" fn(ALuint, ALenum, c_float),
    pub alGenAuxiliaryEffectSlots: unsafe extern "C" fn(ALsizei, *mut ALuint),
    pub alDeleteAuxiliaryEffectSlots: unsafe extern "C" fn(ALsizei, *const ALuint),
    pub alAuxiliaryEffectSloti: unsafe extern "C" fn(ALuint, ALenum, ALint),
    pub alAuxiliaryEffectSlotf: unsafe extern "C" fn(ALuint, ALenum, c_float),
    pub alGenFilters: unsafe extern "C" fn(ALsizei, *mut ALuint),
    pub alDeleteFilters: unsafe extern "C" fn(ALsizei, *const ALuint),
    pub alFilteri: unsafe extern "C" fn(ALuint, ALenum, ALint),
    pub alFilterf: unsafe extern "C" fn(ALuint, ALenum, c_float),
}

static API: OnceLock<Result<Api, String>> = OnceLock::new();
static EFX: OnceLock<Option<EfxApi>> = OnceLock::new();
/// Хэндл загруженной библиотеки — держим вечно (порядок выгрузки при Drop
/// AudioDevice не гарантирован относительно вызовов AL, надёжнее не выгружать).
static LIB_HANDLE: OnceLock<usize> = OnceLock::new();

/// Таблица функций ядра; Err — библиотека/символы не найдены (текст — в лог).
pub fn api() -> Result<&'static Api, &'static str> {
    match API.get_or_init(load_api) {
        Ok(api) => Ok(api),
        Err(e) => Err(e.as_str()),
    }
}

/// Таблица EFX; None — библиотеки нет или EFX-символы не нашлись.
pub fn efx() -> Option<&'static EfxApi> {
    if api().is_err() {
        return None;
    }
    EFX.get_or_init(load_efx).as_ref()
}

#[cfg(windows)]
fn load_library(path: &str) -> Option<usize> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = std::ffi::OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe extern "system" {
        fn LoadLibraryW(name: *const u16) -> *mut c_void;
    }
    let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
    (!handle.is_null()).then(|| handle as usize)
}

#[cfg(unix)]
fn load_library(path: &str) -> Option<usize> {
    let c = CString::new(path).ok()?;
    unsafe extern "C" {
        fn dlopen(name: *const c_char, mode: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    const RTLD_NOW: c_int = 2; // glibc и macOS совпадают
    let handle = unsafe { dlopen(c.as_ptr(), RTLD_NOW) };
    if handle.is_null() {
        None
    } else {
        Some(handle as usize)
    }
}

/// Адрес символа по хэндлу (GetProcAddress/dlsym). unsafe fn — тело считается
/// unsafe-контекстом целиком (edition 2021).
unsafe fn resolve_symbol(handle: usize, name: &std::ffi::CStr) -> Option<usize> {
    #[cfg(windows)]
    unsafe extern "system" {
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    #[cfg(unix)]
    unsafe extern "C" {
        fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    }
    let p = {
        #[cfg(windows)]
        {
            GetProcAddress(handle as *mut c_void, name.as_ptr())
        }
        #[cfg(unix)]
        {
            dlsym(handle as *mut c_void, name.as_ptr())
        }
    };
    (!p.is_null()).then(|| p as usize)
}

/// Кандидаты пути библиотеки: сначала поставка движка (запуск из корня
/// репозитория), затем стандартный поиск ОС (DLL рядом с exe, PATH).
const DLL_CANDIDATES: &[&str] = &[
    "vendor/openal-soft/OpenAL32.dll",
    "OpenAL32.dll",
    "soft_oal.dll",
    #[cfg(unix)]
    "libopenal.so.1",
    #[cfg(unix)]
    "libopenal.so",
];

fn load_api() -> Result<Api, String> {
    let mut tried = String::new();
    let mut handle = None;
    for candidate in DLL_CANDIDATES {
        match load_library(candidate) {
            Some(h) => {
                handle = Some(h);
                break;
            }
            None => tried.push_str(&format!("{candidate}; ")),
        }
    }
    let handle = handle.ok_or_else(|| {
        format!("OpenAL Soft не найдена (пробовал: {tried}— см. vendor/openal-soft/)")
    })?;
    LIB_HANDLE.set(handle).ok(); // повторная загрузка перезапишет — ok() глушит

    // Один unsafe-блок на таблицу: resolve_symbol + transmute адресов.
    unsafe {
        let need = |name: &'static std::ffi::CStr| -> Result<usize, String> {
            resolve_symbol(handle, name)
                .ok_or_else(|| format!("символ не найден: {}", name.to_string_lossy()))
        };
        Ok(Api {
            alcOpenDevice: std::mem::transmute(need(c"alcOpenDevice")?),
            alcCloseDevice: std::mem::transmute(need(c"alcCloseDevice")?),
            alcCreateContext: std::mem::transmute(need(c"alcCreateContext")?),
            alcDestroyContext: std::mem::transmute(need(c"alcDestroyContext")?),
            alcMakeContextCurrent: std::mem::transmute(need(c"alcMakeContextCurrent")?),
            alcGetError: std::mem::transmute(need(c"alcGetError")?),
            alcGetIntegerv: std::mem::transmute(need(c"alcGetIntegerv")?),
            alcGetString: std::mem::transmute(need(c"alcGetString")?),
            alcIsExtensionPresent: std::mem::transmute(need(c"alcIsExtensionPresent")?),
            alGetError: std::mem::transmute(need(c"alGetError")?),
            alGetString: std::mem::transmute(need(c"alGetString")?),
            alDistanceModel: std::mem::transmute(need(c"alDistanceModel")?),
            alDopplerFactor: std::mem::transmute(need(c"alDopplerFactor")?),
            alListenerf: std::mem::transmute(need(c"alListenerf")?),
            alListener3f: std::mem::transmute(need(c"alListener3f")?),
            alListenerfv: std::mem::transmute(need(c"alListenerfv")?),
            alGenSources: std::mem::transmute(need(c"alGenSources")?),
            alDeleteSources: std::mem::transmute(need(c"alDeleteSources")?),
            alIsSource: std::mem::transmute(need(c"alIsSource")?),
            alSourcef: std::mem::transmute(need(c"alSourcef")?),
            alSource3f: std::mem::transmute(need(c"alSource3f")?),
            alSourcefv: std::mem::transmute(need(c"alSourcefv")?),
            alSourcei: std::mem::transmute(need(c"alSourcei")?),
            alSource3i: std::mem::transmute(need(c"alSource3i")?),
            alSourcePlay: std::mem::transmute(need(c"alSourcePlay")?),
            alSourceStop: std::mem::transmute(need(c"alSourceStop")?),
            alGetSourcei: std::mem::transmute(need(c"alGetSourcei")?),
            alGenBuffers: std::mem::transmute(need(c"alGenBuffers")?),
            alDeleteBuffers: std::mem::transmute(need(c"alDeleteBuffers")?),
            alIsBuffer: std::mem::transmute(need(c"alIsBuffer")?),
            alBufferData: std::mem::transmute(need(c"alBufferData")?),
        })
    }
}

fn load_efx() -> Option<EfxApi> {
    let handle = *LIB_HANDLE.get()?;
    // Один unsafe-блок на таблицу; пропавший символ — EFX нет (это не фатально).
    unsafe {
        let need =
            |name: &'static std::ffi::CStr| -> Option<usize> { resolve_symbol(handle, name) };
        Some(EfxApi {
            alGenEffects: std::mem::transmute(need(c"alGenEffects")?),
            alDeleteEffects: std::mem::transmute(need(c"alDeleteEffects")?),
            alEffecti: std::mem::transmute(need(c"alEffecti")?),
            alEffectf: std::mem::transmute(need(c"alEffectf")?),
            alGenAuxiliaryEffectSlots: std::mem::transmute(need(c"alGenAuxiliaryEffectSlots")?),
            alDeleteAuxiliaryEffectSlots: std::mem::transmute(need(
                c"alDeleteAuxiliaryEffectSlots",
            )?),
            alAuxiliaryEffectSloti: std::mem::transmute(need(c"alAuxiliaryEffectSloti")?),
            alAuxiliaryEffectSlotf: std::mem::transmute(need(c"alAuxiliaryEffectSlotf")?),
            alGenFilters: std::mem::transmute(need(c"alGenFilters")?),
            alDeleteFilters: std::mem::transmute(need(c"alDeleteFilters")?),
            alFilteri: std::mem::transmute(need(c"alFilteri")?),
            alFilterf: std::mem::transmute(need(c"alFilterf")?),
        })
    }
}

/// Человекочитаемое имя кода ошибки AL (для warn-логов).
pub fn al_error_name(code: ALenum) -> &'static str {
    match code {
        consts::AL_NO_ERROR => "нет ошибки",
        consts::AL_INVALID_NAME => "AL_INVALID_NAME",
        consts::AL_INVALID_ENUM => "AL_INVALID_ENUM",
        consts::AL_INVALID_VALUE => "AL_INVALID_VALUE",
        consts::AL_INVALID_OPERATION => "AL_INVALID_OPERATION",
        consts::AL_OUT_OF_MEMORY => "AL_OUT_OF_MEMORY",
        _ => "неизвестный код",
    }
}

/// Человекочитаемое имя кода ошибки ALC.
pub fn alc_error_name(code: ALenum) -> &'static str {
    match code {
        consts::ALC_NO_ERROR => "нет ошибки",
        consts::ALC_INVALID_DEVICE => "ALC_INVALID_DEVICE",
        consts::ALC_INVALID_CONTEXT => "ALC_INVALID_CONTEXT",
        consts::ALC_INVALID_ENUM => "ALC_INVALID_ENUM",
        consts::ALC_INVALID_VALUE => "ALC_INVALID_VALUE",
        consts::ALC_OUT_OF_MEMORY => "ALC_OUT_OF_MEMORY",
        _ => "неизвестный код",
    }
}

#[cfg(test)]
mod tests {
    use super::consts;

    /// Контрольные точки констант против официальных заголовков — защита от
    /// опечаток при переносе (al.h/alc.h/alext.h/efx.h).
    #[test]
    fn constants_match_official_headers() {
        assert_eq!(consts::AL_POSITION, 0x1004);
        assert_eq!(consts::AL_LOOPING, 0x1007);
        assert_eq!(consts::AL_GAIN, 0x100A);
        assert_eq!(consts::AL_ORIENTATION, 0x100F);
        assert_eq!(consts::AL_PLAYING, 0x1012);
        assert_eq!(consts::AL_STOPPED, 0x1014);
        assert_eq!(consts::AL_REFERENCE_DISTANCE, 0x1020);
        assert_eq!(consts::AL_MAX_DISTANCE, 0x1023);
        assert_eq!(consts::AL_SAMPLE_OFFSET, 0x1025);
        assert_eq!(consts::ALC_CONNECTED, 0x313);
        assert_eq!(consts::AL_FORMAT_MONO_FLOAT32, 0x10010);
        assert_eq!(consts::AL_FORMAT_STEREO_FLOAT32, 0x10011);
        assert_eq!(consts::AL_DOPPLER_FACTOR, 0xC000);
        assert_eq!(consts::AL_DISTANCE_MODEL, 0xD000);
        assert_eq!(consts::AL_INVERSE_DISTANCE_CLAMPED, 0xD002);
        assert_eq!(consts::ALC_HRTF_SOFT, 0x1992);
        assert_eq!(consts::ALC_HRTF_STATUS_SOFT, 0x1993);
        assert_eq!(consts::ALC_MAX_AUXILIARY_SENDS, 0x20003);
        assert_eq!(consts::AL_AUXILIARY_SEND_FILTER, 0x20006);
        assert_eq!(consts::AL_EFFECT_REVERB, 0x0001);
        assert_eq!(consts::AL_EFFECT_ECHO, 0x0004);
        assert_eq!(consts::AL_EFFECT_EAXREVERB, 0x8000);
        assert_eq!(consts::AL_FILTER_LOWPASS, 0x0001);
        assert_eq!(consts::AL_LOWPASS_GAIN, 0x0001);
        assert_eq!(consts::AL_LOWPASS_GAINHF, 0x0002);
    }

    /// Загрузчик не паникует ни при каком раскладе: без DLL — Err с текстом,
    /// с DLL (например, установленной в системе) — Ok. Требования к тексту
    /// ошибки: не пустой и называет, ЧТО не найдено.
    #[test]
    fn api_load_does_not_panic() {
        match super::api() {
            Ok(_) => {}
            Err(e) => assert!(!e.is_empty() && e.contains("не найдена")),
        }
        // EFX поверх неудачи ядра обязан дать None, а не паниковать.
        if super::api().is_err() {
            assert!(super::efx().is_none());
        }
    }
}
