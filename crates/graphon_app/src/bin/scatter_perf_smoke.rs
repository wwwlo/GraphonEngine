//! Benchmark scatter-травы на реальной `test_terrain.ges`: полная плотность,
//! без scatter, 1/16 и 1/4 точек; три закладки камеры + пролёт. Пишет CSV всех
//! измеренных кадров и JSON с p50/p95 в `artifacts/scatter_perf/`.
//!
//! Запуск из корня: `cargo run -p graphon_app --bin scatter_perf_smoke`.
//! `GRAPHON_SCATTER_PERF_FRAMES=100` (default), `..._WARMUP=20`,
//! `GRAPHON_SCATTER_PERF_TAG=after`, `GRAPHON_GPU_TIMING=1`. Первый полный
//! сценарий дополнительно измеряется с `GRAPHON_SCATTER_CULL=0` для A/B.

use std::fmt::Write as _;
use std::path::Path;
use std::time::Instant;

use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::editor_settings::SceneCameraPrefs;
use graphon_app::scene::SceneData;
use graphon_app::world::World;
use graphon_render::Renderer;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;

const BOOKMARKS: [SceneCameraPrefs; 3] = [
    SceneCameraPrefs {
        free_cam: true,
        pos: [98.57809, 1.8020581, -61.08343],
        yaw: -1.4080228,
        pitch: 0.13101357,
        orbit_radius: 281.6,
        orbit_height: 153.6,
        orbit_target: [0.0; 3],
        orbit_yaw: 0.0,
    },
    SceneCameraPrefs {
        free_cam: true,
        pos: [97.77395, 4.6953716, -61.624355],
        yaw: -1.5994092,
        pitch: -0.35738784,
        orbit_radius: 281.6,
        orbit_height: 153.6,
        orbit_target: [0.0; 3],
        orbit_yaw: 0.0,
    },
    SceneCameraPrefs {
        free_cam: true,
        pos: [97.70391, 3.66261, -66.92564],
        yaw: -1.5840092,
        pitch: -0.19238782,
        orbit_radius: 281.6,
        orbit_height: 153.6,
        orbit_target: [0.0; 3],
        orbit_yaw: 0.0,
    },
];

#[derive(Default)]
struct Sample {
    update_ms: f32,
    extract_ms: f32,
    encode_ms: f32,
    prep_ms: f32,
    submit_ms: f32,
    gpu_ms: f32,
    gi_key_ms: f32,
    gi_build_ms: f32,
    gi_upload_ms: f32,
    instance_records_ms: f32,
    custom_params_ms: f32,
    direct_writes: u32,
    direct_bytes: u64,
    gi_proxy_count: u32,
    gi_proxy_bytes: u64,
    gi_proxy_needed: bool,
    gi_proxy_rebuilt: bool,
    graph_frustum_culled: u32,
    graph_instances: u32,
    shadow_graph_instances: u32,
    graph_bucket_ms: f32,
    shadow_cpu_ms: f32,
    shadow_gpu_ms: f32,
    gbuffer_cpu_ms: f32,
    gbuffer_gpu_ms: f32,
}

struct Run {
    variant: &'static str,
    camera: String,
    instances: usize,
    grass: usize,
    samples: Vec<Sample>,
}

fn variant_scene(base: &SceneData, stride: usize) -> SceneData {
    let mut scene = base.clone();
    for object in &mut scene.objects {
        let Some(scatter) = &mut object.scatter else {
            continue;
        };
        for layer in &mut scatter.layers {
            if stride == 0 {
                layer.points.clear();
            } else {
                let mut index = 0usize;
                layer.points.retain(|_| {
                    let keep = index.is_multiple_of(stride);
                    index += 1;
                    keep
                });
            }
        }
    }
    scene
}

fn percentile(samples: &[Sample], fraction: f32, value: impl Fn(&Sample) -> f32) -> f32 {
    let mut values: Vec<f32> = samples.iter().map(value).collect();
    values.sort_by(f32::total_cmp);
    let index = ((values.len() - 1) as f32 * fraction).round() as usize;
    values[index]
}

