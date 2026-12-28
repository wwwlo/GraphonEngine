//! Headless sky regression. Set SKY_RUN to select an artifacts subdirectory.
//! Two frozen instants 60 s apart reveal cloud motion without simulation drift.
#[path = "sky_atmosphere_smoke/time_of_day.rs"]
mod time_of_day;
use graphon_app::{
    asset_ids::{AssetRegistry, ASSETS_ROOT},
    scene::SceneData,
    world::{GiMode, SkyMode, World},
};
use graphon_render::Renderer;
use std::sync::mpsc;
const WIDTH: u32 = 768;
const HEIGHT: u32 = 432;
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

    if std::env::args().nth(1).as_deref() == Some("--time-of-day") {
        return time_of_day::run();
    }
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let info = adapter.get_info();
    assert_ne!(info.device_type, wgpu::DeviceType::Cpu);
    println!("physical={info:?} dims={WIDTH}x{HEIGHT}");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("sky atmosphere smoke"),
        required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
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
    let reg = AssetRegistry::scan_read_only(std::path::Path::new(ASSETS_ROOT));
    let dir = std::path::PathBuf::from("artifacts/sky-atmosphere")
        .join(std::env::var("SKY_RUN").unwrap_or_else(|_| "current".into()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("adapter.txt"),
        format!(
            "{:?} debug={} {}x{} dt=1/60",
            adapter.get_info(),
            cfg!(debug_assertions),
            WIDTH,
            HEIGHT
        ),
    )
    .unwrap();
    // Keep the baseline cases on their original frame indices and jitter phases.
    let effects = |renderer: &mut Renderer| {
        run_sky_effects(&device, &queue, renderer, &target, &target_view, &dir, &reg);
    };
    if std::env::var_os("SKY_EFFECTS_ONLY").is_some() {
        return effects(&mut renderer);
    }
    let mut scene = SceneData::demo();
    scene.objects.truncate(6);
    scene.particles.clear();
    scene.objects[3].material.roughness = 0.03;
    scene.objects[1].scale = [1.6, 3., 0.4];
    for (i, d) in [1000., 10000.].into_iter().enumerate() {
        let mut slope = scene.objects[1].clone();
        slope.id = 900 + i as u64;
        slope.pos = [if i == 0 { -d * 0.52 } else { d * 0.48 }, 0., -d];
        slope.scale = [d * 0.66, d * 0.18, d * 0.25];
        slope.rot_z = if i == 0 { -0.21 } else { 0.24 };
        slope.rot_y = 0.;
        scene.objects.push(slope);
    }
    let mut water = scene.objects[5].clone();
    water.id = 902;
    water.mesh = "plane".into();
    water.pos = [3., 0.03, 3.];
    water.scale = [3., 1., 3.];
    water.material.ior = 1.333;
    water.material.albedo = [0.1, 0.42, 0.55];
    scene.objects.push(water);
    scene.sky_env_rel = Some("textures/HDRI/blau_river_4k.exr".into());
    scene.sky_graph_rel = Some("shader_graphs/sky_demo.gsg".into());
    let mut world = World::from_scene_in(&scene, &reg);
    world.taa_enabled = false;
    world.gi_mode = GiMode::Off;
    world.auto_exposure_enabled = false;
    world.fog_enabled = false;
    world.local_fog_enabled = false;
    world.exposure = 1.;
    world.orbit_yaw = std::f32::consts::FRAC_PI_2;
    world.camera_target.y = 3.5;
    use graphon_render::atmosphere::CloudMode;
    let mut cases = vec![
        ("Procedural", SkyMode::Procedural),
        ("Hdri", SkyMode::Hdri),
        ("Graph", SkyMode::Graph),
    ];
    for name in [
        "sun-6",
        "sun0",
        "sun5",
        "sun45",
        "sun85",
        "clear",
        "static",
        "dynamic",
        "fog",
        "windless",
        "empty",
        "zenith",
        "east",
        "west",
        "south",
        "horizon",
        "particles",
    ] {
        cases.push((name, SkyMode::Atmosphere));
    }
    let mut clear = Vec::new();
    for (name, mode) in cases {
        let mut previous = Vec::new();
        if name == "particles" {
            let mut effect = SceneData::demo().particles.remove(0);
            effect.params.blend = graphon_app::particles::ParticleBlend::Alpha;
            effect.params.depth_write = true;
            scene.particles.push(effect);
            world = World::from_scene_in(&scene, &reg);
            for _ in 0..60 {
                world.update(1. / 60.);
            }
        }
        world.set_sky_mode(mode).unwrap();
        for i in 0..2 {
            world.time_s = 1.;
            if mode == SkyMode::Atmosphere {
                let el = name
                    .strip_prefix("sun")
                    .map_or(16., |s| s.parse::<f32>().unwrap());
                world.sun.dir_to_light = graphon_app::world::sun_dir_from_angles(10., el);
                world.sun.color = glam::Vec3::ONE;
                world.sun.intensity = 8.;
                world.sun.sun_size = 0.009;
                world.fog_enabled = name == "fog";
                world.local_fog_enabled = name == "fog";
                world.orbit_yaw = match name {
                    "east" => 0.,
                    "west" => std::f32::consts::PI,
                    "south" => -std::f32::consts::FRAC_PI_2,
                    _ => std::f32::consts::FRAC_PI_2,
                };
                world.camera_target.y = if name == "zenith" { 40. } else { 3.5 };
                if name == "horizon" {
                    world.camera_target.y = 8.;
                }
                let c = &mut world.atmosphere.clouds;
                *c = Default::default();
                c.mode = match name {
                    "static" => CloudMode::Static,
                    "clear" | "sun-6" | "sun0" | "sun5" | "sun45" | "sun85" => CloudMode::Off,
                    _ => CloudMode::Dynamic2D,
                };
                if name == "windless" {
                    c.wind_mps = [0.; 2];
                }
                if name == "empty" {
                    c.coverage = 0.;
                }
                world.time_s += i as f32 * 60.;
            }
            let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, 55., 0.1, 15000.);
            if name == "particles" {
                assert!(!snapshot.particles.records.is_empty());
            }
            let commands = renderer.render(
                &device,
                &queue,
                &snapshot,
                &target_view,
                (WIDTH, HEIGHT),
                false,
            );
            queue.submit([commands]);
            if name == "clear" && i == 0 {
                let (t, _, _) = renderer
                    .readback_source("atmosphere transmittance")
                    .unwrap();
                check_lut(&read(&device, &queue, &t));
            }
            let (hdr, fmt, _) = renderer.readback_source("fogged").unwrap();
            let raw = read(&device, &queue, &hdr);
            if fmt == wgpu::TextureFormat::Rgba16Float {
                let rgb: Vec<_> = raw
                    .chunks_exact(8)
                    .take(WIDTH as usize * 96)
                    .flat_map(|px| {
                        [0, 2, 4]
                            .map(|j| exr::prelude::f16::from_le_bytes([px[j], px[j + 1]]).to_f32())
                    })
                    .collect();
                assert!(
                    rgb.iter().all(|v| v.is_finite()),
                    "{name}: non-finite radiance"
                );
                let difference = |reference: &[f32]| {
                    assert_eq!(rgb.len(), reference.len());
                    rgb.iter()
                        .zip(reference)
                        .map(|(x, y)| (x - y).abs())
                        .sum::<f32>()
                        / rgb.len() as f32
                };
                if name == "clear" {
                    clear.clone_from(&rgb);
                }
                if name == "empty" {
                    assert!(difference(&clear) < 0.001);
                }
                if i == 1 {
                    let change = difference(&previous);
                    println!("{name}: sky mean absolute change {change:.7}");
                    match name {
                        "dynamic" => assert!(change > 0.005),
                        "static" | "windless" | "empty" => assert!(change < 0.001),
                        _ => {}
                    }
                }
                previous = rgb;
            }
            std::fs::write(dir.join(format!("{name}-{i}-{fmt:?}.raw")), raw).unwrap();
            let out = read(&device, &queue, &target);
            write_png(&dir.join(format!("{name}-{i}.png")), &out);
        }
    }
    run_volumetric_stage4(
        &device,
        &queue,
        &mut renderer,
        &target,
        &target_view,
        &dir,
        &reg,
    );
    effects(&mut renderer);
}

