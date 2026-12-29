//! Iterative amplitude-adjusted Fourier projection with per-layer exact-rank
//! redistribution. The target power is applied at **every** frequency, not
//! merely at the sampled modes of the sparse local-search optimizer.
//! For STBN, the same optimization covers nonzero temporal frequencies;
//! spatial slices are simultaneously regularized to retain blue spectra.
use super::{
    analysis::{fft1d, fft2d_scratch, Complex},
    mode_target, Algorithm, Parameters,
};

fn transform_3d(
    field: &mut [Complex],
    side: usize,
    layers: usize,
    inverse: bool,
    scratch: &mut [Complex],
) {
    let plane = side * side;
    if inverse && layers > 1 {
        let line = &mut scratch[..layers];
        for pixel in 0..plane {
            for t in 0..layers {
                line[t] = field[t * plane + pixel];
            }
            fft1d(line, true);
            for t in 0..layers {
                field[t * plane + pixel] = line[t];
            }
        }
    }
    for slice in field.chunks_exact_mut(plane) {
        fft2d_scratch(slice, side, inverse, scratch);
    }
    if !inverse && layers > 1 {
        let line = &mut scratch[..layers];
        for pixel in 0..plane {
            for t in 0..layers {
                line[t] = field[t * plane + pixel];
            }
            fft1d(line, false);
            for t in 0..layers {
                field[t * plane + pixel] = line[t];
            }
        }
    }
}

pub(super) fn weighted_target(p: &Parameters, fx: i32, fy: i32, ft: i32) -> f64 {
    if fx == 0 && fy == 0 {
        return 0.0;
    }
    let (target, weight) = mode_target(p, fx, fy, ft);
    // CSF-sensitive frequencies receive less noise power instead of
    // post-processing the already-generated image.
    let response = if p.algorithm == Algorithm::Perceptual {
        target / (0.25 + 4.0 * weight)
    } else {
        target * weight
    };
    response.max(1.0e-9)
}
fn target_spectrum(
    p: &Parameters,
    side: usize,
    layers: usize,
    spatial_only: bool,
) -> Result<(Vec<f64>, f64), String> {
    let mut desired = Vec::with_capacity(side * side * layers);
    let mut sum = 0.0;
    for t in 0..layers {
        let ft = if spatial_only || layers == 1 {
            0
        } else if t <= layers / 2 {
            t as i32
        } else {
            t as i32 - layers as i32
        };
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
                let q = weighted_target(p, fx, fy, ft);
                if !q.is_finite() {
                    return Err("Spectral target is not finite".into());
                }
                desired.push(q);
                sum += q;
            }
        }
    }
    if sum <= 0.0 || !sum.is_finite() {
        return Err("Spectral target has no valid frequency energy".into());
    }
    Ok((desired, sum))
}

fn project_field(field: &mut [Complex], target: &[f64], target_sum: f64) {
    let actual = field.iter().map(|value| value.norm2()).sum::<f64>();
    let scale = actual / target_sum;
    for (coefficient, &power) in field.iter_mut().zip(target) {
        if power == 0.0 {
            coefficient.re = 0.0;
            coefficient.im = 0.0;
            continue;
        }
        let magnitude = coefficient.norm2().sqrt();
        if magnitude > 1.0e-12 {
            let gain = (power * scale).sqrt() / magnitude;
            coefficient.re *= gain;
            coefficient.im *= gain;
        }
    }
}
fn load_values(field: &mut [Complex], pixels: &[u16], side: usize, period: usize) {
    let plane = side * side;
    let frames = pixels.len() / plane;
    for t in 0..period {
        let source = if t < frames { t } else { 2 * frames - t - 1 };
        let src = &pixels[source * plane..(source + 1) * plane];
        let mean = src.iter().map(|&v| v as f64 / 65535.0).sum::<f64>() / plane as f64;
        for i in 0..plane {
            field[t * plane + i] = Complex {
                re: src[i] as f64 / 65535.0 - mean,
                im: 0.0,
            };
        }
    }
}

fn projection_period(frames: usize, temporal_tileable: bool) -> usize {
    if frames > 1 && !temporal_tileable {
        frames * 2
    } else {
        frames
    }
}

pub(super) fn check_gpu_recipe(p: &Parameters, limits: &wgpu::Limits) -> Result<(), String> {
    if p.spectrum.optimization_iterations == 0 || !uses_projection(p.algorithm) {
        return Ok(());
    }
    let frames = p.frame_count();
    super::gpu_fft::check_limits(
        limits,
        p.size as usize,
        projection_period(frames, p.temporal_tileable),
        (frames > 1).then_some(frames),
    )
}

pub(super) fn uses_projection(algorithm: Algorithm) -> bool {
    matches!(
        algorithm,
        Algorithm::Optimized
            | Algorithm::Perceptual
            | Algorithm::Anisotropic
            | Algorithm::Multiscale
            | Algorithm::Spatiotemporal
    )
}

