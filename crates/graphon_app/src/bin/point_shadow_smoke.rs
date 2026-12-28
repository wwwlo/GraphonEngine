//! Headless-смоук теней точечного источника (38d): сцена «пол + куб + длинный
//! кастер через плоскость грани + один огонь» рендерится с тенями и без них.
//! Зоны теней обязаны потемнеть; контрольная зона вне тени — остаться прежней.
//! PNG обоих кадров — в artifacts/ для проверки формы и швов между гранями.
//!
//! Прогон: `cargo run --bin point_shadow_smoke` из корня репо.
//! Код возврата 0 — тень работает, 1 — тень отсутствует/вырождена.

use std::sync::{mpsc, Arc};

use glam::{Mat4, Vec3};
use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::World;
use graphon_render::mesh::{CpuMesh, LoadedMesh, MeshId, MeshSurface};
use graphon_render::shader_graph::{ShaderGraph, SG_PARAMS_PAGE_FLOATS};
use graphon_render::snapshot::SgFrameGraph;
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
const EYE: [f32; 3] = [-4.5, 2.6, 4.2];
const LOOK: [f32; 3] = [0.0, 0.6, -0.3];
/// Проба тени (доля кадра): квадрат тени куба на полу, огонь смещён в +X.
const PROBE: (f32, f32, f32, f32) = (0.36, 0.60, 0.16, 0.14);
/// Две стороны тени длинного кастера, пересекающего плоскости граней.
const SEAM_A: (f32, f32, f32, f32) = (0.30, 0.68, 0.08, 0.08);
const SEAM_B: (f32, f32, f32, f32) = (0.52, 0.56, 0.06, 0.06);
/// Контроль на полу справа — вне геометрической тени.
const CONTROL: (f32, f32, f32, f32) = (0.72, 0.92, 0.10, 0.12);
/// Тень обязана дать минимум 25% просадку яркости в пробе.
const DARKEN_MIN: f64 = 0.75;
/// Узкая тень балки смешивается с освещёнными пикселями внутри пробы.
const SEAM_DARKEN_MAX: f64 = 0.98;

const SCENE_YAML: &str = r#"
scene:
  version: 1
  name: 'Смок: тень точечного огня'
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
- id: 4
  name: Длинный кастер через плоскость грани
  kind: mesh
  transform:
    pos: [1.8, 1.65, 0.0]
    scale: [5.0, 0.12, 0.12]
  mesh:
    source:
      path: procedural:cube
    material:
      albedo: [0.55, 0.58, 0.62]
      roughness: 0.85
      metalness: 0.0
- id: 3
  name: Огонь
  kind: light
  transform:
    pos: [1.8, 3.2, 0.0]
  light:
    color: [1.0, 0.95, 0.85]
    intensity: 12.0
    radius: 9.0
"#;

fn mean_luma(bgra: &[u8], box01: (f32, f32, f32, f32)) -> f64 {
    let (bx, by, w, h) = box01;
    let x0 = (bx * WIDTH as f32) as usize;
    let y0 = (by * HEIGHT as f32) as usize;
    let x1 = (x0 + (w * WIDTH as f32) as usize).min(WIDTH as usize);
    let y1 = (y0 + (h * HEIGHT as f32) as usize).min(HEIGHT as usize);
    let mut sum = 0f64;
    let mut n = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * WIDTH as usize + x) * 4;
            sum +=
                0.2126 * bgra[i + 2] as f64 + 0.7152 * bgra[i + 1] as f64 + 0.0722 * bgra[i] as f64;
            n += 1;
        }
    }
    sum / n.max(1) as f64
}

