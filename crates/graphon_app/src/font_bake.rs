//! Офлайн-тул MSDF-шрифтов UI (волна 3 текста, docs/ui.md): TTF →
//! `.gtex`-атлас плашек + чанк `GFNT` (tex_codec). Гоняется бином
//! `font_bake` и юнит-тестами; генерация редкая (смена набора глифов/кегля
//! плашки), поэтому чистый Rust glyphux — без C++-тулчейна msdfgen.
//!
//! Плашка = квадрат `plate_px`²: глиф вписан в рамку `plate_px − px_range`
//! (поля дорисовываются на px_range за контур — запас под билинейную
//! фильтрацию), поля — RGB (msdfgen-совместимые, median > 0.5 внутри),
//! альфа 255, srgb = false (данные, не цвет).

use glyphux::io::font::{Font, FontScaling};
use glyphux::{
    edge_coloring_simple, generate_msdf_prepared, Bitmap, GeneratorConfig, PreparedShape,
    Projection, Range, Shape, Transform, Vec2, DEFAULT_ANGLE_THRESHOLD,
};
use std::path::Path;

/// Набор по умолчанию: printable ASCII + кириллица (Windows-1251-совместимый
/// рабочий диапазон UI).
pub fn default_charset() -> Vec<char> {
    let mut cs: Vec<char> = (32u8..127u8).map(|c| c as char).collect();
    cs.push('Ё');
    cs.extend('А'..='Я');
    cs.extend('а'..='я');
    cs.push('ё');
    cs
}

/// Параметры выпечки.
#[derive(Clone, Copy, Debug)]
pub struct BakeOptions {
    /// Сторона плашки, px.
    pub plate_px: u32,
    /// Дистанс-рендж на плашке, px (запас поля за контур).
    pub px_range: f64,
}

impl Default for BakeOptions {
    fn default() -> Self {
        Self {
            plate_px: 48,
            px_range: 4.0,
        }
    }
}

/// Итог выпечки (для тестов — без записи на диск).
pub struct BakedFont {
    pub image: crate::tex_codec::GtexImage,
    pub plate_px: u32,
    pub glyphs: Vec<crate::tex_codec::GtexGlyph>,
}

/// Сгенерировать MSDF-шрифт из TTF-данных.
pub fn bake_font(ttf: &[u8], charset: &[char], opts: BakeOptions) -> Result<BakedFont, String> {
    let font = Font::from_bytes(ttf, 0, FontScaling::EmNormalized)
        .map_err(|e| format!("разбор TTF: {e}"))?;
    let plate = opts.plate_px as usize;
    let frame = opts.plate_px as f64 - opts.px_range;
    if frame <= 0.0 {
        return Err("plate_px должен быть больше px_range".into());
    }
    // Плашка глифа: outline → shape → нормализация/раскраска рёбер → MSDF.
    struct Plate {
        glyph: crate::tex_codec::GtexGlyph,
        rgba: Vec<u8>,
    }
    let mut plates: Vec<Plate> = Vec::new();
    for &c in charset {
        let g = match font.glyph(c) {
            Ok(g) => g,
            Err(_) => continue, // глифа нет в шрифте — пропуск
        };
        let mut shape: Shape = g.shape;
        if shape.contours.is_empty() {
            continue; // пробел и пр. — метрики из TTF берёт шейпер
        }
        shape.normalize();
        edge_coloring_simple(&mut shape, DEFAULT_ANGLE_THRESHOLD, 0);
        let b = shape.bounds();
        let (w, h) = (b.width(), b.height());
        if w <= 0.0 || h <= 0.0 {
            continue;
        }
        // Как в glyphux bench: вписать bounds в рамку, центрировать,
        // дистанс-рендж px_range plate px → shape units.
        let scale = frame / w.max(h);
        let tr = Vec2::new(
            -b.left + (frame / scale - w) / 2.0 + 0.5 * opts.px_range / scale,
            -b.bottom + (frame / scale - h) / 2.0 + 0.5 * opts.px_range / scale,
        );
        let proj = Projection::uniform(scale, tr);
        let range = Range::symmetric(opts.px_range / scale);
        let mut bitmap = Bitmap::<3>::new(plate as u32, plate as u32);
        generate_msdf_prepared(
            &mut bitmap,
            &PreparedShape::new(&shape),
            &Transform::new(proj, range),
            &GeneratorConfig::default(),
        );
        // Контур в плашке, plate px, y-down (image order). Проекция glyphux
        // выдаёт непрерывные image-координаты (центр текселя в n+0.5 — та же
        // система, что у uv/билинейного сэмплера: u = c/side); инверсия y-up
        // → y-down: c_y = plate − t. Без поправок на полпикселя.
        let t_min = proj.project(Vec2::new(b.left, b.bottom));
        let t_max = proj.project(Vec2::new(b.right, b.top));
        let inner = [
            t_min.x as f32,
            (plate as f64 - t_max.y) as f32,
            t_max.x as f32,
            (plate as f64 - t_min.y) as f32,
        ];
        // RGBA: поля из f32 [0,1], альфа 255.
        let px = bitmap.to_u8();
        let mut rgba = Vec::with_capacity(plate * plate * 4);
        for px3 in px.chunks_exact(3) {
            rgba.extend_from_slice(&[px3[0], px3[1], px3[2], 255]);
        }
        plates.push(Plate {
            glyph: crate::tex_codec::GtexGlyph {
                glyph_id: g.glyph_id,
                codepoint: c as u32,
                plate: [0, 0, 0, 0], // после раскладки
                inner,
                bounds: [b.left as f32, b.bottom as f32, b.right as f32, b.top as f32],
                advance: g.advance as f32,
                range_em: range.width() as f32,
            },
            rgba,
        });
    }
    if plates.is_empty() {
        return Err("ни один глиф не сгенерировался (пустой charset?)".into());
    }
    // Раскладка полками: плашки квадратные, в ряд до исчерпания ширины.
    let side = atlas_side(plates.len(), opts.plate_px);
    let per_row = (side / opts.plate_px) as usize;
    let mut image = vec![0u8; (side * side * 4) as usize];
    for (i, p) in plates.iter_mut().enumerate() {
        let (cx, cy) = ((i % per_row) as u32, (i / per_row) as u32);
        let [x, y] = [cx * opts.plate_px, cy * opts.plate_px];
        for row in 0..opts.plate_px {
            let dst = (((y + row) * side + x) * 4) as usize;
            let src = (row * opts.plate_px * 4) as usize;
            image[dst..dst + (opts.plate_px * 4) as usize]
                .copy_from_slice(&p.rgba[src..src + (opts.plate_px * 4) as usize]);
        }
        p.glyph.plate = [x, y, opts.plate_px, opts.plate_px];
    }
    Ok(BakedFont {
        image: crate::tex_codec::GtexImage {
            format: crate::tex_codec::GtexFormat::Rgba8,
            // Поля расстояний — данные: без sRGB-флага, фильтр LINEAR.
            srgb: false,
            invert_g: false,
            width: side,
            height: side,
            levels: vec![crate::tex_codec::GtexLevel {
                width: side,
                height: side,
                data: image,
            }],
        },
        plate_px: opts.plate_px,
        glyphs: plates.into_iter().map(|p| p.glyph).collect(),
    })
}

