use super::{CubeLut, Lut3dGpu};
use wgpu::*;

fn fixture(n: u32, kind: u8, domain: bool) -> String {
    use std::fmt::Write;
    let mut s = format!("\u{feff}# .cube\r\nTITLE \"QA LUT\"\nLUT_3D_SIZE {n}\n");
    if domain {
        s.push_str("DOMAIN_MIN 0.125 0 -0.5\nDOMAIN_MAX 0.875 0.75 1.5\n");
    }
    for b in 0..n {
        for g in 0..n {
            for r in 0..n {
                let c = [r, g, b].map(|i| i as f32 / (n - 1) as f32);
                let x = match kind {
                    0 => c,
                    1 => [c[2], c[0], c[1]],
                    _ => [
                        c[0] * c[0],
                        c[1] * c[2],
                        0.125 + 0.5 * c[1] + 0.375 * c[0] * c[2],
                    ],
                };
                writeln!(s, "{} {} {}", x[0], x[1], x[2]).unwrap();
            }
        }
    }
    s
}
#[test]
fn cube_parse_bounds_identity_and_revisions() {
    let identity = fixture(2, 0, false);
    let parsed = CubeLut::parse(&identity).unwrap();
    assert_eq!(parsed.size(), 2);
    assert!(parsed.is_display_identity());
    assert_eq!(
        parsed.key(),
        CubeLut::parse(&(identity.clone() + "# comment\n"))
            .unwrap()
            .key()
    );
    for edited in [
        fixture(2, 1, false),
        fixture(2, 0, true),
        fixture(3, 0, false),
    ] {
        let other = CubeLut::parse(&edited).unwrap();
        assert_ne!(parsed.key(), other.key());
    }
    assert!(
        !CubeLut::parse(&fixture(2, 1, false))
            .unwrap()
            .is_display_identity()
    );
    assert!(
        !CubeLut::parse(&fixture(2, 0, true))
            .unwrap()
            .is_display_identity()
    );
    for bad in [
        "",
        "LUT_1D_SIZE 2",
        "LUT_3D_SIZE 66",
        "0 0 0",
        "LUT_3D_SIZE 1",
        "LUT_3D_SIZE 2\n0 0 0",
    ] {
        assert!(CubeLut::parse(bad).is_err(), "{bad}");
    }
    for replace in [
        "nan 0 1",
        "inf 2 3",
        "1 2 65505",
        "1 2",
        "0 0 0 2",
        "DOMAIN_MAX 1 1 1",
        "LUT_3D_SIZE 2",
    ] {
        assert!(
            CubeLut::parse(&identity.replacen("0 0 0", replace, 1)).is_err(),
            "{replace}"
        );
    }
    for header in [
        "DOMAIN_MAX 1 -1 1",
        "DOMAIN_MAX 0 1 1",
        "DOMAIN_MIN nan 0 0",
        "DOMAIN_MIN 0 0 0\nDOMAIN_MIN 0 0 0",
        "LUT_3D_SIZE 2",
        "DOMAIN_MAX 1e-44 1 1",
    ] {
        assert!(
            CubeLut::parse(&identity.replace("LUT_3D_SIZE 2", &format!("LUT_3D_SIZE 2\n{header}")))
                .is_err(),
            "{header}"
        );
    }
    assert!(CubeLut::parse(&(identity + "0 0 0\n")).is_err());
    assert!(CubeLut::parse(&" ".repeat(super::MAX_CUBE_BYTES + 1)).is_err());
}
fn device(timing: bool) -> (Device, Queue) {
    let instance = Instance::new(InstanceDescriptor {
        backends: Backends::VULKAN,
        ..InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    let info = adapter.get_info();
    assert_ne!(info.device_type, DeviceType::Cpu);
    assert!(
        adapter
            .get_texture_format_features(TextureFormat::Rgba16Float)
            .flags
            .contains(TextureFormatFeatureFlags::FILTERABLE)
    );
    eprintln!(
        "hardware_gpu=true backend={:?} adapter={} driver={}",
        info.backend, info.name, info.driver_info
    );
    pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_features: if timing {
            Features::TIMESTAMP_QUERY
        } else {
            Features::empty()
        },
        ..Default::default()
    }))
    .unwrap()
}
fn texture(d: &Device, w: u32, h: u32, format: TextureFormat) -> (Texture, TextureView) {
    let t = d.create_texture(&TextureDescriptor {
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
        usage: TextureUsages::RENDER_ATTACHMENT
            | TextureUsages::TEXTURE_BINDING
            | TextureUsages::COPY_SRC
            | TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let v = t.create_view(&Default::default());
    (t, v)
}
fn read(d: &Device, b: &Buffer) -> Vec<u8> {
    let (tx, rx) = std::sync::mpsc::channel();
    b.slice(..)
        .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    d.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let result = b.slice(..).get_mapped_range().unwrap().to_vec();
    b.unmap();
    result
}
fn transfer_buffer(d: &Device, sz: u64) -> Buffer {
    d.create_buffer(&BufferDescriptor {
        label: None,
        size: sz,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn fixture_color(i: u32) -> [f32; 4] {
    [
        ((i * 37 + 11) % 256) as f32 / 255.,
        ((i * 13 + 2) % 256) as f32 / 255.,
        ((i / 3 + 29) % 256) as f32 / 255.,
        ((i / 7) % 4) as f32 / 3.,
    ]
}
fn expected(src: [f32; 4], kind: u8, n: u32, domain: bool, intensity: f32) -> [f32; 4] {
    let [r, g, b, _] = src;
    let (r, g, b) = if domain {
        (
            ((r - 0.125) / 0.75).clamp(0., 1.),
            (g / 0.75).clamp(0., 1.),
            ((b + 0.5) / 2.).clamp(0., 1.),
        )
    } else {
        (r, g, b)
    };
    let out = match kind {
        0 => [r, g, b],
        1 => [b, r, g],
        _ => {
            // Interpolated x² is piecewise linear between independent lattice points.
            let grid = (n - 1) as f32;
            let lo = (r * grid).floor() / grid;
            let hi = (lo + 1. / grid).min(1.);
            let f = (r * grid).fract();
            [
                lo * lo * (1. - f) + hi * hi * f,
                g * b,
                0.125 + 0.5 * g + 0.375 * r * b,
            ]
        }
    };
    [0, 1, 2, 3].map(|j| {
        if j == 3 {
            src[j]
        } else {
            src[j] + intensity * (out[j] - src[j])
        }
    })
}
fn pack(c: [f32; 4], f: TextureFormat) -> [u8; 4] {
    if f == TextureFormat::Rgb10a2Unorm {
        let quant = |v: f32, max: u32| (v * max as f32).round() as u32;
        (quant(c[0], 1023)
            | (quant(c[1], 1023) << 10)
            | (quant(c[2], 1023) << 20)
            | (quant(c[3], 3) << 30))
            .to_le_bytes()
    } else {
        let mut bytes = c.map(|v| (255. * v).round() as u8);
        if f == TextureFormat::Bgra8Unorm {
            bytes.swap(0, 2);
        }
        bytes
    }
}
fn unpack(bytes: [u8; 4], f: TextureFormat) -> [u32; 4] {
    if f == TextureFormat::Rgb10a2Unorm {
        let w = u32::from_le_bytes(bytes);
        [w & 1023, (w >> 10) & 1023, (w >> 20) & 1023, w >> 30]
    } else {
        let mut out = bytes.map(u32::from);
        if f == TextureFormat::Bgra8Unorm {
            out.swap(0, 2);
        }
        out
    }
}
fn read_case(
    d: &Device,
    q: &Queue,
    format: TextureFormat,
    size: (u32, u32),
    kind: u8,
    n: u32,
    domain: bool,
    amount: f32,
) -> (u32, u32) {
    let (w, h) = size;
    let (src, sv) = texture(d, w, h, format);
    let (out, ov) = texture(d, w, h, format);
    let data: Vec<_> = (0..w * h)
        .flat_map(|i| pack(fixture_color(i), format))
        .collect();
    q.write_texture(
        src.as_image_copy(),
        &data,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 4),
            rows_per_image: None,
        },
        src.size(),
    );
    let asset = CubeLut::parse(&fixture(n, kind, domain)).unwrap();
    let gpu = Lut3dGpu::for_views(d, q, [&sv, &sv], format, &asset);
    assert_eq!(gpu.asset_key(), asset.key());
    gpu.set_intensity(q, amount);
    let mut e = d.create_command_encoder(&Default::default());
    gpu.draw(&mut e, 1, &ov, None);
    let pitch = (w * 4).div_ceil(256) * 256;
    let buf = transfer_buffer(d, u64::from(pitch * h));
    e.copy_texture_to_buffer(
        out.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &buf,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch),
                rows_per_image: None,
            },
        },
        out.size(),
    );
    q.submit([e.finish()]);
    let img = read(d, &buf);
    let mut maxerr = 0;
    let mut nonexact = 0;
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let src = unpack(
                data[(i * 4) as usize..(i * 4 + 4) as usize]
                    .try_into()
                    .unwrap(),
                format,
            );
            let scales = if format == TextureFormat::Rgb10a2Unorm {
                [1023., 1023., 1023., 3.]
            } else {
                [255.; 4]
            };
            let src = std::array::from_fn(|j| src[j] as f32 / scales[j]);
            let wanted = unpack(pack(expected(src, kind, n, domain, amount), format), format);
            let pos = (y * pitch + x * 4) as usize;
            let got = unpack(img[pos..pos + 4].try_into().unwrap(), format);
            assert_eq!(wanted[3], got[3], "alpha");
            let delta = (0..3).map(|j| wanted[j].abs_diff(got[j])).max().unwrap();
            maxerr = maxerr.max(delta);
            nonexact += u32::from(delta > 0);
            assert!(
                delta <= 2,
                "format={format:?} kind={kind} x={x} y={y} wanted={wanted:?} got={got:?}"
            );
        }
    }
    (maxerr, nonexact)
}
#[test]
#[ignore = "requires physical Vulkan GPU"]
fn display_cube_gpu_interpolation_order_formats_and_extents() {
    let (d, q) = device(false);
    for f in [
        TextureFormat::Rgba8Unorm,
        TextureFormat::Bgra8Unorm,
        TextureFormat::Rgb10a2Unorm,
    ] {
        for (kind, n, domain, amount, size) in [
            (0, 2, false, 1., (257, 11)),
            (1, 2, false, 1., (129, 13)),
            (2, 17, true, 0.375, (173, 7)),
            (2, 5, true, 0.375, (131, 9)),
            (2, 5, true, 1., (29, 19)),
            (1, 2, false, 0., (19, 5)),
        ] {
            let (maxerr, nonexact) = read_case(&d, &q, f, size, kind, n, domain, amount);
            if kind == 0 || amount == 0. {
                assert_eq!(nonexact, 0, "identity color LUT");
            }
            eprintln!(
                "format={f:?} size={size:?} LUT={n} kind={kind} domain={domain} amount={amount} max_code_error={maxerr} nonexact={nonexact}"
            );
        }
    }
}

