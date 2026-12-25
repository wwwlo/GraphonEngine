use super::{LensDistortionGpu, LensDistortionSettings};
use wgpu::*;

#[test]
fn distortion_limits_and_neutrality() {
    let base = LensDistortionSettings::default();
    assert!(!base.active());
    for strength in [0., f32::NAN, f32::INFINITY] {
        assert!(
            !LensDistortionSettings {
                enabled: true,
                strength,
                zoom: 2.,
                ..base
            }
            .active()
        );
    }
    let malformed = LensDistortionSettings {
        enabled: true,
        strength: 4.,
        center: [f32::NAN, -5.],
        zoom: f32::INFINITY,
        auto_crop: true,
    };
    assert_eq!(malformed.params(), [0.5, 0., 0.85, 1. / 1.85]);
    assert_eq!(
        LensDistortionSettings {
            enabled: true,
            strength: 0.,
            zoom: 2.,
            ..base
        }
        .params(),
        [0.5, 0.5, 0., 1.]
    );
    for strength in [-1., 1.] {
        assert!(
            LensDistortionSettings {
                enabled: true,
                strength,
                ..base
            }
            .active()
        );
    }
}

// CPU reference uses pixel distances (not independent horizontal/vertical NDC),
// f64, and the maximum distance to all four sensor corners.
fn lookup(w: u32, h: u32, x: u32, y: u32, p: LensDistortionSettings) -> Option<[f64; 2]> {
    if !p.active() {
        return Some([x as f64, y as f64]);
    }
    let [cx, cy] = [p.center[0] as f64 * w as f64, p.center[1] as f64 * h as f64];
    let radius2 = [
        (0., 0.),
        (w as f64, 0.),
        (0., h as f64),
        (w as f64, h as f64),
    ]
    .iter()
    .map(|(x, y)| (x - cx).powi(2) + (y - cy).powi(2))
    .fold(0., f64::max);
    let dx = x as f64 + 0.5 - cx;
    let dy = y as f64 + 0.5 - cy;
    let k = p.strength as f64 * if p.strength > 0. { 0.85 } else { 0.30 };
    let crop = if p.auto_crop && k > 0. { 1. + k } else { 1. };
    let scale = (1. + k * (dx * dx + dy * dy) / radius2) / (crop * p.zoom as f64);
    let sx = cx + dx * scale;
    let sy = cy + dy * scale;
    if sx < 0. || sx > w as f64 || sy < 0. || sy > h as f64 {
        None
    } else {
        Some([sx - 0.5, sy - 0.5])
    }
}

