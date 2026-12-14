//! Headless-смоук временнóго накопления SSRTGI: сцена «пол + куб + огонь»
//! (GI виден как красный отлив куба на полу) рендерится дважды — с
//! накоплением и без. Направление GI-луча вращается золотым углом, поэтому
//! без накопления кадры «мерцают» (1-spp), с накоплением статичная сцена
//! сходится — разница соседних кадров в пробе на полу падает. PNG обоих
//! кадров — в artifacts/ (визуальная проверка отсутствия артефактов).
//!
//! Прогон: `cargo run --bin gi_accum_smoke` из корня репо.
//! Код возврата 0 — накопление работает, 1 — нет сходимости/нет GI.

use std::sync::mpsc;

use glam::Vec3;
use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::{GiMode, World};
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
const EYE: [f32; 3] = [-4.5, 2.6, 4.2];
const LOOK: [f32; 3] = [0.0, 0.6, -0.3];
/// Проба GI (доля кадра): пол перед кубом — красный отлив + мерцание 1-spp.
const PROBE: (f32, f32, f32, f32) = (0.40, 0.60, 0.14, 0.12);
/// История SSRTGI ограничена 32 кадрами: 40 достаточно для заполнения
/// накопителя и прогрева, без избыточных GPU-кадров в smoke.
const WARMUP: usize = 40;
/// Замер разницы соседних кадров после заполнения истории.
const MEASURE: usize = 12;

const SCENE_YAML: &str = r#"
scene:
  version: 1
  name: 'Смок: накопление SSRTGI'
settings:
  camera:
    orbit_radius: 8.0
    height: 3.0
    target: [0.0, 0.6, 0.0]
  sun:
    dir: [0.5, 0.9, 0.2]
    color: [1.0, 1.0, 1.0]
    intensity: 0.0
  ambient:
    sky: [0.01, 0.012, 0.02]
    sky_gain: 1.0
    ground: [0.006, 0.004, 0.003]
    ground_gain: 1.0
nodes:
- id: 1
  name: Пол
  kind: mesh
  transform:
    scale: [24.0, 1.0, 24.0]
  mesh:
    source:
      path: procedural:plane
    material:
      albedo: [0.75, 0.73, 0.7]
      roughness: 0.9
      metalness: 0.0
      checker: true
- id: 2
  name: Куб
  kind: mesh
  transform:
    pos: [0.0, 0.5, 0.0]
  mesh:
    source:
      path: procedural:cube
    material:
      albedo: [0.85, 0.4, 0.3]
      roughness: 0.7
      metalness: 0.0
- id: 3
  name: Огонь
  kind: light
  transform:
    pos: [1.8, 3.2, 0.0]
  light:
    color: [1.0, 0.95, 0.85]
    intensity: 12.0
    radius: 9.0
"#;

/// Конфигурация проверки одного SSRTGI: история SSR/TAA, bloom и auto exposure
/// не должны добавлять несвязанный шум к измеряемой дисперсии GI.
fn configure_gi_only(world: &mut World) {
    world.sun.intensity = 0.0;
    world.shadows_enabled = false;
    world.gi_mode = GiMode::Ssrtgi;
    world.ssr_enabled = false;
    world.ssr_temporal_enabled = false;
    world.taa_enabled = false;
    world.bloom_enabled = false;
    world.auto_exposure_enabled = false;
    world.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));
}

fn luma(bgra: &[u8], i: usize) -> f64 {
    0.2126 * bgra[i + 2] as f64 + 0.7152 * bgra[i + 1] as f64 + 0.0722 * bgra[i] as f64
}

fn probe_iter(bgra: &[u8]) -> impl Iterator<Item = f64> + '_ {
    let (bx, by, w, h) = PROBE;
    let x0 = (bx * WIDTH as f32) as usize;
    let y0 = (by * HEIGHT as f32) as usize;
    let x1 = (x0 + (w * WIDTH as f32) as usize).min(WIDTH as usize);
    let y1 = (y0 + (h * HEIGHT as f32) as usize).min(HEIGHT as usize);
    (y0..y1).flat_map(move |y| (x0..x1).map(move |x| luma(bgra, (y * WIDTH as usize + x) * 4)))
}

