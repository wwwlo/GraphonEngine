//! Headless-смоук двусторонности SG-поверхности (шейдер-граф, .gmat):
//! вертикальный quad с материалом Tile/tile_blend.gmat, камера видит его
//! ОБРАТНУЮ сторону. Эпилог TBN (SURFACE_EPILOGUE) обязан строить базис
//! вокруг geom_n (флип бэкфейса, как в дефолтном теле mesh.wgsl) — иначе
//! sg_normal смотрит ОТ зрителя, бэкфейс ловит один ambient и выбивается
//! автоэкспозицией в белое (скрины «неправильная работа нормалей при
//! повороте»).
//! 1. Солнце со стороны камеры: бэкфейс освещён как лицевая (без флипа —
//!    темно, как при солнце за стеной).
//! 2. Лицевая сторона (регресс-сторож): обычное освещение не сломано.
//!
//! Прогон: `cargo run --bin sg_two_sided_smoke` из корня репо.
//! Код возврата 0 — фича доходит до картинки, 1 — нет.

use std::sync::mpsc;

use glam::Vec3;
use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::{GiMode, World};
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
const EYE: [f32; 3] = [0.0, 0.0, 5.0];
const LOOK: [f32; 3] = [0.0, 0.0, 0.0];
/// Проба (доля кадра): центр quad'а (стена 6×4 на 5 м, FOV 50°).
const PROBE: (f32, f32, f32, f32) = (0.40, 0.42, 0.20, 0.16);
/// Солнце со стороны камеры (флип бэкфейса) и за стеной (ambient-база).
const SUN_FRONT: [f32; 3] = [0.0, 0.25, 0.97];
const SUN_BACK: [f32; 3] = [0.0, 0.25, -0.97];

/// `rot_back` — quad обратной стороной к камере (как в cloth_two_sided_smoke),
/// иначе — лицевой. rot_x=-90° кладёт нормаль процедурной плоскости в -Z
/// (от камеры на +Z), +90° — в +Z (к камере).
fn scene_yaml(sun_dir: [f32; 3], rot_back: bool) -> String {
    let rx = if rot_back {
        -std::f32::consts::FRAC_PI_2
    } else {
        std::f32::consts::FRAC_PI_2
    };
    format!(
        r#"
scene:
  version: 1
  name: 'Смоук: двусторонняя SG-поверхность'
settings:
  camera:
    orbit_radius: 8.0
    height: 0.0
    target: [0.0, 0.0, 0.0]
  sun:
    dir: [{sx}, {sy}, {sz}]
    color: [1.0, 1.0, 1.0]
    intensity: 3.0
  ambient:
    sky: [0.14, 0.15, 0.17]
    sky_gain: 1.0
    ground: [0.11, 0.10, 0.09]
    ground_gain: 1.0
nodes:
- id: 1
  name: Стена SG
  kind: mesh
  transform:
    rot_x: {rx}
    scale: [6.0, 1.0, 4.0]
  mesh:
    source:
      path: procedural:plane
    material:
      material: {{ uid: 0, path: materials/Tile/tile_blend.gmat }}
"#,
        sx = sun_dir[0],
        sy = sun_dir[1],
        sz = sun_dir[2],
        rx = rx,
    )
}

fn luma(bgra: &[u8], i: usize) -> f64 {
    0.2126 * bgra[i + 2] as f64 + 0.7152 * bgra[i + 1] as f64 + 0.0722 * bgra[i] as f64
}

fn probe_iter(bgra: &[u8]) -> impl Iterator<Item = f64> + '_ {
    let (bx, by, w, h) = PROBE;
    let x0 = (bx * WIDTH as f32) as usize;
    let y0 = (by * HEIGHT as f32) as usize;
    let x1 = (x0 + (w * WIDTH as f32) as usize).min(WIDTH as usize);
    let y1 = (y0 + (h * HEIGHT as f32) as usize).min(HEIGHT as usize);
    (y0..y1).flat_map(move |y| (x0..x1).map(move |x| luma(bgra, (y * WIDTH as usize + x) * 4)))
}

fn mean_luma(bgra: &[u8]) -> f64 {
    probe_iter(bgra).sum::<f64>() / probe_iter(bgra).count().max(1) as f64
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

fn make_world(yaml: &str, reg: &AssetRegistry) -> World {
    let scene = SceneData::from_ges_str(yaml, reg).expect("встроенная сцена");
    let mut world = World::from_scene_in(&scene, reg);
    world.shadows_enabled = false;
    world.taa_enabled = false;
    world.gi_mode = GiMode::Off;
    world.auto_exposure_enabled = false;
    world.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));
    world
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
        label: Some("sg two-sided smoke"),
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
    let mut render = |world: &mut World, frames: usize| {
        render_last(
            world,
            frames,
            &device,
            &queue,
            &mut renderer,
            &target,
            &target_view,
            &buf,
        )
    };

    // 1. Флип: солнце со стороны камеры, бэкфейс SG-поверхности освещён.
    let mut back_world = make_world(&scene_yaml(SUN_FRONT, true), &reg);
    let back = render(&mut back_world, 2);
    // 2. Ambient-база: та же геометрия, солнце за стеной — один ambient.
    let mut base_world = make_world(&scene_yaml(SUN_BACK, true), &reg);
    let base = render(&mut base_world, 2);
    // 3. Лицевая сторона: обычный путь не сломан.
    let mut front_world = make_world(&scene_yaml(SUN_FRONT, false), &reg);
    let front = render(&mut front_world, 2);

    let out = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out).expect("artifacts/");
    write_png(&out.join("sg_backface_sun_front.png"), &back);
    write_png(&out.join("sg_backface_sun_back.png"), &base);
    write_png(&out.join("sg_frontface_sun_front.png"), &front);

    let (luma_back, luma_base, luma_front) =
        (mean_luma(&back), mean_luma(&base), mean_luma(&front));
    println!(
        "люма: бэкфейс при солнце от камеры {luma_back:.1}; ambient-база {luma_base:.1}; лицевая {luma_front:.1}"
    );

    // Бэкфейс с флипом ловит прямой солнечный диффуз (без флипа —
    // ambient-уровень базы). Лицевая сторона — тоже явно освещена.
    let ok = luma_back > luma_base * 3.0 && luma_back > 60.0 && luma_front > luma_base * 3.0;
    println!(
        "{}",
        if ok {
            "СМОК OK: бэкфейс SG-поверхности шейдится развёрнутой нормалью"
        } else {
            "СМОК ПРОВАЛЕН: эпилог TBN не флипает нормаль бэкфейса"
        }
    );
    std::process::exit(if ok { 0 } else { 1 });
}
