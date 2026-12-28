//! Hardware acceptance: legacy Layer/spheres, independent fog switches and local fields.
//! Run in an isolated project with unchanged assets and shaders. Images are written
//! into FOG_QA_OUT (default: artifacts/fog_sources); assertions use GPU readback.
use std::sync::mpsc;

use glam::{Mat4, Quat, Vec3};
use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::{GiMode, World};
use graphon_render::snapshot::{
    FogBandKind, FogBandSnapshot, FogFieldFormat, FogFieldSnapshot, FogMediumSnapshot,
    FogVolumeSnapshot, VolumeShape,
};
use graphon_render::RenderSnapshot;
use graphon_render::Renderer;

#[path = "fog_bands_smoke/physical.rs"]
mod physical;
#[path = "transport_scene_probe/volume.rs"]
mod volume;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 128.0;
/// Камера чуть сверху, без крена: право мира = право экрана (проекция
/// проб ниже посчитана вручную: fov 50°, eye→look в плоскости xz=0).
const EYE: [f32; 3] = [0.0, 4.0, 12.0];
const LOOK: [f32; 3] = [0.0, 1.5, 0.0];
/// Куб в слое (центр y=2, лента level 2 w 1 → полоса ~0.5..3.5).
const PROBE_IN: (f32, f32, f32, f32) = (0.32, 0.40, 0.12, 0.12);
/// Куб над слоем (y=6 — луч к нему полосу не пересекает).
const PROBE_OUT: (f32, f32, f32, f32) = (0.57, 0.05, 0.12, 0.12);
const SCENE_YAML: &str = r#"
scene:
  version: 1
  name: 'Смоук: ленты тумана'
settings:
  camera:
    orbit_radius: 12.0
    height: 4.0
    target: [0.0, 1.5, 0.0]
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
  name: Куб в слое
  kind: mesh
  transform:
    pos: [-2.5, 2.0, 0.0]
  mesh:
    source:
      path: procedural:cube
    material:
      albedo: [0.85, 0.4, 0.3]
      roughness: 0.7
      metalness: 0.0
- id: 3
  name: Куб над слоем
  kind: mesh
  transform:
    pos: [2.5, 6.0, 0.0]
  mesh:
    source:
      path: procedural:cube
    material:
      albedo: [0.7, 0.7, 0.72]
      roughness: 0.7
      metalness: 0.0
"#;

fn luma(bgra: &[u8], i: usize) -> f64 {
    0.2126 * bgra[i + 2] as f64 + 0.7152 * bgra[i + 1] as f64 + 0.0722 * bgra[i] as f64
}

fn probe_iter(bgra: &[u8], probe: (f32, f32, f32, f32)) -> impl Iterator<Item = f64> + '_ {
    let (bx, by, w, h) = probe;
    let x0 = (bx * WIDTH as f32) as usize;
    let y0 = (by * HEIGHT as f32) as usize;
    let x1 = (x0 + (w * WIDTH as f32) as usize).min(WIDTH as usize);
    let y1 = (y0 + (h * HEIGHT as f32) as usize).min(HEIGHT as usize);
    (y0..y1).flat_map(move |y| (x0..x1).map(move |x| luma(bgra, (y * WIDTH as usize + x) * 4)))
}

/// Средняя |разница| люмы в пробе (8-бит).
fn mean_abs_diff(a: &[u8], b: &[u8], probe: (f32, f32, f32, f32)) -> f64 {
    let sum: f64 = probe_iter(a, probe)
        .zip(probe_iter(b, probe))
        .map(|(x, y)| (x - y).abs())
        .sum();
    sum / probe_iter(a, probe).count().max(1) as f64
}

