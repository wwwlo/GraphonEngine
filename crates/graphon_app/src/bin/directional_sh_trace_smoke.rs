//! Stage 3/4 smoke: real scene, signed SH trace, temporal reprojection,
//! disocclusion, count/reset semantics and mode switching.
//! Run: cargo run -p graphon_app --bin directional_sh_trace_smoke

#[path = "directional_sh_trace_smoke/graph.rs"]
mod graph;
#[path = "directional_sh_trace_smoke/hybrid.rs"]
mod hybrid;
#[path = "directional_sh_trace_smoke/lifecycle.rs"]
mod lifecycle;
#[path = "directional_sh_trace_smoke/pipelines.rs"]
mod pipelines;
#[path = "directional_sh_trace_smoke/proxy.rs"]
mod proxy;
#[path = "directional_sh_trace_smoke/resolve.rs"]
mod resolve;
#[path = "directional_sh_trace_smoke/scene.rs"]
mod scene;
#[path = "directional_sh_trace_smoke/triangle.rs"]
mod triangle;

use glam::{Mat4, Vec3};
use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::{GiMode, World};
use graphon_render::{DebugView, Renderer};
use wgpu::{Device, Queue, Texture};

const SIZE: (u32, u32) = (320, 192);
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8UnormSrgb;
const LABELS: [&str; 4] = ["gi_sh_0", "gi_sh_y", "gi_sh_z", "gi_sh_x"];
const SCENE: &str = r#"
scene:
  version: 1
  name: Directional SH smoke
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
  name: Floor
  kind: mesh
  transform:
    scale: [10.0, 1.0, 10.0]
  mesh:
    source:
      path: procedural:plane
    material:
      albedo: [0.75, 0.73, 0.7]
      roughness: 0.9
      metalness: 0.0
- id: 2
  name: Red cube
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
  name: Light
  kind: light
  transform:
    pos: [1.8, 3.2, 0.0]
  light:
    color: [1.0, 0.95, 0.85]
    intensity: 12.0
    radius: 9.0
"#;

// Read RGBA16Float without another dependency. Explicitly retain Inf/NaN.
fn half(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = ((bits >> 10) & 31) as i32;
    let mantissa = (bits & 1023) as f32;
    match exponent {
        0 => sign * mantissa * 2.0_f32.powi(-24),
        31 if mantissa == 0.0 => sign * f32::INFINITY,
        31 => f32::NAN,
        _ => sign * (1.0 + mantissa / 1024.0) * 2.0_f32.powi(exponent - 15),
    }
}

fn read_bytes(device: &Device, queue: &Queue, tex: &Texture, stride: u32) -> Vec<u8> {
    let (width, height) = (tex.width(), tex.height());
    let row = (width * stride).div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("directional SH trace readback"),
        size: u64::from(row) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("GPU poll");
    rx.recv().unwrap().unwrap();
    let data = buffer.slice(..).get_mapped_range().unwrap();
    let mut out = Vec::with_capacity((width * height * stride) as usize);
    for line in data.chunks_exact(row as usize) {
        out.extend_from_slice(&line[..(width * stride) as usize]);
    }
    drop(data);
    buffer.unmap();
    out
}

fn read_half(device: &Device, queue: &Queue, tex: &Texture) -> Vec<[f32; 4]> {
    assert_eq!(tex.format(), wgpu::TextureFormat::Rgba16Float);
    read_bytes(device, queue, tex, 8)
        .chunks_exact(8)
        .map(|pixel| {
            std::array::from_fn(|i| half(u16::from_ne_bytes([pixel[i * 2], pixel[i * 2 + 1]])))
        })
        .collect()
}

fn read_geometry(device: &Device, queue: &Queue, renderer: &Renderer) -> Vec<[u32; 4]> {
    let (tex, format, _) = renderer.readback_source("gi_sh_geometry_history").unwrap();
    assert_eq!(format, wgpu::TextureFormat::Rgba32Uint);
    read_bytes(device, queue, &tex, 16)
        .chunks_exact(16)
        .map(|p| {
            std::array::from_fn(|i| u32::from_ne_bytes(p[i * 4..i * 4 + 4].try_into().unwrap()))
        })
        .collect()
}

fn read_history(device: &Device, queue: &Queue, renderer: &Renderer) -> Vec<[f32; 4]> {
    let (tex, _, _) = renderer.readback_source("gi_sh_history_0").unwrap();
    read_half(device, queue, &tex)
}

fn count_fresh(history: &[[f32; 4]]) -> usize {
    history.iter().filter(|p| p[3] == 1.0).count()
}

fn count_reused(history: &[[f32; 4]]) -> usize {
    history.iter().filter(|p| p[3] > 1.01).count()
}

fn check_history_fresh(device: &Device, queue: &Queue, renderer: &Renderer) {
    let history = read_history(device, queue, renderer);
    assert!(count_fresh(&history) > 100 && count_reused(&history) == 0);
    assert!(history.iter().all(|p| p[3] == 0.0 || p[3] == 1.0));
    let geometry = read_geometry(device, queue, renderer);
    assert!(geometry.iter().all(|p| p[3] <= 1));
}

fn read_sh(device: &Device, queue: &Queue, renderer: &Renderer) -> [Vec<[f32; 4]>; 4] {
    LABELS.map(|label| {
        let (tex, format, size) = renderer.readback_source(label).expect(label);
        assert_eq!(format, wgpu::TextureFormat::Rgba16Float);
        assert_eq!(size, (tex.width(), tex.height()));
        read_half(device, queue, &tex)
    })
}

fn check_sh(planes: &[Vec<[f32; 4]>; 4]) {
    let mut valid = 0;
    let mut invalid = 0;
    let mut signed = 0;
    let mut tested = 0;
    for i in 0..planes[0].len() {
        let c = planes.each_ref().map(|p| p[i]);
        assert!(c.iter().flatten().all(|v| v.is_finite()));
        if c[0][3] == 0.0 {
            assert!(c.iter().flatten().all(|v| *v == 0.0));
            invalid += 1;
            continue;
        }
        valid += 1;
        assert_eq!([c[0][3], c[1][3], c[2][3], c[3][3]], [1.0, 1.0, 0.0, 0.0]);
        assert!(c[0][..3].iter().all(|v| *v >= 0.0));
        if c[1..].iter().any(|v| v[..3].iter().any(|x| *x < 0.0)) {
            signed += 1;
        }
        // A single ray contributes to ALL bands. For nonblack channels,
        // ||L1||/L00 = (2/3)*Y1/Y00, independent of radiance and PDF.
        for (channel, l00) in c[0][..3].iter().enumerate() {
            if *l00 > 0.01 {
                let ratio =
                    Vec3::new(c[3][channel], c[1][channel], c[2][channel]).length() / c[0][channel];
                assert!(
                    (ratio - 1.1547).abs() < 0.004,
                    "invalid SH sample ratio {ratio}"
                );
                tested += 1;
            }
        }
    }
    assert!(
        valid > 100 && invalid > 0 && signed > 20 && tested > 100,
        "valid={valid}, invalid={invalid}, signed={signed}, tested={tested}"
    );
    println!("SH samples: valid={valid}, background={invalid}, signed={signed}, projected RGB channels={tested}");
}

