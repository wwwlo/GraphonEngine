//! Headless perf-замер пасса `planar_reflection` (план доработки отражений,
//! Этап 6): GPU-мс зеркального прохода и его доля в кадре, A/B planar on/off
//! на сцене planar_smoke.ges. Пасс уже штампуется (`ctx.gpu_stamp()`), тут —
//! readback таймстампов через FrameReport и усреднение по кадрам.
//!
//! GPU-тайминги включаются env-гейтом GRAPHON_GPU_TIMING=1 (как у
//! profiler_smoke: headless-прогоны не пишут таймстампы по умолчанию).
//! Данные таймстампов кадра N поднимаются в отчёт кадра N+1 (poll_ready
//! внутри render) — усредняем по хвостовым кадрам после прогрева.
//!
//! Прогон: `GRAPHON_GPU_TIMING=1 cargo run --bin planar_perf_smoke`.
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
/// Поверхность воды сцены — процедурная плоскость на y=0.
const PLANE_Y: f32 = 0.0;
/// Поза как у ssr_fallback_smoke: сфера и куб в кадре, вода внизу.
const EYE: [f32; 3] = [6.0, 3.0, 6.0];
const LOOK: [f32; 3] = [-2.4, 1.0, 0.9];
/// Прогрев: создание таргетов зеркала, первичный бейк, загрузка пайплайнов.
const WARMUP: usize = 10;
/// Кадры усреднения (отчёты с GPU-данными начинаются со второго кадра).
const SAMPLES: usize = 10;
/// Санити-потолок одного зеркального прохода, мс (не порог качества —
/// сторож «пасс реально рисует, а не сломан»).
const SANITY_MAX_MS: f32 = 10.0;
/// Метка пасса в отчёте (note_pass в passes/planar.rs).
const PASS_LABEL: &str = "planar reflection";

/// Среднее GPU-мс пасса `PASS_LABEL` по отчётам (None — пасса нет ни в одном).
fn mean_pass_gpu_ms(reports: &[FrameReport]) -> Option<f32> {
    let mut sum = 0.0;
    let mut n = 0usize;
    for r in reports {
        for s in &r.stages {
            for (label, ms) in s.sub_passes.iter().zip(s.pass_gpu_ms.iter()) {
                if label == PASS_LABEL {
                    sum += ms;
                    n += 1;
                }
            }
        }
    }
    (n > 0).then_some(sum / n as f32)
}

/// Суммарная цена подпассов по префиксу метки (Э4: «planar shadow cascade»
/// × каскады) — замер теней зеркала при GRAPHON_PLANAR_SHADOWS=1.
fn sum_pass_gpu_ms(reports: &[FrameReport], prefix: &str) -> Option<f32> {
    let mut sum = 0.0;
    let mut n = 0usize;
    for r in reports {
        for s in &r.stages {
            for (label, ms) in s.sub_passes.iter().zip(s.pass_gpu_ms.iter()) {
                if label.starts_with(prefix) {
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
            "planar_perf_smoke требует GRAPHON_GPU_TIMING=1 (GPU-тайминги выкл по умолчанию)"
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
        label: Some("planar perf smoke"),
        required_features: wgpu::Features::TIMESTAMP_QUERY,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");
    graphon_render::gpu_timer::set_gpu_timing(true);

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("planar perf target"),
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
    let ges = std::fs::read_to_string(format!("{ASSETS_ROOT}/scenes/planar_smoke.ges"))
        .expect("прочитать planar_smoke.ges");
    let scene = SceneData::from_ges_str(&ges, &reg).expect("сцена planar_smoke.ges");
    let mut world = World::from_scene_in(&scene, &reg);
    world.set_free_camera(glam::Vec3::from(EYE), glam::Vec3::from(LOOK));
    world.planar_plane_y = PLANE_Y;
    // Доля кадра под таргет зеркала (Э2 плана снятия ограничений): замер
    // цены при разном разрешении — GRAPHON_PLANAR_SCALE=0.25…1.0.
    if let Ok(v) = std::env::var("GRAPHON_PLANAR_SCALE") {
        if let Ok(scale) = v.parse::<f32>() {
            world.planar_reflection_scale = scale;
        }
    }
    // Тени солнца в зеркале (Э4): GRAPHON_PLANAR_SHADOWS=1 — замер цены
    // мини-CSM (пасс «planar shadow cascade N» в отчёте).
    if std::env::var("GRAPHON_PLANAR_SHADOWS").as_deref() == Ok("1") {
        world.planar_shadows_enabled = true;
    }

    // Фаза on: прогрев + выборка отчётов (GPU-данные кадра N приходят в
    // отчёт кадра N+1 — усредняем по последним SAMPLES отчётов).
    world.planar_reflections_enabled = true;
    let mut reports_on: Vec<FrameReport> = Vec::new();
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
            reports_on.push(r);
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
        reports_on.push(r);
    }
    let tail_on: &[FrameReport] = &reports_on[reports_on.len().saturating_sub(SAMPLES)..];
    let planar_gpu_on = mean_pass_gpu_ms(tail_on);
    let total_on = mean_total_gpu_ms(tail_on);

    // Фаза off: контрольная цена кадра без зеркала (доля пасса в кадре).
    world.planar_reflections_enabled = false;
    let mut reports_off: Vec<FrameReport> = Vec::new();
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
            reports_off.push(r);
        }
    }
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
        reports_off.push(r);
    }
    let tail_off: &[FrameReport] = &reports_off[reports_off.len().saturating_sub(SAMPLES)..];
    let total_off = mean_total_gpu_ms(tail_off);

    let planar_gpu = match planar_gpu_on {
        Some(v) => v,
        None => {
            eprintln!("пасс «{PASS_LABEL}» не найден ни в одном отчёте");
            std::process::exit(1);
        }
    };
    println!(
        "planar_perf_smoke ({}x{}, {} кадров усреднения):",
        WIDTH, HEIGHT, SAMPLES
    );
    println!("  planar reflection GPU: {planar_gpu:.3} мс");
    if let Some(shadow_ms) = sum_pass_gpu_ms(tail_on, "planar shadow cascade") {
        println!("  planar shadow GPU (мини-CSM, Э4): {shadow_ms:.3} мс");
    }
    println!("  кадр GPU целиком:      on {total_on:.2} мс / off {total_off:.2} мс");
    if total_on > 0.0 && total_off > 0.0 {
        println!(
            "  доля пасса в кадре:    {:.1}%",
            100.0 * planar_gpu / total_on
        );
        println!("  накладка on−off:       {:.2} мс", total_on - total_off);
    }

    let ok = planar_gpu > 0.0 && planar_gpu < SANITY_MAX_MS;
    println!(
        "{}",
        if ok {
            "СМОК OK: пасс planar reflection измерен"
        } else {
            "СМОК ПРОВАЛЕН: мс вне диапазона (0, SANITY_MAX_MS)"
        }
    );
    std::process::exit(if ok { 0 } else { 1 });
}
