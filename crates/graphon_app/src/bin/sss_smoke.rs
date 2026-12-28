//! GPU A/B: deferred PBR and Surface Graph diffusion, opaque isolation.
use std::sync::mpsc;

use glam::Vec3;
use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::{GiMode, World};
use graphon_render::shader_graph::{ShaderGraph, SG_PARAMS_PAGE_FLOATS};
use graphon_render::snapshot::SgFrameGraph;
use graphon_render::Renderer;

const WIDTH: u32 = 768; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 512;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
const EYE: [f32; 3] = [0.0, 0.0, 0.9];
const LOOK: [f32; 3] = [0.0, 0.0, 0.0];
const SCENE: &str = r#"
scene:
  version: 1
  name: SSS diffusion smoke
settings:
  camera:
    orbit_radius: 0.9
    height: 0.0
    target: [0.0, 0.0, 0.0]
  sun:
    dir: [0.95, 0.0, 0.31]
    color: [1.0, 1.0, 1.0]
    intensity: 3.0
  ambient:
    sky: [0.04, 0.04, 0.04]
    sky_gain: 1.0
    ground: [0.04, 0.04, 0.04]
    ground_gain: 1.0
nodes:
- id: 1
  name: SSS
  kind: mesh
  transform:
    pos: [-0.16, 0.0, 0.0]
    scale: [0.23, 0.23, 0.23]
  mesh:
    source:
      path: procedural:sphere
    material:
      albedo: [0.65, 0.38, 0.20]
      roughness: 0.65
      metalness: 0.0
      transmission: 1.0
      sss_gain: 1.0
- id: 2
  name: Opaque control
  kind: mesh
  transform:
    pos: [0.16, 0.0, 0.0]
    scale: [0.23, 0.23, 0.23]
  mesh:
    source:
      path: procedural:sphere
    material:
      albedo: [0.65, 0.38, 0.20]
      roughness: 0.65
      metalness: 0.0
      transmission: 0.0
"#;

fn make_world(reg: &AssetRegistry) -> World {
    let scene = SceneData::from_ges_str(SCENE, reg).expect("SSS scene");
    let mut world = World::from_scene_in(&scene, reg);
    world.shadows_enabled = false;
    world.taa_enabled = false;
    world.gi_mode = GiMode::Off;
    world.auto_exposure_enabled = false;
    world.fog_enabled = false;
    world.ssr_enabled = false;
    world.bloom_enabled = false;
    world.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));
    world
}

/// Absolute RGB difference in a fixed region of the final sRGB image.
fn diff(a: &[u8], b: &[u8], x0: usize, x1: usize) -> (f64, u8, usize) {
    let mut total = 0u64;
    let mut max = 0u8;
    let mut changed = 0;
    for y in (HEIGHT as usize / 5)..(HEIGHT as usize * 4 / 5) {
        for x in x0..x1 {
            let i = (y * WIDTH as usize + x) * 4;
            let d = (0..3).map(|c| a[i + c].abs_diff(b[i + c])).max().unwrap();
            total += u64::from(d);
            max = max.max(d);
            if d >= 3 {
                changed += 1;
            }
        }
    }
    let count = (x1 - x0) * (HEIGHT as usize * 4 / 5 - HEIGHT as usize / 5);
    (total as f64 / count as f64, max, changed)
}

/// Рендер `frames` кадров (статика), возврат — последний кадр.
fn render_last(
    world: &mut World,
    frames: usize,
    shader_graph: bool,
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
        let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        if shader_graph {
            let uid = 0x535353u64;
            let mut graph = ShaderGraph::new_surface("SSS smoke");
            graph.nodes[0]
                .defaults
                .insert("subsurface_weight".into(), "1.0".into());
            snapshot.surface_graphs.push(SgFrameGraph {
                uid,
                graph,
                params_key: 0,
                params_page: [0.0; SG_PARAMS_PAGE_FLOATS],
                params_storage_rows: None,
                statics: Default::default(),
                identity_hash: uid,
                code: None,
            });
            let instance = snapshot
                .instances
                .iter_mut()
                .find(|i| i.model.w_axis.x < -0.05)
                .expect("left sphere");
            instance.material.shader = uid;
            instance.material.transmission = 0.0;
        }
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
        label: Some("cloth smoke"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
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
    let out = std::path::Path::new("artifacts/sss_smoke");
    std::fs::create_dir_all(out).expect("artifacts");
    let mut off = Vec::new();
    let mut on = Vec::new();
    for enabled in [false, true] {
        std::env::set_var("GRAPHON_SSS", if enabled { "1" } else { "0" });
        let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
        for graph in [false, true] {
            let mut world = make_world(&reg);
            let image = render_last(
                &mut world,
                4,
                graph,
                &device,
                &queue,
                &mut renderer,
                &target,
                &target_view,
                &buf,
            );
            let kind = if graph { "graph" } else { "pbr" };
            let state = if enabled { "on" } else { "off" };
            write_png(&out.join(format!("{kind}_{state}.png")), &image);
            let report = renderer.take_frame_report().expect("frame report");
            let found = report
                .stages
                .iter()
                .flat_map(|stage| stage.sub_passes.iter())
                .any(|pass| pass == "sss diffusion vertical + composite");
            assert_eq!(found, enabled, "SSS stage execution: {kind}");
            if enabled {
                on.push(image);
            } else {
                off.push(image);
            }
        }
    }
    for (i, kind) in ["pbr", "graph"].iter().enumerate() {
        let left = diff(&off[i], &on[i], 0, WIDTH as usize / 2);
        let right = diff(&off[i], &on[i], WIDTH as usize / 2, WIDTH as usize);
        println!("{kind}: SSS mean/max/changed={left:?}, opaque mean/max/changed={right:?}");
        assert!(
            left.1 >= 3 && left.2 >= 20,
            "diffusion must change the SSS sphere"
        );
        assert!(
            right.0 < 0.5 && right.2 < left.2 / 10 + 5,
            "opaque sphere must stay sharp"
        );
    }
    println!("SSS GPU A/B OK");
}
