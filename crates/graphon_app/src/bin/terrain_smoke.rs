//! Смоук тайлового меш-терраина: процедурная heightmap → нарезка 2×2 тайла
//! (`.gem` с LOD-блоками и юбками, артефакты — в artifacts/terrain_smoke/,
//! assets/ не грязним) → загрузка сцены реальным пайплайном (`file:`-ссылки
//! на .gem) → ассерты библиотеки (BVH, LOD-уровни) → пикинг лучом вниз
//! (новый BVH-путь `World::pick_surface` бьёт в тайл и попадает в высоту
//! сетки) → 3D-кадр, итоговый composite PNG в artifacts/terrain_smoke.png.
//!
//! Прогон: `cargo run -p graphon_app --bin terrain_smoke` из корня репо.

use graphon_app::scene::{new_scene_id, SceneData, SceneGroup, SceneMaterial, SceneObject};
use graphon_app::world::World;
use graphon_render::mesh::MeshId;
use graphon_render::terrain::{build_tile, write_tile_gem, HeightGrid, TileDesc};
use graphon_render::Renderer;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 600.0;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // ── Шаг 1: heightmap 128×128 м, холмы; нарезка 2×2 тайла по 64 м. ──
    let n = 129;
    let span = 128.0f32;
    let step = span / (n - 1) as f32;
    let mut heights = vec![0.0f32; n * n];
    for iz in 0..n {
        for ix in 0..n {
            let x = ix as f32 * step - span * 0.5;
            let z = iz as f32 * step - span * 0.5;
            heights[iz * n + ix] =
                10.0 * (x * 0.06).sin() * (z * 0.075).cos() + 0.02 * (x * x + z * z).sqrt();
        }
    }
    let grid = HeightGrid::new(n, n, [-span * 0.5, -span * 0.5], step, heights.clone())
        .expect("heightmap");
    let dir = std::path::Path::new("artifacts/terrain_smoke");
    std::fs::create_dir_all(dir).expect("artifacts/terrain_smoke");

    let tile_size = 64.0f32;
    let mut scene = SceneData::demo();
    scene.name = "terrain_smoke".into();
    scene.objects.clear();
    scene.lights.clear();
    scene.decals.clear();
    scene.particles.clear();
    scene.instances.clear();
    scene.groups.clear();
    scene.cameras.clear();
    let group_id = new_scene_id();
    scene.groups.push(SceneGroup {
        tags: Vec::new(),
        id: group_id,
        name: "terrain_smoke".into(),
        pos: [0.0; 3],
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        scale: [1.0; 3],
        parent: None,
        behavior_graph: Vec::new(),
        script_params: Default::default(),
        canvas: None,
        spline: None,
        reflection_plane: None,
    });
    let material = SceneMaterial {
        albedo: [0.42, 0.47, 0.32],
        roughness: 0.95,
        checker: false,
        ..clone_default_material()
    };
    let mut written = 0usize;
    for tz in 0..2 {
        for tx in 0..2 {
            let ox = -span * 0.5 + tx as f32 * tile_size;
            let oz = -span * 0.5 + tz as f32 * tile_size;
            let tname = format!("smoke_x{tx}_z{tz}");
            let desc = TileDesc {
                name: tname.clone(),
                origin: [ox, oz],
                size: tile_size,
                res: 65,
                skirt: 3.0,
                uv_scale: 1.0 / 8.0,
                lod_levels: 2,
            };
            let tile = build_tile(&grid, &desc).expect("тайл");
            write_tile_gem(&dir.join(format!("{tname}.gem")), &tile).expect("запись .gem");
            scene.objects.push(SceneObject {
                component_metadata: Default::default(),
                gameplay: Default::default(),
                nav_source: false,
                sound_surfaces: Default::default(),
                footsteps: None,
                interactable: None,
                refl_probes: String::new(),
                refl_probe_anchor: None,
                grass: None,
                scatter: None,
                id: new_scene_id(),
                name: tname.clone(),
                mesh: format!("file:artifacts/terrain_smoke/{tname}.gem#{tname}"),
                pos: [ox, 0.0, oz],
                rot_x: 0.0,
                rot_y: 0.0,
                rot_z: 0.0,
                scale: [1.0; 3],
                material: material.clone(),
                transparent: false,
                physics: None,
                ragdoll: false,
                behavior_graph: Vec::new(),
                script_params: Default::default(),
                enabled: true,
                cast_shadows: true,
                lod_override: None,
                animation: None,
                animation_nla: None,
                animation_machine: None,
                skeleton: None,
                parent: Some(group_id),
                tags: Vec::new(),
                surfaces: Vec::new(),
                layer: 0,

                canvas: None,
            });
            written += 1;
        }
    }
    assert_eq!(written, 4);
    scene.camera.orbit_radius = span * 0.7;
    scene.camera.height = span * 0.35;
    scene.camera.target = [0.0, 4.0, 0.0];
    log::info!("шаг 1 ок: 2×2 тайла .gem в artifacts/terrain_smoke/");

    // ── Шаг 2: загрузка сцены реальным пайплайном. ──
    let mut world = World::from_scene(&scene);
    // Файловые меши дописываются к процедурным слотам: 4 тайла — последние
    // в библиотеке. У каждого LOD-уровень (1 доп.) и запечённый BVH.
    let base = world.meshes.len() - 4;
    for k in 0..4u32 {
        let asset = world.meshes.asset(MeshId(base as u32 + k));
        assert_eq!(
            asset.cpu.vertices.len(),
            65 * 65 + 4 * 64,
            "тайл {k}: сетка+юбка"
        );
        assert_eq!(asset.lods.len(), 1, "тайл {k}: LOD-уровень");
        assert!(
            asset.bvh.is_some(),
            "тайл {k}: TriBvh запечён (GI-прокси и raycast)"
        );
        assert!(!asset.obb_k.is_empty(), "тайл {k}: k-OBB для GI выведен");
    }
    log::info!("шаг 2 ок: 4 тайла в библиотеке, LOD+BVH+k-OBB на месте");

    // ── Шаг 3: пикинг — новый BVH-путь бьёт в терраин точно по высоте. ──
    // Внутренние точки тайлов (не на швах: луч ровно в ребро — краевой
    // случай, его смоуком не покрываем).
    for (x, z) in [
        (-16.0f32, -16.0f32),
        (17.0, 33.0),
        (-30.0, 17.0),
        (44.0, -12.0),
    ] {
        let (hit, _n) = world
            .pick_surface(glam::vec3(x, 200.0, z), glam::vec3(0.0, -1.0, 0.0))
            .unwrap_or_else(|| panic!("пикинг в терраин мимо ({x},{z})"));
        let expect = grid.height(x, z);
        assert!(
            (hit.y - expect).abs() < 0.05,
            "пикинг ({x},{z}): {hit_y} vs высота сетки {expect}",
            hit_y = hit.y
        );
    }
    log::info!("шаг 3 ок: pick_surface по терраину бьёт в высоту сетки");

    // ── Шаг 4: headless-рендер двух кадров (первый греет накопители). ──
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("terrain_smoke device"),
        required_features: wgpu::Features::empty(),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("terrain_smoke target"),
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
    let view = target.create_view(&Default::default());
    for _ in 0..2 {
        world.update(1.0 / 60.0);
        let commands = renderer.render(
            &device,
            &queue,
            &world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR),
            &view,
            (WIDTH, HEIGHT),
            false,
        );
        queue.submit([commands]);
    }
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");

    // ── Шаг 5: readback — кадр не пустой, PNG в artifacts/. ──
    let rgba = read_rgba(&device, &queue, &target);
    let lit = rgba
        .chunks_exact(4)
        .filter(|px| px[0] as u32 + px[1] as u32 + px[2] as u32 > 60)
        .count();
    assert!(lit > 10_000, "кадр не пустой: освещённых пикселей {lit}");
    save_png(&rgba);
    log::info!("шаг 5 ок: artifacts/terrain_smoke.png, освещённых пикселей {lit}");
}

