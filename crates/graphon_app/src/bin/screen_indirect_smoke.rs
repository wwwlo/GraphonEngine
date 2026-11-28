//! Headless-смок позднего custom-indirect прохода (план «GI/SSR-ноды
//! поздним pass»): сцена ssr_fallback_smoke.ges (сфера и куб на полу).
//! ОДИН режим на процесс (по образу reflection_probes_smoke): последовательность
//! кадров в разных режимах обязана совпадать бит-в-бит.
//!
//! Режимы (GRAPHON_SI_MODE):
//!   off     — сцена без графа (sanity: обычный кадр, стадия скипается);
//!   gi_off  — граф Sample Screen GI × albedo → emissive, GI выключено
//!             (нода обязана дать 0 → чёрный пол, эталон для A/B);
//!   gi_on   — тот же граф, GI = SSRTGI: поздний проход читает rt.gi
//!             текущего кадра → пол получает irradiance. Сверка с raw
//!             режима gi_off: средняя разница люмы полосы пола > порога;
//!   ssr_off / ssr_on — граф Sample SSR → emissive, SSR выключен/включён.
//!
//! Вывод `RESULT mode md5=<hex> floor_diff=<f32>` (floor_diff — в on-режимах).
//! Код 0 — режим отработал (в on — эффект выше порога).

use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::{GiMode, World};
use graphon_render::Renderer;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
const EYE: [f32; 3] = [6.0, 3.0, 6.0];
const LOOK: [f32; 3] = [-2.4, 1.0, 0.9];
const FRAMES: usize = 8;
/// Порог средней разницы люмы полосы пола (0..255) в on-режимах.
const FLOOR_DIFF_MIN: f32 = 1.0;

fn md5_hex(data: &[u8]) -> String {
    let mut h1 = 0xcbf29ce484222325u64;
    let mut h2 = 0x9e3779b97f4a7c15u64;
    for (i, b) in data.iter().enumerate() {
        h1 ^= *b as u64;
        h1 = h1.wrapping_mul(0x100000001b3);
        h2 ^= (*b as u64).wrapping_add(i as u64);
        h2 = h2.rotate_left(5).wrapping_mul(0x100000001b3);
    }
    format!("{h1:016x}{h2:016x}")
}

