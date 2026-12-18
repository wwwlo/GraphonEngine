use super::*;
use std::time::Instant;

fn params(algo: Algorithm, size: u32, seed: u64) -> Parameters {
    Parameters {
        algorithm: algo,
        size,
        seed,
        layers: 16,
        bit_depth: BitDepth::R16,
        spectrum: Spectrum {
            optimization_iterations: 256,
            ..Default::default()
        },
        ..Default::default()
    }
}
fn generated(p: &Parameters) -> Texture {
    generate(p, |_| {}, || false).unwrap()
}
fn temporal_low(t: &Texture) -> f64 {
    let n = t.layers();
    let plane = t.width() * t.width();
    let mut low = 0.;
    let mut all = 0.;
    let mut fft = vec![analysis::Complex::default(); n];
    for pix in 0..plane {
        for (frame, x) in fft.iter_mut().enumerate() {
            x.re = f64::from(t.pixels[frame * plane + pix]) / 65535.0 - 0.5;
            x.im = 0.;
        }
        analysis::fft1d(&mut fft, false);
        for (f, x) in fft.iter().enumerate() {
            let energy = x.norm2();
            all += energy;
            if f.min(n - f) as f64 / (n as f64) < 0.125 {
                low += energy
            }
        }
    }
    low / all
}
fn seams(t: &Texture) -> [f64; 3] {
    let n = t.width();
    let mut seam = [0.; 3];
    let mut inner = [0.; 3];
    let mut sc = [0usize; 3];
    let mut ic = [0usize; 3];
    for k in 0..t.layers() {
        for y in 0..n {
            for x in 0..n {
                let idx = |k, y, x| k * n * n + y * n + x;
                let a = f64::from(t.pixels[idx(k, y, x)]);
                for (axis, b, edge) in [
                    (0, idx(k, y, (x + 1) % n), x + 1 == n),
                    (1, idx(k, (y + 1) % n, x), y + 1 == n),
                    (2, idx((k + 1) % t.layers(), y, x), k + 1 == t.layers()),
                ] {
                    let d = (a - f64::from(t.pixels[b])).powi(2);
                    if edge {
                        seam[axis] += d;
                        sc[axis] += 1
                    } else {
                        inner[axis] += d;
                        ic[axis] += 1
                    }
                }
            }
        }
    }
    std::array::from_fn(|i| {
        if ic[i] == 0 {
            1.0
        } else {
            (seam[i] / sc[i] as f64) / (inner[i] / ic[i] as f64)
        }
    })
}
#[test]
fn blue_noise_quantitative_conformance() {
    for seed in [11, 37, 105] {
        let white = generated(&params(Algorithm::White, 64, seed));
        let wm = analysis::analyze(&white).metrics;
        for a in [
            Algorithm::Classic,
            Algorithm::VoidAndCluster,
            Algorithm::Optimized,
            Algorithm::Perceptual,
            Algorithm::Multiscale,
        ] {
            let t = generated(&params(a, 64, seed));
            let m = analysis::analyze(&t).metrics;
            let seam = seams(&t);
            println!(
                "seed={seed} {a:?}: low={:.5} white={:.5} anisotropy={:.5} seams={seam:?}",
                m.low_frequency_energy_ratio, wm.low_frequency_energy_ratio, m.angular_anisotropy
            );
            assert!(m.low_frequency_energy_ratio < wm.low_frequency_energy_ratio * 0.85);
            assert!(m.angular_anisotropy < 0.20);
            assert!(seam[..2].iter().all(|v| (0.55..1.55).contains(v)));
        }
        let mut p = params(Algorithm::Anisotropic, 64, seed);
        p.spectrum.isotropy = 0.;
        p.spectrum.anisotropy_strength = 1.;
        let am = analysis::analyze(&generated(&p)).metrics;
        println!(
            "directional seed={seed}: anisotropy={:.5}",
            am.angular_anisotropy
        );
        assert!(
            am.angular_anisotropy > 0.20,
            "directional power {}",
            am.angular_anisotropy
        );
        let st = generated(&params(Algorithm::Spatiotemporal, 32, seed));
        let mut white3 = st.clone();
        for (k, frame) in white3.pixels.chunks_exact_mut(32 * 32).enumerate() {
            frame.copy_from_slice(&shuffled_ranks(32 * 32, seed.wrapping_add(k as u64 * 431)))
        }
        let avg_spatial = |tex: &Texture| {
            tex.pixels
                .chunks_exact(32 * 32)
                .map(|p| {
                    let mut cfg = tex.parameters.clone();
                    cfg.algorithm = Algorithm::Optimized;
                    analysis::analyze(&Texture {
                        parameters: cfg,
                        pixels: p.to_vec(),
                    })
                    .metrics
                    .low_frequency_energy_ratio
                })
                .sum::<f64>()
                / tex.layers() as f64
        };
        let (blue_spatial, white_spatial) = (avg_spatial(&st), avg_spatial(&white3));
        assert!(blue_spatial < 0.85 * white_spatial);
        println!("STBN seed={seed}: mean slice low={blue_spatial:.6}, white={white_spatial:.6}");
        let blue = temporal_low(&st);
        let white = temporal_low(&white3);
        let seam = seams(&st);
        println!("STBN seed={seed}: temporal_low={blue:.5} white={white:.5} seams={seam:?}");
        assert!(blue < white * 0.85);
        assert!(seam.iter().all(|v| (0.70..1.30).contains(v)));
    }
}

