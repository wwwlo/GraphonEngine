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

// === Equirect-окружения нод «Окружение (equirect)» (SG26f) ================

/// Слой массива sg_env_tex: путь + пиксели целевого размера (рендер
/// заливает по ключу, как HDRI-небо).
#[derive(Clone)]
pub struct SgEnvLayer {
    pub rel: String,
    pub key: u64,
    pub width: u32,
    pub height: u32,
    pub rgba_f16: std::sync::Arc<Vec<u8>>,
}

/// Реестр окружений шейдер-графов: ленивая загрузка по пути (декод +
/// билинейный ресемпл до SG_ENV_WIDTH×HEIGHT), плотная раскладка по слоям.
/// Ёмкость фиксирована ([`graphon_render::textures::SG_ENV_LAYERS`]) —
/// переполнение: warn один раз, путь кэшируется в failed (None → чёрный
/// слой 0). Без лени повторных декодов: extract звонит каждый кадр.
#[derive(Default)]
pub struct SgEnvRegistry {
    pub layers: Vec<SgEnvLayer>,
    failed: std::collections::HashSet<String>,
    overflow_warned: bool,
}

impl SgEnvRegistry {
    pub fn id_of(&self, rel: &str) -> Option<u32> {
        self.layers
            .iter()
            .position(|l| l.rel == rel)
            .map(|i| i as u32)
    }

    pub fn names(&self) -> Vec<String> {
        self.layers.iter().map(|l| l.rel.clone()).collect()
    }

    /// Remove decoded environments that no retained graph references.
    /// Callers must invalidate baked shader identities after compaction.
    /// Failed capacity lookups are retried once slots become available.
    pub(crate) fn retire_unused(&mut self, paths: &std::collections::BTreeSet<String>) -> usize {
        self.retire_unused_with_fixed_prefix(paths, 0)
    }

    /// Numeric WGSL references require stable indices. Keep that fixed prefix
    /// and compact only the tail, whose typed graph references are rebaked.
    pub(crate) fn retire_unused_with_fixed_prefix(
        &mut self,
        paths: &std::collections::BTreeSet<String>,
        fixed_prefix: usize,
    ) -> usize {
        let before = self.layers.len();
        let mut index = 0;
        self.layers.retain(|layer| {
            let keep = index < fixed_prefix || paths.contains(&layer.rel);
            index += 1;
            keep
        });
        let removed = before - self.layers.len();
        if removed > 0 {
            self.failed.clear();
            self.overflow_warned = false;
        }
        removed
    }

    /// Слияние чужого реестра (мультисцена, аддитивная загрузка): слои,
    /// отсутствующие по rel, переносятся в конец; ёмкость та же —
    // переполнение предупреждается один раз (как у ensure).
    pub fn merge_from(&mut self, other: &SgEnvRegistry) {
        for layer in &other.layers {
            if self.id_of(&layer.rel).is_none() {
                if self.layers.len() >= graphon_render::textures::SG_ENV_LAYERS {
                    if !self.overflow_warned {
                        self.overflow_warned = true;
                        log::warn!(
                            "окружений больше {} — лишние рисуют чёрный слой",
                            graphon_render::textures::SG_ENV_LAYERS
                        );
                    }
                    break;
                }
                self.layers.push(layer.clone());
            }
        }
        for rel in &other.failed {
            self.failed.insert(rel.clone());
        }
    }

    /// Снапшоты слоёв для RenderSnapshot (рентер заливает сменившиеся ключи).
    pub fn snapshots(&self) -> Vec<graphon_render::snapshot::SgEnvLayerSnapshot> {
        self.layers
            .iter()
            .map(|l| graphon_render::snapshot::SgEnvLayerSnapshot {
                key: l.key,
                width: l.width,
                height: l.height,
                rgba_f16: l.rgba_f16.clone(),
            })
            .collect()
    }