/// Iterative rank-preserving spectral matching.
/// OptimizationIterations controls both sparse swap attempts and the number
/// of Fourier projection sweeps (one sweep per 128 swap iterations).
pub(super) fn project(
    p: &Parameters,
    gpu: Option<(&wgpu::Device, &wgpu::Queue)>,
    pixels: &mut [u16],
    progress: &impl Fn(f32),
    cancelled: &impl Fn() -> bool,
) -> Result<(), String> {
    let iterations = p.spectrum.optimization_iterations;
    if iterations == 0 {
        return Ok(());
    }
    let passes = iterations.div_ceil(128);
    let side = p.size as usize;
    let plane = side * side;
    let frames = pixels.len() / plane;
    let period = projection_period(frames, p.temporal_tileable);
    let (global_target, global_target_sum) = target_spectrum(p, side, period, false)?;
    let (spatial_target, spatial_target_sum) = if frames > 1 {
        let (target, sum) = target_spectrum(p, side, 1, true)?;
        (Some(target), sum)
    } else {
        (None, 0.0)
    };
    let mut gpu = gpu
        .map(|(device, queue)| {
            super::gpu_fft::Projection::new_regularized(
                device,
                queue,
                side,
                period,
                &global_target,
                global_target_sum,
                spatial_target
                    .as_deref()
                    .map(|t| (frames, t, spatial_target_sum)),
            )
        })
        .transpose()?;
    // The device blends actual slices before readback; keep the per-slice
    // table/FFT scratch only for the reference CPU implementation.
    let spatial_target = spatial_target.filter(|_| gpu.is_none());
    // Once the amplitude table is resident, do not retain its f64 CPU duplicate.
    let cpu_target = gpu.is_none().then_some(global_target);
    let mut scratch = vec![Complex::default(); side.max(period)];
    let mut field = vec![Complex::default(); plane * period];
    let mut spatial = vec![Complex::default(); if spatial_target.is_some() { plane } else { 0 }];
    // Exact histogram (including R16 ranks) is invariant after every pass.
    let sorted_values: Vec<Vec<u16>> = (0..frames)
        .map(|t| {
            let mut values = pixels[t * plane..(t + 1) * plane].to_vec();
            values.sort_unstable();
            values
        })
        .collect();
    let mut order: Vec<usize> = (0..plane).collect();
    for pass in 0..passes {
        if cancelled() {
            return Err("Generation cancelled".into());
        }
        load_values(&mut field, pixels, side, period);
        if let Some(plan) = &mut gpu {
            plan.apply(&mut field)?
        } else {
            transform_3d(&mut field, side, period, false, &mut scratch);
            project_field(
                &mut field,
                cpu_target
                    .as_deref()
                    .expect("CPU projection retains its target"),
                global_target_sum,
            );
            transform_3d(&mut field, side, period, true, &mut scratch);
        }
        for frame in 0..frames {
            if let Some(target) = &spatial_target {
                for (i, pixel) in spatial.iter_mut().enumerate() {
                    *pixel = field[frame * plane + i];
                }
                fft2d_scratch(&mut spatial, side, false, &mut scratch);
                project_field(&mut spatial, target, spatial_target_sum);
                fft2d_scratch(&mut spatial, side, true, &mut scratch);
            }
            order.sort_unstable_by(|&a, &b| {
                let va = field[frame * plane + a].re;
                let vb = field[frame * plane + b].re;
                let blended_a = if spatial_target.is_some() {
                    va * 0.65 + spatial[a].re * 0.35
                } else {
                    va
                };
                let blended_b = if spatial_target.is_some() {
                    vb * 0.65 + spatial[b].re * 0.35
                } else {
                    vb
                };
                blended_a.total_cmp(&blended_b).then(a.cmp(&b))
            });
            let slice = &mut pixels[frame * plane..(frame + 1) * plane];
            for (rank, &pixel) in order.iter().enumerate() {
                slice[pixel] = sorted_values[frame][rank];
            }
        }
        progress(0.8 + 0.19 * (pass + 1) as f32 / passes as f32);
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn reference_field(field: &mut [Complex], side: usize, layers: usize, target: &[f64]) {
    let mut scratch = vec![Complex::default(); side.max(layers)];
    reference_field_scratch(
        field,
        side,
        layers,
        target,
        target.iter().sum(),
        &mut scratch,
    );
}
#[cfg(test)]
pub(super) fn reference_field_scratch(
    field: &mut [Complex],
    side: usize,
    layers: usize,
    target: &[f64],
    sum: f64,
    scratch: &mut [Complex],
) {
    transform_3d(field, side, layers, false, scratch);
    project_field(field, target, sum);
    transform_3d(field, side, layers, true, scratch);
}

#[cfg(test)]
mod tests {
    use super::super::{analysis::analyze, generate, Spectrum};
    use super::*;
    #[test]
    fn peak_frequency_changes_measured_spectrum() {
        let mut p = Parameters {
            algorithm: Algorithm::Optimized,
            size: 32,
            spectrum: Spectrum {
                optimization_iterations: 1024,
                ..Spectrum::default()
            },
            ..Parameters::default()
        };
        p.spectrum.peak_frequency = 0.19;
        let a = analyze(&generate(&p, |_| {}, || false).unwrap());
        p.spectrum.peak_frequency = 0.43;
        let b = analyze(&generate(&p, |_| {}, || false).unwrap());
        let delta = (a.metrics.spectral_peak - b.metrics.spectral_peak).abs();
        assert!(
            delta > 0.02,
            "peak frequency change had no measurable effect: {}",
            delta
        );
    }
    #[test]
    fn histogram_is_preserved() {
        let mut p = Parameters {
            algorithm: Algorithm::Optimized,
            size: 16,
            spectrum: Spectrum {
                optimization_iterations: 512,
                ..Spectrum::default()
            },
            ..Parameters::default()
        };
        p.bit_depth = super::super::BitDepth::R16;
        let tex = generate(&p, |_| {}, || false).unwrap();
        let mut sorted = tex.pixels;
        sorted.sort_unstable();
        assert!(sorted.windows(2).all(|pair| pair[0] < pair[1]));
    }
}