fn hdr_rgb_bytes(raw: &[u8], w: u32, h: u32) -> Vec<f32> {
    let mut out = Vec::with_capacity((w * h * 3) as usize);
    for px in raw.chunks_exact(8).take((w * h) as usize) {
        for ch in 0..3 {
            let off = ch * 2;
            out.push(exr::prelude::f16::from_le_bytes([px[off], px[off + 1]]).to_f32());
        }
    }
    out
}

fn check_finite(tag: &str, rgb: &[f32]) {
    assert!(rgb.iter().all(|v| v.is_finite()), "{tag}: non-finite HDR");
}

fn mean_lum(rgb: &[f32]) -> f32 {
    let n = (rgb.len() / 3).max(1) as f32;
    let sum: f32 = rgb
        .chunks_exact(3)
        .map(|p| 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2])
        .sum();
    sum / n
}

fn roi_mad(a: &[f32], b: &[f32], w: u32, h: u32, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
    let mut sum = 0.0f64;
    let mut count = 0usize;
    let ix0 = (x0 * w as f32) as u32;
    let ix1 = (x1 * w as f32) as u32;
    let iy0 = (y0 * h as f32) as u32;
    let iy1 = (y1 * h as f32) as u32;
    for y in iy0.min(h)..iy1.min(h) {
        for x in ix0.min(w)..ix1.min(w) {
            let o = ((y * w + x) * 3) as usize;
            sum += ((a[o] - b[o]).abs() + (a[o + 1] - b[o + 1]).abs() + (a[o + 2] - b[o + 2]).abs())
                as f64
                / 3.0;
            count += 1;
        }
    }
    if count == 0 {
        0.0
    } else {
        (sum / count as f64) as f32
    }
}

