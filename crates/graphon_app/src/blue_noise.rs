//! Offline blue-noise texture production. No generation runs on the render frame.
#[cfg(test)]
mod acceptance;
pub mod analysis;
pub mod codec;
pub mod gpu;
mod gpu_fft;
#[cfg(test)]
mod material_acceptance;
mod spectral;
mod temporal;
pub mod ui;
mod void_cluster;

use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Algorithm {
    #[default]
    Classic,
    VoidAndCluster,
    Spatiotemporal,
    Optimized,
    Perceptual,
    Anisotropic,
    Multiscale,
    White,
    InterleavedGradient,
}
impl Algorithm {
    pub const ALL: [Self; 9] = [
        Self::Classic,
        Self::VoidAndCluster,
        Self::Spatiotemporal,
        Self::Optimized,
        Self::Perceptual,
        Self::Anisotropic,
        Self::Multiscale,
        Self::White,
        Self::InterleavedGradient,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Classic => "Classic Blue Noise",
            Self::VoidAndCluster => "Void-and-Cluster",
            Self::Spatiotemporal => "Spatiotemporal Blue Noise",
            Self::Optimized => "Optimized Blue Noise",
            Self::Perceptual => "Perceptual Blue Noise",
            Self::Anisotropic => "Anisotropic Blue Noise",
            Self::Multiscale => "Multi-scale Blue Noise",
            Self::White => "White Noise (reference)",
            Self::InterleavedGradient => "Interleaved Gradient (reference)",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BitDepth {
    #[default]
    R8,
    R16,
}
impl BitDepth {
    pub fn bytes(self) -> usize {
        if self == Self::R8 {
            1
        } else {
            2
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    #[default]
    Balanced,
    HighFrequency,
    Soft,
    Perceptual,
    TemporalStable,
    Anisotropic,
    Custom,
}
impl Profile {
    pub const ALL: [Self; 7] = [
        Self::Balanced,
        Self::HighFrequency,
        Self::Soft,
        Self::Perceptual,
        Self::TemporalStable,
        Self::Anisotropic,
        Self::Custom,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Balanced => "Balanced",
            Self::HighFrequency => "High Frequency",
            Self::Soft => "Soft Blue Noise",
            Self::Perceptual => "Perceptual",
            Self::TemporalStable => "Temporal Stable",
            Self::Anisotropic => "Anisotropic",
            Self::Custom => "Custom",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Spectrum {
    pub low_frequency_suppression: f32,
    pub peak_frequency: f32,
    pub spectral_bandwidth: f32,
    pub spectral_slope: f32,
    pub isotropy: f32,
    pub anisotropy_direction: f32,
    pub anisotropy_strength: f32,
    pub optimization_iterations: u32,
    pub temporal_weight: f32,
    pub spatial_weight: f32,
}
impl Default for Spectrum {
    fn default() -> Self {
        Self {
            low_frequency_suppression: 0.9,
            peak_frequency: 0.31,
            spectral_bandwidth: 0.17,
            spectral_slope: 0.25,
            isotropy: 1.0,
            anisotropy_direction: 0.0,
            anisotropy_strength: 0.0,
            optimization_iterations: 1024,
            temporal_weight: 1.0,
            spatial_weight: 1.0,
        }
    }
}
impl Spectrum {
    pub fn preset(profile: Profile) -> Self {
        let mut p = Self::default();
        match profile {
            Profile::HighFrequency => {
                p.peak_frequency = 0.42;
                p.low_frequency_suppression = 1.0;
            }
            Profile::Soft => {
                p.peak_frequency = 0.24;
                p.spectral_bandwidth = 0.12;
            }
            Profile::Perceptual => {
                p.peak_frequency = 0.39;
                p.optimization_iterations = 4096;
            }
            Profile::TemporalStable => {
                p.temporal_weight = 2.0;
                p.optimization_iterations = 4096;
            }
            Profile::Anisotropic => {
                p.isotropy = 0.3;
                p.anisotropy_strength = 0.7;
            }
            Profile::Balanced | Profile::Custom => {}
        }
        p
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Viewing {
    /// Distance from the monitor, centimeters.
    pub distance_cm: f32,
    pub ppi: f32,
    pub display_width: u32,
    pub display_height: u32,
    pub luminance_cd_m2: f32,
    pub contrast: f32,
    pub amplitude: f32,
}
impl Default for Viewing {
    fn default() -> Self {
        Self {
            distance_cm: 60.0,
            ppi: 96.0,
            display_width: 1920,
            display_height: 1080,
            luminance_cd_m2: 120.0,
            contrast: 0.5,
            amplitude: 0.05,
        }
    }
}

/// Version of the deterministic generation recipe; missing in earlier assets means v1.
pub const GENERATOR_VERSION: u32 = 2;

fn legacy_version() -> u32 {
    1
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Parameters {
    #[serde(default = "legacy_version")]
    pub generation_version: u32,
    pub algorithm: Algorithm,
    pub size: u32,
    pub layers: u32,
    pub bit_depth: BitDepth,
    pub seed: u64,
    pub tileable: bool,
    pub temporal_tileable: bool,
    pub profile: Profile,
    pub spectrum: Spectrum,
    pub viewing: Viewing,
}
impl Default for Parameters {
    fn default() -> Self {
        Self {
            generation_version: GENERATOR_VERSION,
            algorithm: Algorithm::Classic,
            size: 64,
            layers: 16,
            bit_depth: BitDepth::R8,
            seed: 12345,
            tileable: true,
            temporal_tileable: true,
            profile: Profile::Balanced,
            spectrum: Spectrum::default(),
            viewing: Viewing::default(),
        }
    }
}
impl Parameters {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=GENERATOR_VERSION).contains(&self.generation_version) {
            return Err(format!(
                "Unsupported Blue Noise generator version {}",
                self.generation_version
            ));
        }
        if ![16, 32, 64, 128, 256, 512].contains(&self.size) {
            return Err("TextureSize must be 16, 32, 64, 128, 256, or 512".into());
        }
        if !(self.layers == 1 && self.algorithm != Algorithm::Spatiotemporal)
            && ![8, 16, 32, 64].contains(&self.layers)
        {
            return Err("STBN frames must be 8, 16, 32, or 64".into());
        }
        let s = &self.spectrum;
        let v = &self.viewing;
        if ![
            s.low_frequency_suppression,
            s.peak_frequency,
            s.spectral_bandwidth,
            s.spectral_slope,
            s.isotropy,
            s.anisotropy_direction,
            s.anisotropy_strength,
            s.temporal_weight,
            s.spatial_weight,
            v.distance_cm,
            v.ppi,
            v.luminance_cd_m2,
            v.contrast,
            v.amplitude,
        ]
        .iter()
        .all(|n| n.is_finite())
            || s.peak_frequency <= 0.0
            || s.spectral_bandwidth <= 0.0
            || v.distance_cm <= 0.0
            || v.ppi <= 0.0
            || v.luminance_cd_m2 <= 0.0
            || v.display_width == 0
            || v.display_height == 0
            || s.optimization_iterations > 2_000_000
        {
            return Err("Invalid noise spectrum or viewing parameters".into());
        }
        Ok(())
    }
    pub fn frame_count(&self) -> usize {
        if self.algorithm == Algorithm::Spatiotemporal {
            self.layers as usize
        } else {
            1
        }
    }

    // Keep the shared spectrum untouched when switching modes or comparing A/B.
    fn directional_strength(&self) -> f32 {
        if self.generation_version >= 2
            && self.algorithm == Algorithm::Anisotropic
            && self.spectrum.anisotropy_strength == 0.0
        {
            1.0
        } else {
            self.spectrum.anisotropy_strength
        }
    }
}

#[derive(Clone, Debug)]
pub struct Texture {
    pub parameters: Parameters,
    /// Full precision, linear single-channel normalized samples.
    pub pixels: Vec<u16>,
}
impl Texture {
    pub fn width(&self) -> usize {
        self.parameters.size as usize
    }
    pub fn layers(&self) -> usize {
        self.parameters.frame_count()
    }
    pub fn byte_len(&self) -> usize {
        self.pixels.len() * self.parameters.bit_depth.bytes()
    }
    pub fn quantized(&self) -> Vec<u8> {
        if self.parameters.bit_depth == BitDepth::R8 {
            self.pixels
                .iter()
                .map(|&v| ((v as u32 * 255 + 32767) / 65535) as u8)
                .collect()
        } else {
            self.pixels.iter().flat_map(|v| v.to_le_bytes()).collect()
        }
    }
}

#[derive(Clone)]
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed ^ 0x9E37_79B9_7F4A_7C15)
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE_4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn index(&mut self, max: usize) -> usize {
        (self.next() as usize) % max
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
struct Entry {
    score: i32,
    index: usize,
    version: u32,
}

fn energy_score(energy: f32, jitter: f32) -> i32 {
    ((energy * 256.0 + jitter) * 1024.0).clamp(-2.0e9, 2.0e9) as i32
}
fn wrapped(pos: i32, delta: i32, side: usize, tileable: bool) -> Option<usize> {
    let candidate = pos + delta;
    if tileable {
        Some(candidate.rem_euclid(side as i32) as usize)
    } else if (0..side as i32).contains(&candidate) {
        Some(candidate as usize)
    } else {
        None
    }
}

/// Progressive rank distribution with incremental periodic Gaussian density updates.
/// The priority heap is periodically rebuilt so stale energy updates do not accumulate.
fn progressive_rank(
    p: &Parameters,
    seed: u64,
    progress: &impl Fn(f32),
    cancelled: &impl Fn() -> bool,
) -> Result<Vec<u16>, String> {
    let side = p.size as usize;
    let count = side * side;
    let s = &p.spectrum;
    let sigma = (1.0
        + s.low_frequency_suppression.clamp(0.0, 1.5) * 1.3
        + (0.32 - s.peak_frequency).clamp(-0.2, 0.3) * 2.0)
        .clamp(0.8, 3.2);
    let radius = (sigma * 2.5).ceil() as i32;
    let ang = s.anisotropy_direction.to_radians();
    let (sin, cos) = ang.sin_cos();
    let anisotropy = (p.directional_strength() * (1.0 - s.isotropy * 0.5)).clamp(0.0, 0.95);
    let mut kernel = Vec::new();
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let xr = dx as f32 * cos + dy as f32 * sin;
            let yr = dy as f32 * cos - dx as f32 * sin;
            let d2 = xr * xr / (1.0 + anisotropy) + yr * yr / (1.0 - anisotropy);
            kernel.push((dx, dy, (-0.5 * d2 / (sigma * sigma)).exp()));
        }
    }
    let mut rng = Rng::new(seed);
    let jitter: Vec<f32> = (0..count)
        .map(|_| ((rng.next() >> 40) as f32) / ((1u32 << 24) as f32))
        .collect();
    let mut energy = vec![0.0f32; count];
    let mut taken = vec![false; count];
    let mut version = vec![0u32; count];
    let mut heap = BinaryHeap::with_capacity(count);
    let mut ranks = vec![0u16; count];
    for (index, &j) in jitter.iter().enumerate() {
        heap.push(Reverse(Entry {
            score: energy_score(0.0, j),
            index,
            version: 0,
        }));
    }
    for step in 0..count {
        if step % 128 == 0 {
            progress(step as f32 / count as f32);
            if cancelled() {
                return Err("Generation cancelled".into());
            }
        }
        let selected = loop {
            let Some(Reverse(entry)) = heap.pop() else {
                return Err("Density heap exhausted".into());
            };
            if !taken[entry.index] && version[entry.index] == entry.version {
                break entry.index;
            }
        };
        taken[selected] = true;
        ranks[selected] = ((step as u64 * 65535) / (count as u64 - 1)) as u16;
        let x = (selected % side) as i32;
        let y = (selected / side) as i32;
        for &(dx, dy, weight) in &kernel {
            let (Some(nx), Some(ny)) = (
                wrapped(x, dx, side, p.tileable),
                wrapped(y, dy, side, p.tileable),
            ) else {
                continue;
            };
            let index = ny * side + nx;
            if taken[index] {
                continue;
            }
            energy[index] += weight;
            version[index] = version[index].wrapping_add(1);
            heap.push(Reverse(Entry {
                score: energy_score(energy[index], jitter[index]),
                index,
                version: version[index],
            }));
        }
        if heap.len() > count * 8 {
            heap.clear();
            for index in 0..count {
                if !taken[index] {
                    heap.push(Reverse(Entry {
                        score: energy_score(energy[index], jitter[index]),
                        index,
                        version: version[index],
                    }));
                }
            }
        }
    }
    Ok(ranks)
}

fn hash32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

/// A bijective power-of-two rank shuffle: both CPU and WGSL compute use
/// identical 32-bit integer operations and exact round-to-nearest scaling.
fn white_rank(index: usize, count: usize, seed: u64) -> u16 {
    let mask = (count - 1) as u32;
    let low = seed as u32;
    let high = (seed >> 32) as u32;
    let mut x = ((index as u32) ^ hash32(low)) & mask;
    x ^= x >> 5;
    x = x.wrapping_mul(hash32(high) | 1) & mask;
    x ^= x >> 7;
    x = x.wrapping_mul(hash32(low ^ 0x9e37_79b9) | 1) & mask;
    x ^= x >> 3;
    ((x as u64 * 65535 + mask as u64 / 2) / mask as u64) as u16
}
fn shuffled_ranks(count: usize, seed: u64) -> Vec<u16> {
    (0..count).map(|i| white_rank(i, count, seed)).collect()
}

fn ign_ranks(side: usize, seed: u64) -> Vec<u16> {
    let phase = (hash32(seed as u32 ^ (seed >> 32) as u32) & 65535) as f32 / 65536.0;
    (0..side * side)
        .map(|i| {
            let x = (i % side) as f32;
            let y = (i / side) as f32;
            let v = (52.9829189 * (0.06711056 * x + 0.00583715 * y + phase).fract()).fract();
            (v.clamp(0.0, 1.0) * 65535.0).round() as u16
        })
        .collect()
}

#[derive(Clone, Copy)]
struct Mode {
    fx: i32,
    fy: i32,
    ft: i32,
    target: f64,
    weight: f64,
}

fn csf(p: &Parameters, fx: i32, fy: i32) -> f64 {
    let v = &p.viewing;
    let distance_px = v.ppi as f64 / 2.54 * v.distance_cm as f64;
    let x = fx as f64 / p.size as f64;
    let y = fy as f64 / p.size as f64;
    let (f, gain) = if p.generation_version == 1 {
        let degrees = 2.0 * (0.5 / distance_px).atan().to_degrees();
        ((x.powi(2) + y.powi(2)).sqrt() / degrees.max(1.0e-5), 1.0)
    } else {
        // Average angular sampling across a flat panel, one texel per display pixel.
        let pixels_per_degree = |pixels: u32| {
            let span = 2.0 * (0.5 * pixels as f64 / distance_px).atan().to_degrees();
            pixels as f64 / span
        };
        let cpd =
            (x * pixels_per_degree(v.display_width)).hypot(y * pixels_per_degree(v.display_height));
        // Bounded adaptation heuristic with unit gain at the reference display.
        let l = v.luminance_cd_m2 as f64;
        let reference = Viewing::default().luminance_cd_m2 as f64;
        (cpd, (2.0 * l / (l + reference)).sqrt())
    };
    2.6 * (0.0192 + 0.114 * f) * (-(0.114 * f).powf(1.1)).exp() * gain
}

fn mode_target(p: &Parameters, fx: i32, fy: i32, ft: i32) -> (f64, f64) {
    let s = &p.spectrum;
    let side = p.size as f64;
    let fr = ((fx as f64 / side).powi(2) + (fy as f64 / side).powi(2)).sqrt();
    let ang = (fy as f64).atan2(fx as f64);
    let diff = ang - (s.anisotropy_direction as f64).to_radians();
    let directional = 1.0
        + p.directional_strength().clamp(0.0, 1.0) as f64
            * (1.0 - s.isotropy.clamp(0.0, 1.0) as f64 * 0.5)
            * (2.0 * diff).cos();
    let band = (-(fr - s.peak_frequency as f64).powi(2)
        / (2.0 * (s.spectral_bandwidth as f64).powi(2)))
    .exp();
    let low = 1.0
        - s.low_frequency_suppression.clamp(0.0, 1.0) as f64
            * (-(fr / (s.peak_frequency as f64 * 0.7).max(0.001)).powi(2)).exp();
    let slope = (fr + 0.02).powf(s.spectral_slope as f64);
    let mut target = (0.22 + 1.8 * band) * low * slope * directional.max(0.05);
    if p.algorithm == Algorithm::Multiscale {
        target += 0.5 * (-(fr - 0.14).powi(2) / 0.004).exp();
    }
    let mut weight = if ft == 0 {
        s.spatial_weight.max(0.01) as f64
    } else {
        s.temporal_weight.max(0.01) as f64
    };
    if p.algorithm == Algorithm::Perceptual {
        weight *= csf(p, fx, fy).powi(2) + 0.01;
    }
    if p.algorithm == Algorithm::Spatiotemporal {
        let temporal_frequency = ft.unsigned_abs() as f64 / p.layers as f64;
        let strength =
            s.temporal_weight.max(0.0) as f64 / (s.temporal_weight.max(0.0) as f64 + 0.1);
        target *= 1.0 - strength * (-(temporal_frequency / 0.18).powi(2)).exp();
    }
    (target, weight)
}

/// Update Fourier coefficients of a fixed set of 2D/3D modes under pixel-rank
/// swaps. This optimizes actual frequency-domain error, preserving all ranks.
fn optimize_spectrum(
    p: &Parameters,
    pixels: &mut [u16],
    seed: u64,
    progress: &impl Fn(f32),
    cancelled: &impl Fn() -> bool,
) -> Result<(), String> {
    let n = p.size as usize;
    let plane = n * n;
    let layers = pixels.len() / plane;
    let mut rng = Rng::new(seed ^ 0xC15A_74B5_3A10_99A5);
    let mut modes = Vec::new();
    for _ in 0..48 {
        let fx = rng.index(n / 2) as i32 + 1;
        let fy = rng.index(n / 2) as i32;
        let ft = if layers > 1 {
            rng.index(layers / 2 + 1) as i32
        } else {
            0
        };
        let (target, weight) = mode_target(p, fx, fy, ft);
        modes.push(Mode {
            fx,
            fy,
            ft,
            target,
            weight,
        });
    }
    // Record pair of real/imaginary coefficients at each sampled mode.
    let mut coeff = vec![(0f64, 0f64); modes.len()];
    let tau = std::f64::consts::TAU;
    // All supported extents are powers of two: every phase is an exact index
    // into the same unit-circle table. No trigonometry per pixel per mode.
    let period = n.max(layers);
    let phases: Vec<_> = (0..period)
        .map(|k| (tau * k as f64 / period as f64).sin_cos())
        .collect();
    let phase_index = |mode: &Mode, x: usize, y: usize, t: usize| {
        ((mode.fx as usize * x + mode.fy as usize * y) * (period / n)
            + mode.ft as usize * t * (period / layers))
            & (period - 1)
    };
    for (m, mode) in modes.iter().enumerate() {
        if cancelled() {
            return Err("Generation cancelled".into());
        }
        let mut re = 0.0;
        let mut im = 0.0;
        for (row, data) in pixels.chunks_exact(n).enumerate() {
            let mut k = phase_index(mode, 0, row % n, row / n);
            let step = mode.fx as usize * (period / n);
            for &sample in data {
                let centered = f64::from(sample) / 65535.0 - 0.5;
                let (sn, cs) = phases[k];
                re += centered * cs;
                im -= centered * sn;
                k = (k + step) & (period - 1);
            }
        }
        coeff[m] = (re, im);
    }
    let norm = pixels.len() as f64 / 12.0;
    let mut deltas = Vec::with_capacity(modes.len());
    for iter in 0..p.spectrum.optimization_iterations {
        if iter % 256 == 0 {
            if cancelled() {
                return Err("Generation cancelled".into());
            }
            progress(0.7 + 0.09 * iter as f32 / p.spectrum.optimization_iterations as f32);
        }
        let a = rng.index(pixels.len());
        let b = rng.index(pixels.len());
        if a == b || a / plane != b / plane {
            continue;
        }
        let delta = (pixels[b] as f64 - pixels[a] as f64) / 65535.0;
        if delta.abs() < 1.0e-8 {
            continue;
        }
        let x1 = a % n;
        let y1 = (a / n) % n;
        let x2 = b % n;
        let y2 = (b / n) % n;
        let frame = a / plane;
        let mut error_change = 0f64;
        deltas.clear();
        for (i, mode) in modes.iter().enumerate() {
            let (sa, ca) = phases[phase_index(mode, x1, y1, frame)];
            let (sb, cb) = phases[phase_index(mode, x2, y2, frame)];
            let dr = delta * (ca - cb);
            let di = delta * (sb - sa);
            let old = (coeff[i].0.powi(2) + coeff[i].1.powi(2)) / norm;
            let new = ((coeff[i].0 + dr).powi(2) + (coeff[i].1 + di).powi(2)) / norm;
            error_change +=
                mode.weight * ((new - mode.target).powi(2) - (old - mode.target).powi(2));
            deltas.push((dr, di));
        }
        // Deterministic annealing escapes shallow swap minima without wrecking
        // the uniformly distributed rank histogram.
        let temperature =
            0.02 * (1.0 - iter as f64 / p.spectrum.optimization_iterations.max(1) as f64);
        let accept = error_change < 0.0
            || ((-error_change / temperature.max(1.0e-10)).exp()
                > rng.next() as f64 / u64::MAX as f64);
        if accept {
            pixels.swap(a, b);
            for (c, (dr, di)) in coeff.iter_mut().zip(deltas.iter().copied()) {
                c.0 += dr;
                c.1 += di;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GenerationBackend {
    #[default]
    Cpu,
    GpuReference,
    GpuFourier,
}
impl GenerationBackend {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::GpuReference => "GPU reference",
            Self::GpuFourier => "GPU Fourier + CPU ranks",
        }
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub struct GenerationTiming {
    pub backend: GenerationBackend,
    pub sampling_ms: f64,
    pub optimization_ms: f64,
    /// Global Fourier projection, rank redistribution and any transfer time.
    pub projection_ms: f64,
}

/// All generation runs only on explicit request, off the editor frame loop.
pub fn generate(
    parameters: &Parameters,
    progress: impl Fn(f32),
    cancelled: impl Fn() -> bool,
) -> Result<Texture, String> {
    generate_timed(parameters, progress, cancelled).map(|(texture, _)| texture)
}

pub fn generate_timed(
    parameters: &Parameters,
    progress: impl Fn(f32),
    cancelled: impl Fn() -> bool,
) -> Result<(Texture, GenerationTiming), String> {
    generate_backend(parameters, None, progress, cancelled)
}
/// Uses the editor device for reference compute or the full-frequency projection stage.
pub fn generate_backend(
    parameters: &Parameters,
    gpu: Option<(&wgpu::Device, &wgpu::Queue)>,
    progress: impl Fn(f32),
    cancelled: impl Fn() -> bool,
) -> Result<(Texture, GenerationTiming), String> {
    parameters.validate()?;
    if cancelled() {
        return Err("Generation cancelled".into());
    }
    if let Some((device, queue)) = gpu {
        if gpu::supported(parameters.algorithm) {
            let start = std::time::Instant::now();
            let texture = gpu::generate(device, queue, parameters)?;
            progress(1.0);
            return Ok((
                texture,
                GenerationTiming {
                    backend: GenerationBackend::GpuReference,
                    sampling_ms: start.elapsed().as_secs_f64() * 1000.0,
                    optimization_ms: 0.0,
                    projection_ms: 0.0,
                },
            ));
        }
    }
    let n = parameters.size as usize;
    let count = n * n;
    let frames = parameters.frame_count();
    let mut pixels = Vec::with_capacity(count * frames);
    let sample_start = std::time::Instant::now();
    for frame in 0..frames {
        if cancelled() {
            return Err("Generation cancelled".into());
        }
        let seed = if frames == 1 {
            parameters.seed
        } else {
            parameters.seed ^ ((frame as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))
        };
        let rank_progress =
            |fraction: f32| progress(0.7 * (frame as f32 + fraction) / frames as f32);
        let mask = match parameters.algorithm {
            Algorithm::White => shuffled_ranks(count, seed),
            Algorithm::VoidAndCluster => {
                void_cluster::rank(parameters, seed, &rank_progress, &cancelled)?
            }
            Algorithm::InterleavedGradient => ign_ranks(n, seed),
            _ => progressive_rank(parameters, seed, &rank_progress, &cancelled)?,
        };
        pixels.extend(mask);
        progress(0.7 * (frame + 1) as f32 / frames as f32);
    }
    let sampling_ms = sample_start.elapsed().as_secs_f64() * 1000.0;
    let optimize_start = std::time::Instant::now();
    let mut projection_ms = 0.0;
    if matches!(
        parameters.algorithm,
        Algorithm::Optimized
            | Algorithm::Perceptual
            | Algorithm::Anisotropic
            | Algorithm::Multiscale
            | Algorithm::Spatiotemporal
    ) {
        optimize_spectrum(
            parameters,
            &mut pixels,
            parameters.seed,
            &progress,
            &cancelled,
        )?;
        let start = std::time::Instant::now();
        spectral::project(parameters, gpu, &mut pixels, &progress, &cancelled)?;
        projection_ms = start.elapsed().as_secs_f64() * 1000.0;
    }
    let optimization_ms = optimize_start.elapsed().as_secs_f64() * 1000.0;
    // The analyzer must operate on the exact samples exported by R8.
    if parameters.bit_depth == BitDepth::R8 {
        for sample in &mut pixels {
            let quantized = (*sample as u32 * 255 + 32767) / 65535;
            *sample = (quantized * 257) as u16;
        }
    }
    progress(1.0);
    Ok((
        Texture {
            parameters: parameters.clone(),
            pixels,
        },
        GenerationTiming {
            backend: if gpu.is_some()
                && projection_ms > 0.0
                && parameters.spectrum.optimization_iterations > 0
            {
                GenerationBackend::GpuFourier
            } else {
                GenerationBackend::Cpu
            },
            sampling_ms,
            optimization_ms,
            projection_ms,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_algorithms_all_sizes_have_correct_layout() {
        for algorithm in Algorithm::ALL {
            for size in [16, 32, 64] {
                let p = Parameters {
                    algorithm,
                    size,
                    layers: 8,
                    spectrum: Spectrum {
                        optimization_iterations: 32,
                        ..Spectrum::default()
                    },
                    ..Parameters::default()
                };
                let a = generate(&p, |_| {}, || false).unwrap();
                assert_eq!(
                    a.pixels.len(),
                    size as usize * size as usize * p.frame_count()
                );
                let b = generate(&p, |_| {}, || false).unwrap();
                assert_eq!(a.pixels, b.pixels);
            }
        }
    }
    #[test]
    fn rank_masks_cover_exact_range() {
        let p = Parameters {
            algorithm: Algorithm::VoidAndCluster,
            size: 32,
            bit_depth: BitDepth::R16,
            ..Parameters::default()
        };
        let t = generate(&p, |_| {}, || false).unwrap();
        assert_eq!(*t.pixels.iter().min().unwrap(), 0);
        assert_eq!(*t.pixels.iter().max().unwrap(), 65535);
        assert_eq!(
            t.pixels
                .iter()
                .copied()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            1024
        );
    }
    #[test]
    fn cancellation_is_observed() {
        let p = Parameters::default();
        assert!(generate(&p, |_| {}, || true).is_err());
    }
}
