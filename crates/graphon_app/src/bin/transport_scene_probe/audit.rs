//! Explicit counter readback for the fused PT diagnostic specialization.
//! The diagnostic sample is NOT radiance; never pass it to image comparisons.
use super::{B, Path, Renderer, buffer, fs, read};
use std::fmt::Write as _;

pub(super) fn capture(
    d: &wgpu::Device,
    q: &wgpu::Queue,
    r: &Renderer,
    out: &Path,
    frame: u32,
    page: &str,
) {
    let ((w, h), _) = r.transport_sample_layout();
    let dst = buffer(
        d,
        u64::from(w) * u64::from(h) * 16,
        B::MAP_READ | B::COPY_DST,
    );
    let mut enc = d.create_command_encoder(&Default::default());
    r.copy_transport_sample(&mut enc, &dst)
        .expect("diagnostic readback");
    q.submit([enc.finish()]);
    let mut channels = [0u64; 4];
    let mut depths = [0u64; 5];
    let mut covered = 0u64;
    let bytes = read(d, &dst);
    for px in bytes.chunks_exact(16) {
        for (c, scalar) in px.chunks_exact(4).enumerate() {
            let f = f32::from_le_bytes(scalar.try_into().unwrap());
            assert!(
                f >= 0. && f <= 16777215. && f.fract() == 0.,
                "invalid counter {f}"
            );
            let n = f as u32;
            if c == 0 && page == "work" {
                assert_eq!(n >> 20, 0);
                if n & 15 != 0 {
                    covered += 1;
                }
                for (i, total) in depths.iter_mut().enumerate() {
                    *total += u64::from((n >> (4 * i)) & 15);
                }
            } else {
                channels[c] += u64::from(n);
            }
        }
    }
    let mut csv = String::from("frame,page,metric,count\n");
    let mut line = |key: &str, value: u64| writeln!(csv, "{frame},{page},{key},{value}").unwrap();
    line("pixels", u64::from(w) * u64::from(h));
    if page == "work" {
        line("covered", covered);
        for (i, n) in depths.into_iter().enumerate() {
            line(&format!("closest_depth_{i}"), n);
        }
        line("tlas_or_proxy_nodes", channels[1]);
        line("blas_nodes", channels[2]);
        line("primitive_tests", channels[3]);
    } else if page == "proxy" {
        line("proxy_closest_aabb_tests", channels[0]);
        line("proxy_closest_primitive_tests", channels[1]);
        line("proxy_shadow_aabb_tests", channels[2]);
        line("proxy_shadow_primitive_tests", channels[3]);
    } else {
        line("closest_hits", channels[0]);
        line("closest_misses", channels[1]);
        line("shadow_queries", channels[2]);
        line("native_reported_candidates", channels[3]);
    }
    fs::write(out.join(format!("{frame:04}-audit.csv")), csv).unwrap();
}

/// Static-view, independent full-rate MC reference. Intentionally CPU readback
/// after the GPU frame. Never use these submissions to report performance.
pub(super) fn reference_add(
    d: &wgpu::Device,
    q: &wgpu::Queue,
    r: &Renderer,
    sum: &mut Vec<[f64; 3]>,
) {
    let ((w, h), _) = r.transport_sample_layout();
    let dst = buffer(
        d,
        u64::from(w) * u64::from(h) * 16,
        B::MAP_READ | B::COPY_DST,
    );
    let mut enc = d.create_command_encoder(&Default::default());
    r.copy_transport_sample(&mut enc, &dst).unwrap();
    q.submit([enc.finish()]);
    let bytes = read(d, &dst);
    if sum.is_empty() {
        sum.resize((w as usize) * (h as usize), [0.0; 3]);
    }
    assert_eq!(sum.len(), bytes.len() / 16);
    for (px, total) in bytes.chunks_exact(16).zip(sum) {
        for (c, v) in total.iter_mut().enumerate() {
            let f = f32::from_le_bytes(px[c * 4..c * 4 + 4].try_into().unwrap());
            assert!(f.is_finite(), "nonfinite raw reference");
            *v += f64::from(f);
        }
    }
}

pub(super) fn reference_finish(out: &Path, (w, h): (u32, u32), frames: u32, sum: &[[f64; 3]]) {
    assert_eq!(sum.len(), (w as usize) * (h as usize));
    let mut bytes = Vec::with_capacity(sum.len() * 16);
    for pixel in sum {
        for value in pixel {
            bytes.extend_from_slice(&((*value / f64::from(frames)) as f32).to_le_bytes());
        }
        bytes.extend_from_slice(&1.0f32.to_le_bytes());
    }
    fs::write(out.join("reference.bin"), bytes).unwrap();
    fs::write(out.join("reference.meta"), format!("{w} {h} Rgba32Float")).unwrap();
}