#[allow(clippy::too_many_arguments)]
fn render_frame(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    view: &wgpu::TextureView,
    stage_names: &[&str],
) -> (Sample, usize, usize) {
    let update_start = Instant::now();
    world.update(1.0 / 60.0);
    let update_ms = update_start.elapsed().as_secs_f32() * 1000.0;
    let extract_start = Instant::now();
    let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    let extract_ms = extract_start.elapsed().as_secs_f32() * 1000.0;
    let instances = snapshot.instances.len();
    let grass = snapshot
        .instances
        .iter()
        .filter(|instance| {
            snapshot
                .meshes
                .name_of(instance.mesh)
                .contains("Grass_export")
        })
        .count();
    let encode_start = Instant::now();
    let commands = renderer.render_batched(device, queue, &snapshot, view, (WIDTH, HEIGHT), false);
    let encode_ms = encode_start.elapsed().as_secs_f32() * 1000.0;
    let submit_start = Instant::now();
    queue.submit(commands);
    let submit_ms = submit_start.elapsed().as_secs_f32() * 1000.0;
    renderer.service_gpu_timer(device);
    let _ = device.poll(wgpu::PollType::Poll);
    let mut report = renderer.take_frame_report().expect("frame report");
    report.set_main_timing(update_ms, extract_ms);
    report.set_frame_timing(encode_ms, 0.0, submit_ms);
    let prep = renderer.prep_breakdown();
    let stage = |name: &str| {
        stage_names
            .iter()
            .position(|candidate| *candidate == name)
            .and_then(|index| report.stages.get(index))
    };
    let shadow = stage("shadow_csm");
    let gbuffer = stage("gbuffer");
    (
        Sample {
            update_ms,
            extract_ms,
            encode_ms,
            prep_ms: report.prep_ms,
            submit_ms,
            gpu_ms: report.stages.iter().map(|stage| stage.gpu_ms).sum(),
            gi_key_ms: prep.gi_key_ms,
            gi_build_ms: prep.gi_build_ms,
            gi_upload_ms: prep.gi_upload_ms,
            instance_records_ms: prep.instance_records_ms,
            custom_params_ms: prep.custom_params_ms,
            direct_writes: report.upload_direct_writes,
            direct_bytes: report.upload_direct_bytes,
            gi_proxy_count: prep.gi_proxy_count,
            gi_proxy_bytes: prep.gi_proxy_bytes,
            gi_proxy_needed: prep.gi_proxy_needed,
            gi_proxy_rebuilt: prep.gi_proxy_rebuilt,
            graph_frustum_culled: prep.graph_frustum_culled,
            graph_instances: prep.graph_instances,
            shadow_graph_instances: prep.shadow_graph_instances,
            graph_bucket_ms: prep.graph_bucket_ms,
            shadow_cpu_ms: shadow.map_or(0.0, |stage| stage.cpu_ms),
            shadow_gpu_ms: shadow.map_or(0.0, |stage| stage.gpu_ms),
            gbuffer_cpu_ms: gbuffer.map_or(0.0, |stage| stage.cpu_ms),
            gbuffer_gpu_ms: gbuffer.map_or(0.0, |stage| stage.gpu_ms),
        },
        instances,
        grass,
    )
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let measured_frames = std::env::var("GRAPHON_SCATTER_PERF_FRAMES")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(100)
        .max(1);
    let warmup_frames = std::env::var("GRAPHON_SCATTER_PERF_WARMUP")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(20);

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let want_gpu = std::env::var("GRAPHON_GPU_TIMING").as_deref() == Ok("1");
    let gpu_timing = want_gpu && adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("scatter perf device"),
        required_features: if gpu_timing {
            wgpu::Features::TIMESTAMP_QUERY
        } else {
            wgpu::Features::empty()
        },
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");
    if gpu_timing {
        graphon_render::gpu_timer::set_gpu_timing(true);
    }
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("scatter perf target"),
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
    let view = target.create_view(&Default::default());
    let stage_names: Vec<_> = graphon_render::default_stages()
        .into_iter()
        .map(|stage| stage.name)
        .collect();

    let registry = AssetRegistry::scan(Path::new(ASSETS_ROOT));
    let text = std::fs::read_to_string("assets/scenes/test_terrain.ges").expect("scene read");
    let base = SceneData::from_ges_str(&text, &registry).expect("scene parse");
    let variants = [
        ("full_no_cull", base.clone()),
        ("full", base.clone()),
        ("no_scatter", variant_scene(&base, 0)),
        ("sixteenth", variant_scene(&base, 16)),
        ("quarter", variant_scene(&base, 4)),
    ];
    let mut runs = Vec::new();

    for (variant, scene) in variants {
        std::env::set_var(
            "GRAPHON_SCATTER_CULL",
            if variant == "full_no_cull" { "0" } else { "1" },
        );
        let mut world = World::from_scene_in(&scene, &registry);
        let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
        let cameras = BOOKMARKS.iter().map(Some).chain(std::iter::once(None));
        for (camera_index, bookmark) in cameras.enumerate() {
            let camera = if let Some(bookmark) = bookmark {
                world.apply_editor_camera_prefs(bookmark);
                format!("bookmark{}", camera_index + 1)
            } else {
                world.apply_editor_camera_prefs(&BOOKMARKS[0]);
                "orbit".to_string()
            };
            for _ in 0..warmup_frames {
                render_frame(
                    &mut world,
                    &device,
                    &queue,
                    &mut renderer,
                    &view,
                    &stage_names,
                );
            }
            let mut samples = Vec::with_capacity(measured_frames);
            let mut instances = 0;
            let mut grass = 0;
            for frame in 0..measured_frames {
                if camera_index == BOOKMARKS.len() {
                    let a = &BOOKMARKS[0];
                    let b = &BOOKMARKS[2];
                    let k = frame as f32 / (measured_frames - 1).max(1) as f32;
                    world.apply_editor_camera_prefs(&SceneCameraPrefs {
                        pos: [
                            a.pos[0] + (b.pos[0] - a.pos[0]) * k,
                            a.pos[1] + (b.pos[1] - a.pos[1]) * k,
                            a.pos[2] + (b.pos[2] - a.pos[2]) * k,
                        ],
                        yaw: a.yaw + (b.yaw - a.yaw) * k,
                        pitch: a.pitch + (b.pitch - a.pitch) * k,
                        ..*a
                    });
                }
                let (sample, current_instances, current_grass) = render_frame(
                    &mut world,
                    &device,
                    &queue,
                    &mut renderer,
                    &view,
                    &stage_names,
                );
                instances = current_instances;
                grass = current_grass;
                samples.push(sample);
            }
            let rebuilds = samples
                .iter()
                .filter(|sample| sample.gi_proxy_rebuilt)
                .count();
            println!(
                "SUMMARY {variant} {camera}: instances={instances} grass={grass} encode p50={:.3}/p95={:.3} ms, prep p50={:.3}/p95={:.3}, extract p50={:.3}, GI rebuilds={rebuilds}",
                percentile(&samples, 0.50, |sample| sample.encode_ms),
                percentile(&samples, 0.95, |sample| sample.encode_ms),
                percentile(&samples, 0.50, |sample| sample.prep_ms),
                percentile(&samples, 0.95, |sample| sample.prep_ms),
                percentile(&samples, 0.50, |sample| sample.extract_ms),
            );
            runs.push(Run {
                variant,
                camera,
                instances,
                grass,
                samples,
            });
        }
    }

    let out = Path::new("artifacts/scatter_perf");
    std::fs::create_dir_all(out).expect("artifacts/scatter_perf");
    let tag = std::env::var("GRAPHON_SCATTER_PERF_TAG").unwrap_or_else(|_| "latest".into());
    let csv_path = out.join(format!("scatter_perf_{tag}.csv"));
    let mut csv = String::from(
        "variant;camera;frame;instances;grass;update_ms;extract_ms;encode_ms;prep_ms;submit_ms;gpu_ms;gi_key_ms;gi_build_ms;gi_upload_ms;instance_records_ms;custom_params_ms;direct_writes;direct_bytes;gi_proxy_count;gi_proxy_bytes;gi_proxy_needed;gi_proxy_rebuilt;graph_frustum_culled;graph_instances;shadow_graph_instances;graph_bucket_ms;shadow_cpu_ms;shadow_gpu_ms;gbuffer_cpu_ms;gbuffer_gpu_ms\n",
    );
    for run in &runs {
        for (frame, sample) in run.samples.iter().enumerate() {
            writeln!(
                csv,
                "{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{}",
                run.variant,
                run.camera,
                frame,
                run.instances,
                run.grass,
                sample.update_ms,
                sample.extract_ms,
                sample.encode_ms,
                sample.prep_ms,
                sample.submit_ms,
                sample.gpu_ms,
                sample.gi_key_ms,
                sample.gi_build_ms,
                sample.gi_upload_ms,
                sample.instance_records_ms,
                sample.custom_params_ms,
                sample.direct_writes,
                sample.direct_bytes,
                sample.gi_proxy_count,
                sample.gi_proxy_bytes,
                sample.gi_proxy_needed,
                sample.gi_proxy_rebuilt,
                sample.graph_frustum_culled,
                sample.graph_instances,
                sample.shadow_graph_instances,
                sample.graph_bucket_ms,
                sample.shadow_cpu_ms,
                sample.shadow_gpu_ms,
                sample.gbuffer_cpu_ms,
                sample.gbuffer_gpu_ms,
            )
            .unwrap();
        }
    }
    std::fs::write(&csv_path, csv).expect("CSV write");

    let json_path = out.join(format!("scatter_perf_{tag}.json"));
    let mut json = format!(
        "{{\n  \"scene\": \"assets/scenes/test_terrain.ges\",\n  \"warmup_frames\": {warmup_frames},\n  \"measured_frames\": {measured_frames},\n  \"gpu_timing\": {gpu_timing},\n  \"runs\": [\n"
    );
    for (run_index, run) in runs.iter().enumerate() {
        let samples = &run.samples;
        let rebuilds = samples
            .iter()
            .filter(|sample| sample.gi_proxy_rebuilt)
            .count();
        write!(
            json,
            "    {{\"variant\":\"{}\",\"camera\":\"{}\",\"instances\":{},\"grass\":{},\"gi_rebuilds\":{},\"encode_p50\":{:.6},\"encode_p95\":{:.6},\"prep_p50\":{:.6},\"prep_p95\":{:.6},\"extract_p50\":{:.6},\"extract_p95\":{:.6},\"gpu_p50\":{:.6},\"gpu_p95\":{:.6},\"gi_key_p50\":{:.6},\"instance_records_p50\":{:.6},\"custom_params_p50\":{:.6},\"direct_bytes_p50\":{},\"graph_frustum_culled_p50\":{},\"graph_instances_p50\":{},\"shadow_graph_instances_p50\":{},\"graph_bucket_ms_p50\":{:.6}}}",
            run.variant,
            run.camera,
            run.instances,
            run.grass,
            rebuilds,
            percentile(samples, 0.50, |sample| sample.encode_ms),
            percentile(samples, 0.95, |sample| sample.encode_ms),
            percentile(samples, 0.50, |sample| sample.prep_ms),
            percentile(samples, 0.95, |sample| sample.prep_ms),
            percentile(samples, 0.50, |sample| sample.extract_ms),
            percentile(samples, 0.95, |sample| sample.extract_ms),
            percentile(samples, 0.50, |sample| sample.gpu_ms),
            percentile(samples, 0.95, |sample| sample.gpu_ms),
            percentile(samples, 0.50, |sample| sample.gi_key_ms),
            percentile(samples, 0.50, |sample| sample.instance_records_ms),
            percentile(samples, 0.50, |sample| sample.custom_params_ms),
            percentile(samples, 0.50, |sample| sample.direct_bytes as f32) as u64,
            percentile(samples, 0.50, |sample| sample.graph_frustum_culled as f32) as u32,
            percentile(samples, 0.50, |sample| sample.graph_instances as f32) as u32,
            percentile(samples, 0.50, |sample| sample.shadow_graph_instances as f32) as u32,
            percentile(samples, 0.50, |sample| sample.graph_bucket_ms),
        )
        .unwrap();
        if run_index + 1 == runs.len() {
            json.push('\n');
        } else {
            json.push_str(",\n");
        }
    }
    json.push_str("  ]\n}\n");
    std::fs::write(&json_path, json).expect("JSON write");
    println!("saved {} and {}", csv_path.display(), json_path.display());
}
