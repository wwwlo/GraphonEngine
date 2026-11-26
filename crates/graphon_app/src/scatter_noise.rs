//! Маска масштаба расселения (порт ObjectPainterWindow_v2.CalculateScaleFromTexture):
//! декод изображения в luma8 + билинейный сэмпл с Repeat. Трипланарная
//! проекция — на стороне кисти (выбор оси по доминантной нормали, как у
//! референса); здесь только декод и сэмпл.

use std::path::Path;
use std::sync::Arc;

/// Декодированная маска: luma8, row-major. Клонирование дешёвое (Arc).
pub struct NoiseMask {
    pub width: u32,
    pub height: u32,
    gray8: Arc<Vec<u8>>,
}

/// Декодирует изображение (любой канальности — сводим к luma) в luma8.
pub fn load_noise_mask(path: &Path) -> Result<NoiseMask, String> {
    let img = image::open(path).map_err(|e| format!("{path:?}: {e}"))?;
    let gray = img.to_luma8();
    let (width, height) = gray.dimensions();
    if width == 0 || height == 0 {
        return Err(format!("{path:?}: пустое изображение"));
    }
    Ok(NoiseMask {
        width,
        height,
        gray8: Arc::new(gray.into_raw()),
    })
}

impl NoiseMask {
    /// Билинейный сэмпл с Repeat-обёрткой (паритет GetPixelBilinear
    /// референса). uv вне [0,1] тайлится — мировая проекция не клатчится.
    pub fn sample(&self, u: f32, v: f32) -> f32 {
        let w = self.width as f32;
        let h = self.height as f32;
        let x = u.rem_euclid(1.0) * w - 0.5;
        let y = v.rem_euclid(1.0) * h - 0.5;
        let x0 = x.floor().rem_euclid(w) as u32;
        let y0 = y.floor().rem_euclid(h) as u32;
        let x1 = (x0 + 1) % self.width;
        let y1 = (y0 + 1) % self.height;
        let fx = x - x.floor();
        let fy = y - y.floor();
        let g = |x: u32, y: u32| self.gray8[(y * self.width + x) as usize] as f32 / 255.0;
        let a = g(x0, y0) * (1.0 - fx) + g(x1, y0) * fx;
        let b = g(x0, y1) * (1.0 - fx) + g(x1, y1) * fx;
        a * (1.0 - fy) + b * fy
    }

    /// Множитель масштаба для мировой точки: трипланар по доминантной оси
    /// нормали (XZ для пола/потолка, ZY для X-стен, XY для Z-стен),
    /// uv = позиция / tile; результат — лerp(min, max, luma).
    pub fn factor(
        &self,
        world: glam::Vec3,
        normal: glam::Vec3,
        min: f32,
        max: f32,
        tile: f32,
    ) -> f32 {
        let tile = tile.max(0.01);
        let (ax, ay, az) = (normal.x.abs(), normal.y.abs(), normal.z.abs());
        let (u, v) = if ay >= ax && ay >= az {
            (world.x, world.z)
        } else if ax >= az {
            (world.z, world.y)
        } else {
            (world.x, world.y)
        };
        let luma = self.sample(u / tile, v / tile);
        min + (max - min) * luma
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask() -> NoiseMask {
        // 2×2 градиент: чёрный, серый, серый, белый.
        NoiseMask {
            width: 2,
            height: 2,
            gray8: Arc::new(vec![0, 128, 128, 255]),
        }
    }

    #[test]
    fn sample_bilinear_repeat() {
        let m = mask();
        assert_eq!(m.sample(0.25, 0.25), 0.0);
        assert_eq!(m.sample(0.75, 0.75), 1.0);
        // Тайлинг: за границей — то же, что и в начале.
        assert_eq!(m.sample(1.25, 0.25), 0.0);
        assert_eq!(m.sample(-0.75, 0.25), 0.0);
    }

    #[test]
    fn factor_triplanar_dominant_axis() {
        let m = mask();
        // Пол (нормаль +Y): XZ-проекция. Позиции, кратные тайлу, дают
        // одинаковый множитель (мировая проекция стабильна).
        let a = m.factor(glam::vec3(1.0, 0.0, 1.0), glam::Vec3::Y, 0.5, 1.5, 4.0);
        let b = m.factor(glam::vec3(5.0, 3.0, 5.0), glam::Vec3::Y, 0.5, 1.5, 4.0);
        assert_eq!(a, b, "мировой тайл не зависит от абсолютной позиции");
        assert!((0.5..=1.5).contains(&a));
        // Диапазон min==max — множитель константа.
        assert_eq!(
            m.factor(glam::Vec3::ZERO, glam::Vec3::Y, 1.0, 1.0, 4.0),
            1.0
        );
    }
}