fn render_frames_and_capture(
    world: &mut World,
    frames: usize,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target: &wgpu::Texture,
    target_view: &wgpu::TextureView,
    readback: &wgpu::Buffer,
) -> Vec<u8> {
    for i in 0..frames {
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let commands = renderer.render(
            device,
            queue,
            &snapshot,
            target_view,
            (WIDTH, HEIGHT),
            false,
        );
        if i + 1 < frames {
            queue.submit([commands]);
            continue;
        }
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
    }
    let (tx, rx) = mpsc::channel();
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

fn repeated_cube(cube: &CpuMesh, sections: usize) -> CpuMesh {
    let mut out = CpuMesh {
        vertices: Vec::with_capacity(cube.vertices.len() * sections),
        indices: Vec::with_capacity(cube.indices.len() * sections),
    };
    for section in 0..sections {
        let base = (section * cube.vertices.len()) as u32;
        out.vertices.extend_from_slice(&cube.vertices);
        out.indices
            .extend(cube.indices.iter().map(|index| base + index));
    }
    out
}

/// Реальный GPU-прогон границ, которые не покрывает сцена «пол + куб»:
/// 9 мешей × (128 секций + whole) и 66 отдельных SG shadow-бакетов.
fn run_shadow_capacity_stress(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
) {
    const SECTIONS: usize = 128;
    let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    let cube = snapshot.meshes.asset(MeshId::CUBE).cpu.clone();
    let base_instance_count = snapshot.instances.len();
    let base = snapshot
        .instances
        .iter()
        .find(|instance| instance.mesh == MeshId::CUBE)
        .cloned()
        .expect("куб в сцене");
    let mut meshes = (*snapshot.meshes).clone();
    for mesh_index in 0..9usize {
        let cpu = repeated_cube(&cube, SECTIONS);
        let indices_per_section = cube.indices.len() as u32;
        let surfaces = (0..SECTIONS)
            .map(|section| MeshSurface {
                name: format!("section {section}"),
                first_index: section as u32 * indices_per_section,
                index_count: indices_per_section,
            })
            .collect();
        let mesh = meshes.push_full(
            format!("shadow stress {mesh_index}"),
            LoadedMesh {
                cpu,
                skin: None,
                morphs: None,
                bvh: None,
                surfaces,
                lods: Vec::new(),
                cols: Vec::new(),
            },
        );
        for section in 0..SECTIONS as u32 {
            let mut instance = base.clone();
            instance.mesh = mesh;
            instance.section = section;
            instance.sectioned = true;
            // За камерой, но внутри увеличенного радиуса point light: теневой
            // объём видит кастеры, основной graph-list камеры — нет.
            instance.model = Mat4::from_translation(Vec3::new(-13.5, 6.6, 12.9));
            snapshot.instances.push(instance);
        }
    }
    snapshot.meshes = Arc::new(meshes);
    assert_eq!(
        snapshot.meshes.len() % 8,
        0,
        "stress capacity == mesh_count"
    );
    snapshot.lights[0].radius = 30.0;
    // Секционированные меши используют graph-списки и в основном проходе;
    // здесь нужен только теневой cull-буфер.
    snapshot.camera_visibility = vec![0; snapshot.instances.len()];
    let commands = renderer.render(
        device,
        queue,
        &snapshot,
        target_view,
        (WIDTH, HEIGHT),
        false,
    );
    queue.submit([commands]);
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    println!("STRESS OK: 9 × 129 = 1161 теневых слота секций");

    // Сохраняем библиотеку из 16 мешей: capacity == mesh_count, поэтому
    // старое 64-КиБ окно на SG-слоте 65 гарантированно вышло бы за буфер.
    snapshot.instances.truncate(base_instance_count);
    let graph = ShaderGraph::new_surface("shadow stress");
    // Interleave a known-invalid raw variant with working SG casters. It
    // must use the default point-shadow pipeline with that face's VP group.
    const FALLBACK_UID: u64 = 33;
    const BROKEN_SOURCE: &str = "@fragment fn broken(";
    assert!(graphon_render::shader_code::validate_shader_code(BROKEN_SOURCE).is_err());
    for uid in 1..=66u64 {
        snapshot.surface_graphs.push(SgFrameGraph {
            uid,
            graph: graph.clone(),
            params_key: 0,
            params_page: [0.0; SG_PARAMS_PAGE_FLOATS],
            params_storage_rows: None,
            statics: Default::default(),
            identity_hash: uid,
            code: (uid == FALLBACK_UID).then(|| BROKEN_SOURCE.into()),
        });
        let mut instance = base.clone();
        instance.material.shader = uid;
        instance.material.sg_statics_key = 0;
        snapshot.instances.push(instance);
    }
    // Нужен именно теневой SG-путь; основной camera-pass не расходует
    // свой отдельный бюджет graph-слотов на эту синтетическую нагрузку.
    snapshot.camera_visibility = vec![0; snapshot.instances.len()];
    let commands = renderer.render(
        device,
        queue,
        &snapshot,
        target_view,
        (WIDTH, HEIGHT),
        false,
    );
    queue.submit([commands]);
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    println!("STRESS OK: 66 SG shadow buckets, including slot 65 and fallback UID {FALLBACK_UID}");
}

fn contact_benchmark(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
    hardware: bool,
) {
    const WARMUP: usize = 16;
    const SAMPLES: usize = 60;
    const MODES: [(&str, bool, bool); 3] = [
        ("off", false, false),
        ("screen", true, false),
        ("hybrid", true, true),
    ];
    graphon_render::gpu_timer::set_gpu_timing(true);
    world.debug_view = graphon_render::DebugView::Final;
    world.shadows.contact.temporal = false;
    world.shadows.contact.trace_divisor = 2;
    for (mode, enabled, hybrid) in MODES {
        world.shadows.contact.enabled = enabled;
        world.shadows.contact.hybrid = hybrid;
        let mut frame_ms = Vec::new();
        let mut compaction_ms = Vec::new();
        let mut trace_ms = Vec::new();
        let mut contact_ms = Vec::new();
        for index in 0..WARMUP + SAMPLES {
            let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
            let start = std::time::Instant::now();
            let commands = renderer.render(
                device,
                queue,
                &snapshot,
                target_view,
                (WIDTH, HEIGHT),
                false,
            );
            queue.submit([commands]);
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("benchmark poll");
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            renderer.service_gpu_timer(device);
            let report = renderer
                .take_frame_report()
                .expect("benchmark frame report");
            if index < WARMUP {
                continue;
            }
            if hybrid && hardware {
                assert!(
                    renderer.native_ray_scene_instances() > 0,
                    "hardware benchmark must use a populated native TLAS"
                );
            }
            frame_ms.push(elapsed);
            let mut compaction = 0.0;
            let mut trace = 0.0;
            let mut contact = 0.0;
            for stage in &report.stages {
                for (label, &ms) in stage.sub_passes.iter().zip(&stage.pass_gpu_ms) {
                    if label.starts_with("contact") || label == "local contact shadows" {
                        contact += f64::from(ms);
                    }
                    match label.as_str() {
                        "contact RT ray compaction" => compaction += f64::from(ms),
                        "contact RT indirect trace" => trace += f64::from(ms),
                        _ => {}
                    }
                }
            }
            compaction_ms.push(compaction);
            trace_ms.push(trace);
            contact_ms.push(contact);
        }
        let stats = |samples: &mut [f64]| {
            samples.sort_by(f64::total_cmp);
            let p50 = samples[samples.len() / 2];
            let p95 = samples[(samples.len() * 95).div_ceil(100) - 1];
            (p50, p95)
        };
        let (p50, p95) = stats(&mut frame_ms);
        let (contact_p50, _) = stats(&mut contact_ms);
        let (compact_p50, _) = stats(&mut compaction_ms);
        let (trace_p50, _) = stats(&mut trace_ms);
        if hybrid {
            assert!(
                compact_p50 > 0.0 && trace_p50 > 0.0,
                "missing GPU timestamps"
            );
        }
        println!(
            "CONTACT PERF mode={mode} hardware={hardware} native_instances={} samples={SAMPLES} frame_p50_ms={p50:.4} frame_p95_ms={p95:.4} contact_pass_sum_p50_ms={contact_p50:.4} compact_p50_ms={compact_p50:.4} trace_p50_ms={trace_p50:.4}",
            renderer.native_ray_scene_instances()
        );
    }
    graphon_render::gpu_timer::set_gpu_timing(false);
}

fn read_contact_mask(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &Renderer,
    label: &str,
    bytes_per_pixel: u32,
) -> Vec<u8> {
    let (texture, _, (width, height)) = renderer.readback_source(label).expect("contact mask");
    let row = (width * bytes_per_pixel).div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("contact async mask readback"),
        size: u64::from(row) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let (tx, rx) = mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            tx.send(result).expect("readback receiver");
        });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("contact mask poll");
    rx.recv().expect("readback callback").expect("readback map");
    let data = buffer.slice(..).get_mapped_range().expect("mapped mask");
    let pixels = data
        .chunks_exact(row as usize)
        .flat_map(|line| line[..(width * bytes_per_pixel) as usize].iter().copied())
        .collect();
    drop(data);
    buffer.unmap();
    pixels
}