/// Рендер `frames` кадров (статика), возврат — последний кадр.
fn render_last(
    world: &mut World,
    frames: usize,
    configure: &impl Fn(&mut RenderSnapshot),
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
        configure(&mut snapshot);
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

    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let info = adapter.get_info();
    assert_ne!(
        info.device_type,
        wgpu::DeviceType::Cpu,
        "physical GPU required"
    );
    println!("hardware={info:?} dims={WIDTH}x{HEIGHT}");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("fog bands smoke"),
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

    let reg = AssetRegistry::scan_read_only(std::path::Path::new(ASSETS_ROOT));
    let scene = SceneData::from_ges_str(SCENE_YAML, &reg).expect("встроенная сцена");
    let mut world = World::from_scene_in(&scene, &reg);
    // Солнце выключено сценой: только заполняющий свет. TAA/GI/SSAO/bloom
    // выкл — кадры детерминированы, туман виден по инскаттеру ambient.
    world.shadows_enabled = false;
    world.taa_enabled = false;
    world.gi_mode = GiMode::Off;
    world.ssao.enabled = false;
    world.bloom_enabled = false;
    world.dof_enabled = false;
    world.auto_exposure_enabled = false;
    world.fog_enabled = true;
    // Глобальный exp-профиль в ноль — изолируем ленты.
    world.fog.density = 0.0;
    world.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));
    let out = std::env::var_os("FOG_QA_OUT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("artifacts/fog_sources"));
    std::fs::create_dir_all(&out).expect("fog artifacts");
    if std::env::var_os("FOG_PHYSICAL_QA").is_some() {
        physical::run(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &target_view,
            &out,
        );
        return;
    }
    let mut render = |w: &mut World, config: &dyn Fn(&mut RenderSnapshot)| {
        render_last(
            w,
            1,
            &|s| config(s),
            &device,
            &queue,
            &mut renderer,
            &target,
            &target_view,
            &buf,
        )
    };
    cases(&mut world, &mut render, &out);
}