fn render_hdr_frame(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    world: &mut World,
    _target: &wgpu::Texture,
    target_view: &wgpu::TextureView,
    far: f32,
) -> (Vec<f32>, u32, u32) {
    let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, 55., 0.1, far);
    let commands = renderer.render(
        device,
        queue,
        &snapshot,
        target_view,
        (WIDTH, HEIGHT),
        false,
    );
    queue.submit([commands]);
    let (hdr, fmt, size) = renderer.readback_source("fogged").expect("fogged readback");
    assert_eq!(fmt, wgpu::TextureFormat::Rgba16Float);
    let raw = read(device, queue, &hdr);
    let out = hdr_rgb_bytes(&raw, size.0, size.1);
    check_finite("smoke frame", &out);

    (out, size.0, size.1)
}

fn save_frame_png(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::Texture,
    dir: &std::path::Path,
    name: &str,
) {
    let out = read(device, queue, target);
    write_png(&dir.join(format!("{name}.png")), &out);
}

fn run_sky_effects(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target: &wgpu::Texture,
    target_view: &wgpu::TextureView,
    dir: &std::path::Path,
    reg: &AssetRegistry,
) {
    use glam::Vec3;
    use graphon_render::atmosphere::{AuroraMode, CloudMode, CloudProfile};
    let mut scene = SceneData::demo();
    scene.sky_mode = SkyMode::Atmosphere;
    scene.particles.clear();
    scene.objects.truncate(2);
    let roof = &mut scene.objects[1];
    roof.mesh = "cube".into();
    roof.pos = [0., 5., 8.];
    roof.rot_y = 0.;
    roof.scale = [8., 0.4, 18.];
    let mut world = World::from_scene_in(&scene, reg);
    world.taa_enabled = false;
    world.auto_exposure_enabled = false;
    world.gi_mode = GiMode::Off;
    world.fog_enabled = false;
    world.local_fog_enabled = false;
    world.exposure = 1.;
    world.sun.color = Vec3::ONE;
    world.sun.intensity = 8.;
    world.atmosphere.clouds.profile = CloudProfile::Reference;
    world.atmosphere.clouds.coverage = 1.;
    world.atmosphere.clouds.density = 8.;
    let outside = Vec3::new(30., 2., 0.);
    let view = Vec3::new(0., 0.36, -1.);
    world.set_free_camera(outside, outside + view);
    let sun = |el| graphon_app::world::sun_dir_from_angles(180., el);
    world.sun.dir_to_light = sun(-18.);
    let frame = |renderer: &mut Renderer, world: &mut World, name: &str| {
        let (rgb, _, _) =
            render_hdr_frame(device, queue, renderer, world, target, target_view, 60000.);
        save_frame_png(device, queue, target, dir, name);
        rgb
    };
    let panorama = |renderer: &Renderer| {
        let (tex, _, (w, h)) = renderer.readback_source("atmosphere panorama").unwrap();
        hdr_rgb_bytes(&read(device, queue, &tex), w, h)
    };
    let difference = |a: &[f32], b: &[f32]| roi_mad(a, b, WIDTH, HEIGHT, 0., 0., 1., 0.8);
    let night = frame(renderer, &mut world, "night");
    let dark = panorama(renderer);
    for mode in [AuroraMode::Flat, AuroraMode::Volumetric] {
        world.atmosphere.aurora.mode = mode;
        world.time_s = 1.;
        let first = frame(renderer, &mut world, &format!("aurora-{mode:?}"));
        let sky = panorama(renderer);
        assert!(mean_lum(&sky) > mean_lum(&dark) + 0.001);
        world.time_s = 21.;
        let next = frame(renderer, &mut world, &format!("aurora-{mode:?}-moved"));
        let glow = difference(&night, &first);
        let motion = difference(&first, &next);
        println!("aurora {mode:?} HDR change {glow:.6} motion {motion:.6}");
        assert!(glow > 0.001 && motion > 0.0001);
        if mode == AuroraMode::Flat {
            for clouds in [CloudMode::Dynamic2D, CloudMode::Volumetric] {
                world.atmosphere.clouds.mode = clouds;
                let covered = frame(renderer, &mut world, &format!("aurora-behind-{clouds:?}"));
                let residual = difference(&night, &covered);
                println!("aurora behind {clouds:?} HDR change {residual:.6}");
                assert!(residual < glow * 0.6);
            }
            world.atmosphere.clouds.mode = CloudMode::Off;
        }
    }
    // Emission has unit transmission. History must still accumulate it.
    world.debug_view = graphon_render::DebugView::CloudHistory;
    for profile in [CloudProfile::High, CloudProfile::Medium] {
        world.atmosphere.clouds.profile = profile;
        let _ = frame(renderer, &mut world, &format!("aurora-{profile:?}-reset"));
        let history = frame(renderer, &mut world, &format!("aurora-{profile:?}-history"));
        let weight = mean_lum(&history);
        println!("aurora {profile:?} history {weight:.6}");
        assert!(
            weight > 0.01,
            "no temporal accumulation for {profile:?} aurora"
        );
    }
    world.debug_view = graphon_render::DebugView::Final;
    world.atmosphere.clouds.profile = CloudProfile::Reference;
    world.sun.dir_to_light = sun(18.);
    let day = frame(renderer, &mut world, "aurora-day");
    world.atmosphere.aurora.mode = AuroraMode::Off;
    let clear = frame(renderer, &mut world, "rainbow-dry");
    assert!(difference(&day, &clear) < 0.0001);
    let mut bow = |world: &mut World, name: &str| {
        world.atmosphere.moisture = 0.;
        let dry = frame(renderer, world, &format!("{name}-off"));
        let before = panorama(renderer);
        world.atmosphere.moisture = 1.;
        let wet = frame(renderer, world, name);
        assert_eq!(before, panorama(renderer), "rainbow leaked into IBL");
        let delta = difference(&dry, &wet);
        println!("{name} HDR change {delta:.7}");
        delta
    };
    let lit = bow(&mut world, "rainbow");
    world.set_free_camera(outside, outside + world.sun.dir_to_light);
    let toward = bow(&mut world, "rainbow-toward");
    let inside = Vec3::new(0., 2., 0.);
    world.set_free_camera(inside, inside + view);
    let roof = bow(&mut world, "rainbow-roof");
    world.set_free_camera(outside, outside + view);
    world.atmosphere.clouds.mode = CloudMode::Dynamic2D;
    let shadow = bow(&mut world, "rainbow-cloud-shadow");
    world.atmosphere.clouds.coverage = 0.;
    let restored = bow(&mut world, "rainbow-restored");
    assert!(lit > 0.001 && toward < 0.0001 && restored > lit * 0.95);
    assert!(roof < lit * 0.01 && shadow < lit * 0.01);

    // Replacing the solar atlas must also rebind the spatial fog apply group.
    // Keep the spatial adapter active, but isolate solar visibility from
    // changing froxel jitter and the previous camera's two-frame reconstruction.
    world.fog_enabled = true;
    world.local_fog_enabled = true;
    world.fog.density = 0.;
    world.shadows.cascade_size = 512;
    let settings = &mut world.shadows.dithering;
    settings.complementary_alpha = true;
    settings.camera_two_frame = true;
    settings.full_coverage = true;
    settings.temporal = false;
    settings.spatial = true;
    settings.atrous_iterations = 1;
    let outside_fog = bow(&mut world, "rainbow-spatial");
    world.shadows.cascade_size = 1024;
    world.set_free_camera(inside, inside + view);
    let inside_fog = bow(&mut world, "rainbow-spatial-roof");
    assert!(outside_fog > 0.0001 && inside_fog < outside_fog * 0.01);
}

