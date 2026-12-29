//! Кодек runtime-текстур `.gtex` (аналог `.texture` Unigine): контейнер,
//! привод к степени двойки, генерация мип-цепочек (фильтры Box/Point/
//! Combine/Sharpen/Blur) и BC1/3/4/5/6H/7. Декодирование для CPU выполняется
//! по запросу, рендер получает исходные блоки.
//!
//! Контейнер (little-endian): `GTEX` | version | format | flags
//! (bit0 sRGB, bit1 source DirectX→OpenGL conversion already applied; provenance only) | width | height | уровни
//! (w | h | размер | данные)…

use std::path::Path;

/// Версия контейнера (правка раскладки — bump: старые файлы перегенерируются
/// по отпечатку конверсии в .meta).
pub const GTEX_VERSION: u32 = 2;

/// Пиксельный формат уровня `.gtex`. BC — блоки 4×4; Rgba8/16f — сырые ряды.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GtexFormat {
    /// Несжатые RGBA8 (Unchanged, «качество: без сжатия»).
    Rgba8,
    /// RGBA half-float (пресет HDR, линейный).
    Rgba16f,
    /// DXT1: цвет 5:6:5, без альфы (альбедо/emission).
    Bc1,
    /// DXT5: BC1-цвет + BC4-альфа (альбедо с альфой, MR/шейдинг).
    Bc3,
    /// Одиночный канал (AO/маска/parallax) в R.
    Bc4,
    /// Два канала (нормали XY в RG, ATI2).
    Bc5,
    Bc6hUfloat,
    Bc6hFloat,
    Bc7,
}

impl GtexFormat {
    /// Only BC3 alpha and BC4/5 were authored with the v1 private index ordering.
    /// Keep other payloads byte-compatible, including existing font atlases.
    pub(crate) fn container_version(self) -> u32 {
        if matches!(self, Self::Bc3 | Self::Bc4 | Self::Bc5) {
            GTEX_VERSION
        } else {
            1
        }
    }

    pub fn as_u32(self) -> u32 {
        match self {
            GtexFormat::Rgba8 => 0,
            GtexFormat::Rgba16f => 1,
            GtexFormat::Bc1 => 2,
            GtexFormat::Bc3 => 3,
            GtexFormat::Bc4 => 4,
            GtexFormat::Bc5 => 5,
            Self::Bc6hUfloat => 6,
            Self::Bc6hFloat => 7,
            Self::Bc7 => 8,
        }
    }

    pub fn from_u32(v: u32) -> Option<Self> {
        Some(match v {
            0 => GtexFormat::Rgba8,
            1 => GtexFormat::Rgba16f,
            2 => GtexFormat::Bc1,
            3 => GtexFormat::Bc3,
            4 => GtexFormat::Bc4,
            5 => GtexFormat::Bc5,
            6 => Self::Bc6hUfloat,
            7 => Self::Bc6hFloat,
            8 => Self::Bc7,
            _ => return None,
        })
    }

    /// Байт на пиксель или на блок 4×4 (BC).
    pub fn bytes_per_block_px(self) -> (usize, usize) {
        match self {
            GtexFormat::Rgba8 => (4, 1),
            GtexFormat::Rgba16f => (8, 1),
            GtexFormat::Bc1 | GtexFormat::Bc4 => (8, 16),
            GtexFormat::Bc3 | GtexFormat::Bc5 | Self::Bc6hUfloat | Self::Bc6hFloat | Self::Bc7 => {
                (16, 16)
            }
        }
    }
}

/// Один уровень мип-цепочки: закодированные пиксели формата файла.
#[derive(Clone, Debug)]
pub struct GtexLevel {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// Декодированный в память runtime-файл.
#[derive(Clone, Debug)]
pub struct GtexImage {
    pub format: GtexFormat,
    /// Значения хранятся sRGB-закодированными (иначе линейные).
    pub srgb: bool,
    /// Канал G нормали инвертирован при конверсии (OpenGL-конвенция).
    pub invert_g: bool,
    pub width: u32,
    pub height: u32,
    pub levels: Vec<GtexLevel>,
}

// ─── Контейнер ──────────────────────────────────────────────────────────────

/// Записать `.gtex`. Ошибка — файл не записан.
pub fn write_gtex(path: &Path, image: &GtexImage) -> Result<(), String> {
    let mut out = Vec::new();
    out.extend_from_slice(b"GTEX");
    out.extend_from_slice(&image.format.container_version().to_le_bytes());
    out.extend_from_slice(&image.format.as_u32().to_le_bytes());
    let mut flags = 0u32;
    if image.srgb {
        flags |= 1;
    }
    if image.invert_g {
        flags |= 2;
    }
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&image.width.to_le_bytes());
    out.extend_from_slice(&image.height.to_le_bytes());
    out.extend_from_slice(&(image.levels.len() as u32).to_le_bytes());
    for level in &image.levels {
        out.extend_from_slice(&level.width.to_le_bytes());
        out.extend_from_slice(&level.height.to_le_bytes());
        out.extend_from_slice(&(level.data.len() as u64).to_le_bytes());
        out.extend_from_slice(&level.data);
    }
    std::fs::write(path, out).map_err(|e| format!("{path:?}: {e}"))
}

/// Прочитать `.gtex`. None — файла нет/битый/чужая версия.
pub fn read_gtex(path: &Path) -> Option<GtexImage> {
    parse_gtex(&std::fs::read(path).ok()?).map(|(img, _)| img)
}

/// Разбор `.gtex` из памяти; второй элемент — смещение за уровнями
/// (хвостовые чанки, см. [`read_gtex_font`], старые читатели их игнорируют).
fn parse_gtex(bytes: &[u8]) -> Option<(GtexImage, usize)> {
    if bytes.len() < 28 || &bytes[0..4] != b"GTEX" {
        return None;
    }
    let u32_at = |off: usize| -> u32 {
        u32::from_le_bytes(bytes[off..off + 4].try_into().expect("заголовок"))
    };
    let format = GtexFormat::from_u32(u32_at(8))?;
    if u32_at(4) != format.container_version() {
        return None;
    }
    let flags = u32_at(12);
    let (width, height, count) = (u32_at(16), u32_at(20), u32_at(24));
    if width == 0 || height == 0 || count == 0 || count > width.max(height).ilog2() + 1 {
        return None;
    }
    let mut pos = 28usize;
    let mut levels = Vec::with_capacity(count as usize);
    for mip in 0..count {
        if pos + 16 > bytes.len() {
            return None;
        }
        let (w, h) = (
            u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()),
            { u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) },
        );
        let size = u64::from_le_bytes(bytes[pos + 8..pos + 16].try_into().unwrap()) as usize;
        pos += 16;
        let (block_bytes, pixels) = format.bytes_per_block_px();
        let side = if pixels == 1 { 1 } else { 4 };
        let expected = (w.div_ceil(side) as usize)
            .checked_mul(h.div_ceil(side) as usize)?
            .checked_mul(block_bytes)?;
        if w != (width >> mip).max(1)
            || h != (height >> mip).max(1)
            || size != expected
            || size > bytes.len() - pos
        {
            return None;
        }
        levels.push(GtexLevel {
            width: w,
            height: h,
            data: bytes[pos..pos + size].to_vec(),
        });
        pos += size;
    }
    Some((
        GtexImage {
            format,
            srgb: flags & 1 != 0,
            invert_g: flags & 2 != 0,
            width,
            height,
            levels,
        },
        pos,
    ))
}