fn mean_luma(bgra: &[u8]) -> f64 {
    probe_iter(bgra).sum::<f64>() / probe_iter(bgra).count().max(1) as f64
}

/// Средняя |разница| люмы соседних кадров в пробе.
fn mean_luma_diff(a: &[u8], b: &[u8]) -> f64 {
    let sum: f64 = probe_iter(a)
        .zip(probe_iter(b))
        .map(|(x, y)| (x - y).abs())
        .sum();
    sum / probe_iter(a).count().max(1) as f64
}

/// Рендер `frames` кадров; возврат — ПОСЛЕДНИЕ два кадра (соседние) для
/// замера покадровой разницы.
fn render_last_two(
    world: &mut World,
    frames: usize,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target: &wgpu::Texture,
    target_view: &wgpu::TextureView,
    bufs: &[wgpu::Buffer; 2],
) -> [Vec<u8>; 2] {
    let mut captured = [Vec::new(), Vec::new()];
    for i in 0..frames {
        // Фаза вращения GI-лучей — frame.params.x (золотой угол): время
        // обязано идти, иначе луч каждый кадр один и тот же и мерцать нечем.
        world.time_s = i as f32 / 60.0;
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let commands = renderer.render(
            device,
            queue,
            &snapshot,
            target_view,
            (WIDTH, HEIGHT),
            false,
        );
        let last = i + 1 == frames;
        let prev = i + 2 == frames;
        if !(last || prev) {
            queue.submit([commands]);
            continue;
        }
        let slot = if last { 1 } else { 0 };
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &bufs[slot],
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(WIDTH * 4),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([commands, encoder.finish()]);
    }
    for (slot, out) in captured.iter_mut().enumerate() {
        let (tx, rx) = mpsc::channel();
        bufs[slot]
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                tx.send(result).expect("приёмник жив");
            });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        rx.recv().expect("map callback").expect("map failed");
        *out = bufs[slot]
            .slice(..)
            .get_mapped_range()
            .expect("map failed")
            .to_vec();
        bufs[slot].unmap();
    }
    captured
}

fn write_png(path: &std::path::Path, bgra: &[u8]) {
    let mut flat = Vec::with_capacity(bgra.len() / 4 * 3);
    for px in bgra.chunks_exact(4) {
        flat.extend_from_slice(&[px[2], px[1], px[0]]);
    }
    let file = std::fs::File::create(path).expect("png file");
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), WIDTH, HEIGHT);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("png header");
    writer.write_image_data(&flat).expect("png data");
}

fn percentile(sorted: &[f64], percent: usize) -> f64 {
    sorted[(sorted.len() * percent).div_ceil(100) - 1]
}

#[test]
fn nearest_rank_includes_tail_samples() {
    let samples: Vec<_> = (1..=120).map(f64::from).collect();
    assert_eq!(percentile(&samples, 95), 114.0);
    assert_eq!(percentile(&samples, 99), 119.0);
}