    /// Слой по пути, загружая файл при первом обращении. None — нет файла,
    /// не HDRI-расширение или слои кончились.
    pub fn ensure(&mut self, rel: &str) -> Option<u32> {
        if let Some(id) = self.id_of(rel) {
            return Some(id);
        }
        if self.failed.contains(rel) {
            return None;
        }
        let path = std::path::Path::new("assets").join(rel);
        let asset = match load_env(&path) {
            Ok(a) => a,
            Err(e) => {
                log::warn!("окружение «{rel}»: {e}");
                self.failed.insert(rel.to_string());
                return None;
            }
        };
        if self.layers.len() >= graphon_render::textures::SG_ENV_LAYERS {
            if !self.overflow_warned {
                self.overflow_warned = true;
                log::warn!(
                    "окружений больше {} — лишние рисуют чёрный слой",
                    graphon_render::textures::SG_ENV_LAYERS
                );
            }
            self.failed.insert(rel.to_string());
            return None;
        }
        let asset = resample_env(
            asset,
            graphon_render::textures::SG_ENV_WIDTH,
            graphon_render::textures::SG_ENV_HEIGHT,
        );
        self.layers.push(SgEnvLayer {
            rel: rel.to_string(),
            key: asset.key,
            width: asset.width,
            height: asset.height,
            rgba_f16: std::sync::Arc::new(asset.rgba_f16),
        });
        Some((self.layers.len() - 1) as u32)
    }
}

/// Билинейный ресемпл equirect до целевого размера (f16 → f32 → f16;
/// билиней по площадке — для env-отражений достаточно, а дешевле area-average).
fn resample_env(asset: SkyEnvAsset, w: u32, h: u32) -> SkyEnvAsset {
    use exr::prelude::f16;
    if asset.width == w && asset.height == h {
        return asset;
    }
    let sw = asset.width as usize;
    let sh = asset.height as usize;
    let src: Vec<f32> = asset
        .rgba_f16
        .chunks_exact(2)
        .map(|b| f16::from_le_bytes([b[0], b[1]]).to_f32())
        .collect();
    let mut out = vec![0.0f32; w as usize * h as usize * 4];
    for y in 0..h as usize {
        // Центры пикселей; v отражается на границах (кламп, не wrap).
        let gy = ((y as f32 + 0.5) * sh as f32 / h as f32 - 0.5).clamp(0.0, (sh - 1) as f32);
        let y0 = gy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let fy = gy - y0 as f32;
        for x in 0..w as usize {
            let gx = ((x as f32 + 0.5) * sw as f32 / w as f32 - 0.5).clamp(0.0, (sw - 1) as f32);
            let x0 = gx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let fx = gx - x0 as f32;
            for c in 0..4 {
                let p00 = src[(y0 * sw + x0) * 4 + c];
                let p10 = src[(y0 * sw + x1) * 4 + c];
                let p01 = src[(y1 * sw + x0) * 4 + c];
                let p11 = src[(y1 * sw + x1) * 4 + c];
                out[(y * w as usize + x) * 4 + c] =
                    (p00 * (1.0 - fx) + p10 * fx) * (1.0 - fy) + (p01 * (1.0 - fx) + p11 * fx) * fy;
            }
        }
    }
    SkyEnvAsset::from_f32(w, h, &out)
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

#[cfg(test)]
mod alife_env_residency_tests {
    use super::*;
    #[test]
    fn release_decoded_environment_and_reuse_capacity() {
        let mut registry = SgEnvRegistry::default();
        for (i, name) in ["a.hdr", "b.hdr", "c.hdr"].into_iter().enumerate() {
            registry.layers.push(SgEnvLayer {
                rel: name.into(),
                key: i as u64 + 1,
                width: 1,
                height: 1,
                rgba_f16: std::sync::Arc::new(vec![0; 8]),
            });
        }
        registry.failed.insert("d.hdr".into());
        registry.overflow_warned = true;
        assert_eq!(
            registry.retire_unused(&std::collections::BTreeSet::from(["b.hdr".to_owned()])),
            2
        );
        assert_eq!(registry.id_of("b.hdr"), Some(0));
        assert_eq!(registry.id_of("a.hdr"), None);
        assert!(registry.failed.is_empty());
        assert!(!registry.overflow_warned);
    }
}
