//! Asset-side parser. Work is bounded and done once per load/reload, never per pixel or frame.
use std::hash::{DefaultHasher, Hash, Hasher};

pub const MAX_CUBE_SIZE: u32 = 65;
pub const MAX_CUBE_BYTES: usize = 32 * 1024 * 1024;

/// Standard .cube 3D only. Rows advance R first, then G, then B (matching wgpu x/y/z).
/// The encoded display input is clamped to DOMAIN_MIN/MAX, without an extra sRGB transfer.
#[derive(Clone, Debug)]
pub struct CubeLut {
    pub(super) size: u32,
    pub(super) min: [f32; 3],
    pub(super) inv_span: [f32; 3],
    pub(super) pixels: Vec<[u16; 4]>,
    key: u64,
    display_identity: bool,
}

fn triple<'a>(mut words: impl Iterator<Item = &'a str>) -> Option<[f32; 3]> {
    let mut result = [0.; 3];
    for x in &mut result {
        *x = words
            .next()?
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite())?;
    }
    words.next().is_none().then_some(result)
}

impl CubeLut {
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.len() > MAX_CUBE_BYTES {
            return Err("3D LUT exceeds 32 MiB".into());
        }
        let mut size = None;
        let mut low = None;
        let mut high = None;
        let mut pixels = Vec::new();
        for (i, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
            let code = line.split('#').next().unwrap_or("").trim();
            let mut words = code.split_ascii_whitespace();
            let Some(tag) = words.next() else { continue };
            let fail = |msg: &str| format!(".cube line {}: {msg}", i + 1);
            let header = pixels.is_empty();
            match tag {
                "TITLE" if header => continue,
                "DOMAIN_MIN" | "DOMAIN_MAX" if header => {
                    let field = if tag == "DOMAIN_MIN" {
                        &mut low
                    } else {
                        &mut high
                    };
                    if field.is_some() {
                        return Err(fail("duplicate domain header"));
                    }
                    *field = Some(
                        triple(words).ok_or_else(|| fail("expected three finite domain values"))?,
                    );
                }
                "LUT_3D_SIZE" if header => {
                    let n = words
                        .next()
                        .and_then(|v| v.parse::<u32>().ok())
                        .filter(|v| (2..=MAX_CUBE_SIZE).contains(v))
                        .ok_or_else(|| fail("LUT_3D_SIZE must be 2..65"))?;
                    if words.next().is_some() || size.replace(n).is_some() {
                        return Err(fail("invalid or duplicate LUT_3D_SIZE"));
                    }
                    pixels.reserve_exact(n.pow(3) as usize);
                }
                "LUT_1D_SIZE" => {
                    return Err(fail("1D LUTs and combined shapers are not supported"));
                }
                _ => {
                    let n = size.ok_or_else(|| fail("expected LUT_3D_SIZE before data"))?;
                    if pixels.len() >= n.pow(3) as usize {
                        return Err(fail("extra LUT rows"));
                    }
                    let row = triple(std::iter::once(tag).chain(words))
                        .filter(|rgb| rgb.iter().all(|v| v.abs() <= 65504.))
                        .ok_or_else(|| fail("expected three finite FP16-representable samples"))?;
                    pixels.push([
                        half::f16::from_f32(row[0]).to_bits(),
                        half::f16::from_f32(row[1]).to_bits(),
                        half::f16::from_f32(row[2]).to_bits(),
                        half::f16::ONE.to_bits(),
                    ]);
                }
            }
        }
        let size = size.ok_or("missing LUT_3D_SIZE")?;
        if pixels.len() != size.pow(3) as usize {
            return Err(format!(
                "expected {} LUT rows, got {}",
                size.pow(3),
                pixels.len()
            ));
        }
        let min = low.unwrap_or([0.; 3]);
        let max = high.unwrap_or([1.; 3]);
        let mut inv_span = [0.; 3];
        for i in 0..3 {
            let span = max[i] - min[i];
            if !(span > 0. && span.is_normal() && span.recip().is_normal()) {
                return Err(
                    "DOMAIN_MAX must exceed DOMAIN_MIN with a finite supported span".into(),
                );
            }
            inv_span[i] = span.recip();
        }
        // Key the representation actually consumed on the GPU, not titles, paths or comments.
        let mut hash = DefaultHasher::new();
        size.hash(&mut hash);
        min.map(f32::to_bits).hash(&mut hash);
        inv_span.map(f32::to_bits).hash(&mut hash);
        pixels.hash(&mut hash);
        let display_identity = min == [0.; 3]
            && max == [1.; 3]
            && pixels.iter().enumerate().all(|(i, c)| {
                let i = i as u32;
                [i % size, (i / size) % size, i / (size * size)]
                    .iter()
                    .enumerate()
                    .all(|(j, &index)| {
                        let decoded = half::f16::from_bits(c[j]);
                        decoded == half::f16::from_f32(index as f32 / (size - 1) as f32)
                    })
            });
        Ok(Self {
            size,
            min,
            inv_span,
            pixels,
            key: hash.finish(),
            display_identity,
        })
    }
    pub fn is_display_identity(&self) -> bool {
        self.display_identity
    }
    pub fn key(&self) -> u64 {
        self.key
    }
    pub fn size(&self) -> u32 {
        self.size
    }
}
