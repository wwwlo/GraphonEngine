//! Headless-смоук теней точечного источника (38d): сцена «пол + куб + один
//! огонь» рендерится дважды — с тенями и с `shadows_enabled = false`.
//! Зона тени куба на полу обязана потемнеть при включённых тенях; контрольная
//! зона вне тени — остаться прежней. PNG обоих кадров — в artifacts/
//! (визуальная проверка формы тени и отсутствия швов между гранями).
//!
//! Прогон: `cargo run --bin point_shadow_smoke` из корня репо.
//! Код возврата 0 — тень работает, 1 — тень отсутствует/вырождена.

use std::sync::mpsc;

use glam::Vec3;
use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::World;
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
const EYE: [f32; 3] = [-4.5, 2.6, 4.2];
const LOOK: [f32; 3] = [0.0, 0.6, -0.3];
/// Проба тени (доля кадра): квадрат тени куба на полу, огонь смещён в +X.
const PROBE: (f32, f32, f32, f32) = (0.36, 0.60, 0.16, 0.14);
/// Контроль на полу справа — вне геометрической тени.
const CONTROL: (f32, f32, f32, f32) = (0.72, 0.92, 0.10, 0.12);
/// Тень обязана дать минимум 25% просадку яркости в пробе.
const DARKEN_MIN: f64 = 0.75;

const SCENE_YAML: &str = r#"
scene:
  version: 1
  name: 'Смок: тень точечного огня'
settings:
  camera:
    orbit_radius: 8.0
    height: 3.0
    target: [0.0, 0.6, 0.0]
  sun:
    dir: [0.5, 0.9, 0.2]
    color: [1.0, 1.0, 1.0]
    intensity: 0.0
  ambient:
    sky: [0.01, 0.012, 0.02]
    sky_gain: 1.0
    ground: [0.006, 0.004, 0.003]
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
  name: Куб
  kind: mesh
  transform:
    pos: [0.0, 0.5, 0.0]
  mesh:
    source:
      path: procedural:cube
    material:
      albedo: [0.85, 0.4, 0.3]
      roughness: 0.7
      metalness: 0.0
- id: 3
  name: Огонь
  kind: light
  transform:
    pos: [1.8, 3.2, 0.0]
  light:
    color: [1.0, 0.95, 0.85]
    intensity: 12.0
    radius: 9.0
"#;

fn mean_luma(bgra: &[u8], box01: (f32, f32, f32, f32)) -> f64 {
    let (bx, by, w, h) = box01;
    let x0 = (bx * WIDTH as f32) as usize;
    let y0 = (by * HEIGHT as f32) as usize;
    let x1 = (x0 + (w * WIDTH as f32) as usize).min(WIDTH as usize);
    let y1 = (y0 + (h * HEIGHT as f32) as usize).min(HEIGHT as usize);
    let mut sum = 0f64;
    let mut n = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * WIDTH as usize + x) * 4;
            sum +=
                0.2126 * bgra[i + 2] as f64 + 0.7152 * bgra[i + 1] as f64 + 0.0722 * bgra[i] as f64;
            n += 1;
        }
    }
    sum / n.max(1) as f64
}

fn render_frames_and_capture(
    world: &mut World,
    frames: usize,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target: &wgpu::Texture,
    target_view: &wgpu::TextureView,
    readback: &wgpu::Buffer,
) -> Vec<u8> {
    for i in 0..frames {
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let commands = renderer.render(
            device,
            queue,
            &snapshot,
            target_view,
            (WIDTH, HEIGHT),
            false,
        );
        if i + 1 < frames {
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

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("point shadow smoke"),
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
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("smoke readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let reg = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let scene = SceneData::from_ges_str(SCENE_YAML, &reg).expect("встроенная сцена");
    let mut world = World::from_scene_in(&scene, &reg);
    world.sun.intensity = 0.0;
    world.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));

    // 40 кадров: истории TAA/теневой TAA сходятся (0.85^40 < 0.1%).
    world.shadows_enabled = true;
    let on = render_frames_and_capture(
        &mut world,
        40,
        &device,
        &queue,
        &mut renderer,
        &target,
        &target_view,
        &readback,
    );

    world.shadows_enabled = false;
    let off = render_frames_and_capture(
        &mut world,
        40,
        &device,
        &queue,
        &mut renderer,
        &target,
        &target_view,
        &readback,
    );

    let out = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out).expect("artifacts/");
    write_png(&out.join("point_shadow_on.png"), &on);
    write_png(&out.join("point_shadow_off.png"), &off);

    let probe_on = mean_luma(&on, PROBE);
    let probe_off = mean_luma(&off, PROBE);
    let ctrl_on = mean_luma(&on, CONTROL);
    let ctrl_off = mean_luma(&off, CONTROL);
    println!(
        "проба (тень): on {probe_on:.1} / off {probe_off:.1}, отношение {:.3}",
        probe_on / probe_off
    );
    println!(
        "контроль (свет): on {ctrl_on:.1} / off {ctrl_off:.1}, отношение {:.3}",
        ctrl_on / ctrl_off
    );

    // Тень: зона при включённых тенях темнее; контроль — почти не меняется.
    let ok = probe_on / probe_off < DARKEN_MIN && ctrl_on / ctrl_off > 0.9;
    println!(
        "{}",
        if ok {
            "СМОК OK: тень точечного огня работает"
        } else {
            "СМОК ПРОВАЛЕН: тень отсутствует или вырождена"
        }
    );
    std::process::exit(if ok { 0 } else { 1 });
}
