//! A/B upload-ring: живой render_batched путь, одинаковый кадр с belt on/off.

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

fn timing_stats(samples: &mut Vec<f32>) -> (f32, f32, f32) {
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
    let belt = std::env::var("GRAPHON_UPLOAD_BELT").as_deref() == Ok("1");
    let frames: u32 = std::env::var("GRAPHON_UPLOAD_SMOKE_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(16)
        .max(1);

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("upload belt smoke"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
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

    let mut world = World::new();
    world.set_demo_time(1.15);
    world.update(1.0 / 60.0);
    let mut prep_samples = Vec::new();
    let mut encode_samples = Vec::new();
    let mut belt_writes = 0u64;
    let mut direct_writes = 0u64;
    for i in 0..frames {
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let started = std::time::Instant::now();
        let commands = renderer.render_batched(
            &device,
            &queue,
            &snapshot,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        );
        let encode_ms = started.elapsed().as_secs_f32() * 1e3;
        queue.submit(commands);
        if i >= 8 {
            encode_samples.push(encode_ms);
        }
        if let Some(report) = renderer.take_frame_report() {
            belt_writes += u64::from(report.upload_belt_writes);
            direct_writes += u64::from(report.upload_direct_writes);
            if i >= 8 {
                prep_samples.push(report.prep_ms);
            }
        }
        let _ = device.poll(wgpu::PollType::Poll);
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

    let mode = if belt { "on" } else { "off" };
    let path = std::path::PathBuf::from(format!("artifacts/upload_belt_{mode}.png"));
    write_png(&path, &bytes);
    if belt {
        assert!(belt_writes > 0, "GRAPHON_UPLOAD_BELT=1 превратился в no-op");
    } else {
        assert_eq!(belt_writes, 0, "belt выключен, записей через него нет");
    }
    let chunks = renderer
        .upload_belt_debug()
        .unwrap_or_else(|| "StagingBelt(off)".into());
    if belt {
        assert!(
            chunk_total(&chunks) <= 4,
            "chunks не возвращаются в кольцо: {chunks}"
        );
    }
    let (prep_mean, prep_p50, prep_p95) = timing_stats(&mut prep_samples);
    let (encode_mean, encode_p50, encode_p95) = timing_stats(&mut encode_samples);
    println!(
        "RESULT belt={mode} frames={frames} hash128={} belt_writes={belt_writes} direct_writes={direct_writes} prep_mean={prep_mean:.4} prep_p50={prep_p50:.4} prep_p95={prep_p95:.4} encode_mean={encode_mean:.4} encode_p50={encode_p50:.4} encode_p95={encode_p95:.4} chunks={chunks} path={}",
        hash128_hex(&bytes),
        path.display()
    );
}
