//! След temporal-накопителя webray («остаточное изображение»): статическая
//! камера, первый объект сцены переносится по X, снятия после переноса.
//! Две конфигурации:
//!   user — снимок editor_settings.yaml на 2026-10-14: накопление кадров,
//!          temporal, денойз, TAA, теневой TAA — ВСЁ выключено;
//!   def  — дефолты load.rs: накопление + temporal + денойз, кап 1000.
//! Метрика: маска = пиксели, изменившиеся между P0 (до переноса) и P∞;
//! RMSE(mask, P_k, P∞) по k — затухание следа. PNG в artifacts/pt_trail_*
//! (прогон глазами). Прогон: `cargo run --bin pt_trail_smoke` из корня.

use std::sync::mpsc;

use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::{GiMode, World};
use graphon_render::Renderer;

const WIDTH: u32 = 640; // bytes_per_row = 2560, кратно 256 (требование COPY)
const HEIGHT: u32 = 360;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
const DEFAULT_SCENE: &str = "assets/scenes/test_custom_lighting.ges";
const EYE: [f32; 3] = [0.0, 6.0, 11.0];
const LOOK: [f32; 3] = [0.0, 1.0, 0.0];

fn render_one(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
    target: &wgpu::Texture,
    readback: &wgpu::Buffer,
) -> Vec<u8> {
    let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    let commands = renderer.render(
        device,
        queue,
        &snapshot,
        target_view,
        (WIDTH, HEIGHT),
        false,
    );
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

/// N кадров без чтения (прогрев/пропуск).
fn skip_frames(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
    n: u32,
) {
    for _ in 0..n {
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let commands = renderer.render(
            device,
            queue,
            &snapshot,
            target_view,
            (WIDTH, HEIGHT),
            false,
        );
        queue.submit([commands]);
    }
}

fn write_png(name: &str, bgra: &[u8]) {
    let mut flat = Vec::with_capacity(bgra.len() / 4 * 3);
    for px in bgra.chunks_exact(4) {
        flat.extend_from_slice(&[px[2], px[1], px[0]]);
    }
    let path = std::path::Path::new("artifacts").join(format!("pt_trail_{name}.png"));
    let file = std::fs::File::create(&path).expect("png file");
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), WIDTH, HEIGHT);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("png header");
    writer.write_image_data(&flat).expect("png data");
    println!("    → {}", path.display());
}

/// Маска «старый + новый силуэт»: пиксели, заметно изменившиеся между
/// P0 (объект слева) и P∞ (объект справа, сошёлся).
fn diff_mask(a: &[u8], b: &[u8], thr: u8) -> Vec<bool> {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .map(|(x, y)| {
            (abs_diff(x[0], y[0]) > thr)
                || (abs_diff(x[1], y[1]) > thr)
                || (abs_diff(x[2], y[2]) > thr)
        })
        .collect()
}

fn abs_diff(a: u8, b: u8) -> u8 {
    a.abs_diff(b)
}

/// RMSE маски между двумя BGRA-кадрами.
fn rmse_mask(mask: &[bool], a: &[u8], b: &[u8]) -> f64 {
    let (mut sum, mut n) = (0.0f64, 0usize);
    for (i, px) in a.chunks_exact(4).enumerate() {
        if !mask[i] {
            continue;
        }
        let py = &b[i * 4..i * 4 + 4];
        for c in 0..3 {
            let d = px[c] as f64 - py[c] as f64;
            sum += d * d;
        }
        n += 1;
    }
    if n == 0 {
        0.0
    } else {
        (sum / (n as f64 * 3.0)).sqrt()
    }
}

/// Структурный RMSE: кадры усредняются блоками 8×8 (шум 1-spp вычитается,
/// остаётся призрак-структура).
fn rmse_block8(mask: &[bool], a: &[u8], b: &[u8]) -> f64 {
    let w = WIDTH as usize;
    let (mut sum, mut n) = (0.0f64, 0usize);
    for by in 0..(HEIGHT as usize / 8) {
        for bx in 0..w / 8 {
            if !mask[(by * 8) * w + bx * 8] {
                continue;
            }
            let (mut ma, mut mb) = ([0.0f64; 3], [0.0f64; 3]);
            for dy in 0..8 {
                for dx in 0..8 {
                    let p = ((by * 8 + dy) * w + bx * 8 + dx) * 4;
                    for c in 0..3 {
                        ma[c] += a[p + c] as f64;
                        mb[c] += b[p + c] as f64;
                    }
                }
            }
            for c in 0..3 {
                let d = (ma[c] - mb[c]) / 64.0;
                sum += d * d;
            }
            n += 1;
        }
    }
    if n == 0 {
        0.0
    } else {
        (sum / (n as f64 * 3.0)).sqrt()
    }
}