#[path = "point_shadow_smoke/vgsf_forward.rs"]
mod vgsf_forward;
#[path = "point_shadow_smoke/vgsf_quality.rs"]
mod vgsf_quality;

fn vgsf_smoke(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
) {
    world.sun.intensity = 3.0;
    world.shadows_enabled = true;
    world.shadows.blur_enabled = false;
    world.shadows.denoiser.enabled = true;
    world.shadows.denoiser.max_history = 4;
    world.shadows.denoiser.spatial = true;
    world.shadows.denoiser.atrous_iterations = 3;
    world.shadows.denoiser.adaptive_tiles =
        std::env::var("GRAPHON_VGSF_DENSE").as_deref() != Ok("1");
    if std::env::var("GRAPHON_VGSF_QUARTER").as_deref() == Ok("1") {
        world.shadows.denoiser.local_resolution_divisor = 4;
    }
    world.shadows.contact.enabled = true;
    world.shadows.contact.ray_length = 2.0;
    world.shadows.contact.max_local_lights = 4;
    world.shadows.contact.hybrid = std::env::var("GRAPHON_CONTACT_HYBRID").as_deref() == Ok("1");
    if world.shadows.contact.hybrid {
        world.ray_backend = graphon_render::raytracing::RayTracingBackend::SoftwareTriangles;
    }
    world.taa_enabled = false;
    world.debug_view = graphon_render::DebugView::Final;
    let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    // The test fixture is static, including the previous transforms.
    for instance in &mut snapshot.instances {
        instance.prev_model = instance.model;
    }
    assert!(snapshot.surface_graphs.is_empty());
    snapshot.render_scale = 1.0;
    snapshot.particles_enabled = false;
    // A strict two-frame history must forget the third-oldest raw sample,
    // including after the history has reached its cap.
    let mut previous_raw = Vec::new();
    snapshot.shadows.denoiser.max_history = 2;
    let mut paired = 0;
    for frame in 0..5 {
        snapshot.reset_history = frame == 0;
        queue.submit([renderer.render(
            device,
            queue,
            &snapshot,
            target_view,
            (WIDTH, HEIGHT),
            false,
        )]);
        let raw = read_contact_mask(device, queue, renderer, "shadow vis", 1);
        let moments = read_contact_mask(device, queue, renderer, "shadow_moments", 16);
        for (i, pixel) in moments.chunks_exact(16).enumerate() {
            let f =
                |lane: usize| f32::from_le_bytes(pixel[lane * 4..lane * 4 + 4].try_into().unwrap());
            let current = f32::from(raw[i]) / 255.0;
            let count = f(3);
            assert!(count == 0.0 || count == 1.0 || count == 2.0);
            assert!(f(2).is_finite() && (0.0..=0.25001).contains(&f(2)));
            if count > 0.0 {
                assert!((f(1) - current).abs() < 1e-5);
            }
            if count == 2.0 {
                assert!(frame > 0);
                let expected = 0.5 * (current + f32::from(previous_raw[i]) / 255.0);
                assert!((f(0) - expected).abs() < 1e-5);
                paired += 1;
            }
        }
        previous_raw = raw;
    }
    assert!(paired > 100, "strict two-frame history never resolved");
    println!("VGSF strict two-frame: {paired} validated raw pairs");
    snapshot.shadows.denoiser.max_history = 4;
    let mut sums = vec![[0.0f32; 2]; (WIDTH * HEIGHT) as usize];
    let mut full_history = 0;
    let mut shadowed = 0;
    let mut sky = 0;
    for frame in 1..=4 {
        snapshot.reset_history = frame == 1;
        queue.submit([renderer.render(
            device,
            queue,
            &snapshot,
            target_view,
            (WIDTH, HEIGHT),
            false,
        )]);
        let raw = read_contact_mask(device, queue, renderer, "shadow vis", 1);
        let moments = read_contact_mask(device, queue, renderer, "shadow_moments", 16);
        assert_eq!(moments.len(), sums.len() * 16);
        for (i, pixel) in moments.chunks_exact(16).enumerate() {
            let f =
                |lane: usize| f32::from_le_bytes(pixel[lane * 4..lane * 4 + 4].try_into().unwrap());
            let (m1, m2, variance, count) = (f(0), f(1), f(2), f(3));
            let v = f32::from(raw[i]) / 255.0;
            sums[i][0] += v;
            sums[i][1] += v * v;
            assert!(m1.is_finite() && m2.is_finite() && variance.is_finite());
            assert!((0.0..=1.0).contains(&m1) && (0.0..=1.0).contains(&m2));
            assert!((0.0..=0.25001).contains(&variance));
            assert!((0.0..=frame as f32).contains(&count));
            if count == 0.0 {
                assert_eq!((m1, m2, variance), (1.0, 1.0, 0.0));
                if frame == 4 {
                    sky += 1;
                }
            } else if count == frame as f32 {
                let expected_m1 = sums[i][0] / count;
                let expected_m2 = sums[i][1] / count;
                assert!((m1 - expected_m1).abs() < 1e-5);
                assert!((m2 - expected_m2).abs() < 1e-5);
                if frame == 4 {
                    let expected_variance = (expected_m2 - expected_m1 * expected_m1).max(0.0);
                    assert!((variance - expected_variance).abs() < 1e-5);
                    full_history += 1;
                    if m1 < 0.9 {
                        shadowed += 1;
                    }
                }
            }
        }
    }
    assert!(full_history > 100 && shadowed > 100);
    if snapshot.shadows.denoiser.adaptive_tiles {
        let tiles = read_contact_mask(device, queue, renderer, "shadow_tiles", 4);
        let budgets: Vec<_> = tiles
            .chunks_exact(4)
            .map(|p| u32::from_le_bytes(p.try_into().unwrap()))
            .collect();
        assert!(budgets
            .iter()
            .all(|&b| b <= snapshot.shadows.denoiser.atrous_iterations));
        let skipped = budgets.iter().filter(|&&b| b == 0).count();
        let active = budgets.len() - skipped;
        assert!(
            skipped > 0 && active > 0,
            "classifier must distinguish stable and noisy tiles"
        );
        println!("VGSF tiles: {skipped} stable, {active} active before halo");
    }
    let penumbra = read_contact_mask(device, queue, renderer, "shadow_penumbra", 4);
    assert!(penumbra.chunks_exact(4).any(|p| {
        let gap = u16::from_le_bytes([p[0], p[1]]);
        gap > 0 && gap < 0x7c00
    }));
    let local = read_contact_mask(device, queue, renderer, "local shadow mask", 16);
    let valid = local.chunks_exact(16).filter(|p| p[6] & 1 != 0).count();
    assert!(valid > 100, "local atlas mask did not resolve");
    let local_m = read_contact_mask(device, queue, renderer, "shadow_local_0_moments", 16);
    let divisor = snapshot.shadows.denoiser.local_resolution_divisor;
    let resolved = read_contact_mask(device, queue, renderer, "shadow_local_0_resolved", 1);
    assert_eq!(
        resolved.len(),
        (WIDTH.div_ceil(divisor) * HEIGHT.div_ceil(divisor)) as usize
    );
    assert!(local_m
        .chunks_exact(16)
        .any(|p| { f32::from_le_bytes(p[12..16].try_into().unwrap()) > 1.0 }));
    let contact = read_contact_mask(device, queue, renderer, "contact sun visibility", 1);
    let occluded = contact.iter().filter(|&&v| v < 255).count();
    let report = renderer
        .take_frame_report()
        .expect("VGSF contact frame report");
    assert!(report
        .stages
        .iter()
        .flat_map(|s| &s.sub_passes)
        .any(|p| p == "contact VGSF temporal"));
    println!("VGSF producers: {valid} local mask pixels, {occluded} contact shadow pixels");
    let moments = read_contact_mask(device, queue, renderer, "shadow_moments", 16);
    let filtered = read_contact_mask(device, queue, renderer, "shadow_filtered", 8);
    let guides = read_contact_mask(device, queue, renderer, "shadow_guide", 16);
    assert_eq!(filtered.len() / 8, moments.len() / 16);
    // Binary16 lanes are nonnegative finite values in [0,1] / [0,.25].
    // Read the actual resolved texture to prove the filter feeds lighting.
    let visibility_bits = |p: &[u8]| u16::from_le_bytes([p[0], p[1]]);
    let half_to_f32 = |bits: u16| {
        let exponent = i32::from((bits >> 10) & 31);
        let fraction = f32::from(bits & 1023) / 1024.0;
        if exponent == 0 {
            fraction * 2.0f32.powi(-14)
        } else {
            (1.0 + fraction) * 2.0f32.powi(exponent - 15)
        }
    };
    let expected: Vec<u8> = filtered
        .chunks_exact(8)
        .zip(moments.chunks_exact(16))
        .map(|(pixel, m)| {
            let v = visibility_bits(pixel);
            let variance = u16::from_le_bytes([pixel[2], pixel[3]]);
            assert!(v <= 0x3c00 && variance <= 0x3401);
            let count = f32::from_le_bytes(m[12..16].try_into().unwrap());
            if count == 0.0 {
                assert_eq!((v, variance), (0x3c00, 0));
            }
            (half_to_f32(v) * 255.0).round() as u8
        })
        .collect();
    let a = read_contact_mask(device, queue, renderer, "csm hist a", 1);
    let b = read_contact_mask(device, queue, renderer, "csm hist b", 1);
    let matches = |mask: &[u8]| {
        mask.len() == expected.len() && mask.iter().zip(&expected).all(|(a, b)| a.abs_diff(*b) <= 1)
    };
    assert!(
        matches(&a) || matches(&b),
        "VGSF resolve did not reach CSM history"
    );
    assert!(guides.chunks_exact(16).any(|p| p[14] != 0 || p[15] != 0));

    // Real camera movement must preserve compatible history and reject newly
    // exposed receiver pixels, rather than resetting every pixel on CPU.
    world.set_free_camera(Vec3::from(EYE) + Vec3::X * 0.35, Vec3::from(LOOK));
    snapshot.camera = world
        .extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR)
        .camera;
    snapshot.reset_history = false;
    queue.submit([renderer.render(
        device,
        queue,
        &snapshot,
        target_view,
        (WIDTH, HEIGHT),
        false,
    )]);
    let moved = read_contact_mask(device, queue, renderer, "shadow_moments", 16);
    let mut retained = 0;
    let mut rejected = 0;
    for pixel in moved.chunks_exact(16) {
        let count = f32::from_le_bytes(pixel[12..16].try_into().unwrap());
        if count > 1.0 {
            retained += 1;
        } else if count == 1.0 {
            rejected += 1;
        }
    }
    assert!(retained > 100, "camera motion reset all history");
    assert!(rejected > 0, "disocclusion did not reject any receiver");
    println!("VGSF camera motion: {retained} retained, {rejected} rejected");

    // Moving the directional light invalidates the old visibility history.
    snapshot.sun.as_mut().expect("sun").dir_to_light = Vec3::new(-0.4, 0.9, 0.2).normalize();
    queue.submit([renderer.render(
        device,
        queue,
        &snapshot,
        target_view,
        (WIDTH, HEIGHT),
        false,
    )]);
    let changed = read_contact_mask(device, queue, renderer, "shadow_moments", 16);
    assert!(changed
        .chunks_exact(16)
        .all(|p| f32::from_le_bytes(p[12..16].try_into().unwrap()) <= 1.0));
    println!("VGSF moving light reset OK");
    use graphon_render::DebugView;
    for view in [
        DebugView::VgsfRaw,
        DebugView::VgsfVariance,
        DebugView::VgsfHistory,
        DebugView::VgsfConfidence,
        DebugView::VgsfDisocclusion,
        DebugView::VgsfPenumbra,
        DebugView::VgsfActiveTiles,
        DebugView::VgsfIterations,
        DebugView::VgsfHitDistance,
    ] {
        snapshot.debug_view = view;
        queue.submit([renderer.render(
            device,
            queue,
            &snapshot,
            target_view,
            (WIDTH, HEIGHT),
            false,
        )]);
        let report = renderer.take_frame_report().expect("debug report");
        assert!(
            report
                .stages
                .iter()
                .flat_map(|s| &s.sub_passes)
                .any(|p| p == "shadow VGSF debug"),
            "missing debug draw {view:?}"
        );
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("debug view validation");
    }
    snapshot.debug_view = DebugView::Final;
    println!("VGSF debug views OK: 9 modes");

    // Reallocation at an odd internal extent must restart history.
    snapshot.render_scale = 0.751;
    snapshot.reset_history = false;
    queue.submit([renderer.render(
        device,
        queue,
        &snapshot,
        target_view,
        (WIDTH, HEIGHT),
        false,
    )]);
    let (_, _, size) = renderer.readback_source("shadow_moments").unwrap();
    assert_eq!(size, (961, 540));
    let resized = read_contact_mask(device, queue, renderer, "shadow_moments", 16);
    assert!(resized.chunks_exact(16).all(|pixel| {
        let count = f32::from_le_bytes(pixel[12..16].try_into().unwrap());
        count == 0.0 || count == 1.0
    }));
    snapshot.shadows.denoiser.spatial = false;
    queue.submit([renderer.render(
        device,
        queue,
        &snapshot,
        target_view,
        (WIDTH, HEIGHT),
        false,
    )]);
    assert!(renderer.readback_source("shadow_filtered").is_none());
    assert!(renderer.readback_source("shadow_guide").is_some());
    snapshot.shadows.denoiser.enabled = false;
    queue.submit([renderer.render(
        device,
        queue,
        &snapshot,
        target_view,
        (WIDTH, HEIGHT),
        false,
    )]);
    assert!(renderer.readback_source("shadow_moments").is_none());
    assert!(renderer.readback_source("shadow_guide").is_none());
    println!(
        "VGSF OK: {full_history} stable pixels, {shadowed} shadowed, {sky} sky; FP32 moments/variance, odd resize and disable"
    );
}

