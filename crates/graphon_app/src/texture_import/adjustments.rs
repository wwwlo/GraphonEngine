use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextureAdjustments {
    pub brightness: f32,
    pub brightness_curve: f32,
    pub vibrance: f32,
    pub saturation: f32,
    pub rgb_curve: f32,
    pub hue: f32,
    pub min_alpha: f32,
    pub max_alpha: f32,
    pub chroma_key: bool,
    pub chroma_threshold: f32,
    pub chroma_color: [u8; 3],
}

impl Default for TextureAdjustments {
    fn default() -> Self {
        Self {
            brightness: 1.0,
            brightness_curve: 1.0,
            vibrance: 0.0,
            saturation: 1.0,
            rgb_curve: 1.0,
            hue: 0.0,
            min_alpha: 0.0,
            max_alpha: 1.0,
            chroma_key: false,
            chroma_threshold: 0.05,
            chroma_color: [0, 255, 0],
        }
    }
}

impl TextureAdjustments {
    pub(super) fn normalized(&self) -> Self {
        fn bounded(v: f32, default: f32, min: f32, max: f32) -> f32 {
            if v.is_finite() {
                v.clamp(min, max) + 0.0
            } else {
                default
            }
        }
        let min_alpha = bounded(self.min_alpha, 0.0, 0.0, 1.0);
        let max_alpha = bounded(self.max_alpha, 1.0, 0.0, 1.0);
        Self {
            brightness: bounded(self.brightness, 1.0, 0.0, 8.0),
            brightness_curve: bounded(self.brightness_curve, 1.0, 0.1, 4.0),
            vibrance: bounded(self.vibrance, 0.0, -1.0, 1.0),
            saturation: bounded(self.saturation, 1.0, 0.0, 2.0),
            rgb_curve: bounded(self.rgb_curve, 1.0, 0.1, 4.0),
            hue: bounded(self.hue, 0.0, -180.0, 180.0),
            min_alpha: min_alpha.min(max_alpha),
            max_alpha: max_alpha.max(min_alpha),
            chroma_key: self.chroma_key,
            chroma_threshold: bounded(self.chroma_threshold, 0.05, 0.0, 1.0),
            chroma_color: self.chroma_color,
        }
    }

    pub(super) fn append_fingerprint(&self, out: &mut Vec<u8>) {
        let s = self.normalized();
        for value in [
            s.brightness,
            s.brightness_curve,
            s.vibrance,
            s.saturation,
            s.rgb_curve,
            s.hue,
            s.min_alpha,
            s.max_alpha,
            s.chroma_threshold,
        ] {
            out.extend(value.to_le_bytes());
        }
        out.push(u8::from(s.chroma_key));
        out.extend(s.chroma_color);
    }

    pub(super) fn adjusts_alpha(&self) -> bool {
        self.min_alpha != 0.0 || self.max_alpha != 1.0
    }

    pub(super) fn remap_alpha(&self, a: f32) -> f32 {
        self.min_alpha + a.clamp(0.0, 1.0) * (self.max_alpha - self.min_alpha)
    }

    fn changes_rgb(&self) -> bool {
        self.brightness != 1.0
            || self.brightness_curve != 1.0
            || self.vibrance != 0.0
            || self.saturation != 1.0
            || self.rgb_curve != 1.0
            || self.hue != 0.0
    }

    pub(super) fn apply_rgba8(&self, rgba: &mut [u8], color: bool, srgb: bool) {
        let s = self.normalized();
        let change_rgb = color && s.changes_rgb();
        let chroma = color && s.chroma_key;
        if !change_rgb && !chroma && !s.adjusts_alpha() {
            return;
        }
        for px in rgba.chunks_exact_mut(4) {
            let encoded = [px[0], px[1], px[2]];
            let rgb = encoded.map(|v| f32::from(v) / 255.0);
            let keyed = chroma
                && rgb
                    .iter()
                    .zip(s.chroma_color)
                    .map(|(x, k)| (x - f32::from(k) / 255.0).powi(2))
                    .sum::<f32>()
                    <= 3.0 * s.chroma_threshold * s.chroma_threshold;
            if change_rgb {
                let linear = if srgb {
                    rgb.map(crate::tex_codec::srgb_to_linear)
                } else {
                    rgb
                };
                let rgb = s.color_transform(linear);
                let rgb = if srgb {
                    rgb.map(crate::tex_codec::linear_to_srgb)
                } else {
                    rgb
                };
                for (value, dst) in rgb.into_iter().zip(&mut px[..3]) {
                    *dst = (value * 255.0).round() as u8;
                }
            }
            if keyed {
                px[3] = 0;
            } else if s.adjusts_alpha() {
                px[3] = (s.remap_alpha(f32::from(px[3]) / 255.0) * 255.0).round() as u8;
            }
        }
    }

    fn color_transform(&self, rgb: [f32; 3]) -> [f32; 3] {
        let mut rgb = rgb.map(|c| (c * self.brightness).clamp(0.0, 1.0));
        let y = luminance(rgb);
        if y > 0.0 && self.brightness_curve != 1.0 {
            let scale = y.powf(self.brightness_curve - 1.0);
            rgb = rgb.map(|c| (c * scale).clamp(0.0, 1.0));
        }
        if self.saturation != 1.0 || self.vibrance != 0.0 {
            let y = luminance(rgb);
            let (lo, hi) = extrema(rgb);
            let chroma = if hi > 0.0 { (hi - lo) / hi } else { 0.0 };
            let saturation = self.saturation * (1.0 + self.vibrance * (1.0 - chroma));
            rgb = rgb.map(|c| (y + (c - y) * saturation).clamp(0.0, 1.0));
        }
        if self.hue != 0.0 {
            rgb = rotate_hue(rgb, self.hue);
        }
        rgb.map(|c| c.clamp(0.0, 1.0).powf(self.rgb_curve))
    }
}

fn luminance(rgb: [f32; 3]) -> f32 {
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
}

fn extrema(rgb: [f32; 3]) -> (f32, f32) {
    (
        rgb[0].min(rgb[1]).min(rgb[2]),
        rgb[0].max(rgb[1]).max(rgb[2]),
    )
}

fn rotate_hue([r, g, b]: [f32; 3], degrees: f32) -> [f32; 3] {
    let (lo, hi) = extrema([r, g, b]);
    let c = hi - lo;
    if c == 0.0 {
        return [r, g, b];
    }
    let h = if hi == r {
        (g - b) / c
    } else if hi == g {
        2.0 + (b - r) / c
    } else {
        4.0 + (r - g) / c
    };
    let h = (h + degrees / 60.0).rem_euclid(6.0);
    let x = c * (1.0 - (h.rem_euclid(2.0) - 1.0).abs());
    let rgb = match h as u32 {
        0 => [c, x, 0.0],
        1 => [x, c, 0.0],
        2 => [0.0, c, x],
        3 => [0.0, x, c],
        4 => [x, 0.0, c],
        _ => [c, 0.0, x],
    };
    rgb.map(|v| v + lo)
}