/// Материал по умолчанию — клон пресета demo (поля закрыты, конструктора нет).
fn clone_default_material() -> SceneMaterial {
    let demo = SceneData::demo();
    demo.objects[0].material.clone()
}

/// Readback target → RGBA (по образцу probe_volume_smoke).
fn read_rgba(device: &wgpu::Device, queue: &wgpu::Queue, target: &wgpu::Texture) -> Vec<u8> {
    use std::sync::mpsc;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("terrain_smoke readback"),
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
    rx.recv().expect("map callback").expect("map");
    let mapped = readback.slice(..).get_mapped_range().expect("range");
    let mut out = vec![0u8; (WIDTH * HEIGHT * 4) as usize];
    // BGRA → RGBA (формат таргета Bgra8UnormSrgb).
    for (dst, src) in out.chunks_exact_mut(4).zip(mapped.chunks_exact(4)) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = src[3];
    }
    out
}

/// PNG в artifacts/terrain_smoke.png.
fn save_png(rgba: &[u8]) {
    use png::Encoder;
    let dir = std::path::Path::new("artifacts");
    std::fs::create_dir_all(dir).expect("artifacts/");
    let file = dir.join("terrain_smoke.png");
    let file = std::fs::File::create(&file).expect("png create");
    let mut enc = Encoder::new(file, WIDTH, HEIGHT);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("png header");
    writer.write_image_data(rgba).expect("png data");
}