fn contact_async_smoke(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target_view: &wgpu::TextureView,
    hardware: bool,
) {
    let compute = device
        .compute_queue()
        .expect("dedicated Vulkan compute queue");
    world.debug_view = graphon_render::DebugView::Final;
    world.shadows.contact.enabled = true;
    world.shadows.contact.hybrid = true;
    let vgsf = std::env::var("GRAPHON_VGSF_ASYNC_SMOKE").as_deref() == Ok("1");
    let timestamp_supported = vgsf && graphon_gfx::native_compute_timestamps(device);
    graphon_render::gpu_timer::set_gpu_timing(vgsf);
    world.shadows.denoiser.enabled = vgsf;
    world.shadows.denoiser.async_compute = vgsf;
    world.shadows.denoiser.max_history = 4;
    world.shadows.contact.temporal = vgsf;
    world.taa_enabled = false;
    let mut reference: Vec<[Vec<u8>; 2]> = Vec::new();
    for native in [false, true] {
        std::env::set_var("GRAPHON_CONTACT_ASYNC", if native { "1" } else { "0" });
        let mut renderer = Renderer::new(
            device,
            wgpu::TextureFormat::Bgra8UnormSrgb,
            (WIDTH, HEIGHT),
            1.0,
        );
        let mut samples = Vec::new();
        let mut native_temporal_ms = Vec::new();
        let mut join_gap_ms = Vec::new();
        for (case, divisor) in [1, 2, 4, 2].into_iter().enumerate() {
            world.shadows.contact.trace_divisor = divisor;
            let frames = if vgsf {
                if case == 3 {
                    24
                } else {
                    4
                }
            } else if case == 3 {
                76
            } else {
                8
            };
            for frame in 0..frames {
                let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
                // Repeated transform changes force the native TLAS to update.
                if case != 3 {
                    if let Some(instance) = snapshot.instances.get_mut(1) {
                        instance.model = Mat4::from_translation(Vec3::X * (frame as f32 * 0.02))
                            * instance.model;
                    }
                }
                let start = std::time::Instant::now();
                let commands = renderer.render_batched_split_async(
                    device,
                    queue,
                    &snapshot,
                    target_view,
                    (WIDTH, HEIGHT),
                    false,
                    Some(&compute),
                );
                assert!(
                    commands.has_compute() && !commands.fallback,
                    "physical queue not scheduled"
                );
                let report = renderer.take_frame_report().expect("contact async report");
                let stages = graphon_render::default_stages();
                let compute_stage = stages
                    .iter()
                    .position(|stage| stage.name == "ssao")
                    .unwrap();
                let actual = report.stages[compute_stage]
                    .sub_passes
                    .iter()
                    .any(|pass| pass == "contact RT indirect trace");
                assert_eq!(actual, native, "RT pass must execute on the selected queue");
                let filtered_native = report.stages[compute_stage]
                    .sub_passes
                    .iter()
                    .any(|pass| pass == "contact VGSF temporal");
                assert_eq!(
                    filtered_native,
                    native && vgsf,
                    "VGSF must execute exactly on the selected queue"
                );
                let submitted = commands
                    .submit(queue, Some(&compute))
                    .expect("contact async submit");
                assert!(submitted.native && submitted.compute.is_some());
                if hardware {
                    assert!(
                        renderer.native_ray_scene_instances() > 0,
                        "native TLAS empty"
                    );
                }
                if case == 3 {
                    device
                        .poll(wgpu::PollType::wait_indefinitely())
                        .expect("perf poll");
                    if vgsf {
                        renderer.service_gpu_timer(device);
                    }
                    if frame >= 16 {
                        samples.push(start.elapsed().as_secs_f64() * 1000.0);
                        if let Some(ms) = report.async_graphics_join_gap_ms {
                            join_gap_ms.push(ms);
                        }
                        if native && timestamp_supported {
                            for (label, &ms) in report.stages[compute_stage]
                                .sub_passes
                                .iter()
                                .zip(&report.stages[compute_stage].pass_gpu_ms)
                            {
                                if label == "contact VGSF temporal" && ms > 0.0 {
                                    native_temporal_ms.push(ms);
                                }
                            }
                        }
                    }
                }
            }
            let masks = [
                read_contact_mask(device, queue, &renderer, "contact sun visibility", 1),
                read_contact_mask(device, queue, &renderer, "contact local visibility", 8),
            ];
            if native {
                for (i, (actual, expected)) in masks.iter().zip(&reference[case]).enumerate() {
                    let differences = actual.iter().zip(expected).filter(|(a, b)| a != b).count();
                    assert_eq!(actual.len(), expected.len());
                    assert_eq!(
                        differences, 0,
                        "contact parity case={case} divisor={divisor} mask={i}"
                    );
                }
                println!("CONTACT ASYNC PARITY OK divisor={divisor} case={case}");
            } else {
                reference.push(masks);
            }
        }
        if native && timestamp_supported {
            assert!(
                !native_temporal_ms.is_empty(),
                "missing physical compute timestamps"
            );
            native_temporal_ms.sort_by(f32::total_cmp);
            println!(
                "VGSF native temporal GPU p50_ms={:.4}",
                native_temporal_ms[native_temporal_ms.len() / 2]
            );
        } else if native && vgsf {
            println!("VGSF native timestamps unsupported (requires 64-bit counters on both queue families)");
        }
        if vgsf && device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            assert!(
                !join_gap_ms.is_empty(),
                "missing graphics join gap timestamps"
            );
            join_gap_ms.sort_by(f32::total_cmp);
            let p50 = join_gap_ms[join_gap_ms.len() / 2];
            let p95 = join_gap_ms[(join_gap_ms.len() * 95).div_ceil(100) - 1];
            println!("VGSF GRAPHICS JOIN GAP physical_rt={native} samples={} p50_ms={p50:.4} p95_ms={p95:.4}", join_gap_ms.len());
        }
        samples.sort_by(f64::total_cmp);
        let p50 = samples[samples.len() / 2];
        let p95 = samples[(samples.len() * 95).div_ceil(100) - 1];
        println!("CONTACT ASYNC PERF physical_rt={native} hardware={hardware} samples={} frame_p50_ms={p50:.4} frame_p95_ms={p95:.4}", samples.len());
    }
    println!("CONTACT ASYNC OK: physical RT queue, native TLAS={hardware}, mask parity, changing transforms and divisors");
}

