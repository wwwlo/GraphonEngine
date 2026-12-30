//! Смоук плеера (Б1): N кадров Play на стартовой сцене проекта без окна —
//! проверяет игровой путь загрузки (project.gproj → start_scene → runtime-
//! форматы) и то, что симуляция с вводом не падает и рендерит непустой
//! кадр. Запуск из корня репозитория:
//! `cargo run -p graphon_app --bin player_smoke` (или с GRAPHON_SCENE=путь).

use std::path::Path;
use std::sync::mpsc;

use graphon_app::behavior_graph::BgHost;
use graphon_app::world::World;
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // Loose-моды в смоуке: база — repo assets (CWD), моды — GRAPHON_MODS.
    if let Ok(dir) = std::env::var("GRAPHON_MODS") {
        let report = graphon_app::mods::init_smoke(Path::new("assets"), Path::new(&dir));
        report.log();
    }

    // Тот же выбор сцены, что у плеера: World::new читает GRAPHON_SCENE /
    // демо, дальше стартовая сцена project.gproj.
    let mut world = World::new();
    let fps_assert = std::env::var_os("GRAPHON_FPS_ASSERT").is_some();
    if fps_assert && std::env::var_os("GRAPHON_SCENE").is_none() {
        world.project.start_scene = Some(graphon_app::scene::GesRef {
            uid: 0,
            path: "scenes/target_smoke.ges".into(),
        });
    }
    graphon_app::app::load_start_scene(&mut world);
    if let Some(err) = &world.scene_load_error {
        log::warn!("сцена: {err}");
    }
    let fps_player = fps_assert.then(|| {
        BgHost::find_by_tag(&world, "player", false)
            .into_iter()
            .next()
            .expect("FPS smoke: в target_smoke.ges нет сущности с тегом player")
    });

    // Play: снимок не нужен (смоук один заход), симуляция — как в App.
    world.start_play();

    let checkpoint = std::env::var_os("GRAPHON_SMOKE_SAVE");
    if let Some(path) = &checkpoint {
        let save = graphon_app::world::SaveFile::load(Path::new(&path)).expect("read checkpoint");
        world.apply_save(&save).expect("restore checkpoint");
    }
    if let Some(ui) = world.ui.borrow_mut().as_mut() {
        ui.set_viewport([WIDTH as f32, HEIGHT as f32]);
        assert!(
            ui.sync_item_templates().0.is_empty(),
            "invalid item templates"
        );
    }

    let frames: u32 = std::env::var("GRAPHON_SMOKE_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(if fps_assert { 150 } else { 90 });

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
    let player_position =
        |world: &World| fps_player.and_then(|id| BgHost::entity_position(world, id));
    // Скрипт ввода: полкдурации идём вперёд, затем оглядываемся — кадр
    // обязан меняться (и мир, и история TAA).
    let mut last_commands = None;
    let mut fps_start = None;
    let mut fps_walked = None;
    let mut fps_peak = f32::MIN;
    let mut fps_camera_before_look = None;
    for i in 0..frames {
        if fps_assert {
            input.move_forward = if (30..60).contains(&i) { 1.0 } else { 0.0 };
            input.set_action("jump", i == 75);
            if i == 110 {
                input.look.0 += 220.0;
            }
        } else if checkpoint.is_none() {
            input.move_forward = if i < frames / 2 { 1.0 } else { 0.0 };
            if i == frames / 2 {
                input.look.0 += 220.0; // резкий доворот: репроекция, сцена смещается
            }
        }
        if i == 30 {
            fps_start = player_position(&world);
            fps_peak = fps_start.map_or(f32::MIN, |p| p.y);
        }
        if i == 100 {
            fps_camera_before_look = world
                .play_source_camera()
                .map(|camera| camera.transform.z_axis.normalize());
        }
        world.play_update(&input, 1.0 / 60.0);
        world.update(1.0 / 60.0);
        if i == 60 {
            fps_walked = player_position(&world);
        }
        if fps_assert && i >= 75 {
            if let Some(pos) = player_position(&world) {
                fps_peak = fps_peak.max(pos.y);
            }
        }
        input.end_frame();
        let (vfov, vnear, vfar) = world.view_params();
        let snapshot = world.extract(aspect, vfov, vnear, vfar);
        let commands = renderer.render(
            &device,
            &queue,
            &snapshot,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        );
        queue.submit([commands]);
        last_commands = Some(i);
    }
    let _ = last_commands;

    if fps_assert {
        let start = fps_start.expect("FPS smoke: стартовая позиция игрока");
        let walked = fps_walked.expect("FPS smoke: позиция после ходьбы");
        let distance = glam::Vec2::new(walked.x - start.x, walked.z - start.z).length();
        assert!(
            distance > 0.5,
            "FPS smoke: игрок не прошёл вперёд, {distance}"
        );
        assert!(
            fps_peak > start.y + 0.3,
            "FPS smoke: прыжок не поднял игрока"
        );
        let before = fps_camera_before_look.expect("FPS smoke: камера до mouse look");
        let after = world
            .play_source_camera()
            .expect("FPS smoke: активная камера")
            .transform
            .z_axis
            .normalize();
        assert!(
            before.dot(after) < 0.99,
            "FPS smoke: mouse look не повернул камеру"
        );
        let player = player_position(&world).expect("FPS smoke: сущность игрока");
        let eye = world
            .play_source_camera()
            .expect("FPS smoke: активная камера")
            .transform
            .w_axis
            .truncate();
        let expected = player + glam::Vec3::new(0.0, 0.85, 0.0);
        assert!(
            eye.distance(expected) < 0.12,
            "FPS smoke: глаза {eye}, ожидалось {expected}"
        );
        log::info!(
            "player_smoke: FPS move={distance:.3}, jump={:.3}",
            fps_peak - start.y
        );
    }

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