// ─── Чанк `GFNT` — MSDF-шрифт (волна 3 текста, docs/ui.md) ─────────────────
//
// Шрифтовой `.gtex` = обычный контейнер (level 0 — атлас плашек, RGB = поля
// расстояний, A = 255, srgb = false) + хвостовой чанк с таблицей глифов.
// Старые read_gtex хвост игнорируют — совместимость по чтению бесплатна.

pub const GFNT_VERSION: u32 = 1;

/// Запись таблицы: глиф → плашка + метрики (см. `graphon_ui::MsdfGlyph`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GtexGlyph {
    pub glyph_id: u16,
    pub codepoint: u32,
    /// Плашка в атласе, px: [x, y, w, h] (y-down).
    pub plate: [u32; 4],
    /// Глиф внутри плашки, plate px, y-down: [x0, y0, x1, y1].
    pub inner: [f32; 4],
    /// Ограничивающий бокс, em, y-up: [left, bottom, right, top].
    pub bounds: [f32; 4],
    pub advance: f32,
    /// Ширина диапазона расстояний, em.
    pub range_em: f32,
}

/// Декодированный чанк `GFNT`.
#[derive(Clone, Debug)]
pub struct GtexFont {
    pub plate_px: u32,
    pub glyphs: Vec<GtexGlyph>,
}

