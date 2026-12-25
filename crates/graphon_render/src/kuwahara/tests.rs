use super::{KuwaharaGpu, KuwaharaSettings};
use wgpu::*;

#[test]
fn settings_are_neutral_unless_finite_and_positive() {
    let a = KuwaharaSettings::default();
    assert!(!a.active());
    for strength in [0., -1., f32::NAN, f32::INFINITY] {
        assert!(
            !KuwaharaSettings {
                enabled: true,
                strength,
                ..a
            }
            .active()
        );
    }
    assert!(
        !KuwaharaSettings {
            enabled: true,
            radius: 0,
            ..a
        }
        .active()
    );
    assert_eq!(
        KuwaharaSettings {
            enabled: true,
            radius: 39,
            strength: 1.9
        }
        .params(),
        (8, 1.)
    );
}
fn palette(w: u32, h: u32, f: TextureFormat, kind: u32) -> Vec<[u32; 4]> {
    let m = quant(f);
    (0..h)
        .flat_map(|y| {
            (0..w).map(move |x| {
                let hash = x.wrapping_mul(2642245) ^ y.wrapping_mul(2801703);
                let edge = x * h > y * w;
                let v = match kind {
                    0 => [91, 181, 59],
                    1 => {
                        if edge {
                            [76, 215, 7]
                        } else {
                            [230, 56, 66]
                        }
                    }
                    _ => {
                        let base = if edge { [44, 140, 170] } else { [194, 106, 38] };
                        base.map(|v| v + (hash % 38))
                    }
                };
                [
                    v[0] * m[0] / 255,
                    v[1] * m[1] / 255,
                    v[2] * m[2] / 255,
                    (x + 3 * y) % (m[3] + 1),
                ]
            })
        })
        .collect()
}
// Independent brute force in exact integer arithmetic: compare n*sum(|p|^2)-|sum(p)|^2.
// Order is NW,NE,SW,SE; RGB variance (not luma), clamp-to-edge, alpha from center only.
fn reference(src: &[[u32; 4]], w: u32, h: u32, x: u32, y: u32, r: u32, strength: f32) -> [u32; 4] {
    let r = r as i32;
    let n = (r + 1).pow(2) as u64;
    let mut best = u64::MAX;
    let mut winner = [0; 3];
    for (a, b) in [(-r, -r), (0, -r), (-r, 0), (0, 0)] {
        let mut sum = [0_u64; 3];
        let mut sq = 0;
        for dy in b..=b + r {
            for dx in a..=a + r {
                let i = (x as i32 + dx).clamp(0, w as i32 - 1) as u32;
                let j = (y as i32 + dy).clamp(0, h as i32 - 1) as u32;
                let p = src[(j * w + i) as usize];
                for c in 0..3 {
                    let t = p[c] as u64;
                    sum[c] += t;
                    sq += t * t;
                }
            }
        }
        let score = n * sq - sum.iter().map(|s| s * s).sum::<u64>();
        if score < best {
            best = score;
            winner = sum;
        }
    }
    let mut o = src[(y * w + x) as usize];
    for c in 0..3 {
        o[c] = (o[c] as f64 * (1. - strength as f64)
            + winner[c] as f64 / n as f64 * strength as f64)
            .round() as u32;
    }
    o
}

#[test]
#[ignore = "requires physical Vulkan GPU"]
fn kuwahara_matches_bruteforce_gpu() {
    let (d, q) = adapter(false);
    for f in [
        TextureFormat::Rgba8Unorm,
        TextureFormat::Bgra8Unorm,
        TextureFormat::Rgb10a2Unorm,
    ] {
        for (w, h) in [(45, 29), (7, 1), (1, 3), (1, 1)] {
            let src = texture(&d, w, h, f);
            let sv = src.create_view(&Default::default());
            let dst = texture(&d, w, h, f);
            let dv = dst.create_view(&Default::default());
            let mut gpu = KuwaharaGpu::for_views(&d, [&sv, &sv], f, (w, h));
            let pitch = (w * 4).div_ceil(256) * 256;
            let out = transfer_buffer(&d, (pitch * h) as u64);
            for kind in [0, 1, 2] {
                let input = palette(w, h, f, kind);
                let bytes: Vec<_> = input.iter().flat_map(|p| pack(*p, f)).collect();
                q.write_texture(
                    src.as_image_copy(),
                    &bytes,
                    TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(w * 4),
                        rows_per_image: None,
                    },
                    src.size(),
                );
                for (radius, strength) in [(1, 1.), (4, 1.), (8, 1.), (4, 0.35), (4, 0.)] {
                    gpu.prepare(
                        &q,
                        KuwaharaSettings {
                            enabled: true,
                            radius,
                            strength,
                        },
                    );
                    let mut e = d.create_command_encoder(&Default::default());
                    gpu.draw(&mut e, 0, &dv, None, None);
                    e.copy_texture_to_buffer(
                        dst.as_image_copy(),
                        TexelCopyBufferInfo {
                            buffer: &out,
                            layout: TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(pitch),
                                rows_per_image: None,
                            },
                        },
                        dst.size(),
                    );
                    q.submit([e.finish()]);
                    let img = read(&d, &out);
                    let mut changed = 0;
                    let mut err = 0;
                    for y in 0..h {
                        for x in 0..w {
                            let offset = (pitch * y + 4 * x) as usize;
                            let got = unpack(img[offset..offset + 4].try_into().unwrap(), f);
                            let expected = reference(&input, w, h, x, y, radius, strength);
                            let i = (y * w + x) as usize;
                            assert_eq!(got[3], input[i][3], "alpha");
                            let delta = (0..3).map(|c| got[c].abs_diff(expected[c])).max().unwrap();
                            err = err.max(delta);
                            assert!(
                                delta <= 1,
                                "{f:?} {w}x{h} kind={kind} x={x} y={y} r={radius} strength={strength} wanted={expected:?} got={got:?}"
                            );
                            if got != input[i] {
                                changed += 1;
                            }
                        }
                    }
                    if kind == 0 || strength == 0. {
                        assert_eq!(changed, 0);
                    }
                    if kind == 2 && w > 7 && strength == 1. {
                        assert!(changed > w * h / 3);
                    }
                    if kind == 2 && w > 7 {
                        eprintln!(
                            "{f:?}: {w}x{h} radius={radius} strength={strength} changed={changed} max_code_err={err}"
                        );
                    }
                }
            }
        }
    }
}

