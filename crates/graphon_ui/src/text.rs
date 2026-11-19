//! Шейпинг и растеризация текста: обёртка над cosmic-text 0.19.
//!
//! Без системных шрифтов (FontSystem с пустой fontdb — шрифты грузит
//! app-сторона методом [`CosmicFonts::add_font`] из assets/fonts). Кэш
//! раскладок по (font, size, text, wrap_w) — документы UI малы, кэш живёт
//! сессию; инвалидация при смене значения — сменой ключа (текст в ключе).
//!
//! Два пути глифа: bitmap (swash-растр из TTF, 1:1 в атлас) и MSDF
//! (плашка из `.gtex`-шрифта, квад из em-bounds — см. [`crate::msdf`]);
//! путь выбирается по наличию глифа в загруженном MSDF-шрифте ключа.

use cosmic_text::{
    fontdb, Attrs, Buffer, CacheKey, FontSystem, Metrics, Shaping, SwashCache,
};
use std::collections::HashMap;
use std::rc::Rc;

use crate::msdf::{MsdfFont, MsdfRef};

/// Глиф раскладки: cache_key для атласа + hitbox в пикселях (y вниз,
/// верх hitbox — baseline-отступ уже включён в y). `color` — тинт сегмента
/// (RichText); белый у обычного текста — цвет задаётся на эмите компонента.
/// `msdf` — Some у глифа из MSDF-шрифта (квад/uv строятся из плашки,
/// bitmap-растр не используется).
#[derive(Clone, Copy, Debug)]
pub struct GlyphQuad {
    pub cache_key: CacheKey,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub color: [f32; 4],
    pub msdf: Option<MsdfRef>,
}

/// Результат раскладки текста.
#[derive(Clone, Debug, Default)]
pub struct TextLayout {
    pub width: f32,
    pub height: f32,
    pub glyphs: Vec<GlyphQuad>,
}

/// Растрированный глиф (alpha-покрытие → RGBA с белым rgb).
pub struct RasterizedGlyph {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

#[derive(Hash, PartialEq, Eq, Clone)]
struct TextCacheKey {
    font: String,
    size_bits: u32,
    text: String,
    wrap_bits: u32,
    spacing_bits: u32,
}

pub struct CosmicFonts {
    font_system: FontSystem,
    swash: SwashCache,
    cache: HashMap<TextCacheKey, Rc<TextLayout>>,
    /// Ключи шрифтов, зарегистрированные через add_font (для диагностики).
    loaded: Vec<String>,
    /// Family первого загруженного шрифта (пустая fontdb без fontconfig
    /// не резолвит sans-serif-fallback — задаём явно).
    default_family: Option<String>,
    /// MSDF-шрифты (индекс = порядок add_msdf_font) и ключ → индекс.
    msdf_fonts: Vec<Rc<MsdfFont>>,
    msdf_by_key: HashMap<String, u32>,
}

impl Default for CosmicFonts {
    fn default() -> Self {
        Self::new()
    }
}

impl CosmicFonts {
    pub fn new() -> Self {
        let font_system = FontSystem::new_with_locale_and_db(
            "ru-RU".to_string(),
            fontdb::Database::new(),
        );
        Self {
            font_system,
            swash: SwashCache::new(),
            cache: HashMap::new(),
            loaded: Vec::new(),
            default_family: None,
            msdf_fonts: Vec::new(),
            msdf_by_key: HashMap::new(),
        }
    }

    /// Загрузить TTF/OTF под ключом ("default" — рекомендуемый для .gui).
    /// Family первого загруженного шрифта становится family по умолчанию.
    pub fn add_font(&mut self, key: &str, data: Vec<u8>) -> Result<(), String> {
        if data.is_empty() {
            return Err(format!("шрифт '{key}': пустые данные"));
        }
        let before: std::collections::HashSet<fontdb::ID> =
            self.font_system.db().faces().map(|f| f.id).collect();
        self.font_system.db_mut().load_font_data(data);
        let new_face = self
            .font_system
            .db()
            .faces()
            .find(|f| !before.contains(&f.id));
        if self.default_family.is_none() {
            self.default_family = new_face
                .and_then(|f| f.families.first().map(|(name, _)| name.clone()));
        }
        self.loaded.push(key.to_string());
        Ok(())
    }

    pub fn has_font(&self, key: &str) -> bool {
        self.loaded.iter().any(|k| k == key)
    }

    /// Подключить MSDF-шрифт под ключом `.gui`. Глифы ключа, есть они в
    /// таблице, раскладываются плашками (квад из em-bounds), остальные —
    /// bitmap-фолбэком. Возвращает индекс шрифта.
    pub fn add_msdf_font(&mut self, key: &str, font: MsdfFont) -> u32 {
        let idx = self.msdf_fonts.len() as u32;
        self.msdf_fonts.push(Rc::new(font));
        self.msdf_by_key.insert(key.to_string(), idx);
        idx
    }

