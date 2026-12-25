use super::*;

fn enabled() -> AnamorphicStreaksSettings {
    AnamorphicStreaksSettings {
        enabled: true,
        threshold: 0.,
        knee: 0.,
        intensity: 1.,
        tint: [1., 0.5, 0.25],
        length_px: 96.,
        ..Default::default()
    }
}

#[test]
fn directional_settings_and_radius() {
    assert!(!AnamorphicStreaksSettings::default().active());
    for x in [0., -1., f32::NAN, f32::INFINITY] {
        assert!(!AnamorphicStreaksSettings {
            intensity: x,
            ..enabled()
        }
        .active());
        assert!(!AnamorphicStreaksSettings {
            length_px: x,
            ..enabled()
        }
        .active());
    }
    for (w, h) in [(1, 1), (12, 123), (2560, 1440)] {
        for angle in [0., 45., 90., 175.] {
            for length in [0.125, 4., 96., 512.] {
                let s = AnamorphicStreaksSettings {
                    angle_deg: angle,
                    length_px: length,
                    ..enabled()
                };
                let (u, n) = uniforms(s, (w, h));
                let span = 2. * ((1u32 << n) - 1) as f32;
                let measured =
                    (span * u.direction[0] * w as f32).hypot(span * u.direction[1] * h as f32);
                assert!((measured - length).abs() < 0.0002);
                assert!((1..=MAX_LEVELS).contains(&n));
            }
        }
    }
    let m =
        naga::front::wgsl::parse_str(WGSL).unwrap_or_else(|e| panic!("{}", e.emit_to_string(WGSL)));
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&m)
    .unwrap();
}

struct Hardware {
    d: Device,
    q: Queue,
}
impl Hardware {
    fn new(timing: bool) -> Self {
        let i = Instance::new(InstanceDescriptor {
            backends: Backends::VULKAN,
            ..InstanceDescriptor::new_without_display_handle()
        });
        let a = pollster::block_on(i.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .unwrap();
        let info = a.get_info();
        assert_ne!(info.device_type, DeviceType::Cpu);
        println!(
            "streak adapter={} {} {:?}",
            info.name, info.driver_info, info.backend
        );
        let mut features = a.features() & Features::RG11B10UFLOAT_RENDERABLE;
        if timing {
            features |= Features::TIMESTAMP_QUERY;
        }
        let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor {
            required_features: features,
            ..Default::default()
        }))
        .unwrap();
        Self { d, q }
    }
    fn buf(&self, n: u64, usage: BufferUsages) -> Buffer {
        self.d.create_buffer(&BufferDescriptor {
            label: None,
            size: n,
            usage,
            mapped_at_creation: false,
        })
    }
    fn bytes(&self, buf: &Buffer) -> Vec<u8> {
        let (tx, rx) = std::sync::mpsc::channel();
        buf.slice(..)
            .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
        self.d.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        buf.slice(..).get_mapped_range().unwrap().to_vec()
    }
    fn read_color(&self, t: &Texture) -> Vec<[f32; 3]> {
        let packed = t.format() == TextureFormat::Rg11b10Ufloat;
        let bpp = if packed { 4 } else { 8 };
        let row = (t.width() * bpp).div_ceil(256) * 256;
        let out = self.buf(
            row as u64 * t.height() as u64,
            BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        );
        let mut e = self.d.create_command_encoder(&Default::default());
        e.copy_texture_to_buffer(
            t.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &out,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            t.size(),
        );
        self.q.submit([e.finish()]);
        self.bytes(&out)
            .chunks_exact(row as usize)
            .flat_map(|r| {
                r[..(bpp * t.width()) as usize]
                    .chunks_exact(bpp as usize)
                    .map(|p| {
                        if packed {
                            let word = u32::from_le_bytes(p.try_into().unwrap());
                            std::array::from_fn(|i| {
                                let (shift, bits) = [(0, 6), (11, 6), (22, 5)][i];
                                let m = (word >> shift) & ((1 << bits) - 1);
                                let exp = (word >> (shift + bits)) & 31;
                                assert!(exp < 31);
                                if exp == 0 {
                                    m as f32 * 2f32.powi(1 - 15 - bits as i32)
                                } else {
                                    (1. + m as f32 / (1 << bits) as f32)
                                        * 2f32.powi(exp as i32 - 15)
                                }
                            })
                        } else {
                            std::array::from_fn(|i| {
                                half::f16::from_bits(u16::from_le_bytes([p[2 * i], p[2 * i + 1]]))
                                    .to_f32()
                            })
                        }
                    })
            })
            .collect()
    }
}
struct Fixture {
    fx: AnamorphicStreaksGpu,
    src: Texture,
    output: Texture,
}
impl Fixture {
    fn new(g: &Hardware, size: (u32, u32), fmt: TextureFormat) -> Self {
        let texture = |size, fmt| {
            create_texture(
                &g.d,
                "test",
                size,
                fmt,
                TextureUsages::RENDER_ATTACHMENT
                    | TextureUsages::TEXTURE_BINDING
                    | TextureUsages::COPY_SRC
                    | TextureUsages::COPY_DST,
            )
        };
        let src = texture(size, TextureFormat::Rgba16Float);
        let view = src.create_view(&Default::default());
        let output = texture(quarters(size), fmt);
        let out = output.create_view(&Default::default());
        let fx = AnamorphicStreaksGpu::from_views(&g.d, size, [&view; 4], fmt, &out);
        Self { fx, src, output }
    }
    fn upload(&self, g: &Hardware, mut value: impl FnMut(u32, u32) -> f32) {
        let mut pixels = Vec::new();
        for y in 0..self.src.height() {
            for x in 0..self.src.width() {
                let v = half::f16::from_f32(value(x, y)).to_bits();
                pixels.extend_from_slice(&[v, v, v, 0x3c00]);
            }
        }
        g.q.write_texture(
            self.src.as_image_copy(),
            bytemuck::cast_slice(&pixels),
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(self.src.width() * 8),
                rows_per_image: None,
            },
            self.src.size(),
        );
    }
    fn run(&mut self, g: &Hardware, s: AnamorphicStreaksSettings, load: bool) -> Vec<[f32; 3]> {
        self.fx.prepare(&g.q, s);
        let mut e = g.d.create_command_encoder(&Default::default());
        self.fx.record(&mut e, 0, load, &mut Default::default());
        g.q.submit([e.finish()]);
        g.read_color(&self.output)
    }
}
fn moment(image: &[[f32; 3]], w: u32) -> ([f64; 3], [f64; 3]) {
    let mut m = [0.; 3];
    let mut sum = [0.; 3];
    let mut mx = 0.;
    let mut my = 0.;
    for (i, p) in image.iter().enumerate() {
        for k in 0..3 {
            assert!(p[k].is_finite() && p[k] >= 0.);
            sum[k] += p[k] as f64;
        }
        let v = p[0] as f64;
        mx += v * (i as u32 % w) as f64;
        my += v * (i as u32 / w) as f64;
    }
    mx /= sum[0];
    my /= sum[0];
    for (i, p) in image.iter().enumerate() {
        let v = p[0] as f64 / sum[0];
        let x = (i as u32 % w) as f64 - mx;
        let y = (i as u32 / w) as f64 - my;
        m[0] += v * x * x;
        m[1] += v * y * y;
        m[2] += v * x * y;
    }
    (sum, m)
}

