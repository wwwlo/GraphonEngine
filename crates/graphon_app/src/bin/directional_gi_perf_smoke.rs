//! Reproducible GPU timestamp benchmark; CSV on stdout.
//! cargo run -p graphon_app --bin directional_gi_perf_smoke
//! Optional arguments: scene .ges path, width, height. Fixed camera for comparison.
use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::{GiMode, World};
use graphon_render::Renderer;

const WARMUP: usize = 12;
const SAMPLES: usize = 24;
const LABELS: [&str; 4] = [
    "gi trace",
    "gi SH temporal",
    "gi SH spatial",
    "gi apply directional",
];

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let mut args = std::env::args().skip(1);
    let path = args
        .next()
        .unwrap_or_else(|| format!("{ASSETS_ROOT}/scenes/directional_gi_cornell.ges"));
    let width: u32 = args
        .next()
        .map(|s| s.parse().expect("width"))
        .unwrap_or(1920);
    let height: u32 = args
        .next()
        .map(|s| s.parse().expect("height"))
        .unwrap_or(1080);
    assert!(width > 0 && height > 0);
    let size = (width, height);
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("GPU adapter");
    let info = adapter.get_info();
    eprintln!(
        "GPU: {} {:?}; scene={path}; {width}x{height}",
        info.name, info.backend
    );
    assert!(
        adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY),
        "timestamp queries required"
    );
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("directional GI benchmark"),
        required_features: wgpu::Features::TIMESTAMP_QUERY,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("device");
    graphon_render::gpu_timer::set_gpu_timing(true);
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("GI benchmark target"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let registry = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let scene = SceneData::from_ges_str(
        &std::fs::read_to_string(&path).expect("scene file"),
        &registry,
    )
    .expect("scene");
    let mut world = World::from_scene_in(&scene, &registry);
    if path.ends_with("directional_gi_cornell.ges") {
        world.set_free_camera(glam::vec3(0.0, 2.1, 6.8), glam::vec3(0.0, 1.8, -0.5));
    }
    world.render_scale = 1.0;
    world.taa_enabled = false;
    world.gi_accum_enabled = true;
    world.gi_mode = GiMode::DirectionalSh;
    let mut renderer = Renderer::new(&device, format, size, 1.0);
    println!("divisor,rays,spatial,samples,trace_ms,temporal_ms,spatial_ms,apply_ms,gi_timed_ms,frame_timed_ms,frame_wall_ms");
    for (divisor, rays, spatial) in [
        (8, 1, true),
        (4, 1, true),
        (4, 1, false),
        (4, 2, true),
        (2, 1, true),
    ] {
        world.directional_gi.resolution_divisor = divisor;
        world.directional_gi.rays_per_texel = rays;
        world.directional_gi.spatial = spatial;
        let mut sums = [0.0f64; 4];
        let mut total = 0.0f64;
        let mut n = 0usize;
        let mut wall = 0.0;
        for i in 0..WARMUP + SAMPLES + 2 {
            world.time_s += 1.0 / 60.0;
            let snapshot = world.extract(width as f32 / height as f32, 50.0, 0.1, 80.0);
            let start = std::time::Instant::now();
            queue.submit([renderer.render(&device, &queue, &snapshot, &view, size, false)]);
            renderer.service_gpu_timer(&device);
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("GPU completion");
            renderer.service_gpu_timer(&device);
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            if let Some(report) = renderer.take_frame_report() {
                if i < WARMUP + 2 {
                    continue;
                }
                let mut times = [0.0f64; 4];
                for stage in &report.stages {
                    for (label, ms) in stage.sub_passes.iter().zip(&stage.pass_gpu_ms) {
                        if let Some(index) = LABELS.iter().position(|name| label == name) {
                            times[index] += f64::from(*ms);
                        }
                    }
                }
                if times[0] <= 0.0 || times[1] <= 0.0 || times[3] <= 0.0 {
                    continue;
                }
                assert!(times.iter().all(|v| v.is_finite() && *v >= 0.0));
                if spatial {
                    assert!(times[2] > 0.0, "missing spatial timestamp");
                } else {
                    assert_eq!(times[2], 0.0, "spatial disabled");
                }
                for (sum, t) in sums.iter_mut().zip(times) {
                    *sum += t;
                }
                total += report
                    .stages
                    .iter()
                    .map(|s| f64::from(s.gpu_ms))
                    .sum::<f64>();
                n += 1;
                wall += elapsed;
            }
        }
        assert!(n >= SAMPLES / 2, "insufficient timestamp reports: {n}");
        let mean = sums.map(|v| v / n as f64);
        println!(
            "{divisor},{rays},{spatial},{n},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{:.4}",
            mean[0],
            mean[1],
            mean[2],
            mean[3],
            mean.iter().sum::<f64>(),
            total / n as f64,
            wall / n as f64
        );
    }
}
