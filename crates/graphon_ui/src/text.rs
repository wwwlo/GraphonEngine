//! Шейпинг и растеризация текста: обёртка над cosmic-text 0.19.
//!
//! Без системных шрифтов (FontSystem с пустой fontdb — шрифты грузит
//! app-сторона методом [`CosmicFonts::add_font`] из assets/fonts). Кэш
//! раскладок по (font, size, text, wrap_w) — документы UI малы, кэш живёт
//! сессию; инвалидация при смене значения — сменой ключа (текст в ключе).
//!
//! shortcut: растр берём как есть (Content::Alpha), без учёта origin-носика
//! swash-имиджа — смещение до пикселя при малых кеглях; MSDF-волна
//! перепишет растеризацию целиком.

use cosmic_text::{
    fontdb, Attrs, Buffer, CacheKey, FontSystem, Metrics, Shaping, SwashCache,
};
use std::collections::HashMap;
use std::rc::Rc;

/// Глиф раскладки: cache_key для атласа + hitbox в пикселях (y вниз,
/// верх hitbox — baseline-отступ уже включён в y). `color` — тинт сегмента
/// (RichText); белый у обычного текста — цвет задаётся на эмите компонента.
#[derive(Clone, Copy, Debug)]
pub struct GlyphQuad {
    pub cache_key: CacheKey,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub color: [f32; 4],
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

    /// Раскладка строки (с кэшем). max_width — ограничение переноса, px.
    pub fn layout(
        &mut self,
        font: &str,
        size: f32,
        text: &str,
        max_width: Option<f32>,
    ) -> Rc<TextLayout> {
        let key = TextCacheKey {
            font: font.to_string(),
            size_bits: size.to_bits(),
            text: text.to_string(),
            wrap_bits: max_width.map_or(u32::MAX, f32::to_bits),
        };
        if let Some(l) = self.cache.get(&key) {
            return l.clone();
        }
        let layout = Rc::new(self.layout_uncached(size, text, max_width));
        self.cache.insert(key, layout.clone());
        layout
    }

    fn layout_uncached(&mut self, size: f32, text: &str, max_width: Option<f32>) -> TextLayout {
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
            // Высота — по метрикам строки (line_top + line height): боксы
            // глифов baseline-относительные, по ним высота уходит в 0.
            out.height = out.height.max(run.line_top + size * 1.25);
            for glyph in run.glyphs.iter() {
                let physical = glyph.physical((0.0, run.line_top), 1.0);
                let Some(img) = self.swash.get_image(&mut self.font_system, physical.cache_key).clone()
                else {
                    continue;
                };
                if img.placement.width == 0 || img.placement.height == 0 {
                    continue;
                }
                // Носик имиджа относительно origin глифа:
                // (placement.left, -placement.top) — см. SwashCache::with_pixels.
                let x = physical.x as f32 + img.placement.left as f32;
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
                    color: [1.0; 4],
                });
            }
        }
        out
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
        let layout = Rc::new(self.layout_colored(size, &full, max_width, |start| {
            // Сегмент = первый с границей > start (глиф начинается в нём).
            let i = bounds.partition_point(|(b, _)| *b <= start);
            bounds[i.min(bounds.len().saturating_sub(1))].1
        }));
        self.cache.insert(key, layout.clone());
        layout
    }

    /// Общий ход раскладки: как `layout_uncached`, но с тинтом глифа из
    /// колбэка по байтовому смещению кластера.
    fn layout_colored(
        &mut self,
        size: f32,
        text: &str,
        max_width: Option<f32>,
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
            for glyph in run.glyphs.iter() {
                let physical = glyph.physical((0.0, run.line_top), 1.0);
                let Some(img) = self.swash.get_image(&mut self.font_system, physical.cache_key).clone()
                else {
                    continue;
                };
                if img.placement.width == 0 || img.placement.height == 0 {
                    continue;
                }
                let x = physical.x as f32 + img.placement.left as f32;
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
                    color: color_of(glyph.start),
                });
            }
        }
        out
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
