//! Benchmark scatter-травы на реальной `test_terrain.ges`: полная плотность,
//! без scatter, 1/16 и 1/4 точек; три закладки камеры + пролёт. Пишет CSV всех
//! измеренных кадров и JSON с p50/p95 в `artifacts/scatter_perf/`.
//!
//! Запуск из корня: `cargo run -p graphon_app --bin scatter_perf_smoke`.
//! `GRAPHON_SCATTER_PERF_FRAMES=100` (default), `..._WARMUP=20`,
//! `GRAPHON_SCATTER_PERF_TAG=after`, `GRAPHON_GPU_TIMING=1`. Первый полный
//! сценарий дополнительно измеряется с `GRAPHON_SCATTER_CULL=0` для A/B.
//! `GRAPHON_SCATTER_ENCODE_LOG=1` пишет покадровые PREP/STAGE/PASS для всех
//! вариантов; значение `full` (или имя другого варианта) ограничивает лог им.
//! `GRAPHON_SCATTER_OS_LOG=1` добавляет thread user/kernel/off-CPU, cycles,
//! poll и редкие сэмплы системной/Brave-нагрузки без обязательного STAGE-дампа.

#[path = "scatter_perf_smoke/os_diagnostics.rs"]
mod os_diagnostics;

use std::fmt::Write as _;
use std::path::Path;
use std::time::Instant;

use os_diagnostics::{Diagnostics as OsDiagnostics, OsLoad};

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
        navigation: None,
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
        navigation: None,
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
        navigation: None,
    },
];