#[test]
#[ignore = "requires physical Vulkan GPU with timestamp queries"]
fn display_cube_gpu_timing_1440p() {
    let (d, q) = device(true);
    let (w, h) = (2560u32, 1440u32);
    let f = TextureFormat::Rgba8Unorm;
    let (tex, src) = texture(&d, w, h, f);
    let (_, out) = texture(&d, w, h, f);
    let raw: Vec<_> = (0..w * h).flat_map(|i| pack(fixture_color(i), f)).collect();
    q.write_texture(
        tex.as_image_copy(),
        &raw,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 4),
            rows_per_image: None,
        },
        tex.size(),
    );
    let gpu = Lut3dGpu::for_views(
        &d,
        &q,
        [&src, &src],
        f,
        &CubeLut::parse(&fixture(33, 2, false)).unwrap(),
    );
    const COUNT: u32 = 72;
    let query = d.create_query_set(&QuerySetDescriptor {
        label: None,
        ty: QueryType::Timestamp,
        count: COUNT * 2,
    });
    let sz = u64::from(COUNT) * 16;
    let resolved = d.create_buffer(&BufferDescriptor {
        label: None,
        size: sz,
        usage: BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let buf = transfer_buffer(&d, sz);
    let mut e = d.create_command_encoder(&Default::default());
    for i in 0..COUNT {
        gpu.draw(
            &mut e,
            0,
            &out,
            Some(RenderPassTimestampWrites {
                query_set: &query,
                beginning_of_pass_write_index: Some(i * 2),
                end_of_pass_write_index: Some(i * 2 + 1),
            }),
        );
    }
    e.resolve_query_set(&query, 0..COUNT * 2, &resolved, 0);
    e.copy_buffer_to_buffer(&resolved, 0, &buf, 0, sz);
    q.submit([e.finish()]);
    let ticks = read(&d, &buf);
    let mut ms: Vec<f64> = ticks
        .chunks_exact(16)
        .skip(8)
        .map(|z| {
            let a = u64::from_le_bytes(z[..8].try_into().unwrap());
            let b = u64::from_le_bytes(z[8..].try_into().unwrap());
            assert!(b > a);
            (b - a) as f64 * f64::from(q.get_timestamp_period()) * 1e-6
        })
        .collect();
    ms.sort_by(f64::total_cmp);
    eprintln!(
        "3D LUT only, N=33 2560x1440 RGBA8 GPU 64 samples (8 warmup): p50={:.6} p95={:.6} p99={:.6} ms. No scene/present timings.",
        ms[31], ms[60], ms[63]
    );
}