// The synthetic fixture runs the production spatial pipeline, not a CPU
// approximation. All source values are exactly representable in FP16.
fn half_bits(v: f32) -> u16 {
    if v.is_nan() {
        return 0x7e00;
    }
    if v == 0.0 {
        return 0;
    }
    let b = v.to_bits();
    let exponent = ((b >> 23) & 255) - 112;
    assert!((1..31).contains(&exponent) && b & 0x1fff == 0);
    (((b >> 16) & 0x8000) | (exponent << 10) | ((b >> 13) & 1023)) as u16
}

fn upload(queue: &Queue, tex: &Texture, stride: u32, bytes: &[u8]) {
    queue.write_texture(
        tex.as_image_copy(),
        bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(tex.width() * stride),
            rows_per_image: Some(tex.height()),
        },
        wgpu::Extent3d {
            width: tex.width(),
            height: tex.height(),
            depth_or_array_layers: 1,
        },
    );
}

fn coefficients(v: f32) -> [[f32; 3]; 4] {
    [
        [v, v * 0.5, v * 0.25],
        [-v * 0.5, v * 0.25, -v * 0.125],
        [v * 0.25, -v * 0.5, v * 0.125],
        [-v * 0.125, -v * 0.25, v * 0.5],
    ]
}

#[derive(Clone, Copy)]
enum SpatialCase {
    Smooth,
    Converged,
    IdEdge,
    DepthEdge,
    NormalEdge,
    InvalidTap,
    NanTap,
    SkyCenter,
    InvalidCenter,
    Constant,
    Corner,
    LowConfidenceTaps,
}