fn apply_flags(world: &mut World, user_style: bool) {
    // Общая A/B-гигиена: автоэкспозиция/bloom/годолуи/туман — окружение
    // подмешивало бы в след (урок unlit_scene_smoke).
    world.post.auto_exposure = 0.0;
    world.post.bloom_intensity = 0.0;
    world.post.godrays_strength = 0.0;
    world.fog_enabled = false;
    world.gi_mode = GiMode::Webray;
    if user_style {
        // Снимок настроек пользователя (editor_settings.yaml, 2026-10-14):
        // всё накопление выключено.
        world.taa_enabled = false;
        world.shadow_taa_enabled = false;
        world.pt_accum_enabled = false;
        world.pt_temporal_enabled = false;
        world.pt_denoise_enabled = false;
    } else {
        // Дефолты load.rs.
        world.taa_enabled = true;
        world.shadow_taa_enabled = true;
        world.pt_accum_enabled = true;
        world.pt_temporal_enabled = true;
        world.pt_denoise_enabled = true;
        world.pt_temporal_max_frames = graphon_render::stage::PT_TEMPORAL_MAX_FRAMES;
    }
}

/// Конфигурация пользователя (yaml) + debug-вид Indirect: «режим непрямой
/// webray» из репорта. accum off → каждый кадр свежий 1-spp; temporal off →
/// камера в ключе сброса. След здесь невозможен по коду — смок проверяет.
fn run_indirect_user(
    scene: &SceneData,
    registry: &AssetRegistry,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
    target: &wgpu::Texture,
    readback: &wgpu::Buffer,
) {
    let name = "indirect_user";
    println!("[{name}] прогрев 30 кадров…");
    let mut world = World::from_scene_in(scene, registry);
    apply_flags(&mut world, true);
    world.debug_view = graphon_render::debug_view::DebugView::Indirect;
    world.set_demo_time(1.15);
    world.update(1.0 / 60.0);
    world.set_free_camera(EYE.into(), LOOK.into());
    skip_frames(&mut world, device, queue, renderer, target_view, 30);

    let p0 = render_one(
        &mut world,
        device,
        queue,
        renderer,
        target_view,
        target,
        readback,
    );
    write_png(&format!("{name}_P000"), &p0);

    let mut model = world.instances[0].instance.transform;
    model = glam::Mat4::from_translation(glam::vec3(2.5, 0.0, 0.0)) * model;
    world.instances[0].instance.prev_transform = world.instances[0].instance.transform;
    world.instances[0].instance.transform = model;
    world.touch();

    let p1 = render_one(
        &mut world,
        device,
        queue,
        renderer,
        target_view,
        target,
        readback,
    );
    world.instances[0].instance.prev_transform = world.instances[0].instance.transform;
    skip_frames(&mut world, device, queue, renderer, target_view, 3);
    let p5 = render_one(
        &mut world,
        device,
        queue,
        renderer,
        target_view,
        target,
        readback,
    );
    skip_frames(&mut world, device, queue, renderer, target_view, 19);
    let p25 = render_one(
        &mut world,
        device,
        queue,
        renderer,
        target_view,
        target,
        readback,
    );
    skip_frames(&mut world, device, queue, renderer, target_view, 99);
    let p125 = render_one(
        &mut world,
        device,
        queue,
        renderer,
        target_view,
        target,
        readback,
    );
    skip_frames(&mut world, device, queue, renderer, target_view, 500);
    let pinf = render_one(
        &mut world,
        device,
        queue,
        renderer,
        target_view,
        target,
        readback,
    );
    write_png(&format!("{name}_P025"), &p25);
    write_png(&format!("{name}_Pinf"), &pinf);

    let mask = diff_mask(&p0, &pinf, 12);
    for (k, img) in [
        ("P001", &p1),
        ("P005", &p5),
        ("P025", &p25),
        ("P125", &p125),
    ] {
        println!(
            "[{name}] RMSE(mask, {k}, Pinf) = {:7.3}   структурный(8×8) = {:6.3}",
            rmse_mask(&mask, img, &pinf),
            rmse_block8(&mask, img, &pinf)
        );
    }
    println!(
        "[{name}] шумовой пол: структурный={:6.3}",
        rmse_block8(&mask, &p125, &pinf)
    );
}

