//! Headless perf-замер A/B Hi-Z мapча в пассе `ssr` (план «аналог HDRP»,
//! Этап 1): GPU-мс пасса на сцене ssr_fallback_smoke.ges. Режим мapча —
//! константа шейдера, подменяемая GRAPHON_SSR_HIZ=0 при создании пайплайна,
//! поэтому замер — ДВА прогона бина: без env (Hi-Z) и с GRAPHON_SSR_HIZ=0
//! (прежний квадратичный мapч). GPU-тайминги — по образцу planar_perf_smoke.
//!
//! GPU-тайминги включаются env-гейтом GRAPHON_GPU_TIMING=1. Данные
//! таймстампов кадра N поднимаются в отчёт кадра N+1 (poll_ready внутри
//! render) — усредняем по хвостовым кадрам после прогрева.
//!
//! Прогон: `GRAPHON_GPU_TIMING=1 cargo run --bin ssr_hiz_perf_smoke` и
//! `GRAPHON_GPU_TIMING=1 GRAPHON_SSR_HIZ=0 cargo run --bin ssr_hiz_perf_smoke`.
//! Код 0 — пасс измерен (0 < мс < санити-потолка), 1 — замер не состоялся.

use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::World;
use graphon_render::render_graph::FrameReport;
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
/// Поза как у ssr_fallback_smoke: сфера и куб в кадре, пол внизу.
const EYE: [f32; 3] = [6.0, 3.0, 6.0];
const LOOK: [f32; 3] = [-2.4, 1.0, 0.9];
/// Прогрев: загрузка пайплайнов, первичный бейк env-куба.
const WARMUP: usize = 10;
/// Кадры усреднения (отчёты с GPU-данными начинаются со второго кадра).
const SAMPLES: usize = 30;
/// Санити-потолок SSR-прохода, мс (сторож «пасс реально рисует»).
const SANITY_MAX_MS: f32 = 10.0;
/// Метка пасса в отчёте (note_pass в passes/ssr.rs).
const PASS_LABEL: &str = "ssr";

/// Среднее GPU-мс подпассов. В обычном режиме сравнивается первый сегмент
/// метки («ssr» захватывает zero/compact/fallback/accumulate), в exact — вся.
fn mean_pass_gpu_ms(reports: &[FrameReport], label: &str, exact: bool) -> Option<f32> {
    let mut sum = 0.0;
    let mut n = 0usize;
    for r in reports {
        for s in &r.stages {
            for (l, ms) in s.sub_passes.iter().zip(s.pass_gpu_ms.iter()) {
                let matches = if exact {
                    l == label
                } else {
                    l.split(' ').next() == Some(label)
                };
                if matches {
                    sum += ms;
                    n += 1;
                }
            }
        }
    }
    (n > 0).then_some(sum / n as f32)
}

/// Среднее суммарное GPU-мс кадра по отчётам.
fn mean_total_gpu_ms(reports: &[FrameReport]) -> f32 {
    let mut sum = 0.0;
    let mut n = 0usize;
    for r in reports {
        let total: f32 = r.stages.iter().map(|s| s.gpu_ms).sum();
        if total > 0.0 {
            sum += total;
            n += 1;
        }
    }
    if n == 0 {
        0.0
    } else {
        sum / n as f32
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    if std::env::var("GRAPHON_GPU_TIMING").as_deref() != Ok("1") {
        eprintln!(
            "ssr_hiz_perf_smoke требует GRAPHON_GPU_TIMING=1 (GPU-тайминги выкл по умолчанию)"
        );
        std::process::exit(1);
    }

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    if !adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
        eprintln!("адаптер не поддерживает TIMESTAMP_QUERY");
        std::process::exit(1);
    }
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("ssr hiz perf smoke"),
        required_features: wgpu::Features::TIMESTAMP_QUERY,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");
    graphon_render::gpu_timer::set_gpu_timing(true);

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ssr hiz perf target"),
        size: wgpu::Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());

    let reg = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let ges = std::fs::read_to_string(format!("{ASSETS_ROOT}/scenes/ssr_fallback_smoke.ges"))
        .expect("прочитать ssr_fallback_smoke.ges");
    let scene = SceneData::from_ges_str(&ges, &reg).expect("сцена ssr_fallback_smoke.ges");
    let mut world = World::from_scene_in(&scene, &reg);
    world.set_free_camera(glam::Vec3::from(EYE), glam::Vec3::from(LOOK));
    world.ssr_enabled = true;
    world.env_spec_enabled = true;

    let mut reports: Vec<FrameReport> = Vec::new();
    for _ in 0..WARMUP + SAMPLES {
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let commands = renderer.render(
            &device,
            &queue,
            &snapshot,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        );
        queue.submit([commands]);
        renderer.service_gpu_timer(&device);
        if let Some(r) = renderer.take_frame_report() {
            reports.push(r);
        }
    }
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    // Ещё один кадр, чтобы poll_ready поднял хвостовые таймстампы.
    let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    let commands = renderer.render(
        &device,
        &queue,
        &snapshot,
        &target_view,
        (WIDTH, HEIGHT),
        false,
    );
    queue.submit([commands]);
    renderer.service_gpu_timer(&device);
    if let Some(r) = renderer.take_frame_report() {
        reports.push(r);
    }
    let tail: &[FrameReport] = &reports[reports.len().saturating_sub(SAMPLES)..];

    let mode = if std::env::var("GRAPHON_SSR_HIZ").as_deref() == Ok("0") {
        "квадратичный (GRAPHON_SSR_HIZ=0)"
    } else {
        "Hi-Z"
    };
    let ssr_ms = match mean_pass_gpu_ms(tail, PASS_LABEL, false) {
        Some(v) => v,
        None => {
            eprintln!("пасс «{PASS_LABEL}» не найден ни в одном отчёте");
            std::process::exit(1);
        }
    };
    println!(
        "ssr_hiz_perf_smoke ({mode}, {}x{}, {SAMPLES} кадров усреднения):",
        WIDTH, HEIGHT
    );
    println!("  ssr GPU: {ssr_ms:.3} мс");
    if let Some(acc) = mean_pass_gpu_ms(tail, "ssr accumulate", true) {
        println!("  ssr accumulate GPU: {acc:.3} мс");
    }
    if let Some(fb) = mean_pass_gpu_ms(tail, "ssr fallback", true) {
        println!("  ssr fallback GPU: {fb:.3} мс");
    }
    println!("  кадр GPU целиком: {:.2} мс", mean_total_gpu_ms(tail));
    if ssr_ms <= 0.0 || ssr_ms > SANITY_MAX_MS {
        eprintln!("санити-провал: {ssr_ms:.3} мс вне (0; {SANITY_MAX_MS}]");
        std::process::exit(1);
    }
}
