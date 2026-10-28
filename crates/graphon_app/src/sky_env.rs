//! HDRI-небо: декод .exr/.hdr (equirect) в RGBA half-float для sky-пасса.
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

impl SkyEnvAsset {
    /// RGBA f32 → RGBA f16 + хэш контента (общий хвост декодеров exr/hdr).
    pub fn from_f32(width: u32, height: u32, rgba_f32: &[f32]) -> SkyEnvAsset {
        use exr::prelude::f16;
        let mut rgba_f16 = Vec::with_capacity(rgba_f32.len() * 2);
        let mut key = 0xcbf2_9ce4_8422_2325u64;
        for v in rgba_f32 {
            let bits = f16::from_f32(*v).to_bits().to_le_bytes();
            rgba_f16.extend_from_slice(&bits);
            for b in bits {
                key ^= b as u64;
                key = key.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        SkyEnvAsset {
            width,
            height,
            rgba_f16,
            key,
        }
    }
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
                vec![vec![[f16::ZERO; 4]; resolution.width()]; resolution.height()]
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
/// Декод HDRI-неба по расширению: .exr (крейт exr) / .hdr (Radiance RGBE,
/// кодек hdr крейта image). Оба — линейный RGB, полный float-диапазон.
pub fn load_env(path: &Path) -> Result<SkyEnvAsset, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "exr" => load_exr(path),
        "hdr" => load_hdr(path),
        _ => Err(format!(
            "{path:?}: не HDRI-расширение (поддерживаются .exr и .hdr)"
        )),
    }
}

/// Декод .hdr (Radiance RGBE) в RGBA f16 через кодек image/hdr:
/// DynamicImage::Rgb32F → пиксели 0..∞ (небо бывает >1.0), альфа = 1.
pub fn load_hdr(path: &Path) -> Result<SkyEnvAsset, String> {
    use image::DynamicImage;
    let img = image::ImageReader::open(path)
        .map_err(|e| format!("{path:?}: {e}"))?
        .decode()
        .map_err(|e| format!("{path:?}: {e}"))?;
    let (width, height) = (img.width(), img.height());
    if width == 0 || height == 0 {
        return Err(format!("{path:?}: пустой .hdr"));
    }
    let rgba_f32: Vec<f32> = match img {
        DynamicImage::ImageRgb32F(_) => {
            let rgb = img.into_rgb32f().into_raw();
            let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
            for px in rgb.chunks_exact(3) {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 1.0]);
            }
            rgba
        }
        // Прочее (теоретически не бывает: .hdr всегда Rgb32F) — универсальный
        // конверсией в f32 RGBA.
        _ => img.into_rgba32f().into_raw(),
    };
    Ok(SkyEnvAsset::from_f32(width, height, &rgba_f32))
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

    /// Диспетчер по расширению: .hdr (Radiance RGBE) декодируется тем же
    /// контрактом (RGBA f16, ключ), значения float проходят точно.
    #[test]
    fn decodes_hdr_and_dispatches_by_ext() {
        use exr::prelude::f16;
        use image::codecs::hdr::HdrEncoder;
        use image::Rgb32FImage;
        let dir = std::env::temp_dir().join("graphon_sky_hdr_test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mini.hdr");
        // 2×2: верх — ярко-белый (значение неба > 1.0), низ — тёмный.
        let mut img = Rgb32FImage::new(2, 2);
        img.put_pixel(0, 0, image::Rgb([16.0, 16.0, 16.0]));
        img.put_pixel(1, 0, image::Rgb([16.0, 16.0, 16.0]));
        img.put_pixel(0, 1, image::Rgb([0.1, 0.2, 0.3]));
        img.put_pixel(1, 1, image::Rgb([0.1, 0.2, 0.3]));
        let pxs: Vec<image::Rgb<f32>> = img.pixels().map(|p| *p).collect();
        HdrEncoder::new(std::fs::File::create(&path).unwrap())
            .encode(&pxs, 2, 2)
            .unwrap();
        // По расширению — через load_env.
        let a = load_env(&path).expect(".hdr декодируется");
        assert_eq!((a.width, a.height), (2, 2));
        assert_eq!(a.rgba_f16.len(), 2 * 2 * 4 * 2);
        // Верхняя строка (зенит) — яркость >1 сохранена в f16: 16.0 = 0x4C00.
        let top = &a.rgba_f16[0..8];
        assert_eq!(&top[4..6], &[0x00, 0x4C], "16.0 в le f16");
        // Нижняя строка — точное значение компоненты.
        let bottom = &a.rgba_f16[16..24];
        let g = f16::from_bits(u16::from_le_bytes([bottom[2], bottom[3]]));
        assert!((g.to_f32() - 0.2).abs() < 1e-3, "G=0.2, получено {g}");
        // Чужое расширение — внятная ошибка.
        assert!(load_env(&dir.join("x.png")).is_err());
        // Ключ детерминирован.
        assert_eq!(a.key, load_env(&path).unwrap().key);
        std::fs::remove_dir_all(&dir).ok();
    }
}