#[test]
#[ignore = "real Vulkan readback"]
fn streaks_gpu_direction_length_threshold_tint_and_border() {
    let g = Hardware::new(false);
    let mut f = Fixture::new(&g, (512, 384), TextureFormat::Rgba16Float);
    f.upload(&g, |x, y| {
        if (256..260).contains(&x) && (192..196).contains(&y) {
            256.
        } else {
            0.
        }
    });
    let probe = |f: &mut Fixture, len, ang| {
        let p = f.run(
            &g,
            AnamorphicStreaksSettings {
                length_px: len,
                angle_deg: ang,
                ..enabled()
            },
            false,
        );
        moment(&p, f.output.width())
    };
    let (sum, h) = probe(&mut f, 96., 0.);
    let (_, v) = probe(&mut f, 96., 90.);
    let (_, diag) = probe(&mut f, 96., 45.);
    let (_, short) = probe(&mut f, 24., 0.);
    println!("point RGB={sum:?}; moments 96px 0°={h:?} 90°={v:?} 45°={diag:?} 24px={short:?}");
    assert!(
        (sum[0] - 256.).abs() < 1.
            && (sum[1] / sum[0] - 0.5).abs() < 0.002
            && (sum[2] / sum[0] - 0.25).abs() < 0.002
    );
    assert!(h[0] > 28. && h[1] < 0.002 && v[1] > 28. && v[0] < 0.002);
    assert!((h[0] / v[1] - 1.).abs() < 0.01 && h[0] / short[0] > 9.);
    assert!(diag[2] / (diag[0] * diag[1]).sqrt() > 0.92 && (diag[0] / diag[1] - 1.).abs() < 0.03);
    let none = f.run(
        &g,
        AnamorphicStreaksSettings {
            threshold: 300.,
            ..enabled()
        },
        false,
    );
    assert!(none.iter().all(|p| *p == [0.; 3]));
    let soft = f.run(
        &g,
        AnamorphicStreaksSettings {
            threshold: 256.,
            knee: 0.5,
            ..enabled()
        },
        false,
    );
    let (soft_energy, _) = moment(&soft, f.output.width());
    // Soft knee at exactly threshold passes knee/4 = 32.
    assert!((soft_energy[0] - 32.).abs() < 0.2);
    // Existing sun flare is loaded once, not cleared or added more than once.
    let plus = f.run(
        &g,
        AnamorphicStreaksSettings {
            threshold: 300.,
            ..enabled()
        },
        true,
    );
    assert_eq!(plus, soft);
    f.upload(&g, |x, y| {
        if x < 4 && (192..196).contains(&y) {
            256.
        } else {
            0.
        }
    });
    let edge = f.run(&g, enabled(), false);
    let (e, _) = moment(&edge, f.output.width());
    assert!(
        e[0] < sum[0] * 0.55 && e[0] > sum[0] * 0.25,
        "zero exterior, no bright edge clamp: {e:?}"
    );
    assert!(edge
        .iter()
        .enumerate()
        .all(|(i, p)| i as u32 % f.output.width() < 30 || *p == [0.; 3]));
    for size in [(1, 1), (3, 17), (25, 17), (517, 237)] {
        let mut f = Fixture::new(&g, size, TextureFormat::Rgba16Float);
        // Ensure the last source column & row are not dropped by quarter-res extraction.
        f.upload(&g, |x, y| if (x + 1, y + 1) == size { 16. } else { 0. });
        let img = f.run(
            &g,
            AnamorphicStreaksSettings {
                length_px: 0.125,
                ..enabled()
            },
            false,
        );
        let (a, _) = moment(&img, f.output.width());
        assert!(a[0] > 0.);
    }
    for fmt in [TextureFormat::Rg11b10Ufloat, TextureFormat::Rgba16Float] {
        if fmt == TextureFormat::Rg11b10Ufloat
            && !g.d.features().contains(Features::RG11B10UFLOAT_RENDERABLE)
        {
            continue;
        }
        let mut f = Fixture::new(&g, (33, 35), fmt);
        f.upload(&g, |_, _| 65504.);
        let img = f.run(
            &g,
            AnamorphicStreaksSettings {
                length_px: 0.125,
                intensity: 4.,
                tint: [1.; 3],
                ..enabled()
            },
            false,
        );
        let doubled = f.run(
            &g,
            AnamorphicStreaksSettings {
                length_px: 0.125,
                intensity: 4.,
                tint: [1.; 3],
                ..enabled()
            },
            true,
        );
        println!("saturated {fmt:?}: {:?}", doubled[24]);
        assert!(doubled.iter().flatten().all(|v| v.is_finite()));
        assert!(img
            .iter()
            .all(|p| p.iter().all(|v| v.is_finite() && *v > 20000.)));
    }
}

