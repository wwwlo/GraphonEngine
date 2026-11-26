//! Headless perf-замер Z-prepass (depth_prepass, план Z-prepass Этап 4):
//! GPU-мс стадии `depth_prepass` и дельта стадии `gbuffer` on/off — ранний
//! z-reject по overdraw против цены лишнего прохода по геометрии.
//! A/B в одном прогоне: `world.z_prepass_enabled` переключается между фазами,
//! как planar_reflections_enabled в planar_perf_smoke.
//!
//! GPU-тайминги включаются env-гейтом GRAPHON_GPU_TIMING=1 (как у
//! planar_perf_smoke: headless-прогоны не пишут таймстампы по умолчанию).
//! Данные таймстампов кадра N поднимаются в отчёт кадра N+1 (poll_ready
//! внутри render) — усредняем по хвостовым кадрам после прогрева.
//!
//! Прогон: `GRAPHON_GPU_TIMING=1 cargo run --bin z_prepass_perf_smoke`.
//! Сцена: GRAPHON_SCENE=assets/scenes/test_sponza.ges (default — демо-сцена
//! фазы 1; sponza — тяжёлый overdraw, главный кейс выигрыша prepass).
//! Код 0 — стадия измерена (0 < мс < санити-потолка), 1 — замер не состоялся.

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
/// Прогрев: загрузка пайплайнов, таргетов, прогрев TAA-истории.
const WARMUP: usize = 10;
/// Кадры усреднения (отчёты с GPU-данными начинаются со второго кадра).
const SAMPLES: usize = 10;
/// Санити-потолок одного prepass-прохода, мс (не порог качества — сторож
/// «стадия реально рисует, а не сломан»; on сцене без opaque скипнет).
const SANITY_MAX_MS: f32 = 10.0;
/// Имён в StageReport нет — стадии идентифицируем по индексу default_stages
/// (отчёт кадра строго параллелен ему).
const PREPASS_STAGE: &str = "depth_prepass";
const GBUFFER_STAGE: &str = "gbuffer";

/// Индекс стадии в default_stages. Паника — стадия выпала из конвейера.
fn stage_index(name: &str) -> usize {
    graphon_render::default_stages()
        .iter()
        .position(|s| s.name == name)
        .unwrap_or_else(|| panic!("стадия {name} не в default_stages"))
}

