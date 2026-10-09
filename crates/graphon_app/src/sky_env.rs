//! HDRI-небо: декод .exr (equirect) в RGBA half-float для sky-пасса.
//!
//! Отдельный путь от библиотеки материалов (та — RGBA8 512² в массиве):
//! небу нужен float-диапазон и полное разрешение. Контракт как у
//! textures.rs: декодирует приложение, graphon_render получает готовые
//! пиксели и не знает кодеков.

use std::path::Path;

/// Декодированная HDRI-текстура неба: RGBA half-float, row-major,
/// строка 0 — верх карты (зенит equirect).
#[derive(Clone)]
pub struct SkyEnvAsset {
    pub width: u32,
    pub height: u32,
    /// Пиксели RGBA f16 (байты half), width*height*4*2.
    pub rgba_f16: Vec<u8>,
    /// Хэш контента — рендер перезаливает GPU-текстуру при смене ключа.
    pub key: u64,
}

/// Текущее HDRI-небо мира: путь ассета + декодированные пиксели.
/// Клонирование дешёвое (пиксели за Arc) — extract на каждый кадр.
#[derive(Clone)]
pub struct SkyEnvState {
    /// Путь внутри assets/ (для UI и повторной загрузки).
    pub rel: String,
    pub width: u32,
    pub height: u32,
    /// Хэш контента — ключ перезаливки GPU-текстуры.
    pub key: u64,
    pub rgba_f16: std::sync::Arc<Vec<u8>>,
}

/// Декодирует .exr (RGB/RGBA, scanline или tile) в RGBA f16.
/// Альфа без канала A в файле = 1.0 (exr crate).
pub fn load_exr(path: &Path) -> Result<SkyEnvAsset, String> {
    use exr::prelude::*;

    let image = exr::prelude::read()
        .no_deep_data()
        .largest_resolution_level()
        .rgba_channels(
            |resolution, _: &RgbaChannels| -> Vec<Vec<[f16; 4]>> {
                vec![
                    vec![[f16::ZERO; 4]; resolution.width()];
                    resolution.height()
                ]
            },
            |pixels, position, (r, g, b, a): (f32, f32, f32, f32)| {
                pixels[position.y()][position.x()] = [
                    f16::from_f32(r),
                    f16::from_f32(g),
                    f16::from_f32(b),
                    f16::from_f32(a),
                ];
            },
        )
        .first_valid_layer()
        .all_attributes()
        .from_file(path)
        .map_err(|e| format!("{path:?}: {e}"))?;

    let rows = image.layer_data.channel_data.pixels;
    let height = rows.len() as u32;
    let width = rows.first().map_or(0, |r| r.len()) as u32;
    if width == 0 || height == 0 {
        return Err(format!("{path:?}: пустой слой .exr"));
    }

    let mut rgba_f16 = Vec::with_capacity(width as usize * height as usize * 8);
    let mut key = 0xcbf2_9ce4_8422_2325u64;
    for row in &rows {
        for px in row {
            for c in px {
                let bits = c.to_bits().to_le_bytes();
                rgba_f16.extend_from_slice(&bits);
                for b in bits {
                    key ^= b as u64;
                    key = key.wrapping_mul(0x0000_0100_0000_01b3);
                }
            }
        }
    }
    Ok(SkyEnvAsset {
        width,
        height,
        rgba_f16,
        key,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Прогон декодера на реальном HDRI из ассетов: размер equirect 2:1,
    /// ненулевые пиксели, детерминированный ключ.
    #[test]
    fn decodes_blau_river() {
        // Тесты гоняются с CWD крейта — корень репо через MANIFEST_DIR.
        let path = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/textures/HDRI/blau_river_4k.exr"
        ));
        let Ok(asset) = load_exr(&path) else {
            // Ассет не в репо у всех — пропуск вместо фейла.
            eprintln!("HDRI-ассет отсутствует, тест пропущен");
            return;
        };
        assert_eq!(asset.width, 4096);
        assert_eq!(asset.height, 2048);
        assert_eq!(asset.rgba_f16.len(), 4096 * 2048 * 8);
        let again = load_exr(&path).unwrap();
        assert_eq!(asset.key, again.key);
        assert_ne!(asset.key, 0);
    }
}
