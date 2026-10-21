//! Текстуры материалов (этап 7b): библиотека декодированных RGBA-изображений.
//!
//! Рендер держит ОДНУ texture_2d_array (слой 0 — белый «нет текстуры»,
//! дальше — текстуры сцены); материал ссылается на слой через
//! `MaterialSnapshot.texture` (поле info.w записи инстанса). Все слои одной
//! размерности [`TEXTURE_SIZE`]² (текстурные массивы wgpu требуют одинаковых
//! размеров — при загрузке делается nearest-ресемплинг), ёмкость массива
//! растёт с библиотекой до лимита устройства. Приложение декодирует файлы
//! (PNG) и кладёт готовые RGBA-пиксели — graphon_render остаётся без кодеков.

/// Сторона квадратной текстуры материала.
pub const TEXTURE_SIZE: u32 = 512;
/// Начальная ёмкость текстурного массива рендера в слоях (слой 0 —
/// служебный белый); растёт с библиотекой до лимита устройства
/// (`ensure_textures`, `max_texture_array_layers`).
pub const INITIAL_TEXTURE_LAYERS: usize = 16;

/// Один текстурный ассет: RGBA8, уже [`TEXTURE_SIZE`]².
#[derive(Clone)]
pub struct TextureAsset {
    /// Имя из сцены (путь файла) — ключ библиотеки.
    pub name: String,
    pub rgba: Vec<u8>,
}

/// Библиотека текстур: слой текстурного массива = индекс + 1 (0 — белый).
/// Clone — для правки из редактора (импорт: `Arc::make_mut` в мире).
/// Поколения слоёв (этап 15c): каждое новое содержимое слоя — push в свежую
/// библиотеку (новая сцена) или replace_layer (реимпорт) — получает
/// глобально-уникальное значение ([`crate::next_asset_generation`]); рендер
/// перезаливает слой при несовпадении с кэшем, и библиотека новой сцены
/// никогда не маскируется под кэш прошлой.
#[derive(Clone, Default)]
pub struct TextureLibrary {
    assets: Vec<TextureAsset>,
    generations: Vec<u64>,
}

impl TextureLibrary {
    /// Библиотека со слоем 0 (белый) — материалы без текстуры ссылаются на него.
    pub fn with_white_layer() -> Self {
        Self {
            assets: vec![TextureAsset {
                name: "white".into(),
                rgba: vec![255; (TEXTURE_SIZE * TEXTURE_SIZE * 4) as usize],
            }],
            generations: vec![crate::next_asset_generation()],
        }
    }

    /// Добавляет текстуру (RGBA8 любого размера) с nearest-ресемплингом до
    /// квадратной [`TEXTURE_SIZE`]. Возвращает номер слоя для материала.
    pub fn push(&mut self, name: String, rgba: &[u8], w: u32, h: u32) -> u32 {
        let resized = Self::resized(rgba, w, h);
        self.assets.push(TextureAsset {
            name,
            rgba: resized,
        });
        self.generations.push(crate::next_asset_generation());
        self.assets.len() as u32 - 1
    }

    /// Замена содержимого слоя на месте (этап 15c, реимпорт): слой и имя
    /// стабильны — материалы не ремапятся, рендер перезаливает слой по
    /// новому поколению. false — индекс вне библиотеки.
    pub fn replace_layer(&mut self, index: usize, rgba: &[u8], w: u32, h: u32) -> bool {
        let Some(asset) = self.assets.get_mut(index) else {
            return false;
        };
        asset.rgba = Self::resized(rgba, w, h);
        if let Some(g) = self.generations.get_mut(index) {
            *g = crate::next_asset_generation();
        }
        true
    }

    /// Ресемплинг до [`TEXTURE_SIZE`]² (nearest), если размер иной.
    fn resized(rgba: &[u8], w: u32, h: u32) -> Vec<u8> {
        assert_eq!(w as usize * h as usize * 4, rgba.len(), "rgba размер");
        if w == TEXTURE_SIZE && h == TEXTURE_SIZE {
            rgba.to_vec()
        } else {
            resample_nearest(rgba, w, h, TEXTURE_SIZE, TEXTURE_SIZE)
        }
    }

