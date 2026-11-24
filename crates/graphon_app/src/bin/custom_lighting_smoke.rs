//! Headless-смоук custom lighting (аналог Unity Shader Graph Custom
//! Lighting): сцена (по умолчанию assets/scenes/test_custom_lighting.ges —
//! шейдер-графы с custom_lighting=2, свет считается нодами) рендерится
//! трижды — A: солнце + ambient + точечные, B: только точечные,
//! C: совсем без света. Кастом-освещённые объекты обязаны ЗАВИСЕТЬ от
//! света (противоположность unlit): зелёная сфера (термин солнца) гаснет
//! в B, магентная (термин точечного огня — цикл в графе) держится в B и
//! гаснет в C. Дополнительно в B: циановая мишень освещена спот-конусом
//! (spot_factor в графе), жёлтый контроль освещён теневым точечным,
//! красная мишень за окклюдером темна (тень точечного из атласа граней
//! в графе), синий спот с конусом вверх никого не красит (конус гейтит).
//! PNG всех кадров — в artifacts/ (прогон глазами).
//!
//! Прогон: `cargo run --bin custom_lighting_smoke` из корня репо
//! (GRAPHON_SCENE/GRAPHON_EYE/GRAPHON_LOOK переопределяют сцену и камеру).
//! Код возврата 0 — термины света считаются в графе, 1 — регрессия.

use std::sync::mpsc;

use graphon_app::asset_ids::{ASSETS_ROOT, AssetRegistry};
use graphon_app::scene::SceneData;
use graphon_app::world::{GiMode, World};
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
const DEFAULT_SCENE: &str = "assets/scenes/test_custom_lighting.ges";
const DEFAULT_EYE: [f32; 3] = [0.0, 7.5, 13.0];
const DEFAULT_LOOK: [f32; 3] = [0.0, 1.0, 0.0];
/// Минимум пикселей маски в кадре, где объект обязан быть освещён.
const MIN_MASK_PIXELS: usize = 300;
/// Контрольная просадка кадра целиком без света (минимум 10%).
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

