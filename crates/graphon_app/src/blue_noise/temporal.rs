use super::analysis::{fft1d, Complex};
use super::Texture;

#[derive(Clone, Debug)]
pub struct TemporalAnalysis {
    /// One-sided energy fractions at k/T, including DC and Nyquist once each.
    pub power: Vec<f64>,
    /// Normalized covariance for lags 0..T-1, with wrap only for looped recipes.
    pub correlation: Vec<f64>,
    pub low_energy: f64,
    /// Strongest non-DC frequency in cycles/frame. None for a static sequence.
    pub peak: Option<f64>,
    pub flatness: f64,
    /// Last-to-first mean square step divided by mean interior step.
    pub seam_ratio: Option<f64>,
    pub step_rms: f64,
}

pub(super) fn analyze(texture: &Texture) -> TemporalAnalysis {
    let frames = texture.layers();
    let plane = texture.width().pow(2);
    let cyclic = texture.parameters.temporal_tileable;
    // Zero padding gives linear autocorrelation. Every other FFT bin then
    // coincides with the original T-point spectrum.
    let stride = if cyclic { 1 } else { 2 };
    let mut line = vec![Complex::default(); frames * stride];
    let mut spectrum = vec![Complex::default(); line.len()];
    let mut frame_energy = vec![0.0; frames];
    let mean = texture.pixels.iter().map(|&v| u64::from(v)).sum::<u64>() as f64
        / texture.pixels.len() as f64;
    let mut interior = 0.0;
    let mut seam = 0.0;
    for pixel in 0..plane {
        for t in 0..frames {
            let value = (texture.pixels[t * plane + pixel] as f64 - mean) / 65535.0;
            line[t] = Complex { re: value, im: 0.0 };
            frame_energy[t] += value * value;
            if t > 0 {
                interior += (value - line[t - 1].re).powi(2);
            }
        }
        seam += (line[0].re - line[frames - 1].re).powi(2);
        line[frames..].fill(Complex::default());
        fft1d(&mut line, false);
        for (sum, bin) in spectrum.iter_mut().zip(&line) {
            sum.re += bin.norm2();
        }
    }

    // Global centering preserves static spatial bias in the temporal DC bin.
    let mut power = vec![0.0; frames / 2 + 1];
    for (k, bin) in spectrum.iter().step_by(stride).enumerate() {
        power[k.min(frames - k)] += bin.re;
    }
    let total = power.iter().sum::<f64>();
    if total > 0.0 {
        for p in &mut power {
            *p /= total;
        }
    }
    let low_energy = power[..frames / 8].iter().sum();
    let peak = (1..power.len())
        .max_by(|&a, &b| power[a].total_cmp(&power[b]))
        .filter(|&k| power[k] > 0.0)
        .map(|k| k as f64 / frames as f64);
    let flatness = ac_flatness(&power);

    fft1d(&mut spectrum, true);
    let total_energy = frame_energy.iter().sum::<f64>();
    let mut left = total_energy;
    let mut right = total_energy;
    let mut correlation = Vec::with_capacity(frames);
    for lag in 0..frames {
        if !cyclic && lag > 0 {
            left -= frame_energy[frames - lag];
            right -= frame_energy[lag - 1];
        }
        let norm = (left.max(0.0) * right.max(0.0)).sqrt();
        correlation.push(if norm > 0.0 {
            (spectrum[lag].re / norm).clamp(-1.0, 1.0)
        } else {
            0.0
        });
    }
    let pairs = if cyclic { frames } else { frames - 1 };
    let steps = if cyclic { interior + seam } else { interior };
    TemporalAnalysis {
        power,
        correlation,
        low_energy,
        peak,
        flatness,
        seam_ratio: (cyclic && interior > 0.0).then(|| seam * (frames - 1) as f64 / interior),
        step_rms: (steps / (pairs * plane) as f64).sqrt(),
    }
}

