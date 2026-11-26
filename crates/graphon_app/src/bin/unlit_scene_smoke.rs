//! Headless-смоук unlit-материалов: сцена (по умолчанию
//! assets/scenes/test_unlit.ges — шейдер-графы с custom_lighting=2)
//! рендерится дважды — со светом сцены и с погашенным светом
//! (`sun.intensity = 0`, ambient 0, без точечных). Unlit-объекты обязаны
//! сохранить яркость (±10%), lit-часть кадра — потемнеть (иначе тест
//! ничего не мерит). Цветовые маски проверяют, что каждый unlit-объект
//! вообще отрендерился своим цветом. PNG обоих кадров — в artifacts/
//! (A/B-прогон глазами).
//!
//! Прогон: `cargo run --bin unlit_scene_smoke` из корня репо
//! (GRAPHON_SCENE/GRAPHON_EYE/GRAPHON_LOOK переопределяют сцену и камеру).
//! Код возврата 0 — unlit не реагируют на свет, 1 — регрессия shading model.

use std::sync::mpsc;

use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::{GiMode, World};
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
const DEFAULT_SCENE: &str = "assets/scenes/test_unlit.ges";
const DEFAULT_EYE: [f32; 3] = [0.0, 7.5, 13.0];
const DEFAULT_LOOK: [f32; 3] = [0.0, 1.0, 0.0];
/// Допуск на светочувствительность unlit-пикселей (доля яркости): блюм,
/// туман и пост-стек общие, ~5% дрейфа — норма (урок unlit-фазы sg_smoke).
const UNLIT_TOLERANCE: f64 = 0.10;
/// Минимум пикселей маски: объект на дистанции ~13 юнитов даёт тысячи.
const MIN_MASK_PIXELS: usize = 300;
/// Контрольная просадка: lit-часть кадра обязана потемнеть минимум на 10%.
const DARKEN_MIN: f64 = 0.90;

/// 9 кадров (прогрев temporal-цепочек + сохраняемый): последний копируется
/// в readback. Мир между кадрами не тикает — время шейдера заморожено.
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

/// Чтение readback-буфера в BGRA-байты.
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

/// PNG в корректных цветах: readback BGRA → RGB (свап B↔R).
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

/// Яркость пикселя по sRGB-компонентам (для сравнения кадров достаточно).
fn luminance(r: i32, g: i32, b: i32) -> f64 {
    0.2126 * r as f64 + 0.7152 * g as f64 + 0.0722 * b as f64
}

/// Маска по цвету финального кадра: насыщенный оттенок, который в сцене
/// даёт только соответствующий unlit-объект (небо/пол/lit-сфера — мимо).
type MaskFn = fn(i32, i32, i32) -> bool;
const MASKS: [(&str, MaskFn); 5] = [
    ("красный", |r, g, b| {
        r > 140 && r - g > 80 && r - b > 80
    }),
    ("зелёный", |r, g, b| {
        g > 140 && g - r > 80 && g - b > 80
    }),
    ("синий", |r, g, b| b > 140 && b - r > 100 && b - g > 60),
    ("циан", |r, g, b| {
        b > 140 && g > 140 && g - r > 60 && b - r > 60
    }),
    ("магента", |r, g, b| {
        r > 140 && b > 140 && r - g > 80 && b - g > 80
    }),
];

/// (пикселей маски, средняя яркость) по кадру.
fn mask_stats(bgra: &[u8], mask: MaskFn) -> (usize, f64) {
    let mut count = 0usize;
    let mut lum_sum = 0.0f64;
    for px in bgra.chunks_exact(4) {
        // readback BGRA: px[0]=B, px[2]=R.
        let (r, g, b) = (px[2] as i32, px[1] as i32, px[0] as i32);
        if mask(r, g, b) {
            count += 1;
            lum_sum += luminance(r, g, b);
        }
    }
    let lum = if count > 0 {
        lum_sum / count as f64
    } else {
        0.0
    };
    (count, lum)
}

fn mean_luminance(bgra: &[u8]) -> f64 {
    let sum: f64 = bgra
        .chunks_exact(4)
        .map(|px| luminance(px[2] as i32, px[1] as i32, px[0] as i32))
        .sum();
    sum / (bgra.len() / 4) as f64
}