/// Маски по ДОМИНАНТЕ оттенка, не по абсолютной яркости: погасшие кадры
/// темные, насыщенный цвет держится и там. Небо/пол/белые объекты мимо.
type MaskFn = fn(i32, i32, i32) -> bool;
const MASKS: [(&str, MaskFn); 6] = [
    // Зелёная сфера — термин солнца: g над r и b.
    ("зелёный", |r, g, b| {
        g > 40 && g - r > 25 && g - b > 25
    }),
    // Магентная сфера — термин точечного огня: r и b над g.
    ("магента", |r, g, b| {
        r > 60 && b > 60 && r - g > 40 && b - g > 40
    }),
    // Спот-мишень — циановый конус: g и b над r.
    ("циан", |r, g, b| {
        g > 60 && b > 60 && g - r > 30 && b - r > 30
    }),
    // Тень-контроль — жёлтый огонь: r и g над b.
    ("жёлтый", |r, g, b| {
        r > 60 && g > 60 && r - b > 30 && g - b > 30
    }),
    // Тень-мишень (красный тинт) — загорается, только если тень точечного
    // в графе НЕ работает: r над g и b; b < 60 отсекает оранжевый пол,
    // b < g — обод магентной сферы (у красного тинта b ≪ g, у магенты b > g).
    ("красный", |r, g, b| {
        r > 60 && r - g > 40 && r - b > 40 && b < 60 && b < g
    }),
    // Синий спот с конусом вверх — загорается, только если конус в графе
    // НЕ гейтит: b над r и g.
    ("синий", |r, g, b| b > 60 && b - r > 40 && b - g > 40),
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
        label: Some("custom lighting smoke device"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("custom lighting smoke target"),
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
        label: Some("custom lighting smoke readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    // Сцена: GRAPHON_SCENE или тестовая test_custom_lighting.ges. Битая
    // сцена — фейл, никакой молчаливой подмены демо-сценой.
    let scene_path = std::env::var("GRAPHON_SCENE").unwrap_or_else(|_| DEFAULT_SCENE.to_string());
    let registry = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let scene = std::fs::read_to_string(graphon_app::gltf::resolve_asset_path(&scene_path))
        .map_err(|e| format!("{scene_path}: {e}"))
        .and_then(|text| SceneData::from_ges_str(&text, &registry).map_err(|e| e.to_string()));
    let scene = match scene {
        Ok(s) => s,
        Err(e) => {
            log::error!("custom_lighting_smoke: сцена не загрузилась: {e}");
            std::process::exit(1);
        }
    };
    let mut world = World::from_scene_in(&scene, &registry);
    log::info!(
        "custom_lighting_smoke: сцена «{}» ({scene_path})",
        scene.name
    );
    if world.instances.is_empty() {
        log::error!("в сцене нет объектов — смок ничего не проверяет");
        std::process::exit(1);
    }

    // A/B-гигиена: ручная экспозиция, TAA прочь; bloom/god rays/GI/туман
    // гасятся — они зависят от солнца/окружения и подмешивали бы окружение
    // в пиксели кастом-освещённых объектов (урок unlit_scene_smoke).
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

    // Кадр A: весь свет сцены (солнце + ambient + точечные).
    render_frames(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
    let all = read_pixels(&device, &readback);

    // Кадр B: только точечные огни (солнце и ambient погашены) — термины
    // солнца в графе обязаны погаснуть, огненные остаться.
    world.sun.intensity = 0.0;
    world.ambient_sky = glam::Vec3::ZERO;
    world.ambient_ground = glam::Vec3::ZERO;
    render_frames(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
    let only_point = read_pixels(&device, &readback);
    // Диагностика конвенции спотов: ось dir (to-light по sun_dir_from_angles).
    for (i, l) in world.lights.iter().enumerate() {
        if let Some(s) = l.spot {
            log::info!(
                "custom_lighting_smoke: light{i} pos={:?} spot yaw={:.0} pitch={:.0} dir={:?} angle={:.0}",
                l.position(),
                s.yaw,
                s.pitch,
                s.dir(),
                s.angle_deg
            );
        }
    }

    // Кадр C: совсем без света — кастомное освещение гаснет целиком.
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
    let no_light = read_pixels(&device, &readback);

    let out_dir = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out_dir).expect("artifacts/");
    write_png(&out_dir.join("custom_lighting_a_all.png"), &all);
    write_png(&out_dir.join("custom_lighting_b_point.png"), &only_point);
    write_png(&out_dir.join("custom_lighting_c_off.png"), &no_light);

    let (green, magenta) = (MASKS[0].1, MASKS[1].1);
    let (cyan, yellow, red, blue) = (MASKS[2].1, MASKS[3].1, MASKS[4].1, MASKS[5].1);
    let (cnt_all_g, lum_all_g) = mask_stats(&all, green);
    let (cnt_pt_g, lum_pt_g) = mask_stats(&only_point, green);
    let (cnt_all_m, lum_all_m) = mask_stats(&all, magenta);
    let (cnt_pt_m, lum_pt_m) = mask_stats(&only_point, magenta);
    let (cnt_off_m, lum_off_m) = mask_stats(&no_light, magenta);
    let (cnt_pt_c, lum_pt_c) = mask_stats(&only_point, cyan);
    let (cnt_pt_y, lum_pt_y) = mask_stats(&only_point, yellow);
    let (cnt_pt_r, _) = mask_stats(&only_point, red);
    let (cnt_pt_b, _) = mask_stats(&only_point, blue);
    log::info!(
        "custom_lighting_smoke: зелёный (солнце): {cnt_all_g} px {lum_all_g:.1} → без солнца {cnt_pt_g} px {lum_pt_g:.1}"
    );
    log::info!(
        "custom_lighting_smoke: магента (огонь): {cnt_all_m} px {lum_all_m:.1} → только огонь {cnt_pt_m} px {lum_pt_m:.1} → без света {cnt_off_m} px {lum_off_m:.1}"
    );
    log::info!(
        "custom_lighting_smoke: циан (спот): {cnt_pt_c} px {lum_pt_c:.1}; жёлтый (теневой): {cnt_pt_y} px {lum_pt_y:.1}; красный (просвет тени): {cnt_pt_r} px; синий (просвет конуса): {cnt_pt_b} px"
    );

    let mut failed = false;
    // Зелёная освещена солнцем в кадре A и гаснет без него.
    if cnt_all_g < MIN_MASK_PIXELS || lum_all_g < 40.0 {
        log::error!(
            "custom_lighting_smoke: зелёная не освещена солнцем ({cnt_all_g} px, {lum_all_g:.1}) — термин солнца не считается"
        );
        failed = true;
    }
    if lum_pt_g > 0.5 * lum_all_g {
        log::error!(
            "custom_lighting_smoke: зелёная не гаснет без солнца ({lum_all_g:.1} → {lum_pt_g:.1}) — прямой свет, похоже, движковый, а не из графа"
        );
        failed = true;
    }
    // Магентная держится на точечном огне (цикл в графе) и гаснет без него.
    if cnt_all_m < MIN_MASK_PIXELS || cnt_pt_m < MIN_MASK_PIXELS {
        log::error!(
            "custom_lighting_smoke: магентная не нашлась ({cnt_all_m}/{cnt_pt_m} px) — цикл точечных огней не светит"
        );
        failed = true;
    }
    if cnt_pt_m >= MIN_MASK_PIXELS && lum_pt_m < 0.35 * lum_all_m {
        log::error!(
            "custom_lighting_smoke: магентная гаснет при живом огне ({lum_all_m:.1} → {lum_pt_m:.1}) — термин точечного огня слабее ожидаемого"
        );
        failed = true;
    }
    if lum_off_m > 0.5 * lum_pt_m {
        log::error!(
            "custom_lighting_smoke: магентная не гаснет без огня ({lum_pt_m:.1} → {lum_off_m:.1}) — свет не из графа"
        );
        failed = true;
    }
    // Спот-конус в графе: циановая мишень внутри конуса освещена (кадр B).
    if cnt_pt_c < MIN_MASK_PIXELS || lum_pt_c < 40.0 {
        log::error!(
            "custom_lighting_smoke: циановая мишень не освещена спотом ({cnt_pt_c} px, {lum_pt_c:.1}) — spot_factor в графе не светит в конусе"
        );
        failed = true;
    }
    // Теневой точечный работает: жёлтый контроль освещён (кадр B).
    if cnt_pt_y < MIN_MASK_PIXELS || lum_pt_y < 40.0 {
        log::error!(
            "custom_lighting_smoke: жёлтый контроль не освещён ({cnt_pt_y} px, {lum_pt_y:.1}) — теневой точечный в графе не светит"
        );
        failed = true;
    }
    // Тень точечного в графе: красная мишень за окклюдером темная (кадр B).
    if cnt_pt_r >= MIN_MASK_PIXELS {
        log::error!(
            "custom_lighting_smoke: красная мишень за окклюдером светится ({cnt_pt_r} px) — тень точечного в графе не работает"
        );
        failed = true;
    }
    // Спот-конус гейтит: синий спот с конусом вверх никого не красит (кадр B).
    if cnt_pt_b >= MIN_MASK_PIXELS {
        log::error!(
            "custom_lighting_smoke: синий спот с конусом вверх кого-то красит ({cnt_pt_b} px) — spot_factor в графе не гейтит конус"
        );
        failed = true;
    }

    let mean_all = mean_luminance(&all);
    let mean_off = mean_luminance(&no_light);
    log::info!("custom_lighting_smoke: кадр целиком {mean_all:.1} → {mean_off:.1}");
    if mean_off > mean_all * DARKEN_MIN {
        log::error!(
            "custom_lighting_smoke: кадр не потемнел без света ({mean_all:.1} → {mean_off:.1}) — A/B ничего не мерит"
        );
        failed = true;
    }

    if failed {
        std::process::exit(1);
    }
    log::info!("custom_lighting_smoke: OK — artifacts/custom_lighting_{{a_all,b_point,c_off}}.png");
}