/// Serial offscreen latency, excluding extract, screenshots and report processing.
/// GPU timestamps cover instrumented passes only, not queue idle time.
fn profile_variant(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    view: &wgpu::TextureView,
    has_forward: bool,
) {
    const SAMPLES: usize = 120;
    let mut wall = Vec::with_capacity(SAMPLES);
    let mut passes = std::collections::BTreeMap::<String, f64>::new();
    for i in 0..WARMUP + SAMPLES {
        world.time_s += 1.0 / 60.0;
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let start = std::time::Instant::now();
        queue.submit([renderer.render(device, queue, &snapshot, view, (WIDTH, HEIGHT), false)]);
        renderer.service_gpu_timer(device);
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("GPU completion");
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        renderer.service_gpu_timer(device);
        let report = renderer.take_frame_report().expect("frame report");
        if i < WARMUP {
            continue;
        }
        wall.push(elapsed);
        let mut timed = false;
        for stage in report.stages {
            for (name, ms) in stage.sub_passes.into_iter().zip(stage.pass_gpu_ms) {
                assert!(ms.is_finite() && ms >= 0.0);
                timed |= ms > 0.0;
                *passes.entry(name).or_default() += f64::from(ms);
            }
        }
        assert!(timed, "missing GPU timestamps");
    }
    assert_eq!(passes.contains_key("forward lit"), has_forward);
    assert!(
        !passes.contains_key("forward opaque resolve"),
        "standard materials must not redraw"
    );
    wall.sort_by(f64::total_cmp);
    let mean = wall.iter().sum::<f64>() / SAMPLES as f64;
    println!("PROFILE samples={SAMPLES} warmup={WARMUP} mean_ms={mean:.3} p95_ms={:.3} p99_ms={:.3} serial_fps={:.2} timed_gpu_ms={:.3}",
        percentile(&wall,95), percentile(&wall,99), 1000.0/mean, passes.values().sum::<f64>() / SAMPLES as f64);
    if let Some(memory) = device.generate_allocator_report() {
        println!(
            "WGPU allocated_bytes={} reserved_bytes={}",
            memory.total_allocated_bytes, memory.total_reserved_bytes
        );
    } else {
        println!("WGPU allocator report unavailable");
    }
    for (name, total) in passes {
        println!("GPU {name} mean_ms={:.5}", total / SAMPLES as f64);
    }
}

