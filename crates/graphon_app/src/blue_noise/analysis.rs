//! Measured (not synthetic) frequency-domain diagnostics.
pub use super::temporal::TemporalAnalysis;
use super::{csf, mode_target, Algorithm, Texture};

#[derive(Clone, Copy, Default)]
pub(super) struct Complex {
    pub(super) re: f64,
    pub(super) im: f64,
}
impl Complex {
    pub(super) fn norm2(self) -> f64 {
        self.re * self.re + self.im * self.im
    }
}

pub(super) fn fft1d(values: &mut [Complex], inverse: bool) {
    let n = values.len();
    assert!(n.is_power_of_two());
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            values.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = (if inverse { 1.0 } else { -1.0 }) * std::f64::consts::TAU / len as f64;
        let (sn, cs) = angle.sin_cos();
        for start in (0..n).step_by(len) {
            let (mut wr, mut wi) = (1.0, 0.0);
            for k in 0..len / 2 {
                let a = values[start + k];
                let b = values[start + k + len / 2];
                let t = Complex {
                    re: b.re * wr - b.im * wi,
                    im: b.re * wi + b.im * wr,
                };
                values[start + k] = Complex {
                    re: a.re + t.re,
                    im: a.im + t.im,
                };
                values[start + k + len / 2] = Complex {
                    re: a.re - t.re,
                    im: a.im - t.im,
                };
                (wr, wi) = (wr * cs - wi * sn, wr * sn + wi * cs);
            }
        }
        len *= 2;
    }
    if inverse {
        for v in values {
            v.re /= n as f64;
            v.im /= n as f64;
        }
    }
}

pub(super) fn fft2d(values: &mut [Complex], side: usize, inverse: bool) {
    let mut column = vec![Complex::default(); side];
    fft2d_scratch(values, side, inverse, &mut column);
}
pub(super) fn fft2d_scratch(
    values: &mut [Complex],
    side: usize,
    inverse: bool,
    column: &mut [Complex],
) {
    for row in values.chunks_exact_mut(side) {
        fft1d(row, inverse);
    }
    let column = &mut column[..side];
    for x in 0..side {
        for y in 0..side {
            column[y] = values[y * side + x];
        }
        fft1d(column, inverse);
        for y in 0..side {
            values[y * side + x] = column[y];
        }
    }
}

#[derive(Clone, Debug)]
pub struct Metrics {
    /// Sum of spectral power below 0.1 cycles/pixel divided by total AC power.
    pub low_frequency_energy_ratio: f64,
    /// Spectral radial-bin center, cycles/pixel (excluding DC).
    pub spectral_peak: f64,
    /// exp(mean(log(power)))/mean(power), 0..1, excluding DC.
    pub spectral_flatness: f64,
    /// RMS difference of unit-normalized radial measured/target spectra.
    pub radial_spectrum_deviation: f64,
    /// Magnitude of second angular Fourier harmonic weighted by non-DC power, 0..1.
    pub angular_anisotropy: f64,
    /// 1 - normalized mean absolute deviation of the 256-bin histogram from uniform, 0..1.
    pub histogram_uniformity: f64,
    /// Mean of normalized horizontal/vertical nearest-neighbor sample covariance.
    pub spatial_autocorrelation: f64,
    /// Mean normalized lag-one covariance across temporal frames (0 for single slice).
    pub temporal_correlation: f64,
    /// Measured CSF-weighted AC power normalized by total AC power and contrast/amplitude.
    pub perceptual_error_score: f64,
}

#[derive(Clone, Debug)]
pub struct Analysis {
    pub side: usize,
    /// FFT-shifted ln(1+power) of the centered layer, normalized 0..1.
    pub fft: Vec<f32>,
    /// Radial power spectral density normalized to mean 1.
    pub radial: Vec<f32>,
    pub target_radial: Vec<f32>,
    /// Distribution over 256 bins, counts rather than assumed flat distribution.
    pub histogram: Vec<u32>,
    pub metrics: Metrics,
    pub temporal: Option<TemporalAnalysis>,
}
fn sample_norm(px: u16) -> f64 {
    px as f64 / 65535.0
}
pub fn analyze(texture: &Texture) -> Analysis {
    let mut result = analyze_slice(texture, 0);
    if texture.layers() > 1 {
        let temporal = super::temporal::analyze(texture);
        result.metrics.temporal_correlation = temporal.correlation[1];
        result.temporal = Some(temporal);
    }
    result
}

#[derive(Clone, Copy)]
struct FrequencyBin {
    band: usize,
    low: bool,
    target: f64,
    cos2: f64,
    sin2: f64,
    sensitivity: f64,
}