/// Средняя модуля разницы люмы по нижней полосе кадра (BGRA8).
fn floor_luma_diff(a: &[u8], b: &[u8]) -> f32 {
    let y0 = HEIGHT as usize * 3 / 4;
    let mut sum = 0.0f64;
    let mut n = 0u64;
    for y in y0..HEIGHT as usize {
        for x in 0..WIDTH as usize {
            let o = (y * WIDTH as usize + x) * 4;
            let la = 0.114 * a[o] as f64 + 0.587 * a[o + 1] as f64 + 0.299 * a[o + 2] as f64;
            let lb = 0.114 * b[o] as f64 + 0.587 * b[o + 1] as f64 + 0.299 * b[o + 2] as f64;
            sum += (la - lb).abs();
            n += 1;
        }
    }
    (sum / n.max(1) as f64) as f32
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

/// Граф по виду проверки: gi — Sample Screen GI × albedo; ssr — Sample SSR.
/// Оба выходят в emissive с custom_lighting=2 (ранний вариант всё равно
/// принудительно становится custom-direct=1 с нодами-нулями).
fn install_graph(world: &mut World, kind: &str) {
    use graphon_render::shader_graph::{SgEdge, SgNode, SgNodeKind, ShaderGraph};
    let mut graph = ShaderGraph::new_surface(match kind {
        "gi" => "smoke screen gi",
        _ => "smoke screen ssr",
    });
    let mut nodes = vec![SgNode::new(1, [360.0, 160.0], SgNodeKind::SurfaceOutput)];
    let mut edges = Vec::new();
    match kind {
        "gi" => {
            nodes.push(SgNode::new(2, [40.0, 60.0], SgNodeKind::SampleScreenGi));
            nodes.push(SgNode::new(3, [40.0, 220.0], SgNodeKind::ObjectAlbedo));
            nodes.push(SgNode::new(4, [200.0, 160.0], SgNodeKind::Multiply));
            edges.push(SgEdge {
                from_node: 2,
                from_port: 0,
                to_node: 4,
                to_port: 0,
            });
            edges.push(SgEdge {
                from_node: 3,
                from_port: 0,
                to_node: 4,
                to_port: 1,
            });
            edges.push(SgEdge {
                from_node: 4,
                from_port: 0,
                to_node: 1,
                to_port: 3,
            });
        }
        "ssr" => {
            nodes.push(SgNode::new(2, [40.0, 160.0], SgNodeKind::SampleSsr));
            edges.push(SgEdge {
                from_node: 2,
                from_port: 0,
                to_node: 1,
                to_port: 3,
            });
        }
        other => {
            eprintln!("неизвестный вид графа {other}");
            std::process::exit(2);
        }
    }
    graph.nodes = nodes;
    graph.edges = edges;
    graph.nodes[0]
        .defaults
        .insert("custom_lighting".into(), "2.0".into());
    let uid = 0x7fff_0000_0000_0013;
    world.shader_graphs.insert(uid, graph);
    for object in &mut world.instances {
        object.instance.material.shader = uid;
        for surface in object.instance.surface_mats.values_mut() {
            surface.material.shader = uid;
        }
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let mode = std::env::var("GRAPHON_SI_MODE").unwrap_or_else(|_| "off".into());
    if !matches!(
        mode.as_str(),
        "off" | "gi_off" | "gi_on" | "gi_skip" | "ssr_off" | "ssr_on" | "ssr_skip"
    ) {
        eprintln!(
            "GRAPHON_SI_MODE должен быть off|gi_off|gi_on|gi_skip|ssr_off|ssr_on|ssr_skip, got {mode}"
        );
        std::process::exit(2);
    }
    let kind = match mode.as_str() {
        "gi_off" | "gi_on" | "gi_skip" => Some("gi"),
        "ssr_off" | "ssr_on" | "ssr_skip" => Some("ssr"),
        _ => None,
    };
    let enabled = mode.ends_with("_on") || mode.ends_with("_skip");
    // skip-режим: та же сцена/граф, но поздняя стадия выключена вручную.
    // Если late-прохода нет (тихий фолбэк компиляции), кадр skip совпадёт
    // с on — проверка ниже это ловит.
    if mode.ends_with("_skip") {
        std::env::set_var("GRAPHON_SG_SKIP", "custom_indirect");
    }

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("screen indirect smoke"),
        required_features: wgpu::Features::empty(),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("screen indirect smoke target"),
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
        label: Some("screen indirect smoke readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let reg = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let ges = std::fs::read_to_string(format!("{ASSETS_ROOT}/scenes/ssr_fallback_smoke.ges"))
        .expect("прочитать ssr_fallback_smoke.ges");
    let scene = SceneData::from_ges_str(&ges, &reg).expect("сцена ssr_fallback_smoke.ges");
    let mut world = World::from_scene_in(&scene, &reg);
    world.set_free_camera(glam::Vec3::from(EYE), glam::Vec3::from(LOOK));
    world.gi_mode = if enabled || kind.is_none() {
        GiMode::Ssrtgi
    } else {
        GiMode::Off
    };
    world.ssr_enabled = enabled || kind.is_none();
    // Тестируем Sample SSR на всей сцене, включая roughness 0.9 пола.
    world.ssr_roughness_threshold = 1.0;
    world.env_spec_enabled = true;
    if let Some(kind) = kind {
        install_graph(&mut world, kind);
    }

    for _ in 0..FRAMES {
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let commands = renderer.render(
            &device,
            &queue,
            &snapshot,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        );
        queue.submit([commands]);
    }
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
    let (tx, rx) = std::sync::mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |r| tx.send(r).expect("жив"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("map failed");
    let bytes = readback.slice(..).get_mapped_range().expect("map").to_vec();
    readback.unmap();

    let png_path = std::path::PathBuf::from(format!("artifacts/screen_indirect_{mode}.png"));
    write_png(&png_path, &bytes);
    let md5 = md5_hex(&bytes);
    let mut floor_diff = f32::NAN;
    if mode.ends_with("_skip") {
        // Контроль факта late-прохода: skip (стадия выключена) обязан
        // отличаться от on. Совпадение = late-прохода нет вообще (тихий
        // фолбэк компиляции) — обычная A/B on/off этого не ловила.
        let on = std::fs::read(format!(
            "artifacts/screen_indirect_{}_on.raw",
            kind.unwrap()
        ))
        .expect("сначала прогнать on-режим того же графа");
        floor_diff = floor_luma_diff(&bytes, &on);
        if floor_diff < FLOOR_DIFF_MIN {
            eprintln!(
                "FAIL {mode}: кадр совпадает с on — поздний custom-indirect проход НЕ работает (floor_diff={floor_diff})"
            );
            std::process::exit(1);
        }
    } else if mode.ends_with("_on") {
        std::fs::write(
            format!("artifacts/screen_indirect_{}_on.raw", kind.unwrap()),
            &bytes,
        )
        .expect("записать on-эталон для skip-проверки");
        let off = std::fs::read(format!(
            "artifacts/screen_indirect_{}_off.raw",
            kind.unwrap()
        ))
        .expect("сначала прогнать off-режим того же графа");
        floor_diff = floor_luma_diff(&bytes, &off);
        if floor_diff < FLOOR_DIFF_MIN {
            eprintln!(
                "FAIL {mode}: поздний custom-indirect проход не меняет кадр (floor_diff={floor_diff})"
            );
            std::process::exit(1);
        }
    } else if let Some(kind) = kind {
        std::fs::write(format!("artifacts/screen_indirect_{kind}_off.raw"), &bytes)
            .expect("записать off-эталон");
    }
    println!("RESULT {mode} md5={md5} floor_diff={floor_diff}");
}