#[derive(Default)]
struct Sample {
    update_ms: f32,
    extract_ms: f32,
    encode_ms: f32,
    prep_ms: f32,
    submit_ms: f32,
    poll_ms: f32,
    gpu_ms: f32,
    encode_user_ms: f32,
    encode_kernel_ms: f32,
    encode_offcpu_ms: f32,
    encode_cycles: Option<u64>,
    submit_cpu_ms: f32,
    submit_offcpu_ms: f32,
    poll_cpu_ms: f32,
    poll_offcpu_ms: f32,
    cpu_supported: bool,
    os_diagnostics: bool,
    os_supported: bool,
    os: Option<OsLoad>,
    encode_setup_ms: f32,
    csm_ms: f32,
    prepare_uniforms_ms: f32,
    upload_finish_ms: f32,
    stages_wall_ms: f32,
    encode_tail_ms: f32,
    frame_uniforms_ms: f32,
    scene_assets_ms: f32,
    scene_dynamic_ms: f32,
    scene_asset_mesh_sync_ms: f32,
    scene_asset_texture_sync_ms: f32,
    scene_asset_association_sync_ms: f32,
    scene_asset_mesh_updates: u32,
    scene_asset_texture_updates: u32,
    scene_asset_material_updates: u32,
    scene_asset_shader_updates: u32,
    scene_asset_pipeline_resolves: u32,
    scene_asset_records: u32,
    scene_asset_dirty_records: u32,
    scene_asset_descriptor_updates: u32,
    scene_asset_gpu_upload_bytes: u64,
    scene_asset_cache_hits: u32,
    scene_asset_cache_misses: u32,
    cull_data_ms: f32,
    gi_key_ms: f32,
    gi_build_ms: f32,
    gi_upload_ms: f32,
    instance_records_ms: f32,
    instance_pack_ms: f32,
    instance_cached_records: u32,
    instance_repacked_records: u32,
    instance_total_records: u32,
    instance_dirty_records: u32,
    instance_cpu_update_ms: f32,
    instance_gpu_memory_bytes: u64,
    graph_upload_bytes: u64,
    graph_upload_ranges: u32,
    instance_upload_bytes: u64,
    instance_upload_ranges: u32,
    instance_resident_bytes: u64,
    foliage_resident_instances: u32,
    foliage_resident_bytes: u64,
    foliage_uploaded_bytes: u64,
    foliage_upload_ranges: u32,
    foliage_gpu_cull_input_bytes: u64,
    foliage_gpu_cull_dispatches: u32,
    custom_params_ms: f32,
    custom_params_upload_bytes: u64,
    custom_params_upload_ranges: u32,
    custom_params_dirty_records: u32,
    direct_writes: u32,
    direct_bytes: u64,
    direct_large_writes: u32,
    belt_writes: u32,
    belt_bytes: u64,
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
    foliage_shadow_gpu_ms: f32,
    shadow_cull_gpu_ms: f32,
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
    for object in scene.objects.iter_mut().chain(
        scene
            .scatter_fields
            .iter_mut()
            .map(|field| &mut field.owner),
    ) {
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

/// Temporary test_terrain GPU variant: bake the already painted legacy
/// points into compact spatial tile statistics exactly once during fixture
/// preparation. The runtime world has no per-blade CPU grass transforms.
/// Bounds follow the actual scene/parent transform, not assumed local axes.
fn procedural_variant_scene(
    base: &SceneData,
    transforms: &std::collections::HashMap<u64, glam::Mat4>,
    factor: u32,
) -> SceneData {
    #[derive(Default)]
    struct TileStats {
        count: u32,
        height_sum: f64,
    }
    let mut scene = base.clone();
    let tile_size_override = std::env::var("GRAPHON_SCATTER_GPU_TILE_SIZE")
        .ok()
        .and_then(|value| value.parse::<f32>().ok())
        .filter(|value| value.is_finite() && *value > 0.0);
    let mut generated = 0u64;
    let mut total_tiles = 0usize;
    let sources = scene
        .objects
        .iter_mut()
        .map(|object| {
            let basis = transforms
                .get(&object.id)
                .copied()
                .unwrap_or(glam::Mat4::IDENTITY);
            let seed = object.id;
            (object, basis, seed)
        })
        .chain(scene.scatter_fields.iter_mut().map(|field| {
            (
                &mut field.owner,
                glam::Mat4::from_cols_array(&field.basis),
                field.seed_id,
            )
        }));
    for (object, transform, seed_id) in sources {
        let Some(host) = &mut object.scatter else {
            continue;
        };
        for (layer_index, layer) in host.layers.iter_mut().enumerate() {
            if layer.points.is_empty() {
                continue;
            }
            let tile_size = tile_size_override.unwrap_or_else(|| {
                host.types
                    .get(layer.type_index)
                    .map_or(8.0, |kind| kind.noise_tile.max(1.0))
            });
            let slopes = host
                .types
                .get(layer.type_index)
                .map(|kind| (kind.slope_min_deg, kind.slope_max_deg))
                .unwrap_or((0.0, 90.0));
            let mut buckets = std::collections::BTreeMap::<(i32, i32), TileStats>::new();
            for point in &layer.points {
                let position = transform.transform_point3(glam::Vec3::from_array(point.pos));
                if !position.is_finite() {
                    continue;
                }
                let cell = (
                    (position.x / tile_size).floor() as i32,
                    (position.z / tile_size).floor() as i32,
                );
                let stats = buckets.entry(cell).or_default();
                stats.count = stats.count.checked_add(1).expect("too many tile points");
                stats.height_sum += f64::from(position.y);
            }
            layer.procedural_tiles.clear();
            for ((x, z), stats) in buckets {
                let mut value = seed_id ^ ((layer_index as u64 + 1) << 48);
                value ^= ((x as u32 as u64) << 32) | (z as u32 as u64);
                value = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
                value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                value ^= value >> 31;
                let candidate_count = stats
                    .count
                    .checked_mul(factor)
                    .expect("procedural density requires more than u32 candidates per tile");
                let height = (stats.height_sum / f64::from(stats.count)) as f32;
                layer
                    .procedural_tiles
                    .push(graphon_app::scene::GesScatterTile {
                        id: value,
                        seed: (value >> 32) as u32,
                        generation: 1,
                        candidate_count,
                        density: 1.0,
                        bounds_min: [x as f32 * tile_size, height, z as f32 * tile_size],
                        bounds_max: [
                            (x as f32 + 1.0) * tile_size,
                            height,
                            (z as f32 + 1.0) * tile_size,
                        ],
                        slope_min_deg: slopes.0,
                        slope_max_deg: slopes.1,
                        ..Default::default()
                    });
                generated += u64::from(candidate_count);
                total_tiles += 1;
            }
            layer.points.clear();
            layer.points.shrink_to_fit();
        }
    }
    eprintln!(
        "PROCEDURAL_SCATTER_CONVERSION factor={factor} tiles={total_tiles} GPU candidates={generated}"
    );
    scene
}

fn percentile(samples: &[Sample], fraction: f32, value: impl Fn(&Sample) -> f32) -> f32 {
    let mut values: Vec<f32> = samples.iter().map(value).collect();
    values.sort_by(f32::total_cmp);
    let index = ((values.len() - 1) as f32 * fraction).round() as usize;
    values[index]
}

/// Missing readbacks are recorded as 0.0; do not treat them as 0 ms GPU work.
fn positive_percentile(
    samples: &[Sample],
    fraction: f32,
    value: impl Fn(&Sample) -> f32,
) -> Option<f32> {
    let mut values: Vec<f32> = samples
        .iter()
        .map(value)
        .filter(|&ms| ms.is_finite() && ms > 0.0)
        .collect();
    if values.is_empty() {
        return None;
    }
    values.sort_by(f32::total_cmp);
    let at = ((values.len() - 1) as f32 * fraction).round() as usize;
    Some(values[at])
}
#[allow(clippy::too_many_arguments)]
fn encode_debug_log(
    variant: &str,
    camera: &str,
    frame: usize,
    report: &graphon_render::FrameReport,
    prep: graphon_render::stage::PrepBreakdown,
    sample: &Sample,
    stage_names: &[&str],
    full_stages: bool,
) -> String {
    let mut out = String::with_capacity(8192);
    let stages_cpu: f32 = report.stages.iter().map(|stage| stage.cpu_ms).sum();
    let untracked = sample.encode_ms
        - sample.encode_setup_ms
        - sample.prep_ms
        - sample.stages_wall_ms
        - sample.encode_tail_ms;
    writeln!(
        out,
        "ENCODE variant={variant} camera={camera} frame={frame} total={:.3} update={:.3} extract={:.3} prep={:.3} stages_cpu={stages_cpu:.3} other={:.3} submit={:.3} poll={:.3} gpu={:.3} belt={}/{}B direct={}/{}B large_direct={}",
        sample.encode_ms,
        sample.update_ms,
        sample.extract_ms,
        sample.prep_ms,
        sample.encode_ms - sample.prep_ms - stages_cpu,
        sample.submit_ms,
        sample.poll_ms,
        sample.gpu_ms,
        report.upload_belt_writes,
        report.upload_belt_bytes,
        report.upload_direct_writes,
        report.upload_direct_bytes,
        report.upload_direct_large_writes,
    )
    .unwrap();
    writeln!(
        out,
        "  ENCODE_PARTS setup={:.3} csm={:.3} prepare={:.3} upload_finish={:.3} stages_wall={:.3} tail={:.3} untracked={untracked:.3}",
        sample.encode_setup_ms,
        sample.csm_ms,
        sample.prepare_uniforms_ms,
        sample.upload_finish_ms,
        sample.stages_wall_ms,
        sample.encode_tail_ms,
    )
    .unwrap();
    writeln!(
        out,
        "  PREP gi_key={:.3} gi_build={:.3} gi_upload={:.3} records={:.3} pack={:.3} custom={:.3} graph_bucket={:.3} gi_proxy={} needed={} rebuilt={}",
        prep.gi_key_ms,
        prep.gi_build_ms,
        prep.gi_upload_ms,
        prep.instance_records_ms,
        prep.instance_pack_ms,
        prep.custom_params_ms,
        prep.graph_bucket_ms,
        prep.gi_proxy_count,
        prep.gi_proxy_needed,
        prep.gi_proxy_rebuilt,
    )
    .unwrap();
    writeln!(
        out,
        "  PREP_PARTS frame_uniforms={:.3} scene_assets={:.3} cull_data={:.3} other={:.3}",
        prep.frame_uniforms_ms,
        prep.scene_assets_ms,
        prep.cull_data_ms,
        sample.prepare_uniforms_ms
            - prep.frame_uniforms_ms
            - prep.scene_assets_ms
            - prep.cull_data_ms,
    )
    .unwrap();
    if sample.os_diagnostics {
        if sample.cpu_supported {
            let cycles = sample
                .encode_cycles
                .map(|cycles| cycles.to_string())
                .unwrap_or_else(|| "unsupported".into());
            writeln!(
                out,
                "  CPU encode_user_q={:.3} encode_kernel_q={:.3} encode_offcpu_coarse={:.3} encode_cycles={cycles} submit_cpu_q={:.3} submit_offcpu_coarse={:.3} poll_cpu_q={:.3} poll_offcpu_coarse={:.3}",
                sample.encode_user_ms,
                sample.encode_kernel_ms,
                sample.encode_offcpu_ms,
                sample.submit_cpu_ms,
                sample.submit_offcpu_ms,
                sample.poll_cpu_ms,
                sample.poll_offcpu_ms,
            )
            .unwrap();
        } else {
            writeln!(out, "  CPU unsupported").unwrap();
        }
        if let Some(os) = sample.os {
            writeln!(
                out,
                "  OS t={}ms system_busy={:.1}% graphon_cores={:.3} brave_cores={:.3} brave_processes={} thread_wall={:.3} thread_user={:.3} thread_kernel={:.3} thread_offcpu={:.3}",
                os.timestamp_ms,
                os.system_busy_pct,
                os.graphon_cores,
                os.brave_cores,
                os.brave_processes,
                os.thread_wall_ms,
                os.thread_user_ms,
                os.thread_kernel_ms,
                os.thread_offcpu_ms,
            )
            .unwrap();
        } else if sample.os_supported {
            writeln!(out, "  OS pending").unwrap();
        } else {
            writeln!(out, "  OS unsupported").unwrap();
        }
    }
    if full_stages {
        for (index, stage) in report.stages.iter().enumerate() {
            let name = stage_names.get(index).copied().unwrap_or("unknown");
            let status = stage.skip.unwrap_or(if stage.ran { "run" } else { "idle" });
            writeln!(
                out,
                "  STAGE {index:02} {name} cpu={:.3} gpu={:.3} status={status}",
                stage.cpu_ms, stage.gpu_ms,
            )
            .unwrap();
            for (pass_index, label) in stage.sub_passes.iter().enumerate() {
                let gpu = stage.pass_gpu_ms.get(pass_index).copied().unwrap_or(0.0);
                writeln!(out, "    PASS {label} gpu={gpu:.3}").unwrap();
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn render_frame(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    view: &wgpu::TextureView,
    stage_names: &[&str],
    diagnostics: &mut OsDiagnostics,
    log_context: Option<(&str, &str, usize, bool)>,
) -> (Sample, usize, usize) {
    let update_start = Instant::now();
    world.update(1.0 / 60.0);
    // Dynamic-instance A/B: move one ordinary render object every frame,
    // leaving the 11k scatter blades unchanged. No additional GPU buffer is
    // created; extraction emits one TransformChanged event for the object.
    if std::env::var("GRAPHON_SCATTER_PERF_DYNAMIC").as_deref() == Ok("1") {
        if let Some(idx) = world
            .instances
            .iter()
            .position(|o| o.enabled && o.scatter.is_none() && o.grass.is_none())
        {
            let previous = world.instances[idx].instance.transform;
            let moved = glam::Mat4::from_translation(glam::Vec3::new(0.01, 0.0, 0.0)) * previous;
            world.set_world_transform(idx, moved);
            if std::env::var("GRAPHON_SCATTER_PERF_EDITOR_TOUCH").as_deref() == Ok("1") {
                world.touch();
            }
        }
    }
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
    let encode_timer = diagnostics.thread_timer(true);
    let commands = renderer.render_batched(device, queue, &snapshot, view, (WIDTH, HEIGHT), false);
    let encode_ms = encode_start.elapsed().as_secs_f32() * 1000.0;
    let encode_cpu = encode_timer.finish();
    let submit_start = Instant::now();
    let submit_timer = diagnostics.thread_timer(false);
    queue.submit(commands);
    let submit_ms = submit_start.elapsed().as_secs_f32() * 1000.0;
    let submit_cpu = submit_timer.finish();
    renderer.service_gpu_timer(device);
    let poll_start = Instant::now();
    let poll_timer = diagnostics.thread_timer(false);
    let _ = device.poll(wgpu::PollType::Poll);
    let poll_ms = poll_start.elapsed().as_secs_f32() * 1000.0;
    let poll_cpu = poll_timer.finish();
    let os = diagnostics.sample();
    let mut report = renderer.take_frame_report().expect("frame report");
    report.set_main_timing(update_ms, extract_ms);
    report.set_frame_timing(encode_ms, 0.0, submit_ms);
    let prep = renderer.prep_breakdown();
    let encode = renderer.encode_breakdown();
    let stage = |name: &str| {
        stage_names
            .iter()
            .position(|candidate| *candidate == name)
            .and_then(|index| report.stages.get(index))
    };
    let shadow = stage("shadow_csm");
    let shadow_cull_stage = stage("shadow_cull");
    let shadow_pass_gpu = |name: &str| {
        shadow_cull_stage
            .and_then(|stage| {
                stage
                    .sub_passes
                    .iter()
                    .position(|label| label == name)
                    .and_then(|index| stage.pass_gpu_ms.get(index))
            })
            .copied()
            .unwrap_or(0.0)
    };
    let gbuffer = stage("gbuffer");
    let sample = Sample {
        update_ms,
        extract_ms,
        encode_ms,
        prep_ms: report.prep_ms,
        submit_ms,
        poll_ms,
        gpu_ms: report.stages.iter().map(|stage| stage.gpu_ms).sum(),
        encode_user_ms: encode_cpu.user_ms,
        encode_kernel_ms: encode_cpu.kernel_ms,
        encode_offcpu_ms: encode_cpu.offcpu_ms(encode_ms),
        encode_cycles: encode_cpu.cycles,
        submit_cpu_ms: submit_cpu.cpu_ms(),
        submit_offcpu_ms: submit_cpu.offcpu_ms(submit_ms),
        poll_cpu_ms: poll_cpu.cpu_ms(),
        poll_offcpu_ms: poll_cpu.offcpu_ms(poll_ms),
        cpu_supported: encode_cpu.supported && submit_cpu.supported && poll_cpu.supported,
        os_diagnostics: diagnostics.enabled(),
        os_supported: cfg!(windows),
        os,
        encode_setup_ms: encode.setup_ms,
        csm_ms: encode.csm_ms,
        prepare_uniforms_ms: encode.prepare_uniforms_ms,
        upload_finish_ms: encode.upload_finish_ms,
        stages_wall_ms: encode.stages_wall_ms,
        encode_tail_ms: encode.tail_ms,
        frame_uniforms_ms: prep.frame_uniforms_ms,
        scene_assets_ms: prep.scene_assets_ms,
        scene_dynamic_ms: prep.scene_dynamic_ms,
        scene_asset_mesh_sync_ms: prep.scene_asset_mesh_sync_ms,
        scene_asset_texture_sync_ms: prep.scene_asset_texture_sync_ms,
        scene_asset_association_sync_ms: prep.scene_asset_association_sync_ms,
        scene_asset_mesh_updates: prep.scene_asset_mesh_updates,
        scene_asset_texture_updates: prep.scene_asset_texture_updates,
        scene_asset_material_updates: prep.scene_asset_material_updates,
        scene_asset_shader_updates: prep.scene_asset_shader_updates,
        scene_asset_pipeline_resolves: prep.scene_asset_pipeline_resolves,
        scene_asset_records: prep.scene_asset_records,
        scene_asset_dirty_records: prep.scene_asset_dirty_records,
        scene_asset_descriptor_updates: prep.scene_asset_descriptor_updates,
        scene_asset_gpu_upload_bytes: prep.scene_asset_gpu_upload_bytes,
        scene_asset_cache_hits: prep.scene_asset_cache_hits,
        scene_asset_cache_misses: prep.scene_asset_cache_misses,
        cull_data_ms: prep.cull_data_ms,
        gi_key_ms: prep.gi_key_ms,
        gi_build_ms: prep.gi_build_ms,
        gi_upload_ms: prep.gi_upload_ms,
        instance_records_ms: prep.instance_records_ms,
        instance_pack_ms: prep.instance_pack_ms,
        instance_cached_records: prep.instance_cached_records,
        instance_repacked_records: prep.instance_repacked_records,
        instance_total_records: prep.instance_total_records,
        instance_dirty_records: prep.instance_dirty_records,
        instance_cpu_update_ms: prep.instance_cpu_update_ms,
        instance_gpu_memory_bytes: prep.instance_gpu_memory_bytes,
        graph_upload_bytes: prep.graph_upload_bytes,
        graph_upload_ranges: prep.graph_upload_ranges,
        instance_upload_bytes: prep.instance_upload_bytes,
        instance_upload_ranges: prep.instance_upload_ranges,
        instance_resident_bytes: prep.instance_resident_bytes,
        foliage_resident_instances: prep.foliage.counts.instances,
        foliage_resident_bytes: prep.foliage.resident_bytes,
        foliage_uploaded_bytes: prep.foliage.uploaded_bytes,
        foliage_upload_ranges: prep.foliage.upload_ranges,
        foliage_gpu_cull_input_bytes: prep.foliage.gpu_cull_input_bytes,
        foliage_gpu_cull_dispatches: prep.foliage.gpu_cull_dispatches,
        custom_params_ms: prep.custom_params_ms,
        custom_params_upload_bytes: prep.custom_params_upload_bytes,
        custom_params_upload_ranges: prep.custom_params_upload_ranges,
        custom_params_dirty_records: prep.custom_params_dirty_records,
        direct_writes: report.upload_direct_writes,
        direct_bytes: report.upload_direct_bytes,
        direct_large_writes: report.upload_direct_large_writes,
        belt_writes: report.upload_belt_writes,
        belt_bytes: report.upload_belt_bytes,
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
        foliage_shadow_gpu_ms: shadow_pass_gpu("foliage shadow hierarchy"),
        shadow_cull_gpu_ms: shadow_pass_gpu("shadow cull"),
        gbuffer_cpu_ms: gbuffer.map_or(0.0, |stage| stage.cpu_ms),
        gbuffer_gpu_ms: gbuffer.map_or(0.0, |stage| stage.gpu_ms),
    };
    if let Some((variant, camera, frame, full_stages)) = log_context {
        print!(
            "{}",
            encode_debug_log(
                variant,
                camera,
                frame,
                &report,
                prep,
                &sample,
                stage_names,
                full_stages,
            )
        );
    }
    (sample, instances, grass)
}

/// Read back the final offscreen frame for exact cache on/off pixel parity.
fn capture_framebuffer(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::Texture,
    path: &std::path::Path,
) -> Result<(usize, usize), String> {
    let bytes_per_row = (WIDTH * 4 + 255) & !255u32;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("instance cache visual parity readback"),
        size: u64::from(bytes_per_row) * u64::from(HEIGHT),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(HEIGHT),
            },
        },
        wgpu::Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|error| format!("GPU poll: {error:?}"))?;
    rx.recv_timeout(std::time::Duration::from_secs(30))
        .map_err(|error| format!("readback timeout: {error}"))?
        .map_err(|error| format!("readback map: {error:?}"))?;
    let mapped = readback
        .slice(..)
        .get_mapped_range()
        .map_err(|error| format!("readback view: {error:?}"))?;
    let mut bgra = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    for row in 0..HEIGHT as usize {
        let start = row * bytes_per_row as usize;
        bgra.extend_from_slice(&mapped[start..start + (WIDTH * 4) as usize]);
    }
    drop(mapped);
    readback.unmap();
    let nonblack = bgra
        .chunks_exact(4)
        .filter(|pixel| u32::from(pixel[0]) + u32::from(pixel[1]) + u32::from(pixel[2]) > 60)
        .count();
    let nonopaque = bgra.chunks_exact(4).filter(|pixel| pixel[3] < 255).count();
    if nonblack < 10_000 {
        return Err(format!(
            "invalid empty render target: {nonblack} nonblack pixels"
        ));
    }
    std::fs::write(path, &bgra)
        .map_err(|error| format!("write readback {}: {error}", path.display()))?;
    // Inspectable visual artifact without modifying the renderer or shaders.
    let mut rgba = bgra;
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let png_path = path.with_extension("png");
    let file = std::fs::File::create(&png_path)
        .map_err(|error| format!("create {}: {error}", png_path.display()))?;
    let mut png = png::Encoder::new(std::io::BufWriter::new(file), WIDTH, HEIGHT);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    let mut writer = png.write_header().map_err(|error| error.to_string())?;
    writer
        .write_image_data(&rgba)
        .map_err(|error| error.to_string())?;
    Ok((nonblack, nonopaque))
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
    let encode_log = std::env::var("GRAPHON_SCATTER_ENCODE_LOG")
        .ok()
        .filter(|value| !value.is_empty() && value != "0");
    let os_log = std::env::var("GRAPHON_SCATTER_OS_LOG").as_deref() == Ok("1");
    let mut diagnostics = OsDiagnostics::new(os_log);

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
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let stage_names: Vec<_> = graphon_render::default_stages()
        .into_iter()
        .map(|stage| stage.name)
        .collect();

    let registry = AssetRegistry::scan(Path::new(ASSETS_ROOT));
    let base = SceneData::load("assets/scenes/test_terrain.ges", &registry).expect("scene load");
    let gpu_variants = std::env::var("GRAPHON_SCATTER_PERF_GPU").as_deref() == Ok("1");
    let mut variants = if gpu_variants {
        vec![("full", base.clone())]
    } else {
        vec![
            ("full_no_cull", base.clone()),
            ("full", base.clone()),
            ("no_scatter", variant_scene(&base, 0)),
            ("sixteenth", variant_scene(&base, 16)),
            ("quarter", variant_scene(&base, 4)),
        ]
    };
    if gpu_variants {
        // Resolve parent transforms through the actual world hierarchy once.
        // Subsequent measured frames carry only tile descriptors, no points.
        let reference = World::from_scene_in(&base, &registry);
        let transforms: std::collections::HashMap<u64, glam::Mat4> = reference
            .instances
            .iter()
            .map(|object| (object.id, object.instance.transform))
            .collect();
        drop(reference);
        variants.push(("gpu_x1", procedural_variant_scene(&base, &transforms, 1)));
        variants.push(("gpu_x4", procedural_variant_scene(&base, &transforms, 4)));
        variants.push(("gpu_x16", procedural_variant_scene(&base, &transforms, 16)));
    }
    // Stage-9 isolated A/B mode: both runs render exactly the same variant
    // and fixed camera instead of averaging unrelated scene densities.
    let only_variant = std::env::var("GRAPHON_SCATTER_PERF_ONLY_VARIANT").ok();
    let only_camera = std::env::var("GRAPHON_SCATTER_PERF_ONLY_CAMERA").ok();
    let mut runs = Vec::new();
    let mut gpu_csv = String::from(
        "variant,camera,frame,scatter_tile_count,scatter_generated_instances,scatter_generation_gpu_ms,scatter_cpu_update_ms,scatter_gpu_resident_bytes,scatter_cpu_instance_count,scatter_dirty_tiles,scatter_regenerated_tiles,scatter_overflow_count,scatter_generation_dispatches,scatter_active_instances\\n",
    );

    for (variant, scene) in variants {
        if only_variant.as_deref().is_some_and(|only| only != variant) {
            continue;
        }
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
            if only_camera.as_deref().is_some_and(|only| only != camera) {
                continue;
            }
            for _ in 0..warmup_frames {
                render_frame(
                    &mut world,
                    &device,
                    &queue,
                    &mut renderer,
                    &view,
                    &stage_names,
                    &mut diagnostics,
                    None,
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
                let detailed_log =
                    encode_log.as_deref() == Some("1") || encode_log.as_deref() == Some(variant);
                let log_context = (detailed_log || os_log).then_some((
                    variant,
                    camera.as_str(),
                    frame,
                    detailed_log,
                ));
                let (sample, current_instances, current_grass) = render_frame(
                    &mut world,
                    &device,
                    &queue,
                    &mut renderer,
                    &view,
                    &stage_names,
                    &mut diagnostics,
                    log_context,
                );
                instances = current_instances;
                grass = current_grass;
                if gpu_variants {
                    let metric = renderer.procedural_scatter_metrics();
                    assert_eq!(
                        metric.scatter_overflow_count, 0,
                        "GPU scatter must never silently discard candidates"
                    );
                    let gpu_ms = metric
                        .scatter_generation_gpu_ms
                        .map_or_else(|| "unavailable".to_owned(), |value| format!("{value:.6}"));
                    let active = metric
                        .scatter_active_instances
                        .map_or_else(|| "pending".to_owned(), |value| value.to_string());
                    gpu_csv.push_str(&format!(
                        "{variant},{camera},{frame},{},{},{gpu_ms},{:.5},{},{},{},{},{},{},{active}\\n",
                        metric.scatter_tile_count,
                        metric.scatter_generated_instances,
                        metric.scatter_cpu_update_ms,
                        metric.scatter_gpu_resident_bytes,
                        metric.scatter_cpu_instance_count,
                        metric.scatter_dirty_tiles,
                        metric.scatter_regenerated_tiles,
                        metric.scatter_overflow_count,
                        metric.scatter_generation_dispatches,
                    ));
                }
                samples.push(sample);
            }
            if std::env::var("GRAPHON_SCATTER_PERF_CAPTURE").as_deref() == Ok("1") {
                let tag = std::env::var("GRAPHON_SCATTER_PERF_TAG")
                    .unwrap_or_else(|_| "capture".to_owned());
                let path = std::path::PathBuf::from("artifacts/scatter_perf")
                    .join(format!("instance_frame_{tag}_{variant}_{camera}.bgra"));
                std::fs::create_dir_all(path.parent().unwrap()).expect("capture output directory");
                let (lit, nonopaque) = capture_framebuffer(&device, &queue, &target, &path)
                    .expect("GPU framebuffer readback");
                println!(
                    "VISUAL_CAPTURE {} lit={} nonopaque={}",
                    path.display(),
                    lit,
                    nonopaque,
                );
            }
            let rebuilds = samples
                .iter()
                .filter(|sample| sample.gi_proxy_rebuilt)
                .count();
            if encode_log.as_deref() == Some("1")
                || encode_log.as_deref() == Some(variant)
                || os_log
            {
                let encode_p95 = percentile(&samples, 0.95, |sample| sample.encode_ms);
                for (frame, sample) in samples.iter().enumerate() {
                    if sample.encode_ms >= encode_p95 {
                        if os_log {
                            println!(
                                "ENCODE_P95 variant={variant} camera={camera} frame={frame} encode={:.3} threshold={encode_p95:.3} cpu_q={:.3} offcpu_coarse={:.3} poll={:.3}",
                                sample.encode_ms,
                                sample.encode_user_ms + sample.encode_kernel_ms,
                                sample.encode_offcpu_ms,
                                sample.poll_ms,
                            );
                        } else {
                            println!(
                                "ENCODE_P95 variant={variant} camera={camera} frame={frame} encode={:.3} threshold={encode_p95:.3}",
                                sample.encode_ms,
                            );
                        }
                    }
                }
            }
            println!(
                "SUMMARY {variant} {camera}: instances={instances} grass={grass} encode p50={:.3}/p95={:.3} ms, prep p50={:.3}/p95={:.3}, pack p50={:.3}/p95={:.3}, extract p50={:.3}, GI rebuilds={rebuilds}",
                percentile(&samples, 0.50, |sample| sample.encode_ms),
                percentile(&samples, 0.95, |sample| sample.encode_ms),
                percentile(&samples, 0.50, |sample| sample.prep_ms),
                percentile(&samples, 0.95, |sample| sample.prep_ms),
                percentile(&samples, 0.50, |sample| sample.instance_pack_ms),
                percentile(&samples, 0.95, |sample| sample.instance_pack_ms),
                percentile(&samples, 0.50, |sample| sample.extract_ms),
            );
            println!(
                "SUMMARY_UPLOAD {variant} {camera}: belt_writes_p50={} belt_bytes_p50={} direct_large_max={} chunks={}",
                percentile(&samples, 0.50, |sample| sample.belt_writes as f32) as u32,
                percentile(&samples, 0.50, |sample| sample.belt_bytes as f32) as u64,
                samples
                    .iter()
                    .map(|sample| sample.direct_large_writes)
                    .max()
                    .unwrap_or(0),
                renderer
                    .upload_belt_debug()
                    .unwrap_or_else(|| "StagingBelt(off)".into()),
            );
            if os_log {
                println!(
                    "SUMMARY_CPU {variant} {camera}: encode_cpu_q p50={:.3}/p95={:.3}, encode_offcpu_coarse p95={:.3}, poll p50={:.3}/p95={:.3}",
                    percentile(&samples, 0.50, |sample| {
                        sample.encode_user_ms + sample.encode_kernel_ms
                    }),
                    percentile(&samples, 0.95, |sample| {
                        sample.encode_user_ms + sample.encode_kernel_ms
                    }),
                    percentile(&samples, 0.95, |sample| sample.encode_offcpu_ms),
                    percentile(&samples, 0.50, |sample| sample.poll_ms),
                    percentile(&samples, 0.95, |sample| sample.poll_ms),
                );
            }
            if gpu_timing {
                let counted = |sample: &Sample| sample.foliage_shadow_gpu_ms > 0.0;
                let hierarchy_samples = samples.iter().filter(|sample| counted(sample)).count();
                let cull_samples = samples
                    .iter()
                    .filter(|sample| sample.shadow_cull_gpu_ms > 0.0)
                    .count();
                println!(
                    "SUMMARY_SHADOW_GPU {variant} {camera}: hierarchy_valid={hierarchy_samples}/{} hierarchy_p50={:?}ms hierarchy_p95={:?}ms shadow_cull_valid={cull_samples}/{} shadow_cull_p50={:?}ms",
                    samples.len(),
                    positive_percentile(&samples, 0.5, |s| s.foliage_shadow_gpu_ms),
                    positive_percentile(&samples, 0.95, |s| s.foliage_shadow_gpu_ms),
                    samples.len(),
                    positive_percentile(&samples, 0.5, |s| s.shadow_cull_gpu_ms),
                );
            }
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
        "variant;camera;frame;instances;grass;update_ms;extract_ms;encode_ms;prep_ms;submit_ms;gpu_ms;gi_key_ms;gi_build_ms;gi_upload_ms;instance_records_ms;instance_pack_ms;custom_params_ms;direct_writes;direct_bytes;gi_proxy_count;gi_proxy_bytes;gi_proxy_needed;gi_proxy_rebuilt;graph_frustum_culled;graph_instances;shadow_graph_instances;graph_bucket_ms;shadow_cpu_ms;shadow_gpu_ms;gbuffer_cpu_ms;gbuffer_gpu_ms;poll_ms;encode_user_q_ms;encode_kernel_q_ms;encode_offcpu_coarse_ms;encode_cycles;submit_cpu_q_ms;submit_offcpu_coarse_ms;poll_cpu_q_ms;poll_offcpu_coarse_ms;cpu_supported;os_diagnostics;os_supported;os_timestamp_ms;system_busy_pct;graphon_cores;brave_cores;brave_processes;thread_wall_ms;thread_user_ms;thread_kernel_ms;thread_offcpu_ms;encode_setup_ms;csm_ms;prepare_uniforms_ms;upload_finish_ms;stages_wall_ms;encode_tail_ms;frame_uniforms_ms;scene_assets_ms;cull_data_ms;belt_writes;belt_bytes;direct_large_writes;instance_cached_records;instance_repacked_records;graph_upload_bytes;graph_upload_ranges;instance_upload_bytes;instance_upload_ranges;instance_resident_bytes;foliage_resident_instances;foliage_resident_bytes;foliage_uploaded_bytes;foliage_upload_ranges;foliage_gpu_cull_input_bytes;foliage_gpu_cull_dispatches;instance_total_records;instance_dirty_records;instance_cpu_update_ms;instance_gpu_memory_bytes;scene_asset_mesh_sync_ms;scene_asset_texture_sync_ms;scene_asset_mesh_updates;scene_asset_texture_updates;scene_asset_cache_hits;scene_asset_cache_misses;scene_dynamic_ms;scene_asset_association_sync_ms;scene_asset_material_updates;scene_asset_shader_updates;scene_asset_pipeline_resolves;scene_asset_records;scene_asset_dirty_records;scene_asset_descriptor_updates;scene_asset_gpu_upload_bytes;custom_params_upload_bytes;custom_params_upload_ranges;custom_params_dirty_records\n",
    );
    for run in &runs {
        for (frame, sample) in run.samples.iter().enumerate() {
            write!(
                csv,
                "{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{}",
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
                sample.instance_pack_ms,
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
            let cycles = sample
                .encode_cycles
                .map(|cycles| cycles.to_string())
                .unwrap_or_default();
            let os = sample.os.unwrap_or_default();
            let os_timestamp = sample
                .os
                .map(|os| os.timestamp_ms.to_string())
                .unwrap_or_default();
            write!(
                csv,
                ";{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{}",
                sample.poll_ms,
                sample.encode_user_ms,
                sample.encode_kernel_ms,
                sample.encode_offcpu_ms,
                cycles,
                sample.submit_cpu_ms,
                sample.submit_offcpu_ms,
                sample.poll_cpu_ms,
                sample.poll_offcpu_ms,
                sample.cpu_supported,
                sample.os_diagnostics,
                sample.os_supported,
                os_timestamp,
                os.system_busy_pct,
                os.graphon_cores,
                os.brave_cores,
                os.brave_processes,
                os.thread_wall_ms,
                os.thread_user_ms,
                os.thread_kernel_ms,
                os.thread_offcpu_ms,
                sample.encode_setup_ms,
                sample.csm_ms,
                sample.prepare_uniforms_ms,
                sample.upload_finish_ms,
                sample.stages_wall_ms,
                sample.encode_tail_ms,
                sample.frame_uniforms_ms,
                sample.scene_assets_ms,
                sample.cull_data_ms,
                sample.belt_writes,
                sample.belt_bytes,
                sample.direct_large_writes,
            )
            .unwrap();
            writeln!(
                csv,
                ";{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{:.6};{};{:.6};{:.6};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{}",
                sample.instance_cached_records,
                sample.instance_repacked_records,
                sample.graph_upload_bytes,
                sample.graph_upload_ranges,
                sample.instance_upload_bytes,
                sample.instance_upload_ranges,
                sample.instance_resident_bytes,
                sample.foliage_resident_instances,
                sample.foliage_resident_bytes,
                sample.foliage_uploaded_bytes,
                sample.foliage_upload_ranges,
                sample.foliage_gpu_cull_input_bytes,
                sample.foliage_gpu_cull_dispatches,
                sample.instance_total_records,
                sample.instance_dirty_records,
                sample.instance_cpu_update_ms,
                sample.instance_gpu_memory_bytes,
                sample.scene_asset_mesh_sync_ms,
                sample.scene_asset_texture_sync_ms,
                sample.scene_asset_mesh_updates,
                sample.scene_asset_texture_updates,
                sample.scene_asset_cache_hits,
                sample.scene_asset_cache_misses,
                sample.scene_dynamic_ms,
                sample.scene_asset_association_sync_ms,
                sample.scene_asset_material_updates,
                sample.scene_asset_shader_updates,
                sample.scene_asset_pipeline_resolves,
                sample.scene_asset_records,
                sample.scene_asset_dirty_records,
                sample.scene_asset_descriptor_updates,
                sample.scene_asset_gpu_upload_bytes,
                sample.custom_params_upload_bytes,
                sample.custom_params_upload_ranges,
                sample.custom_params_dirty_records,
            )
            .unwrap();
        }
    }
    std::fs::write(&csv_path, csv).expect("CSV write");
    if gpu_variants {
        std::fs::write(
            out.join(format!("scatter_gpu_test_terrain_{tag}.csv")),
            gpu_csv,
        )
        .expect("procedural GPU scatter CSV write");
    }

    let json_path = out.join(format!("scatter_perf_{tag}.json"));
    let mut json = format!(
        "{{\n  \"scene\": \"assets/scenes/test_terrain.ges\",\n  \"warmup_frames\": {warmup_frames},\n  \"measured_frames\": {measured_frames},\n  \"gpu_timing\": {gpu_timing},\n  \"os_diagnostics\": {os_log},\n  \"runs\": [\n"
    );
    for (run_index, run) in runs.iter().enumerate() {
        let samples = &run.samples;
        let rebuilds = samples
            .iter()
            .filter(|sample| sample.gi_proxy_rebuilt)
            .count();
        write!(
            json,
            "    {{\"variant\":\"{}\",\"camera\":\"{}\",\"instances\":{},\"grass\":{},\"gi_rebuilds\":{},\"encode_p50\":{:.6},\"encode_p95\":{:.6},\"prep_p50\":{:.6},\"prep_p95\":{:.6},\"extract_p50\":{:.6},\"extract_p95\":{:.6},\"gpu_p50\":{:.6},\"gpu_p95\":{:.6},\"gi_key_p50\":{:.6},\"instance_records_p50\":{:.6},\"instance_pack_p50\":{:.6},\"instance_pack_p95\":{:.6},\"custom_params_p50\":{:.6},\"direct_bytes_p50\":{},\"belt_bytes_p50\":{},\"direct_large_writes_max\":{},\"graph_frustum_culled_p50\":{},\"graph_instances_p50\":{},\"shadow_graph_instances_p50\":{},\"graph_bucket_ms_p50\":{:.6},\"encode_cpu_q_p50\":{:.6},\"encode_cpu_q_p95\":{:.6},\"encode_offcpu_coarse_p95\":{:.6},\"poll_p95\":{:.6},\"setup_p95\":{:.6},\"stages_wall_p95\":{:.6},\"instance_total_records\":{},\"instance_dirty_p50\":{},\"instance_repacked_p50\":{},\"instance_upload_bytes_p50\":{},\"instance_cpu_update_p50\":{:.6},\"instance_gpu_memory_bytes_p50\":{}}}",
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
            percentile(samples, 0.50, |sample| sample.instance_pack_ms),
            percentile(samples, 0.95, |sample| sample.instance_pack_ms),
            percentile(samples, 0.50, |sample| sample.custom_params_ms),
            percentile(samples, 0.50, |sample| sample.direct_bytes as f32) as u64,
            percentile(samples, 0.50, |sample| sample.belt_bytes as f32) as u64,
            samples
                .iter()
                .map(|sample| sample.direct_large_writes)
                .max()
                .unwrap_or(0),
            percentile(samples, 0.50, |sample| sample.graph_frustum_culled as f32) as u32,
            percentile(samples, 0.50, |sample| sample.graph_instances as f32) as u32,
            percentile(samples, 0.50, |sample| sample.shadow_graph_instances as f32) as u32,
            percentile(samples, 0.50, |sample| sample.graph_bucket_ms),
            percentile(samples, 0.50, |sample| {
                sample.encode_user_ms + sample.encode_kernel_ms
            }),
            percentile(samples, 0.95, |sample| {
                sample.encode_user_ms + sample.encode_kernel_ms
            }),
            percentile(samples, 0.95, |sample| sample.encode_offcpu_ms),
            percentile(samples, 0.95, |sample| sample.poll_ms),
            percentile(samples, 0.95, |sample| sample.encode_setup_ms),
            percentile(samples, 0.95, |sample| sample.stages_wall_ms),
            run.instances,
            percentile(samples, 0.50, |sample| sample.instance_dirty_records as f32) as u32,
            percentile(samples, 0.50, |sample| sample.instance_repacked_records as f32) as u32,
            percentile(samples, 0.50, |sample| sample.instance_upload_bytes as f32) as u64,
            percentile(samples, 0.50, |sample| sample.instance_cpu_update_ms),
            percentile(samples, 0.50, |sample| sample.instance_gpu_memory_bytes as f32) as u64,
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

    // Dedicated pass-level timing file; existing CSV/JSON schemas remain
    // backwards-compatible for third-party scatter performance analyzers.
    let shadow_path = out.join(format!("shadow_gpu_{tag}.csv"));
    let mut shadow_csv = String::from(
        "variant;camera;frame;foliage_shadow_gpu_ms;shadow_cull_gpu_ms;shadow_csm_gpu_ms\n",
    );
    for run in &runs {
        for (frame, sample) in run.samples.iter().enumerate() {
            writeln!(
                shadow_csv,
                "{};{};{};{:.6};{:.6};{:.6}",
                run.variant,
                run.camera,
                frame,
                sample.foliage_shadow_gpu_ms,
                sample.shadow_cull_gpu_ms,
                sample.shadow_gpu_ms,
            )
            .expect("shadow CSV write");
        }
    }
    std::fs::write(&shadow_path, shadow_csv).expect("shadow CSV file");
    println!("saved shadow GPU timings {}", shadow_path.display());
    println!("saved {} and {}", csv_path.display(), json_path.display());
}
