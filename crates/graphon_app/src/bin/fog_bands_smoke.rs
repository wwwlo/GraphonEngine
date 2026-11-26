//! Headless-смоук туманных лент «река/слой/рельеф»: сцена «пол + два куба»
//! на заполняющем свету (солнце выключено) рендерится с лентой и без.
//! Слой: куб в полосе (y≈2) млеет, куб выше полосы (y=6) не меняется.
//! Река: дальний пол у земли млеет, высокий куб не меняется.
//! Рельеф: подушка по карте высот (PNG в temp: долина|холм) — куб в долине
//! млеет, куб у холма ниже подушки — нет; река с картой маскируется по
//! суше — куб у холма сухой, без карты — млеет. PNG всех кадров —
//! в artifacts/ (визуальная проверка руками).
//!
//! Прогон: `cargo run --bin fog_bands_smoke` из корня репо.
//! Код возврата 0 — ленты доходят до картинки, 1 — нет.

use std::sync::mpsc;

use glam::Vec3;
use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::{GiMode, World};
use graphon_render::snapshot::{FogBandKind, FogBandSnapshot};
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
/// Камера чуть сверху, без крена: право мира = право экрана (проекция
/// проб ниже посчитана вручную: fov 50°, eye→look в плоскости xz=0).
const EYE: [f32; 3] = [0.0, 4.0, 12.0];
const LOOK: [f32; 3] = [0.0, 1.5, 0.0];
/// Куб в слое (центр y=2, лента level 2 w 1 → полоса ~0.5..3.5).
const PROBE_IN: (f32, f32, f32, f32) = (0.32, 0.40, 0.12, 0.12);
/// Куб над слоем (y=6 — луч к нему полосу не пересекает).
const PROBE_OUT: (f32, f32, f32, f32) = (0.57, 0.05, 0.12, 0.12);
/// Дальний пол (z≈−8): у реки луч к нему идёт сквозь приземный туман.
const PROBE_GROUND: (f32, f32, f32, f32) = (0.46, 0.42, 0.12, 0.12);

const SCENE_YAML: &str = r#"
scene:
  version: 1
  name: 'Смоук: ленты тумана'
settings:
  camera:
    orbit_radius: 12.0
    height: 4.0
    target: [0.0, 1.5, 0.0]
  sun:
    dir: [0.5, 0.9, 0.2]
    color: [1.0, 1.0, 1.0]
    intensity: 0.0
  ambient:
    sky: [0.35, 0.36, 0.38]
    sky_gain: 1.0
    ground: [0.30, 0.28, 0.26]
    ground_gain: 1.0
nodes:
- id: 1
  name: Пол
  kind: mesh
  transform:
    scale: [24.0, 1.0, 24.0]
  mesh:
    source:
      path: procedural:plane
    material:
      albedo: [0.75, 0.73, 0.7]
      roughness: 0.9
      metalness: 0.0
      checker: true
- id: 2
  name: Куб в слое
  kind: mesh
  transform:
    pos: [-2.5, 2.0, 0.0]
  mesh:
    source:
      path: procedural:cube
    material:
      albedo: [0.85, 0.4, 0.3]
      roughness: 0.7
      metalness: 0.0
- id: 3
  name: Куб над слоем
  kind: mesh
  transform:
    pos: [2.5, 6.0, 0.0]
  mesh:
    source:
      path: procedural:cube
    material:
      albedo: [0.7, 0.7, 0.72]
      roughness: 0.7
      metalness: 0.0
"#;

fn luma(bgra: &[u8], i: usize) -> f64 {
    0.2126 * bgra[i + 2] as f64 + 0.7152 * bgra[i + 1] as f64 + 0.0722 * bgra[i] as f64
}

fn probe_iter(bgra: &[u8], probe: (f32, f32, f32, f32)) -> impl Iterator<Item = f64> + '_ {
    let (bx, by, w, h) = probe;
    let x0 = (bx * WIDTH as f32) as usize;
    let y0 = (by * HEIGHT as f32) as usize;
    let x1 = (x0 + (w * WIDTH as f32) as usize).min(WIDTH as usize);
    let y1 = (y0 + (h * HEIGHT as f32) as usize).min(HEIGHT as usize);
    (y0..y1).flat_map(move |y| (x0..x1).map(move |x| luma(bgra, (y * WIDTH as usize + x) * 4)))
}

fn mean_luma(bgra: &[u8], probe: (f32, f32, f32, f32)) -> f64 {
    let sum = probe_iter(bgra, probe).sum::<f64>();
    sum / probe_iter(bgra, probe).count().max(1) as f64
}

