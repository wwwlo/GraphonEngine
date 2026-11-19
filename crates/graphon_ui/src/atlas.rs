//! Текстурный атлас UI (спрайты — Этап 2; сейчас глифы и 1×1 белый пиксель
//! для заливок). Аллокатор — etagere (экосистема WebRender), запись в
//! текстуру GPU — дельтами: рантайм растеризует и копит `AtlasDelta`,
//! render-пасс применяет их через queue.write_texture.
//!
//! Глифы двух видов: bitmap (swash, 1:1 в слот) и MSDF-плашки (волна 3,
//! `crate::msdf`) — плашка кладётся как есть (RGB = поля расстояний),
//! масштабирование и выбор края делает median-триселект в шейдере/растре.

use etagere::AtlasAllocator;
use std::collections::HashMap;

/// Ключ слота атласа. Не Copy — картинка ключается строкой-путём.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum AtlasKey {
    /// Белый пиксель 1×1 (заливки квадов).
    White,
    /// Глиф: cache_key cosmic-text (шрифт + глиф + кегль + субпиксельный бин).
    Glyph(u64),
    /// Картинка (Этап 4.7): rel-путь ассета (грузит app-сторона).
    Image(String),
    /// Скруглённый угол Panel: SDF-плашка четверть-диска (печётся
    /// процедурно при первом эмите, см. runtime::corner_plate_rgba).
    CornerPlate,
}

/// Прямоугольник слота в атласе, px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AtlasRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Дельта записи в GPU-текстуру атласа.
#[derive(Clone, Debug, PartialEq)]
pub struct AtlasDelta {
    pub rect: [u32; 4],
    pub rgba: Vec<u8>,
}

pub struct Atlas {
    alloc: AtlasAllocator,
    size: u32,
    white: AtlasRect,
    slots: HashMap<AtlasKey, AtlasRect>,
    pub deltas: Vec<AtlasDelta>,
    uv_scale: f32,
    /// CPU-образ атласа (RGBA, size×size): дублирует дельты для растеризации
    /// дизайнерского канваса без GPU (панель `.gui`).
    img: Vec<u8>,
}

impl Atlas {
    pub fn new(size: u32) -> Self {
        let mut alloc = AtlasAllocator::new(etagere::Size::new(size as i32, size as i32));
        // Белый пиксель — первый слот.
        let a = alloc
            .allocate(etagere::Size::new(1, 1))
            .expect("атлас UI: белый пиксель");
        let r = a.rectangle;
        let white = AtlasRect {
            x: r.min.x as f32,
            y: r.min.y as f32,
            w: 1.0,
            h: 1.0,
        };
        let mut img = vec![0u8; (size * size * 4) as usize];
        let off = ((white.y as u32 * size + white.x as u32) * 4) as usize;
        img[off..off + 4].copy_from_slice(&[255, 255, 255, 255]);
        let mut atlas = Self {
            alloc,
            size,
            white,
            slots: HashMap::new(),
            deltas: Vec::new(),
            uv_scale: 1.0 / size as f32,
            img,
        };
        atlas.deltas.push(AtlasDelta {
            rect: [white.x as u32, white.y as u32, 1, 1],
            rgba: vec![255, 255, 255, 255],
        });
        atlas
    }

    pub fn size(&self) -> u32 {
        self.size
    }

    /// UV белого пикселя (заливки). Вырожденный rect: все четыре угла в
    /// ЦЕНТРЕ тексела — при LINEAR-фильтрации любой фрагмент квада любого
    /// размера семплит ровно белый тексел. Диапазон «центр..край» давал бы
    /// смешение с соседним текселом на дальней кромке большого квада.
    pub fn white_uv(&self) -> [f32; 4] {
        let r = self.white;
        let s = self.uv_scale;
        let cu = (r.x + 0.5) * s;
        let cv = (r.y + 0.5) * s;
        [cu, cv, cu, cv]
    }

    /// Слот глифа: готовый — из кэша, новый — аллоцирует и кладёт дельту.
    /// None — атлас переполнен (Этап 1: глиф не рисуется, в логе след).
    pub fn glyph_slot(
        &mut self,
        key: AtlasKey,
        w: u32,
        h: u32,
        raster: Option<Vec<u8>>,
    ) -> Option<AtlasRect> {
        if let Some(r) = self.slots.get(&key) {
            return Some(*r);
        }
        let (w, h) = ((w as i32).max(1), (h as i32).max(1));
        let a = self.alloc.allocate(etagere::Size::new(w, h))?;
        let r = a.rectangle;
        // ВАЖНО: rect слота — по ЗАПРОШЕННОМУ размеру, не по прямоугольнику
        // etagere: полка (shelf) выделяется с запасом по высоте, и UV по
        // ней растянули бы глиф на пустоту (GPU и CPU растр рисовали бы
        // нижнюю часть глифа пустотой).
        let rect = AtlasRect {
            x: r.min.x as f32,
            y: r.min.y as f32,
            w: w as f32,
            h: h as f32,
        };
        if let Some(rgba) = raster {
            debug_assert_eq!(rgba.len(), (w * h * 4) as usize);
            let base = (r.min.x as u32, r.min.y as u32);
            for row in 0..h as u32 {
                let dst = (((base.1 + row) * self.size + base.0) * 4) as usize;
                let src = (row * w as u32 * 4) as usize;
                self.img[dst..dst + w as usize * 4]
                    .copy_from_slice(&rgba[src..src + w as usize * 4]);
            }
            self.deltas.push(AtlasDelta {
                rect: [r.min.x as u32, r.min.y as u32, w as u32, h as u32],
                rgba,
            });
        }
        self.slots.insert(key, rect);
        Some(rect)
    }

    /// Слот картинки (Этап 4.7): тот же путь, что у глифа, ключ — rel-путь
    /// ассета. Повторный вызов с тем же rel — кэш-хит.
    pub fn image_slot(&mut self, rel: &str, w: u32, h: u32, rgba: Vec<u8>) -> Option<AtlasRect> {
        self.glyph_slot(AtlasKey::Image(rel.to_string()), w, h, Some(rgba))
    }

    /// px-rect слота картинки (для nine-slice — сетка 3×3 по insets внутри
    /// этого rect'а).
    pub fn image_rect(&self, rel: &str) -> Option<AtlasRect> {
        self.slots.get(&AtlasKey::Image(rel.to_string())).copied()
    }

    /// Натуральный размер загруженной картинки (px) — для measure точечных
    /// Image/NineSlice-элементов.
    pub fn image_size(&self, rel: &str) -> Option<[f32; 2]> {
        self.image_rect(rel).map(|r| [r.w, r.h])
    }

    /// CPU-образ атласа (RGBA8, size×size) — растеризатор канваса дизайнера.
    pub fn image(&self) -> &[u8] {
        &self.img
    }

    /// UV-rect слота (если аллоцирован).
    pub fn uv(&self, key: &AtlasKey) -> Option<[f32; 4]> {
        self.slots.get(key).map(|r| self.uv_rect(*r))
    }

    /// UV-rect произвольного px-прямоугольника атласа (сетка 3×3 nine-slice
    /// режется на sub-rect'ы слота).
    pub fn uv_rect(&self, r: AtlasRect) -> [f32; 4] {
        let s = self.uv_scale;
        [r.x * s, r.y * s, (r.x + r.w) * s, (r.y + r.h) * s]
    }

    /// Забрать накопленные дельты (вызывает render-пасс после записи).
    pub fn take_deltas(&mut self) -> Vec<AtlasDelta> {
        std::mem::take(&mut self.deltas)
    }

    #[cfg(test)]
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }
}
