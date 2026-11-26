//! Смоук конверсии Survarium base character (Unity FBX+DDS -> GE):
//! 7 частей тела (glb -> .gem + скин survarium_human, 69 костей),
//! 4 источника анимаций (1st/3rd view + weapover a/b) -> 983 клипа .gean,
//! мёрждящихся в скин частей по имени скелета; сцена
//! assets/scenes/survarium_character.ges (ботинки + ноги s1 + торс s1,
//! idle-клип) рендерится в PNG в artifacts/; отдельная фаза проверяет
//! скелетный velocity на движущейся и остановившейся позе.
//!
//! Прогон: `cargo run -p graphon_app --bin survarium_character_smoke`
//! из корня репо (CWD = root, assets/ относительно него).

use std::sync::mpsc;

use glam::Vec3;
use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::World;
use graphon_render::{DebugView, Renderer};

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;

const MESH_DIR: &str = "assets/meshes/character/base";
const PARTS: [&str; 7] = [
    "base_character_boot",
    "base_character_legs_s1",
    "base_character_legs_s2",
    "base_character_legs_s3",
    "base_character_torso_s1",
    "base_character_torso_s2",
    "base_character_torso_s3",
];
const ANIM_SOURCES: [&str; 4] = [
    "base_character_boot_1st_view_anims",
    "base_character_boot_3rd_view_anims",
    "base_character_boot_weapover_a_anims",
    "base_character_boot_weapover_b_anims",
];
/// Клипы по именам тейков FBX (scripts/survarium_fbx_to_glb.py).
const EXPECTED_CLIPS: usize = 275 + 206 + 233 + 269;
const IDLE_CLIP: &str = "3rd_view_stand_on_site_idle_long";