/// Среднее GPU-мс стадии `idx` по отчётам (None — ни разу > 0).
fn mean_stage_gpu_ms(reports: &[FrameReport], idx: usize) -> Option<f32> {
    let mut sum = 0.0;
    let mut n = 0usize;
    for r in reports {
        if let Some(s) = r.stages.get(idx) {
            if s.gpu_ms > 0.0 {
                sum += s.gpu_ms;
                n += 1;
            }
        }
    }
    (n > 0).then(|| sum / n as f32)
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
            "z_prepass_perf_smoke требует GRAPHON_GPU_TIMING=1 (GPU-тайминги выкл по умолчанию)"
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
        label: Some("z prepass perf smoke"),
        required_features: wgpu::Features::TIMESTAMP_QUERY,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");
    graphon_render::gpu_timer::set_gpu_timing(true);

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("z prepass perf target"),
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

    // Сцена: GRAPHON_SCENE (default — демо фазы 1). Камера — из сцены;
    // GRAPHON_EYE/GRAPHON_LOOK=x,y,z переопределяют (как в screenshot).
    let reg = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let scene_path =
        std::env::var("GRAPHON_SCENE").unwrap_or_else(|_| format!("{ASSETS_ROOT}/scenes/demo.ges"));
    let ges = std::fs::read_to_string(graphon_app::gltf::resolve_asset_path(&scene_path))
        .unwrap_or_else(|e| panic!("{scene_path}: {e}"));
    let scene = SceneData::from_ges_str(&ges, &reg).expect("сцена .ges");
    let mut world = World::from_scene_in(&scene, &reg);
    if let Ok(eye) = std::env::var("GRAPHON_EYE") {
        let look = std::env::var("GRAPHON_LOOK").unwrap_or_else(|_| "0,0,0".into());
        let parse = |s: &str| {
            let v: Vec<f32> = s.split(',').filter_map(|t| t.trim().parse().ok()).collect();
            glam::Vec3::from_slice(&v)
        };
        world.set_free_camera(parse(&eye), parse(&look));
    }

    // Стресс-поле «камней» (как в screenshot-bin): heavy overdraw — тот
    // случай, где Z-prepass обязан дать измеримый выигрыш.
    if let Ok(n) = std::env::var("GRAPHON_ROCKS") {
        if let Ok(n) = n.parse::<usize>() {
            world.populate_rocks(n);
        }
    }

    // Две стационарные фазы (интерлив НЕ подходит: GPU-тики кадра N
    // попадают в отчёт N+1 — при чередовании on/off каждый off-отчёт
    // получает тики соседнего on-кадра и паринг съезжает на пасс).
    // Время мира бин не продвигает — дрейфа между фазами нет. Первые
    // отчёты фазы несут тики прошлой фазы — их отсекает warmup.
    let prepass_idx = stage_index(PREPASS_STAGE);
    let gbuffer_idx = stage_index(GBUFFER_STAGE);
    let mut run_phase =
        |world: &mut World, renderer: &mut Renderer, enabled: bool| -> Vec<FrameReport> {
            world.z_prepass_enabled = enabled;
            let mut reports = Vec::new();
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
            reports
        };

    let reports_on = run_phase(&mut world, &mut renderer, true);
    let tail_on = &reports_on[reports_on.len().saturating_sub(SAMPLES)..];
    let prepass_on = mean_stage_gpu_ms(tail_on, prepass_idx);
    let gbuffer_on = mean_stage_gpu_ms(tail_on, gbuffer_idx);
    let total_on = mean_total_gpu_ms(tail_on);

    // Фаза off: глубину кладёт только gbuffer (Clear + LessEqual) — цена
    // кадра без prepass; дельта gbuffer = выигрыш раннего z-reject.
    let reports_off = run_phase(&mut world, &mut renderer, false);
    let tail_off = &reports_off[reports_off.len().saturating_sub(SAMPLES)..];
    let gbuffer_off = mean_stage_gpu_ms(tail_off, gbuffer_idx);
    let total_off = mean_total_gpu_ms(tail_off);

    let prepass = match prepass_on {
        Some(v) => v,
        None => {
            eprintln!("стадия «{PREPASS_STAGE}» не найдена ни в одном отчёте (скип гейтом?)");
            std::process::exit(1);
        }
    };
    println!(
        "z_prepass_perf_smoke ({}x{}, {} кадров усреднения):",
        WIDTH, HEIGHT, SAMPLES
    );
    println!("  сцена: {scene_path}");
    println!("  depth_prepass GPU (on): {prepass:.3} мс");
    match (gbuffer_on, gbuffer_off) {
        (Some(g_on), Some(g_off)) => {
            println!("  gbuffer GPU:            on {g_on:.3} мс / off {g_off:.3} мс");
            println!("  выигрыш gbuffer:        {:.3} мс", g_off - g_on);
        }
        _ => println!("  gbuffer GPU:            (стадия не найдена в отчётах)"),
    }
    println!("  кадр GPU целиком:       on {total_on:.2} мс / off {total_off:.2} мс");
    if total_on > 0.0 && total_off > 0.0 {
        println!("  накладка on−off:        {:.2} мс", total_on - total_off);
    }
    // Полная таблица стадий: средние по хвостовым отчётам (диагностика —
    // куда ушло время кадра).
    let names: Vec<&str> = graphon_render::default_stages()
        .iter()
        .map(|s| s.name)
        .collect();
    println!("  стадии (on → off), средние мс:");
    for (i, name) in names.iter().enumerate() {
        let a = mean_stage_gpu_ms(tail_on, i).unwrap_or(0.0);
        let b = mean_stage_gpu_ms(tail_off, i).unwrap_or(0.0);
        if a > 0.001 || b > 0.001 {
            println!("    {name:24} {a:7.3} → {b:7.3}");
        }
    }

    let ok = prepass > 0.0 && prepass < SANITY_MAX_MS;
    println!(
        "{}",
        if ok {
            "СМОК OK: стадия depth_prepass измерена"
        } else {
            "СМОК ПРОВАЛЕН: мс вне диапазона (0, SANITY_MAX_MS)"
        }
    );
    std::process::exit(if ok { 0 } else { 1 });
}