    pub fn len(&self) -> usize {
        self.assets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.assets.is_empty()
    }

    /// Пиксели слоя-записи (индексация как в библиотеке, слой = индекс).
    pub fn asset(&self, index: usize) -> &TextureAsset {
        &self.assets[index]
    }

    /// Поколение слоя (растёт при replace_layer; 0 — залит push'ем).
    pub fn generation(&self, index: usize) -> u64 {
        self.generations.get(index).copied().unwrap_or(0)
    }

    /// Имя по слою материала (0 = белый «нет текстуры»).
    pub fn name_of(&self, layer: u32) -> &str {
        self.assets
            .get(layer as usize)
            .map(|a| a.name.as_str())
            .unwrap_or("white")
    }

    /// Слой по имени сцены; None — имя неизвестно.
    pub fn id_of(&self, name: &str) -> Option<u32> {
        self.assets
            .iter()
            .position(|a| a.name == name)
            .map(|i| i as u32)
    }
}

/// Nearest-ресемплинг RGBA8 (без зависимостей; для альбедо-текстур
/// редактора качества достаточно).
fn resample_nearest(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity((dw * dh * 4) as usize);
    for y in 0..dh {
        let sy = (y * sh / dh).min(sh - 1);
        for x in 0..dw {
            let sx = (x * sw / dw).min(sw - 1);
            let s = ((sy * sw + sx) * 4) as usize;
            out.extend_from_slice(&src[s..s + 4]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Слой 0 — белый; push возвращает слои по порядку; id_of/name_of согласованы.
    #[test]
    fn library_layers_are_stable() {
        let mut lib = TextureLibrary::with_white_layer();
        assert_eq!(lib.len(), 1);
        assert_eq!(lib.name_of(0), "white");

        // 1×1 красная текстура → ресемплинг до 512² слоя 1.
        let red = [255u8, 0, 0, 255];
        let layer = lib.push("red".into(), &red, 1, 1);
        assert_eq!(layer, 1, "первый пользовательский слой = 1");
        assert_eq!(lib.id_of("red"), Some(1));
        assert_eq!(lib.name_of(1), "red");
        assert_eq!(lib.id_of("нет"), None);

        let pixels = lib.asset(0).rgba.len();
        assert_eq!(pixels, (TEXTURE_SIZE * TEXTURE_SIZE * 4) as usize);
        // Красный растянут: первая пиксельная четвёрка красная.
        assert_eq!(&lib.asset(1).rgba[..4], &[255, 0, 0, 255]);
    }

    /// Ресемплинг: апскейл 1×1 → 2×2 дублирует пиксель.
    #[test]
    fn resample_nearest_scales() {
        let out = resample_nearest(&[1, 2, 3, 255], 1, 1, 2, 2);
        assert_eq!(out, vec![1u8, 2, 3, 255].repeat(4));
    }

    /// replace_layer (этап 15c): слой и имя стабильны, пиксели обновлены,
    /// поколение слоя выросло; вне библиотеки — false.
    #[test]
    fn replace_layer_bumps_generation() {
        let mut lib = TextureLibrary::with_white_layer();
        let red = [255u8, 0, 0, 255];
        let layer = lib.push("red".into(), &red, 1, 1);
        let gen0 = lib.generation(layer as usize);

        let green = [0u8, 255, 0, 255];
        assert!(lib.replace_layer(layer as usize, &green, 1, 1), "замена");
        assert_eq!(lib.name_of(layer), "red", "имя не тронуто");
        assert!(lib.generation(layer as usize) > gen0, "поколение выросло");
        assert_eq!(&lib.asset(layer as usize).rgba[..4], &[0, 255, 0, 255]);
        assert!(!lib.replace_layer(999, &green, 1, 1), "вне библиотеки");
    }
}
