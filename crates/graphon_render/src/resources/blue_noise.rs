//! Скалярный спатиотемпоральный blue-noise тайл 64×64 (Wolfe et al. 2021,
//! «Scalar Spatiotemporal Blue Noise Masks»): void-and-cluster в один
//! прогон (без фазы релаксации — порядок заполнения пустот сам даёт
//! ранговое распределение). Детерминирован: фиксированное зерно LCG,
//! вывод зависит только от кода. Генерируется один раз при создании
//! ресурсов кадра; хост-стоимость ~16 млн простых операций (менее сотни
//! миллисекунд в debug).
//!
//! Использование — дизер среза альфы в тенях (fs_shadow/fs_sg_shadow):
//! `fract(blue_px + golden_ratio · frame)` вместо time-хэша: пространство
//! — синий шум (высокочастотные остатки, нет низкочастотных пятен),
//! время — последовательность золотого сечения; теневой TAA сходится
//! быстрее, чем с белым хэшем. При VGSF max_history=2 вместо золотой
//! фазы используются взаимодополняющие середины R8 рангов.

/// Размер стороны тайла (64×64 = 4096 значений, по одному на пиксель
/// тайла с Repeat-адресацией — период покрывает атлас теней целиком).
pub(crate) const BLUE_NOISE_TILE: usize = 64;

/// Σ wᵢ·wⱼ по пространству для σ слишком велико для быстрой проверки;
/// контроль качества — детерминизм и среднее около 0.5 (тест ниже).
pub(crate) fn blue_noise_tile() -> Vec<u8> {
    const N: usize = BLUE_NOISE_TILE;
    const CELLS: usize = N * N;
    // Гауссово ядро, σ = N/32 · 1.0 ≈ 2.0: радиус 3σ ≈ 6 — окно 13×13.
    // Адресация wrap-around — тайл бесшовно повторяется (Repeat).
    const R: i32 = 6;
    let sigma = 2.0f32;
    let mut kernel = [0f32; ((2 * R + 1) * (2 * R + 1)) as usize];
    for dy in -R..=R {
        for dx in -R..=R {
            let d2 = (dx * dx + dy * dy) as f32;
            kernel[((dy + R) * (2 * R + 1) + (dx + R)) as usize] =
                (-d2 / (2.0 * sigma * sigma)).exp();
        }
    }
    // Энергия клетки: сумма кернела по занятым точкам + микроджиттер для
    // детерминированного разрыва равенств (без него — решёточные артефакты).
    let mut rng = 0x9E3779B9u32;
    let mut jitter = [0f32; CELLS];
    for j in jitter.iter_mut() {
        rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
        *j = f32::from_bits((rng >> 9) | 0x3F800000) - 1.0; // [0, 1)
    }
    let mut energy = vec![0f32; CELLS];
    let mut taken = [false; CELLS];
    let mut rank = [0u16; CELLS];
    for step in 0..CELLS {
        // Void: пустая клетка минимальной энергии (джиттер ломает тай-брейки).
        let mut best = 0usize;
        let mut best_e = f32::INFINITY;
        for (i, &e) in energy.iter().enumerate() {
            if taken[i] {
                continue;
            }
            let key = e * 1024.0 + jitter[i];
            if key < best_e {
                best_e = key;
                best = i;
            }
        }
        taken[best] = true;
        rank[best] = step as u16;
        // Cluster: размазать кернел по окну (wrap — бесшовность тайла).
        let bx = (best % N) as i32;
        let by = (best / N) as i32;
        for dy in -R..=R {
            for dx in -R..=R {
                let x = (bx + dx).rem_euclid(N as i32) as usize;
                let y = (by + dy).rem_euclid(N as i32) as usize;
                energy[y * N + x] += kernel[((dy + R) * (2 * R + 1) + (dx + R)) as usize];
            }
        }
    }
    // Значение пикселя = ранг заполнения, нормированный в [0, 255].
    rank.iter()
        .map(|&r| ((r as f32 / (CELLS - 1) as f32) * 255.0).round() as u8)
        .collect()
}

/// The atlas upload and packed frame data use the same immutable rank tile.
pub(crate) fn cached_blue_noise_tile() -> &'static [u8] {
    static TILE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    TILE.get_or_init(blue_noise_tile)
}

/// Pack R8 ranks into uniform-compatible 32-bit words. Frame uploads copy
/// the f32 bit patterns without arithmetic; WGSL reads them as vec4u.
pub(crate) fn packed_blue_noise_words() -> &'static [f32] {
    static WORDS: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
    WORDS.get_or_init(|| {
        cached_blue_noise_tile()
            .chunks_exact(4)
            .map(|bytes| f32::from_bits(u32::from_le_bytes(bytes.try_into().unwrap())))
            .collect()
    })
}

/// Independent GI sampling atlas. The spatial ranks come from the engine's
/// void-and-cluster blue-noise tile; the temporal ranks follow a 64-step
/// bit-reversed (farthest-point) schedule. This separable construction preserves
/// blue-noise spatial slices and low-discrepancy temporal tracks without
/// introducing the world-space float-hash bands of the legacy GI sampler.
/// RG8: r = radial variate, g = azimuth variate; the atlas is independent
/// of the alpha-dither mode or whether post-process dithering is enabled.
pub(crate) const GI_STBN_SIZE: usize = 128;
pub(crate) const GI_STBN_FRAMES: usize = 64;

