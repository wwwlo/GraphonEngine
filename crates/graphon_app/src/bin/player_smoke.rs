//! Смоук плеера (Б1): N кадров Play на стартовой сцене проекта без окна —
//! проверяет игровой путь загрузки (project.gproj → start_scene → runtime-
//! форматы) и то, что симуляция с вводом не падает и рендерит непустой
//! кадр. Запуск из корня репозитория:
//! `cargo run -p graphon_app --bin player_smoke` (или с GRAPHON_SCENE=путь).

use std::sync::mpsc;

use graphon_app::world::World;
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // Тот же выбор сцены, что у плеера: World::new читает GRAPHON_SCENE /
    // демо, дальше стартовая сцена project.gproj.
    let mut world = World::new();
    graphon_app::app::load_start_scene(&mut world);
    if let Some(err) = &world.scene_load_error {
        log::warn!("сцена: {err}");
    }

    // Play: снимок не нужен (смоук один заход), симуляция — как в App.
    world.start_play();

    let frames: u32 = std::env::var("GRAPHON_SMOKE_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(90);

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("player_smoke device"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("player_smoke target"),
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
        label: Some("player_smoke readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let aspect = WIDTH as f32 / HEIGHT as f32;
    let mut input = graphon_app::input::InputState::default();
    // Скрипт ввода: полкдурации идём вперёд, затем оглядываемся — кадр
    // обязан меняться (и мир, и история TAA).
    let mut last_commands = None;
    for i in 0..frames {
        input.move_forward = if i < frames / 2 { 1.0 } else { 0.0 };
        if i == frames / 2 {
            input.look.0 += 220.0; // резкий доворот: репроекция, сцена смещается
        }
        world.play_update(&input, 1.0 / 60.0);
        world.update(1.0 / 60.0);
        input.end_frame();
        let (vfov, vnear, vfar) = world.view_params();
        let snapshot = world.extract(aspect, vfov, vnear, vfar);
        let commands = renderer.render(&device, &queue, &snapshot, &target_view, (WIDTH, HEIGHT), false);
        queue.submit([commands]);
        last_commands = Some(i);
    }
    let _ = last_commands;

    // Читаем последний кадр: копия в буфер → map → PNG + sanity-проверка.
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

    let (tx, rx) = mpsc::channel();
    readback.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        tx.send(r).expect("приёмник жив");
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("map failed");
    let data = readback.slice(..).get_mapped_range().expect("map failed");

    // Sanity: кадр не пустой/чёрный — разброс яркости по выборке есть.
    let (mut mn, mut mx) = (u8::MAX, u8::MIN);
    for px in data.chunks_exact(4) {
        let luma = px[2]; // B: формат Bgra8
        mn = mn.min(luma);
        mx = mx.max(luma);
    }
    assert!(
        mx.saturating_sub(mn) > 12,
        "кадр однотонный ({mn}..{mx}) — рендер или сцена сломаны"
    );

    let out_dir = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out_dir).expect("artifacts/");
    let path = out_dir.join("player_smoke.png");
    write_png(&path, &data);
    drop(data);
    readback.unmap();

    log::info!(
        "player_smoke: {} кадров Play, luma {mn}..{mx} — {}",
        frames,
        path.display()
    );
}

fn write_png(path: &std::path::Path, rgba_bgra: &[u8]) {
    // Целевой формат — Bgra8UnormSrgb: свапаем B и R.
    let mut rgba = rgba_bgra.to_vec();
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let file = std::fs::File::create(path).expect("создать файл");
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), WIDTH, HEIGHT);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("png header");
    writer.write_image_data(&rgba).expect("png данные");
}