#[test]
fn oracle_maps_equal_pixel_radii_equally_and_never_folds() {
    let p = LensDistortionSettings {
        enabled: true,
        strength: 1.,
        auto_crop: false,
        ..Default::default()
    };
    let horizontal = lookup(201, 101, 135, 50, p).unwrap();
    let vertical = lookup(201, 101, 100, 85, p).unwrap();
    assert!(((horizontal[0] - 100.) - (vertical[1] - 50.)).abs() < 1e-8);
    for strength in [-1., -0.1, 0.1, 1.] {
        let p = LensDistortionSettings {
            strength,
            auto_crop: true,
            ..p
        };
        let xs: Vec<_> = (0..201)
            .map(|x| lookup(201, 101, x, 50, p).unwrap()[0])
            .collect();
        assert!(xs.windows(2).all(|x| x[0] < x[1]));
        for y in 0..101 {
            for x in 0..201 {
                assert!(lookup(201, 101, x, y, p).is_some());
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
        "Lens Distortion hardware_gpu=true backend={:?} adapter={} driver={}",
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
fn color(w: u32, h: u32, x: u32, y: u32, f: TextureFormat) -> [u32; 4] {
    let q = quant(f);
    let pix = [
        (x as f64 + 1.) / (w as f64 + 1.),
        (y as f64 + 1.) / (h as f64 + 1.),
        if (x / 7 + y / 5) % 2 == 0 { 0.25 } else { 0.75 },
        ((x / 15 + y / 10) % 4) as f64 / 3.,
    ];
    std::array::from_fn(|i| (pix[i] * q[i] as f64).round() as u32)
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
fn expected(w: u32, h: u32, xy: Option<[f64; 2]>, f: TextureFormat) -> [u32; 4] {
    let Some([x, y]) = xy else {
        return [0, 0, 0, quant(f)[3]];
    };
    let x = x.clamp(0., (w - 1) as f64);
    let y = y.clamp(0., (h - 1) as f64);
    let (i, j) = (x.floor() as u32, y.floor() as u32);
    let (r, b) = ((i + 1).min(w - 1), (j + 1).min(h - 1));
    let (fx, fy) = (x.fract(), y.fract());
    let taps = [
        (i, j, (1. - fx) * (1. - fy)),
        (r, j, fx * (1. - fy)),
        (i, b, (1. - fx) * fy),
        (r, b, fx * fy),
    ];
    std::array::from_fn(|c| {
        taps.iter()
            .map(|&(i, j, k)| k * color(w, h, i, j, f)[c] as f64)
            .sum::<f64>()
            .round() as u32
    })
}
fn upload(q: &Queue, t: &Texture, w: u32, h: u32, f: TextureFormat) {
    let raw: Vec<u8> = (0..h)
        .flat_map(|y| (0..w).flat_map(move |x| pack(color(w, h, x, y, f), f)))
        .collect();
    q.write_texture(
        t.as_image_copy(),
        &raw,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 4),
            rows_per_image: None,
        },
        t.size(),
    );
}
#[test]
#[ignore = "requires physical Vulkan GPU"]
fn lens_distortion_pixel_space_radial_warp_gpu() {
    let (d, q) = adapter(false);
    let p = LensDistortionSettings {
        enabled: true,
        auto_crop: false,
        ..Default::default()
    };
    for f in [
        TextureFormat::Rgba8Unorm,
        TextureFormat::Bgra8Unorm,
        TextureFormat::Rgb10a2Unorm,
    ] {
        for (w, h) in [(173u32, 81u32), (31, 119), (1, 7), (1, 1)] {
            let src = texture(&d, w, h, f);
            let sv = src.create_view(&Default::default());
            let dst = texture(&d, w, h, f);
            let dv = dst.create_view(&Default::default());
            upload(&q, &src, w, h, f);
            let mut gpu = LensDistortionGpu::for_views(&d, [&sv, &sv], f);
            let pitch = (w * 4).div_ceil(256) * 256;
            let out = transfer_buffer(&d, (pitch * h) as u64);
            for s in [
                LensDistortionSettings {
                    strength: 0.,
                    zoom: 2.,
                    ..p
                },
                LensDistortionSettings { strength: 1., ..p },
                LensDistortionSettings { strength: -1., ..p },
                LensDistortionSettings {
                    strength: 0.72,
                    center: [0.3, 0.6],
                    zoom: 1.13,
                    auto_crop: true,
                    ..p
                },
            ] {
                gpu.prepare(&q, s);
                let mut e = d.create_command_encoder(&Default::default());
                gpu.draw(&mut e, 0, &dv, None);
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
                let mut black = 0;
                let mut maxerr = 0;
                for y in 0..h {
                    for x in 0..w {
                        let uv = lookup(w, h, x, y, s);
                        let wanted = expected(w, h, uv, f);
                        let pos = (pitch * y + x * 4) as usize;
                        let got = unpack(img[pos..pos + 4].try_into().unwrap(), f);
                        if uv.is_none() {
                            black += 1;
                            assert_eq!(got, wanted, "border");
                        }
                        let err = (0..4).map(|c| got[c].abs_diff(wanted[c])).max().unwrap();
                        maxerr = maxerr.max(err);
                        let tol = if !s.active() {
                            0
                        } else if f == TextureFormat::Rgb10a2Unorm {
                            3
                        } else {
                            1
                        };
                        assert!(
                            err <= tol,
                            "{f:?} size={w}x{h} x={x} y={y} strength={} expected={wanted:?} got={got:?}",
                            s.strength
                        );
                    }
                }
                if s.auto_crop {
                    assert_eq!(black, 0);
                }
                if s.strength > 0. && !s.auto_crop && w > 1 {
                    assert!(black > 0);
                }
                eprintln!(
                    "{f:?} {w}x{h} k={} crop={} black={black} max_code_err={maxerr}",
                    s.strength, s.auto_crop
                );
            }
        }
    }
}
#[test]
#[ignore = "requires physical Vulkan GPU with timestamp queries"]
fn lens_distortion_qhd_gpu() {
    let (d, q) = adapter(true);
    let (w, h) = (2560u32, 1440u32);
    let f = TextureFormat::Rgba8Unorm;
    let a = texture(&d, w, h, f);
    let b = texture(&d, w, h, f);
    let src = a.create_view(&Default::default());
    let dst = b.create_view(&Default::default());
    upload(&q, &a, w, h, f);
    let mut gpu = LensDistortionGpu::for_views(&d, [&src, &src], f);
    gpu.prepare(
        &q,
        LensDistortionSettings {
            enabled: true,
            strength: 0.6,
            ..Default::default()
        },
    );
    const N: u32 = 72;
    let query = d.create_query_set(&QuerySetDescriptor {
        label: None,
        ty: QueryType::Timestamp,
        count: N * 2,
    });
    let size = N as u64 * 16;
    let resolve = d.create_buffer(&BufferDescriptor {
        label: None,
        size,
        usage: BufferUsages::COPY_SRC | BufferUsages::QUERY_RESOLVE,
        mapped_at_creation: false,
    });
    let readback = transfer_buffer(&d, size);
    let mut e = d.create_command_encoder(&Default::default());
    for i in 0..N {
        gpu.draw(
            &mut e,
            0,
            &dst,
            Some(RenderPassTimestampWrites {
                query_set: &query,
                beginning_of_pass_write_index: Some(i * 2),
                end_of_pass_write_index: Some(i * 2 + 1),
            }),
        );
    }
    e.resolve_query_set(&query, 0..2 * N, &resolve, 0);
    e.copy_buffer_to_buffer(&resolve, 0, &readback, 0, size);
    q.submit([e.finish()]);
    let ticks = read(&d, &readback);
    let mut ms: Vec<_> = ticks
        .chunks_exact(16)
        .skip(8)
        .map(|p| {
            let a = u64::from_le_bytes(p[..8].try_into().unwrap());
            let b = u64::from_le_bytes(p[8..].try_into().unwrap());
            assert!(b > a);
            (b - a) as f64 * q.get_timestamp_period() as f64 * 1e-6
        })
        .collect();
    ms.sort_by(f64::total_cmp);
    eprintln!(
        "Lens Distortion 2560x1440 n=64 (+8 warm) p50={:.6} p95={:.6} p99={:.6} ms",
        ms[31], ms[60], ms[63]
    );
}