fn run_config(
    name: &str,
    user_style: bool,
    scene: &SceneData,
    registry: &AssetRegistry,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
    target: &wgpu::Texture,
    readback: &wgpu::Buffer,
) {
    println!("[{name}] прогрев 30 кадров…");
    let mut world = World::from_scene_in(scene, registry);
    apply_flags(&mut world, user_style);
    world.set_demo_time(1.15);
    world.update(1.0 / 60.0);
    world.set_free_camera(EYE.into(), LOOK.into());
    skip_frames(&mut world, device, queue, renderer, target_view, 30);

    let p0 = render_one(
        &mut world,
        device,
        queue,
        renderer,
        target_view,
        target,
        readback,
    );
    write_png(&format!("{name}_P000"), &p0);
    // Перенос первого объекта по X; prev_transform — для корректной velocity
    // одного кадра, потом объект снова «заморожен».
    let mut model = world.instances[0].instance.transform;
    model = glam::Mat4::from_translation(glam::vec3(2.5, 0.0, 0.0)) * model;
    world.instances[0].instance.prev_transform = world.instances[0].instance.transform;
    world.instances[0].instance.transform = model;
    world.touch();

    let p1 = render_one(
        &mut world,
        device,
        queue,
        renderer,
        target_view,
        target,
        readback,
    );
    world.instances[0].instance.prev_transform = world.instances[0].instance.transform;

    skip_frames(&mut world, device, queue, renderer, target_view, 3);
    let p5 = render_one(
        &mut world,
        device,
        queue,
        renderer,
        target_view,
        target,
        readback,
    );
    skip_frames(&mut world, device, queue, renderer, target_view, 19);
    let p25 = render_one(
        &mut world,
        device,
        queue,
        renderer,
        target_view,
        target,
        readback,
    );
    write_png(&format!("{name}_P025"), &p25);
    skip_frames(&mut world, device, queue, renderer, target_view, 99);
    let p125 = render_one(
        &mut world,
        device,
        queue,
        renderer,
        target_view,
        target,
        readback,
    );
    skip_frames(&mut world, device, queue, renderer, target_view, 500);
    let pinf = render_one(
        &mut world,
        device,
        queue,
        renderer,
        target_view,
        target,
        readback,
    );
    write_png(&format!("{name}_Pinf"), &pinf);

    let mask = diff_mask(&p0, &pinf, 12);
    let masked = mask.iter().filter(|&&m| m).count();
    println!(
        "[{name}] маска следа: {} px ({:.1}%)",
        masked,
        masked as f64 * 100.0 / (WIDTH * HEIGHT) as f64
    );
    for (k, img) in [
        ("P001", &p1),
        ("P005", &p5),
        ("P025", &p25),
        ("P125", &p125),
    ] {
        println!(
            "[{name}] RMSE(mask, {k}, Pinf) = {:7.3}   структурный(8×8) = {:6.3}",
            rmse_mask(&mask, img, &pinf),
            rmse_block8(&mask, img, &pinf)
        );
    }
    // Шумовой пол: два независимых сошедшихся кадра — чистый 1-spp шум без
    // призрака; плато структурного RMSE выше него = постоянный призрак.
    println!(
        "[{name}] шумовой пол: RMSE(P125,Pinf)={:6.3}  структурный={:6.3}",
        rmse_mask(&mask, &p125, &pinf),
        rmse_block8(&mask, &p125, &pinf)
    );
}