pub(super) fn hardware() -> (wgpu::Device, wgpu::Queue) {
    let i = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(i.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
    println!("Adapter: {:?}", adapter.get_info());
    let features = adapter.features() & wgpu::Features::TEXTURE_FORMAT_16BIT_NORM;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: features,
        ..Default::default()
    }))
    .unwrap()
}

#[test]
#[ignore = "real hardware and timing acceptance"]
fn blue_noise_hardware_bench() {
    let startup = Instant::now();
    let (d, q) = hardware();
    println!(
        "hardware_adapter_and_device_ms={:.3}",
        startup.elapsed().as_secs_f64() * 1000.0
    );
    for phase in ["first job on this device", "second job on same device"] {
        let start = Instant::now();
        let (t, _) = generate_backend(
            &params(Algorithm::Optimized, 64, 11),
            Some((&d, &q)),
            |_| {},
            || false,
        )
        .unwrap();
        std::hint::black_box(analysis::analyze(&t));
        std::hint::black_box(t.quantized());
        println!(
            "startup_sample,{phase},Optimized,64,{:.3}",
            start.elapsed().as_secs_f64() * 1000.0
        );
    }
    let repeats = std::env::var("GRAPHON_BLUE_NOISE_BENCH_REPEATS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(3)
        .clamp(1, 9);
    println!("algo,side,frames,seed,run,sampling_ms,optimization_ms,projection_ms,analysis_ms,pack_ms,total_ms,backend");
    for a in [
        Algorithm::Classic,
        Algorithm::VoidAndCluster,
        Algorithm::Optimized,
        Algorithm::Perceptual,
        Algorithm::Anisotropic,
        Algorithm::Multiscale,
        Algorithm::Spatiotemporal,
    ] {
        for size in [16, 32, 64, 128, 256, 512] {
            if a == Algorithm::Spatiotemporal && size != 128 {
                continue;
            }
            let mut p = params(a, size, 11);
            p.layers = 64;
            for run in 0..repeats {
                for gpu in if run % 2 == 0 {
                    [false, true]
                } else {
                    [true, false]
                } {
                    if gpu && matches!(a, Algorithm::Classic | Algorithm::VoidAndCluster) {
                        continue;
                    }
                    let start = Instant::now();
                    let (t, timing) =
                        generate_backend(&p, gpu.then_some((&d, &q)), |_| {}, || false).unwrap();
                    assert_eq!(
                        timing.backend,
                        if gpu {
                            GenerationBackend::GpuFourier
                        } else {
                            GenerationBackend::Cpu
                        }
                    );
                    let an = Instant::now();
                    let measured = analysis::analyze(&t);
                    let ms = an.elapsed().as_secs_f64() * 1000.0;
                    assert!(measured.metrics.low_frequency_energy_ratio.is_finite());
                    let pack = Instant::now();
                    std::hint::black_box(t.quantized());
                    let pack_ms = pack.elapsed().as_secs_f64() * 1000.0;
                    println!(
                        "{a:?},{size},{},{},{run},{:.3},{:.3},{:.3},{ms:.3},{pack_ms:.3},{:.3},{}",
                        p.frame_count(),
                        p.seed,
                        timing.sampling_ms,
                        timing.optimization_ms,
                        timing.projection_ms,
                        start.elapsed().as_secs_f64() * 1000.0,
                        if gpu { "GPU FFT + CPU ranks" } else { "CPU" }
                    );
                }
            }
        }
    }
}

#[test]
#[ignore = "real WGSL FFT and normalized array sample readback"]
fn blue_noise_hardware_spectral_and_runtime() {
    let (d, q) = hardware();
    for (side, layers) in [(16usize, 1usize), (16, 8)] {
        let count = side * side * layers;
        let mut rng = Rng::new(103);
        let mut cpu: Vec<_> = (0..count)
            .map(|_| analysis::Complex {
                re: (rng.next() >> 40) as f64 / 16777216.0 - 0.5,
                im: 0.0,
            })
            .collect();
        let mut gpu = cpu.clone();
        let target: Vec<_> = (0..count)
            .map(|i| if i == 0 { 0.0 } else { (1 + i % 19) as f64 })
            .collect();
        spectral::reference_field(&mut cpu, side, layers, &target);
        let mut plan =
            gpu_fft::Projection::new(&d, &q, side, layers, &target, target.iter().sum()).unwrap();
        plan.apply(&mut gpu).unwrap();
        let max = cpu
            .iter()
            .zip(gpu)
            .map(|(a, b)| (a.re - b.re).hypot(a.im - b.im))
            .fold(0.0, f64::max);
        println!("full complex FFT projection {side}x{side}x{layers}: max abs error={max:.8}");
        assert!(max < 0.00005);
    }
    for a in [
        Algorithm::Optimized,
        Algorithm::Perceptual,
        Algorithm::Multiscale,
        Algorithm::Anisotropic,
        Algorithm::Spatiotemporal,
    ] {
        let p = params(a, 32, 163);
        let cpu = generated(&p);
        let (gpu, _) = generate_backend(&p, Some((&d, &q)), |_| {}, || false).unwrap();
        let cm = analysis::analyze(&cpu).metrics;
        let gm = analysis::analyze(&gpu).metrics;
        assert!((cm.low_frequency_energy_ratio - gm.low_frequency_energy_ratio).abs() < 0.015);
        if a == Algorithm::Spatiotemporal {
            assert!((temporal_low(&cpu) - temporal_low(&gpu)).abs() < 0.025);
        }
        for (x, y) in cpu
            .pixels
            .chunks_exact(1024)
            .zip(gpu.pixels.chunks_exact(1024))
        {
            let (mut x, mut y) = (x.to_vec(), y.to_vec());
            x.sort_unstable();
            y.sort_unstable();
            assert_eq!(x, y);
        }
    }
    scalar_roundtrip(&d, &q);
    probe_mip_tail(&d, &q);
}
fn scalar_roundtrip(d: &wgpu::Device, q: &wgpu::Queue) {
    let mut p = params(Algorithm::Spatiotemporal, 16, 19);
    p.layers = 8;
    let mut t = generated(&p);
    let plane = 16 * 16;
    for k in 0..8 {
        t.pixels[k * plane] = 10001 + k as u16;
    }
    let dir = std::env::temp_dir().join(format!(
        "graphon_scalar_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("test.ktx2");
    codec::export(&t, &path).unwrap();
    if let Some(out) = std::env::var_os("GRAPHON_BLUE_NOISE_KTX_CAPTURE") {
        std::fs::copy(&path, out).unwrap();
    }
    let asset = crate::texture_import::load_material_asset_at("test.ktx2", &path).unwrap();
    assert!(!asset.has_cpu_pixels());
    let scalar = asset.scalar.clone().unwrap();
    assert_eq!(scalar.layers, 8);
    assert_eq!(scalar.format, wgpu::TextureFormat::R16Unorm);
    assert_eq!(scalar.levels[0], t.quantized());
    let tex = scalar.upload(d, q).unwrap();
    let mut library = graphon_render::textures::TextureLibrary::default();
    let name = asset.name.clone();
    library.push_asset(asset);
    let view = graphon_render::scalar_texture::ScalarTexture::shader_view(
        d,
        q,
        &name,
        wgpu::TextureViewDimension::D2Array,
        &library,
        &Default::default(),
    )
    .unwrap();
    let module=d.create_shader_module(wgpu::ShaderModuleDescriptor{label:None,source:wgpu::ShaderSource::Wgsl("@group(0) @binding(0) var tex:texture_2d_array<f32>; @group(0) @binding(1) var<storage,read_write> result:array<u32>; @compute @workgroup_size(8) fn main(@builtin(local_invocation_index) k:u32){result[k]=u32(round(textureLoad(tex,vec2i(0),i32(k),0).r*65535.0));}".into())});
    let pipe = d.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let output = d.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 32,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipe.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: output.as_entire_binding(),
            },
        ],
    });
    let total = 8 * 16 * 256 + 32;
    let read = d.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: total,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = d.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipe);
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    enc.copy_buffer_to_buffer(&output, 0, &read, 0, 32);
    enc.copy_texture_to_buffer(
        tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &read,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 32,
                bytes_per_row: Some(256),
                rows_per_image: Some(16),
            },
        },
        wgpu::Extent3d {
            width: 16,
            height: 16,
            depth_or_array_layers: 8,
        },
    );
    q.submit([enc.finish()]);
    let sl = read.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    sl.map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
    d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    {
        let data = sl.get_mapped_range().unwrap();
        for k in 0..8 {
            let off = k * 4;
            assert_eq!(
                u32::from_le_bytes(data[off..off + 4].try_into().unwrap()),
                10001 + k as u32
            );
            for y in 0..16 {
                let off = 32 + (k * 16 + y) * 256;
                let raw = (k * 16 + y) * 32;
                assert_eq!(&data[off..off + 32], &scalar.levels[0][raw..raw + 32]);
            }
        }
    }
    read.unmap();
    std::fs::remove_file(&path).unwrap();
    let cooked = crate::texture_import::load_material_asset_at("test.ktx2", &path).unwrap();
    assert_eq!(cooked.scalar.unwrap().levels[0], t.quantized());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn scalar_ktx2_mip_layers_and_rejection() {
    use graphon_render::scalar_texture::ScalarTexture;
    let single = codec::encode_ktx2(&generated(&params(Algorithm::White, 16, 1))).unwrap();
    let mut one_layer = single.clone();
    one_layer[32..36].copy_from_slice(&1u32.to_le_bytes());
    assert!(!ScalarTexture::from_ktx2(&single).unwrap().array);
    assert!(ScalarTexture::from_ktx2(&one_layer).unwrap().array);
    let b = scalar_mips_test_bytes();
    let asset = ScalarTexture::from_ktx2(&b).unwrap();
    assert_eq!(
        (asset.width, asset.height, asset.layers, asset.array),
        (2, 2, 2, true)
    );
    assert_eq!(
        asset.levels,
        vec![vec![1, 2, 3, 4, 11, 12, 13, 14], vec![7, 9]]
    );
    let mut overlap = b.clone();
    overlap[104..112].copy_from_slice(&176u64.to_le_bytes());
    assert!(ScalarTexture::from_ktx2(&overlap).is_err());
    let mut truncated = b.clone();
    truncated.pop();
    assert!(ScalarTexture::from_ktx2(&truncated).is_err());
    let mut bad_layers = b;
    bad_layers[32..36].copy_from_slice(&3u32.to_le_bytes());
    assert!(ScalarTexture::from_ktx2(&bad_layers).is_err());
}