fn frequency_bin(p: &super::Parameters, fx: i32, fy: i32) -> FrequencyBin {
    let radius = f64::from(fx * fx + fy * fy).sqrt();
    let angle = 2.0 * f64::from(fy).atan2(f64::from(fx));
    FrequencyBin {
        // A 2D diagonal can reach sqrt(2)/2 cycles/texel, not just 0.5.
        band: radius.round() as usize,
        low: radius / f64::from(p.size) < 0.1,
        target: if p.algorithm == Algorithm::Perceptual {
            super::spectral::weighted_target(p, fx, fy, 0)
        } else {
            mode_target(p, fx, fy, 0).0
        },
        cos2: angle.cos(),
        sin2: angle.sin(),
        sensitivity: csf(p, fx, fy),
    }
}

/// One analysis operation, scoped to an immutable texture. STBN slices share FFT
/// storage and their identical frequency geometry; single masks need no bin table.
pub(super) struct SliceAnalyzer<'a> {
    texture: &'a Texture,
    field: Vec<Complex>,
    column: Vec<Complex>,
    log_spectrum: Vec<f64>,
    bins: Vec<FrequencyBin>,
}

impl<'a> SliceAnalyzer<'a> {
    pub(super) fn new(texture: &'a Texture, multiple_slices: bool) -> Self {
        let n = texture.width();
        let signed = |k: usize| {
            if k <= n / 2 {
                k as i32
            } else {
                k as i32 - n as i32
            }
        };
        let bins = if multiple_slices {
            (0..n * n)
                .map(|i| frequency_bin(&texture.parameters, signed(i % n), signed(i / n)))
                .collect()
        } else {
            Vec::new()
        };
        Self {
            texture,
            field: vec![Complex::default(); n * n],
            column: vec![Complex::default(); n],
            log_spectrum: vec![0.0; n * n],
            bins,
        }
    }

    pub(super) fn slice(&mut self, frame: usize) -> Analysis {
        let texture = self.texture;
        let side = texture.width();
        let plane = side * side;
        let input = &texture.pixels[frame * plane..(frame + 1) * plane];
        let mean = input.iter().map(|&v| sample_norm(v)).sum::<f64>() / plane as f64;
        let field = &mut self.field;
        for (dst, &px) in field.iter_mut().zip(input) {
            *dst = Complex {
                re: sample_norm(px) - mean,
                im: 0.0,
            };
        }
        fft2d_scratch(field, side, false, &mut self.column);
        let inverse_n = 1.0 / plane as f64;
        let log_spectrum = &mut self.log_spectrum;
        let mut histogram = vec![0u32; 256];
        for &px in input {
            histogram[((px as usize) * 255 + 32767) / 65535] += 1;
        }
        let bands = ((side / 2) as f64 * std::f64::consts::SQRT_2).round() as usize + 1;
        let mut radial = vec![0f64; bands];
        let mut target = vec![0f64; bands];
        let mut counts = vec![0usize; bands];
        let mut ac_total = 0.0;
        let mut low_total = 0.0;
        let mut flat_log = 0.0;
        let mut flat_sum = 0.0;
        let mut flat_count = 0usize;
        let mut angular_real = 0.0;
        let mut angular_imag = 0.0;
        let mut perceptual_total = 0.0;
        for y in 0..side {
            let fy = if y <= side / 2 {
                y as i32
            } else {
                y as i32 - side as i32
            };
            for x in 0..side {
                let fx = if x <= side / 2 {
                    x as i32
                } else {
                    x as i32 - side as i32
                };
                let index = y * side + x;
                let power = field[index].norm2() * inverse_n;
                let shifted_x = (x + side / 2) % side;
                let shifted_y = (y + side / 2) % side;
                log_spectrum[shifted_y * side + shifted_x] = (1.0 + power).ln();
                if fx == 0 && fy == 0 {
                    continue;
                }
                let bin = self
                    .bins
                    .get(index)
                    .copied()
                    .unwrap_or_else(|| frequency_bin(&texture.parameters, fx, fy));
                let band = bin.band;
                radial[band] += power;
                target[band] += bin.target;
                counts[band] += 1;
                ac_total += power;
                if bin.low {
                    low_total += power;
                }
                flat_log += (power + 1e-14).ln();
                flat_sum += power;
                flat_count += 1;
                angular_real += power * bin.cos2;
                angular_imag += power * bin.sin2;
                let sensitivity = bin.sensitivity;
                perceptual_total += power * sensitivity * sensitivity;
            }
        }
        for i in 0..bands {
            if counts[i] > 0 {
                radial[i] /= counts[i] as f64;
                target[i] /= counts[i] as f64;
            }
        }
        let peak = radial
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(_, power)| **power > 0.0)
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, _)| i as f64 / side as f64)
            .unwrap_or(0.0);
        let maxlog = log_spectrum.iter().copied().fold(0.0, f64::max).max(1e-12);
        let radial_mean = radial.iter().skip(1).sum::<f64>() / (bands - 1) as f64;
        let target_mean = target.iter().skip(1).sum::<f64>() / (bands - 1) as f64;
        let mut deviation = 0f64;
        for i in 1..bands {
            deviation += ((radial[i] / radial_mean.max(1e-12))
                - (target[i] / target_mean.max(1e-12)))
            .powi(2);
        }
        let expected = plane as f64 / 256.0;
        let hist_err = histogram
            .iter()
            .map(|&v| (v as f64 - expected).abs())
            .sum::<f64>()
            / (2.0 * plane as f64);
        let mut covariance = 0.0;
        let mut variance = 0.0;
        for y in 0..side {
            for x in 0..side {
                let a = sample_norm(input[y * side + x]) - mean;
                let right = sample_norm(input[y * side + (x + 1) % side]) - mean;
                let down = sample_norm(input[((y + 1) % side) * side + x]) - mean;
                covariance += a * (right + down) * 0.5;
                variance += a * a;
            }
        }
        let variance_amplitude = texture.parameters.viewing.amplitude as f64;
        let contrast = texture.parameters.viewing.contrast as f64;
        let metrics = Metrics {
            low_frequency_energy_ratio: low_total / ac_total.max(1e-12),
            spectral_peak: peak,
            spectral_flatness: if flat_sum > 0.0 {
                ((flat_log / flat_count as f64).exp() / (flat_sum / flat_count as f64))
                    .clamp(0.0, 1.0)
            } else {
                0.0
            },
            radial_spectrum_deviation: (deviation / (bands - 1) as f64).sqrt(),
            angular_anisotropy: angular_real.hypot(angular_imag) / ac_total.max(1e-12),
            histogram_uniformity: (1.0 - hist_err).clamp(0.0, 1.0),
            spatial_autocorrelation: covariance / variance.max(1e-12),
            temporal_correlation: 0.0,
            perceptual_error_score: perceptual_total / ac_total.max(1e-12)
                * variance_amplitude
                * variance_amplitude
                * contrast
                * contrast,
        };
        Analysis {
            side,
            fft: log_spectrum.iter().map(|&v| (v / maxlog) as f32).collect(),
            radial: radial
                .iter()
                .map(|v| (v / radial_mean.max(1e-12)) as f32)
                .collect(),
            target_radial: target
                .iter()
                .map(|v| (v / target_mean.max(1e-12)) as f32)
                .collect(),
            histogram,
            metrics,
            temporal: None,
        }
    }
}