/// Opt-in Vulkan smoke for large grass populations that used to overflow
/// the fixed 128-element shadow caster list. The default point-shadow smoke
/// remains unchanged; set GRAPHON_GRASS_SHADOW_STRESS=30000 explicitly.
fn run_grass_shadow_stress(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
    count: usize,
) {
    use graphon_app::scene::{GesGrassField, GesGrassPoint};

    assert!(count > 0, "stress test requires a nonzero grass population");
    let cols = 200usize;
    let rows = count.div_ceil(cols);
    let points = (0..count)
        .map(|index| GesGrassPoint {
            // A compact 5.6 x 4.2 m field is deliberately placed inside the
            // nearby point light to exercise one heavily populated shadow slot.
            pos: [
                ((index % cols) as f32 - cols as f32 * 0.5) * 0.028,
                0.0,
                ((index / cols) as f32 - rows as f32 * 0.5) * 0.028,
            ],
            normal: [0.0, 1.0, 0.0],
            scale: 0.25,
            variant: 0,
        })
        .collect();
    let host = world
        .instances
        .get_mut(1)
        .expect("point-shadow scene cube host");
    host.grass = Some(GesGrassField { points });
    host.instance.cast_shadows = true;
    world.shadows_enabled = true;
    let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    let blades = snapshot
        .instances
        .iter()
        .filter(|inst| inst.mesh == MeshId::BLADE)
        .count();
    assert_eq!(blades, count, "all grass instances must survive extraction");
    assert_eq!(snapshot.camera_visibility.len(), snapshot.instances.len());
    println!(
        "GRASS SHADOW STRESS: {blades} grass instances; {} total instances",
        snapshot.instances.len(),
    );
    for frame in 0..3 {
        let start = std::time::Instant::now();
        let commands = renderer.render(
            device,
            queue,
            &snapshot,
            target_view,
            (WIDTH, HEIGHT),
            false,
        );
        queue.submit([commands]);
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("grass shadow GPU queue completion");
        println!(
            "GRASS SHADOW STRESS: frame {frame} CPU+GPU wall {:.3} ms",
            start.elapsed().as_secs_f64() * 1_000.0
        );
    }
    println!("GRASS SHADOW STRESS OK: {blades} grass casters submitted");
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let hybrid = std::env::var("GRAPHON_CONTACT_HYBRID").as_deref() == Ok("1");
    let hardware = hybrid && std::env::var("GRAPHON_CONTACT_HARDWARE").as_deref() == Ok("1");
    let benchmark = std::env::var("GRAPHON_CONTACT_BENCH").as_deref() == Ok("1");
    let quality = std::env::var("GRAPHON_VGSF_QUALITY").as_deref() == Ok("1");
    let async_smoke = std::env::var("GRAPHON_CONTACT_ASYNC_SMOKE").as_deref() == Ok("1");
    assert!(
        !async_smoke || hybrid,
        "async contact smoke requires hybrid"
    );
    assert!(
        !async_smoke || adapter.async_compute_supported(),
        "dedicated Vulkan compute family required"
    );
    assert!(
        !benchmark || hybrid,
        "benchmark requires GRAPHON_CONTACT_HYBRID=1"
    );
    let feature = graphon_render::raytracing::hardware::FEATURE;
    if hardware && !adapter.features().contains(feature) {
        panic!("hardware contact smoke requires an adapter with ray query");
    }
    let mut features = if hardware {
        feature
    } else {
        wgpu::Features::empty()
    };
    if benchmark
        || quality
        || (async_smoke && std::env::var("GRAPHON_VGSF_ASYNC_SMOKE").as_deref() == Ok("1"))
    {
        assert!(adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY));
        features |= wgpu::Features::TIMESTAMP_QUERY;
    }
    let descriptor = wgpu::DeviceDescriptor {
        label: Some("point shadow smoke"),
        required_limits: if hardware {
            adapter.limits()
        } else {
            graphon_gfx::desktop_limits(&adapter)
        },
        required_features: features,
        experimental_features: if hardware {
            unsafe { wgpu::ExperimentalFeatures::enabled() }
        } else {
            Default::default()
        },
        ..Default::default()
    };
    let (device, queue) = if async_smoke {
        pollster::block_on(adapter.request_device_async_compute(&descriptor))
    } else {
        pollster::block_on(adapter.request_device(&descriptor))
    }
    .expect("нет устройства");
    println!(
        "Adapter: {:?}; hybrid={hybrid}; hardware={hardware}",
        adapter.get_info()
    );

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
        label: Some("smoke readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let reg = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let scene = SceneData::from_ges_str(SCENE_YAML, &reg).expect("встроенная сцена");
    let mut world = World::from_scene_in(&scene, &reg);
    world.sun.intensity = 0.0;
    world.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));

    if let Ok(value) = std::env::var("GRAPHON_GRASS_SHADOW_STRESS") {
        let count = value.parse::<usize>().expect("positive grass stress count");
        run_grass_shadow_stress(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &target_view,
            count,
        );
        return;
    }

    if std::env::var("GRAPHON_VGSF_FORWARD").as_deref() == Ok("1") {
        vgsf_forward::run(&mut world, &device, &queue, &target_view);
        return;
    }
    if quality {
        vgsf_quality::run(&mut world, &device, &queue, &target_view);
        return;
    }
    if std::env::var("GRAPHON_VGSF_SMOKE").as_deref() == Ok("1") {
        vgsf_smoke(&mut world, &device, &queue, &mut renderer, &target_view);
        return;
    }
    if async_smoke {
        world.sun.intensity = 3.0;
        world.shadows_enabled = true;
        world.shadows.contact.ray_length = 2.0;
        world.shadows.contact.max_steps = 48;
        world.shadows.contact.adaptive_steps = true;
        world.ray_backend = graphon_render::raytracing::RayTracingBackend::SoftwareTriangles;
        contact_async_smoke(&mut world, &device, &queue, &target_view, hardware);
        return;
    }
    if std::env::var("GRAPHON_CONTACT_SMOKE").as_deref() == Ok("1") {
        world.sun.intensity = 3.0;
        world.shadows_enabled = true;
        world.shadows.contact.enabled = true;
        world.shadows.contact.ray_length = 2.0;
        world.shadows.contact.max_steps = 48;
        world.shadows.contact.adaptive_steps = true;
        if hybrid {
            world.ray_backend = graphon_render::raytracing::RayTracingBackend::SoftwareTriangles;
            world.shadows.contact.temporal = false;
            world.shadows.contact.trace_divisor = 2;
            let mut differences = 0;
            for view in [
                graphon_render::DebugView::ContactSun,
                graphon_render::DebugView::ContactLocal,
            ] {
                world.debug_view = view;
                world.shadows.contact.hybrid = false;
                let screen = render_frames_and_capture(
                    &mut world,
                    4,
                    &device,
                    &queue,
                    &mut renderer,
                    &target,
                    &target_view,
                    &readback,
                );
                world.shadows.contact.hybrid = true;
                let traced = render_frames_and_capture(
                    &mut world,
                    4,
                    &device,
                    &queue,
                    &mut renderer,
                    &target,
                    &target_view,
                    &readback,
                );
                let native_instances = renderer.native_ray_scene_instances();
                if hardware {
                    assert!(
                        native_instances > 0,
                        "hardware contact smoke used an empty/fallback TLAS"
                    );
                } else {
                    assert_eq!(native_instances, 0, "software contact smoke used native RT");
                }
                println!("CONTACT RT native_instances={native_instances} hardware={hardware}");
                let changed = screen
                    .chunks_exact(4)
                    .zip(traced.chunks_exact(4))
                    .filter(|(a, b)| a[0] > b[0].saturating_add(5))
                    .count();
                println!("hybrid {view:?}: {changed} additionally shadowed pixels");
                differences += changed;
            }
            assert!(
                differences > 0,
                "queued RT must resolve additional occlusion"
            );
        }
        let mut darkened = 0;
        for divisor in [1, 2, 4] {
            world.shadows.contact.trace_divisor = divisor;
            for view in [
                graphon_render::DebugView::ContactSun,
                graphon_render::DebugView::ContactLocal,
            ] {
                world.debug_view = view;
                let image = render_frames_and_capture(
                    &mut world,
                    4,
                    &device,
                    &queue,
                    &mut renderer,
                    &target,
                    &target_view,
                    &readback,
                );
                let count = image
                    .chunks_exact(4)
                    .filter(|p| p[0] < 240 && p[1] < 240 && p[2] < 240)
                    .count();
                println!("contact {view:?}, divisor {divisor}: {count} dark pixels");
                darkened += count;
            }
        }
        assert!(darkened > 0, "contact masks must contain occlusion");
        if benchmark {
            contact_benchmark(
                &mut world,
                &device,
                &queue,
                &mut renderer,
                &target_view,
                hardware,
            );
        }
        world.shadows.contact.enabled = false;
        for view in [
            graphon_render::DebugView::ContactSun,
            graphon_render::DebugView::ContactLocal,
        ] {
            world.debug_view = view;
            let image = render_frames_and_capture(
                &mut world,
                2,
                &device,
                &queue,
                &mut renderer,
                &target,
                &target_view,
                &readback,
            );
            assert!(
                image
                    .chunks_exact(4)
                    .all(|p| p[0] >= 250 && p[1] >= 250 && p[2] >= 250),
                "disabled contact visibility must be neutral ({view:?})"
            );
        }
        println!(
            "CONTACT SMOKE OK: full/half/quarter and disable; hybrid={hybrid}; hardware={hardware}"
        );
        return;
    }

    // 40 кадров: истории TAA/теневой TAA сходятся (0.85^40 < 0.1%).
    world.shadows_enabled = true;
    let on = render_frames_and_capture(
        &mut world,
        40,
        &device,
        &queue,
        &mut renderer,
        &target,
        &target_view,
        &readback,
    );

    world.shadows_enabled = false;
    let off = render_frames_and_capture(
        &mut world,
        40,
        &device,
        &queue,
        &mut renderer,
        &target,
        &target_view,
        &readback,
    );

    let out = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out).expect("artifacts/");
    write_png(&out.join("point_shadow_on.png"), &on);
    write_png(&out.join("point_shadow_off.png"), &off);

    if std::env::var("GRAPHON_SHADOW_STRESS").as_deref() == Ok("1") {
        run_shadow_capacity_stress(&mut world, &device, &queue, &mut renderer, &target_view);
    }

    let probe_on = mean_luma(&on, PROBE);
    let probe_off = mean_luma(&off, PROBE);
    let ctrl_on = mean_luma(&on, CONTROL);
    let ctrl_off = mean_luma(&off, CONTROL);
    let seam = [SEAM_A, SEAM_B].map(|probe| {
        let on = mean_luma(&on, probe);
        let off = mean_luma(&off, probe);
        on / off
    });
    println!(
        "проба (тень): on {probe_on:.1} / off {probe_off:.1}, отношение {:.3}",
        probe_on / probe_off
    );
    println!(
        "контроль (свет): on {ctrl_on:.1} / off {ctrl_off:.1}, отношение {:.3}",
        ctrl_on / ctrl_off
    );
    println!(
        "края грани (тень): отношения {:.3} / {:.3}",
        seam[0], seam[1]
    );

    // Обе стороны длинного кастера затемнены; контроль почти не меняется.
    let ok = probe_on / probe_off < DARKEN_MIN
        && ctrl_on / ctrl_off > 0.9
        && seam.iter().all(|ratio| *ratio < SEAM_DARKEN_MAX);
    println!(
        "{}",
        if ok {
            "СМОК OK: тень точечного огня работает"
        } else {
            "СМОК ПРОВАЛЕН: тень отсутствует или вырождена"
        }
    );
    std::process::exit(if ok { 0 } else { 1 });
}