fn spatial_fixture(device: &Device, queue: &Queue) {
    use graphon_render::resources::directional_sh::{
        DirectionalShResources, DirectionalShSet as Set,
    };
    use graphon_render::resources::directional_sh_spatial::ShSpatial;
    use SpatialCase::*;
    let sh = DirectionalShResources::new(device, (20, 20)).unwrap();
    let extent = wgpu::Extent3d {
        width: 5,
        height: 5,
        depth_or_array_layers: 1,
    };
    let geometry = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("SH spatial fixture geometry"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba32Uint,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let filter = ShSpatial::new(device, &sh, &geometry.create_view(&Default::default()));
    let mut low = 0.0;
    for (name, case) in [
        ("compatible taps", Smooth),
        ("high center confidence", Converged),
        ("object ID boundary", IdEdge),
        ("depth discontinuity", DepthEdge),
        ("normal discontinuity", NormalEdge),
        ("invalid tap geometry", InvalidTap),
        ("nonfinite SH tap", NanTap),
        ("background center", SkyCenter),
        ("nonfinite SH center", InvalidCenter),
        ("constant field", Constant),
        ("screen corner", Corner),
        ("low tap confidence", LowConfidenceTaps),
    ] {
        let center_index = if matches!(case, Corner) { 0 } else { 12 };
        let center_conf = if matches!(case, Converged) {
            1.0
        } else {
            0.125
        };
        let center_count = if matches!(case, Converged) { 8.0 } else { 1.0 };
        let mut planes: [Vec<u8>; 4] = std::array::from_fn(|_| Vec::new());
        let mut surface_bytes = Vec::new();
        for index in 0..25 {
            let center = index == center_index;
            let v = if center || matches!(case, Constant) {
                2.0
            } else {
                8.0
            };
            let mut bands = coefficients(v);
            if (!center && matches!(case, NanTap)) || (center && matches!(case, InvalidCenter)) {
                bands[2][1] = f32::NAN;
            }
            let count = if center {
                center_count
            } else if matches!(case, LowConfidenceTaps) {
                1.0
            } else {
                8.0
            };
            let confidence = if center {
                center_conf
            } else if matches!(case, LowConfidenceTaps) {
                0.125
            } else {
                1.0
            };
            for (i, band) in bands.iter().enumerate() {
                let alpha = match i {
                    0 => count,
                    1 => confidence,
                    _ => 0.0,
                };
                for v in band.iter().copied().chain([alpha]) {
                    planes[i].extend_from_slice(&half_bits(v).to_ne_bytes());
                }
            }
            let depth: f32 = if !center && matches!(case, DepthEdge) {
                6.0
            } else {
                3.0
            };
            let normal: u32 = if !center && matches!(case, NormalEdge) {
                0x8000ffff
            } else {
                0x80008000
            };
            let mask: u32 = if !center && matches!(case, IdEdge) {
                42
            } else {
                17
            };
            let status: u32 = if (!center && matches!(case, InvalidTap))
                || (center && matches!(case, SkyCenter))
            {
                0
            } else {
                1
            };
            for v in [depth.to_bits(), normal, mask, status] {
                surface_bytes.extend_from_slice(&v.to_ne_bytes());
            }
        }
        upload(queue, &geometry, 16, &surface_bytes);
        for (tex, data) in sh.set(Set::History).textures().iter().zip(&planes) {
            upload(queue, tex, 8, data);
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        filter.resolve(&mut encoder, &sh, None);
        queue.submit([encoder.finish()]);
        let output = sh
            .set(Set::Filtered)
            .textures()
            .each_ref()
            .map(|t| read_half(device, queue, t));
        // A spatial resolve must never mutate temporal history, even on NaN.
        for (tex, data) in sh.set(Set::History).textures().iter().zip(&planes) {
            assert_eq!(
                read_bytes(device, queue, tex, 8),
                *data,
                "history changed: {name}"
            );
        }
        let c = output.each_ref().map(|p| p[center_index]);
        assert!(
            output.iter().flatten().flatten().all(|v| v.is_finite()),
            "{name}: nonfinite output"
        );
        if matches!(case, SkyCenter | InvalidCenter) {
            assert_eq!(c, [[0.0; 4]; 4], "{name}");
        } else {
            assert_eq!(
                [c[0][3], c[1][3], c[2][3], c[3][3]],
                [center_count, center_conf, 0.0, 0.0]
            );
            let support = match case {
                Corner => 1.25,
                LowConfidenceTaps => 3.0 * (0.25 + 0.75 * 0.125),
                _ => 3.0,
            };
            let weight = 1.0 + 2.0 * center_conf;
            let strength = 1.0 - 0.65 * center_conf;
            let expected = match case {
                Smooth | Converged | Corner | LowConfidenceTaps => {
                    2.0 + strength * 6.0 * support / (weight + support)
                }
                _ => 2.0,
            };
            for (actual, want) in c.iter().zip(coefficients(expected)) {
                for (value, wanted) in actual[..3].iter().zip(want) {
                    assert!(
                        (*value - wanted).abs() < 0.005,
                        "{name}: {value} != {wanted}"
                    );
                }
            }
            if matches!(case, Smooth) {
                low = c[0][0];
            }
            if matches!(case, Converged | LowConfidenceTaps) {
                assert!(c[0][0] < low, "{name}: confidence must reduce smoothing");
            }
            if matches!(case, Constant) {
                for (i, plane) in output.iter().enumerate() {
                    assert!(plane.iter().all(|v| v[..3] == coefficients(2.0)[i]));
                }
            }
        }
        println!("spatial {name}: PASS (center L00={:.4})", c[0][0]);
    }
    println!("Directional SH spatial synthetic GPU: 12/12 passed");
}

fn check_spatial_scene(device: &Device, queue: &Queue, renderer: &Renderer) {
    let labels = ["0", "y", "z", "x"];
    let mut changed = 0;
    for suffix in labels {
        let (source, _, _) = renderer
            .readback_source(&format!("gi_sh_history_{suffix}"))
            .unwrap();
        let (target, _, _) = renderer
            .readback_source(&format!("gi_sh_filtered_{suffix}"))
            .unwrap();
        assert_eq!(
            (source.width(), source.height()),
            (target.width(), target.height())
        );
        let history = read_half(device, queue, &source);
        let filtered = read_half(device, queue, &target);
        for (a, b) in history.iter().zip(&filtered) {
            assert!(b.iter().all(|v| v.is_finite()));
            assert_eq!(
                a[3], b[3],
                "filter must not inflate temporal count/confidence"
            );
            if suffix == "0" && a[3] == 0.0 {
                assert_eq!(*b, [0.0; 4]);
            }
            if a[..3] != b[..3] {
                changed += 1;
            }
        }
    }
    assert!(
        changed > 100,
        "spatial pass must actually filter the scene: {changed}"
    );
    println!("spatial full scene: {changed} coefficient texels changed, metadata preserved");
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let mode = std::env::args().nth(1);
    assert!(matches!(
        mode.as_deref(),
        None | Some(
            "--fixtures-only"
                | "--render-only"
                | "--transport-visibility-only"
                | "--lifecycle-only"
                | "--pipelines-only"
                | "--bvh-only"
                | "--sort-only"
                | "--hlbvh-only"
        )
    ));
    let fixtures_only = mode.as_deref() == Some("--fixtures-only");
    let bvh_only = mode.as_deref() == Some("--bvh-only");
    let lifecycle_only = mode.as_deref() == Some("--lifecycle-only");
    let pipelines_only = mode.as_deref() == Some("--pipelines-only");
    let render_only = lifecycle_only || pipelines_only || mode.as_deref() == Some("--render-only");
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("GPU adapter");
    println!("Adapter: {:?}", adapter.get_info());
    let native = std::env::var_os("GRAPHON_HARDWARE_RT").is_some_and(|v| v == "1");
    let (mut required_features, experimental_features) = if native {
        assert!(
            adapter
                .features()
                .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY),
            "native RT smoke requires a hardware ray-query adapter"
        );
        (wgpu::Features::EXPERIMENTAL_RAY_QUERY, unsafe {
            wgpu::ExperimentalFeatures::enabled()
        })
    } else {
        (wgpu::Features::empty(), Default::default())
    };
    if std::env::var("GRAPHON_RT_CACHE").as_deref() != Ok("0") {
        required_features |= adapter.features() & wgpu::Features::PIPELINE_CACHE;
    }
    println!(
        "Pipeline cache feature: {}",
        required_features.contains(wgpu::Features::PIPELINE_CACHE)
    );
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("directional SH trace smoke"),
        required_features,
        experimental_features,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("GPU device");
    if mode.as_deref() == Some("--sort-only") {
        triangle::sort_fixture(&device, &queue);
        return;
    }
    if mode.as_deref() == Some("--hlbvh-only") {
        triangle::hlbvh_fixture(&device, &queue);
        return;
    }
    let reg = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let scene = SceneData::from_ges_str(SCENE, &reg).expect("smoke scene");
    let mut world = World::from_scene_in(&scene, &reg);
    if mode.as_deref() == Some("--transport-visibility-only") {
        assert!(
            matches!(
                adapter.get_info().device_type,
                wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
            ),
            "transport visibility requires a physical GPU"
        );
        proxy::fixture(&device, &queue);
        triangle::fixture(
            &device,
            &queue,
            world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 80.0),
            false,
        );
        return;
    }
    if bvh_only {
        triangle::fixture(
            &device,
            &queue,
            world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 80.0),
            true,
        );
        return;
    }
    if !render_only {
        spatial_fixture(&device, &queue);
        resolve::fixture(&device, &queue);
        hybrid::fixture(&device, &queue);
        proxy::fixture(&device, &queue);
        println!("Preparing triangle GPU query fixture...");
        triangle::fixture(
            &device,
            &queue,
            world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 80.0),
            false,
        );
    }
    if fixtures_only {
        println!("RT numeric GPU fixtures: PASS");
        return;
    }
    println!("Creating live renderer...");
    let start = std::time::Instant::now();
    let mut renderer = Renderer::new(&device, FORMAT, SIZE, 1.0);
    assert_eq!(
        renderer.ray_pipeline_counts(),
        [0, 0],
        "RT pipelines must be lazy at startup"
    );
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("SH trace smoke output"),
        size: wgpu::Extent3d {
            width: SIZE.0,
            height: SIZE.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    println!(
        "Live renderer created in {:.2}s",
        start.elapsed().as_secs_f64()
    );
    world.sun.intensity = 0.0;
    world.shadows_enabled = false;
    world.gi_mode = GiMode::Ssrtgi;
    world.gi_accum_enabled = false;
    world.set_free_camera(Vec3::new(-4.5, 2.6, 4.2), Vec3::new(0.0, 0.6, -0.3));
    let render = |renderer: &mut Renderer, world: &World, debug: DebugView| {
        let mut snapshot = world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 80.0);
        snapshot.debug_view = debug;
        queue.submit([renderer.render(&device, &queue, &snapshot, &view, SIZE, false)]);
    };
    if pipelines_only {
        pipelines::fixture(
            &device,
            &queue,
            &mut renderer,
            &view,
            world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 80.0),
        );
        return;
    }
    if lifecycle_only {
        lifecycle::fixture(
            &device,
            &queue,
            &mut renderer,
            &view,
            world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 80.0),
            native,
        );
        return;
    }
    renderer.set_directional_sh_enabled(false);
    println!("Rendering first frame...");
    render(&mut renderer, &world, DebugView::Final);
    let stats = renderer.prep_breakdown();
    let triangles = world
        .extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 80.0)
        .ray_backend
        .uses_triangles();
    if triangles {
        assert!(
            stats.ray_scene.instances > 0,
            "triangle scene silently fell back"
        );
        if std::env::var_os("GRAPHON_GPU_BVH").is_some_and(|v| v == "1") {
            assert!(stats.rt_build_jobs > 0, "GPU builder was not scheduled");
        }
    }
    let expected_native = if triangles && native {
        stats.ray_scene.instances as usize
    } else {
        0
    };
    assert_eq!(
        renderer.native_ray_scene_instances(),
        expected_native,
        "native scene silently fell back"
    );
    println!(
        "RT first frame: triangle instances={}, native instances={}, build jobs={}",
        stats.ray_scene.instances,
        renderer.native_ray_scene_instances(),
        stats.rt_build_jobs
    );
    assert!(renderer.readback_source(LABELS[0]).is_none());
    renderer.set_directional_sh_enabled(true);
    world.time_s = 0.25;
    render(&mut renderer, &world, DebugView::Final);
    let first = read_sh(&device, &queue, &renderer);
    check_sh(&first);
    let (rgb, _, _) = renderer.readback_source("gi irradiance").unwrap();
    let rgb = read_half(&device, &queue, &rgb);
    assert!(rgb.iter().flatten().all(|v| v.is_finite()));
    assert!(rgb.iter().any(|p| p[..3].iter().any(|v| *v > 0.01)));
    world.time_s = 0.75;
    render(&mut renderer, &world, DebugView::Final);
    let second = read_sh(&device, &queue, &renderer);
    check_sh(&second);
    assert_ne!(first, second, "directions must change with time");
    check_history_fresh(&device, &queue, &renderer);

    check_spatial_scene(&device, &queue, &renderer);

    // Stage 4: accumulation disabled above still refreshes the geometry
    // and SH history. Enabling must start from a clean sample count.
    world.gi_accum_enabled = true;
    let mut snap = world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 80.0);
    snap.debug_view = DebugView::Final;
    snap.reset_history = false;
    snap.taa_enabled = false; // motion-vector reprojection must not depend on TAA
    let draw = |renderer: &mut Renderer, snap: &graphon_render::snapshot::RenderSnapshot| {
        queue.submit([renderer.render(&device, &queue, snap, &view, SIZE, false)]);
    };
    draw(&mut renderer, &snap);
    check_history_fresh(&device, &queue, &renderer);
    for i in 1..=7 {
        snap.time_s += 0.016 * i as f32;
        draw(&mut renderer, &snap);
    }
    let history = read_history(&device, &queue, &renderer);
    assert!(history.iter().flatten().all(|v| v.is_finite()));
    let accumulated = history.iter().filter(|p| p[3] >= 5.0).count();
    assert!(accumulated > 500, "static accumulation: {accumulated}");
    let (tex, _, _) = renderer.readback_source("gi irradiance").unwrap();
    let rgb_history = read_half(&device, &queue, &tex);
    assert!(
        rgb_history.iter().filter(|p| p[3] >= 5.0).count() > 500,
        "RGB sample count must advance"
    );
    println!("static temporal history >= 5 samples: {accumulated}");

    // Zero-velocity history must be a pointwise temporal average, not a
    // recursive horizontal/vertical translation on the quarter-res lattice.
    // Compare the actual GPU output against the same-pixel recurrence on
    // unclamped, converged interior samples. Use the actual effective count.
    let old_history = read_history(&device, &queue, &renderer);
    snap.time_s += 0.016;
    draw(&mut renderer, &snap);
    let new_history = read_history(&device, &queue, &renderer);
    let (raw_tex, _, _) = renderer.readback_source(LABELS[0]).unwrap();
    let raw = read_half(&device, &queue, &raw_tex);
    let mut checked = 0;
    let mut mismatched = 0;
    for ((old, new), fresh) in old_history.iter().zip(&new_history).zip(&raw) {
        // This subset excludes energy clamping, disocclusion and saturation.
        if old[3] < 5.0 || old[3] > 30.0 || fresh[3] != 1.0 || (new[3] - old[3] - 1.0).abs() > 0.015
        {
            continue;
        }
        let luma = |v: &[f32; 4]| (0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2]).max(0.0);
        if luma(old) > (2.0 * luma(fresh)).max(0.05) {
            continue;
        }
        checked += 1;
        if (0..3).any(|c| {
            let expected = old[c] + (fresh[c] - old[c]) / new[3];
            (new[c] - expected).abs() > 0.002 + 0.002 * expected.abs()
        }) {
            mismatched += 1;
        }
    }
    assert!(
        checked > 200 && mismatched == 0,
        "stationary SH history drift: {mismatched}/{checked} mismatches"
    );
    println!("stationary SH history lattice: {checked} pointwise GPU samples PASS");

    // A small orbit/pan with the same scene key must not clear SH history.
    let old_position = snap.camera.position;
    let delta = Vec3::new(0.18, 0.0, 0.0);
    snap.camera.position += delta;
    snap.camera.view *= Mat4::from_translation(-delta);
    snap.time_s += 0.05;
    draw(&mut renderer, &snap);
    let motion_history = read_history(&device, &queue, &renderer);
    let motion_reused = count_reused(&motion_history);
    let motion_fresh = count_fresh(&motion_history);
    assert!(
        motion_reused > 500 && motion_fresh > 0,
        "camera motion reuse={motion_reused} fresh={motion_fresh}"
    );
    println!("camera motion: reused={motion_reused}, fresh={motion_fresh}");

    // Move the cube while keeping scene version and camera fixed. Previous
    // geometry must reject old cube history on newly uncovered floor.
    let before_geometry = read_geometry(&device, &queue, &renderer);
    let cube = snap
        .instances
        .iter_mut()
        .min_by(|a, b| {
            a.model
                .x_axis
                .truncate()
                .length()
                .total_cmp(&b.model.x_axis.truncate().length())
        })
        .expect("cube");
    cube.model = Mat4::from_translation(Vec3::new(2.0, 0.0, 0.0)) * cube.model;
    snap.time_s += 0.05;
    draw(&mut renderer, &snap);
    let moved = read_history(&device, &queue, &renderer);
    let after_geometry = read_geometry(&device, &queue, &renderer);
    let changed = before_geometry
        .iter()
        .zip(&after_geometry)
        .zip(&moved)
        .filter(|((a, b), p)| a[3] != 0 && b[3] != 0 && a[2] != b[2] && p[3] == 1.0)
        .count();
    assert!(
        changed > 5 && count_reused(&moved) > 500,
        "object motion: rejected={changed}, retained={}",
        count_reused(&moved)
    );
    println!("object movement/disocclusion: {changed} changed-surface fresh texels");

    // Explicit camera cut and accumulation toggle must reject everything.
    snap.reset_history = true;
    draw(&mut renderer, &snap);
    check_history_fresh(&device, &queue, &renderer);
    snap.reset_history = false;
    snap.camera.position = old_position + Vec3::new(6.0, 0.0, 0.0);
    snap.camera.view = glam::camera::rh::view::look_at_mat4(
        snap.camera.position,
        Vec3::new(0.0, 0.6, -0.3),
        Vec3::Y,
    );
    draw(&mut renderer, &snap);
    check_history_fresh(&device, &queue, &renderer);
    snap.gi_accum_enabled = false;
    draw(&mut renderer, &snap);
    check_history_fresh(&device, &queue, &renderer);
    println!("camera cut / teleport / temporal off: PASS");
    render(&mut renderer, &world, DebugView::GiHits);
    assert!(
        renderer.readback_source(LABELS[0]).is_none(),
        "legacy ray debug"
    );
    render(&mut renderer, &world, DebugView::Final);
    check_sh(&read_sh(&device, &queue, &renderer));
    // Stage 6: the actual gi_apply pipeline must shade the full-size GBuffer,
    // with no Lambertian diffuse on metallic or unlit surfaces.
    let read_indirect = |renderer: &Renderer| {
        let (tex, _, size) = renderer.readback_source("gi applied").unwrap();
        assert_eq!(size, SIZE);
        let pixels = read_half(&device, &queue, &tex);
        assert!(pixels.iter().flatten().all(|v| v.is_finite()));
        pixels
    };
    let lit_count = |pixels: &[[f32; 4]]| {
        pixels
            .iter()
            .filter(|p| p[..3].iter().any(|v| *v > 0.001))
            .count()
    };
    let mut pbr = world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 80.0);
    pbr.debug_view = DebugView::GiIndirect;
    pbr.gi_accum_enabled = false;
    pbr.taa_enabled = false;
    draw(&mut renderer, &pbr);
    let diffuse_count = lit_count(&read_indirect(&renderer));
    assert!(
        diffuse_count > 1000,
        "directional full-res GI must illuminate dielectrics"
    );
    for instance in &mut pbr.instances {
        instance.material.metalness = 1.0;
    }
    draw(&mut renderer, &pbr);
    assert_eq!(
        lit_count(&read_indirect(&renderer)),
        0,
        "pure metals must not receive diffuse GI"
    );
    println!("full-res PBR: {diffuse_count} lit dielectric pixels; metallic diffuse zero");

    // With only ambient light and no reflections/direct/emissive, the
    // built-in deferred light must not include the old ambient in SH mode.
    let mut ambient = world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 80.0);
    ambient.debug_view = DebugView::GiIndirect;
    ambient.gi_accum_enabled = false;
    ambient.taa_enabled = false;
    ambient.sun = None;
    ambient.lights.clear();
    ambient.env_spec_enabled = false;
    ambient.ambient_sky = Vec3::splat(0.25);
    ambient.ambient_ground = Vec3::splat(0.25);
    let ambient_energy = |renderer: &Renderer| {
        let (light, _, _) = renderer.readback_source("light buffer").unwrap();
        let pixels = read_half(&device, &queue, &light);
        let (mask, _, _) = renderer.readback_source("material mask").unwrap();
        let masks = read_bytes(&device, &queue, &mask, 4);
        pixels
            .iter()
            .zip(masks.chunks_exact(4))
            .filter(|(_, m)| u32::from_ne_bytes((*m).try_into().unwrap()) != 0)
            .map(|(p, _)| p[0] + p[1] + p[2])
            .sum::<f32>()
    };
    renderer.set_directional_sh_enabled(false);
    draw(&mut renderer, &ambient);
    let legacy_energy = ambient_energy(&renderer);
    renderer.set_directional_sh_enabled(true);
    draw(&mut renderer, &ambient);
    let directional_energy = ambient_energy(&renderer);
    assert!(
        legacy_energy > 100.0 && directional_energy < 0.01,
        "ambient double count: legacy={legacy_energy}, directional={directional_energy}"
    );
    assert!(
        lit_count(&read_indirect(&renderer)) > 1000,
        "directional GI replaces ambient"
    );
    println!(
        "ambient replacement: legacy={legacy_energy:.3}, SH deferred base={directional_energy:.3}"
    );

    // Stage 7: use real uploaded APV buffers, not the compute fixture.
    // Two volumes, the first is out of view. If the second offset is in
    // floats instead of probe indices, the strongly coloured result fails.
    let no_apv = read_indirect(&renderer);
    let sum_rgb = |pixels: &[[f32; 4]]| {
        pixels
            .iter()
            .fold(Vec3::ZERO, |sum, p| sum + Vec3::new(p[0], p[1], p[2]))
    };
    let no_apv_rgb = sum_rgb(&no_apv);
    let far = hybrid::constant_volume([100.; 3], [4.; 3], [2; 3], Vec3::splat(1.0));
    let red = hybrid::constant_volume([-12.; 3], [24.; 3], [2; 3], Vec3::new(8.0, 0.0, 0.0));
    ambient.probe_volumes = vec![far.clone(), red];
    ambient.reset_history = false;
    draw(&mut renderer, &ambient);
    let red_rgb = sum_rgb(&read_indirect(&renderer));
    assert!(
        red_rgb.x > no_apv_rgb.x + 10000.0 && red_rgb.x > 3.0 * red_rgb.y,
        "hybrid APV not sampled: {red_rgb:?}, no APV {no_apv_rgb:?}"
    );
    assert!(
        ambient_energy(&renderer) < 0.01,
        "APV also injected into deferred base"
    );
    println!(
        "hybrid second volume: red={:.2}, green={:.2}",
        red_rgb.x, red_rgb.y
    );

    // Force atlas buffer growth in a live directional frame. Its bind group
    // must be rebuilt with the new storage buffer, not retain the old red.
    let green = hybrid::constant_volume(
        [-12.; 3],
        [24.0 / 9.0; 3],
        [10; 3],
        Vec3::new(0.0, 8.0, 0.0),
    );
    ambient.probe_volumes = vec![far, green];
    draw(&mut renderer, &ambient);
    let green_rgb = sum_rgb(&read_indirect(&renderer));
    assert!(
        green_rgb.y > no_apv_rgb.y + 10000.0 && green_rgb.y > 3.0 * green_rgb.x,
        "hybrid atlas growth must use new data: {green_rgb:?}"
    );
    println!(
        "hybrid atlas growth: red={:.2}, green={:.2}",
        green_rgb.x, green_rgb.y
    );
    check_history_fresh(&device, &queue, &renderer);

    // Convergence replaces APV progressively; never add a second diffuse term.
    ambient.gi_accum_enabled = true;
    for _ in 0..10 {
        draw(&mut renderer, &ambient);
    }
    let converged = sum_rgb(&read_indirect(&renderer));
    assert!(
        converged.y < green_rgb.y * 0.5,
        "converged SH must take over: fresh={green_rgb:?}, converged={converged:?}"
    );
    println!(
        "hybrid dynamic takeover: green {:.2} -> {:.2}",
        green_rgb.y, converged.y
    );

    // Explicit APV-only mode must still take the original pipeline.
    ambient.probe_gi = true;
    draw(&mut renderer, &ambient);
    assert!(
        renderer.readback_source(LABELS[0]).is_none(),
        "APV-only must not allocate SH"
    );
    let apv_only = sum_rgb(&read_indirect(&renderer));
    assert!(
        apv_only.y > 10000.0 && apv_only.y > 3.0 * apv_only.x,
        "legacy APV-only atlas read failed: {apv_only:?}"
    );
    ambient.probe_gi = false;
    ambient.probe_volumes.clear();
    ambient.gi_accum_enabled = false;
    draw(&mut renderer, &ambient);
    let removed = sum_rgb(&read_indirect(&renderer));
    assert!(
        removed.y < green_rgb.y * 0.5,
        "removed probes still contribute: {removed:?}"
    );
    check_history_fresh(&device, &queue, &renderer);
    println!("APV-only compatibility, removal and SH reset: PASS");

    // Stage 9: use snapshot selection, not the experimental renderer override.
    // The four MRT coefficient planes and RGB compatibility have identical sizes.
    renderer.set_directional_sh_enabled(false);
    let mut quality = world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 80.0);
    quality.directional_gi_enabled = true;
    quality.taa_enabled = false;
    quality.gi_accum_enabled = false;
    quality.debug_view = DebugView::GiIndirect;
    quality.directional_gi.spatial = false;
    for (divisor, rays) in [(8, 1), (4, 2), (2, 4), (1, 8)] {
        quality.directional_gi.resolution_divisor = divisor;
        quality.directional_gi.rays_per_texel = rays;
        draw(&mut renderer, &quality);
        let expected = (SIZE.0 / divisor, SIZE.1 / divisor);
        for label in [
            LABELS[0],
            "gi irradiance",
            "gi_sh_history_0",
            "gi_sh_filtered_0",
        ] {
            assert_eq!(
                renderer.readback_source(label).unwrap().2,
                expected,
                "{label}"
            );
        }
        let current = read_sh(&device, &queue, &renderer);
        assert!(current[0].iter().any(|p| p[3] == rays as f32));
        assert!(current[0]
            .iter()
            .all(|p| p[3] == 0.0 || p[3] == rays as f32));
        for suffix in ["0", "y", "z", "x"] {
            let history = renderer
                .readback_source(&format!("gi_sh_history_{suffix}"))
                .unwrap()
                .0;
            let filtered = renderer
                .readback_source(&format!("gi_sh_filtered_{suffix}"))
                .unwrap()
                .0;
            assert_eq!(
                read_bytes(&device, &queue, &history, 8),
                read_bytes(&device, &queue, &filtered, 8),
                "spatial off must preserve temporal data"
            );
        }
        println!("GI quality divisor={divisor} rays={rays}: PASS");
    }
    quality.directional_gi = Default::default();
    quality.directional_gi.spatial = false;
    quality.directional_gi.intensity = 0.0;
    draw(&mut renderer, &quality);
    assert_eq!(lit_count(&read_indirect(&renderer)), 0, "intensity zero");
    quality.directional_gi.intensity = 1.0;
    draw(&mut renderer, &quality);
    let base = read_indirect(&renderer);
    assert!(lit_count(&base) > 1000);
    quality.directional_gi.intensity = 2.0;
    // The STBN atlas cycles through 64 different sample layers. Advance
    // exactly one complete period, then compare the same per-pixel directions
    // instead of treating adjacent frames as identical (the old hash sampler).
    for _ in 0..64 {
        draw(&mut renderer, &quality);
    }
    let doubled = read_indirect(&renderer);
    // Same time/geometry, temporal off, identical STBN phase after 64 frames.
    let error = base
        .iter()
        .zip(&doubled)
        .map(|(a, b)| (a[0] * 2.0 - b[0]).abs())
        .fold(0.0_f32, f32::max);
    assert!(error < 0.03, "intensity not linear: {error}");
    quality.directional_gi.intensity = 1.0;
    let before = read_sh(&device, &queue, &renderer);
    quality.directional_gi.trace_distance = 0.5;
    draw(&mut renderer, &quality);
    assert_ne!(
        before,
        read_sh(&device, &queue, &renderer),
        "trace distance must affect actual transport"
    );
    quality.directional_gi.trace_distance = 32.0;

    // All debug outputs reach gi_applied, and preserve SH accumulation when
    // switching among the diagnostic modes. APV blend is disabled explicitly.
    quality.probe_volumes = vec![hybrid::constant_volume(
        [-12.; 3],
        [24.; 3],
        [2; 3],
        Vec3::new(8.0, 0.0, 0.0),
    )];
    quality.debug_view = DebugView::GiShApvBlend;
    draw(&mut renderer, &quality);
    assert!(lit_count(&read_indirect(&renderer)) > 1000);
    quality.directional_gi.hybrid_apv = false;
    draw(&mut renderer, &quality);
    assert_eq!(lit_count(&read_indirect(&renderer)), 0, "hybrid toggle");
    quality.gi_accum_enabled = true;
    quality.debug_view = DebugView::GiShConfidence;
    draw(&mut renderer, &quality);
    for mode in DebugView::ALL
        .into_iter()
        .filter(|v| v.is_directional_gi_debug())
    {
        quality.debug_view = mode;
        draw(&mut renderer, &quality);
        let pixels = read_indirect(&renderer);
        assert!(
            pixels
                .iter()
                .all(|p| p[..3].iter().all(|v| (0.0..=1.001).contains(v))),
            "{mode:?}"
        );
        if mode != DebugView::GiShApvBlend {
            assert!(lit_count(&pixels) > 1000, "debug output empty: {mode:?}");
        }
    }
    assert!(
        read_history(&device, &queue, &renderer)
            .iter()
            .filter(|p| p[3] > 5.0)
            .count()
            > 500,
        "debug views must not reset SH history"
    );
    quality.directional_gi_enabled = false;
    draw(&mut renderer, &quality);
    assert!(renderer.readback_source(LABELS[0]).is_none());
    assert_eq!(
        lit_count(&read_indirect(&renderer)),
        0,
        "SH debug must be black in RGB mode"
    );
    renderer.set_directional_sh_enabled(true);
    println!("GI quality toggles, intensity, distance and 10 debug views: PASS");

    // Material shader variants must use the existing shading-model contract.
    let unlit_uid = 0xD1A0_0000_0000_0001;
    let custom_uid = 0xD1A0_0000_0000_0002;
    world.shader_graphs.insert(
        unlit_uid,
        graphon_render::ShaderGraph::new_unlit("SH smoke unlit"),
    );
    // The full-custom preset uses model 2 (authors own all lighting).
    // Explicitly select model 1 to exercise engine-provided indirect.
    let mut custom = graphon_render::ShaderGraph::new_custom_lighting("SH smoke custom direct");
    custom
        .nodes
        .iter_mut()
        .find(|node| {
            matches!(
                node.kind,
                graphon_render::shader_graph::SgNodeKind::SurfaceOutput
            )
        })
        .expect("surface output")
        .defaults
        .insert("custom_lighting".into(), "1.0".into());
    world.shader_graphs.insert(custom_uid, custom);
    let full_custom_uid = 0xD1A0_0000_0000_0003;
    world.shader_graphs.insert(
        full_custom_uid,
        graphon_render::ShaderGraph::new_custom_lighting("SH smoke full custom"),
    );
    let saved: Vec<_> = world
        .instances
        .iter()
        .map(|o| o.instance.material.shader)
        .collect();
    for (uid, expected_model) in [(unlit_uid, 2), (custom_uid, 1), (full_custom_uid, 2)] {
        for instance in &mut world.instances {
            instance.instance.material_asset = 0;
            instance.instance.material.shader = uid;
            for surface in instance.instance.surface_mats.values_mut() {
                surface.material_asset = 0;
                surface.material.shader = uid;
            }
        }
        let mut graph_snapshot = world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 80.0);
        graph_snapshot.debug_view = DebugView::GiIndirect;
        assert!(
            graph_snapshot.surface_graphs.iter().any(|g| g.uid == uid),
            "graph not extracted"
        );
        assert!(
            graph_snapshot
                .instances
                .iter()
                .any(|i| i.material.shader == uid),
            "material not extracted"
        );
        draw(&mut renderer, &graph_snapshot);
        let (g2, _, _) = renderer.readback_source("gbuffer2").unwrap();
        let material = read_bytes(&device, &queue, &g2, 4);
        let pixels = read_indirect(&renderer);
        let mut matched = 0;
        let mut positive = 0;
        for (m, p) in material.chunks_exact(4).zip(pixels) {
            let model = ((m[2] as f32 / 255.0) * 2.0).round() as u32;
            if model != expected_model {
                continue;
            }
            matched += 1;
            if p[..3].iter().any(|v| *v > 0.001) {
                positive += 1;
            }
        }
        assert!(
            matched > 1000,
            "shader graph model {expected_model} missing: {matched}"
        );
        if expected_model == 2 {
            assert_eq!(
                positive, 0,
                "Unlit/full custom must not receive directional GI"
            );
        } else {
            assert!(
                positive > 1000,
                "Custom Lighting direct-only must receive directional GI"
            );
        }
        println!("shading model {expected_model}: {matched} pixels, {positive} with indirect");
    }
    for (instance, shader) in world.instances.iter_mut().zip(saved) {
        instance.instance.material.shader = shader;
    }
    graph::scene(&device, &queue, &mut renderer, &mut world, draw);
    scene::cornell(&device, &queue, &mut renderer, &reg, draw);
    // Exercise the real render passes, not only the isolated ray query kernel.
    let mut trace_snapshot = world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 80.0);
    trace_snapshot.gi_enabled = false;
    trace_snapshot.directional_gi_enabled = false;
    trace_snapshot.pt_denoise_enabled = false;
    trace_snapshot.pt_accum_enabled = false;
    trace_snapshot.ssr_enabled = false;
    trace_snapshot.indirect_enabled = false;
    trace_snapshot.debug_view = DebugView::PathTrace;
    draw(&mut renderer, &trace_snapshot);
    if std::env::var_os("GRAPHON_RT_WAVEFRONT_VALIDATE").is_some_and(|v| v == "1") {
        let (source, offset) = renderer
            .wavefront_validation_buffer()
            .expect("wavefront must execute, not fall back");
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("wavefront parity readback"),
            size: 16,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&source, offset, &read, 0, 16);
        queue.submit([encoder.finish()]);
        let slice = read.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let data = slice.get_mapped_range().unwrap();
        let words: Vec<_> = data
            .chunks_exact(4)
            .map(|w| u32::from_ne_bytes(w.try_into().unwrap()))
            .collect();
        assert_eq!(words[0], SIZE.0 * SIZE.1);
        assert_eq!(
            words[1],
            0,
            "wavefront sample mismatch; max absolute error {}",
            f32::from_bits(words[2])
        );
        assert_eq!(words[3], 0, "unfinished paths");
        println!(
            "Wavefront raw sample parity: PASS; {} pixels, max absolute error {}",
            words[0],
            f32::from_bits(words[2])
        );
        drop(data);
        read.unmap();
    }
    let (tex, _, _) = renderer.readback_source("pt display").unwrap();
    let pixels = read_half(&device, &queue, &tex);
    assert!(pixels.iter().flatten().all(|v| v.is_finite()));
    assert!(pixels.iter().any(|p| p[..3].iter().any(|v| *v > 0.001)));
    trace_snapshot.debug_view = DebugView::Ssr;
    trace_snapshot.ssr_enabled = true;
    trace_snapshot.ssr_roughness_threshold = 1.0;
    draw(&mut renderer, &trace_snapshot);
    let (tex, _, _) = renderer.readback_source("reflect").unwrap();
    let pixels = read_half(&device, &queue, &tex);
    assert!(pixels.iter().flatten().all(|v| v.is_finite()));
    assert!(pixels.iter().any(|p| p[..3].iter().any(|v| *v > 0.001)));
    println!(
        "PT and SSR render-pass readback: PASS ({:?})",
        trace_snapshot.ray_backend.resolved()
    );

    // Real raster deformation: translating every vertex must match a rigid
    // model translation, including for a mesh with no skin.
    let mut morph = world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 80.0);
    morph.gi_enabled = false;
    morph.directional_gi_enabled = false;
    morph.indirect_enabled = false;
    morph.debug_view = DebugView::Final;
    morph.ssr_enabled = false;
    morph.taa_enabled = false;
    morph.occlusion.enabled = false;
    let cpu = graphon_render::mesh::cube();
    let deltas = (0..cpu.vertices.len() as u32)
        .map(|i| (i, [1.0, 0.0, 0.0]))
        .collect();
    let mesh = std::sync::Arc::make_mut(&mut morph.meshes).push_full(
        "GPU morph raster parity".into(),
        graphon_render::mesh::LoadedMesh {
            cpu,
            skin: None,
            morphs: Some(std::sync::Arc::new(graphon_render::mesh::MorphTargets {
                names: vec!["translate".into()],
                deltas: vec![deltas],
                ..Default::default()
            })),
            bvh: None,
            surfaces: vec![],
            lods: vec![],
            cols: vec![],
        },
    );
    let mut inst = morph.instances[0].clone();
    inst.mesh = mesh;
    inst.material = Default::default();
    inst.material.albedo = Vec3::new(0.9, 0.1, 0.2);
    inst.model = Mat4::IDENTITY;
    inst.prev_model = inst.model;
    inst.skin_base = 0;
    inst.sectioned = false;
    inst.section = 0;
    inst.lod_override = None;
    inst.morph_weights = vec![0.0];
    morph.instances = vec![inst].into();
    let read_gbuffer = |renderer: &Renderer| {
        let (tex, _, _) = renderer.readback_source("gbuffer0").unwrap();
        read_bytes(&device, &queue, &tex, 4)
    };
    draw(&mut renderer, &morph);
    let baseline = read_gbuffer(&renderer);
    morph.instances[0].morph_weights[0] = 1.0;
    draw(&mut renderer, &morph);
    let deformed = read_gbuffer(&renderer);
    morph.instances[0].morph_weights[0] = 0.0;
    morph.instances[0].model = Mat4::from_translation(Vec3::X);
    draw(&mut renderer, &morph);
    let translated = read_gbuffer(&renderer);
    let difference = |a: &[u8], b: &[u8]| {
        a.chunks_exact(4)
            .zip(b.chunks_exact(4))
            .filter(|(x, y)| x != y)
            .count()
    };
    let changed = difference(&baseline, &deformed);
    let mismatch = difference(&deformed, &translated);
    assert!(
        changed > 100 && mismatch < changed / 10 + 16,
        "GPU raster morph parity: changed={changed}, mismatch={mismatch}"
    );
    println!("GPU raster morph parity: PASS ({changed} changed pixels, {mismatch} mismatch)");

    if trace_snapshot.ray_backend.uses_triangles() {
        trace_snapshot.debug_view = DebugView::Final;
        trace_snapshot.ssr_enabled = false;
        trace_snapshot.ssao.enabled = true;
        std::env::set_var("GRAPHON_RTAO", "1");
        draw(&mut renderer, &trace_snapshot);
        let (tex, _, _) = renderer.readback_source("ssao").unwrap();
        let ao = read_bytes(&device, &queue, &tex, 4);
        assert!(
            ao.chunks_exact(4).any(|p| p[0] < 240),
            "RTAO produced no occlusion"
        );
        assert!(renderer.prep_breakdown().ray_scene.instances > 0);
        std::env::remove_var("GRAPHON_RTAO");
        println!("RTAO render-pass readback: PASS");
        for mode in [
            DebugView::RtTlasHeat,
            DebugView::RtBlasHeat,
            DebugView::RtTriangleHeat,
            DebugView::RtTlasBounds,
            DebugView::RtBlasBounds,
        ] {
            trace_snapshot.debug_view = mode;
            draw(&mut renderer, &trace_snapshot);
            let (tex, _, _) = renderer.readback_source("gi irradiance").unwrap();
            let pixels = read_half(&device, &queue, &tex);
            assert!(pixels.iter().flatten().all(|v| v.is_finite()));
            assert!(
                pixels.iter().any(|p| p[0].max(p[1]).max(p[2]) > 0.1),
                "empty RT debug view {mode:?}"
            );
        }
        println!("RT heatmaps and BVH bounds: 5/5 PASS");
    }

    if triangles {
        lifecycle::fixture(
            &device,
            &queue,
            &mut renderer,
            &view,
            world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 80.0),
            native,
        );
    }
    world.gi_mode = GiMode::Off;
    render(&mut renderer, &world, DebugView::Final);
    assert!(renderer.readback_source(LABELS[0]).is_none(), "GI off");
    println!(
        "Directional SH trace + temporal + spatial + PBR + hybrid + Shader Graph GPU smoke: PASS"
    );
}
