//! Шрифты редактора (R6): IBM Plex Sans вместо дефолтного Ubuntu-Light
//! (ближе к масштабу маркетинговых редакторов — Unreal/Unity), JetBrains
//! Mono для моноширинного кода (поиск, YAML, WGSL), Noto Sans Symbols 2 —
//! «✓ ⚠ ✕» тостов и прочие символы, которых нет в базовых шрифтах.
//!
//! Загрузка через [`egui::Context::add_font`] (`FontInsert`) — до первого
//! кадра, один раз за сессию. Ретина отдельно не настраивается: egui
//! растеризует по фактическому pixels_per_point. Лицензии — OFL; файлы
//! вшиты в бинарник (assets/fonts, лицензионный текст рядом).
//!
//! Приоритеты: Plex и JetBrains — Highest (впереди дефолтной семьи);
//! Noto — Lowest (в хвосту, как дополнение набора символов). Ubuntu-Light
//! оставляем в списке фолбэком — по уже отрисованным кириллическим глифам
//! поведение не меняется.

use egui::epaint::text::{FontData, FontInsert, FontPriority, InsertFontFamily};
use egui::text::FontFamily;

/// Однократная установка шрифтов на контекст (replace по тем же именам —
/// атлас пересобирается, потому точки вызова держим ровно одну: new).
pub fn install(ctx: &egui::Context) {
    ctx.add_font(FontInsert::new(
        "ibm_plex_sans",
        FontData::from_static(include_bytes!("../../assets/fonts/IBMPlexSans-Regular.ttf")),
        vec![InsertFontFamily {
            family: FontFamily::Proportional,
            priority: FontPriority::Highest,
        }],
    ));
    ctx.add_font(FontInsert::new(
        "jetbrains_mono",
        FontData::from_static(include_bytes!(
            "../../assets/fonts/JetBrainsMono-Regular.ttf"
        )),
        vec![InsertFontFamily {
            family: FontFamily::Monospace,
            priority: FontPriority::Highest,
        }],
    ));
    ctx.add_font(FontInsert::new(
        "noto_symbols",
        FontData::from_static(include_bytes!(
            "../../assets/fonts/NotoSansSymbols2-Regular.ttf"
        )),
        vec![
            InsertFontFamily {
                family: FontFamily::Proportional,
                priority: FontPriority::Lowest,
            },
            InsertFontFamily {
                family: FontFamily::Monospace,
                priority: FontPriority::Lowest,
            },
        ],
    ));
}
