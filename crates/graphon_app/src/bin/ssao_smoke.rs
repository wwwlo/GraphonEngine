//! Headless-смоук настроек SSAO узла «Мир»: сцена «пол + куб» на заполняющем
//! свету рендерится с GTAO по умолчанию, выключенным и с удвоенной силой.
//! AO затемняет пол у основания куба — выкл заметно светлее, сила 8 сильнее
//! дефолтной 4. PNG всех трёх кадров — в artifacts/ (визуальная проверка
//! радиуса/степени руками).
//!
//! Прогон: `cargo run --bin ssao_smoke` из корня репо.
//! Код возврата 0 — настройки доходят до картинки, 1 — нет.

use std::sync::mpsc;

use glam::Vec3;
use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::{GiMode, World};
use graphon_render::snapshot::{SaoSettings, SsaoSettings};
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
const EYE: [f32; 3] = [-4.5, 2.6, 4.2];
const LOOK: [f32; 3] = [0.0, 0.5, -0.3];
/// Проба AO (доля кадра): кольцо у основания куба (по дебаг-карте куб
/// занимает x 0.44–0.58, y 0.53–0.65).
const PROBE: (f32, f32, f32, f32) = (0.40, 0.50, 0.22, 0.18);

const SCENE_YAML: &str = r#"
scene:
  version: 1
  name: 'Смоук: настройки SSAO'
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
  name: Стена
  kind: mesh
  transform:
    pos: [2.0, 1.0, -2.0]
    rot_x: 90.0
    scale: [16.0, 1.0, 2.0]
  mesh:
    source:
      path: procedural:plane
    material:
      albedo: [0.55, 0.6, 0.55]
      roughness: 0.85
      metalness: 0.0
"#;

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

/// Средняя |разница| люмы в пробе (8-бит): кольцо контакта куба с полом.
fn mean_abs_diff(a: &[u8], b: &[u8]) -> f64 {
    let sum: f64 = probe_iter(a)
        .zip(probe_iter(b))
        .map(|(x, y)| (x - y).abs())
        .sum();
    sum / probe_iter(a).count().max(1) as f64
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

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("ssao smoke"),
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
    // Солнце выключено сценой: только заполняющий свет — AO читается без
    // конкуренции с тенью солнца. TAA/GI выкл — кадры детерминированы;
    // GRAPHON_TAA=1 — A/B с TAA редактора (джиттер × ½-res AO).
    world.shadows_enabled = false;
    world.taa_enabled = std::env::var("GRAPHON_TAA").as_deref() == Ok("1");
    world.gi_mode = GiMode::Off;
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

    world.ssao = SsaoSettings::default();
    world.debug_view = graphon_render::DebugView::Ssao;
    let map_on = render(&mut world);
    world.ssao.enabled = false;
    let map_off = render(&mut world);
    world.ssao.enabled = true;
    world.debug_view = graphon_render::DebugView::Final;
    let on = render(&mut world);
    world.ssao.enabled = false;
    let off = render(&mut world);
    world.ssao.enabled = true;
    world.ssao.intensity = 8.0;
    let hot = render(&mut world);

    // SAO (второй AO, порт GShade AO_SAO): та же сцена, тогл world.sao.
    // Карта: включённый первым (выключенный стейдж скипается, rt.sao
    // остаётся с прошлого кадра — её дельту не проверяем). Финал: выключенный
    // светлее — SAO темнит контакт через min(gtao, sao).
    world.ssao = SsaoSettings::default();
    world.sao = SaoSettings {
        enabled: true,
        ..SaoSettings::default()
    };
    world.debug_view = graphon_render::DebugView::Sao;
    let sao_map_on = render(&mut world);
    world.sao.enabled = false;
    let _sao_map_stale = render(&mut world);
    world.sao.enabled = true;
    world.debug_view = graphon_render::DebugView::Final;
    let sao_on = render(&mut world);
    world.sao.enabled = false;
    let sao_off = render(&mut world);

    let out = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out).expect("artifacts/");
    write_png(&out.join("ssao_map_on.png"), &map_on);
    write_png(&out.join("ssao_map_off.png"), &map_off);
    write_png(&out.join("ssao_on.png"), &on);
    write_png(&out.join("ssao_off.png"), &off);
    write_png(&out.join("ssao_hot.png"), &hot);
    write_png(&out.join("sao_map_on.png"), &sao_map_on);
    write_png(&out.join("sao_on.png"), &sao_on);
    write_png(&out.join("sao_off.png"), &sao_off);

    let (luma_on, luma_off) = (mean_luma(&on), mean_luma(&off));
    let diff_map = mean_abs_diff(&map_on, &map_off);
    let diff_off = mean_abs_diff(&on, &off);
    let diff_hot = mean_abs_diff(&on, &hot);
    println!(
        "карта AO |вкл−выкл| {diff_map:.2}; финал: люма вкл {luma_on:.1} / выкл {luma_off:.1}, |вкл−выкл| {diff_off:.2}, |вкл−сила8| {diff_hot:.2}"
    );

    // Дебаг-вью rt.ssao: выключенный — открытая карта, контактное кольцо
    // куба в пробе темнеет сильно. Финальная картинка: выкл светлее (AO
    // затемняет контакт), обе ручки меняют пробу заметно.
    let ok = diff_map > 10.0 && luma_off > luma_on && diff_off > 1.5 && diff_hot > 0.8;
    println!(
        "{}",
        if ok {
            "СМОК OK: настройки SSAO меняют картинку"
        } else {
            "СМОК ПРОВАЛЕН: настройки SSAO не доходят до рендера"
        }
    );

    let (sao_luma_on, sao_luma_off) = (mean_luma(&sao_on), mean_luma(&sao_off));
    let sao_diff = mean_abs_diff(&sao_on, &sao_off);
    println!("SAO: люма вкл {sao_luma_on:.1} / выкл {sao_luma_off:.1}, |вкл−выкл| {sao_diff:.2}");
    let sao_ok = sao_luma_off > sao_luma_on && sao_diff > 1.0;
    println!(
        "{}",
        if sao_ok {
            "СМОК OK: SAO доходит до картинки"
        } else {
            "СМОК ПРОВАЛЕН: SAO не влияет на рендер"
        }
    );
    std::process::exit(if ok && sao_ok { 0 } else { 1 });
}
