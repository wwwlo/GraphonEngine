//! Смоук split-энкода и native async compute.
//!
//! 1) One-queue A/B (всегда): `render_batched_split` кодирует сегменты кадра
//!    (graphics prefix → debug → compute ssao → независимый mid → tail), а
//!    вызывающий отправляет ВСЕ буферы одним `queue.submit` в каноническом
//!    порядке graphics-очереди. Проверяется эквивалентность одному CB.
//!
//! 2) Native async compute (только `GRAPHON_ASYNC_COMPUTE=1` и реальная
//!    dedicated compute-семья): `render_batched_split_async` кодирует ssao в
//!    `ComputeCommandEncoder`, кадр уходит через `FrameCommands::submit`
//!    (D0 → C0 wait_for F1 → D1 → D2). Финальный кадр сравнивается с legacy
//!    `render_batched` побайтно. Нет dedicated-семьи — печатается явный
//!    `SKIP`, а не успех.
//!
//! Тот же World рендерится параллельно Renderer'ами: legacy `render_batched`,
//! one-queue `render_batched_split` и (когда доступен) native. В stdout —
//! хэши, adapter capability, сегменты и индексы submit'ов. PNG — в artifacts/.
//!
//! Прогон: `cargo run --bin async_compute_smoke` (native:
//! `GRAPHON_ASYNC_COMPUTE=1 WGPU_BACKEND=vulkan`). `GRAPHON_UPLOAD_BELT=1`
//! проверяет upload CB первым; `GRAPHON_SPLIT_SMOKE_FRAMES` — число кадров.

use graphon_app::world::World;
use graphon_render::stage::SegmentKind;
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

