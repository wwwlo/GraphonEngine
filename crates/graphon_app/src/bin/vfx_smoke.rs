//! GPU smoke VFX: flipbook 4×4, flow/normal-дым, premultiplied sorting и hot-air.
//! Запуск из корня: `cargo run -p graphon_app --bin vfx_smoke`.
//! PNG: artifacts/vfx_smoke_*.png. Release не требуется.

use std::sync::mpsc;

use graphon_app::asset_ids::AssetRegistry;
use graphon_app::particles::{ParticleBlend, PARTICLE_RECORD_FLOATS};
use graphon_app::scene::SceneData;
use graphon_app::world::World;
use graphon_render::Renderer;

const WIDTH: u32 = 960;
const HEIGHT: u32 = 540;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let registry = AssetRegistry::scan(std::path::Path::new("assets"));
    let scene = SceneData::load("assets/scenes/particle_vfx.ges", &registry)
        .expect("particle_vfx.ges загружается");
    let mut world = World::from_scene_in(&scene, &registry);
    assert_eq!(world.particles.len(), 3, "Flame + Smoke + HotAir");
    let smoke = world
        .particles
        .iter()
        .position(|p| p.params.blend == ParticleBlend::Alpha)
        .expect("Smoke с Alpha");
    assert!(world.particles[smoke].params.normal_texture.is_some());
    assert!(world.particles[smoke].params.flow_texture.is_some());
    assert!(world.particles[smoke].params.flow_strength > 0.0);
    assert!(world
        .particles
        .iter()
        .any(|p| p.params.blend == ParticleBlend::Distortion));

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let required_features = if adapter
        .features()
        .contains(wgpu::Features::RG11B10UFLOAT_RENDERABLE)
    {
        wgpu::Features::RG11B10UFLOAT_RENDERABLE
    } else {
        wgpu::Features::empty()
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("vfx_smoke device"),
        required_features,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    graphon_render::passes::gbuffer::init_light_buffer_format(
        graphon_gfx::pick_light_buffer_format(&adapter),
    );
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("vfx_smoke target"),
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

    let mut render = |world: &mut World, advance: bool| {
        if advance {
            world.update(1.0 / 60.0);
        }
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
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        read_rgba(&device, &queue, &target)
    };

    world.set_demo_time(1.15);
    let frames = std::env::var("GRAPHON_SMOKE_FRAMES")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(90);
    let mut full = Vec::new();
    for _ in 0..frames {
        full = render(&mut world, true);
    }
    let frame = world.particle_frame();
    assert!(frame.records.iter().all(|v| v.is_finite()), "без NaN/Inf");
    let mut flipbook_frames: Vec<u32> = frame
        .records
        .chunks_exact(PARTICLE_RECORD_FLOATS)
        .map(|r| r[12] as u32)
        .collect();
    flipbook_frames.sort_unstable();
    flipbook_frames.dedup();
    assert!(
        flipbook_frames.len() > 1,
        "flipbook меняет кадры: {flipbook_frames:?}"
    );
    assert!(frame.draws.iter().any(|d| d.normal_layer > 0));
    assert!(frame
        .draws
        .iter()
        .any(|d| { d.flow_layer > graphon_render::textures::MISSING_TEXTURE_LAYER }));
    assert!(frame.draws.iter().any(|d| d.distortion_layer > 0));
    save_png("vfx_smoke_full", &full);

    // Тот же simulation frame: меняется только сила hot-air.
    for p in &mut world.particles {
        if p.params.blend == ParticleBlend::Distortion {
            p.params.distortion_strength = 0.0;
        }
    }
    world.update(0.0);
    let no_distortion = render(&mut world, false);
    let distortion_diff = diff_pixels(&full, &no_distortion);
    assert!(
        distortion_diff > 100,
        "hot-air должен сдвигать фон: diff={distortion_diff}"
    );
    save_png("vfx_smoke_no_distortion", &no_distortion);

    // Нормаль дыма: без неё система возвращается к прежнему unlit-пути.
    let normal = world.particles[smoke].params.normal_texture.take();
    world.update(0.0);
    let no_normal = render(&mut world, false);
    let normal_diff = diff_pixels(&no_distortion, &no_normal);
    assert!(
        normal_diff > 20,
        "normal map дыма должна менять освещение: diff={normal_diff}"
    );
    save_png("vfx_smoke_no_normal", &no_normal);
    world.particles[smoke].params.normal_texture = normal;

    // Flow map: та же симуляция и normal, нулевая сила возвращает прежний UV.
    let flow_strength = world.particles[smoke].params.flow_strength;
    world.particles[smoke].params.flow_strength = 0.0;
    world.update(0.0);
    let no_flow = render(&mut world, false);
    let flow_diff = diff_pixels(&no_distortion, &no_flow);
    assert!(
        flow_diff > 20,
        "flow map должна двигать UV дыма: diff={flow_diff}"
    );
    save_png("vfx_smoke_no_flow", &no_flow);
    world.particles[smoke].params.flow_strength = flow_strength;

    log::info!(
        "VFX smoke ok: flipbook={flipbook_frames:?}, distortion diff={distortion_diff}, normal diff={normal_diff}, flow diff={flow_diff}; artifacts/vfx_smoke_*.png"
    );
}

fn diff_pixels(a: &[u8], b: &[u8]) -> usize {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .filter(|(a, b)| {
            a.iter()
                .zip(b.iter())
                .take(3)
                .any(|(x, y)| x.abs_diff(*y) > 6)
        })
        .count()
}

fn read_rgba(device: &wgpu::Device, queue: &wgpu::Queue, target: &wgpu::Texture) -> Vec<u8> {
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("vfx_smoke readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: target,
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
    let (tx, rx) = mpsc::channel();
    readback.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        tx.send(r).expect("приёмник жив");
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("map failed");
    let data = readback.slice(..).get_mapped_range().expect("map failed");
    let mut rgba = data.to_vec();
    drop(data);
    readback.unmap();
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    rgba
}

fn save_png(name: &str, rgba: &[u8]) {
    let out_dir = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out_dir).expect("artifacts/");
    let path = out_dir.join(format!("{name}.png"));
    let file = std::fs::File::create(&path).expect("создать файл");
    let mut png_enc = png::Encoder::new(std::io::BufWriter::new(file), WIDTH, HEIGHT);
    png_enc.set_color(png::ColorType::Rgba);
    png_enc.set_depth(png::BitDepth::Eight);
    png_enc
        .write_header()
        .expect("png header")
        .write_image_data(rgba)
        .expect("png данные");
    log::info!("saved {}", path.display());
}