/// Сторона атласа: минимальная степень двойки, вмещающая все плашки.
fn atlas_side(glyphs: usize, plate_px: u32) -> u32 {
    let mut side = 128u32;
    while (side / plate_px).pow(2) < glyphs as u32 {
        side *= 2;
    }
    side
}

/// Записать `.gtex`-шрифт на диск.
pub fn write_font(path: &Path, baked: &BakedFont) -> Result<(), String> {
    crate::tex_codec::write_gtex_font(path, &baked.image, baked.plate_px, &baked.glyphs)
}

/// CLI-вход бина `font_bake`: `font_bake <font.ttf> <out.gtex>
/// [--plate N] [--range F] [--chars "строка"]`.
pub fn main_cli(args: &[String]) -> i32 {
    let mut opts = BakeOptions::default();
    let mut charset: Option<Vec<char>> = None;
    let mut pos: Vec<&str> = Vec::new();
    let mut it = args.iter().peekable();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--plate" => {
                let v = it.next().map(|s| s.parse::<u32>());
                match v {
                    Some(Ok(v)) => opts.plate_px = v,
                    _ => return cli_err("--plate: жду целое"),
                }
            }
            "--range" => {
                let v = it.next().and_then(|s| s.parse::<f64>().ok());
                match v {
                    Some(v) => opts.px_range = v,
                    None => return cli_err("--range: жду число"),
                }
            }
            "--chars" => match it.next() {
                Some(s) => charset = Some(s.chars().collect()),
                None => return cli_err("--chars: жду строку"),
            },
            _ if a.starts_with("--") => return cli_err(&format!("неизвестный флаг {a}")),
            _ => pos.push(a),
        }
    }
    let [ttf, out] =
        match pos.as_slice() {
            [a, b] => [*a, *b],
            _ => return cli_err(
                "usage: font_bake <font.ttf> <out.gtex> [--plate N] [--range F] [--chars строка]",
            ),
        };
    let data = match std::fs::read(ttf) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{ttf}: {e}");
            return 2;
        }
    };
    let charset = charset.unwrap_or_else(default_charset);
    match bake_font(&data, &charset, opts) {
        Ok(baked) => match write_font(Path::new(out), &baked) {
            Ok(()) => {
                println!(
                    "{out}: {} глифов, атлас {}², плашка {} px, range {} px",
                    baked.glyphs.len(),
                    baked.image.width,
                    baked.plate_px,
                    opts.px_range
                );
                0
            }
            Err(e) => {
                eprintln!("{e}");
                2
            }
        },
        Err(e) => {
            eprintln!("{e}");
            2
        }
    }
}