/// Записать `.gtex` шрифта: контейнер + чанк `GFNT`.
pub fn write_gtex_font(
    path: &Path,
    image: &GtexImage,
    plate_px: u32,
    glyphs: &[GtexGlyph],
) -> Result<(), String> {
    write_gtex(path, image)?;
    let mut out = std::fs::read(path).map_err(|e| format!("{path:?}: {e}"))?;
    out.extend_from_slice(b"GFNT");
    out.extend_from_slice(&GFNT_VERSION.to_le_bytes());
    out.extend_from_slice(&plate_px.to_le_bytes());
    out.extend_from_slice(&(glyphs.len() as u32).to_le_bytes());
    for g in glyphs {
        out.extend_from_slice(&g.glyph_id.to_le_bytes());
        out.extend_from_slice(&g.codepoint.to_le_bytes());
        for v in g.plate {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for v in g.inner {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for v in g.bounds {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&g.advance.to_le_bytes());
        out.extend_from_slice(&g.range_em.to_le_bytes());
    }
    std::fs::write(path, out).map_err(|e| format!("{path:?}: {e}"))
}

/// Прочитать `.gtex` шрифта: контейнер + чанк. None — файла нет, битый,
/// чужая версия или нет чанка `GFNT` (тогда это не шрифт).
pub fn read_gtex_font(path: &Path) -> Option<(GtexImage, GtexFont)> {
    let bytes = std::fs::read(path).ok()?;
    let (img, mut pos) = parse_gtex(&bytes)?;
    if pos + 12 > bytes.len() || &bytes[pos..pos + 4] != b"GFNT" {
        return None;
    }
    let u32_at = |off: usize| u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap());
    if u32_at(pos + 4) != GFNT_VERSION {
        return None;
    }
    let plate_px = u32_at(pos + 8);
    let count = u32_at(pos + 12) as usize;
    pos += 16;
    let rec = 2 + 4 + 16 + 16 + 16 + 4 + 4;
    if pos + count * rec > bytes.len() {
        return None;
    }
    let mut glyphs = Vec::with_capacity(count);
    for _ in 0..count {
        let glyph_id = u16::from_le_bytes(bytes[pos..pos + 2].try_into().unwrap());
        let codepoint = u32_at(pos + 2);
        let mut f = |o: usize| f32::from_le_bytes(bytes[o..o + 4].try_into().unwrap());
        let plate = [
            u32_at(pos + 6),
            u32_at(pos + 10),
            u32_at(pos + 14),
            u32_at(pos + 18),
        ];
        let inner = [f(pos + 22), f(pos + 26), f(pos + 30), f(pos + 34)];
        let bounds = [f(pos + 38), f(pos + 42), f(pos + 46), f(pos + 50)];
        let advance = f(pos + 54);
        let range_em = f(pos + 58);
        glyphs.push(GtexGlyph {
            glyph_id,
            codepoint,
            plate,
            inner,
            bounds,
            advance,
            range_em,
        });
        pos += rec;
    }
    Some((img, GtexFont { plate_px, glyphs }))
}

// ─── Размеры и ресемплинг ───────────────────────────────────────────────────

/// Ближайшая степень двойки (при равных расстояниях — вверх; точная степень
/// возвращается как есть).
pub fn closest_pot(v: u32) -> u32 {
    if v <= 1 {
        return 1;
    }
    let lo = 1u32 << (31 - (v - 1).leading_zeros());
    let hi = lo * 2;
    if v - lo <= hi - v { lo } else { hi }
}

/// sRGB ↔ линейное для значения [0, 1] (приближение 2.2 достаточно для
/// фильтрации мипов).
pub fn srgb_to_linear(v: f32) -> f32 {
    v.powf(2.2)
}

pub fn linear_to_srgb(v: f32) -> f32 {
    v.powf(1.0 / 2.2)
}

/// Ресемплинг RGBA8: вниз — area-average, вверх — билинейный. `gamma` —
/// усреднять в линейном пространстве (sRGB-данные).
pub fn resize_rgba(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32, gamma: bool) -> Vec<u8> {
    assert_eq!(src.len(), (sw * sh * 4) as usize, "rgba размер");
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    if sw == dw && sh == dh {
        out.copy_from_slice(src);
        return out;
    }
    let sample = |x: u32, y: u32| -> [f32; 4] {
        let x = x.min(sw - 1);
        let y = y.min(sh - 1);
        let i = ((y * sw + x) * 4) as usize;
        let mut px = [
            src[i] as f32 / 255.0,
            src[i + 1] as f32 / 255.0,
            src[i + 2] as f32 / 255.0,
            src[i + 3] as f32 / 255.0,
        ];
        if gamma {
            for c in px.iter_mut().take(3) {
                *c = srgb_to_linear(*c);
            }
        }
        px
    };
    for dy in 0..dh {
        for dx in 0..dw {
            let px = if dw < sw || dh < sh {
                // Area-average: среднее по прямоугольнику источника.
                let x0 = (dx as u64 * sw as u64) / dw as u64;
                let x1 = ((dx as u64 + 1) * sw as u64) / dw as u64;
                let y0 = (dy as u64 * sh as u64) / dh as u64;
                let y1 = ((dy as u64 + 1) * sh as u64) / dh as u64;
                let mut acc = [0f32; 4];
                let mut n = 0u32;
                for y in y0..y1.max(y0 + 1) {
                    for x in x0..x1.max(x0 + 1) {
                        let s = sample(x as u32, y as u32);
                        for c in 0..4 {
                            acc[c] += s[c];
                        }
                        n += 1;
                    }
                }
                for c in acc.iter_mut() {
                    *c /= n as f32;
                }
                acc
            } else {
                // Билинейный апскейл.
                let gx = dx as f32 * (sw as f32 - 1.0) / (dw as f32 - 1.0).max(1.0);
                let gy = dy as f32 * (sh as f32 - 1.0) / (dh as f32 - 1.0).max(1.0);
                let (x0, y0) = (gx.floor() as u32, gy.floor() as u32);
                let (fx, fy) = (gx - x0 as f32, gy - y0 as f32);
                let (a, b, c, d) = (
                    sample(x0, y0),
                    sample(x0 + 1, y0),
                    sample(x0, y0 + 1),
                    sample(x0 + 1, y0 + 1),
                );
                let mut px = [0f32; 4];
                for k in 0..4 {
                    px[k] = a[k] * (1.0 - fx) * (1.0 - fy)
                        + b[k] * fx * (1.0 - fy)
                        + c[k] * (1.0 - fx) * fy
                        + d[k] * fx * fy;
                }
                px
            };
            let o = ((dy * dw + dx) * 4) as usize;
            for k in 0..4 {
                let v = if gamma && k < 3 {
                    linear_to_srgb(px[k])
                } else {
                    px[k]
                };
                out[o + k] = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
    }
    out
}

// ─── Мип-цепочки (типы Unigine) ─────────────────────────────────────────────

/// Тип фильтрации мипмапов (Import Options Unigine).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MipFilter {
    /// Box: среднее 2×2 (дефолт).
    Box,
    /// Point: ближайший пиксель.
    Point,
    /// Combine (box + резкость) и Sharpen — unsharp-маска поверх box.
    Sharpen,
    /// Blur: размытие 3×3 поверх box.
    Blur,
}

/// Полная цепочка мипов вниз до 1×1 (без уровня 0). `gamma` — фильтровать
/// в линейном пространстве (sRGB-данные, «sRGB gamma correction» Unigine).
pub fn generate_mips(
    rgba: &[u8],
    w: u32,
    h: u32,
    filter: MipFilter,
    gamma: bool,
) -> Vec<(u32, u32, Vec<u8>)> {
    let mut cur = (w, h, rgba.to_vec());
    let mut out = Vec::new();
    while cur.0 > 1 || cur.1 > 1 {
        let (cw, ch, data) = (&cur.0, &cur.1, &cur.2);
        let (nw, nh) = ((*cw / 2).max(1), (*ch / 2).max(1));
        let mut level = match filter {
            MipFilter::Point => downsample_point(data, *cw, *ch, nw, nh),
            MipFilter::Box | MipFilter::Sharpen | MipFilter::Blur => {
                downsample_box(data, *cw, *ch, nw, nh, gamma)
            }
        };
        match filter {
            MipFilter::Sharpen => sharpen3x3(&mut level, nw, nh, gamma, 0.6),
            MipFilter::Blur => blur3x3(&mut level, nw, nh, gamma),
            _ => {}
        }
        out.push((nw, nh, level.clone()));
        cur = (nw, nh, level);
    }
    out
}

fn downsample_point(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    for y in 0..dh {
        for x in 0..dw {
            let sx = x * 2;
            let sy = y * 2;
            let s = ((sy.min(sh - 1) * sw + sx.min(sw - 1)) * 4) as usize;
            let o = ((y * dw + x) * 4) as usize;
            out[o..o + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
    out
}

/// Box-фильтр 2×2 в [0,1]-float с опциональной гамма-коррекцией.
fn downsample_box(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32, gamma: bool) -> Vec<u8> {
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    let load = |x: u32, y: u32| -> [f32; 4] {
        let x = x.min(sw - 1);
        let y = y.min(sh - 1);
        let i = ((y * sw + x) * 4) as usize;
        let mut px = [
            src[i] as f32 / 255.0,
            src[i + 1] as f32 / 255.0,
            src[i + 2] as f32 / 255.0,
            src[i + 3] as f32 / 255.0,
        ];
        if gamma {
            for c in px.iter_mut().take(3) {
                *c = srgb_to_linear(*c);
            }
        }
        px
    };
    for y in 0..dh {
        for x in 0..dw {
            let (a, b, c, d) = (
                load(x * 2, y * 2),
                load(x * 2 + 1, y * 2),
                load(x * 2, y * 2 + 1),
                load(x * 2 + 1, y * 2 + 1),
            );
            let o = ((y * dw + x) * 4) as usize;
            for k in 0..4 {
                let mut v = (a[k] + b[k] + c[k] + d[k]) * 0.25;
                if gamma && k < 3 {
                    v = linear_to_srgb(v);
                }
                out[o + k] = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
    }
    out
}

/// Unsharp-маска 3×3 поверх уровня (резкие мипы, «Sharpen»/«Combine»).
fn sharpen3x3(px: &mut [u8], w: u32, h: u32, gamma: bool, amount: f32) {
    let src = px.to_vec();
    let load = |x: u32, y: u32| -> [f32; 4] {
        let x = x.min(w - 1);
        let y = y.min(h - 1);
        let i = ((y * w + x) * 4) as usize;
        let mut p = [
            src[i] as f32 / 255.0,
            src[i + 1] as f32 / 255.0,
            src[i + 2] as f32 / 255.0,
            src[i + 3] as f32 / 255.0,
        ];
        if gamma {
            for c in p.iter_mut().take(3) {
                *c = srgb_to_linear(*c);
            }
        }
        p
    };
    for y in 0..h {
        for x in 0..w {
            let c = load(x, y);
            let mut blur = [0f32; 4];
            for (dy, dx) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1), (0, 0)] {
                let s = load((x as i32 + dx) as u32, (y as i32 + dy) as u32);
                for k in 0..4 {
                    blur[k] += s[k];
                }
            }
            let o = ((y * w + x) * 4) as usize;
            for k in 0..4 {
                let mut v = c[k] + amount * (c[k] - blur[k] / 5.0);
                if gamma && k < 3 {
                    v = linear_to_srgb(v);
                }
                px[o + k] = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
    }
}

/// Размытие 3×3 (мягкие мипы, «Blur»).
fn blur3x3(px: &mut [u8], w: u32, h: u32, gamma: bool) {
    let src = px.to_vec();
    let load = |x: u32, y: u32| -> [f32; 4] {
        let x = x.min(w - 1);
        let y = y.min(h - 1);
        let i = ((y * w + x) * 4) as usize;
        let mut p = [
            src[i] as f32 / 255.0,
            src[i + 1] as f32 / 255.0,
            src[i + 2] as f32 / 255.0,
            src[i + 3] as f32 / 255.0,
        ];
        if gamma {
            for c in p.iter_mut().take(3) {
                *c = srgb_to_linear(*c);
            }
        }
        p
    };
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0f32; 4];
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let s = load((x as i32 + dx) as u32, (y as i32 + dy) as u32);
                    for k in 0..4 {
                        acc[k] += s[k];
                    }
                }
            }
            let o = ((y * w + x) * 4) as usize;
            for k in 0..4 {
                let mut v = acc[k] / 9.0;
                if gamma && k < 3 {
                    v = linear_to_srgb(v);
                }
                px[o + k] = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
    }
}

// ─── BC-кодеки (BC1/BC3/BC4/BC5, без внешних зависимостей) ──────────────────
// shortcut: качество блоков — bbox+inset без RDO/поиска, ниже bc7enc/ispc,
// заметно на грубых градиентах; апгрейд — крейт-энкодер или ISPC-ядра.

fn pack565(rgb: [u8; 3]) -> u16 {
    ((rgb[0] as u16 >> 3) << 11) | ((rgb[1] as u16 >> 2) << 5) | (rgb[2] as u16 >> 3)
}

fn unpack565(v: u16) -> [u8; 3] {
    let r = ((v >> 11) & 0x1f) as u8;
    let g = ((v >> 5) & 0x3f) as u8;
    let b = (v & 0x1f) as u8;
    [
        (r << 3) | (r >> 2),
        (g << 2) | (g >> 4),
        (b << 3) | (b >> 2),
    ]
}

/// Пиксель 4×4-блока с клампом за краем (BC-блоки добираются краем).
fn block_px(rgba: &[u8], w: u32, h: u32, bx: u32, by: u32, x: u32, y: u32) -> [u8; 4] {
    let px = (bx * 4 + x).min(w - 1);
    let py = (by * 4 + y).min(h - 1);
    let i = ((py * w + px) * 4) as usize;
    [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
}

pub fn encode_bc7(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    let encoder = rustbcx::bc7enc::Bc7Enc::new();
    let params = rustbcx::bc7enc::CompressBlockParams::default();
    let mut bytes = Vec::new();
    for by in 0..h.div_ceil(4) {
        for bx in 0..w.div_ceil(4) {
            let pixels =
                std::array::from_fn(|i| block_px(rgba, w, h, bx, by, i as u32 % 4, i as u32 / 4));
            let mut block = [0; 16];
            encoder.compress_block(&mut block, &pixels, &params);
            bytes.extend_from_slice(&block);
        }
    }
    bytes
}

pub fn encode_bc6h(rgba: &[f32], w: u32, h: u32, signed: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    for by in 0..h.div_ceil(4) {
        for bx in 0..w.div_ceil(4) {
            let pixels = std::array::from_fn(|i| {
                let x = (bx * 4 + i as u32 % 4).min(w - 1);
                let y = (by * 4 + i as u32 / 4).min(h - 1);
                let offset = ((y * w + x) * 4) as usize;
                rgba[offset..offset + 4].try_into().unwrap()
            });
            let mut block = [0; 16];
            if signed {
                rustbcx::bc6h_enc::encode_bc6hs(&mut block, &pixels);
            } else {
                rustbcx::bc6h_enc::encode_bc6hu(&mut block, &pixels);
            }
            bytes.extend_from_slice(&block);
        }
    }
    bytes
}

pub fn decode_bc67(format: GtexFormat, data: &[u8], w: u32, h: u32) -> Vec<u8> {
    let mut rgba = vec![0; (w * h * 4) as usize];
    let cols = w.div_ceil(4);
    for (index, bytes) in data.chunks_exact(16).enumerate() {
        let block = bytes.try_into().unwrap();
        let mut pixels = [[0; 4]; 16];
        if format == GtexFormat::Bc7 {
            rustbcx::bc7decomp::unpack_bc7(block, &mut pixels);
        } else {
            pixels = rustbcx::bc6h::unpack_bc6h_float(block, format == GtexFormat::Bc6hFloat).map(
                |rgb| {
                    let [r, g, b] = rgb.map(|v| (v * 255.).round() as u8);
                    [r, g, b, 255]
                },
            );
        }
        for (i, pixel) in pixels.iter().enumerate() {
            let x = (index as u32 % cols) * 4 + i as u32 % 4;
            let y = (index as u32 / cols) * 4 + i as u32 / 4;
            if x < w && y < h {
                let offset = ((y * w + x) * 4) as usize;
                rgba[offset..offset + 4].copy_from_slice(pixel);
            }
        }
    }
    rgba
}

/// BC1 (DXT1): 8 байт на блок — c0/c1 (565) + 16 индексов по 2 бита.
pub fn encode_bc1(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    let (bx_count, by_count) = (w.div_ceil(4), h.div_ceil(4));
    let mut out = Vec::with_capacity((bx_count * by_count * 8) as usize);
    for by in 0..by_count {
        for bx in 0..bx_count {
            let mut px = [[0u8; 4]; 16];
            let mut min = [255u8; 3];
            let mut max = [0u8; 3];
            let mut has_alpha = false;
            for i in 0..16 {
                let (x, y) = ((i % 4) as u32, (i / 4) as u32);
                px[i] = block_px(rgba, w, h, bx, by, x, y);
                if px[i][3] < 250 {
                    has_alpha = true;
                }
                for c in 0..3 {
                    min[c] = min[c].min(px[i][c]);
                    max[c] = max[c].max(px[i][c]);
                }
            }
            let _ = has_alpha; // BC1 без альфы: прозрачность берёт пресет BC3
            // Inset bbox (stb-стиль): сдвиг концов внутрь повышает точность
            // 4-точечной палитры.
            let mut hi = [0u8; 3];
            let mut lo = [0u8; 3];
            for c in 0..3 {
                let inset = (max[c] - min[c]) >> 3;
                hi[c] = max[c].saturating_add(inset).min(255);
                lo[c] = min[c].saturating_sub(inset);
            }
            let (mut c0v, mut c1v) = (pack565(hi), pack565(lo));
            if c0v < c1v {
                std::mem::swap(&mut c0v, &mut c1v);
            }
            // Равные эндпоинты включают 3-цветный режим с прозрачностью —
            // разводим (константный блок декодируется в c0).
            if c0v == c1v {
                if c0v == 0 {
                    c0v = 1;
                } else {
                    c1v = c0v - 1;
                }
            }
            let (p0, p1) = (unpack565(c0v), unpack565(c1v));
            let mut pal = [[0u8; 3]; 4];
            pal[0] = p0;
            pal[1] = p1;
            for k in 0..3 {
                pal[2][k] = ((2 * p0[k] as u16 + p1[k] as u16) / 3) as u8;
                pal[3][k] = ((p0[k] as u16 + 2 * p1[k] as u16) / 3) as u8;
            }
            let mut indices = 0u32;
            for (i, p) in px.iter().enumerate() {
                let mut best = 0usize;
                let mut best_d = u32::MAX;
                for (k, cand) in pal.iter().enumerate() {
                    let d = (p[0] as i32 - cand[0] as i32).pow(2) as u32
                        + (p[1] as i32 - cand[1] as i32).pow(2) as u32
                        + (p[2] as i32 - cand[2] as i32).pow(2) as u32;
                    if d < best_d {
                        best_d = d;
                        best = k;
                    }
                }
                indices |= (best as u32) << (2 * i);
            }
            out.extend_from_slice(&c0v.to_le_bytes());
            out.extend_from_slice(&c1v.to_le_bytes());
            out.extend_from_slice(&indices.to_le_bytes());
        }
    }
    out
}

/// BC4_UNORM channels; BC5 is an interleaved pair of independently encoded
/// BC4 blocks (first R, then G). Edge texels are replicated on input only.
fn encode_bc_channels<const N: usize>(
    rgba: &[u8],
    w: u32,
    h: u32,
    channels: [usize; N],
    high: bool,
) -> Vec<u8> {
    use rustbcx::rgbcx;
    let (bw, bh) = (w.div_ceil(4), h.div_ceil(4));
    let mut out = Vec::with_capacity(bw as usize * bh as usize * N * 8);
    for by in 0..bh {
        for bx in 0..bw {
            let pixels: [[u8; 4]; 16] =
                std::array::from_fn(|i| block_px(rgba, w, h, bx, by, i as u32 % 4, i as u32 / 4));
            for channel in channels {
                let src = &pixels.as_flattened()[channel..];
                let mut block = [0; 8];
                if high {
                    // Includes the fast min/max candidate; bounds offline import cost
                    // to at most 18 endpoint pairs per channel, including six-value mode.
                    rgbcx::encode_bc4_hq(&mut block, src, 4, 1, rgbcx::BC4_USE_ALL_MODES, None);
                } else {
                    rgbcx::encode_bc4(&mut block, src, 4);
                }
                out.extend_from_slice(&block);
            }
        }
    }
    out
}

pub fn encode_bc4(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    encode_bc_channels(rgba, w, h, [0], false)
}

pub fn encode_bc4_high(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    encode_bc_channels(rgba, w, h, [0], true)
}

pub fn encode_bc5(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    encode_bc_channels(rgba, w, h, [0, 1], false)
}

pub fn encode_bc5_high(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    encode_bc_channels(rgba, w, h, [0, 1], true)
}

/// BC3 (DXT5): BC1-цвет + BC4-альфа, 16 байт на блок.
pub fn encode_bc3(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
    let color = encode_bc1(rgba, w, h);
    let alpha = encode_bc_channels(rgba, w, h, [3], false);
    let mut out = Vec::with_capacity(color.len() * 2);
    for (a, b) in alpha.chunks_exact(8).zip(color.chunks_exact(8)) {
        out.extend_from_slice(a);
        out.extend_from_slice(b);
    }
    out
}

/// Expand one already bounds-checked native BC4_UNORM (or BC3 alpha) block.
fn bc4_values(block: &[u8]) -> [u8; 16] {
    let mut values = [0; 16];
    rustbcx::rgbcx::unpack_bc4(block.try_into().expect("8-byte BC4 block"), &mut values, 1);
    values
}

pub fn decode_bc4(data: &[u8], w: u32, h: u32) -> Vec<u8> {
    decode_bc5_select(data, w, h, false)
}

/// Декод BC5 в RGBA8: R→R, G→G, Z-канал нормали восстанавливается в B.
pub fn decode_bc5(data: &[u8], w: u32, h: u32) -> Vec<u8> {
    decode_bc5_select(data, w, h, true)
}

fn decode_bc5_select(data: &[u8], w: u32, h: u32, two_channels: bool) -> Vec<u8> {
    let block = if two_channels { 16usize } else { 8 };
    let (bx_count, by_count) = (w.div_ceil(4), h.div_ceil(4));
    let mut out = vec![0u8; (w * h * 4) as usize];
    for by in 0..by_count {
        for bx in 0..bx_count {
            let base = (by * bx_count + bx) as usize * block;
            if base + block > data.len() {
                continue;
            }
            let red = bc4_values(&data[base..base + 8]);
            let green = if two_channels {
                bc4_values(&data[base + 8..base + 16])
            } else {
                red
            };
            for y in 0..(h - by * 4).min(4) {
                for x in 0..(w - bx * 4).min(4) {
                    let px = bx * 4 + x;
                    let py = by * 4 + y;
                    let i = (y * 4 + x) as usize;
                    let (r, g) = (red[i], green[i]);
                    // Нормаль: z = sqrt(1 − x² − y²), данные [0,1] → ±1.
                    let b = if two_channels {
                        let nx = r as f32 / 127.5 - 1.0;
                        let ny = g as f32 / 127.5 - 1.0;
                        let z = (1.0 - nx * nx - ny * ny).clamp(0.0, 1.0).sqrt();
                        ((z * 127.5 + 127.5).round() as u8).min(255)
                    } else {
                        r
                    };
                    let o = ((py * w + px) * 4) as usize;
                    out[o] = r;
                    out[o + 1] = g;
                    out[o + 2] = b;
                    out[o + 3] = 255;
                }
            }
        }
    }
    out
}

/// Декод BC1 в RGBA8.
pub fn decode_bc1(data: &[u8], w: u32, h: u32) -> Vec<u8> {
    decode_bc1_blocks(data, w, h, 8, 0)
}

/// Декод BC1-цвета с явным шагом блоков (BC3 несёт цвет во второй половине
/// 16-байтного блока).
fn decode_bc1_blocks(data: &[u8], w: u32, h: u32, stride: usize, offset: usize) -> Vec<u8> {
    let (bx_count, by_count) = (w.div_ceil(4), h.div_ceil(4));
    let mut out = vec![0u8; (w * h * 4) as usize];
    for by in 0..by_count {
        for bx in 0..bx_count {
            let base = (by * bx_count + bx) as usize * stride + offset;
            if base + 8 > data.len() {
                continue;
            }
            let c0 = u16::from_le_bytes(data[base..base + 2].try_into().unwrap());
            let c1 = u16::from_le_bytes(data[base + 2..base + 4].try_into().unwrap());
            let indices = u32::from_le_bytes(data[base + 4..base + 8].try_into().unwrap());
            let (p0, p1) = (unpack565(c0), unpack565(c1));
            let mut pal = [[0u8; 4]; 4];
            pal[0] = [p0[0], p0[1], p0[2], 255];
            pal[1] = [p1[0], p1[1], p1[2], 255];
            for k in 0..3 {
                pal[2][k] = ((2 * p0[k] as u16 + p1[k] as u16) / 3) as u8;
                pal[3][k] = ((p0[k] as u16 + 2 * p1[k] as u16) / 3) as u8;
            }
            pal[2][3] = 255;
            pal[3][3] = 255;
            for y in 0..(h - by * 4).min(4) {
                for x in 0..(w - bx * 4).min(4) {
                    let i = y * 4 + x;
                    let px = bx * 4 + x;
                    let py = by * 4 + y;
                    let o = ((py * w + px) * 4) as usize;
                    out[o..o + 4].copy_from_slice(&pal[((indices >> (2 * i)) & 3) as usize]);
                }
            }
        }
    }
    out
}

/// Декод BC3 в RGBA8 (альфа из BC4-блока).
pub fn decode_bc3(data: &[u8], w: u32, h: u32) -> Vec<u8> {
    let (bx_count, by_count) = (w.div_ceil(4), h.div_ceil(4));
    let mut out = decode_bc1_blocks(data, w, h, 16, 8);
    for by in 0..by_count {
        for bx in 0..bx_count {
            let base = ((by * bx_count + bx) * 16) as usize;
            if base + 16 > data.len() {
                continue;
            }
            let alpha = bc4_values(&data[base..base + 8]);
            for y in 0..(h - by * 4).min(4) {
                for x in 0..(w - bx * 4).min(4) {
                    let i = (y * 4 + x) as usize;
                    let px = bx * 4 + x;
                    let py = by * 4 + y;
                    let a = alpha[i];
                    let o = ((py * w + px) * 4) as usize;
                    out[o + 3] = a;
                }
            }
        }
    }
    out
}

/// Декод RGBA16F уровня в RGBA8 (кламп в [0,1]).
pub fn decode_rgba16f_to_rgba8(data: &[u8], w: u32, h: u32) -> Vec<u8> {
    let n = (w * h * 4) as usize;
    let mut out = vec![0u8; n];
    for i in 0..n {
        let bits = u16::from_le_bytes([
            data.get(i * 2).copied().unwrap_or(0),
            data.get(i * 2 + 1).copied().unwrap_or(0),
        ]);
        let v = f16_from_bits(bits).clamp(0.0, 1.0);
        out[i] = (v * 255.0).round() as u8;
    }
    out
}

/// f16 → f32 без зависимости `half` (IEEE 754 half).
pub fn f16_from_bits(bits: u16) -> f32 {
    let sign = ((bits >> 15) & 1) as u32;
    let exp = ((bits >> 10) & 0x1f) as u32;
    let frac = (bits & 0x3ff) as u32;
    let f32_bits = if exp == 0 {
        if frac == 0 {
            sign << 31
        } else {
            // Денормализованный half → нормализованный float.
            let mut e = 127 - 15 + 1;
            let mut f = frac;
            while f & 0x400 == 0 {
                f <<= 1;
                e -= 1;
            }
            f &= 0x3ff;
            (sign << 31) | ((e as u32) << 23) | (f << 13)
        }
    } else if exp == 0x1f {
        (sign << 31) | (0xff << 23) | (frac << 13)
    } else {
        (sign << 31) | ((exp + 127 - 15) << 23) | (frac << 13)
    };
    f32::from_bits(f32_bits)
}

/// f32 → f16 (биты), округление к ближайшему чётному.
pub fn f16_bits_from_f32(v: f32) -> u16 {
    let x = f32::to_bits(v);
    let sign = ((x >> 16) & 0x8000) as u16;
    let abs = x & 0x7fff_ffff;
    if abs >= 0x477f_f000 {
        // Переполнение / бесконечность.
        return sign | 0x7c00;
    }
    if abs < 0x3880_0000 {
        // Денормализованный half.
        let mant = (abs >> 13) as u16;
        return sign | mant;
    }
    let exp = ((abs >> 23) as i32) - 127 + 15;
    let frac = ((abs >> 13) & 0x3ff) as u16;
    let bits = if exp >= 0x1f {
        0x7c00u16
    } else {
        ((exp as u16) << 10) | frac
    };
    sign | bits
}

#[cfg(test)]
mod tests {
    use super::*;

    // Selectors 0,1,...,7,0,1,...,7 in little-endian wire order. Neither
    // this fixture nor the expected values come from the engine encoder.
    const ALL_SELECTORS: [u8; 6] = [0x88, 0xc6, 0xfa, 0x88, 0xc6, 0xfa];

    #[test]
    fn wire_bc4_bc5_bc3_decode_standard_endpoint_modes_and_crop_padding() {
        let block = |a, b| {
            let mut out = [0; 8];
            out[..2].copy_from_slice(&[a, b]);
            out[2..].copy_from_slice(&ALL_SELECTORS);
            out
        };
        let red = block(180, 40);
        let green = block(40, 180);
        for (w, h) in [(4, 4), (3, 3), (1, 1), (2, 4), (4, 1)] {
            let rgba = decode_bc5(&[red, green].concat(), w, h);
            let gray = decode_bc4(&red, w, h);
            let alpha = decode_bc3(&[green, [0; 8]].concat(), w, h);
            for y in 0..h {
                for x in 0..w {
                    let i = (4 * (y * w + x)) as usize;
                    let sel = ((y * 4 + x) % 8) as usize;
                    let r = [180, 40, 160, 140, 120, 100, 80, 60][sel];
                    let g = [40, 180, 68, 96, 124, 152, 0, 255][sel];
                    assert_eq!(rgba[i..i + 2], [r, g]);
                    assert_eq!(gray[i..i + 4], [r, r, r, 255]);
                    assert_eq!(alpha[i + 3], g);
                }
            }
        }
        let equal = decode_bc4(&block(128, 128), 4, 4);
        assert_eq!((equal[6 * 4], equal[7 * 4]), (0, 255));
    }

    #[test]
    fn wire_native_decoder_matches_input_for_bc4_bc5_and_bc3_alpha() {
        let src: Vec<_> = (0..16)
            .flat_map(|i| {
                [
                    90 + (i * 3 % 8) * 7,
                    106 + (i * 5 % 8) * 7,
                    255,
                    68 + (i * 7 % 8) * 7,
                ]
            })
            .collect();
        let bc5 = encode_bc5(&src, 4, 4);
        let bc4 = encode_bc4(&src, 4, 4);
        let bc3 = encode_bc3(&src, 4, 4);
        for (packed, channel) in [
            (&bc4[..8], 0),
            (&bc5[..8], 0),
            (&bc5[8..], 1),
            (&bc3[..8], 3),
        ] {
            let mut decoded = [0; 16];
            rustbcx::rgbcx::unpack_bc4(packed.try_into().unwrap(), &mut decoded, 1);
            for (i, value) in decoded.into_iter().enumerate() {
                assert_eq!(value, src[i * 4 + channel], "channel {channel}, texel {i}");
            }
        }
    }

    #[test]
    fn wire_high_keeps_bc5_size_and_improves_channel_error() {
        // Partial blocks with a gradient, isolated extremes and near-flat detail.
        let (w, h) = (19, 13);
        let src: Vec<_> = (0..w * h)
            .flat_map(|i| {
                [
                    ((i * 11 + i / 7 * 3) % 173 + 32) as u8,
                    if i % 19 == 0 {
                        0
                    } else {
                        (100 + i * 7 % 21) as u8
                    },
                    249,
                    255,
                ]
            })
            .collect();
        let fast = encode_bc5(&src, w, h);
        let high = encode_bc5_high(&src, w, h);
        let mask = encode_bc4_high(&src, w, h);
        assert_eq!(high.len(), fast.len());
        assert_eq!(high.len(), 16 * (w.div_ceil(4) * h.div_ceil(4)) as usize);
        assert_eq!(high, encode_bc5_high(&src, w, h));
        let mut improvements = 0;
        for (idx, (f, q)) in fast.chunks_exact(16).zip(high.chunks_exact(16)).enumerate() {
            assert_eq!(&q[..8], &mask[idx * 8..idx * 8 + 8]);
            let bx = idx as u32 % w.div_ceil(4);
            let by = idx as u32 / w.div_ceil(4);
            for ch in 0..2 {
                let score = |encoded: &[u8]| {
                    let mut decoded = [0; 16];
                    rustbcx::rgbcx::unpack_bc4(
                        encoded[ch * 8..ch * 8 + 8].try_into().unwrap(),
                        &mut decoded,
                        1,
                    );
                    decoded
                        .into_iter()
                        .enumerate()
                        .map(|(i, v)| {
                            let orig = block_px(&src, w, h, bx, by, i as u32 % 4, i as u32 / 4)[ch];
                            i32::from(orig).abs_diff(i32::from(v)).pow(2)
                        })
                        .sum::<u32>()
                };
                let (baseline, improved) = (score(f), score(q));
                assert!(improved <= baseline);
                improvements += usize::from(improved < baseline);
            }
        }
        assert!(improvements > 0);
    }

    fn gradient_rgba(w: u32, h: u32) -> Vec<u8> {
        let mut out = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                out[i] = (x * 255 / (w - 1).max(1)) as u8;
                out[i + 1] = (y * 255 / (h - 1).max(1)) as u8;
                out[i + 2] = 128;
                out[i + 3] = 255;
            }
        }
        out
    }

    fn mean_abs_err(a: &[u8], b: &[u8]) -> f32 {
        a.iter()
            .zip(b)
            .map(|(x, y)| (*x as i32 - *y as i32).unsigned_abs() as f32)
            .sum::<f32>()
            / a.len() as f32
    }

    /// BC1: encode → decode на плавном градиенте даёт малую ошибку.
    #[test]
    fn bc1_roundtrip_gradient() {
        let src = gradient_rgba(16, 16);
        let enc = encode_bc1(&src, 16, 16);
        assert_eq!(enc.len(), 4 * 4 * 8, "8 байт на блок 4×4");
        let dec = decode_bc1(&enc, 16, 16);
        assert!(mean_abs_err(&src, &dec) < 8.0, "ошибка градиента BC1");
    }

    /// BC3: альфа-канал переживает кодек (клин 0→255).
    #[test]
    fn bc3_alpha_roundtrip() {
        let mut src = gradient_rgba(16, 16);
        for i in 0..16 * 16 {
            // Клин по строке блока (1D) — реальные маски так и устроены;
            // диагональный 2D-разброс — худший случай для палитры BC4.
            src[i * 4 + 3] = ((i % 16) * 17) as u8;
        }
        let dec = decode_bc3(&encode_bc3(&src, 16, 16), 16, 16);
        let err_a: f32 = (0..16 * 16)
            .map(|i| (src[i * 4 + 3] as i32 - dec[i * 4 + 3] as i32).unsigned_abs() as f32)
            .sum::<f32>()
            / (16.0 * 16.0);
        // Порог — честная квантизация диагонального рампа (4 точки палитры
        // на линию), не притязание на качество bc7enc.
        assert!(err_a < 10.0, "ошибка альфы BC3: {err_a}");
        assert!(mean_abs_err(&src, &dec) < 12.0, "ошибка цвета BC3");
    }

    /// BC4/BC5: каналы кодируются и декодируются; BC5 восстанавливает z-нормаль.
    /// Сравниваются только кодируемые каналы: BC4 хранит R (в декоде
    /// реплицируется в RGB), BC5 — RG.
    #[test]
    fn bc4_bc5_roundtrip() {
        let mut src = gradient_rgba(16, 16);
        for i in 0..16 * 16 {
            src[i * 4] = ((i % 16) * 17) as u8;
            src[i * 4 + 1] = 128; // g ≈ 0 → z ≈ 1
        }
        let chan_err = |dec: &[u8], ch: usize| -> f32 {
            (0..16 * 16)
                .map(|i| (src[i * 4 + ch] as i32 - dec[i * 4 + ch] as i32).unsigned_abs() as f32)
                .sum::<f32>()
                / (16.0 * 16.0)
        };
        let dec4 = decode_bc4(&encode_bc4(&src, 16, 16), 16, 16);
        assert!(chan_err(&dec4, 0) < 6.0, "ошибка BC4 R");

        let dec5 = decode_bc5(&encode_bc5(&src, 16, 16), 16, 16);
        assert!(chan_err(&dec5, 0) < 6.0, "ошибка BC5 R");
        assert!(chan_err(&dec5, 1) < 6.0, "ошибка BC5 G");
        // z-канал (B) при |n_xy| ≤ 1 остаётся близким к единице.
        let b = dec5[(8 * 16 + 8) * 4 + 2];
        assert!(b > 250, "восстановленный z ≈ 1, получен {b}");
    }

    /// Мип-цепочка: размеры, последний уровень 1×1, фильтры не ломают белый.
    #[test]
    fn mips_chain_shapes() {
        let white = vec![255u8; 32 * 32 * 4];
        for filter in [
            MipFilter::Box,
            MipFilter::Point,
            MipFilter::Sharpen,
            MipFilter::Blur,
        ] {
            let chain = generate_mips(&white, 32, 32, filter, true);
            assert_eq!(chain.len(), 5, "32→16→8→4→2→1: уровней ниже base = 5");
            assert_eq!(chain[0].0, 16);
            assert_eq!(chain[4].0, 1);
            assert!(
                chain[4].2 == vec![255u8; 4],
                "белый остаётся белым ({filter:?})"
            );
        }
    }

    /// Ближайшая степень двойки.
    #[test]
    fn closest_pot_picks_nearest() {
        assert_eq!(closest_pot(1), 1);
        assert_eq!(closest_pot(512), 512);
        assert_eq!(closest_pot(700), 512);
        assert_eq!(closest_pot(900), 1024);
        assert_eq!(closest_pot(513), 512);
    }

    /// Контейнер: write → read возвращает те же поля и байты уровней.
    #[test]
    fn gtex_container_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("gtex_rt_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("t.gtex");
        let image = GtexImage {
            format: GtexFormat::Bc5,
            srgb: false,
            invert_g: true,
            width: 16,
            height: 16,
            levels: vec![GtexLevel {
                width: 16,
                height: 16,
                data: vec![7u8; 256],
            }],
        };
        write_gtex(&path, &image).expect("запись");
        let back = read_gtex(&path).expect("чтение");
        assert_eq!(back.format, GtexFormat::Bc5);
        assert!(back.invert_g);
        assert_eq!(back.levels.len(), 1);
        assert_eq!(back.levels[0].data, vec![7u8; 256]);
        let mut malformed = std::fs::read(&path).unwrap();
        malformed[36..44].copy_from_slice(&64u64.to_le_bytes());
        assert!(parse_gtex(&malformed).is_none());
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// Чанк `GFNT`: write → read возвращает таблицу; старый read_gtex чанк
    /// игнорирует (хвостовая совместимость).
    #[test]
    fn gfnt_chunk_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("gtex_font_rt_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("f.gtex");
        let image = GtexImage {
            format: GtexFormat::Rgba8,
            srgb: false,
            invert_g: false,
            width: 16,
            height: 16,
            levels: vec![GtexLevel {
                width: 16,
                height: 16,
                data: vec![9u8; 16 * 16 * 4],
            }],
        };
        let glyphs = vec![
            GtexGlyph {
                glyph_id: 37,
                codepoint: 'A' as u32,
                plate: [0, 0, 48, 48],
                inner: [4.0, 4.5, 44.25, 44.0],
                bounds: [0.05, -0.01, 0.65, 0.71],
                advance: 0.7,
                range_em: 0.125,
            },
            GtexGlyph {
                glyph_id: 42,
                codepoint: 0x410,
                plate: [48, 0, 48, 48],
                inner: [4.0, 4.0, 44.0, 44.0],
                bounds: [0.0, 0.0, 0.6, 0.7],
                advance: 0.68,
                range_em: 0.125,
            },
        ];
        write_gtex_font(&path, &image, 48, &glyphs).expect("запись");
        let (img, fnt) = read_gtex_font(&path).expect("чтение шрифта");
        assert_eq!(img.format, GtexFormat::Rgba8);
        assert!(!img.srgb, "поля расстояний — данные, не цвет");
        assert_eq!(img.levels[0].data, vec![9u8; 16 * 16 * 4]);
        assert_eq!(fnt.plate_px, 48);
        assert_eq!(fnt.glyphs, glyphs);
        // Старый читатель: контейнер читается, чанк молча игнорируется.
        let plain = read_gtex(&path).expect("plain read");
        assert_eq!(plain.levels.len(), 1);
        // Не-шрифт (без чанка) — read_gtex_font отказывает.
        let plain_path = tmp.join("plain.gtex");
        write_gtex(&plain_path, &image).unwrap();
        assert!(read_gtex_font(&plain_path).is_none());
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// f16: обычные значения и границы конвертируются с точностью half.
    #[test]
    fn f16_conversion() {
        for v in [0.0f32, 0.5, 1.0, 2.0] {
            let back = f16_from_bits(f16_bits_from_f32(v));
            assert!((back - v).abs() < 1e-3, "{v} → {back}");
        }
        assert_eq!(f16_bits_from_f32(f32::INFINITY), 0x7c00);
    }
}
