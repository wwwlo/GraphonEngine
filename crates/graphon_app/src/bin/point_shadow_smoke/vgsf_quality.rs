//! Static CSM quality and timing comparison against a multi-frame PCSS reference.
use super::*;
use std::collections::BTreeMap;
use std::time::Instant;

fn metrics(reference: &[f64], image: &[u8], valid: &[bool], width: usize) -> (f64, f64, f64) {
    let (mut sq, mut n, mut ssim, mut windows, mut edge, mut edges) = (0.0, 0, 0.0, 0, 0.0, 0);
    for (i, (&a, &b)) in reference.iter().zip(image).enumerate() {
        if !valid[i] {
            continue;
        }
        let b = f64::from(b) / 255.0;
        sq += (a - b).powi(2);
        n += 1;
        for j in [if i % width + 1 < width { i + 1 } else { i }, i + width] {
            if j < reference.len() && valid[j] && (a - reference[j]).abs() > 0.05 {
                edge += ((a - reference[j]) - (b - f64::from(image[j]) / 255.0)).abs();
                edges += 1;
            }
        }
    }
    for y in (0..reference.len() / width).step_by(8) {
        for x in (0..width).step_by(8) {
            let (mut a, mut b, mut aa, mut bb, mut ab, mut count) = (0.0, 0.0, 0.0, 0.0, 0.0, 0);
            for yy in y..(y + 8).min(reference.len() / width) {
                for xx in x..(x + 8).min(width) {
                    let i = yy * width + xx;
                    if !valid[i] {
                        continue;
                    }
                    let (u, v) = (reference[i], f64::from(image[i]) / 255.0);
                    a += u;
                    b += v;
                    aa += u * u;
                    bb += v * v;
                    ab += u * v;
                    count += 1;
                }
            }
            if count < 2 {
                continue;
            }
            let d = count as f64;
            let (a, b) = (a / d, b / d);
            let (va, vb, cov) = (
                (aa / d - a * a).max(0.0),
                (bb / d - b * b).max(0.0),
                ab / d - a * b,
            );
            ssim += (2.0 * a * b + 0.0001) * (2.0 * cov + 0.0009)
                / ((a * a + b * b + 0.0001) * (va + vb + 0.0009));
            windows += 1;
        }
    }
    assert!(n > 0 && windows > 0);
    (
        (sq / n as f64).sqrt(),
        ssim / windows as f64,
        edge / edges.max(1) as f64,
    )
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

pub(super) fn run(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::TextureView,
) {
    world.sun.intensity = 3.0;
    world.shadows_enabled = true;
    world.shadows.blur_enabled = false;
    world.shadows.contact.enabled = false;
    world.shadows.denoiser.enabled = true;
    world.shadows.denoiser.local_shadows = false;
    world.taa_enabled = false;
    world.debug_view = graphon_render::DebugView::Final;
    let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    snapshot.render_scale = 1.0;
    snapshot.particles_enabled = false;
    for instance in &mut snapshot.instances {
        instance.prev_model = instance.model;
    }
    snapshot.shadows.denoiser.temporal = false;
    snapshot.shadows.denoiser.spatial = false;
    let make_renderer = || {
        Renderer::new(
            device,
            wgpu::TextureFormat::Bgra8UnormSrgb,
            (WIDTH, HEIGHT),
            1.0,
        )
    };
    let mut renderer = make_renderer();
    let mut reference = vec![0.0; (WIDTH * HEIGHT) as usize];
    const REFERENCE_FRAMES: usize = 64;
    let mut first_raw = Vec::new();
    let mut varied = false;
    for i in 0..REFERENCE_FRAMES {
        snapshot.reset_history = i == 0;
        snapshot.time_s = i as f32 / 60.0;
        queue.submit([renderer.render(device, queue, &snapshot, target, (WIDTH, HEIGHT), false)]);
        let raw = read_contact_mask(device, queue, &renderer, "shadow vis", 1);
        if i == 0 {
            first_raw = raw.clone();
        } else {
            varied |= raw != first_raw;
        }
        for (sum, p) in reference.iter_mut().zip(raw) {
            *sum += f64::from(p) / (255.0 * REFERENCE_FRAMES as f64);
        }
    }
    assert!(varied, "PCSS reference must contain distinct samples");
    let valid: Vec<bool> = read_contact_mask(device, queue, &renderer, "shadow_moments", 16)
        .chunks_exact(16)
        .map(|p| f32::from_le_bytes(p[12..16].try_into().unwrap()) > 0.0)
        .collect();
    assert!(reference.iter().zip(&valid).any(|(&v, &ok)| ok && v < 0.5));
    assert!(reference.iter().zip(&valid).any(|(&v, &ok)| ok && v > 0.9));
    drop(renderer);
    graphon_render::gpu_timer::set_gpu_timing(true);
    for (name, spatial, adaptive) in [
        ("raw", false, false),
        ("dense", true, false),
        ("adaptive", true, true),
    ] {
        let mut renderer = make_renderer();
        snapshot.shadows.denoiser.temporal = spatial;
        snapshot.shadows.denoiser.spatial = spatial;
        snapshot.shadows.denoiser.adaptive_tiles = adaptive;
        snapshot.shadows.denoiser.max_history = 32;
        snapshot.shadows.denoiser.atrous_iterations = 3;
        let mut times = Vec::new();
        let mut passes: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        const WARMUP: usize = 16;
        const SAMPLES: usize = 32;
        for i in 0..WARMUP + SAMPLES {
            snapshot.reset_history = i == 0;
            snapshot.time_s = (REFERENCE_FRAMES + i) as f32 / 60.0;
            let start = Instant::now();
            queue.submit([renderer.render(
                device,
                queue,
                &snapshot,
                target,
                (WIDTH, HEIGHT),
                false,
            )]);
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("quality timing poll");
            renderer.service_gpu_timer(device);
            let report = renderer.take_frame_report().expect("quality report");
            if i >= WARMUP {
                times.push(start.elapsed().as_secs_f64() * 1000.0);
                for stage in &report.stages {
                    for (label, ms) in stage.sub_passes.iter().zip(&stage.pass_gpu_ms) {
                        if label.contains("VGSF") && *ms > 0.0 {
                            passes
                                .entry(label.clone())
                                .or_default()
                                .push(f64::from(*ms));
                        }
                    }
                }
            }
        }
        let p50 = median(&mut times);
        let p95 = times[((times.len() * 95).div_ceil(100) - 1).min(times.len() - 1)];
        let mut previous = Vec::new();
        let mut temporal_sq = 0.0;
        let mut temporal_n = 0;
        for i in 0..8 {
            snapshot.time_s = (REFERENCE_FRAMES + WARMUP + SAMPLES + i) as f32 / 60.0;
            queue.submit([renderer.render(
                device,
                queue,
                &snapshot,
                target,
                (WIDTH, HEIGHT),
                false,
            )]);
            let image = read_contact_mask(
                device,
                queue,
                &renderer,
                if (WARMUP + SAMPLES + i) % 2 == 0 {
                    "csm hist a"
                } else {
                    "csm hist b"
                },
                1,
            );
            if !previous.is_empty() {
                for ((&a, &b), &ok) in image.iter().zip(&previous).zip(&valid) {
                    if ok {
                        temporal_sq += ((f64::from(a) - f64::from(b)) / 255.0).powi(2);
                        temporal_n += 1;
                    }
                }
            }
            previous = image;
        }
        let (rmse, ssim, edge_mae) = metrics(&reference, &previous, &valid, WIDTH as usize);
        assert!(temporal_n > 0);
        let temporal_rms = (temporal_sq / temporal_n as f64).sqrt();
        assert!([rmse, ssim, edge_mae, temporal_rms]
            .iter()
            .all(|v| v.is_finite()));
        println!("VGSF QUALITY {name}: rmse={rmse:.6} ssim={ssim:.6} edge_mae={edge_mae:.6} temporal_rms={temporal_rms:.6} frame_p50_ms={p50:.4} frame_p95_ms={p95:.4}");
        for (label, mut values) in passes {
            println!(
                "VGSF GPU {name}: {label}: p50_ms={:.4} samples={}",
                median(&mut values),
                values.len()
            );
        }
    }
    graphon_render::gpu_timer::set_gpu_timing(false);
    println!("VGSF QUALITY OK: {REFERENCE_FRAMES} PCSS frames; receiver-only metrics");
}