#[test]
fn raw_png_r16_non_square_reopens_without_quantization() {
    let dir = std::env::temp_dir().join(format!("gen_luma16_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("gray.png");
    let samples = [1u16, 10001, 10002, 10003, 23456, 65534];
    {
        let mut e = png::Encoder::new(std::fs::File::create(&path).unwrap(), 3, 2);
        e.set_depth(png::BitDepth::Sixteen);
        e.set_color(png::ColorType::Grayscale);
        e.write_header()
            .unwrap()
            .write_image_data(
                &samples
                    .iter()
                    .flat_map(|x| x.to_be_bytes())
                    .collect::<Vec<_>>(),
            )
            .unwrap();
    }
    let data = crate::texture_import::load_material_asset_at("gray.png", &path).unwrap();
    assert!(!data.has_cpu_pixels());
    let t = data.scalar.unwrap();
    assert_eq!((t.width, t.height, t.array), (3, 2, false));
    assert_eq!(
        t.levels[0],
        samples
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect::<Vec<_>>()
    );
    std::fs::remove_dir_all(dir).unwrap();
}

fn scalar_mips_test_bytes() -> Vec<u8> {
    // Two levels (index base to tail, physical data tail to base), two R8 layers.
    let single = codec::encode_scalar_ktx2(2, 2, 2, 1, &[1, 2, 3, 4, 11, 12, 13, 14]).unwrap();
    let mut b = single[..80].to_vec();
    b[56..64].fill(0);
    for (offset, value) in [
        (12, 9u32),
        (16, 1),
        (20, 2),
        (24, 2),
        (32, 2),
        (40, 2),
        (48, 128),
    ] {
        b[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    for v in [176u64, 8, 8, 172, 2, 2] {
        b.extend(v.to_le_bytes());
    }
    b.extend(&single[104..148]);
    b[128 + 20] = 1;
    b[128 + 30] = 7;
    b[128 + 40..128 + 44].copy_from_slice(&255u32.to_le_bytes());
    b.extend([7, 9, 0, 0, 1, 2, 3, 4, 11, 12, 13, 14]);
    b
}
fn probe_mip_tail(d: &wgpu::Device, q: &wgpu::Queue) {
    let scalar =
        graphon_render::scalar_texture::ScalarTexture::from_ktx2(&scalar_mips_test_bytes())
            .unwrap();
    let tex = scalar.upload(d, q).unwrap();
    let read = d.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 512,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = d.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            mip_level: 1,
            ..tex.as_image_copy()
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &read,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(1),
            },
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 2,
        },
    );
    q.submit([enc.finish()]);
    let sl = read.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    sl.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    {
        let mapped = sl.get_mapped_range().unwrap();
        assert_eq!((mapped[0], mapped[256]), (7, 9));
    }
    read.unmap();
}

#[test]
#[ignore = "GPU Fourier microbenchmark, independent of rank sampling and sorting"]
fn blue_noise_hardware_projection_bench() {
    let (d, q) = hardware();
    println!("side,layers,setup_ms,cpu_roundtrip_ms,gpu_roundtrip_ms");
    for (side, layers) in [
        (16usize, 1usize),
        (32, 1),
        (64, 1),
        (128, 1),
        (256, 1),
        (512, 1),
        (128, 64),
    ] {
        let n = side * side * layers;
        let mut rng = Rng::new(11);
        let source: Vec<_> = (0..n)
            .map(|_| analysis::Complex {
                re: (rng.next() >> 40) as f64 / 16777216.0 - 0.5,
                im: 0.0,
            })
            .collect();
        let target: Vec<_> = (0..n)
            .map(|i| if i == 0 { 0.0 } else { (1 + i % 19) as f64 })
            .collect();
        let sum = target.iter().sum();
        let start = Instant::now();
        let mut plan = gpu_fft::Projection::new(&d, &q, side, layers, &target, sum).unwrap();
        let setup = start.elapsed().as_secs_f64() * 1000.0;
        let mut scratch = vec![analysis::Complex::default(); side.max(layers)];
        let mut field = source.clone();
        let mut times = [Vec::new(), Vec::new()];
        for run in 0..4 {
            for gpu in if run % 2 == 0 {
                [false, true]
            } else {
                [true, false]
            } {
                field.copy_from_slice(&source);
                let start = Instant::now();
                if gpu {
                    plan.apply(&mut field).unwrap();
                } else {
                    spectral::reference_field_scratch(
                        &mut field,
                        side,
                        layers,
                        &target,
                        sum,
                        &mut scratch,
                    );
                }
                let ms = start.elapsed().as_secs_f64() * 1000.0;
                std::hint::black_box(&field);
                if run > 0 {
                    times[gpu as usize].push(ms);
                }
            }
        }
        for group in &mut times {
            group.sort_by(f64::total_cmp);
        }
        println!(
            "fft,{side},{layers},{setup:.3},{:.3},{:.3}",
            times[0][1], times[1][1]
        );
    }
}