fn parse_vec3(s: &str) -> Option<[f32; 3]> {
    let mut it = s.split(',').filter_map(|v| v.trim().parse::<f32>().ok());
    Some([it.next()?, it.next()?, it.next()?])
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
        label: Some("unlit scene smoke device"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("unlit scene smoke target"),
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
        label: Some("unlit scene smoke readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    // Сцена: GRAPHON_SCENE или тестовая test_unlit.ges. Битая сцена — фейл,
    // никакой молчаливой подмены демо-сценой.
    let scene_path = std::env::var("GRAPHON_SCENE").unwrap_or_else(|_| DEFAULT_SCENE.to_string());
    let registry = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let scene = std::fs::read_to_string(graphon_app::gltf::resolve_asset_path(&scene_path))
        .map_err(|e| format!("{scene_path}: {e}"))
        .and_then(|text| SceneData::from_ges_str(&text, &registry).map_err(|e| e.to_string()));
    let scene = match scene {
        Ok(s) => s,
        Err(e) => {
            log::error!("unlit_scene_smoke: сцена не загрузилась: {e}");
            std::process::exit(1);
        }
    };
    let mut world = World::from_scene_in(&scene, &registry);
    log::info!("unlit_scene_smoke: сцена «{}» ({scene_path})", scene.name);
    if world.instances.is_empty() {
        log::error!("в сцене нет объектов — смок ничего не проверяет");
        std::process::exit(1);
    }

    // A/B-гигиена: ручная экспозиция (иначе автоподсветка съест разницу),
    // TAA прочь; фиксированный момент, один тик, камера — детерминированная.
    // Пост/непрямое, зависящее от солнца или яркости окружения (bloom,
    // god rays, GI-отскок, туман), гасится: в lit-кадре они бы подмешивали
    // окружение в пиксели unlit-объектов и маски врали бы.
    world.post.auto_exposure = 0.0;
    world.post.bloom_intensity = 0.0;
    world.post.godrays_strength = 0.0;
    world.taa_enabled = false;
    world.fog_enabled = false;
    world.gi_mode = GiMode::Off;
    world.set_demo_time(1.15);
    world.update(1.0 / 60.0);
    let eye = std::env::var("GRAPHON_EYE")
        .ok()
        .and_then(|s| parse_vec3(&s))
        .unwrap_or(DEFAULT_EYE);
    let look = std::env::var("GRAPHON_LOOK")
        .ok()
        .and_then(|s| parse_vec3(&s))
        .unwrap_or(DEFAULT_LOOK);
    world.set_free_camera(eye.into(), look.into());

    // Кадр A: свет сцены как есть.
    render_frames(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
    let lit = read_pixels(&device, &readback);

    // Кадр B: весь свет сцены погашен (без update — время шейдера то же,
    // пульс не сдвигается между кадрами).
    world.sun.intensity = 0.0;
    world.ambient_sky = glam::Vec3::ZERO;
    world.ambient_ground = glam::Vec3::ZERO;
    world.lights.clear();
    render_frames(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
    let dark = read_pixels(&device, &readback);

    let out_dir = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out_dir).expect("artifacts/");
    write_png(&out_dir.join("unlit_scene_lit.png"), &lit);
    write_png(&out_dir.join("unlit_scene_dark.png"), &dark);

    let mut failed = false;
    for (name, mask) in MASKS {
        let (count_lit, lum_lit) = mask_stats(&lit, mask);
        let (count_dark, lum_dark) = mask_stats(&dark, mask);
        log::info!(
            "unlit_scene_smoke: {name}: {count_lit} px, яркость {lum_lit:.1} → {lum_dark:.1}"
        );
        if count_lit < MIN_MASK_PIXELS || count_dark < MIN_MASK_PIXELS {
            log::error!("unlit_scene_smoke: маска «{name}» не нашла пикселей ({count_lit}/{count_dark}) — unlit-объект не отрендерился своим цветом");
            failed = true;
            continue;
        }
        let drift = (lum_lit - lum_dark).abs() / lum_lit.max(1.0);
        if drift > UNLIT_TOLERANCE {
            log::error!(
                "unlit_scene_smoke: «{name}» реагирует на свет: яркость {lum_lit:.1} → {lum_dark:.1} ({:.1}% > {:.0}%)",
                drift * 100.0,
                UNLIT_TOLERANCE * 100.0
            );
            failed = true;
        }
    }

    let mean_lit = mean_luminance(&lit);
    let mean_dark = mean_luminance(&dark);
    log::info!("unlit_scene_smoke: кадр целиком {mean_lit:.1} → {mean_dark:.1}");
    if mean_dark > mean_lit * DARKEN_MIN {
        log::error!(
            "unlit_scene_smoke: кадр не потемнел без света ({mean_lit:.1} → {mean_dark:.1}) — A/B ничего не мерит"
        );
        failed = true;
    }

    if failed {
        std::process::exit(1);
    }
    log::info!("unlit_scene_smoke: OK — artifacts/unlit_scene_{{lit,dark}}.png");
}