    /// MSDF-шрифт по индексу (эмит плашек в атлас).
    pub fn msdf_font(&self, idx: u32) -> Option<&Rc<MsdfFont>> {
        self.msdf_fonts.get(idx as usize)
    }

    /// Раскладка строки (с кэшем). max_width — ограничение переноса, px.
    pub fn layout(
        &mut self,
        font: &str,
        size: f32,
        text: &str,
        max_width: Option<f32>,
    ) -> Rc<TextLayout> {
        self.layout_tracked(font, size, text, max_width, 0.0)
    }

    /// Раскладка с трекингом (letter-spacing), px между глифами. Трекинг —
    /// часть ключа кэша: тот же текст с другим интервалом — другая раскладка.
    pub fn layout_tracked(
        &mut self,
        font: &str,
        size: f32,
        text: &str,
        max_width: Option<f32>,
        letter_spacing: f32,
    ) -> Rc<TextLayout> {
        let key = TextCacheKey {
            font: font.to_string(),
            size_bits: size.to_bits(),
            text: text.to_string(),
            wrap_bits: max_width.map_or(u32::MAX, f32::to_bits),
            spacing_bits: letter_spacing.to_bits(),
        };
        if let Some(l) = self.cache.get(&key) {
            return l.clone();
        }
        let layout = Rc::new(self.layout_colored(
            font,
            size,
            text,
            max_width,
            letter_spacing,
            |_| [1.0; 4],
        ));
        self.cache.insert(key, layout.clone());
        layout
    }

    /// Раскладка RichText: сегменты шейпятся единым буфером (переносы и
    /// кернинг через границы сегментов честные); глиф красится цветом
    /// сегмента по байтовому смещению кластера (`LayoutGlyph.start`).
    /// Ключ кэша включает цвета — метрики общие, тинты разные.
    pub fn layout_rich(
        &mut self,
        font: &str,
        size: f32,
        segments: &[(String, [f32; 4])],
        max_width: Option<f32>,
    ) -> Rc<TextLayout> {
        let full: String = segments.iter().map(|(t, _)| t.as_str()).collect();
        let mut color_key = String::with_capacity(segments.len() * 8);
        for (_, c) in segments {
            color_key.push_str(&format!("{:08x}", c.iter().fold(0u32, |a, v| {
                a.rotate_left(8) ^ (v.to_bits() >> 24) as u32
            })));
        }
        let key = TextCacheKey {
            font: font.to_string(),
            size_bits: size.to_bits(),
            text: format!("{full}\u{1}{color_key}"),
            wrap_bits: max_width.map_or(u32::MAX, f32::to_bits),
            spacing_bits: 0,
        };
        if let Some(l) = self.cache.get(&key) {
            return l.clone();
        }
        // Границы сегментов в байтах склейки (для поиска цвета глифа).
        let mut bounds: Vec<(usize, [f32; 4])> = Vec::with_capacity(segments.len());
        let mut acc = 0usize;
        for (t, c) in segments {
            acc += t.len();
            bounds.push((acc, *c));
        }
        let layout = Rc::new(self.layout_colored(
            font,
            size,
            &full,
            max_width,
            0.0,
            |start| {
                // Сегмент = первый с границей > start (глиф начинается в нём).
                let i = bounds.partition_point(|(b, _)| *b <= start);
                bounds[i.min(bounds.len().saturating_sub(1))].1
            },
        ));
        self.cache.insert(key, layout.clone());
        layout
    }

