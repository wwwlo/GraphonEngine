use super::*;
use half::f16;

#[test]
fn enabled_and_bounded_controls() {
    let mut s = LocalExposureSettings::default();
    assert!(!s.enabled());
    s.strength = 1.0;
    assert!(s.enabled());
    s.highlights = 0.0;
    s.shadows = 0.0;
    assert!(!s.enabled());
    s.detail = 0.0;
    assert!(s.enabled());
    s.max_ev = f32::NAN;
    assert!(!s.enabled());
    s.max_ev = 55.0;
    s.shadows = -2.0;
    s.detail = f32::NAN;
    assert_eq!(
        s.controls(TextureFormat::Rgba16Float),
        [1.0, 0.0, 0.0, 1.0, 4.0, 65504.0, 0.0, 0.0]
    );
}

#[test]
fn validate_local_exposure_shaders() {
    for s in [ANALYSIS, RESOLVE] {
        let m = naga::front::wgsl::parse_str(s).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&m)
        .unwrap();
    }
}

struct Harness {
    d: Device,
    q: Queue,
}
impl Harness {
    fn new() -> Self {
        let inst = Instance::new(InstanceDescriptor {
            backends: Backends::VULKAN,
            ..InstanceDescriptor::new_without_display_handle()
        });
        let a = pollster::block_on(inst.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("hardware Vulkan adapter");
        let info = a.get_info();
        assert_ne!(info.device_type, DeviceType::Cpu);
        println!(
            "adapter={} backend={:?} driver={} {}",
            info.name, info.backend, info.driver, info.driver_info
        );
        let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor {
            required_features: Features::TIMESTAMP_QUERY
                | (a.features() & Features::RG11B10UFLOAT_RENDERABLE),
            ..Default::default()
        }))
        .unwrap();
        Self { d, q }
    }
    fn tex(&self, w: u32, h: u32) -> Texture {
        self.tex_as(w, h, TextureFormat::Rgba16Float)
    }
    fn tex_as(&self, w: u32, h: u32, format: TextureFormat) -> Texture {
        self.d.create_texture(&TextureDescriptor {
            label: Some("local exposure fixture"),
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
    fn put(&self, t: &Texture, f: impl Fn(u32, u32) -> [f32; 4]) {
        let mut pixels = Vec::with_capacity(t.width() as usize * t.height() as usize);
        for y in 0..t.height() {
            for x in 0..t.width() {
                pixels.push(f(x, y).map(|v| f16::from_f32(v).to_bits()));
            }
        }
        let packed = t.format() == TextureFormat::Rg11b10Ufloat;
        let words: Vec<u32> = if packed {
            pixels
                .iter()
                .map(|p| {
                    u32::from(p[0] >> 4)
                        | (u32::from(p[1] >> 4) << 11)
                        | (u32::from(p[2] >> 5) << 22)
                })
                .collect()
        } else {
            Vec::new()
        };
        self.q.write_texture(
            t.as_image_copy(),
            if packed {
                bytemuck::cast_slice(&words)
            } else {
                bytemuck::cast_slice(&pixels)
            },
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(t.width() * t.format().block_copy_size(None).unwrap()),
                rows_per_image: None,
            },
            t.size(),
        );
    }
    fn buffer(&self, size: u64, usage: BufferUsages) -> Buffer {
        self.d.create_buffer(&BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    }
    fn map(&self, b: &Buffer) -> Vec<u8> {
        let (tx, rx) = std::sync::mpsc::channel();
        b.slice(..)
            .map_async(MapMode::Read, move |r| tx.send(r).unwrap());
        self.d.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let data = b.slice(..).get_mapped_range().unwrap().to_vec();
        b.unmap();
        data
    }
    fn read(&self, t: &Texture) -> Vec<[f32; 4]> {
        let pixel = t.format().block_copy_size(None).unwrap();
        let row = (t.width() * pixel).div_ceil(COPY_BYTES_PER_ROW_ALIGNMENT)
            * COPY_BYTES_PER_ROW_ALIGNMENT;
        let stage = self.buffer(
            u64::from(row) * u64::from(t.height()),
            BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        );
        let mut enc = self.d.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            t.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &stage,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            t.size(),
        );
        self.q.submit([enc.finish()]);
        self.map(&stage)
            .chunks_exact(row as usize)
            .flat_map(|r| {
                r[..t.width() as usize * pixel as usize]
                    .chunks_exact(pixel as usize)
                    .map(|c| {
                        if pixel == 4 {
                            let word = u32::from_le_bytes(c.try_into().unwrap());
                            return [
                                ((word & 2047) << 4) as u16,
                                (((word >> 11) & 2047) << 4) as u16,
                                ((word >> 22) << 5) as u16,
                                f16::ONE.to_bits(),
                            ]
                            .map(|b| f16::from_bits(b).to_f32());
                        }
                        std::array::from_fn(|i| {
                            f16::from_bits(u16::from_le_bytes([c[2 * i], c[2 * i + 1]])).to_f32()
                        })
                    })
            })
            .collect()
    }
    fn encode_read(
        &self,
        effect: &LocalExposureGpu,
        dst: &TextureView,
        t: &Texture,
    ) -> Vec<[f32; 4]> {
        let mut enc = self.d.create_command_encoder(&Default::default());
        effect.record(&mut enc, 0, dst, None, None, None);
        self.q.submit([enc.finish()]);
        self.read(t)
    }
}

fn settings() -> LocalExposureSettings {
    LocalExposureSettings {
        strength: 1.0,
        shadows: 0.6,
        highlights: 0.6,
        detail: 1.0,
        max_ev: 4.0,
    }
}

#[test]
#[ignore = "requires hardware Vulkan readback"]
fn local_exposure_gpu_readback() {
    let g = Harness::new();
    let (w, h) = (129, 67);
    let src = g.tex(w, h);
    let dst = g.tex(w, h);
    let v = src.create_view(&Default::default());
    let out = dst.create_view(&Default::default());
    let e = LocalExposureGpu::from_views(&g.d, (w, h), [&v; 4], dst.format());
    e.update(&g.q, settings());
    let color = |k: f32| [k, k * 0.5, k * 0.25, 0.375];
    // Check uniform invariance including a black cut and HDR highlights.
    for k in [65504.0, 0.0, 0.03125, 32.0] {
        g.put(&src, |_, _| color(k));
        let values = g.encode_read(&e, &out, &dst);
        let expected = color(k).map(|c| f16::from_f32(c).to_f32());
        assert!(
            values.iter().all(|&p| p == expected),
            "constant {k}, got {:?}",
            values[0]
        );
    }

    // Seven-stop sharp edge at two sub-tile offsets (pan), twice exposure.
    // The global reference must weight partial border tiles by real area.
    for (boundary, exposure) in [(61, 1.0), (62, 1.0), (62, 4.0), (97, 0.5)] {
        let lo = 0.0625 * exposure;
        let hi = 8.0 * exposure;
        g.put(&src, |x, _| color(if x < boundary { lo } else { hi }));
        let values = g.encode_read(&e, &out, &dst);
        let mean = (boundary as f32 * lo.log2() + (w - boundary) as f32 * hi.log2()) / w as f32;
        let mut max_err = 0_f32;
        let mut max_color_err = 0_f32;
        for (i, p) in values.iter().enumerate() {
            let input = if (i as u32 % w) < boundary { lo } else { hi };
            let oracle = ((mean - input.log2()) * 0.6).clamp(-4.0, 4.0);
            let error = ((p[0] / input).log2() - oracle).abs();
            max_err = max_err.max(error);
            max_color_err = max_color_err
                .max((p[1] / p[0] - 0.5).abs())
                .max((p[2] / p[0] - 0.25).abs());
            assert_eq!(p[3], 0.375);
        }
        let input_contrast = hi / lo;
        let output_contrast = values[w as usize - 1][0] / values[0][0];
        println!("split={boundary}/{w}, exposure={exposure}, contrast={input_contrast:.1}->{output_contrast:.5}, max error incl silhouette={max_err:.6}EV chroma={max_color_err:.6}");
        assert!(output_contrast < input_contrast && output_contrast > 1.0);
        assert!(max_err < 0.003 && max_color_err < 0.001);
    }

    // Independent controls, hard EV bound and local detail retention.
    let mut s = settings();
    s.highlights = 0.0;
    s.max_ev = 0.5;
    e.update(&g.q, s);
    g.put(&src, |x, _| color(if x < 61 { 0.0625 } else { 8.0 }));
    let v = g.encode_read(&e, &out, &dst);
    assert!(((v[0][0] / 0.0625).log2() - 0.5).abs() < 0.001);
    assert_eq!(v[128], color(8.0));
    // Ramp texture inside the tile: with regional controls off, detail=0 must
    // flatten local contrast; detail=1 makes the full effect an identity.
    g.put(&src, |x, y| {
        color(1.0 + ((x * 13 + y * 17) % 19) as f32 / 64.0)
    });
    let raw = g.read(&src);
    let mut detail = settings();
    detail.shadows = 0.0;
    detail.highlights = 0.0;
    e.update(&g.q, detail);
    assert_eq!(raw, g.encode_read(&e, &out, &dst));
    detail.detail = 0.0;
    e.update(&g.q, detail);
    let smoothed = g.encode_read(&e, &out, &dst);
    let spread = |p: &[[f32; 4]]| {
        let v = p.iter().map(|p| p[0]).collect::<Vec<_>>();
        v.iter().copied().fold(f32::NEG_INFINITY, f32::max)
            - v.iter().copied().fold(f32::INFINITY, f32::min)
    };
    println!(
        "local contrast range raw={} smoothed={}",
        spread(&raw),
        spread(&smoothed)
    );
    assert!(spread(&smoothed) < spread(&raw) * 0.7);
}

#[test]
#[ignore = "requires idle hardware Vulkan timestamp queries"]
fn local_exposure_gpu_1440p_timing() {
    let g = Harness::new();
    timing(&g, TextureFormat::Rgba16Float);
    if g.d.features().contains(Features::RG11B10UFLOAT_RENDERABLE) {
        timing(&g, TextureFormat::Rg11b10Ufloat);
    }
}
fn timing(g: &Harness, format: TextureFormat) {
    const SAMPLES: u32 = 64;
    let (w, h) = (2560, 1440);
    let src = g.tex_as(w, h, format);
    let dst = g.tex_as(w, h, format);
    let v = src.create_view(&Default::default());
    let out = dst.create_view(&Default::default());
    let effect = LocalExposureGpu::from_views(&g.d, (w, h), [&v; 4], dst.format());
    g.put(&src, |x, y| {
        let k = ((x / 32 + y / 32) % 16) as i32 - 8;
        let v = 2.0f32.powi(k);
        [v, v * 0.75, v * 0.5, 1.0]
    });
    effect.update(&g.q, settings());
    let mut enc = g.d.create_command_encoder(&Default::default());
    for _ in 0..8 {
        effect.record(&mut enc, 0, &out, None, None, None);
    }
    g.q.submit([enc.finish()]);
    g.d.poll(PollType::wait_indefinitely()).unwrap();
    let qs = g.d.create_query_set(&QuerySetDescriptor {
        label: Some("local exposure time"),
        ty: QueryType::Timestamp,
        count: SAMPLES * 6,
    });
    let size = u64::from(SAMPLES) * 6 * 8;
    let resolve = g.buffer(size, BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC);
    let read = g.buffer(size, BufferUsages::COPY_DST | BufferUsages::MAP_READ);
    let mut enc = g.d.create_command_encoder(&Default::default());
    for i in 0..SAMPLES {
        let n = i * 6;
        let stamp = |at| {
            Some(ComputePassTimestampWrites {
                query_set: &qs,
                beginning_of_pass_write_index: Some(at),
                end_of_pass_write_index: Some(at + 1),
            })
        };
        effect.record(
            &mut enc,
            0,
            &out,
            stamp(n),
            stamp(n + 2),
            Some(RenderPassTimestampWrites {
                query_set: &qs,
                beginning_of_pass_write_index: Some(n + 4),
                end_of_pass_write_index: Some(n + 5),
            }),
        );
    }
    enc.resolve_query_set(&qs, 0..SAMPLES * 6, &resolve, 0);
    enc.copy_buffer_to_buffer(&resolve, 0, &read, 0, size);
    g.q.submit([enc.finish()]);
    let ticks = g
        .map(&read)
        .chunks_exact(8)
        .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
        .collect::<Vec<_>>();
    let ms = g.q.get_timestamp_period() as f64 / 1e6;
    for (tag, lo, hi) in [
        ("tiles", 0, 1),
        ("reference", 2, 3),
        ("resolve", 4, 5),
        ("total_with_barriers", 0, 5),
    ] {
        let mut t = ticks
            .chunks_exact(6)
            .map(|r| (r[hi] - r[lo]) as f64 * ms)
            .collect::<Vec<_>>();
        t.sort_by(f64::total_cmp);
        println!(
            "2560x1440 {format:?} {tag} n={} p50={:.4} p95={:.4} p99={:.4} ms",
            t.len(),
            t[31],
            t[60],
            t[63]
        );
        assert!(t[0] > 0.0);
    }
}

#[test]
#[ignore = "requires hardware Vulkan with renderable R11G11B10"]
fn local_exposure_gpu_packed_hdr() {
    let g = Harness::new();
    assert!(
        g.d.features().contains(Features::RG11B10UFLOAT_RENDERABLE),
        "required native R11G11B10 target not enabled"
    );
    let (w, h) = (97, 45);
    let src = g.tex_as(w, h, TextureFormat::Rg11b10Ufloat);
    let dst = g.tex_as(w, h, src.format());
    let sv = src.create_view(&Default::default());
    let dv = dst.create_view(&Default::default());
    let e = LocalExposureGpu::from_views(&g.d, (w, h), [&sv; 4], dst.format());
    e.update(&g.q, settings());
    for uniform in [
        [65024.0, 65024.0, 64512.0, 1.0],
        [0.0625, 0.015625, 0.03125, 1.0],
    ] {
        g.put(&src, |_, _| uniform);
        assert!(g.encode_read(&e, &dv, &dst).iter().all(|p| *p == uniform));
    }
    g.put(&src, |x, _| {
        if x < 12 {
            [60160.0, 0.0, 0.0, 1.0]
        } else {
            [64512.0, 64512.0, 64512.0, 1.0]
        }
    });
    let old = g.read(&src);
    let pixels = g.encode_read(&e, &dv, &dst);
    let p = pixels[0];
    assert!(pixels.iter().all(|px| px.iter().all(|v| v.is_finite())));
    assert!(p[0] > old[0][0] && p[0] <= 65024.0);
    assert_eq!(&p[1..], &[0.0, 0.0, 1.0]);
    assert!(pixels[w as usize - 1][0] < old[w as usize - 1][0]);
    println!("packed highlight guard: near-saturated R={} -> {} with other channels untouched, all {} output pixels finite",old[0][0],p[0],pixels.len());
}
