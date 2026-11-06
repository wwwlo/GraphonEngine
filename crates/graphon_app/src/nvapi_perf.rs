//! NvAPI: «Предпочтителен режим максимальной производительности» для своего
//! exe (аналог NVIDIA Control Panel → «Режим управления электропитанием»).
//!
//! Зачем: драйвер NVIDIA под нагрузкой редактора застревает в P5 (~780 из
//! 3150 МГц) — утилизация 30-40% кажется ему «лёгкой», а низкие частоты
//! держат кадр длинным (смок 144 fps → 15 fps на том же бинаре). Профиль
//! DRS пишется один раз на запуск и живёт в настройках драйвера; эффект
//! вступает в силу со следующего запуска процесса.
//!
//! nvapi64.dll грузится динамически (LoadLibraryW + nvapi_QueryInterface),
//! структуры зеркалят nvapi.h; отсутствие NVIDIA/библиотеки — норма
//! (информационный лог, не ошибка).

use std::ffi::c_void;

type NvU32 = u32;
type Status = i32;
const OK: Status = 0;
/// Приложение ещё не привязано к профилю — штатная ветка первого запуска.
/// Подтверждено драйвером-оракулом: -166 (а -163 — это PROFILE_NOT_FOUND,
/// их путаница вечно ломает эту ветку).
const EXECUTABLE_NOT_FOUND: Status = -166;
/// Запись защищённого параметра без прав администратора (подтверждено
/// эмпирически на «Power management mode»).
const ADMIN_REQUIRED: Status = -137;

/// Идентификаторы интерфейсов NvAPI (таблица QueryInterface, публично
/// известные значения — совпадают в nvapi-sys/NvAPIWrapper/Inspector).
const NVAPI_INITIALIZE: NvU32 = 0x0150E828;
const NVAPI_UNLOAD: NvU32 = 0xD22BDD7E;
const DRS_CREATE_SESSION: NvU32 = 0x0694D52E;
const DRS_DESTROY_SESSION: NvU32 = 0xDAD9CFF8;
const DRS_LOAD_SETTINGS: NvU32 = 0x375DBD6B;
const DRS_SAVE_SETTINGS: NvU32 = 0xFCBC7E14;
const DRS_FIND_PROFILE_BY_NAME: NvU32 = 0x7E4A9A0B;
const DRS_CREATE_PROFILE: NvU32 = 0xCC176068;
const DRS_FIND_APPLICATION_BY_NAME: NvU32 = 0xEEE566B2;
const DRS_CREATE_APPLICATION: NvU32 = 0x4347A9DE;
const DRS_SET_SETTING: NvU32 = 0x577DD202;

/// «Power management mode» из панели NVIDIA. Классический id 0x1057EB71
/// на этом драйвере депрекирован: SetSetting возвращает OK, но при
/// SaveSettings значение выбрасывается (проверено дампом nvdrsdb1.bin —
/// записи нет). Рабочий id текущего поколения драйверов — 0x105C5CFF
/// (histogram по базе: 657 игровых профилей = 1 «макс. производительность»,
/// 3770 = 0 по умолчанию).
const SETTING_POWER_MANAGEMENT_MODE: NvU32 = 0x105C5CFF;
/// 0 — «Оптимальный», 1 — «Предпочтителен режим максимальной производительности».
const PREFER_MAXIMUM_PERFORMANCE: NvU32 = 1;

/// Имя профиля DRS редактора (виден в NVIDIA Control Panel).
const PROFILE_NAME: &str = "GraphonEngine";

/// NvAPI_UNICODE_STRING_MAX = 2048 (wchar-кодовые единицы).
#[repr(C)]
struct UnicodeString([u16; 2048]);

impl UnicodeString {
    /// utf-16 без терминатора: хвост массива уже нулевой.
    fn from_str(s: &str) -> Self {
        let mut out = Self([0u16; 2048]);
        for (dst, ch) in out.0.iter_mut().zip(s.encode_utf16()) {
            *dst = ch;
        }
        out
    }
}

