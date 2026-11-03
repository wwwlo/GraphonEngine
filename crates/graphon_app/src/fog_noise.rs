//! Шум тумана: декод PNG в luma8 для fog_scatter.
//!
//! Отдельный путь от библиотеки материалов (та — sRGB-набор слоёв 512²):
//! шуму нужен линейный одиночный канал и тайлинг Repeat. Контракт как у
//! sky_env.rs: декодирует приложение, graphon_render получает готовые
//! пиксели и не знает кодеков.

use std::path::Path;

/// Декодированная текстура шума: luma8, row-major, строка 0 — z минимальный.
/// Клонирование дешёвое (пиксели за Arc) — extract на каждый кадр.
#[derive(Clone)]
pub struct FogNoiseState {
    /// Путь внутри assets/ (для UI и записи в .ges).
    pub rel: String,
    pub width: u32,
    pub height: u32,
    /// Хэш контента — ключ перезаливки GPU-текстуры (ensure_fog_noise).
    pub key: u64,
    pub gray8: std::sync::Arc<Vec<u8>>,
}

/// Декодирует PNG (любой канальности — сводим к luma) в luma8 + хэш.
pub fn load_fog_noise(path: &Path) -> Result<FogNoiseState, String> {
    let img = image::open(path).map_err(|e| format!("{path:?}: {e}"))?;
    let gray = img.to_luma8();
    let (width, height) = gray.dimensions();
    if width == 0 || height == 0 {
        return Err(format!("{path:?}: пустое изображение"));
    }
    // FNV-1a по пикселям — тот же профиль, что у sky_env.
    let mut key = 0xcbf2_9ce4_8422_2325u64;
    for b in gray.as_raw() {
        key ^= *b as u64;
        key = key.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let rel = path
        .to_string_lossy()
        .replace('\\', "/")
        .trim_start_matches("assets/")
        .to_string();
    Ok(FogNoiseState {
        rel,
        width,
        height,
        key,
        gray8: std::sync::Arc::new(gray.into_raw()),
    })
}