#[test]
#[ignore = "GPU timestamps, not whole-frame fps"]
fn streaks_gpu_timestamp_1440p() {
    let g = Hardware::new(true);
    let fmt = if g.d.features().contains(Features::RG11B10UFLOAT_RENDERABLE) {
        TextureFormat::Rg11b10Ufloat
    } else {
        TextureFormat::Rgba16Float
    };
    let mut f = Fixture::new(&g, (2560, 1440), fmt);
    f.upload(
        &g,
        |x, y| if (x / 29 + y / 29) % 7 == 0 { 8. } else { 0.25 },
    );
    const N: usize = 48;
    let n = 2 * N as u32;
    let set = g.d.create_query_set(&QuerySetDescriptor {
        label: None,
        ty: QueryType::Timestamp,
        count: n,
    });
    let b = g.buf(
        n as u64 * 8,
        BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC,
    );
    for len in [24., 96., 384.] {
        f.fx.prepare(
            &g.q,
            AnamorphicStreaksSettings {
                length_px: len,
                ..enabled()
            },
        );
        let mut e = g.d.create_command_encoder(&Default::default());
        for _ in 0..8 {
            f.fx.record(&mut e, 0, false, &mut Default::default());
        }
        g.q.submit([e.finish()]);
        g.d.poll(PollType::wait_indefinitely()).unwrap();
        let read = g.buf(
            n as u64 * 8,
            BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        );
        let mut e = g.d.create_command_encoder(&Default::default());
        for i in 0..N {
            let mut ts: Stamps = Default::default();
            ts[0] = Some(RenderPassTimestampWrites {
                query_set: &set,
                beginning_of_pass_write_index: Some((2 * i) as u32),
                end_of_pass_write_index: None,
            });
            ts[f.fx.levels] = Some(RenderPassTimestampWrites {
                query_set: &set,
                beginning_of_pass_write_index: None,
                end_of_pass_write_index: Some((2 * i + 1) as u32),
            });
            f.fx.record(&mut e, 0, false, &mut ts);
        }
        e.resolve_query_set(&set, 0..n, &b, 0);
        e.copy_buffer_to_buffer(&b, 0, &read, 0, Some(n as u64 * 8));
        g.q.submit([e.finish()]);
        let bytes = g.bytes(&read);
        let mut t: Vec<_> = bytes
            .chunks_exact(16)
            .map(|v| {
                let a = u64::from_le_bytes(v[..8].try_into().unwrap());
                let b = u64::from_le_bytes(v[8..].try_into().unwrap());
                (b - a) as f64 * g.q.get_timestamp_period() as f64 / 1e6
            })
            .collect();
        t.sort_by(f64::total_cmp);
        println!("streaks 2560x1440 {fmt:?} length={len} levels={} p50={:.4} p95={:.4} p99={:.4}ms, incremental textures={}B",f.fx.levels,t[N/2-1],t[45],t[47],2*640*360*8);
        assert!(t[0] > 0.);
    }
}
