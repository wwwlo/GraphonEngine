//! MSDF-шрифты игрового UI (волна 3, docs/ui.md): офлайн-тул `font_bake`
//! гонит TTF через glyphux → плашки фиксированного размера в `.gtex`-атласе
//! (RGB = поля расстояний, A = 255) + хвостовой чанк `GFNT` с таблицей
//! глифов. Рантайм копирует плашку в etagere-атлас ОДИН раз на глиф —
//! масштабирование на все кегли даёт median-триселект (GPU и CPU паритетно).
//!
//! Координаты: `bounds` — em-единицы, y-up (как в glyphux/TrueType);
//! `inner` — прямоугольник глифа ВНУТРИ плашки, plate px, y-down (как
//! строки изображения и uv-атласа). `range_em` — полная ширина диапазона
//! расстояний в em (sd∈[0,1] ↦ ±range_em/2).

use std::collections::HashMap;
use std::rc::Rc;

/// Один глиф таблицы `GFNT`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MsdfGlyph {
    /// Плашка в image шрифта, px: [x, y, w, h] (y-down).
    pub plate: [u32; 4],
    /// Глиф внутри плашки, plate px, y-down: [x0, y0, x1, y1].
    pub inner: [f32; 4],
    /// Ограничивающий бокс контура, em, y-up: [left, bottom, right, top].
    pub bounds: [f32; 4],
    /// Горизонтальный advance, em.
    pub advance: f32,
    /// Ширина диапазона расстояний, em (screen px_range = range_em · size_px).
    pub range_em: f32,
}

/// Декодированный MSDF-шрифт (level 0 .gtex + таблица глифов).
#[derive(Clone, Debug)]
pub struct MsdfFont {
    /// RGBA8-атлас плашек (side×side), rows top-to-bottom.
    pub image: Vec<u8>,
    /// Сторона image, px.
    pub side: u32,
    /// Сторона (квадратной) плашки, plate px.
    pub plate_px: u32,
    /// Таблица по glyph_id (ttf-parser id — совпадает с cosmic CacheKey).
    pub glyphs: HashMap<u16, MsdfGlyph>,
}

impl MsdfFont {
    /// Плашка глифа как RGBA (копия — атлас забирает пиксели себе).
    pub fn plate_rgba(&self, glyph_id: u16) -> Option<(u32, u32, Vec<u8>)> {
        let g = self.glyphs.get(&glyph_id)?;
        let [x, y, w, h] = g.plate;
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for row in 0..h {
            let src = (((y + row) * self.side + x) * 4) as usize;
            out.extend_from_slice(&self.image[src..src + (w * 4) as usize]);
        }
        Some((w, h, out))
    }
}

/// Ссылка на MSDF-глиф в раскладке (см. [`crate::text::GlyphQuad`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MsdfRef {
    /// Индекс шрифта в CosmicFonts (порядок add_msdf_font).
    pub font_idx: u32,
    pub glyph_id: u16,
    /// Экранный px_range при раскладке (range_em · size_px).
    pub range_screen: f32,
}

pub(crate) type MsdfFonts = Vec<Rc<MsdfFont>>;