fn adapter(timing: bool) -> (Device, Queue) {
    let instance = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let a = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    let info = a.get_info();
    assert_ne!(info.device_type, DeviceType::Cpu);
    eprintln!(
        "Kuwahara hardware_gpu=true backend={:?} adapter={} driver={}",
        info.backend, info.name, info.driver_info
    );
    pollster::block_on(a.request_device(&DeviceDescriptor {
        required_features: if timing {
            Features::TIMESTAMP_QUERY
        } else {
            Features::empty()
        },
        ..Default::default()
    }))
    .unwrap()
}
fn texture(d: &Device, w: u32, h: u32, format: TextureFormat) -> Texture {
    d.create_texture(&TextureDescriptor {
        label: None,
        size: Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::TEXTURE_BINDING
            | TextureUsages::RENDER_ATTACHMENT
            | TextureUsages::COPY_SRC
            | TextureUsages::COPY_DST,
        view_formats: &[],
    })
}
fn transfer_buffer(d: &Device, size: u64) -> Buffer {
    d.create_buffer(&BufferDescriptor {
        label: None,
        size,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    })
}
fn read(d: &Device, b: &Buffer) -> Vec<u8> {
    let (tx, rx) = std::sync::mpsc::channel();
    b.slice(..)
        .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    d.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let v = b.slice(..).get_mapped_range().unwrap().to_vec();
    b.unmap();
    v
}
fn quant(f: TextureFormat) -> [u32; 4] {
    if f == TextureFormat::Rgb10a2Unorm {
        [1023, 1023, 1023, 3]
    } else {
        [255; 4]
    }
}
fn pack(mut p: [u32; 4], f: TextureFormat) -> [u8; 4] {
    if f == TextureFormat::Rgb10a2Unorm {
        return (p[0] | (p[1] << 10) | (p[2] << 20) | (p[3] << 30)).to_le_bytes();
    }
    if f == TextureFormat::Bgra8Unorm {
        p.swap(0, 2);
    }
    p.map(|a| a as u8)
}
fn unpack(b: [u8; 4], f: TextureFormat) -> [u32; 4] {
    if f == TextureFormat::Rgb10a2Unorm {
        let v = u32::from_le_bytes(b);
        return [v & 1023, (v >> 10) & 1023, (v >> 20) & 1023, v >> 30];
    }
    let mut p = b.map(u32::from);
    if f == TextureFormat::Bgra8Unorm {
        p.swap(0, 2);
    }
    p
}

#[path = "timing.rs"]
mod timing;

#[test]
fn kuwahara_neutral_on_unsupported_target_or_undersized_compute_limits() {
    let full = Limits::default();
    let ok = |f, l: &Limits| KuwaharaGpu::supported(f, l, (2560, 1440));
    for f in [
        TextureFormat::Bgra8Unorm,
        TextureFormat::Rgba8Unorm,
        TextureFormat::Rgb10a2Unorm,
    ] {
        assert!(ok(f, &full));
    }
    assert!(!ok(TextureFormat::Rgba16Float, &full));
    for limits in [
        Limits {
            max_compute_workgroup_storage_size: 8192,
            ..full.clone()
        },
        Limits {
            max_compute_invocations_per_workgroup: 128,
            ..full.clone()
        },
        Limits {
            max_compute_workgroups_per_dimension: 64,
            ..full.clone()
        },
    ] {
        assert!(!ok(TextureFormat::Bgra8Unorm, &limits));
    }
}