fn run_volumetric_stage4(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target: &wgpu::Texture,
    target_view: &wgpu::TextureView,
    dir: &std::path::Path,
    reg: &AssetRegistry,
) {
    use graphon_render::atmosphere::{CloudMode, CloudProfile};
    let mut scene = SceneData::demo();
    scene.objects.truncate(6);
    scene.particles.clear();
    scene.objects[3].material.roughness = 0.03;
    scene.objects[1].scale = [1.6, 3., 0.4];
    // High mountain piercing the cloud layer (base 1800..2400 m, top above layer).
    let mut mountain = scene.objects[1].clone();
    mountain.id = 905;
    mountain.pos = [-260., 1550., -1100.];
    mountain.scale = [700., 3000., 600.];
    mountain.rot_z = 0.;
    mountain.rot_y = 0.12;
    scene.objects.push(mountain);
    // Glass sphere on the view ray toward the cloud layer (id 906).
    let mut glass = scene.objects[3].clone();
    glass.id = 906;
    glass.mesh = scene.objects[3].mesh.clone();
    glass.pos = [0., 23., 887.];
    glass.scale = [4., 4., 4.];
    glass.material.material = Some("materials/demo_glass.gmat".into());
    let glass_index = scene.objects.len();
    scene.objects.push(glass);

    let mut world = World::from_scene_in(&scene, reg);
    world.taa_enabled = false;
    world.gi_mode = GiMode::Off;
    world.auto_exposure_enabled = false;
    world.fog_enabled = false;
    world.local_fog_enabled = false;
    world.exposure = 1.;
    world.sun.dir_to_light = graphon_app::world::sun_dir_from_angles(25., 22.);
    world.sun.color = glam::Vec3::ONE;
    world.sun.intensity = 8.;
    world.sun.sun_size = 0.009;
    world.time_s = 5.;

    let render_with = |world: &mut World,
                       renderer: &mut Renderer,
                       clouds: CloudMode,
                       cov: f32,
                       profile: CloudProfile,
                       fog_on: bool|
     -> (Vec<f32>, u32, u32) {
        world.set_sky_mode(SkyMode::Atmosphere).unwrap();
        world.fog_enabled = fog_on;
        world.local_fog_enabled = fog_on;
        let c = &mut world.atmosphere.clouds;
        c.mode = clouds;
        c.coverage = cov;
        c.profile = profile;
        c.density = 1.6;
        c.base_m = 1800.;
        c.thickness_m = 600.;
        render_hdr_frame(device, queue, renderer, world, target, target_view, 60000.)
    };

    // 1. Volumetric off vs coverage=0 vs half coverage (Fog off path).
    let (off_rgb, w, h) = render_with(
        &mut world,
        renderer,
        CloudMode::Off,
        0.,
        CloudProfile::Reference,
        false,
    );
    save_frame_png(device, queue, target, dir, "vol-4-off");

    let (empty_rgb, _, _) = render_with(
        &mut world,
        renderer,
        CloudMode::Volumetric,
        0.,
        CloudProfile::Reference,
        false,
    );
    let empty_diff = roi_mad(&off_rgb, &empty_rgb, w, h, 0.0, 0.0, 1.0, 1.0);
    println!("vol stage4: empty vs off full-frame MAD = {empty_diff:.6}");
    assert!(
        empty_diff < 0.001,
        "Volumetric coverage=0 differs from Off: {empty_diff}"
    );

    let (half_rgb, _, _) = render_with(
        &mut world,
        renderer,
        CloudMode::Volumetric,
        0.5,
        CloudProfile::Reference,
        false,
    );
    save_frame_png(device, queue, target, dir, "vol-4-half-fogoff");
    let cloud_diff = roi_mad(&off_rgb, &half_rgb, w, h, 0.0, 0.0, 1.0, 1.0);
    // This camera sees sky only above the horizon at y ≈ 0.15.
    let sky_change = roi_mad(&off_rgb, &half_rgb, w, h, 0.0, 0.0, 1.0, 0.12);
    println!("vol stage4: half vs off MAD full={cloud_diff:.5} sky_roi={sky_change:.5}");
    assert!(
        sky_change > 0.01,
        "Volumetric clouds did not alter sky radiance"
    );

    // 2. Fog enabled vs disabled composition stays finite and bounded.
    for _ in 0..12 {
        let _ = render_with(
            &mut world,
            renderer,
            CloudMode::Volumetric,
            0.5,
            CloudProfile::Reference,
            true,
        );
    }
    let (fog_rgb, _, _) = render_with(
        &mut world,
        renderer,
        CloudMode::Volumetric,
        0.5,
        CloudProfile::Reference,
        true,
    );
    save_frame_png(device, queue, target, dir, "vol-4-half-fogon");
    assert!(mean_lum(&fog_rgb).is_finite() && mean_lum(&fog_rgb) > 0.0);
    let fog_change = roi_mad(&half_rgb, &fog_rgb, w, h, 0.0, 0.1, 1.0, 0.9);
    println!(
        "vol stage4: fog on vs off delta = {fog_change:.5} (lum off={:.4}, fog={:.4})",
        mean_lum(&half_rgb),
        mean_lum(&fog_rgb)
    );
    assert!(
        fog_change > 0.0005,
        "local fog had no effect in volumetric composition"
    );

    // 3. Glass sphere on cloud background: non-black lit background and clean surroundings.
    {
        world.set_free_camera(
            glam::Vec3::new(0., 20., 900.),
            glam::Vec3::new(0., 420., -1200.),
        );
        let _ = render_with(
            &mut world,
            renderer,
            CloudMode::Volumetric,
            0.5,
            CloudProfile::Reference,
            false,
        );
        let display_rgb = || {
            read(device, queue, target)
                .chunks_exact(4)
                .flat_map(|p| [p[2], p[1], p[0]])
                .map(|c| f32::from(c) / 255.)
                .collect::<Vec<_>>()
        };
        let _ = render_with(
            &mut world,
            renderer,
            CloudMode::Volumetric,
            0.5,
            CloudProfile::Reference,
            false,
        );
        save_frame_png(device, queue, target, dir, "vol-4-glass-on-clouds");
        let glass_on = display_rgb();
        let mut scene_ng = scene.clone();
        scene_ng.objects.remove(glass_index);
        let mut w_ng = World::from_scene_in(&scene_ng, reg);
        w_ng.taa_enabled = false;
        w_ng.gi_mode = GiMode::Off;
        w_ng.auto_exposure_enabled = false;
        w_ng.fog_enabled = false;
        w_ng.local_fog_enabled = false;
        w_ng.exposure = 1.;
        w_ng.sun.dir_to_light = world.sun.dir_to_light;
        w_ng.sun.color = world.sun.color;
        w_ng.sun.intensity = world.sun.intensity;
        w_ng.sun.sun_size = world.sun.sun_size;
        w_ng.set_sky_mode(SkyMode::Atmosphere).unwrap();
        w_ng.atmosphere = world.atmosphere;
        w_ng.time_s = 5.;
        w_ng.set_free_camera(
            glam::Vec3::new(0., 20., 900.),
            glam::Vec3::new(0., 420., -1200.),
        );
        let _ = render_hdr_frame(
            device,
            queue,
            renderer,
            &mut w_ng,
            target,
            target_view,
            60000.,
        );
        let glass_off = display_rgb();
        let glass_mad = roi_mad(&glass_on, &glass_off, w, h, 0.44, 0.42, 0.56, 0.62);
        println!("vol stage4: glass vs no-glass center ROI MAD = {glass_mad:.5}");
        assert!(
            glass_mad > 0.0005,
            "glass sphere did not render in front of volumetric clouds"
        );
    }

    // Keep an actual transparent object and volumetric cloud background
    // while switching only the local fog source. Compare against the fresh
    // both-off image, not against a different sky or transparent material.
    world.fog_enabled = false;
    world.local_fog_enabled = false;
    let (clear, _, _) = render_hdr_frame(
        device,
        queue,
        renderer,
        &mut world,
        target,
        target_view,
        60000.,
    );
    let saved_volumes = std::mem::take(&mut world.fog_volume_nodes);
    let at = glam::Mat4::from_translation(glam::Vec3::new(0., 22., 891.));
    let mut sphere = saved_volumes.first().expect("demo legacy sphere").clone();
    sphere.id = 987654321;
    sphere.local = at;
    sphere.transform = at;
    sphere.radius = 6.;
    sphere.density = 0.6;
    sphere.tint = [0.8, 0.2, 0.1];
    world.fog_volume_nodes.push(sphere);
    world.local_fog_enabled = true;
    let (local, _, _) = render_hdr_frame(
        device,
        queue,
        renderer,
        &mut world,
        target,
        target_view,
        60000.,
    );
    save_frame_png(device, queue, target, dir, "vol-4-glass-local-fog");
    world.local_fog_enabled = false;
    let (clear_again, _, _) = render_hdr_frame(
        device,
        queue,
        renderer,
        &mut world,
        target,
        target_view,
        60000.,
    );
    let local_change = roi_mad(&clear, &local, w, h, 0.25, 0.25, 0.75, 0.75);
    let stale = roi_mad(&clear, &clear_again, w, h, 0.25, 0.25, 0.75, 0.75);
    println!(
        "vol stage4: glass+cloud local-only delta={local_change:.5}, disable stale={stale:.6}"
    );
    // Cloud history may converge even with a fixed camera, but removing local
    // fog must restore the clear image substantially more closely.
    assert!(local_change > 0.001 && stale < local_change * 0.25);
    world.fog_volume_nodes = saved_volumes;

    // 4. Particles with depth write in front of volumetric layer.
    {
        let mut scene_p = scene.clone();
        let mut effect = SceneData::demo().particles.remove(0);
        effect.params.blend = graphon_app::particles::ParticleBlend::Alpha;
        effect.params.depth_write = true;
        scene_p.particles.push(effect);
        let mut wp = World::from_scene_in(&scene_p, reg);
        wp.taa_enabled = false;
        wp.gi_mode = GiMode::Off;
        wp.auto_exposure_enabled = false;
        wp.fog_enabled = false;
        wp.local_fog_enabled = false;
        wp.exposure = 1.;
        wp.sun.dir_to_light = world.sun.dir_to_light;
        wp.sun.color = world.sun.color;
        wp.sun.intensity = world.sun.intensity;
        wp.sun.sun_size = world.sun.sun_size;
        wp.set_sky_mode(SkyMode::Atmosphere).unwrap();
        wp.atmosphere.clouds.mode = CloudMode::Off;
        for _ in 0..60 {
            wp.update(1. / 60.);
        }
        let (p_off, _, _) = render_hdr_frame(
            device,
            queue,
            renderer,
            &mut wp,
            target,
            target_view,
            60000.,
        );
        let snap_p = wp.extract(WIDTH as f32 / HEIGHT as f32, 55., 0.1, 60000.);
        assert!(!snap_p.particles.records.is_empty());
        wp.atmosphere.clouds.mode = CloudMode::Volumetric;
        wp.atmosphere.clouds.coverage = 0.5;
        wp.atmosphere.clouds.profile = CloudProfile::Reference;
        let (p_vol, _, _) = render_hdr_frame(
            device,
            queue,
            renderer,
            &mut wp,
            target,
            target_view,
            60000.,
        );
        save_frame_png(device, queue, target, dir, "vol-4-particles-front");
        // Particles sit near the ground, well in front of the 1.8 km cloud base.
        let lower_particles_mad = roi_mad(&p_off, &p_vol, w, h, 0.3, 0.6, 0.7, 0.95);
        println!("vol stage4: particles region MAD (Off vs Volumetric) = {lower_particles_mad:.5}");
    }

    // 5. Mountain inside the layer: only near part of layer visible in front of the mountain.
    world.set_free_camera(
        glam::Vec3::new(-700., 2050., 700.),
        glam::Vec3::new(-260., 1900., -1100.),
    );
    let (mnt_off, _, _) = render_with(
        &mut world,
        renderer,
        CloudMode::Off,
        0.,
        CloudProfile::Reference,
        false,
    );
    let (mnt_vol, _, _) = render_with(
        &mut world,
        renderer,
        CloudMode::Volumetric,
        0.55,
        CloudProfile::Reference,
        false,
    );
    save_frame_png(device, queue, target, dir, "vol-4-mountain-in-layer");
    let lower_mad = roi_mad(&mnt_off, &mnt_vol, w, h, 0.3, 0.62, 0.7, 0.9);
    let upper_mad = roi_mad(&mnt_off, &mnt_vol, w, h, 0.05, 0.08, 0.95, 0.42);
    println!("vol stage4: mountain occlusion lower(foreground) MAD={lower_mad:.5}, upper(sky) MAD={upper_mad:.5}");
    assert!(upper_mad > 0.01, "volumetric layer missing above mountain");
    // Inside the layer, some physical extinction between camera and mountain is expected.
    // Below the base the transmission to the mountain must be exactly one, even
    // when the surface itself is shaded by a moving cloud.
    use graphon_render::DebugView;
    world.set_free_camera(
        glam::Vec3::new(-260., 500., 700.),
        glam::Vec3::new(-260., 800., -1100.),
    );
    world.debug_view = DebugView::CloudTransmission;
    for profile in [
        CloudProfile::Reference,
        CloudProfile::High,
        CloudProfile::Medium,
    ] {
        let (image, _, _) = render_with(
            &mut world,
            renderer,
            CloudMode::Volumetric,
            0.65,
            profile,
            false,
        );
        let foreground = roi_mad(&image, &vec![1.; image.len()], w, h, 0.47, 0.48, 0.53, 0.55);
        assert!(
            foreground < 0.001,
            "{profile:?} cloud in front of mountain {foreground}"
        );
        save_frame_png(device, queue, target, dir, &format!("mountain-{profile:?}"));
        if profile == CloudProfile::High {
            for i in 0..12 {
                let x = -260. + i as f32 * 42.;
                world.set_free_camera(
                    glam::Vec3::new(x, 500., 700.),
                    glam::Vec3::new(x, 800., -1100.),
                );
                world.time_s += 1. / 60.;
                render_with(
                    &mut world,
                    renderer,
                    CloudMode::Volumetric,
                    0.65,
                    profile,
                    false,
                );
                if i % 5 == 0 {
                    save_frame_png(device, queue, target, dir, &format!("mountain-slide-{i}"));
                }
            }
            world.set_free_camera(
                glam::Vec3::new(-260., 500., 700.),
                glam::Vec3::new(-260., 800., -1100.),
            );
        }
    }
    world.debug_view = DebugView::Final;
    world.set_free_camera(
        glam::Vec3::new(0., 100., 0.),
        glam::Vec3::new(0., 900., 1000.),
    );
    graphon_render::gpu_timer::set_gpu_timing(true);
    let mut reference = Vec::new();
    for (mode, profile) in [
        (CloudMode::Volumetric, CloudProfile::Reference),
        (CloudMode::Volumetric, CloudProfile::High),
        (CloudMode::Volumetric, CloudProfile::Medium),
        (CloudMode::Static, CloudProfile::High),
        (CloudMode::Dynamic2D, CloudProfile::High),
    ] {
        let mut ms = Vec::new();
        let mut gpu: [Vec<f32>; 3] = Default::default();
        let mut frame = Vec::new();
        for i in 0..10 {
            world.time_s = 5. + i as f32 / 60.;
            let start = std::time::Instant::now();
            (frame, _, _) = render_with(&mut world, renderer, mode, 0.6, profile, false);
            renderer.service_gpu_timer(device);
            if i >= 3 {
                let report = renderer.take_frame_report().unwrap();
                for (idx, name) in ["cloud shadow", "cloud trace", "cloud resolve"]
                    .iter()
                    .enumerate()
                {
                    let time = report
                        .stages
                        .iter()
                        .flat_map(|stage| stage.sub_passes.iter().zip(&stage.pass_gpu_ms))
                        .find_map(|(label, time)| (label == name).then_some(*time))
                        .unwrap_or_default();
                    gpu[idx].push(time);
                }
                ms.push(start.elapsed().as_secs_f32() * 1000.);
            }
        }
        ms.sort_by(f32::total_cmp);
        let medians = gpu.map(|mut times| {
            times.sort_by(f32::total_cmp);
            times[3]
        });
        println!("GPU {mode:?} {profile:?} shadow/trace/resolve ms {medians:?}");
        if reference.is_empty() {
            reference = frame.clone();
            let snap = world.extract(WIDTH as f32 / HEIGHT as f32, 55., 0.1, 60000.);
            let (tex, _, (pw, ph)) = renderer.readback_source("atmosphere panorama").unwrap();
            let sky = hdr_rgb_bytes(&read(device, queue, &tex), pw, ph);
            let seam = sky
                .chunks_exact(3 * pw as usize)
                .map(|row| (row[0] - row[row.len() - 3]).abs())
                .sum::<f32>()
                / ph as f32;
            println!("panorama mean red seam difference {seam}");
            assert!(seam < 0.05);
            let mut error = 0.;
            let mut count = 0;
            for y in (0..h / 2).step_by(4) {
                for x in (0..w).step_by(4) {
                    let ndc = glam::Vec3::new(
                        2. * (x as f32 + 0.5) / w as f32 - 1.,
                        1. - 2. * (y as f32 + 0.5) / h as f32,
                        0.5,
                    );
                    let dir = (snap.camera.inv_view_proj.project_point3(ndc)
                        - snap.camera.position)
                        .normalize();
                    if dir.dot(world.sun.dir_to_light) > 0.999 || dir.y < 0.2 {
                        continue;
                    }
                    let sx = ((dir.z.atan2(dir.x) / std::f32::consts::TAU + 0.5) * pw as f32)
                        as u32
                        % pw;
                    let sy = (dir.y.acos() / std::f32::consts::PI * ph as f32) as u32;
                    for k in 0..3 {
                        error += (sky[((sy * pw + sx) * 3 + k) as usize]
                            - frame[((y * w + x) * 3 + k) as usize])
                            .abs();
                        count += 1;
                    }
                }
            }
            assert!(count > 0 && error.is_finite());
            println!(
                "secondary panorama sky HDR MAD {:.5}, {} channels",
                error / count as f32,
                count
            );
        }
        let mad = roi_mad(&reference, &frame, w, h, 0., 0., 1., 1.);
        println!("profile {mode:?} {profile:?} median with readback {:.2} ms, HDR MAD vs reference {mad:.5}",ms[3]);
        save_frame_png(
            device,
            queue,
            target,
            dir,
            &format!("profile-{mode:?}-{profile:?}"),
        );
    }
    graphon_render::gpu_timer::set_gpu_timing(false);
    for debug in [
        DebugView::CloudShadow,
        DebugView::CloudDepth,
        DebugView::CloudHistory,
    ] {
        world.debug_view = debug;
        let (frame, _, _) = render_with(
            &mut world,
            renderer,
            CloudMode::Volumetric,
            0.6,
            CloudProfile::High,
            false,
        );
        println!("{debug:?} mean {}", mean_lum(&frame));
        save_frame_png(device, queue, target, dir, debug.as_str());
        if debug == DebugView::CloudHistory {
            assert!(mean_lum(&frame) > 0.01);
        }
    }
    world.set_free_camera(
        glam::Vec3::new(0., 100., 0.),
        glam::Vec3::new(0., 900., -1000.),
    );
    let (cut, _, _) = render_with(
        &mut world,
        renderer,
        CloudMode::Volumetric,
        0.6,
        CloudProfile::High,
        false,
    );
    assert!(mean_lum(&cut) < 0.001, "history survived camera cut");
    world.debug_view = DebugView::Final;

    // 6. Continuous flight from ground above the upper boundary and back.
    let base_alt = 80.0f32;
    let peak_alt = 3000.0f32;
    let steps = 60usize;
    let mut path = Vec::with_capacity(steps * 2 + 2);
    for k in 0..=steps {
        let f = k as f32 / steps as f32;
        path.push(base_alt + (peak_alt - base_alt) * f);
    }
    for k in (1..=steps).rev() {
        let f = k as f32 / steps as f32;
        path.push(base_alt + (peak_alt - base_alt) * f);
    }
    let mut prev_lum: Option<f32> = None;
    let mut max_lum_jump = 0.0f32;
    let mut jumps = Vec::new();
    for (idx, y) in path.iter().enumerate() {
        let pos = glam::Vec3::new(-700.0, *y, 700.0);
        let look = glam::Vec3::new(-420.0, *y + 260.0, -1100.0);
        world.set_free_camera(pos, look);
        let (rgb, _, _) = render_with(
            &mut world,
            renderer,
            CloudMode::Volumetric,
            0.55,
            CloudProfile::Reference,
            false,
        );
        let lum = mean_lum(&rgb);
        if idx % 6 == 0 || idx == path.len() - 1 {
            save_frame_png(
                device,
                queue,
                target,
                dir,
                &format!("vol-fly-{idx:02}-y{:.0}", y),
            );
        }
        if let Some(pl) = prev_lum {
            let jump = (lum - pl).abs();
            max_lum_jump = max_lum_jump.max(jump);
            jumps.push(jump);
        }
        prev_lum = Some(lum);
    }
    jumps.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median_jump = jumps[jumps.len() / 2];
    println!(
        "vol fly: {} frames, max mean-lum step={max_lum_jump:.5}, median step={median_jump:.5}",
        path.len()
    );
    assert!(
        max_lum_jump < median_jump * 4.0 + 0.15 && max_lum_jump < 0.5,
        "abrupt brightness jump during layer crossing: max={max_lum_jump}, median={median_jump}"
    );
}

fn read(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<u8> {
    let stride = texture.width() * texture.format().block_copy_size(None).unwrap();
    assert_eq!(stride % 256, 0);
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("sky readback"),
        size: u64::from(stride * texture.height()),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width: texture.width(),
            height: texture.height(),
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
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

fn check_lut(bytes: &[u8]) {
    let a = graphon_render::atmosphere::AtmosphereSnapshot::default();
    let mut worst = 0f32;
    for j in 0..16 {
        let y = j * 63 / 15;
        let h = 100. * (y as f32 / 63.).powi(2);
        let m = -(h * (12720. + h)).sqrt() / (6360. + h);
        for k in 0..32 {
            let x = 1 + k * 254 / 31;
            let mu = m + (1. - m) * (x as f32 / 255.).powi(2);
            let expected = a.transmittance(h, mu);
            for channel in 0..3 {
                let offset = (y * 256 + x) * 8 + channel * 2;
                let value =
                    exr::prelude::f16::from_le_bytes([bytes[offset], bytes[offset + 1]]).to_f32();
                assert!(value.is_finite());
                worst = worst.max((value - expected[channel]).abs());
            }
        }
    }
    println!("16x32 transmittance max abs error = {worst}");
    assert!(worst <= 0.02);
}
