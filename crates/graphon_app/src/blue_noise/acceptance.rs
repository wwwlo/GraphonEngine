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
fn directional_defaults_rotate_and_preserve_explicit_settings() {
    for seed in [11, 37, 105] {
        let mut p = params(Algorithm::Anisotropic, 64, seed);
        let horizontal = generated(&p);
        let measured = analysis::analyze(&horizontal).metrics.angular_anisotropy;
        assert!(measured > 0.20, "{measured}");
        let axis = |t: &Texture| {
            let n = t.width();
            let mut field: Vec<_> = t
                .pixels
                .iter()
                .map(|&v| analysis::Complex {
                    re: v as f64,
                    im: 0.0,
                })
                .collect();
            analysis::fft2d(&mut field, n, false);
            field
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    let x = (i % n).min(n - i % n);
                    let y = (i / n).min(n - i / n);
                    f.norm2() * (x as f64 - y as f64)
                })
                .sum::<f64>()
        };
        p.spectrum.anisotropy_direction = 90.;
        assert!(axis(&horizontal) > 0. && axis(&generated(&p)) < 0.);
        p.spectrum.anisotropy_strength = 0.25;
        assert!(analysis::analyze(&generated(&p)).metrics.angular_anisotropy < measured);
        p.algorithm = Algorithm::Optimized;
        p.spectrum.anisotropy_strength = 0.;
        assert_ne!(horizontal.pixels, generated(&p).pixels);
    }
}

#[test]
fn perceptual_display_geometry_and_luminance_change_solution_and_score() {
    let p = params(Algorithm::Perceptual, 32, 37);
    let base = generated(&p);
    let score = |texture: &Texture| analysis::analyze(texture).metrics.perceptual_error_score;
    for change in [
        |v: &mut Viewing| v.display_width *= 2,
        |v: &mut Viewing| v.display_height *= 2,
        |v: &mut Viewing| v.luminance_cd_m2 = 30.,
        |v: &mut Viewing| v.ppi = 160.,
        |v: &mut Viewing| v.distance_cm = 100.,
    ] {
        let mut same_samples = base.clone();
        change(&mut same_samples.parameters.viewing);
        let updated = generated(&same_samples.parameters);
        assert_ne!(base.pixels, updated.pixels);
        assert_ne!(score(&base), score(&same_samples));
        assert_eq!(updated.pixels, generated(&updated.parameters).pixels);
    }
}

#[test]
fn legacy_recipe_preserves_v1_generation() {
    let mut p: Parameters = serde_yaml_ng::from_str("algorithm: anisotropic\nsize: 16").unwrap();
    assert_eq!(p.generation_version, 1);
    let original = generated(&p);
    p.algorithm = Algorithm::Optimized;
    assert_eq!(original.pixels, generated(&p).pixels);
    p.algorithm = Algorithm::Perceptual;
    let previous = generated(&p);
    p.viewing.display_width *= 2;
    p.viewing.luminance_cd_m2 = 25.;
    assert_eq!(previous.pixels, generated(&p).pixels);
    p.generation_version = GENERATOR_VERSION;
    let yaml = serde_yaml_ng::to_string(&p).unwrap();
    assert_eq!(p, serde_yaml_ng::from_str(&yaml).unwrap());
    assert_ne!(previous.pixels, generated(&p).pixels);
    p.generation_version += 1;
    assert!(p.validate().is_err());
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
        let mut white_slices = analysis::SliceAnalyzer::new(&white3, true);
        let mut blue_slices = analysis::SliceAnalyzer::new(&st, true);
        let mut worst_sampled_ratio = 0.0f64;
        let mut worst_expected_ratio = 0.0f64;
        let mut mean_blue = 0.0f64;
        let mut mean_white = 0.0f64;
        let expected_white = white_low_frequency_ratio(st.width());
        for layer in 0..st.layers() {
            let blue = blue_slices.slice(layer).metrics;
            let white = white_slices.slice(layer).metrics;
            let ratio = blue.low_frequency_energy_ratio / expected_white;
            worst_sampled_ratio = worst_sampled_ratio
                .max(blue.low_frequency_energy_ratio / white.low_frequency_energy_ratio);
            worst_expected_ratio = worst_expected_ratio.max(ratio);
            mean_blue += blue.low_frequency_energy_ratio;
            mean_white += white.low_frequency_energy_ratio;
            // Each independently shuffled white realization fluctuates; the
            // uniform rank-permutation ensemble has a known exact AC expectation.
            assert!(
                ratio < 0.50,
                "STBN seed={seed} layer={layer}: low/expected_white={ratio}"
            );
            assert!(
                blue.angular_anisotropy < 0.20,
                "STBN seed={seed} layer={layer}"
            );
        }
        // Retain original cross-stack mean comparison with the shipped White.
        assert!(mean_blue < 0.85 * mean_white);
        println!("STBN seed={seed}: worst individual low/expected_white={worst_expected_ratio:.6}, low/sampled_white={worst_sampled_ratio:.6}, expected_white={expected_white:.6}");
        let blue = temporal_low(&st);
        let white = temporal_low(&white3);
        let seam = seams(&st);
        let measured = analysis::analyze(&st).temporal.unwrap();
        assert!((measured.low_energy - blue).abs() < 1e-8);
        assert!((measured.seam_ratio.unwrap() - seam[2]).abs() < 1e-8);
        println!("STBN seed={seed}: temporal_low={blue:.5} white={white:.5} seams={seam:?}");
        assert!(blue < white * 0.85);
        assert!(seam.iter().all(|v| (0.70..1.30).contains(v)));
    }
}

