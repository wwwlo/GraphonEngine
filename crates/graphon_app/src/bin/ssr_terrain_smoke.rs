//! Headless-репро «чёрная полоса снизу» в debug-виде SSR (режим 48) на
//! test_terrain. Снимает три кадра: финал, ssr-изолированный вклад (48) и
//! маску промахов ssr_miss (49) — чтобы локализовать полосу: промахи
//! (фолбэк/небо) или попадания с гасящим fresnel/edge_fade.
//!
//! Прогон: `cargo run --bin ssr_terrain_smoke` из корня репо. PNG — в
//! artifacts/ssr_terrain_*.png. Код возврата всегда 0 (диагностический смоук).

use glam::Vec3;
use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::{GiMode, World};
use graphon_render::{DebugView, Renderer};

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 500.0;
/// Поза камеры как на скриншотах репорта: над дюнами, взгляд вниз по
/// склону — нижняя часть кадра = ближний к камере грунт.
const EYE: [f32; 3] = [0.0, 40.0, 90.0];
const LOOK: [f32; 3] = [0.0, 0.0, -20.0];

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

fn render_one(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
    target: &wgpu::Texture,
    readback: &wgpu::Buffer,
) -> Vec<u8> {
    let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    let commands = renderer.render(
        device,
        queue,
        &snapshot,
        target_view,
        (WIDTH, HEIGHT),
        false,
    );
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
    let (tx, rx) = std::sync::mpsc::channel();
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

fn skip_frames(
    world: &mut World,
    frames: usize,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
) {
    for _ in 0..frames {
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let commands = renderer.render(
            device,
            queue,
            &snapshot,
            target_view,
            (WIDTH, HEIGHT),
            false,
        );
        queue.submit([commands]);
    }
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
        label: Some("ssr terrain smoke"),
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
        label: Some("terrain readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let reg = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let text = std::fs::read_to_string("assets/scenes/test_terrain.ges").expect("scene file");
    let scene = SceneData::from_ges_str(&text, &reg).expect("test_terrain.ges");
    let mut world = World::from_scene_in(&scene, &reg);
    // Репроизводим условия репорта: только SSR как источник отражений.
    world.gi_mode = GiMode::Off;
    world.gi_accum_enabled = false;
    world.fog_enabled = false;
    world.bloom_enabled = false;
    world.dof_enabled = false;
    world.dlaa_enabled = false;
    world.flares_enabled = false;
    world.auto_exposure_enabled = false;
    world.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));

    let out = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out).expect("artifacts/");

    // Прогрев TAA-истории.
    skip_frames(&mut world, 48, &device, &queue, &mut renderer, &target_view);

    world.debug_view = DebugView::Final;
    let fin = render_one(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
    write_png(&out.join("ssr_terrain_final.png"), &fin);

    world.debug_view = DebugView::Ssr;
    let ssr = render_one(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
    write_png(&out.join("ssr_terrain_ssr48.png"), &ssr);

    world.debug_view = DebugView::SsrMiss;
    let miss = render_one(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
    write_png(&out.join("ssr_terrain_miss49.png"), &miss);

    // Профиль люмы нижней полосы (y ∈ [0.83, 1.0]) против середины кадра в
    // ssr48: чёрная полоса даст люму ≈ 0.
    let luma = |b: &[u8], y0: usize, y1: usize| -> f64 {
        let mut sum = 0.0;
        let mut n = 0usize;
        for y in y0..y1 {
            for x in 0..WIDTH as usize {
                let i = (y * WIDTH as usize + x) * 4;
                sum += 0.2126 * b[i + 2] as f64 + 0.7152 * b[i + 1] as f64 + 0.0722 * b[i] as f64;
                n += 1;
            }
        }
        sum / n.max(1) as f64
    };
    let h = HEIGHT as usize;
    let strip = luma(&ssr, h * 83 / 100, h);
    let mid = luma(&ssr, h * 40 / 100, h * 60 / 100);
    // Доля промахов в нижней полосе по маске 49 (красный канал ≈ 255).
    let mut miss_frac = 0.0f64;
    let mut cnt = 0usize;
    for y in h * 83 / 100..h {
        for x in 0..WIDTH as usize {
            let i = (y * WIDTH as usize + x) * 4;
            if miss[i + 2] as f64 > 127.0 {
                miss_frac += 1.0;
            }
            cnt += 1;
        }
    }
    println!(
        "ssr48 люма: нижняя полоса {strip:.1}, середина {mid:.1}; \
         доля промахов в полосе {:.2}",
        miss_frac / cnt.max(1) as f64
    );
    println!("PNG: artifacts/ssr_terrain_final.png, ssr_terrain_ssr48.png, ssr_terrain_miss49.png");
}
