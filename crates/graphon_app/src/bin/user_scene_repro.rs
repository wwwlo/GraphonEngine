//! Диагностика: сцена пользователя «Новая сцена.ges» при повороте объекта
//! (0,0,0) и (0,180°,0), камера с двух сторон. PNG в artifacts/.
//! Для освещённого ракурса (-Z) дополнительно контрольный кадр: та же
//! стена, но ОДНА поверхность (процедурный plane) — отделяет акне атласа
//! от взаимного затенения двух квадов меша. Сканлайн по стене даёт глубину
//! полос (мин/сред/макс люмы).
//! Прогон: `cargo run --bin user_scene_repro` из корня репо.

use std::sync::mpsc;

use glam::Vec3;
use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::World;
use graphon_render::Renderer;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 400.0;

fn scene_yaml(rot_y: f32, proc_wall: bool) -> String {
    let src = std::fs::read_to_string(format!("{ASSETS_ROOT}/scenes/Новая сцена.ges"))
        .expect("читать сцену");
    // Поворот первого узла — экспериментальные (0,0,0) и (0,180°,0) как на
    // скринах; в файле сохранены rot_x/rot_z прошлых правок.
    let rot_x = if proc_wall { "-1.5708" } else { "0.0" };
    let s = src
        .replace("rot_x: -1.5677657", &format!("rot_x: {rot_x}"))
        .replace("rot_y: -0.000029501425", &format!("rot_y: {rot_y}"))
        .replace("rot_z: -1.4124782", "rot_z: 0.0");
    if proc_wall {
        // Контроль: та же стена, но ОДНА поверхность (процедурный plane).
        // Масштаб НЕ трогаем: 1×1 как у карточки — ширина полоски в текселях
        // атласа та же, отличается только число поверхностей.
        s.replace(
            "uid: 17596972320098719996\n      path: meshes/Material_Test.blend#Название объекта",
            "path: procedural:plane",
        )
        .replace(
            "scale:\n    - 1.0\n    - 0.96737057\n    - 1.0",
            "scale:\n    - 1.0\n    - 0.96737057\n    - 1.0",
        )
    } else {
        s
    }
}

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

fn luma(bgra: &[u8], x: usize, y: usize) -> f64 {
    let i = (y * WIDTH as usize + x) * 4;
    0.2126 * bgra[i + 2] as f64 + 0.7152 * bgra[i + 1] as f64 + 0.0722 * bgra[i] as f64
}

/// Средняя люма зоны стены.
fn wall_luma(img: &[u8]) -> f64 {
    let mut sum = 0.0;
    let mut n = 0u64;
    for y in (0.05 * HEIGHT as f64) as usize..(0.50 * HEIGHT as f64) as usize {
        for x in (0.35 * WIDTH as f64) as usize..(0.65 * WIDTH as f64) as usize {
            sum += luma(img, x, y);
            n += 1;
        }
    }
    sum / n.max(1) as f64
}

