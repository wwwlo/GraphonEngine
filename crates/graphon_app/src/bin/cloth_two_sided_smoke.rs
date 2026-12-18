//! Headless-смоук двусторонней поверхности (ткань): вертикальный quad с
//! «Пропусканием» 0.4, камера видит его ОБРАТНУЮ сторону.
//! 1. Флип нормали: солнце со стороны камеры — бэкфейс освещён как лицевая
//!    (без флипа нормаль смотрит от солнца, остаётся один ambient).
//! 2. Backlight: солнце за quad'ом — с «Пропусканием» заметно светлее, чем
//!    с 0 (маска просвечивания доезжает из материала до light.wgsl).
//! PNG всех трёх кадров — в artifacts/ (sheen-кант на просвет смотрим
//! глазами, изоляции sheen без рантайм-тогла нет).
//!
//! Прогон: `cargo run --bin cloth_two_sided_smoke` из корня репо.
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
/// Солнце со стороны камеры (флип) и за стеной (backlight).
const SUN_FRONT: [f32; 3] = [0.0, 0.25, 0.97];
const SUN_BACK: [f32; 3] = [0.0, 0.25, -0.97];

fn scene_yaml(sun_dir: [f32; 3], transmission: f32, occluder: bool) -> String {
    format!(
        r#"
scene:
  version: 1
  name: 'Смоук: двусторонняя ткань'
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
  name: Ткань
  kind: mesh
  transform:
    rot_x: -1.5708
    scale: [6.0, 1.0, 4.0]
  mesh:
    source:
      path: procedural:plane
    material:
      albedo: [0.75, 0.6, 0.5]
      roughness: 0.85
      metalness: 0.0
      transmission: {tr}
{occluder}"#,
        sx = sun_dir[0],
        sy = sun_dir[1],
        sz = sun_dir[2],
        tr = transmission,
        occluder = if occluder {
            // Посторонний окклюдер МЕЖДУ солнцем и тканью (камеру не
            // перекрывает — ткань перед ним): просвет в тени должен гаснуть.
            "- id: 2\n  name: Заслон\n  kind: mesh\n  transform:\n    pos: [0.0, 0.4, -2.0]\n    scale: [6.0, 1.0, 2.0]\n  mesh:\n    source:\n      path: procedural:cube\n    material:\n      albedo: [0.5, 0.5, 0.55]\n      roughness: 0.9\n"
        } else {
            ""
        },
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

fn make_world(yaml: &str, reg: &AssetRegistry, shadows: bool, forward: bool) -> World {
    let mut scene = SceneData::from_ges_str(yaml, reg).expect("встроенная сцена");
    scene.objects[0].material.forward = forward;
    let mut world = World::from_scene_in(&scene, reg);
    // GI/TAA/автоэкспозиция выкл: кадры детерминированы, пробы не
    // нормализуются. Тени — по сценарию: сцены просвета в тени гоняются с
    // включёнными (марш к солнцу + накопление поля).
    world.shadows_enabled = shadows;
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
        label: Some("cloth smoke"),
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

    // 1. Флип: солнце со стороны камеры, бэкфейс освещён как лицевая.
    let forward = std::env::var("GRAPHON_FORWARD_OPAQUE_SMOKE").as_deref() == Ok("1");
    println!("Two-sided cloth forward={forward}");
    let mut flip_world = make_world(&scene_yaml(SUN_FRONT, 0.4, false), &reg, false, forward);
    let flip = render(&mut flip_world, 2);
    // 2/3. Backlight: солнце за стеной; «Пропускание» 0.4 против 0.
    let mut base_world = make_world(&scene_yaml(SUN_BACK, 0.0, false), &reg, false, forward);
    let base = render(&mut base_world, 2);
    let mut trans_world = make_world(&scene_yaml(SUN_BACK, 0.4, false), &reg, false, forward);
    let trans = render(&mut trans_world, 2);
    // 4/5. Просвет в тени: тени включены, ткань кастует тень как обычно.
    // Чистая карточка светится (марш смещает отвёрнутый от солнца приёмник
    // К солнцу — своя глубина не перекрывает), с посторонним окклюдером
    // между солнцем и тканью — гаснет.
    let mut noccl_world = make_world(&scene_yaml(SUN_BACK, 0.4, false), &reg, true, forward);
    let noccl = render(&mut noccl_world, 90);
    let mut occl_world = make_world(&scene_yaml(SUN_BACK, 0.4, true), &reg, true, forward);
    let occl = render(&mut occl_world, 90);

    let out = std::path::Path::new(if forward {
        "artifacts/cloth_forward"
    } else {
        "artifacts"
    });
    std::fs::create_dir_all(out).expect("artifacts/");
    write_png(&out.join("cloth_flip.png"), &flip);
    write_png(&out.join("cloth_backlight_off.png"), &base);
    write_png(&out.join("cloth_backlight_on.png"), &trans);
    write_png(&out.join("cloth_shadow.png"), &noccl);
    write_png(&out.join("cloth_shadow_occluded.png"), &occl);

    let (luma_flip, luma_base, luma_trans) =
        (mean_luma(&flip), mean_luma(&base), mean_luma(&trans));
    let (luma_noccl, luma_occl) = (mean_luma(&noccl), mean_luma(&occl));
    println!(
        "люма: флип {luma_flip:.1}; за стеной: без пропускания {luma_base:.1}, с 0.4 {luma_trans:.1}; \
         тени вкл: чисто {luma_noccl:.1}, заслонено {luma_occl:.1}"
    );

    // Флип: бэкфейс ловит прямой солнечный диффуз (без флипа — только
    // ambient, втрое темнее). Backlight: «Пропускание» 0.4 добавляет
    // заметный просвет (trans * gain 6.0) поверх ambient-базы. Тень:
    // посторонний окклюдер гасит просвет минимум вдвое, чистая карточка
    // светится как без теней.
    let ok = luma_flip > luma_base * 3.0
        && luma_flip > 60.0
        && luma_trans - luma_base > 8.0
        && luma_noccl > 150.0
        && luma_occl < luma_noccl * 0.5;
    println!(
        "{}",
        if ok {
            "СМОК OK: двусторонняя поверхность светится, просвечивает и гаснет в тени"
        } else {
            "СМОК ПРОВАЛЕН: флип, backlight или теневое гашение не доходят до рендера"
        }
    );
    std::process::exit(if ok { 0 } else { 1 });
}