/// Сценарий «переключение GI»: сходимость в webray → GI Off → правка сцены
/// (объект уехал) → возврат в webray. Без сброса накопитель держит кадр
/// ДО правки — структурный призрак старой позиции, не затухающий шум.
/// `reset_gi` = галочка «Сброс при смене GI».
fn run_gi_switch(
    name: &str,
    reset_gi: bool,
    scene: &SceneData,
    registry: &AssetRegistry,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
    target: &wgpu::Texture,
    readback: &wgpu::Buffer,
) {
    println!("[{name}] прогрев 150 кадров (webray)…");
    let mut world = World::from_scene_in(scene, registry);
    apply_flags(&mut world, false);
    world.pt_reset_gi_switch = reset_gi;
    world.set_demo_time(1.15);
    world.update(1.0 / 60.0);
    world.set_free_camera(EYE.into(), LOOK.into());
    skip_frames(&mut world, device, queue, renderer, target_view, 150);

    // GI Off: накопитель замирает; сцена правится «в темноте».
    world.gi_mode = GiMode::Off;
    skip_frames(&mut world, device, queue, renderer, target_view, 5);
    let p0 = render_one(
        &mut world,
        device,
        queue,
        renderer,
        target_view,
        target,
        readback,
    );
    let mut model = world.instances[0].instance.transform;
    model = glam::Mat4::from_translation(glam::vec3(2.5, 0.0, 0.0)) * model;
    world.instances[0].instance.transform = model;
    world.touch();
    skip_frames(&mut world, device, queue, renderer, target_view, 5);

    // Возврат webray: с reset накопитель чист; без — кадр до правки.
    world.gi_mode = GiMode::Webray;
    let p1 = render_one(
        &mut world,
        device,
        queue,
        renderer,
        target_view,
        target,
        readback,
    );
    world.instances[0].instance.prev_transform = world.instances[0].instance.transform;
    skip_frames(&mut world, device, queue, renderer, target_view, 4);
    let p5 = render_one(
        &mut world,
        device,
        queue,
        renderer,
        target_view,
        target,
        readback,
    );
    skip_frames(&mut world, device, queue, renderer, target_view, 20);
    let p25 = render_one(
        &mut world,
        device,
        queue,
        renderer,
        target_view,
        target,
        readback,
    );
    skip_frames(&mut world, device, queue, renderer, target_view, 600);
    let pinf = render_one(
        &mut world,
        device,
        queue,
        renderer,
        target_view,
        target,
        readback,
    );
    write_png(&format!("{name}_P001"), &p1);
    write_png(&format!("{name}_Pinf"), &pinf);

    let mask = diff_mask(&p0, &pinf, 12);
    println!(
        "[{name}] структурный призрак (8×8): P001={:6.3}  P005={:6.3}  P025={:6.3}",
        rmse_block8(&mask, &p1, &pinf),
        rmse_block8(&mask, &p5, &pinf),
        rmse_block8(&mask, &p25, &pinf)
    );
}

/// Сценарий «орбита камеры»: накопление+temporal (дефолты), камера едет
/// по кругу — silhouette-призрак репроекции у контуров (розовый ореол).
/// Варианты: denoise/sigmas (σ-детектор) и короткий кап окна.
fn run_orbit(
    name: &str,
    denoise: bool,
    sigmas: f32,
    cap: f32,
    scene: &SceneData,
    registry: &AssetRegistry,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
    target: &wgpu::Texture,
    readback: &wgpu::Buffer,
) {
    println!("[{name}] прогрев 150 кадров, затем орбита 2.0°/кадр…");
    let mut world = World::from_scene_in(scene, registry);
    apply_flags(&mut world, false);
    world.pt_denoise_enabled = denoise;
    world.pt_outlier_sigmas = sigmas;
    world.pt_temporal_max_frames = cap;
    world.set_demo_time(1.15);
    world.update(1.0 / 60.0);
    skip_frames(&mut world, device, queue, renderer, target_view, 150);

    let radius = 13.0f32;
    let height = 6.0f32;
    let mut angle = 0.0f32;
    for i in 0..40 {
        angle += 2.0f32.to_radians();
        let eye = glam::vec3(radius * angle.sin(), height, radius * angle.cos());
        world.set_free_camera(eye, glam::vec3(0.0, 1.0, 0.0));
        let img = render_one(
            &mut world,
            device,
            queue,
            renderer,
            target_view,
            target,
            readback,
        );
        if i == 9 || i == 39 {
            write_png(&format!("{name}_orbit{i:02}"), &img);
        }
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    std::fs::create_dir_all("artifacts").expect("artifacts");

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("pt trail smoke device"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("pt trail smoke target"),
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
        label: Some("pt trail smoke readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let scene_path = std::env::var("GRAPHON_SCENE").unwrap_or_else(|_| DEFAULT_SCENE.to_string());
    let registry = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let text = std::fs::read_to_string(graphon_app::gltf::resolve_asset_path(&scene_path))
        .expect("файл сцены");
    let scene = SceneData::from_ges_str(&text, &registry).expect("сцена не парсится");

    run_config(
        "user",
        true,
        &scene,
        &registry,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
    run_config(
        "def",
        false,
        &scene,
        &registry,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
    // Переключение GI без и с галочкой «Сброс при смене GI».
    run_gi_switch(
        "gi_off_switch",
        false,
        &scene,
        &registry,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
    run_gi_switch(
        "gi_reset_switch",
        true,
        &scene,
        &registry,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
    run_indirect_user(
        &scene,
        &registry,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
    // Орбита: дефолты (без денойза), σ-детектор, короткий кап.
    run_orbit(
        "orbit_def",
        false,
        0.0,
        graphon_render::stage::PT_TEMPORAL_MAX_FRAMES,
        &scene,
        &registry,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
    run_orbit(
        "orbit_sigma",
        true,
        2.0,
        graphon_render::stage::PT_TEMPORAL_MAX_FRAMES,
        &scene,
        &registry,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
    run_orbit(
        "orbit_cap8",
        false,
        0.0,
        8.0,
        &scene,
        &registry,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
}