fn ac_flatness(power: &[f64]) -> f64 {
    // Undo folding so a white spectrum has flatness 1 even at Nyquist.
    let nyquist = power.len() - 1;
    let count = (2 * nyquist - 1) as f64;
    let mean = power[1..].iter().sum::<f64>() / count;
    if mean == 0.0 {
        return 0.0;
    }
    let mut log_sum = power[nyquist].ln();
    for &p in &power[1..nyquist] {
        log_sum += 2.0 * (p * 0.5).ln();
    }
    ((log_sum / count).exp() / mean).min(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blue_noise::{analysis, Algorithm, Parameters};

    fn sequence(values: &[u16], cyclic: bool) -> Texture {
        Texture {
            parameters: Parameters {
                size: 16,
                algorithm: Algorithm::Spatiotemporal,
                layers: values.len() as u32,
                temporal_tileable: cyclic,
                ..Default::default()
            },
            // Opposite phases cancel in a per-frame mean, never in per-pixel power.
            pixels: values
                .iter()
                .flat_map(|&v| [v, 65535 - v].repeat(128))
                .collect(),
        }
    }

    #[test]
    fn stationary_and_constant_volumes_have_no_false_peaks() {
        let mut t = sequence(&[0; 8], true);
        let m = analyze(&t);
        assert_eq!(m.peak, None);
        assert_eq!(m.low_energy, 1.0);
        assert_eq!(m.seam_ratio, None);
        assert_eq!(m.correlation, vec![1.; 8]);
        t.pixels.fill(12345);
        let m = analyze(&t);
        assert_eq!(m.flatness, 0.);
        assert_eq!(m.low_energy, 0.);
        assert_eq!(m.correlation, vec![0.; 8]);
        t.parameters.algorithm = Algorithm::Classic;
        t.pixels.truncate(256);
        assert!(analysis::analyze(&t).temporal.is_none());
    }

    #[test]
    fn folded_fft_resolves_dc_harmonics_and_nyquist_for_all_periods() {
        for frames in [8, 16, 32, 64] {
            for k in [1, frames / 4, frames / 2] {
                let values: Vec<_> = (0..frames)
                    .map(|t| {
                        let phase = std::f64::consts::TAU * (k * t) as f64 / frames as f64;
                        (32767.5 + 30000. * phase.cos()).round() as u16
                    })
                    .collect();
                let m = analyze(&sequence(&values, true));
                assert_eq!(m.peak, Some(k as f64 / frames as f64));
                assert!((m.power.iter().sum::<f64>() - 1.).abs() < 1e-10);
                assert!(m.power[k] > 0.99999);
                assert!((m.low_energy - if k * 8 < frames { 1. } else { 0. }).abs() < 1e-7);
                for (lag, &c) in m.correlation.iter().enumerate() {
                    let expected = (std::f64::consts::TAU * (lag * k) as f64 / frames as f64).cos();
                    assert!((c - expected).abs() < 1e-7);
                }
            }
        }
    }

    #[test]
    fn non_loop_lags_exclude_endpoints_and_keep_original_frequency_bins() {
        let values = [0, 0, 0, 0, 65535, 65535, 65535, 65535];
        let looped = analyze(&sequence(&values, true));
        let linear = analysis::analyze(&sequence(&values, false));
        let m = linear.temporal.unwrap();
        assert_eq!(looped.seam_ratio, Some(7.));
        assert!(m.seam_ratio.is_none());
        assert!((m.step_rms - (1.0f64 / 7.).sqrt()).abs() < 1e-10);
        assert!((linear.metrics.temporal_correlation - 5. / 7.).abs() < 1e-10);
        assert!((looped.correlation[1] - 0.5).abs() < 1e-10);
        assert!((m.correlation[7] + 1.).abs() < 1e-10);
        for (a, b) in m.power.iter().zip(looped.power) {
            assert!((a - b).abs() < 1e-10);
        }
    }
}