/// NVDRS_APPLICATION_V1 (nvapi.h): version, isPredefined, appName,
/// userFriendlyName, launcher = 4 + 4 + 3×4096 = 12296 байт (кратно 8,
/// хвостовой паддинг НЕ нужен — иначе -9). Поля fileInFolder (V2),
/// isCommandLine/isMetro (V3), commandLine (V4) не используем: драйверу
/// достаточно V1 (probe: 12296|1<<16 → -166 = не найдено, т.е. структура
/// принята).
#[repr(C)]
struct DrsApplication {
    version: NvU32,
    is_predefined: NvU32,
    app_name: UnicodeString,
    friendly_name: UnicodeString,
    launcher_name: UnicodeString,
}

/// NVDRS_PROFILE: version, имя, gpuSupport и хвост isPredefined /
/// numberOfApplications / numberOfSettings. Драйвер требует
/// MAKE_NVAPI_VERSION(NVDRS_PROFILE_V1, 1) = sizeof | (1 << 16), где
/// sizeof = 4 + 4096 + 4×4 = 4116 (макс. выравнивание членов — 4, паддинга
/// до 8 НЕТ — иначе драйвер отвечает -9 INCOMPATIBLE_STRUCT_VERSION).
#[repr(C)]
struct DrsProfile {
    version: NvU32,
    name: UnicodeString,
    gpu_support: NvU32,
    is_predefined: NvU32,
    num_applications: NvU32,
    num_settings: NvU32,
}

/// NVDRS_SETTING_UNION: max(binary[4096] + u32-длина, wz[2048]·2) = 4100 Б
/// (NvApiDriverSettings.h; probe: слоты по 4100 → sizeof=12320 принят).
/// u32-значение лежит в первых четырёх байтах слота.
#[repr(C)]
#[derive(Clone, Copy)]
struct SettingValue {
    bytes: [u8; 4100],
}

impl SettingValue {
    fn from_u32(v: NvU32) -> Self {
        let mut out = SettingValue { bytes: [0; 4100] };
        out.bytes[..4].copy_from_slice(&v.to_ne_bytes());
        out
    }
}

/// NVDRS_SETTING_V1 (nvapi.h): version, settingName, settingId, settingType,
/// settingLocation, isCurrentPredefined, isPredefinedValid и два значения
/// union по 4100 → 4 + 4096 + 5×4 + 8200 = 12320 байт (драйвер требует
/// ровно 12320: probe 12320 → OK, 12316/12324 → -9; dword-значение лежит
/// в первых 4 байтах слота current_value).
#[repr(C)]
struct DrsSetting {
    version: NvU32,
    name: UnicodeString,
    setting_id: NvU32,
    /// NVDRS_DWORD_TYPE.
    setting_type: NvU32,
    /// NVDRS_APPLICATION_PROFILE_LOCATION.
    setting_location: NvU32,
    is_current_predefined: NvU32,
    is_predefined_valid: NvU32,
    predefined_value: SettingValue,
    current_value: SettingValue,
}

type QueryInterfaceFn = unsafe extern "system" fn(NvU32) -> *mut c_void;
type FnNoArgs = unsafe extern "system" fn() -> Status;
type FnSession = unsafe extern "system" fn(*mut *mut c_void) -> Status;
type FnHandle = unsafe extern "system" fn(*mut c_void) -> Status;
type FnFindProfile =
    unsafe extern "system" fn(*mut c_void, *const UnicodeString, *mut *mut c_void) -> Status;
type FnCreateProfile =
    unsafe extern "system" fn(*mut c_void, *mut DrsProfile, *mut *mut c_void) -> Status;
/// NvAPI_DRS_FindApplicationByName:
/// (session, appName, hProfile* OUT, application* IN/OUT) — порядок как в
/// nvapi.h/dxvk-nvapi. Четвёртый аргумент обязателен: драйвер пишет хэндл
/// профиля-владельца (без него r9 = мусор → access violation).
type FnFindApplication = unsafe extern "system" fn(
    *mut c_void,
    *const UnicodeString,
    *mut *mut c_void,
    *mut DrsApplication,
) -> Status;
type FnCreateApplication =
    unsafe extern "system" fn(*mut c_void, *mut c_void, *mut DrsApplication) -> Status;
type FnSetSetting = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut DrsSetting) -> Status;

/// MAKE_NVAPI_VERSION(тип, 1): sizeof | (1 << 16).
const fn ver(size: usize) -> NvU32 {
    (size as NvU32) | (1 << 16)
}

