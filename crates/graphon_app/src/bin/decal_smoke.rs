//! Headless-смоук декалей (50e): демо-сцена рендерится дважды — с декалями
//! и с очищенным `world.decals`, финальные кадры диффятся на CPU. Отличия
//! (области декалей) — пасс жив и пишет в GBuffer; PNG обоих кадров и
//! дифф-карта пишутся в artifacts/ (A/B-прогоны глазами).
//!
//! Прогон: `cargo run --bin decal_smoke` из корня репо. Код возврата 0 —
//! декали влияют на кадр, 1 — кадры совпали (регрессия пасса).

use std::sync::mpsc;

use graphon_app::world::World;
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
/// Порог значимого отличия пикселя (сумма |ΔRGB|): шум TAA-сходимости ниже.
const PIXEL_DIFF: i32 = 12;
/// Минимум отличившихся пикселей: 3 пятна + листва занимают тысячи.
const MIN_DIFF_PIXELS: usize = 1000;

/// 9 кадров (8 прогрев TAA + сохраняемый): последний копируется в readback.
fn render_frames(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
    target: &wgpu::Texture,
    readback: &wgpu::Buffer,
) {
    for i in 0..9 {
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let commands = renderer.render(
            device,
            queue,
            &snapshot,
            target_view,
            (WIDTH, HEIGHT),
            false,
        );
        if i + 1 < 9 {
            queue.submit([commands]);
            continue;
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: readback,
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
}

/// Чтение readback-буфера в RGBA-байты.
fn read_pixels(device: &wgpu::Device, readback: &wgpu::Buffer) -> Vec<u8> {
    let (tx, rx) = mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            tx.send(result).expect("приёмник жив");
        });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("map failed");
    let data = readback
        .slice(..)
        .get_mapped_range()
        .expect("map failed")
        .to_vec();
    readback.unmap();
    data
}

fn write_png(path: &std::path::Path, rgba: &[u8]) {
    let mut flat = Vec::with_capacity(WIDTH as usize * HEIGHT as usize * 3);
    for px in rgba.chunks_exact(4) {
        flat.extend_from_slice(&px[..3]);
    }
    image_save_rgb(path, &flat);
}

/// PNG-писатель без зависимостей (как в screenshot.rs — zune/png).
fn image_save_rgb(path: &std::path::Path, rgb: &[u8]) {
    let file = std::fs::File::create(path).expect("png file");
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), WIDTH, HEIGHT);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("png header");
    writer.write_image_data(rgb).expect("png data");
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("decal smoke device"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("decal smoke target"),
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
        label: Some("decal smoke readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    // Кадр A: декали сцены (демо: 3 цветных пятна + листва .gdm).
    let mut world = World::new();
    let decals_on = world.decals.len();
    render_frames(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
    let on = read_pixels(&device, &readback);

    // Кадр B: декали убраны — тот же мир, та же камера.
    let mut world = World::new();
    world.decals.clear();
    render_frames(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
    let off = read_pixels(&device, &readback);

    let out_dir = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out_dir).expect("artifacts/");
    write_png(&out_dir.join("decal_smoke_on.png"), &on);
    write_png(&out_dir.join("decal_smoke_off.png"), &off);

    let mut diff_px = 0usize;
    let mut diff_map = Vec::with_capacity(on.len() / 4 * 3);
    for (a, b) in on.chunks_exact(4).zip(off.chunks_exact(4)) {
        let d = (a[0] as i32 - b[0] as i32).abs()
            + (a[1] as i32 - b[1] as i32).abs()
            + (a[2] as i32 - b[2] as i32).abs();
        if d > PIXEL_DIFF {
            diff_px += 1;
            diff_map.extend_from_slice(&[255, 255, 255]);
        } else {
            diff_map.extend_from_slice(&[0, 0, 0]);
        }
    }
    image_save_rgb(&out_dir.join("decal_smoke_diff.png"), &diff_map);

    log::info!(
        "decal_smoke: декалей в сцене {decals_on}, отличившихся пикселей {diff_px} (порог {MIN_DIFF_PIXELS})"
    );
    if decals_on == 0 {
        log::error!("в сцене нет декалей — смок ничего не проверяет");
        std::process::exit(1);
    }
    if diff_px < MIN_DIFF_PIXELS {
        log::error!("кадры с декалями и без совпадают — decals-пасс не влияет на картинку");
        std::process::exit(1);
    }
    log::info!("decal_smoke: OK — artifacts/decal_smoke_{{on,off,diff}}.png");
}