/// For an exchangeable random permutation of fixed ranks, Parseval fixes
/// total AC power while every non-DC bin has equal expected power. No need to
/// rely on a lucky/unlucky random reference for a strict per-layer test.
fn white_low_frequency_ratio(n: usize) -> f64 {
    let inside = (0..n * n)
        .filter(|&i| {
            let x = i % n;
            let y = i / n;
            let r2 = x.min(n - x).pow(2) + y.min(n - y).pow(2);
            r2 > 0 && r2 * 100 < n * n
        })
        .count();
    inside as f64 / (n * n - 1) as f64
}

#[test]
fn white_reference_counts_only_non_dc_modes_in_the_low_band() {
    // At N=32 the integer disk r^2<10.24 has 36 non-DC sites;
    // at N=64, r^2<40.96 has 128. Axis/diagonal Nyquist modes are
    // outside both disks but remain in the full AC denominator.
    assert_eq!(white_low_frequency_ratio(32), 36.0 / 1023.0);
    assert_eq!(white_low_frequency_ratio(64), 128.0 / 4095.0);
}

/// Check thresholded coverage as used by alpha dithering; grayscale power
/// alone can hide a poor distribution of ranks at a particular coverage.
fn check_exported_spectrum(texture: &Texture) {
    let n = texture.width();
    let white_low = white_low_frequency_ratio(n);
    let ranks: Vec<u16> = (0..n * n)
        .map(|i| {
            let rank = (i as u64 * 65535 / (n * n - 1) as u64) as u32;
            match texture.parameters.bit_depth {
                BitDepth::R8 => (((rank * 255 + 32767) / 65535) * 257) as u16,
                BitDepth::R16 => rank as u16,
            }
        })
        .collect();
    let mut worst = 0.0f64;
    let mut worst_mask = 0.0f64;
    let mut analyzer = analysis::SliceAnalyzer::new(texture, texture.layers() > 1);
    for layer in 0..texture.layers() {
        let mut actual = texture.pixels[layer * n * n..(layer + 1) * n * n].to_vec();
        actual.sort_unstable();
        assert_eq!(actual, ranks, "rank histogram changed in layer {layer}");
        let metrics = analyzer.slice(layer).metrics;
        let low = metrics.low_frequency_energy_ratio / white_low;
        worst = worst.max(low);
        assert!(low < 0.85, "layer={layer} low/white={low}");
        if texture.parameters.algorithm == Algorithm::Anisotropic {
            assert!(metrics.angular_anisotropy > 0.2);
        } else {
            assert!(metrics.angular_anisotropy < 0.2, "layer={layer}");
        }
        for cut in [16384, 32768, 49152] {
            let mask = Texture {
                parameters: Parameters {
                    algorithm: Algorithm::Optimized,
                    size: n as u32,
                    ..Default::default()
                },
                pixels: texture.pixels[layer * n * n..(layer + 1) * n * n]
                    .iter()
                    .map(|&v| if v < cut { u16::MAX } else { 0 })
                    .collect(),
            };
            let ratio = analysis::analyze(&mask).metrics.low_frequency_energy_ratio / white_low;
            worst_mask = worst_mask.max(ratio);
            assert!(
                ratio < 0.90,
                "layer={layer} threshold={cut} low/white={ratio}"
            );
        }
    }
    let edges = seams(texture);
    assert!(
        edges[..2].iter().all(|v| (0.55..1.55).contains(v)),
        "seams={edges:?}"
    );
    if texture.layers() > 1 {
        assert!((0.7..1.3).contains(&edges[2]), "temporal seam={}", edges[2]);
        // Global centering keeps bias at DC; folded temporal low band includes
        // k=0 and all signed bins strictly below T/8.
        let white_temporal = (1 + 2 * (texture.layers() / 8 - 1)) as f64 / texture.layers() as f64;
        assert!(temporal_low(texture) < 0.85 * white_temporal);
    }
    println!("{:?} {:?} {}x{}x{} worst LF/white={worst:.4} binary LF/white={worst_mask:.4} seams={edges:?}",
        texture.parameters.algorithm, texture.parameters.bit_depth, n, n, texture.layers());
}

