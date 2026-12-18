//! A/B upload-ring: живой render_batched путь, одинаковый кадр с belt on/off.
//! `GRAPHON_UPLOAD_SMOKE_SCENE=assets/scenes/test_terrain.ges` включает проверку
//! крупных uploads и сравнение числа chunks между drained-чекпоинтами.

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

fn hash128_hex(data: &[u8]) -> String {
    let mut h1 = 0xcbf29ce484222325u64;
    let mut h2 = 0x9e3779b97f4a7c15u64;
    for (i, b) in data.iter().enumerate() {
        h1 ^= *b as u64;
        h1 = h1.wrapping_mul(0x100000001b3);
        h2 ^= (*b as u64).wrapping_add(i as u64);
        h2 = h2.rotate_left(5).wrapping_mul(0x100000001b3);
    }
    format!("{h1:016x}{h2:016x}")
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

fn timing_stats(samples: &mut [f32]) -> (f32, f32, f32) {
    if samples.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    samples.sort_by(f32::total_cmp);
    let mean = samples.iter().sum::<f32>() / samples.len() as f32;
    let percentile = |p: f32| samples[((samples.len() - 1) as f32 * p).round() as usize];
    (mean, percentile(0.5), percentile(0.95))
}

fn chunk_total(debug: &str) -> usize {
    ["active_chunks: ", "closed_chunks: ", "free_chunks: "]
        .iter()
        .map(|label| {
            let start = debug.find(label).expect("chunk label") + label.len();
            let tail = &debug[start..];
            let end = tail
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(tail.len());
            tail[..end].parse::<usize>().expect("chunk count")
        })
        .sum()
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let scene_path = std::env::var("GRAPHON_UPLOAD_SMOKE_SCENE").ok();
    let frames: u32 = std::env::var("GRAPHON_UPLOAD_SMOKE_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(16)
        .max(2);

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("upload belt smoke"),
        required_features: wgpu::Features::TEXTURE_COMPRESSION_BC | wgpu::Features::TIMESTAMP_QUERY,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    println!(
        "ADAPTER {:?} limits={}",
        adapter.get_info(),
        device.limits().max_sampled_textures_per_shader_stage
    );
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let belt = renderer.upload_belt_debug().is_some();
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("upload belt target"),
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
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("upload belt readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut world = if let Some(path) = scene_path.as_deref() {
        let registry = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
        let text = std::fs::read_to_string(path).expect("scene read");
        let scene = SceneData::from_ges_str(&text, &registry).expect("scene parse");
        let mut world = World::from_scene_in(&scene, &registry);
        world.apply_editor_camera_prefs(&SceneCameraPrefs {
            free_cam: true,
            pos: [98.57809, 1.8020581, -61.08343],
            yaw: -1.4080228,
            pitch: 0.13101357,
            orbit_radius: 281.6,
            orbit_height: 153.6,
            orbit_target: [0.0; 3],
            orbit_yaw: 0.0,
        });
        world
    } else {
        World::new()
    };
    if let Ok(n) = std::env::var("PROBE_POOLS") {
        use graphon_render::textures::{
            NativeTextureFormat, NativeTextureMip, NativeTexturePayload,
        };
        let lib = std::sync::Arc::make_mut(&mut world.textures);
        for i in 1..=n.parse::<u32>().unwrap() {
            let id = lib.push(format!("probe_{i}"), &[0, 0, 0, 255], 1, 1);
            lib.set_native_texture(
                id,
                Some(NativeTexturePayload {
                    format: NativeTextureFormat::Bc1,
                    srgb: true,
                    mips: vec![NativeTextureMip {
                        width: 4 * i,
                        height: 4,
                        bytes: vec![0; 8 * i as usize],
                    }],
                }),
            )
            .unwrap();
        }
    }
    world.ui_doc = Some("ui/upload_belt_smoke.gui".into());
    world
        .apply_ui_source_str(
            "ui/upload_belt_smoke.gui",
            r#"
version: 1
elements:
  - name: upload_belt_probe
    transform: { anchor_min: [0, 0], anchor_max: [1, 1], offsets: [0, 0, 0, 0] }
    components:
      - panel: { color: [0.01, 0.01, 0.015, 0.45] }
"#,
        )
        .expect("upload belt UI");
    if let Some(rt) = world.ui.borrow_mut().as_mut() {
        rt.set_viewport([WIDTH as f32, HEIGHT as f32]);
    }
    world.set_demo_time(1.15);
    world.update(1.0 / 60.0);
    graphon_render::gpu_timer::set_gpu_timing(true);
    let mut prep_samples = Vec::new();
    let mut encode_samples = Vec::new();
    let mut belt_writes = 0u64;
    let mut belt_bytes = 0u64;
    let mut direct_writes = 0u64;
    let mut direct_large_writes = 0u64;
    let mut first_uploads = (0u32, 0u32);
    let mut steady_uploads = (0u32, 0u32);
    for i in 0..frames {
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        if i == 0 {
            let ui = snapshot.ui.as_ref().expect("UI snapshot");
            assert!(
                ui.changed && !ui.verts.is_empty() && !ui.indices.is_empty(),
                "первый UI-кадр должен реально загружать VB/IB"
            );
        } else if let Some(ui) = snapshot.ui.as_ref() {
            assert!(!ui.changed, "probe UI должен оставаться неизменным");
        }
        let started = std::time::Instant::now();
        let commands = renderer.render_batched(
            &device,
            &queue,
            &snapshot,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        );
        if i == 6 {
            println!(
                "BUDGET {} {:?}",
                graphon_render::resources::texture_descriptor_table::native_pool_slots(&device),
                renderer.material_texture_memory()
            );
        }
        let encode_ms = started.elapsed().as_secs_f32() * 1e3;
        queue.submit(commands);
        renderer.service_gpu_timer(&device);
        if i >= 8 {
            encode_samples.push(encode_ms);
        }
        if let Some(report) = renderer.take_frame_report() {
            let p = report.prep_parts;
            println!(
                "SYNC {i} {} {} {} {}",
                p.scene_asset_texture_updates,
                p.scene_asset_descriptor_updates,
                p.scene_asset_gpu_upload_bytes,
                p.scene_asset_texture_sync_ms
            );
            belt_writes += u64::from(report.upload_belt_writes);
            belt_bytes += report.upload_belt_bytes;
            direct_writes += u64::from(report.upload_direct_writes);
            direct_large_writes += u64::from(report.upload_direct_large_writes);
            let current = (report.upload_belt_writes, report.upload_direct_writes);
            if i == 0 {
                first_uploads = current;
            } else if i == 1 {
                steady_uploads = current;
            }
            if i >= 8 {
                println!(
                    "FRAME {i} {} {} {}",
                    report.prep_ms,
                    encode_ms,
                    report.stages.iter().map(|s| s.gpu_ms).sum::<f32>()
                );
                prep_samples.push(report.prep_ms);
            }
        }
        let _ = device.poll(wgpu::PollType::Poll);
    }

    // Во время map-callback chunks не числятся ни в active/closed/free. Поэтому
    // сравниваем полный набор только после drain, до и после steady-кадров.
    let mut chunks_stable = false;
    let before = belt.then(|| {
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        chunk_total(&renderer.upload_belt_debug().expect("belt"))
    });
    for _ in 0..8 {
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let commands = renderer.render_batched(
            &device,
            &queue,
            &snapshot,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        );
        queue.submit(commands);
        renderer.service_gpu_timer(&device);
        let _ = device.poll(wgpu::PollType::Poll);
    }
    if let Some(before) = before {
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        let after = chunk_total(&renderer.upload_belt_debug().expect("belt"));
        chunks_stable = before == after;
        assert!(
            chunks_stable,
            "steady-кадры продолжили выделять chunks: {before} → {after}"
        );
    }

    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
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
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |r| tx.send(r).expect("жив"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("map failed");
    let bytes = readback.slice(..).get_mapped_range().expect("map").to_vec();
    readback.unmap();

    let mode = if !belt {
        "off"
    } else if std::env::var("GRAPHON_UPLOAD_BELT").as_deref() == Ok("large") {
        "on_large"
    } else {
        "on_all"
    };
    let path = std::path::PathBuf::from(format!("artifacts/native_addressing/frame_{mode}.png"));
    write_png(&path, &bytes);
    if belt {
        assert!(belt_writes > 0, "belt включён, но записей через него нет");
    } else {
        assert_eq!(belt_writes, 0, "belt выключен, записей через него нет");
    }
    let chunks = renderer
        .upload_belt_debug()
        .unwrap_or_else(|| "StagingBelt(off)".into());
    if belt {
        if scene_path.is_some() {
            assert!(
                belt_bytes >= 1024 * 1024,
                "крупная сцена не создала belt-uploads: {belt_bytes}"
            );
            assert_eq!(
                direct_large_writes, 0,
                "крупные записи всё ещё идут через direct"
            );
        }
        assert!(
            chunks_stable,
            "набор chunks изменился между drained-чекпоинтами"
        );
    } else if scene_path.is_some() {
        assert!(
            direct_large_writes > 0,
            "крупная сцена не проверяет direct-путь"
        );
    }
    let (prep_mean, prep_p50, prep_p95) = timing_stats(&mut prep_samples);
    let (encode_mean, encode_p50, encode_p95) = timing_stats(&mut encode_samples);
    let first_extra_belt_writes = first_uploads.0.saturating_sub(steady_uploads.0);
    let first_extra_direct_writes = first_uploads.1.saturating_sub(steady_uploads.1);
    // Во встроенном World два first-only upload'а сцены; переведённый UI добавляет
    // ровно VB+IB. Для внешних сцен допускаем их дополнительные first-only записи.
    let expected_first_extra = 4;
    let (actual, route) = match mode {
        "on_all" => (first_extra_belt_writes, "belt"),
        _ => (first_extra_direct_writes, "direct"),
    };
    if scene_path.is_none() {
        assert_eq!(
            actual, expected_first_extra,
            "UI VB/IB не попали в ожидаемый {route}-маршрут либо изменился набор first-only upload'ов World"
        );
    } else {
        assert!(
            actual >= expected_first_extra,
            "UI VB/IB не попали в ожидаемый {route}-маршрут: {actual}"
        );
    }
    println!(
        "RESULT belt={mode} frames={frames} hash128={} belt_writes={belt_writes} belt_bytes={belt_bytes} direct_writes={direct_writes} direct_large_writes={direct_large_writes} first_extra_belt_writes={first_extra_belt_writes} first_extra_direct_writes={first_extra_direct_writes} chunks_stable={chunks_stable} prep_mean={prep_mean:.4} prep_p50={prep_p50:.4} prep_p95={prep_p95:.4} encode_mean={encode_mean:.4} encode_p50={encode_p50:.4} encode_p95={encode_p95:.4} chunks={chunks} path={}",
        hash128_hex(&bytes),
        path.display()
    );
}