pub(crate) fn cached_gi_stbn_atlas() -> &'static [u8] {
    static ATLAS: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    ATLAS.get_or_init(|| {
        let spatial = cached_blue_noise_tile();
        let mut pixels = vec![0u8; GI_STBN_SIZE * GI_STBN_SIZE * GI_STBN_FRAMES * 2];
        for frame in 0..GI_STBN_FRAMES {
            // 6-bit reversal distributes consecutive frames across the
            // sampling interval before revisiting nearby temporal strata.
            let temporal_r = (frame as u8).reverse_bits() >> 2;
            let temporal_g = (((frame * 37) & 63) as u8).reverse_bits() >> 2;
            for y in 0..GI_STBN_SIZE {
                for x in 0..GI_STBN_SIZE {
                    // Scramble the four 64x64 quadrants through isometries,
                    // retaining the original void-and-cluster rank spectrum.
                    let quadrant = (x / BLUE_NOISE_TILE) + 2 * (y / BLUE_NOISE_TILE);
                    let sx = x % BLUE_NOISE_TILE;
                    let sy = y % BLUE_NOISE_TILE;
                    let (rx, ry) = if (quadrant & 1) != 0 {
                        (sy, BLUE_NOISE_TILE - 1 - sx)
                    } else {
                        (sx, sy)
                    };
                    let r = spatial[((ry + quadrant * 11) & 63) * 64 + ((rx + quadrant * 17) & 63)];
                    // A distinct spatial phase and axis swap decorrelate
                    // azimuth from radial samples without a world-space hash.
                    let g = spatial
                        [((rx + 29 + quadrant * 7) & 63) * 64 + ((ry + 13 + quadrant * 19) & 63)];
                    let i = ((frame * GI_STBN_SIZE + y) * GI_STBN_SIZE + x) * 2;
                    pixels[i] = r.wrapping_add(temporal_r * 4);
                    pixels[i + 1] = g.wrapping_add(temporal_g * 4);
                }
            }
        }
        pixels
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gi_stbn_has_independent_spatial_and_temporal_samples() {
        let atlas = cached_gi_stbn_atlas();
        assert_eq!(
            atlas.len(),
            GI_STBN_SIZE * GI_STBN_SIZE * GI_STBN_FRAMES * 2
        );
        // Every pixel visits 64 distinct temporal strata in each channel.
        for &(x, y) in &[(0, 0), (12, 31), (63, 63), (64, 64), (127, 127)] {
            for channel in 0..2 {
                let mut unique = [false; 256];
                for frame in 0..GI_STBN_FRAMES {
                    let i = ((frame * GI_STBN_SIZE + y) * GI_STBN_SIZE + x) * 2 + channel;
                    unique[atlas[i] as usize] = true;
                }
                assert_eq!(unique.iter().filter(|&&v| v).count(), GI_STBN_FRAMES);
            }
        }
        // Both components must be genuinely different rather than RG copies.
        assert!((0..256).any(|p| atlas[2 * p] != atlas[2 * p + 1]));
    }

    /// Детерминизм: два прогона дают байт-в-байт один тайл (генерация на
    /// старте кадра обязана быть воспроизводимой — иначе тени «плывут»
    /// между запусками).
    #[test]
    fn blue_noise_is_deterministic() {
        assert_eq!(blue_noise_tile(), blue_noise_tile());
    }

    #[test]
    fn complementary_blue_noise_has_exact_half_coverage() {
        let tile = blue_noise_tile();
        for rank in tile {
            let a = (f32::from(rank) + 0.5) / 256.0;
            let b = 1.0 - a;
            assert_eq!(u32::from(a <= 0.5) + u32::from(b <= 0.5), 1);
            assert!(a > 0.0 && a < 1.0 && b > 0.0 && b < 1.0);
        }
    }

    #[test]
    fn packed_dither_ranks_match_the_texture() {
        let tile = cached_blue_noise_tile();
        let words = packed_blue_noise_words();
        assert_eq!(words.len() * 4, tile.len());
        for (index, &rank) in tile.iter().enumerate() {
            let word = words[index / 4].to_bits();
            assert_eq!(((word >> ((index % 4) * 8)) & 255) as u8, rank);
        }
    }

    /// Распределение значений покрывает весь диапазон и среднее около 0.5 —
    /// дизер не смещает среднюю прозрачность (иначе тени дрейфуют яркостью).
    #[test]
    fn blue_noise_distribution_is_uniform() {
        let t = blue_noise_tile();
        assert_eq!(t.len(), BLUE_NOISE_TILE * BLUE_NOISE_TILE);
        let mut seen = [false; 256];
        let mut sum = 0u64;
        for &v in &t {
            seen[v as usize] = true;
            sum += v as u64;
        }
        let distinct = seen.iter().filter(|&&s| s).count();
        assert!(
            distinct > 200,
            "ранговое распределение деградировало: {distinct} значений"
        );
        let mean = sum as f32 / t.len() as f32 / 255.0;
        assert!(
            (0.48..=0.52).contains(&mean),
            "среднее {mean} вне 0.48..0.52"
        );
    }
}