// GPU-visible luma differences in 8-bit levels. Preserve the tripod, exposure,
// opaque geometry and sky for both members of every comparison.
fn cases(
    world: &mut World,
    render: &mut impl FnMut(&mut World, &dyn Fn(&mut RenderSnapshot)) -> Vec<u8>,
    out: &std::path::Path,
) {
    type Roi = (f32, f32, f32, f32);
    const FULL: Roi = (0., 0., 1., 1.);
    const LEFT: Roi = (0.25, 0.24, 0.17, 0.42);
    const RIGHT: Roi = (0.58, 0.24, 0.17, 0.42);
    let extent = Vec3::new(9., 7., 2.);
    let center = Vec3::new(0., 3., 6.);
    let box_with = |id, spin, field| {
        let local =
            Mat4::from_scale_rotation_translation(extent, Quat::from_rotation_z(spin), center);
        FogMediumSnapshot {
            id,
            world_to_uvw: Mat4::from_translation(Vec3::splat(0.5)) * local.inverse(),
            tint: Vec3::new(1.0, 0.25, 0.05),
            density: 0.65,
            edge: 0.0,
            noise_strength: 0.0,
            field,
        }
    };
    let make_field = |uid, revision, format, half: bool, flip: bool| {
        const N: usize = 16;
        let mut bytes = vec![];
        for i in 0..N * N * N {
            let on = !half || ((i % N < N / 2) != flip);
            match format {
                FogFieldFormat::R8Unorm => bytes.push(if on { 255 } else { 0 }),
                FogFieldFormat::R16Float => {
                    bytes.extend_from_slice(&(if on { 0x3c00_u16 } else { 0 }).to_le_bytes())
                }
            }
        }
        FogFieldSnapshot {
            uid,
            revision,
            format,
            size: [N as u32; 3],
            scale: 1.,
            data: bytes.into(),
        }
    };
    let sphere = FogVolumeSnapshot {
        center,
        radius: 4.,
        tint: Vec3::new(0.05, 0.4, 1.0),
        density: 0.4,
        shader: 0,
        texture_layer: None,
        atlas: [1, 1],
        steps: 16,
        shadow_steps: 0,
        shadow_distance: 0.,
        world_to_local: Mat4::IDENTITY,
        shape: VolumeShape::Sphere,
    };
    let one = box_with(7, 0., None);
    let r8f = make_field(1001, 1, FogFieldFormat::R8Unorm, true, false);
    let r8 = box_with(7, 0., Some(r8f.clone()));
    let take = |render: &mut _,
                world: &mut World,
                global,
                local,
                fields: &[FogMediumSnapshot],
                spheres: &[FogVolumeSnapshot]| {
        let cb = |s: &mut RenderSnapshot| {
            s.fog_enabled = global;
            s.local_fog_enabled = local;
            s.fog_media = fields.to_vec();
            s.fog_volumes = spheres.to_vec();
        };
        call_render(render, world, &cb)
    };
    // Two legacy producers and all four switch states; first-frame transitions
    // are intentional (a stale local history must not survive disabling it).
    world.fog.bands = vec![FogBandSnapshot {
        kind: FogBandKind::Layer,
        density: 0.25,
        level: 2.,
        softness: 1.,
    }];
    take(render, world, false, false, &[], &[]); // first frame establishes IBL
    let off = take(render, world, false, false, &[], &[sphere]);
    let global = take(render, world, true, false, &[], &[sphere]);
    let both = take(render, world, true, true, &[], &[sphere]);
    let local = take(render, world, false, true, &[], &[sphere]);
    let off_again = take(render, world, false, false, &[one.clone()], &[sphere]);
    for (name, image) in [
        ("off", &off),
        ("global", &global),
        ("local-sphere", &local),
        ("both", &both),
    ] {
        write_png(&out.join(format!("{name}.png")), image);
    }
    let layer_in = mean_abs_diff(&global, &off, PROBE_IN);
    let layer_out = mean_abs_diff(&global, &off, PROBE_OUT);
    let sphere_delta = mean_abs_diff(&local, &off, FULL);
    let ignored = mean_abs_diff(&off, &off_again, FULL);
    println!("legacy Layer ROI in/out={layer_in:.4}/{layer_out:.4}; local sphere={sphere_delta:.4}; both-off stale={ignored:.5}");
    assert!(layer_in > 8.0 && layer_out < 3.0 && sphere_delta > 1.0 && ignored < 0.25);
    for other in [&global, &local] {
        assert!(mean_abs_diff(&both, other, FULL) > 1.0);
    }
    // Existing SG Volume graph receives only the Local gate, never the global
    // profile switch. It must not be evaluated twice. Use a constant profile
    // of zero and the authored transport fixture (no graph assets written).
    world.fog.bands.clear();
    let sg_only = |s: &mut RenderSnapshot, global, local| {
        volume::configure(s, "static", 0, 1);
        s.fog_enabled = global;
        s.local_fog_enabled = local;
    };
    call_render(render, world, &|s| sg_only(s, false, true)); // prepare generated pipeline
    let sg_l = call_render(render, world, &|s| sg_only(s, false, true));
    let sg_b = call_render(render, world, &|s| sg_only(s, true, true));
    let sg_g = call_render(render, world, &|s| sg_only(s, true, false));
    let sg_off = call_render(render, world, &|s| sg_only(s, false, false));
    let sg_diff = mean_abs_diff(&sg_l, &sg_off, FULL);
    let global_delta = mean_abs_diff(&sg_b, &sg_l, FULL);
    let forbidden = mean_abs_diff(&sg_g, &sg_off, FULL);
    println!("SG only delta={sg_diff:.4}, both/only delta={global_delta:.4}, global-only/off delta={forbidden:.4}");
    assert!(sg_diff > 0.1 && global_delta < 0.5 && forbidden < 0.5);
    write_png(&out.join("shader-volume.png"), &sg_l);
    // Legacy inactive river/terrain sources are intentionally ignored by the GPU.
    world.fog.bands = [FogBandKind::River, FogBandKind::Terrain]
        .into_iter()
        .map(|kind| FogBandSnapshot {
            kind,
            density: 1.,
            level: 4.,
            softness: 1.,
        })
        .collect();
    let disabled_legacy = take(render, world, true, false, &[], &[]);
    assert!(
        mean_abs_diff(&off, &disabled_legacy, FULL) < 0.25,
        "legacy River/Terrain became active fog"
    );
    world.fog.bands.clear();
    // Position-dependent density, orientation, two actual GPU texture formats and
    // hot replacement at the same UID (including change of format/dimensions).
    world.fog.bands.clear();
    let analytic = take(render, world, false, true, &[one.clone()], &[]);
    let half = take(render, world, false, true, &[r8.clone()], &[]);
    let flipped = take(
        render,
        world,
        false,
        true,
        &[box_with(7, std::f32::consts::PI, Some(r8f.clone()))],
        &[],
    );
    let reload = take(
        render,
        world,
        false,
        true,
        &[box_with(
            7,
            0.,
            Some(make_field(1001, 2, FogFieldFormat::R16Float, true, true)),
        )],
        &[],
    );
    for (name, image) in [
        ("analytic", &analytic),
        ("baked-left-r8", &half),
        ("rotated", &flipped),
        ("hot-reload-r16", &reload),
    ] {
        write_png(&out.join(format!("{name}.png")), image);
    }
    let l = mean_abs_diff(&half, &off, LEFT);
    let r = mean_abs_diff(&half, &off, RIGHT);
    let lf = mean_abs_diff(&flipped, &off, LEFT);
    let rf = mean_abs_diff(&flipped, &off, RIGHT);
    let rr = mean_abs_diff(&reload, &flipped, FULL);
    println!("half field vs off L/R={l:.3}/{r:.3}; rotated={lf:.3}/{rf:.3}; R16 reload vs rotated R8={rr:.4}");
    assert!(l > r + 2. && rf > lf + 2. && rr < 0.75);
    let full = box_with(
        7,
        0.,
        Some(make_field(1002, 1, FogFieldFormat::R8Unorm, false, false)),
    );
    let full_img = take(render, world, false, true, &[full.clone()], &[]);
    let uniform_equivalence = mean_abs_diff(&analytic, &full_img, FULL);
    println!("uniform field vs analytic {uniform_equivalence:.4}");
    assert!(uniform_equivalence < 1.0 && mean_abs_diff(&analytic, &off, FULL) > 1.);
    let mut second = full.clone();
    second.id = 8;
    second.tint = Vec3::new(0.1, 0.2, 1.0);
    let overlay = take(
        render,
        world,
        false,
        true,
        &[full.clone(), second.clone()],
        &[],
    );
    let reversed = take(render, world, false, true, &[second, full.clone()], &[]);
    write_png(&out.join("overlap.png"), &overlay);
    let additive = mean_abs_diff(&overlay, &full_img, FULL);
    let order = mean_abs_diff(&overlay, &reversed, FULL);
    println!("overlap changes image={additive:.4}; order delta={order:.4}");
    assert!(additive > 0.5 && order < 0.5);
    let mut bad = full.clone();
    let field = bad.field.as_mut().unwrap();
    field.revision += 1;
    field.data = vec![42].into();
    let malformed = take(render, world, false, true, &[bad], &[]);
    let malformed_delta = mean_abs_diff(&off, &malformed, FULL);
    println!("malformed vs off={malformed_delta:.5}");
    assert!(malformed_delta < 0.25);
    // Four device-independent bindings are selected by persistent ID. An extra
    // bright field must not displace any of the four dimmer, earlier ones.
    let mut budget_fields: Vec<_> = (0..5)
        .map(|i| {
            let field = make_field(800 + i, 1, FogFieldFormat::R8Unorm, false, false);
            let mut m = box_with(500 + i, 0., Some(field));
            m.density = if i == 4 { 0.6 } else { 0.02 };
            m.tint = if i == 4 {
                Vec3::new(0.0, 1.0, 0.0)
            } else {
                Vec3::new(1.0, 0.02, 0.02)
            };
            m
        })
        .collect();
    let at_cap = take(render, world, false, true, &budget_fields[..4], &[]);
    budget_fields.reverse();
    let overflow = take(render, world, false, true, &budget_fields, &[]);
    let budget_delta = mean_abs_diff(&at_cap, &overflow, FULL);
    println!("budget fifth ID reversed input vs accepted four: {budget_delta:.4}");
    assert!(budget_delta < 0.5);
    // Four invalid negative-cache entries may not consume the four real slots.
    let mut invalids: Vec<_> = (0..4)
        .map(|i| {
            let mut bad = make_field(1800 + i, 1, FogFieldFormat::R16Float, false, false);
            let mut poison = bad.data.to_vec();
            poison[..2].copy_from_slice(&0x7e00u16.to_le_bytes());
            bad.data = poison.into();
            box_with(1 + i, 0., Some(bad))
        })
        .collect();
    invalids.push(full);
    let with_nan = take(render, world, false, true, &invalids, &[]);
    let nan_delta = mean_abs_diff(&full_img, &with_nan, FULL);
    println!("four invalid R16 fields vs only valid R8: {nan_delta:.4}");
    assert!(nan_delta < 0.5);

    // Four low-ID but distant fields must not starve a valid visible fifth
    // under the binding cap. The camera teleports to the formerly distant area,
    // where it must see the same visible field contents on the very next frame.
    let translated = |mut m: FogMediumSnapshot, d: Vec3| {
        m.world_to_uvw *= Mat4::from_translation(-d);
        m
    };
    let d = Vec3::new(0., 0., -1000.);
    let remote = vec![
        translated(
            box_with(
                1,
                0.,
                Some(make_field(24001, 1, FogFieldFormat::R8Unorm, false, false)),
            ),
            d,
        ),
        translated(
            box_with(
                2,
                0.,
                Some(make_field(24002, 1, FogFieldFormat::R8Unorm, false, false)),
            ),
            d,
        ),
        translated(
            box_with(
                3,
                0.,
                Some(make_field(24003, 1, FogFieldFormat::R8Unorm, false, false)),
            ),
            d,
        ),
        translated(
            box_with(
                4,
                0.,
                Some(make_field(24004, 1, FogFieldFormat::R8Unorm, false, false)),
            ),
            d,
        ),
    ];
    let visible = box_with(
        500,
        0.,
        Some(make_field(24999, 1, FogFieldFormat::R8Unorm, false, false)),
    );
    let mut scene = remote.clone();
    scene.push(visible.clone());
    let only = take(
        render,
        world,
        false,
        true,
        std::slice::from_ref(&visible),
        &[],
    );
    let combined = take(render, world, false, true, &scene, &[]);
    let visible_delta = mean_abs_diff(&only, &combined, FULL);
    println!("far fields do not starve visible: {visible_delta:.4}");
    assert!(visible_delta < 0.5);
    world.set_free_camera(Vec3::from(EYE) + d, Vec3::from(LOOK) + d);
    let pivot = take(render, world, false, true, &scene, &[]);
    let reference = take(render, world, false, true, &remote, &[]);
    let cut_delta = mean_abs_diff(&pivot, &reference, FULL);
    println!("teleport to remote field set fresh vs same set: {cut_delta:.4}");
    assert!(cut_delta < 1.0);
    world.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));
    // Z-slice transitions: thin slab (0.5 m vs 2 m grid step) perpendicular
    // to the viewing direction; move the eye by 0.25m for a full slice phase.
    world.fog.max_distance = 128.;
    let mut thin = one;
    thin.world_to_uvw = Mat4::from_translation(Vec3::splat(0.5))
        * Mat4::from_scale_rotation_translation(
            Vec3::new(8., 5., 0.5),
            Quat::IDENTITY,
            Vec3::new(0., 3.5, 8.),
        )
        .inverse();
    let mut baked_thin = thin.clone();
    baked_thin.world_to_uvw = Mat4::from_translation(Vec3::splat(0.5))
        * Mat4::from_scale_rotation_translation(
            Vec3::new(8., 5., 8.),
            Quat::IDENTITY,
            Vec3::new(0., 3.5, 4.0),
        )
        .inverse();
    let mut slab = vec![0u8; 16 * 16 * 16];
    slab[14 * 16 * 16..15 * 16 * 16].fill(255);
    baked_thin.field = Some(FogFieldSnapshot {
        uid: 32001,
        revision: 1,
        format: FogFieldFormat::R8Unorm,
        size: [16; 3],
        scale: 1.,
        data: slab.into(),
    });
    // One world-space slab near z=7.25 (within the 8m depth volume); all sample
    // phases are compared with the same clear image, not with adjacent poses.
    let mut baked_min = f64::INFINITY;
    let mut min = f64::INFINITY;
    let mut max = 0.0_f64;
    let mut thin_log = String::from("step,offset_m,roi_mae_analytic,roi_mae_baked\n");
    for i in 0..=8 {
        let d = Vec3::Z * (i as f32 * 0.25);
        world.set_free_camera(Vec3::from(EYE) + d, Vec3::from(LOOK) + d);
        let clear = take(render, world, false, false, &[], &[]);
        let slab = take(render, world, false, true, std::slice::from_ref(&thin), &[]);
        let v = mean_abs_diff(&clear, &slab, (0.32, 0.30, 0.36, 0.34));
        let baked = take(
            render,
            world,
            false,
            true,
            std::slice::from_ref(&baked_thin),
            &[],
        );
        let bv = mean_abs_diff(&clear, &baked, (0.32, 0.30, 0.36, 0.34));
        baked_min = baked_min.min(bv);
        thin_log.push_str(&format!("{i},{:.2},{v:.6},{bv:.6}\n", d.z));
        min = min.min(v);
        max = max.max(v);
    }
    std::fs::write(out.join("thin.csv"), thin_log).unwrap();
    println!("thin 0.5m MAE through slice cycle={min:.3}..{max:.3}");
    println!("thin baked min MAE={baked_min:.3}");
    assert!(
        min > 0.75 && baked_min > 0.75,
        "thin interface vanished at one camera phase"
    );
}
fn call_render<R>(r: &mut R, w: &mut World, cb: &dyn Fn(&mut RenderSnapshot)) -> Vec<u8>
where
    R: FnMut(&mut World, &dyn Fn(&mut RenderSnapshot)) -> Vec<u8>,
{
    r(w, cb)
}