#[test]
fn r8_rank_thresholds_survive_export() {
    for a in [
        Algorithm::Classic,
        Algorithm::Optimized,
        Algorithm::Spatiotemporal,
    ] {
        let p = Parameters {
            bit_depth: BitDepth::R8,
            ..params(a, 64, 37)
        };
        let t = generated(&p);
        let reopened = codec::decode_ktx2(&codec::encode_ktx2(&t).unwrap()).unwrap();
        assert_eq!(reopened.pixels, t.pixels);
        check_exported_spectrum(&Texture {
            parameters: t.parameters,
            pixels: reopened.pixels,
        });
    }
}

#[test]
fn measured_peak_tracks_peak_frequency_across_seeds() {
    for seed in [11, 37, 105] {
        let measure = |peak| {
            let mut p = params(Algorithm::Optimized, 64, seed);
            p.spectrum.peak_frequency = peak;
            p.spectrum.spectral_bandwidth = 0.045;
            analysis::analyze(&generated(&p)).metrics.spectral_peak
        };
        let (lo, hi) = (measure(0.20), measure(0.43));
        println!("seed={seed} measured peaks {lo:.5} -> {hi:.5}");
        assert!(hi - lo > 0.12 && (lo - 0.20).abs() < 0.09 && (hi - 0.43).abs() < 0.09);
    }
}
#[test]
#[ignore = "writes the full production acceptance set to GRAPHON_BLUE_NOISE_FIXTURES"]
fn blue_noise_production_artifact_set() {
    use std::{fmt::Write as _, fs, path::PathBuf};
    let out = PathBuf::from(
        std::env::var_os("GRAPHON_BLUE_NOISE_FIXTURES").expect("choose fixture output directory"),
    );
    fs::create_dir_all(&out).unwrap();
    let mut report=String::from("case,algorithm,size,layers,depth,format,seed,low_energy,spectral_peak,flatness,anisotropy,histogram_uniformity,spatial_corr,temporal_corr,perceptual_error,seam_x,seam_y,temporal_low,sampling_ms,optimization_ms,fft_metrics_ms,export_ms,import_ms,bytes\n");
    for (name, algo, n, depth, ext) in [
        ("classic16", Algorithm::Classic, 16, BitDepth::R8, "png"),
        (
            "void32",
            Algorithm::VoidAndCluster,
            32,
            BitDepth::R16,
            "png",
        ),
        (
            "optimized64",
            Algorithm::Optimized,
            64,
            BitDepth::R8,
            "ktx2",
        ),
        (
            "perceptual128",
            Algorithm::Perceptual,
            128,
            BitDepth::R16,
            "ktx2",
        ),
        (
            "directional256",
            Algorithm::Anisotropic,
            256,
            BitDepth::R8,
            "png",
        ),
        (
            "optimized512",
            Algorithm::Optimized,
            512,
            BitDepth::R8,
            "png",
        ),
        (
            "stbn128x64",
            Algorithm::Spatiotemporal,
            128,
            BitDepth::R16,
            "ktx2",
        ),
        (
            "multiscale64",
            Algorithm::Multiscale,
            64,
            BitDepth::R8,
            "png",
        ),
        ("white64", Algorithm::White, 64, BitDepth::R8, "png"),
        (
            "ign64",
            Algorithm::InterleavedGradient,
            64,
            BitDepth::R8,
            "png",
        ),
    ] {
        let mut p = params(algo, n, 37);
        p.layers = 64;
        p.bit_depth = depth;
        if algo == Algorithm::Anisotropic {
            p.profile = Profile::Anisotropic;
            p.spectrum = Spectrum::preset(p.profile);
        }
        let (t, g) = generate_timed(&p, |_| {}, || false).unwrap();
        let start = Instant::now();
        let m = analysis::analyze(&t).metrics;
        let fft = start.elapsed().as_secs_f64() * 1000.0;
        let s = seams(&t);
        let path = out.join(format!("{name}.{ext}"));
        let start = Instant::now();
        codec::export(&t, &path).unwrap();
        let export = start.elapsed().as_secs_f64() * 1000.0;
        let start = Instant::now();
        let decoded = codec::import(&path).unwrap();
        let import = start.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(decoded.parameters.bit_depth, depth);
        assert_eq!(
            (decoded.width(), decoded.layers()),
            (n as usize, p.frame_count())
        );
        assert!(decoded.pixels == t.pixels, "pixel mismatch for {name}");
        let mut persisted: Parameters =
            serde_yaml_ng::from_str(&serde_yaml_ng::to_string(&p).unwrap()).unwrap();
        if n <= 64 {
            assert!(
                generated(&persisted).pixels == t.pixels,
                "determinism: {name}"
            );
            persisted.seed += 1;
            assert!(
                generated(&persisted).pixels != t.pixels,
                "seed sensitivity: {name}"
            );
        }
        let temporal = if t.layers() > 1 {
            format!("{:.6}", temporal_low(&t))
        } else {
            String::new()
        };
        writeln!(&mut report,"{name},{algo:?},{n},{},{depth:?},{ext},{},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{temporal},{:.3},{:.3},{fft:.3},{export:.3},{import:.3},{}",t.layers(),p.seed,m.low_frequency_energy_ratio,m.spectral_peak,m.spectral_flatness,m.angular_anisotropy,m.histogram_uniformity,m.spatial_autocorrelation,m.temporal_correlation,m.perceptual_error_score,s[0],s[1],g.sampling_ms,g.optimization_ms,fs::metadata(path).unwrap().len()).unwrap();
        println!("wrote and reimported {name} ({} layers)", t.layers());
    }
    fs::write(out.join("fixture-metrics.csv"), report).unwrap();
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
        required_limits: graphon_gfx::desktop_limits(&adapter),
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
    // Validate the quantized, serialized samples, not the pre-export f64 projection.
    for a in [
        Algorithm::Optimized,
        Algorithm::Perceptual,
        Algorithm::Anisotropic,
        Algorithm::Multiscale,
        Algorithm::Spatiotemporal,
    ] {
        for bit_depth in [BitDepth::R8, BitDepth::R16] {
            let p = Parameters {
                bit_depth,
                ..params(a, 64, 37)
            };
            let (source, timing) = generate_backend(&p, Some((&d, &q)), |_| {}, || false).unwrap();
            assert_eq!(timing.backend, GenerationBackend::GpuFourier);
            let exported = codec::decode_ktx2(&codec::encode_ktx2(&source).unwrap()).unwrap();
            assert_eq!(source.pixels, exported.pixels);
            check_exported_spectrum(&Texture {
                parameters: source.parameters,
                pixels: exported.pixels,
            });
        }
    }
    scalar_roundtrip(&d, &q);
    probe_mip_tail(&d, &q);
}
/// Matched A/B for the editor's complete spatial analysis, including creation
/// of each plan. Same existing exported pixels, no generation, I/O or temporal
/// FFT in the timed region. The standalone path deliberately creates a plan
/// per slice to separate the benefit of cross-slice reuse from generation time.
#[test]
#[ignore = "timing benchmark for all STBN editor preview slices"]
fn blue_noise_editor_slice_analysis_bench() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/blue_noise_acceptance/stbn128x64.ktx2");
    let tex = codec::import(&path).unwrap();
    let mut measurements = [Vec::new(), Vec::new()];
    let run = |reuse: bool| {
        let start = Instant::now();
        let all: Vec<_> = if reuse {
            let mut analyzer = analysis::SliceAnalyzer::new(&tex, true);
            (0..tex.layers()).map(|i| analyzer.slice(i)).collect()
        } else {
            (0..tex.layers())
                .map(|i| analysis::analyze_slice(&tex, i))
                .collect()
        };
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        (all, ms)
    };
    for pass in 0..6 {
        let modes = if pass % 2 == 0 {
            [false, true]
        } else {
            [true, false]
        };
        let (a, t0) = run(modes[0]);
        let (b, t1) = run(modes[1]);
        for (x, y) in a.iter().zip(&b) {
            assert_eq!(x.fft, y.fft);
            assert_eq!(x.radial, y.radial);
            assert_eq!(x.target_radial, y.target_radial);
            assert_eq!(x.metrics.spectral_peak, y.metrics.spectral_peak);
            assert_eq!(
                x.metrics.perceptual_error_score,
                y.metrics.perceptual_error_score
            );
        }
        if pass > 0 {
            measurements[modes[0] as usize].push(t0);
            measurements[modes[1] as usize].push(t1);
            println!(
                "spatial_analysis,128,64,{pass},{},{t0:.3},{},{t1:.3}",
                modes[0], modes[1]
            );
        }
    }
    for values in &mut measurements {
        values.sort_by(f64::total_cmp);
    }
    println!(
        "spatial_analysis_median,128,64,standalone={:.3},reused={:.3}",
        measurements[0][2], measurements[1][2]
    );
}