/// Сцена-носитель: грузит 4 аним-источника, чтобы конверсия записала
/// .gean/.gskel рядом с ними (мёржд в скины частей идёт по папке).
fn anim_carrier_yaml() -> String {
    let mut nodes = String::new();
    for (i, stem) in ANIM_SOURCES.iter().enumerate() {
        nodes.push_str(&format!(
            "- id: {id}\n  name: {stem}\n  kind: mesh\n  mesh:\n    source:\n      path: meshes/character/base/{stem}.glb#{stem}_LOD0\n    transparent: false\n    material:\n      albedo: [1.0, 1.0, 1.0]\n",
            id = 100 + i,
        ));
    }
    format!(
        "scene:\n  version: 1\n  name: anim carrier\nsettings:\n  camera:\n    orbit_radius: 4.0\n    height: 1.6\n    target: [0.0, 0.9, 0.0]\n  sun:\n    dir: [0.5, 0.6, 0.62]\n    color: [1.0, 0.94, 0.86]\n    intensity: 8.0\n  ambient:\n    sky: [0.25, 0.33, 0.5]\n    sky_gain: 1.0\n    ground: [0.03, 0.02, 0.016]\n    ground_gain: 1.0\n  audio:\n    master_gain: 1.0\n    doppler_factor: 1.0\n    reverb_preset: off\n    reverb_wet: 0.4\n    echo_wet: 0.0\n    echo:\n      delay: 0.09\n      feedback: 0.35\n      damping: 0.3\nnodes:\n{nodes}"
    )
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // ── Шаг 0: реестр (пишет недостающие .meta для glb/png) ──
    let reg = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));

    // ── Шаг 1: конверсия аним-источников (.gean/.gskel рядом с glb) ──
    let carrier = SceneData::from_ges_str(&anim_carrier_yaml(), &reg).expect("сцена-носитель");
    let _carrier_world = World::from_scene_in(&carrier, &reg);
    let gean_count = std::fs::read_dir(MESH_DIR)
        .expect("папка мешей")
        .filter(|e| {
            e.as_ref()
                .ok()
                .and_then(|e| e.file_name().into_string().ok())
                .map(|n| n.ends_with(".gean"))
                .unwrap_or(false)
        })
        .count();
    assert_eq!(
        gean_count, EXPECTED_CLIPS,
        "ожидалось {EXPECTED_CLIPS} .gean в {MESH_DIR}, найдено {gean_count}"
    );
    let gskel_count = std::fs::read_dir(MESH_DIR)
        .expect("папка мешей")
        .filter(|e| {
            e.as_ref()
                .ok()
                .and_then(|e| e.file_name().into_string().ok())
                .map(|n| n.ends_with(".gskel"))
                .unwrap_or(false)
        })
        .count();
    assert!(
        gskel_count >= 4,
        "ожидались .gskel аним-источников, найдено {gskel_count}"
    );
    log::info!("шаг 1 ок: {gean_count} клипов .gean, {gskel_count} скелетов .gskel");

    // ── Шаг 2: основной мир из сцены ──
    for part in PARTS {
        assert!(
            std::path::Path::new(MESH_DIR)
                .join(format!("{part}.glb"))
                .is_file(),
            "нет исходника части: {MESH_DIR}/{part}.glb"
        );
    }
    let yaml = std::fs::read_to_string(format!("{ASSETS_ROOT}/scenes/survarium_character.ges"))
        .expect("читать сцену survarium_character.ges");
    let scene = SceneData::from_ges_str(&yaml, &reg).expect("парсинг сцены");
    let mut world = World::from_scene_in(&scene, &reg);
    world.set_free_camera(Vec3::new(0.0, 1.25, 2.6), Vec3::new(0.0, 0.95, 0.0));
    // 3 персонажные части (ботинки/ноги/торс) — у каждой свой аниматор.
    assert_eq!(
        world.animators.len(),
        3,
        "скинованных частей с аниматором: {}",
        world.animators.len()
    );
    log::info!("шаг 2 ок: {} аниматоров на частях", world.animators.len());

    // ── Шаг 3: GPU-окружение ──
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("survarium_character_smoke device"),
        required_features: wgpu::Features::empty(),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("survarium_character target"),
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
        label: Some("survarium_character readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    // ── Шаг 4: два кадра на разном времени — idle движется, диф > порога ──
    let mut render_at = |world: &mut World, time_s: f32, dt: f32| -> Vec<u8> {
        world.time_s = time_s;
        world.update(dt);
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        // Скиннинг живой: палитра есть и ушла от тождественных матриц.
        fn is_identity(m: &glam::Mat4) -> bool {
            const ID: [f32; 16] = [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ];
            m.to_cols_array()
                .iter()
                .zip(ID.iter())
                .all(|(a, b)| (*a - *b).abs() < 1e-4)
        }
        assert!(
            snapshot.skin_palette.len() >= 69
                && snapshot.skin_palette.iter().any(|m| !is_identity(m)),
            "палитра скиннинга не активна ({} матриц)",
            snapshot.skin_palette.len()
        );
        let commands = renderer.render(
            &device,
            &queue,
            &snapshot,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        );
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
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
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        let (tx, rx) = mpsc::channel();
        buf.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            tx.send(r).expect("приёмник жив");
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        rx.recv().expect("map callback").expect("map failed");
        let out = buf.slice(..).get_mapped_range().expect("map").to_vec();
        buf.unmap();
        out
    };

    // Прогрев аниматора (фейд автоплея) и два кадра idle.
    let _warm = render_at(&mut world, 0.0, 1.0 / 60.0);
    let frame_a = render_at(&mut world, 1.0, 1.0 / 60.0);
    let frame_b = render_at(&mut world, 2.5, 1.0 / 60.0);
    let diff_px = frame_a
        .chunks_exact(4)
        .zip(frame_b.chunks_exact(4))
        .filter(|(a, b)| {
            a.iter()
                .zip(b.iter())
                .take(3)
                .any(|(x, y)| x.abs_diff(*y) > 6)
        })
        .count();
    assert!(
        diff_px > 500,
        "idle-анимация должна двигать кадр: отличий {diff_px} пикселей"
    );
    log::info!("шаг 4 ок: анимация видна в кадре (отличий {diff_px} пикселей)");

    // ── Хвост: PNG в artifacts/ ──
    let mut flat = Vec::with_capacity(frame_b.len() / 4 * 3);
    for px in frame_b.chunks_exact(4) {
        flat.extend_from_slice(&[px[2], px[1], px[0]]);
    }
    let out_dir = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out_dir).expect("artifacts/");
    let path = out_dir.join("survarium_character.png");
    let file = std::fs::File::create(&path).expect("создать файл");
    let mut png_enc = png::Encoder::new(std::io::BufWriter::new(file), WIDTH, HEIGHT);
    png_enc.set_color(png::ColorType::Rgb);
    png_enc.set_depth(png::BitDepth::Eight);
    png_enc
        .write_header()
        .expect("png header")
        .write_image_data(&flat)
        .expect("png данные");
    log::info!("saved {}", path.display());

    // ── Шаг 5: предыдущая палитра скиннинга в velocity (SSR/TAA) ──
    // Камера и корни неподвижны. При dt=0 скелет стоит → velocity затухает;
    // после смены позы оно обязано появиться снова, а не остаться нулевым.
    fn velocity_pixels(frame: &[u8]) -> usize {
        frame
            .chunks_exact(4)
            .filter(|px| px[1].max(px[2]) > 8)
            .count()
    }
    world.debug_view = DebugView::Velocity;
    let stopped_at = world.time_s;
    let velocity_stopped = render_at(&mut world, stopped_at, 0.0);
    let moving_at = world.time_s;
    let velocity_moving = render_at(&mut world, moving_at, 0.25);
    let stopped_again_at = world.time_s;
    let _stop_transition = render_at(&mut world, stopped_again_at, 0.0);
    let velocity_stopped_again = render_at(&mut world, stopped_again_at, 0.0);
    let stopped_px = velocity_pixels(&velocity_stopped);
    let moving_px = velocity_pixels(&velocity_moving);
    let stopped_again_px = velocity_pixels(&velocity_stopped_again);
    assert!(
        moving_px > stopped_px + 100,
        "скелетное движение должно писать velocity: stopped={stopped_px}, moving={moving_px}"
    );
    assert!(
        stopped_again_px + 100 < moving_px,
        "velocity обязано затухать на остановившейся позе: stopped={stopped_again_px}, moving={moving_px}"
    );
    log::info!(
        "шаг 5 ок: скелетный velocity stopped={stopped_px}, moving={moving_px}, stopped_again={stopped_again_px}"
    );
    log::info!("survarium_character_smoke ок (клип {IDLE_CLIP})");
}