/// Средняя |разница| люмы в пробе (8-бит).
fn mean_abs_diff(a: &[u8], b: &[u8], probe: (f32, f32, f32, f32)) -> f64 {
    let sum: f64 = probe_iter(a, probe)
        .zip(probe_iter(b, probe))
        .map(|(x, y)| (x - y).abs())
        .sum();
    sum / probe_iter(a, probe).count().max(1) as f64
}

/// Рендер `frames` кадров (статика), возврат — последний кадр.
fn render_last(
    world: &mut World,
    frames: usize,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target: &wgpu::Texture,
    target_view: &wgpu::TextureView,
    buf: &wgpu::Buffer,
) -> Vec<u8> {
    let mut last_commands = None;
    for i in 0..frames {
        world.time_s = i as f32 / 60.0;
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let commands = renderer.render(
            device,
            queue,
            &snapshot,
            target_view,
            (WIDTH, HEIGHT),
            false,
        );
        if i + 1 == frames {
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: target,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: buf,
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
            last_commands = Some(vec![commands, encoder.finish()]);
        } else {
            queue.submit([commands]);
        }
    }
    queue.submit(last_commands.expect("frames >= 1"));
    let (tx, rx) = mpsc::channel();
    buf.slice(..).map_async(wgpu::MapMode::Read, move |result| {
        tx.send(result).expect("приёмник жив");
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("map failed");
    let out = buf
        .slice(..)
        .get_mapped_range()
        .expect("map failed")
        .to_vec();
    buf.unmap();
    out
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

/// Карта высот смоука 16×16: левая половина (x<0 мира) — долина 40/255,
/// правая — холм 76/255. Со heightmap_height=10: H_долины ≈ 1.6, H_холма = 3.
/// Низкие высоты намеренно: контрольный куб (y=6) обязан быть ВЫШЕ подушки
/// холма, иначе «ниже рельефа = полная плотность» законно его мылит.
fn write_heightmap_png(path: &std::path::Path) {
    let mut rows = Vec::with_capacity(16 * 16);
    for _z in 0..16 {
        for x in 0..16 {
            rows.push(if x < 8 { 40u8 } else { 76u8 });
        }
    }
    let file = std::fs::File::create(path).expect("hm png file");
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), 16, 16);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("hm png header");
    writer.write_image_data(&rows).expect("hm png data");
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
        label: Some("fog bands smoke"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("smoke target"),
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
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("smoke readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let reg = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let scene = SceneData::from_ges_str(SCENE_YAML, &reg).expect("встроенная сцена");
    let mut world = World::from_scene_in(&scene, &reg);
    // Солнце выключено сценой: только заполняющий свет. TAA/GI/SSAO/bloom
    // выкл — кадры детерминированы, туман виден по инскаттеру ambient.
    world.shadows_enabled = false;
    world.taa_enabled = false;
    world.gi_mode = GiMode::Off;
    world.ssao.enabled = false;
    world.bloom_enabled = false;
    world.dof_enabled = false;
    world.auto_exposure_enabled = false;
    world.fog_enabled = true;
    // Глобальный exp-профиль в ноль — изолируем ленты.
    world.fog.density = 0.0;
    world.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));
    let mut render = |world: &mut World| {
        render_last(
            world,
            2,
            &device,
            &queue,
            &mut renderer,
            &target,
            &target_view,
            &buf,
        )
    };

    // Сценарий 1: слой (level 2, w 1) — куб в полосе млеет, над полосой нет.
    world.fog.bands = vec![FogBandSnapshot {
        kind: FogBandKind::Layer,
        density: 0.25,
        level: 2.0,
        softness: 1.0,
    }];
    let layer_on = render(&mut world);
    world.fog.bands.clear();
    let layer_off = render(&mut world);

    // Сценарий 2: река (level 0, k 1.5) — дальний пол млеет, высокий куб нет.
    world.fog.bands = vec![FogBandSnapshot {
        kind: FogBandKind::River,
        density: 0.3,
        level: 0.0,
        softness: 1.5,
    }];
    let river_on = render(&mut world);
    world.fog.bands.clear();
    let river_off = render(&mut world);

    // Сценарий 3: рельеф — подушка по карте высот. Долина (x<0, H≈1.6)
    // низкая, холм (x>0, H=3) выше; куб в долине в плотной зоне млеет,
    // куб у холма (y=6, луч над подушкой 3..4.5) — нет.
    let hm_path = std::env::temp_dir().join(format!("graphon_fog_hm_{}.png", std::process::id()));
    write_heightmap_png(&hm_path);
    world.fog.heightmap_offset = [-12.0, -12.0];
    world.fog.heightmap_size = [24.0, 24.0];
    world.fog.heightmap_height = 10.0;
    world.fog_heightmap =
        Some(graphon_app::fog_noise::load_fog_noise(&hm_path).expect("карта высот смоука"));
    world.fog.bands = vec![FogBandSnapshot {
        kind: FogBandKind::Terrain,
        density: 0.35,
        level: 0.0,
        softness: 1.5,
    }];
    let terrain_on = render(&mut world);
    world.fog_heightmap = None;
    let terrain_off = render(&mut world);

    // Сценарий 4: река с картой — маска по суше. Уровень 2.2: долина
    // (H≈1.6) затоплена, холм (H=3) сухой. Спад k=0.5 — иначе немаскированная
    // река (A/B) не достаёт до куба у холма и разницы не будет. Долина
    // затоплена в обоих вариантах — Δ малая; у холма с картой сухо, без
    // карты млеет — Δ большая.
    world.fog_heightmap =
        Some(graphon_app::fog_noise::load_fog_noise(&hm_path).expect("карта высот смоука"));
    world.fog.bands = vec![FogBandSnapshot {
        kind: FogBandKind::River,
        density: 0.3,
        level: 2.2,
        softness: 0.5,
    }];
    let river_hm_on = render(&mut world);
    world.fog_heightmap = None;
    let river_hm_off = render(&mut world);
    world.fog_heightmap = None;
    world.fog.bands.clear();
    std::fs::remove_file(&hm_path).ok();

    let out = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out).expect("artifacts/");
    write_png(&out.join("fog_bands_layer_on.png"), &layer_on);
    write_png(&out.join("fog_bands_layer_off.png"), &layer_off);
    write_png(&out.join("fog_bands_river_on.png"), &river_on);
    write_png(&out.join("fog_bands_river_off.png"), &river_off);
    write_png(&out.join("fog_bands_terrain_on.png"), &terrain_on);
    write_png(&out.join("fog_bands_terrain_off.png"), &terrain_off);
    write_png(&out.join("fog_bands_river_hm_on.png"), &river_hm_on);
    write_png(&out.join("fog_bands_river_hm_off.png"), &river_hm_off);

    let layer_in = mean_abs_diff(&layer_on, &layer_off, PROBE_IN);
    let layer_out = mean_abs_diff(&layer_on, &layer_off, PROBE_OUT);
    let river_ground = mean_abs_diff(&river_on, &river_off, PROBE_GROUND);
    let river_out = mean_abs_diff(&river_on, &river_off, PROBE_OUT);
    // Рельеф: куб в долине в подушке — млеет; куб у холма ниже подушки — нет.
    let terrain_in = mean_abs_diff(&terrain_on, &terrain_off, PROBE_IN);
    let terrain_out = mean_abs_diff(&terrain_on, &terrain_off, PROBE_OUT);
    // Река+карта: у холма с картой сухо, без карты млеет (A/B обратный
    // сценарию 2); долина затоплена в обоих — Δ малая.
    let river_hm_in = mean_abs_diff(&river_hm_on, &river_hm_off, PROBE_IN);
    let river_hm_out = mean_abs_diff(&river_hm_on, &river_hm_off, PROBE_OUT);
    println!(
        "слой: {layer_in:.2}/{layer_out:.2}; река: {river_ground:.2}/{river_out:.2}; \
         рельеф: {terrain_in:.2}/{terrain_out:.2}; река+карта: {river_hm_in:.2}/{river_hm_out:.2}"
    );
    println!(
        "люмы: слой вкл {} выкл {} | река вкл {} выкл {} | рельеф вкл {} выкл {}",
        mean_luma(&layer_on, PROBE_IN).round(),
        mean_luma(&layer_off, PROBE_IN).round(),
        mean_luma(&river_on, PROBE_GROUND).round(),
        mean_luma(&river_off, PROBE_GROUND).round(),
        mean_luma(&terrain_on, PROBE_IN).round(),
        mean_luma(&terrain_off, PROBE_IN).round(),
    );

    // В полосе/у земли/в долине разница заметная; над полосой/высоко/у
    // холма — нет; маска реки по суше работает (у холма Δ большая против
    // немаскированной реки). Пороги с запасом от шума dither-тени и
    // 8-битного квантования.
    let ok = layer_in > 8.0
        && layer_out < 3.0
        && river_ground > 8.0
        && river_out < 3.0
        && terrain_in > 8.0
        && terrain_out < 3.0
        && river_hm_in < 4.0
        && river_hm_out > 8.0;
    println!(
        "{}",
        if ok {
            "СМОК OK: ленты тумана меняют картинку"
        } else {
            "СМОК ПРОВАЛЕН: ленты тумана не доходят до рендера"
        }
    );
    std::process::exit(if ok { 0 } else { 1 });
}