/// Run the shipped free compute graph through the real frame scheduler, not a bespoke WGSL probe.
#[test]
#[ignore = "real hardware, full frame renderer"]
fn blue_noise_render_graph_samples_8_array_slices() {
    use graphon_render::snapshot::FreeGraphSnapshot;
    let (d, q) = hardware();
    let mut p = params(Algorithm::Spatiotemporal, 16, 37);
    // The distributed KTX2 is a legacy recipe, not a v2 regeneration.
    p.generation_version = 1;
    p.layers = 8;
    let t = generated(&p);
    let rel = "textures/blue_noise_stbn.ktx2";
    let tmp = std::env::temp_dir().join(format!("graphon_bn_stack_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let path = tmp.join("probe.ktx2");
    codec::export(&t, &path).unwrap();
    let asset = crate::texture_import::load_material_asset_at(rel, &path).unwrap();
    let graph: graphon_render::shader_graph::ShaderGraph = serde_yaml_ng::from_str(include_str!(
        "../../../../assets/shader_graphs/examples/blue_noise_stbn.gsg"
    ))
    .unwrap();
    assert_eq!(graph.resources[0].texture, rel);
    let source = graphon_render::shader_graph_universal::free_source(&graph, &[]).unwrap();
    assert!(source.contains("textureLoad") && source.contains("texture_2d_array"));
    let mut snapshot = crate::world::World::new().extract(1.0, 50.0, 0.1, 80.0);
    std::sync::Arc::make_mut(&mut snapshot.textures_data).push_asset(asset);
    snapshot.free_compute = vec![FreeGraphSnapshot { graph, fns: vec![] }];
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let target = d.create_texture(&wgpu::TextureDescriptor {
        label: Some("blue noise render graph target"),
        size: wgpu::Extent3d {
            width: 64,
            height: 64,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let mut renderer = graphon_render::Renderer::new(&d, format, (64, 64), 1.0);
    let frame = renderer.render(
        &d,
        &q,
        &snapshot,
        &target.create_view(&Default::default()),
        (64, 64),
        false,
    );
    q.submit([frame]);
    let (out, fmt, size) = renderer.readback_source("ssao").unwrap();
    assert_eq!((fmt, size), (wgpu::TextureFormat::Rgba8Unorm, (64, 64)));
    let read = d.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: 64 * 256,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = d.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        out.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &read,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256),
                rows_per_image: Some(64),
            },
        },
        out.size(),
    );
    q.submit([enc.finish()]);
    let slice = read.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
    d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    {
        let bytes = slice.get_mapped_range().unwrap();
        for y in 0..64 {
            for x in 0..64 {
                let layer = (x / 16 + 4 * (y / 16)) % 8;
                let code = t.pixels[layer * 256 + (y % 16) * 16 + x % 16] as u32;
                let expected = ((code * 255 + 32767) / 65535) as i32;
                let actual = i32::from(bytes[256 * y + 4 * x]);
                assert!(
                    (actual - expected).abs() <= 1,
                    "RG output x={x} y={y} layer={layer}: {actual} vs {expected}"
                );
            }
        }
    }
    read.unmap();
    std::fs::remove_dir_all(&tmp).unwrap();
    let example = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets")
        .join(rel);
    assert_eq!(
        crate::asset_ids::blue_noise_parameters_of(&example),
        Some(p)
    );
    assert_eq!(codec::import(&example).unwrap().pixels, t.pixels);
}
/// Isolate download from shader execution: finish the upload, then time padded texture
/// copy + queue submit + map/poll + host memcpy. This is wall time, not a GPU timestamp.
#[test]
#[ignore = "real hardware transfer measurements for exported textures"]
fn blue_noise_isolated_readback() {
    use graphon_render::scalar_texture::ScalarTexture;
    use std::{fmt::Write as _, fs, path::PathBuf};
    let (d, q) = hardware();
    let dir =
        PathBuf::from(std::env::var_os("GRAPHON_BLUE_NOISE_FIXTURES").expect("fixture directory"));
    let mut report =
        String::from("fixture,width,layers,payload_bytes,repeat,copy_submit_map_host_ms\n");
    for name in [
        "classic16.png",
        "void32.png",
        "optimized64.ktx2",
        "perceptual128.ktx2",
        "directional256.png",
        "optimized512.png",
        "stbn128x64.ktx2",
    ] {
        let t = codec::import(&dir.join(name)).unwrap();
        let data = ScalarTexture::from_ktx2(&codec::encode_ktx2(&t).unwrap()).unwrap();
        let tex = data.upload(&d, &q).unwrap();
        q.submit([]);
        d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let pitch = t.width() * t.parameters.bit_depth.bytes();
        let aligned = pitch.div_ceil(256) * 256;
        let size = aligned * t.width() * t.layers();
        let read = d.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: size as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut host = vec![0; t.byte_len()];
        let original = t.quantized();
        for run in 0..3 {
            let start = Instant::now();
            let mut enc = d.create_command_encoder(&Default::default());
            enc.copy_texture_to_buffer(
                tex.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &read,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(aligned as u32),
                        rows_per_image: Some(t.width() as u32),
                    },
                },
                tex.size(),
            );
            q.submit([enc.finish()]);
            let sl = read.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            sl.map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
            d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            rx.recv().unwrap().unwrap();
            {
                let m = sl.get_mapped_range().unwrap();
                for (row, dst) in m.chunks_exact(aligned).zip(host.chunks_exact_mut(pitch)) {
                    dst.copy_from_slice(&row[..pitch]);
                }
            }
            read.unmap();
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            assert!(host == original, "readback mismatch: {name}");
            writeln!(
                &mut report,
                "{name},{},{},{},{run},{elapsed:.4}",
                t.width(),
                t.layers(),
                t.byte_len()
            )
            .unwrap();
        }
    }
    fs::write(dir.join("readback.csv"), report).unwrap();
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