fn cli_err(msg: &str) -> i32 {
    eprintln!("{msg}");
    2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roboto() -> Vec<u8> {
        std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/fonts/roboto-regular.ttf"
        ))
        .expect("assets/fonts/roboto-regular.ttf")
    }

    /// Выпечка двух глифов: таблица, метрики, поля с наполнением и фоном,
    /// round-trip через чанк `GFNT` до graphon_ui::MsdfFont.
    #[test]
    fn bake_two_glyphs_roundtrip() {
        let baked = bake_font(
            &roboto(),
            &['H', 'Ё'],
            BakeOptions {
                plate_px: 32,
                px_range: 4.0,
            },
        )
        .expect("выпечка");
        assert_eq!(baked.glyphs.len(), 2);
        assert_eq!(baked.image.format, crate::tex_codec::GtexFormat::Rgba8);
        assert!(!baked.image.srgb);
        assert_eq!(baked.image.width, baked.image.height, "атлас квадратный");
        assert!(baked.image.width >= 128);
        // Альфа 255 во всех плашках (вне них — пустая область атласа).
        let data = &baked.image.levels[0].data;
        let side = baked.image.width;
        for g in &baked.glyphs {
            let [x, y, w, h] = g.plate;
            for row in 0..h {
                for col in 0..w {
                    let off = (((y + row) * side + x + col) * 4 + 3) as usize;
                    assert_eq!(data[off], 255, "альфа плашки gid {}", g.glyph_id);
                }
            }
        }
        // Поля: есть и штрих (median → 1), и фон (median → 0).
        let px = &baked.image.levels[0].data;
        let max_m = px
            .chunks_exact(4)
            .fold(0f32, |a, p| a.max(p[0].min(p[1]).min(p[2]) as f32));
        let min_m = px
            .chunks_exact(4)
            .fold(255f32, |a, p| a.min(p[0].min(p[1]).min(p[2]) as f32));
        assert!(max_m > 200.0, "штрих есть: {max_m}");
        assert!(min_m < 60.0, "фон есть: {min_m}");
        for g in &baked.glyphs {
            assert_eq!(g.plate[2], 32);
            assert!(g.inner[0] >= 0.0 && g.inner[2] <= 32.0, "inner в плашке");
            assert!(g.inner[1] >= 0.0 && g.inner[3] <= 32.0, "inner в плашке");
            assert!(g.bounds[2] > g.bounds[0] && g.bounds[3] > g.bounds[1]);
            assert!(g.advance > 0.0);
            assert!(g.range_em > 0.0);
        }
        // Round-trip: запись → чтение → MsdfFont (путь collect_fonts).
        let tmp = std::env::temp_dir().join(format!("font_bake_rt_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("f.gtex");
        write_font(&path, &baked).expect("запись");
        let (img, fnt) = crate::tex_codec::read_gtex_font(&path).expect("чтение");
        let font = crate::world::ui::msdf_font_from_gtex(&img, &fnt).expect("маппинг");
        assert_eq!(font.plate_px, 32);
        assert_eq!(font.glyphs.len(), 2);
        assert_eq!(font.side, baked.image.width);
        // plate_rgba отдаёт плашку нужного размера.
        let (w, h, rgba) = font.plate_rgba(baked.glyphs[0].glyph_id).expect("плашка");
        assert_eq!((w, h), (32, 32));
        assert_eq!(rgba.len(), 32 * 32 * 4);
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// glyph_id в таблице совпадают с glyph_id cosmic-text (путь выбора
    /// плашки в раскладке — по cache_key.glyph_id).
    #[test]
    fn baked_glyph_ids_match_cosmic() {
        let baked = bake_font(
            &roboto(),
            &['A'],
            BakeOptions {
                plate_px: 32,
                px_range: 4.0,
            },
        )
        .unwrap();
        let mut fonts = graphon_ui::CosmicFonts::new();
        fonts.add_font("default", roboto()).unwrap();
        let l = fonts.layout("default", 16.0, "A", None);
        let cosmic_gid = l.glyphs[0].cache_key.glyph_id;
        assert!(
            baked.glyphs.iter().any(|g| g.glyph_id == cosmic_gid),
            "cosmic gid {cosmic_gid} есть в таблице: {:?}",
            baked.glyphs.iter().map(|g| g.glyph_id).collect::<Vec<_>>()
        );
    }
}