/// Ставит «максимальную производительность» для текущего exe в профиле DRS
/// «GraphonEngine». Логирует результат сам; паники и падения исключены —
/// любые сбои NvAPI сводятся к информационному сообщению.
pub fn prefer_maximum_performance() {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            log::info!("NvAPI: пропуск — не узнал имя exe: {e}");
            return;
        }
    };
    let exe_name = exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    match set_prefer_maximum_performance(&exe_name) {
        Ok(()) => log::info!(
            "NvAPI: «максимальная производительность» установлена для {exe_name} \
             (профиль «{PROFILE_NAME}»; действует со следующего запуска)"
        ),
        Err((reason, code)) => {
            log::info!("NvAPI: пропуск ({reason}, код {code})");
        }
    }
}

fn set_prefer_maximum_performance(exe_name: &str) -> Result<(), (&'static str, Status)> {
    unsafe {
        // nvapi64.dll — только x64-сборка движка; 32-битной нет в природе.
        let name: Vec<u16> = "nvapi64.dll\0".encode_utf16().collect();
        let lib = windows_sys::Win32::System::LibraryLoader::LoadLibraryW(name.as_ptr());
        if lib.is_null() {
            return Err(("nvapi64.dll не найдена — нет драйвера NVIDIA", 0));
        }
        let qi_ptr = windows_sys::Win32::System::LibraryLoader::GetProcAddress(
            lib,
            c"nvapi_QueryInterface".as_ptr() as *const u8,
        );
        let Some(qi_ptr) = qi_ptr else {
            return Err(("в nvapi64.dll нет nvapi_QueryInterface", 0));
        };
        let qi: QueryInterfaceFn = std::mem::transmute(qi_ptr);

        macro_rules! need {
            ($id:expr, $ty:ty) => {{
                let p = qi($id);
                if p.is_null() {
                    return Err(("интерфейс NvAPI недоступен", $id as i32));
                }
                std::mem::transmute::<*mut c_void, $ty>(p)
            }};
        }

        if need!(NVAPI_INITIALIZE, FnNoArgs)() != OK {
            return Err(("NvAPI_Initialize не удался", 0));
        }

        let result = drs_apply(
            exe_name,
            need!(DRS_CREATE_SESSION, FnSession),
            need!(DRS_DESTROY_SESSION, FnHandle),
            need!(DRS_LOAD_SETTINGS, FnHandle),
            need!(DRS_SAVE_SETTINGS, FnHandle),
            need!(DRS_FIND_PROFILE_BY_NAME, FnFindProfile),
            need!(DRS_CREATE_PROFILE, FnCreateProfile),
            need!(DRS_FIND_APPLICATION_BY_NAME, FnFindApplication),
            need!(DRS_CREATE_APPLICATION, FnCreateApplication),
            need!(DRS_SET_SETTING, FnSetSetting),
        );

        need!(NVAPI_UNLOAD, FnNoArgs)();
        result
    }
}