/// Глубина вертикальных полос: сканлайн через стену (y = 35% высоты),
/// мин/макс относительно среднего. Полосы = сильный размах.
fn stripe_report(img: &[u8]) -> (f64, f64) {
    let y = (0.35 * HEIGHT as f64) as usize;
    let x0 = (0.33 * WIDTH as f64) as usize;
    let x1 = (0.67 * WIDTH as f64) as usize;
    let row: Vec<f64> = (x0..x1).map(|x| luma(img, x, y)).collect();
    let mean = row.iter().sum::<f64>() / row.len() as f64;
    let min = row.iter().cloned().fold(f64::MAX, f64::min);
    let max = row.iter().cloned().fold(f64::MIN, f64::max);
    (min - mean, max - mean)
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

    // Геометрия поверхностей меша: коплиминарны/смещены ли квады
    // «Material 1» и «Material VC» (кандидат в источники полос).
    match graphon_render::gem::read_mesh(std::path::Path::new(
        "assets/meshes/.runtimes/f4/f4350117a5dd98fc_02d5e6a097734b83.gem",
    )) {
        Ok(g) => {
            println!(
                "gem «{}»: поверхностей {}, lods {}",
                g.name,
                g.surfaces.len(),
                g.lods.len()
            );
            for s in &g.surfaces {
                let idx = &g.cpu.indices
                    [s.first_index as usize..(s.first_index + s.index_count) as usize];
                let mut min = [f32::MAX; 3];
                let mut max = [f32::MIN; 3];
                let mut nz_sum = 0.0f32;
                for &i in idx {
                    let v = g.cpu.vertices[i as usize];
                    for a in 0..3 {
                        min[a] = min[a].min(v[a]);
                        max[a] = max[a].max(v[a]);
                    }
                    nz_sum += v[5]; // normal.z
                }
                println!(
                    "поверхность «{}»: bbox x[{:.3}..{:.3}] y[{:.3}..{:.3}] z[{:.3}..{:.3}], ср. n.z {:.2}, индексов {}",
                    s.name, min[0], max[0], min[1], max[1], min[2], max[2],
                    nz_sum / idx.len() as f32, idx.len()
                );
                // Уникальные вершины поверхности (позиции).
                let mut vs: Vec<[f32; 3]> = idx
                    .iter()
                    .map(|&i| {
                        let v = g.cpu.vertices[i as usize];
                        [v[0], v[1], v[2]]
                    })
                    .collect();
                vs.sort_by(|a, b| a.partial_cmp(b).unwrap());
                vs.dedup_by(|a, b| {
                    (a[0] - b[0]).abs() < 1e-5
                        && (a[1] - b[1]).abs() < 1e-5
                        && (a[2] - b[2]).abs() < 1e-5
                });
                for v in &vs {
                    println!("   v ({:.3}, {:.3}, {:.3})", v[0], v[1], v[2]);
                }
            }
        }
        Err(e) => println!("gem не прочитан: {e}"),
    }

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("user scene repro"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("repro target"),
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
        label: Some("repro readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let reg = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let center = Vec3::new(1.476, 0.49, 0.04);
    let out = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out).expect("artifacts/");

    // (имя, rot_y, глаз, варианты конфигов)
    let mut render_shot =
        |name: &str,
         rot_y: f32,
         off: [f32; 3],
         proc_wall: bool,
         configs: &[(&str, bool, graphon_app::world::GiMode, bool, usize)]| {
            let yaml = scene_yaml(rot_y, proc_wall);
            let scene = SceneData::from_ges_str(&yaml, &reg).expect("сцена");
            for (suffix, autoexp, gi, taa, frames) in configs {
                let mut world = World::from_scene_in(&scene, &reg);
                world.shadows_enabled = suffix.ends_with("shadows");
                world.taa_enabled = *taa;
                world.auto_exposure_enabled = *autoexp;
                world.gi_mode = *gi;
                world.set_free_camera(center + Vec3::from(off), center);
                let img = render_last(
                    &mut world,
                    *frames,
                    &device,
                    &queue,
                    &mut renderer,
                    &target,
                    &target_view,
                    &buf,
                );
                let stem = name.trim_end_matches(".png");
                let path = out.join(format!("{stem}{suffix}.png"));
                write_png(&path, &img);
                let (dmin, dmax) = stripe_report(&img);
                println!(
                    "{stem}{suffix}: люма {:.1}; полосы {:.0}/+{:.0}",
                    wall_luma(&img),
                    dmin,
                    dmax
                );
            }
        };

    // Сетка кадра: (суффикс, автоэксп, GI, TAA, кадров).
    type Cfg<'a> = &'a [(&'a str, bool, graphon_app::world::GiMode, bool, usize)];
    let all: Cfg = &[
        ("_noauto", false, graphon_app::world::GiMode::Off, false, 2),
        ("_auto", true, graphon_app::world::GiMode::Off, false, 2),
        (
            "_webray",
            false,
            graphon_app::world::GiMode::Webray,
            true,
            90,
        ),
        (
            "_ssrtgi",
            false,
            graphon_app::world::GiMode::Ssrtgi,
            true,
            90,
        ),
        (
            "_ssrtgi_shadows",
            false,
            graphon_app::world::GiMode::Ssrtgi,
            true,
            90,
        ),
    ];
    let user_cfg: Cfg = &[(
        "_ssrtgi_shadows",
        false,
        graphon_app::world::GiMode::Ssrtgi,
        true,
        90,
    )];

    // Меш пользователя: 4 ракурса, все конфиги.
    render_shot("user_rot0_fromZ.png", 0.0, [0.0, 0.35, 2.2], false, all);
    render_shot("user_rot0_fromNegZ.png", 0.0, [0.0, 0.35, -2.2], false, all);
    render_shot(
        "user_rot180_fromZ.png",
        3.14059,
        [0.0, 0.35, 2.2],
        false,
        all,
    );
    render_shot(
        "user_rot180_fromNegZ.png",
        3.14059,
        [0.0, 0.35, -2.2],
        false,
        all,
    );
    // Контроль: процедурная стена (одна поверхность), освещённый ракурс.
    render_shot(
        "proc_rot0_fromNegZ.png",
        0.0,
        [0.0, 0.35, -2.2],
        true,
        user_cfg,
    );
    // Тень на плоскости: вид сверху-сбоку на основание стены (диагностика
    // 2026-10-26 «куда пропала тень»), rot_x файла (стена лежит), солнце
    // почти горизонтально с -X. A/B: тени вкл/выкл (суффикс «…shadows»
    // включает мир теней — имя обязано кончаться на него).
    for suffix in ["_on_shadows", "_off"] {
        let yaml = scene_yaml(3.14059, false);
        let scene = SceneData::from_ges_str(&yaml, &reg).expect("сцена");
        let mut world = World::from_scene_in(&scene, &reg);
        world.shadows_enabled = suffix.ends_with("shadows");
        world.ssr_enabled = false; // диагностика: исключить зеркальный путь
        world.set_free_camera(center + Vec3::new(1.6, 1.6, 2.6), center);
        let img = render_last(
            &mut world,
            2,
            &device,
            &queue,
            &mut renderer,
            &target,
            &target_view,
            &buf,
        );
        write_png(&out.join(format!("plane_ssr{suffix}.png")), &img);
    }
}
