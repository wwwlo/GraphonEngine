//! Headless-смоук шейдер-графов (SG7): финальный кадр демо-сцены + превью
//! материал-шара в PNG. Env-хуки кадра читает `World::new`
//! (GRAPHON_SHADER_GRAPH — surface-граф всем инстансам, GRAPHON_POST_GRAPH —
//! пост-цепочка, GRAPHON_POST=0 — гасит); свой хук один:
//! `GRAPHON_SG_TAG=имя` — суффикс файлов в artifacts/ (A/B-прогоны).
//!
//! Прогон: `cargo run -p graphon_app --bin sg_smoke` из корня репо.

use std::sync::mpsc;

use graphon_app::world::World;
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("sg smoke device"),
        // 5-MRT GBuffer — см. комментарий в graphon_gfx::Gfx::new.
        required_limits: wgpu::Limits {
            max_color_attachment_bytes_per_sample: 64,
            ..Default::default()
        },
        ..Default::default()
    }))
    .expect("нет устройства");

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);

    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("sg smoke target"),
        size: wgpu::Extent3d { width: WIDTH, height: HEIGHT, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target_view = target.create_view(&Default::default());
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("sg smoke readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let tag = std::env::var("GRAPHON_SG_TAG").unwrap_or_else(|_| "base".to_string());
    let out_dir = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out_dir).expect("artifacts/");

    // Мир с env-хуками (графы, пост-цепочка). Фиксированный момент демо —
    // как в screenshot.rs; сеттл — огни/прыгун доходят до стеди-стейта.
    let mut world = World::new();
    world.set_demo_time(1.15);
    for _ in 0..60 {
        world.update(1.0 / 60.0);
    }
    world.update(1.0 / 60.0);

    // Кадр: 8 прогревочных (TAA/тени на стеди-стейт) + сохраняемый.
    let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    for i in 0..9 {
        snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let commands =
            renderer.render(&device, &queue, &snapshot, &target_view, (WIDTH, HEIGHT));
        if i + 1 < 9 {
            queue.submit([commands]);
            continue;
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
            wgpu::Extent3d { width: WIDTH, height: HEIGHT, depth_or_array_layers: 1 },
        );
        queue.submit([commands, encoder.finish()]);
    }
    let (tx, rx) = mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            tx.send(result).expect("приёмник жив");
        });
    device.poll(wgpu::PollType::wait_indefinitely()).expect("poll");
    rx.recv().expect("map callback").expect("map failed");
    let data = readback.slice(..).get_mapped_range().expect("map failed");
    write_png(&out_dir.join(format!("sg7_{tag}.png")), &data, WIDTH, HEIGHT, true);
    drop(data);
    readback.unmap();
    log::info!("кадр: artifacts/sg7_{tag}.png");

    // Превью материал-шара (SG7d): тот же Renderer, мини-конвейер 128².
    // Граф — GRAPHON_SG_PREVIEW (rel), дефолт — demo.gsg; клон запекается
    // как в extract (ConstantTexture → BakedTexture).
    let rel = std::env::var("GRAPHON_SG_PREVIEW")
        .unwrap_or_else(|_| "assets/shader_graphs/demo.gsg".to_string());
    match world.load_shader_graph(&rel) {
        Ok(uid) => {
            let mut graph = world.shader_graphs[&uid].clone();
            let textures = world.textures.clone();
            graphon_render::shader_graph::bake_textures(&mut graph, &mut |p| {
                textures.id_of(p)
            });
            match renderer.render_material_preview(
                &device,
                &queue,
                uid,
                &graph,
                &world.textures,
                &std::collections::BTreeMap::new(),
            )
            {
                Some(rgba) => {
                    // Мини-таргет Rgba8UnormSrgb — байты уже RGBA.
                    write_png(
                        &out_dir.join(format!("sg7_preview_{tag}.png")),
                        &rgba,
                        graphon_render::preview::PREVIEW_SIZE,
                        graphon_render::preview::PREVIEW_SIZE,
                        false,
                    );
                    log::info!("превью: artifacts/sg7_preview_{tag}.png (uid {uid})");
                }
                None => panic!("превью материал-шара не отрендерилось"),
            }
        }
        Err(e) => panic!("граф «{rel}»: {e}"),
    }
}

/// Readback → PNG. `bgra` — свап B/R (таргеты свопчейнного формата);
/// превью рендерится в Rgba8UnormSrgb — там байты уже RGBA.
fn write_png(path: &std::path::Path, bytes: &[u8], w: u32, h: u32, bgra: bool) {
    let mut rgba = bytes.to_vec();
    if bgra {
        for px in rgba.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
    }
    let file = std::fs::File::create(path).expect("создать файл");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("png header");
    writer.write_image_data(&rgba).expect("png данные");
}