/// Сессия DRS: найти/создать профиль, найти/создать приложение, записать
/// параметр, сохранить настройки драйвера.
#[allow(clippy::too_many_arguments)]
unsafe fn drs_apply(
    exe_name: &str,
    create_session: FnSession,
    destroy_session: FnHandle,
    load_settings: FnHandle,
    save_settings: FnHandle,
    find_profile: FnFindProfile,
    create_profile: FnCreateProfile,
    find_application: FnFindApplication,
    create_application: FnCreateApplication,
    set_setting: FnSetSetting,
) -> Result<(), (&'static str, Status)> {
    let mut session: *mut c_void = std::ptr::null_mut();
    let st = create_session(&mut session);
    if st != OK {
        return Err(("DRS-сессия не создалась", st));
    }
    let close = || {
        destroy_session(session);
    };

    if load_settings(session) != OK {
        close();
        return Err(("настройки драйвера не загрузились", 0));
    }

    // Профиль: найти по имени, при отсутствии — создать.
    let profile_name = UnicodeString::from_str(PROFILE_NAME);
    let mut profile: *mut c_void = std::ptr::null_mut();
    let st_find = find_profile(session, &profile_name, &mut profile);
    if st_find != OK {
        let mut new_profile = DrsProfile {
            version: ver(std::mem::size_of::<DrsProfile>()),
            name: profile_name,
            gpu_support: 0,
            is_predefined: 0,
            num_applications: 0,
            num_settings: 0,
        };
        log::debug!(
            "NvAPI: профиль не найден (код {st_find}), создание: sizeof(profile)={} version={:#x}",
            std::mem::size_of::<DrsProfile>(),
            new_profile.version
        );
        let st = create_profile(session, &mut new_profile, &mut profile);
        if st != OK {
            close();
            return Err(("профиль DRS не создался", st));
        }
    }

    // Приложение: по имени exe; на первом запуске привязываем сами.
    // find отдаёт хэндл профиля-владельца через 3-й аргумент.
    let app_name = UnicodeString::from_str(exe_name);
    let mut app = DrsApplication {
        version: ver(std::mem::size_of::<DrsApplication>()),
        is_predefined: 0,
        app_name: UnicodeString::from_str(exe_name),
        friendly_name: UnicodeString([0; 2048]),
        launcher_name: UnicodeString([0; 2048]),
    };
    let mut app_profile: *mut c_void = std::ptr::null_mut();
    let st = find_application(session, &app_name, &mut app_profile, &mut app);
    if st == EXECUTABLE_NOT_FOUND {
        let st = create_application(session, profile, &mut app);
        if st != OK {
            close();
            return Err(("exe не привязался к профилю", st));
        }
    } else if st != OK {
        close();
        return Err(("поиск приложения не удался", st));
    }

    // «Power management mode» = «Prefer maximum performance». Запись этого
    // параметра требует прав администратора: без них драйвер отвечает
    // -137 INVALID_USER_PRIVILEGE. Профиль и привязка exe создаются и без
    // прав; значение достаточно записать один раз (DRS-профиль живёт в
    // настройках драйвера) — запуск редактора от админа однократно.
    let mut setting = DrsSetting {
        version: ver(std::mem::size_of::<DrsSetting>()),
        name: UnicodeString([0; 2048]),
        setting_id: SETTING_POWER_MANAGEMENT_MODE,
        setting_type: 0,     // NVDRS_DWORD_TYPE
        setting_location: 0, // NVDRS_APPLICATION_PROFILE_LOCATION
        is_current_predefined: 0,
        is_predefined_valid: 0,
        predefined_value: SettingValue::from_u32(0),
        current_value: SettingValue::from_u32(PREFER_MAXIMUM_PERFORMANCE),
    };
    let st = set_setting(session, profile, &mut setting);
    if st == ADMIN_REQUIRED {
        close();
        return Err((
            "значение не записано — нужны права администратора (профиль и \
             привязка exe сохранены; один раз запустите редактор от админа)",
            st,
        ));
    }
    if st != OK {
        close();
        return Err(("параметр не записался", st));
    }
    if save_settings(session) != OK {
        close();
        return Err(("настройки драйвера не сохранились", 0));
    }

    close();
    Ok(())
}

#[cfg(test)]
mod tests {
    /// Раскладки структур DRS сверены с драйвером-оракулом (probe-матрица
    /// 2026-11-06): версия кодируется sizeof|(1<<16), драйвер принимает
    /// ровно эти sizeof. Регрессия раскладок = -9 INCOMPATIBLE_STRUCT_VERSION
    /// в рантайме, поэтому размеры зашиты тестом.
    #[test]
    fn drs_struct_sizes_match_driver() {
        use super::*;
        assert_eq!(std::mem::size_of::<DrsProfile>(), 4116);
        assert_eq!(std::mem::size_of::<DrsApplication>(), 12296);
        assert_eq!(std::mem::size_of::<DrsSetting>(), 12320);
        assert_eq!(std::mem::size_of::<SettingValue>(), 4100);
        assert_eq!(ver(4116), 4116 | (1 << 16));
    }

    /// Прогон записи DRS-профиля с печатью ТОЧНОЙ причины/кода сбоя
    /// (в рантайме она теряется в логе). Сторонний эффект — реальная
    /// запись в настройки драйвера; поэтому #[ignore], гонять вручную:
    /// cargo test -p graphon_app --lib nvapi -- --ignored --nocapture
    /// Без прав администратора упадёт на -137 (значение не запишется,
    /// но профиль и привязка exe сохранятся).
    #[test]
    #[ignore]
    fn drs_write_diagnostic() {
        match super::set_prefer_maximum_performance("graphon_app.exe") {
            Ok(()) => println!("DRS: запись профиля OK"),
            Err((reason, code)) => println!("DRS: запись НЕ УДАЛАСЬ — {reason}, код {code}"),
        }
    }
}