    /// Общий ход раскладки: как прежний `layout_uncached`, но с тинтом глифа
    /// из колбэка по байтовому смещению кластера и MSDF-веткой: глиф, есть
    /// он в таблице MSDF-шрифта ключа, кладётся квадом из em-bounds плашки
    /// (носик origin'а swash не участвует), bitmap-фолбэк — прежним путём.
    /// Трекинг: глиф i линии сдвигается на letter_spacing·i, в ширину линии
    /// входит замыкающий интервал (как в CSS letter-spacing).
    fn layout_colored(
        &mut self,
        font: &str,
        size: f32,
        text: &str,
        max_width: Option<f32>,
        letter_spacing: f32,
        color_of: impl Fn(usize) -> [f32; 4],
    ) -> TextLayout {
        if text.is_empty() || self.loaded.is_empty() {
            return TextLayout::default();
        }
        let mut buffer = Buffer::new(
            &mut self.font_system,
            Metrics {
                font_size: size,
                line_height: size * 1.25,
            },
        );
        buffer.set_text(
            text,
            &match self.default_family.as_deref() {
                Some(f) => Attrs::new().family(cosmic_text::Family::Name(f)),
                None => Attrs::new(),
            },
            Shaping::Advanced,
            None,
        );
        buffer.set_size(max_width, None);
        buffer.shape_until_scroll(&mut self.font_system, false);
        let mut out = TextLayout::default();
        for run in buffer.layout_runs() {
            out.height = out.height.max(run.line_top + size * 1.25);
            let mut line_right = 0.0f32;
            let mut pushed = 0usize;
            for (gi, glyph) in run.glyphs.iter().enumerate() {
                let physical = glyph.physical((0.0, run.line_top), 1.0);
                let color = color_of(glyph.start);
                let track_x = letter_spacing * gi as f32;
                if let Some(&fidx) = self.msdf_by_key.get(font) {
                    let Some(mg) = self.msdf_fonts[fidx as usize]
                        .glyphs
                        .get(&physical.cache_key.glyph_id)
                    else {
                        // Глифа нет в таблице MSDF — обычный bitmap-растр.
                        if let Some(right) =
                            self.push_bitmap_glyph(&mut out, physical, track_x, color)
                        {
                            line_right = line_right.max(right);
                            pushed += 1;
                        }
                        continue;
                    };
                    // Квад из em-bounds: origin на baseline, em = size px.
                    let b = mg.bounds;
                    let x = physical.x as f32 + track_x + b[0] * size;
                    let y = physical.y as f32 - b[3] * size;
                    let w = (b[2] - b[0]) * size;
                    let h = (b[3] - b[1]) * size;
                    line_right = line_right.max(x + w);
                    pushed += 1;
                    out.glyphs.push(GlyphQuad {
                        cache_key: physical.cache_key,
                        x,
                        y,
                        w,
                        h,
                        color,
                        msdf: Some(MsdfRef {
                            font_idx: fidx,
                            glyph_id: physical.cache_key.glyph_id,
                            range_screen: mg.range_em * size,
                        }),
                    });
                    continue;
                }
                if let Some(right) = self.push_bitmap_glyph(&mut out, physical, track_x, color) {
                    line_right = line_right.max(right);
                    pushed += 1;
                }
            }
            // Замыкающий трекинг: ширина линии включает интервал после
            // последнего глифа (иначе центровка по rect уедет влево).
            if pushed > 0 {
                line_right += letter_spacing;
            }
            out.width = out.width.max(line_right);
        }
        out
    }

    /// Bitmap-путь глифа: swash-растр, hitbox по placement-носику. Глиф
    /// сдвинут на track_x (трекинг). None — глиф пустой и не добавлен;
    /// Some(правый край) — для ширины линии с трекингом.
    fn push_bitmap_glyph(
        &mut self,
        out: &mut TextLayout,
        physical: cosmic_text::PhysicalGlyph,
        track_x: f32,
        color: [f32; 4],
    ) -> Option<f32> {
        let Some(img) = self.swash.get_image(&mut self.font_system, physical.cache_key).clone()
        else {
            return None;
        };
        if img.placement.width == 0 || img.placement.height == 0 {
            return None;
        }
        // Носик имиджа относительно origin глифа:
        // (placement.left, -placement.top) — см. SwashCache::with_pixels.
        let x = physical.x as f32 + track_x + img.placement.left as f32;
        let y = physical.y as f32 - img.placement.top as f32;
        let w = img.placement.width as f32;
        let h = img.placement.height as f32;
        out.width = out.width.max(x + w);
        out.glyphs.push(GlyphQuad {
            cache_key: physical.cache_key,
            x,
            y,
            w,
            h,
            color,
            msdf: None,
        });
        Some(x + w)
    }

    /// Растеризовать глиф по cache_key (кэшируется внутри SwashCache;
    /// возвращает копию — атлас забирает пиксели себе).
    pub fn rasterize(&mut self, cache_key: CacheKey) -> Option<RasterizedGlyph> {
        let image = self.swash.get_image(&mut self.font_system, cache_key).clone()?;
        let w = image.placement.width;
        let h = image.placement.height;
        if w == 0 || h == 0 {
            return None;
        }
        let rgba = match image.content {
            cosmic_text::SwashContent::Mask => {
                // 1 байт/пиксель — альфа-маска, rgb заливает tint текста.
                let mut v = Vec::with_capacity((w * h * 4) as usize);
                for a in &image.data {
                    v.extend_from_slice(&[255, 255, 255, *a]);
                }
                v
            }
            cosmic_text::SwashContent::Color => image.data,
            cosmic_text::SwashContent::SubpixelMask => {
                // 32-бит RGBA субпиксельная маска — берём как RGBA без
                // LCD-фильтрации (shortcut: цветные emoji тут не критичны).
                if image.data.len() == (w * h * 4) as usize {
                    image.data
                } else {
                    return None;
                }
            }
            other => {
                log::warn!("UI-текст: неподдержанный формат глифа {other:?}");
                return None;
            }
        };
        Some(RasterizedGlyph { w, h, rgba })
    }
}