fn timing_stats(samples: &mut Vec<f32>) -> (f32, f32, f32) {
    if samples.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    samples.sort_by(f32::total_cmp);
    let mean = samples.iter().sum::<f32>() / samples.len() as f32;
    let percentile = |p: f32| samples[((samples.len() - 1) as f32 * p).round() as usize];
    (mean, percentile(0.5), percentile(0.95))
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

fn create_target(
    device: &wgpu::Device,
    label: &'static str,
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    create_target_sized(device, label, format, WIDTH, HEIGHT)
}

fn create_target_sized(
    device: &wgpu::Device,
    label: &'static str,
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

fn create_readback(device: &wgpu::Device, label: &'static str) -> wgpu::Buffer {
    create_readback_sized(device, label, WIDTH, HEIGHT)
}

fn create_readback_sized(
    device: &wgpu::Device,
    label: &'static str,
    width: u32,
    height: u32,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (width * height * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    })
}

/// Копия кадра в readback-буфер, один submit и синхронный map.
fn read_pixels(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    buffer: &wgpu::Buffer,
) -> Vec<u8> {
    read_pixels_sized(device, queue, texture, buffer, WIDTH, HEIGHT)
}

fn read_pixels_sized(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    buffer: &wgpu::Buffer,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |r| tx.send(r).expect("жив"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("map failed");
    let out = buffer.slice(..).get_mapped_range().expect("map").to_vec();
    buffer.unmap();
    out
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let frames: u32 = std::env::var("GRAPHON_SPLIT_SMOKE_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(12)
        .max(1);

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let adapter_info = adapter.get_info();
    let async_supported = adapter.async_compute_supported();
    let async_requested = graphon_gfx::async_compute_requested();
    println!(
        "ADAPTER name={:?} backend={:?} async_requested={} async_supported={}",
        adapter_info.name, adapter_info.backend, async_requested, async_supported
    );

    // Async-устройство запрашивается только по явному флагу и реальной
    // dedicated compute-семье. Иначе — прежнее одноочередное устройство.
    let descriptor = wgpu::DeviceDescriptor {
        label: Some("async compute smoke"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    };
    let use_async_device = async_requested && async_supported;
    let (device, queue) = if use_async_device {
        pollster::block_on(adapter.request_device_async_compute(&descriptor))
    } else {
        pollster::block_on(adapter.request_device(&descriptor))
    }
    .expect("нет устройства");
    let compute_queue = device.compute_queue();

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer_batched = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let mut renderer_split = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target_batched = create_target(&device, "async compute batched target", format);
    let target_split = create_target(&device, "async compute split target", format);
    let view_batched = target_batched.create_view(&Default::default());
    let view_split = target_split.create_view(&Default::default());
    let readback_batched = create_readback(&device, "async compute batched readback");
    let readback_split = create_readback(&device, "async compute split readback");

    // Native async compute: отдельный Renderer (свой FrameResources) на том же
    // async-устройстве. Сравнение — с legacy render_batched того же кадра.
    let native_available = compute_queue.is_some();
    let mut renderer_native =
        native_available.then(|| Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0));
    let target_native =
        native_available.then(|| create_target(&device, "async compute native target", format));
    let view_native = target_native
        .as_ref()
        .map(|t| t.create_view(&Default::default()));
    let readback_native =
        native_available.then(|| create_readback(&device, "async compute native readback"));
    let mut native_submissions: Option<graphon_render::stage::FrameSubmissions> = None;
    let mut native_segments = Vec::new();
    let mut native_scene_cbs = 0usize;
    let mut native_upload = false;
    let mut native_report_stages = 0usize;

    let mut world = World::new();
    world.set_demo_time(1.15);
    world.update(1.0 / 60.0);

    let stage_count = graphon_render::default_stages().len();
    let mut split_segments = Vec::new();
    let mut split_upload = false;
    let mut split_scene_cbs = 0usize;
    let mut last_split_report = None;
    let perf = std::env::var("GRAPHON_PERF").as_deref() == Ok("1");
    let mut sync_samples = Vec::new();
    let mut native_samples = Vec::new();

    for i in 0..frames {
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);

        // Живой путь: как render_thread (один submit канонических диапазонов).
        let sync_started = std::time::Instant::now();
        let batched = renderer_batched.render_batched(
            &device,
            &queue,
            &snapshot,
            &view_batched,
            (WIDTH, HEIGHT),
            false,
        );
        let _ = renderer_batched.take_frame_report();
        queue.submit(batched);
        if perf {
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            if i >= 8 {
                sync_samples.push(sync_started.elapsed().as_secs_f32() * 1e3);
            }
        }

        // Split-путь: один encoder/CB на сегмент, один submit в каноне.
        let split = renderer_split.render_batched_split(
            &device,
            &queue,
            &snapshot,
            &view_split,
            (WIDTH, HEIGHT),
            false,
        );
        assert!(!split.fallback, "Final-вид обязан идти split-путём");
        assert!(split.is_split(), "split-кадр без сегментов");
        assert_eq!(split.segments.len(), 5, "prefix/debug/compute/mid/tail");
        assert_eq!(
            split.scene.len(),
            split.segments.len(),
            "split v1: один CB на сегмент"
        );
        assert_eq!(
            split.len(),
            split.scene.len() + usize::from(split.upload.is_some()),
            "submit-порядок: upload + scene"
        );
        // Диапазоны обязаны идти подряд и покрывать весь канон: именно в
        // таком порядке CB уходят в одну очередь.
        let mut next = 0usize;
        for segment in &split.segments {
            assert_eq!(segment.range.start, next, "разрыв/перестановка сегментов");
            assert!(!segment.range.is_empty(), "пустой сегмент");
            assert_eq!(
                segment.kind == SegmentKind::Compute,
                segment.label == "compute_ssao",
                "compute-сегмент только ssao"
            );
            next = segment.range.end;
        }
        assert_eq!(next, stage_count, "сегменты не покрывают канон");

        let mut split_report = renderer_split.take_frame_report();
        assert!(
            split_report
                .as_ref()
                .is_some_and(|r| r.stages.len() == stage_count),
            "split-отчёт потерял стадии (кадр {i})"
        );
        if i + 1 == frames {
            split_segments = split.segments.clone();
            split_upload = split.upload.is_some();
            split_scene_cbs = split.scene.len();
            last_split_report = split_report.take();
        }
        // Ровно один submit на кадр — все сегменты в каноническом порядке.
        queue.submit(split.into_command_buffers());
        if perf {
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
        }

        // Native async compute: ssao в ComputeCommandEncoder, кадр через
        // централизованный submit (D0 → C0 wait_for F1 → D1 → D2).
        if let (Some(renderer), Some(compute), Some(view)) = (
            renderer_native.as_mut(),
            compute_queue.as_ref(),
            view_native.as_ref(),
        ) {
            let native_started = std::time::Instant::now();
            let native = renderer.render_batched_split_async(
                &device,
                &queue,
                &snapshot,
                view,
                (WIDTH, HEIGHT),
                false,
                Some(compute),
            );
            // v1: свободный compute-стек намеренно уходит в sync fallback.
            let expect_fallback = !snapshot.free_compute.is_empty();
            if expect_fallback {
                assert!(
                    native.fallback && !native.has_compute(),
                    "free_compute обязан откатиться в sync legacy"
                );
            } else {
                assert!(
                    !native.fallback,
                    "native: Final-вид обязан идти split-путём"
                );
                assert!(native.has_compute(), "native: нет отдельного compute CB");
                assert_eq!(
                    native.scene.len(),
                    native.segments.len() - 1,
                    "native: graphics CB = сегменты без compute"
                );
            }
            if let Some(report) = renderer.take_frame_report() {
                native_report_stages = report.stages.len();
            }
            if i + 1 == frames {
                native_segments = native.segments.clone();
                native_scene_cbs = native.scene.len();
                native_upload = native.upload.is_some();
            }
            let submissions = native
                .submit(&queue, Some(compute))
                .expect("native async compute submit");
            if expect_fallback {
                assert!(!submissions.native, "fallback не должен быть native");
                assert_eq!(submissions.submits, 1, "fallback — один submit");
            } else {
                assert!(submissions.native, "submit не пошёл native-путём");
                assert_eq!(submissions.submits, 4, "D0/C0/D1/D2");
                assert!(submissions.graphics_first.is_some());
                assert!(submissions.compute.is_some());
                assert!(submissions.graphics_mid.is_some());
                assert!(submissions.graphics_tail.is_some());
            }
            native_submissions = Some(submissions);
            if perf {
                let _ = device.poll(wgpu::PollType::wait_indefinitely());
                if i >= 8 {
                    native_samples.push(native_started.elapsed().as_secs_f32() * 1e3);
                }
            }
        }

        let _ = device.poll(wgpu::PollType::Poll);
    }

    let report = last_split_report.expect("отчёт последнего split-кадра");
    assert_eq!(report.stages.len(), stage_count);
    assert_eq!(report.frame_index, frames as u64 - 1);

    let bytes_batched = read_pixels(&device, &queue, &target_batched, &readback_batched);
    let bytes_split = read_pixels(&device, &queue, &target_split, &readback_split);
    let hash_batched = hash128_hex(&bytes_batched);
    let hash_split = hash128_hex(&bytes_split);

    let batched_path = std::path::PathBuf::from("artifacts/async_compute_batched.png");
    let split_path = std::path::PathBuf::from("artifacts/async_compute_split.png");
    write_png(&batched_path, &bytes_batched);
    write_png(&split_path, &bytes_split);

    let segment_desc: Vec<String> = split_segments
        .iter()
        .map(|s| {
            format!(
                "{}:{:?}:{}..{}",
                s.label, s.kind, s.range.start, s.range.end
            )
        })
        .collect();
    println!(
        "RESULT frames={frames} segments={} scene_cbs={split_scene_cbs} upload={} stage_count={stage_count} hash_split={hash_split} hash_batched={hash_batched} match={} segments_desc={} paths={},{}",
        split_segments.len(),
        usize::from(split_upload),
        hash_split == hash_batched,
        segment_desc.join(","),
        split_path.display(),
        batched_path.display(),
    );
    assert_eq!(
        hash_split, hash_batched,
        "split-порядок сегментов не эквивалентен одному CB render_batched"
    );

    // --- Native async compute ---------------------------------------------
    if let (Some(submissions), Some(target), Some(readback), Some(_compute)) = (
        native_submissions.as_ref(),
        target_native.as_ref(),
        readback_native.as_ref(),
        compute_queue.as_ref(),
    ) {
        let bytes_native = read_pixels(&device, &queue, target, readback);
        let hash_native = hash128_hex(&bytes_native);
        let native_path = std::path::PathBuf::from("artifacts/async_compute_native.png");
        write_png(&native_path, &bytes_native);
        let native_desc: Vec<String> = native_segments
            .iter()
            .map(|s| {
                format!(
                    "{}:{:?}:{}..{}",
                    s.label, s.kind, s.range.start, s.range.end
                )
            })
            .collect();
        println!(
            "NATIVE frames={frames} segments={} scene_cbs={native_scene_cbs} upload={} stage_count={stage_count} report_stages={native_report_stages} fallback={} submits={} F1={:?} C0={:?} D1={:?} D2={:?} hash_native={hash_native} hash_legacy={hash_batched} match={} segments_desc={} path={}",
            native_segments.len(),
            usize::from(native_upload),
            !submissions.native,
            submissions.submits,
            submissions.graphics_first,
            submissions.compute,
            submissions.graphics_mid,
            submissions.graphics_tail,
            hash_native == hash_batched,
            native_desc.join(","),
            native_path.display(),
        );
        assert_eq!(
            native_report_stages, stage_count,
            "native-отчёт потерял стадии"
        );
        assert_eq!(
            hash_native, hash_batched,
            "native async compute кадр не эквивалентен legacy render_batched"
        );
        if submissions.native {
            println!("NATIVE OK: native async compute эквивалентен legacy");
        } else {
            println!("NATIVE FALLBACK OK: свободный compute-стек ушёл в sync legacy");
        }
    } else {
        let reason = if !async_requested {
            "GRAPHON_ASYNC_COMPUTE is not 1".to_string()
        } else if !async_supported {
            "adapter has no dedicated compute-only family".to_string()
        } else {
            "device did not expose a compute queue".to_string()
        };
        println!("SKIP native async compute: {reason} (one-queue split A/B passed)");
    }

    if perf {
        let (sync_mean, sync_p50, sync_p95) = timing_stats(&mut sync_samples);
        let (native_mean, native_p50, native_p95) = timing_stats(&mut native_samples);
        println!(
            "PERF frames={frames} sync_mean={sync_mean:.3} sync_p50={sync_p50:.3} sync_p95={sync_p95:.3} native_mean={native_mean:.3} native_p50={native_p50:.3} native_p95={native_p95:.3}"
        );
    }

    // --- Resize exercise (app-order: overlay_view ДО encode) + pixel parity ---
    if let (Some(renderer), Some(compute)) = (renderer_native.as_mut(), compute_queue.as_ref()) {
        let (rw, rh) = (WIDTH / 2, HEIGHT / 2);
        // Ровно как render_thread: overlay_view пересоздаёт таргеты ДО
        // encode_frame, поэтому init/history обязаны ловить поколение ресурсов,
        // а не возврат ensure_size внутри encode.
        let _ = renderer.overlay_view(&device, (rw, rh));
        let _ = renderer_batched.overlay_view(&device, (rw, rh));

        let native_target =
            create_target_sized(&device, "async compute resize native", format, rw, rh);
        let legacy_target =
            create_target_sized(&device, "async compute resize legacy", format, rw, rh);
        let native_view = native_target.create_view(&Default::default());
        let legacy_view = legacy_target.create_view(&Default::default());
        let native_readback = create_readback_sized(&device, "resize native readback", rw, rh);
        let legacy_readback = create_readback_sized(&device, "resize legacy readback", rw, rh);

        let snapshot = world.extract(rw as f32 / rh as f32, FOV_DEG, NEAR, FAR);
        let resized = renderer.render_batched_split_async(
            &device,
            &queue,
            &snapshot,
            &native_view,
            (rw, rh),
            false,
            Some(compute),
        );
        let expect_fallback = !snapshot.free_compute.is_empty();
        if expect_fallback {
            assert!(resized.fallback, "free_compute обязан дать sync fallback");
        } else {
            assert!(
                !resized.fallback,
                "resize: Final-вид обязан идти split-путём"
            );
            assert!(resized.has_compute(), "resize: нет отдельного compute CB");
        }
        let submissions = resized
            .submit(&queue, Some(compute))
            .expect("resize async submit");
        if !expect_fallback {
            assert!(submissions.native, "resize submit не native");
        }
        // Legacy baseline: тот же размер, тот же снапшот, тот же pre-resize
        // overlay_view. Сравнение финального изображения побайтно.
        let legacy = renderer_batched.render_batched(
            &device,
            &queue,
            &snapshot,
            &legacy_view,
            (rw, rh),
            false,
        );
        let legacy_index = queue.submit(legacy);
        // Wait по graphics-хвосту: native D2 уже ждёт C0 по shared ssao,
        // legacy submit идёт за ним на той же очереди.
        device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(legacy_index),
                timeout: Some(std::time::Duration::from_secs(30)),
            })
            .expect("poll wait после resize");

        let bytes_native =
            read_pixels_sized(&device, &queue, &native_target, &native_readback, rw, rh);
        let bytes_legacy =
            read_pixels_sized(&device, &queue, &legacy_target, &legacy_readback, rw, rh);
        let hash_native = hash128_hex(&bytes_native);
        let hash_legacy = hash128_hex(&bytes_legacy);
        assert_eq!(
            hash_native, hash_legacy,
            "resize: native async compute не эквивалентен legacy render_batched"
        );
        println!(
            "RESIZE frames={frames} size={rw}x{rh} fallback={} submits={} hash_native={hash_native} hash_legacy={hash_legacy} match=true",
            !submissions.native,
            submissions.submits,
        );
    }
}