pub(super) fn analyze_slice(texture: &Texture, frame: usize) -> Analysis {
    SliceAnalyzer::new(texture, false).slice(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blue_noise::{generate, Algorithm, Parameters};
    #[test]
    fn fft_dc_removal_and_shift_are_correct() {
        let params = Parameters {
            size: 16,
            ..Parameters::default()
        };
        let t = Texture {
            parameters: params,
            pixels: vec![32768; 256],
        };
        let a = analyze(&t);
        assert!(a.fft.iter().all(|v| *v <= 1.0e-5));
        assert_eq!(a.metrics.low_frequency_energy_ratio, 0.0);
        assert_eq!(a.metrics.spectral_peak, 0.0);
        assert_eq!(a.metrics.spectral_flatness, 0.0);
    }
    #[test]
    fn resolves_diagonal_nyquist_and_reused_slices_match_single_analysis() {
        for size in [16u32, 32, 64, 128, 256, 512] {
            let n = size as usize;
            let checker: Vec<_> = (0..n * n)
                .map(|i| {
                    if ((i % n) ^ (i / n)) & 1 == 0 {
                        0
                    } else {
                        u16::MAX
                    }
                })
                .collect();
            let t = Texture {
                parameters: Parameters {
                    size,
                    ..Default::default()
                },
                pixels: checker,
            };
            let standalone = analyze(&t);
            let mut analyzer = SliceAnalyzer::new(&t, true);
            let cached = analyzer.slice(0);
            let expected = 0.5 * std::f64::consts::SQRT_2;
            assert!((cached.metrics.spectral_peak - expected).abs() <= 0.5 / n as f64);
            assert_eq!(cached.radial, standalone.radial);
            assert_eq!(cached.target_radial, standalone.target_radial);
            assert_eq!(cached.fft, standalone.fft);
            assert_eq!(
                cached.metrics.angular_anisotropy,
                standalone.metrics.angular_anisotropy
            );
        }
    }

    #[test]
    fn analysis_is_measured() {
        let p = Parameters {
            algorithm: Algorithm::White,
            size: 32,
            ..Parameters::default()
        };
        let a = analyze(&generate(&p, |_| {}, || false).unwrap());
        assert!(a.fft.iter().any(|&v| v > 0.0));
        assert!(a.metrics.spectral_flatness >= 0.0 && a.metrics.spectral_flatness <= 1.0);
        assert!((0.0..=1.0).contains(&a.metrics.histogram_uniformity));
    }
}