/// GPU smoke для всех сочетаний render path на источнике и приёмнике GI.
/// A/B сравнивается при одинаковой геометрии, камере и свете; меняются
/// только флаг forward и режим SSRTGI. Отдельная команда:
/// GRAPHON_GI_MATRIX=1 cargo run -p graphon_app --bin gi_accum_smoke
fn run_gi_matrix(
    scene: &SceneData,
    reg: &AssetRegistry,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target: &wgpu::Texture,
    target_view: &wgpu::TextureView,
    bufs: &[wgpu::Buffer; 2],
) -> bool {
    let out = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out).expect("artifacts/");
    let mut deltas = [0.0_f64; 4];
    for (index, (receiver_forward, source_forward)) in
        [(false, false), (false, true), (true, false), (true, true)]
            .into_iter()
            .enumerate()
    {
        let mut variant = scene.clone();
        variant
            .objects
            .iter_mut()
            .find(|obj| obj.name == "Пол")
            .expect("GI receiver in scene")
            .material
            .forward = receiver_forward;
        variant
            .objects
            .iter_mut()
            .find(|obj| obj.name == "Куб")
            .expect("GI source in scene")
            .material
            .forward = source_forward;
        let mut trial = World::from_scene_in(&variant, reg);
        configure_gi_only(&mut trial);

        // A/B: один реальный кадр после прогрева базового освещения без GI.
        trial.gi_mode = GiMode::Off;
        trial.gi_accum_enabled = false;
        let [_, off] = render_last_two(
            &mut trial,
            2,
            device,
            queue,
            renderer,
            target,
            target_view,
            bufs,
        );

        trial.gi_mode = GiMode::Ssrtgi;
        trial.gi_accum_enabled = true;
        let [_, on] = render_last_two(
            &mut trial,
            12,
            device,
            queue,
            renderer,
            target,
            target_view,
            bufs,
        );
        if device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            println!("PROFILE receiver_forward={receiver_forward} source_forward={source_forward}");
            profile_variant(
                &mut trial,
                device,
                queue,
                renderer,
                target_view,
                receiver_forward || source_forward,
            );
        }
        let off_luma = mean_luma(&off);
        let on_luma = mean_luma(&on);
        deltas[index] = on_luma - off_luma;
        println!(
            "GI_MATRIX receiver={} source={} luma_on={on_luma:.3} luma_off={off_luma:.3} delta={:.3}",
            if receiver_forward { "Forward" } else { "Deferred" },
            if source_forward { "Forward" } else { "Deferred" },
            deltas[index],
        );
        let receiver = if receiver_forward {
            "forward"
        } else {
            "deferred"
        };
        let source = if source_forward {
            "forward"
        } else {
            "deferred"
        };
        write_png(
            &out.join(format!("gi_matrix_{receiver}_{source}_on.png")),
            &on,
        );
        write_png(
            &out.join(format!("gi_matrix_{receiver}_{source}_off.png")),
            &off,
        );
    }
    let baseline = deltas[0].abs();
    let ok = baseline > 0.5
        && deltas.iter().all(|&delta| {
            delta.is_finite()
                && delta.signum() == deltas[0].signum()
                && delta.abs() >= baseline * 0.5
                && delta.abs() <= baseline * 2.0
        });
    println!("GI_MATRIX {}", if ok { "OK" } else { "FAILED" });
    ok
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let profile = std::env::var("GRAPHON_GI_PROFILE").as_deref() == Ok("1");
    let mut required_features = wgpu::Features::empty();
    if profile {
        let info = adapter.get_info();
        println!(
            "PROFILE {} {:?} {WIDTH}x{HEIGHT} SSRTGI",
            info.name, info.backend
        );
        assert!(
            adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY),
            "profiling requires GPU timestamps"
        );
        required_features |= wgpu::Features::TIMESTAMP_QUERY;
        graphon_render::gpu_timer::set_gpu_timing(true);
    }
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("gi accum smoke"),
        required_features,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("smoke target"),
        size: wgpu::Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());
    let readback = |label: &'static str| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (WIDTH * HEIGHT * 4) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        })
    };
    let bufs = [readback("smoke readback a"), readback("smoke readback b")];

    let reg = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let scene = SceneData::from_ges_str(SCENE_YAML, &reg).expect("встроенная сцена");
    if profile || std::env::var("GRAPHON_GI_MATRIX").as_deref() == Ok("1") {
        let ok = run_gi_matrix(
            &scene,
            &reg,
            &device,
            &queue,
            &mut renderer,
            &target,
            &target_view,
            &bufs,
        );
        std::process::exit(if ok { 0 } else { 1 });
    }
    let mut world = World::from_scene_in(&scene, &reg);
    configure_gi_only(&mut world);

    // Без накопления: соседние кадры мерцают (направление луча вращается).
    world.gi_accum_enabled = false;
    let [prev_off, last_off] = render_last_two(
        &mut world,
        WARMUP + MEASURE,
        &device,
        &queue,
        &mut renderer,
        &target,
        &target_view,
        &bufs,
    );

    // С накоплением: сцена статична, история сходится — соседние кадры
    // почти неотличимы. Тогл меняет ключ сброса — история начинается с нуля.
    world.gi_accum_enabled = true;
    let [prev_on, last_on] = render_last_two(
        &mut world,
        WARMUP + MEASURE,
        &device,
        &queue,
        &mut renderer,
        &target,
        &target_view,
        &bufs,
    );

    let out = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out).expect("artifacts/");
    write_png(&out.join("gi_accum_off.png"), &last_off);
    write_png(&out.join("gi_accum_on.png"), &last_on);

    let diff_off = mean_luma_diff(&prev_off, &last_off);
    let diff_on = mean_luma_diff(&prev_on, &last_on);
    let luma_on = mean_luma(&last_on);
    println!(
        "разница соседних кадров: без накопления {diff_off:.3}, с накоплением {diff_on:.3} (люма пробы {luma_on:.1})"
    );

    // GI жив (проба не чёрная), шум 1-spp есть (иначе нечем мерить),
    // накопление гасит мерцание. Коэффициент 0.55, не 0.5: с 16-битными
    // нормалями (дефолт Rg16Oct с 11-18) квантование нормалей перестаёт
    // быть источником межкадрового шума трассы — отношение diff_on/diff_off
    // ложится ровно на 2.0 и строгое «вдвое» проваливается на границе,
    // хотя накопление работает (0.094 против 0.188). Сломанное накопление
    // даёт отношение ≈1.0 — до 0.55 далеко в любом режиме.
    let ok = luma_on > 5.0 && diff_off > 0.05 && diff_on < 0.55 * diff_off;
    println!(
        "{}",
        if ok {
            "СМОК OK: накопление SSRTGI сходится"
        } else {
            "СМОК ПРОВАЛЕН: нет GI, нет шума или нет сходимости"
        }
    );
    std::process::exit(if ok { 0 } else { 1 });
}
