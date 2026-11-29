//! Headless-смоук temporal-стабильности froxel-тумана: далёкий огонь в
//! плотном тумане, камера медленно стрейфит. Пятно свечения на тёмной
//! сцене — мишень. Без аккумуляции яркость пятна скачет, когда огонь
//! «перепрыгивает» между froxel-ячейками; temporal-история (субвоксельный
//! Halton-джиттер + EMA с репроекцией, см. fog_scatter.wgsl) поле усредняет.
//!
//! A/B в одном прогоне: серия B каждый кадр будит fog_scene_key мёртвым
//! параметром (heightmap_height: без лент и карты высот на рендер не
//! влияет, см. fog_scatter.wgsl) — вес нового кадра форсируется
//! в 1.0, аккумуляции нет. Метрика — средняя luma топ-64 ярких пикселей
//! кадра. Пасс-критерий — MAD соседних кадров серии A ≤ 35% от серии B:
//! именно высокочастотные скачки яркости от кадра к кадру лечит EMA.
//! Регулярный обход 64 фаз раньше создавал когерентную орбиту в EMA; после
//! перехода на integer-hash порядок её нет. У припаркованной камеры фаза
//! дополнительно заморожена (FOG_STATIC_EPS в fog_scatter.wgsl).
//!
//! Серия C — регрессия «трепета» статикой: камера стоит, MAD соседних
//! кадров должен обнулиться. Пасс-критерий — MAD серии C ≤ 20% от серии B.
//!
//! Прогон: `cargo run --bin fog_temporal_smoke` из корня репо.
//! Вертикальный A/B EMA×TAA: `FOG_TRAIL_DIAG=1 cargo run --bin fog_temporal_smoke`.
//! На test_terrain.ges: `FOG_TERRAIN_DIAG=1 cargo run --bin fog_temporal_smoke`.
//! Сохранённая закладка 1 test_terrain.ges: `FOG_TERRAIN_SAVED=1 cargo run --bin fog_temporal_smoke`.
//! Код возврата 0 — temporal стабилизирует пятно, 1 — нет.

use std::sync::mpsc;

use glam::{Mat3, Mat4, Vec3};
use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::editor_settings::{EditorSettings, SceneCameraPrefs};
use graphon_app::scene::SceneData;
use graphon_app::world::{GiMode, World};
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
/// Камера смотрит прямо на огонь на ~70 м (1.45 м/фроксель: свет радиусом
/// 1.2 м покрывает ~1 ячейку — зона артефакта дискретизации из репорта).
const EYE: [f32; 3] = [0.0, 3.0, 0.0];
const LOOK: [f32; 3] = [0.0, 2.0, -70.0];
/// Сдвиг камеры за кадр, м (≈3 м/с при 60 к/с — медленный стрейф).
const STRAFE_PER_FRAME: f32 = 0.05;
/// Кадры прогрева (EMA 0.06 сходится за ~33 кадра, цикл джиттера — 64).
const WARMUP: usize = 60;
/// Измерительные кадры (readback каждого).
const MEASURED: usize = 24;
/// Пиксели в метрике яркости: ядро пятна (среднее по площади глушит
/// пиковые скачки — смотрим именно на них).
const TOP_K: usize = 64;
/// Вертикальный pitch за кадр: заметный параллакс при активной temporal-фазе.
const PITCH_PER_FRAME_DEG: f32 = 0.15;
/// Быстрая орбита вокруг FogVolume: >1.5 м/кадр, старый speed-reset срабатывал.
const ORBIT_PER_FRAME_DEG: f32 = 10.0;

const SCENE_YAML: &str = r#"
scene:
  version: 1
  name: 'Смоук: temporal тумана'
settings:
  camera:
    orbit_radius: 70.0
    height: 3.0
    target: [0.0, 2.0, -70.0]
  sun:
    dir: [0.5, 0.9, 0.2]
    color: [1.0, 1.0, 1.0]
    intensity: 0.0
  ambient:
    sky: [0.05, 0.05, 0.06]
    sky_gain: 1.0
    ground: [0.04, 0.04, 0.045]
    ground_gain: 1.0
nodes:
- id: 1
  name: Пол
  kind: mesh
  transform:
    scale: [200.0, 1.0, 200.0]
  mesh:
    source:
      path: procedural:plane
    material:
      albedo: [0.2, 0.2, 0.21]
      roughness: 0.9
      metalness: 0.0
      checker: true
- id: 2
  name: Далёкий огонь
  kind: light
  transform:
    pos: [0.0, 2.0, -70.0]
  light:
    color: [1.0, 0.75, 0.45]
    intensity: 1400.0
    radius: 1.2
"#;

fn luma(bgra: &[u8], i: usize) -> f64 {
    0.2126 * bgra[i + 2] as f64 + 0.7152 * bgra[i + 1] as f64 + 0.0722 * bgra[i] as f64
}

/// Средняя luma топ-K ярких пикселей кадра (пятно на тёмном фоне).
fn top_mean_luma(bgra: &[u8]) -> f64 {
    let mut lumas: Vec<f64> = (0..bgra.len() / 4).map(|i| luma(bgra, i * 4)).collect();
    lumas.select_nth_unstable_by(TOP_K, |a, b| b.partial_cmp(a).unwrap());
    lumas[..TOP_K].iter().sum::<f64>() / TOP_K as f64
}

/// Центроид и разброс светового пятна в центральной верхней области.
/// Тёплый канал отделяет огонь от нейтрального пола и холодного ambient.
fn bright_centroid(bgra: &[u8], red_only: bool) -> (f64, f64, f64, f64) {
    const RADIUS_X: usize = 128;
    let mut lumas = Vec::new();
    for y in 0..HEIGHT as usize / 2 {
        for x in WIDTH as usize / 2 - RADIUS_X..WIDTH as usize / 2 + RADIUS_X {
            let i = y * WIDTH as usize + x;
            let p = i * 4;
            let weight = if red_only {
                let red = bgra[p + 2] as f64;
                (red - bgra[p + 1] as f64 * 1.5)
                    .min(red - bgra[p] as f64 * 1.5)
                    .max(0.0)
            } else {
                let warm = (bgra[p + 2] as f64 - bgra[p] as f64 - 12.0).max(0.0);
                let hot = (luma(bgra, p) - 100.0).max(0.0);
                warm * warm + hot * hot
            };
            lumas.push((weight, i));
        }
    }
    let mut sum = [0.0; 3];
    for &(w, i) in &lumas {
        sum[0] += (i % WIDTH as usize) as f64 * w;
        sum[1] += (i / WIDTH as usize) as f64 * w;
        sum[2] += w;
    }
    if sum[2] <= 0.0 {
        return (f64::NAN, f64::NAN, f64::NAN, f64::NAN);
    }
    let centroid = (sum[0] / sum[2], sum[1] / sum[2]);
    let mut var = [0.0; 2];
    for &(w, i) in &lumas {
        var[0] += ((i % WIDTH as usize) as f64 - centroid.0).powi(2) * w;
        var[1] += ((i / WIDTH as usize) as f64 - centroid.1).powi(2) * w;
    }
    (
        centroid.0,
        centroid.1,
        (var[0] / sum[2]).sqrt(),
        (var[1] / sum[2]).sqrt(),
    )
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

/// Один кадр: экстракт + рендер + readback. Возвращает BGRA.
fn render_frame(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target: &wgpu::Texture,
    target_view: &wgpu::TextureView,
    buf: &wgpu::Buffer,
    photo: bool,
) -> Vec<u8> {
    let (fov_deg, near, far) = world.view_params();
    let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, fov_deg, near, far);
    let commands = renderer.render(
        device,
        queue,
        &snapshot,
        target_view,
        (WIDTH, HEIGHT),
        photo,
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
    queue.submit([commands, encoder.finish()]);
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

/// Диагностика вертикального хвоста: `FOG_TRAIL_DIAG=1 cargo run --bin fog_temporal_smoke`.
/// Четыре комбинации изолируют froxel-EMA и image-level TAA друг от друга.
#[allow(clippy::too_many_arguments)]
fn run_vertical_diag(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target: &wgpu::Texture,
    target_view: &wgpu::TextureView,
    buf: &wgpu::Buffer,
    artifacts: &std::path::Path,
) {
    let base_dir = Vec3::from(LOOK) - Vec3::from(EYE);
    for (fog_on, taa_on) in [(false, false), (false, true), (true, false), (true, true)] {
        world.taa_enabled = taa_on;
        // Полная изоляция temporal-состояний между комбинациями.
        *renderer = Renderer::new(
            device,
            wgpu::TextureFormat::Bgra8UnormSrgb,
            (WIDTH, HEIGHT),
            1.0,
        );
        let mut spreads = Vec::with_capacity(MEASURED);
        let mut lumas = Vec::with_capacity(MEASURED);
        for i in 0..WARMUP + MEASURED {
            if !fog_on {
                world.fog.heightmap_height += 1e-5;
            }
            let angle = -(i as f32 * PITCH_PER_FRAME_DEG).to_radians();
            let dir = Mat3::from_rotation_x(angle) * base_dir;
            world.set_free_camera(Vec3::from(EYE), Vec3::from(EYE) + dir * 10.0);
            let frame = render_frame(
                world,
                device,
                queue,
                renderer,
                target,
                target_view,
                buf,
                false,
            );
            if i >= WARMUP {
                let m = i - WARMUP;
                let actual = bright_centroid(&frame, false);
                spreads.push((actual.2, actual.3));
                lumas.push(top_mean_luma(&frame));
                if m % 4 == 0 || m + 1 == MEASURED {
                    write_png(
                        &artifacts.join(format!(
                            "diag_fog_{}_taa_{}_{m:02}.png",
                            if fog_on { "on" } else { "off" },
                            if taa_on { "on" } else { "off" },
                        )),
                        &frame,
                    );
                }
            }
        }
        let valid: Vec<_> = spreads
            .iter()
            .filter(|s| s.0.is_finite() && s.1.is_finite())
            .collect();
        if valid.is_empty() {
            println!(
                "vertical fog={} taa={}: пятно не найдено, luma MAD {:.3}, valid 0/{}",
                if fog_on { "on" } else { "off" },
                if taa_on { "on" } else { "off" },
                lumas.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>()
                    / (lumas.len() - 1).max(1) as f64,
                spreads.len(),
            );
            continue;
        }
        let n = valid.len() as f64;
        let spread = valid.iter().fold([0.0; 2], |mut a, s| {
            a[0] += s.0;
            a[1] += s.1;
            a
        });
        let mad = lumas.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>()
            / (lumas.len() - 1).max(1) as f64;
        println!(
            "vertical fog={} taa={}: spread x/y {:.3}/{:.3} px, luma MAD {:.3}, valid {}/{}",
            if fog_on { "on" } else { "off" },
            if taa_on { "on" } else { "off" },
            spread[0] / n,
            spread[1] / n,
            mad,
            valid.len(),
            spreads.len(),
        );
    }
}

/// A/B на реальном «Туманный объём 1» из test_terrain.ges.
#[allow(clippy::too_many_arguments)]
fn run_terrain_diag(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target: &wgpu::Texture,
    target_view: &wgpu::TextureView,
    buf: &wgpu::Buffer,
    artifacts: &std::path::Path,
) {
    let reg = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let text = std::fs::read_to_string("assets/scenes/test_terrain.ges").expect("test_terrain.ges");
    let scene = SceneData::from_ges_str(&text, &reg).expect("test_terrain scene");
    let mut world = World::from_scene_in(&scene, &reg);
    world.view_camera = None;
    world.fog_enabled = true;
    world.flares_enabled = false;
    world.bloom_enabled = false;
    world.dof_enabled = false;
    world.auto_exposure_enabled = false;
    world.gi_mode = GiMode::Off;
    world.ssao.enabled = false;
    // Изолированная видимость: поднимаем объём над террейн только в памяти.
    let look = Vec3::new(0.0, 60.0, 10.0);
    for volume in &mut world.fog_volume_nodes {
        volume.local = Mat4::from_translation(look);
        volume.transform = volume.local;
        volume.tint = [0.05, 0.00005, 0.00005];
    }
    let eye = Vec3::new(0.0, 60.0, 0.0);
    let base_dir = look - eye;
    for (fog_on, taa_on) in [(false, false), (false, true), (true, false), (true, true)] {
        world.taa_enabled = taa_on;
        *renderer = Renderer::new(
            device,
            wgpu::TextureFormat::Bgra8UnormSrgb,
            (WIDTH, HEIGHT),
            1.0,
        );
        let mut spreads = Vec::with_capacity(MEASURED);
        let mut lumas = Vec::with_capacity(MEASURED);
        for i in 0..WARMUP + MEASURED {
            if !fog_on {
                world.fog.heightmap_height += 1e-5;
            }
            if std::env::var_os("FOG_TERRAIN_ORBIT").is_some() {
                let angle = (i as f32 * ORBIT_PER_FRAME_DEG).to_radians();
                let orbit_eye = look + Vec3::new(angle.sin() * 10.0, 0.0, angle.cos() * 10.0);
                world.set_free_camera(orbit_eye, look);
            } else {
                let angle = -(i as f32 * PITCH_PER_FRAME_DEG).to_radians();
                let dir = Mat3::from_rotation_x(angle) * base_dir;
                world.set_free_camera(eye, eye + dir * 10.0);
            }
            let frame = render_frame(
                &mut world,
                device,
                queue,
                renderer,
                target,
                target_view,
                buf,
                true,
            );
            if i >= WARMUP {
                let m = i - WARMUP;
                let actual = bright_centroid(&frame, true);
                spreads.push((actual.2, actual.3));
                lumas.push(top_mean_luma(&frame));
                if m % 4 == 0 || m + 1 == MEASURED {
                    write_png(
                        &artifacts.join(format!(
                            "terrain_fog_{}_taa_{}_{m:02}.png",
                            if fog_on { "on" } else { "off" },
                            if taa_on { "on" } else { "off" },
                        )),
                        &frame,
                    );
                }
            }
        }
        let valid: Vec<_> = spreads
            .iter()
            .filter(|s| s.0.is_finite() && s.1.is_finite())
            .collect();
        let mad = lumas.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>()
            / (lumas.len() - 1).max(1) as f64;
        if valid.is_empty() {
            println!("terrain fog={fog_on} taa={taa_on}: объём не найден, MAD {mad:.3}");
            continue;
        }
        let n = valid.len() as f64;
        let spread = valid.iter().fold([0.0; 2], |mut a, s| {
            a[0] += s.0;
            a[1] += s.1;
            a
        });
        println!(
            "terrain fog={} taa={}: spread x/y {:.3}/{:.3} px, luma MAD {:.3}, valid {}/{}",
            if fog_on { "on" } else { "off" },
            if taa_on { "on" } else { "off" },
            spread[0] / n,
            spread[1] / n,
            mad,
            valid.len(),
            spreads.len(),
        );
    }
}

/// Точный ракурс закладки 1 редактора: неподвижная камера и горизонтальный
/// стрейф со скоростью 6 м/с при 60 Гц. Настройки и исходная сцена только
/// читаются; FOG_SAVED_OUT задаёт отдельный каталог для A/B после исправления.
#[allow(clippy::too_many_arguments)]
fn run_saved_camera_diag(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target: &wgpu::Texture,
    target_view: &wgpu::TextureView,
    buf: &wgpu::Buffer,
    artifacts: &std::path::Path,
) {
    const SCENE_PATH: &str = "assets/scenes/test_terrain.ges";
    let settings = EditorSettings::load();
    let prefs: SceneCameraPrefs = settings
        .scene_bookmarks
        .get(SCENE_PATH)
        .and_then(|slots| slots[0])
        .or_else(|| settings.scene_cameras.get(SCENE_PATH).copied())
        .expect("закладка 1 или сохранённый ракурс test_terrain.ges");
    let reg = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let text = std::fs::read_to_string(SCENE_PATH).expect("test_terrain.ges");
    let scene = SceneData::from_ges_str(&text, &reg).expect("test_terrain scene");
    let mut world = World::from_scene_in(&scene, &reg);
    world.apply_editor_camera_prefs(&prefs);
    if !world.free_cam {
        // Орбитальная закладка тоже должна реально стрейфить: один раз
        // переводим её в эквивалентную свободную камеру, иначе shift_camera
        // штатно игнорирует движение и тест ложно показывает статику.
        world.enable_free_camera();
    }
    let prefs = world.editor_camera_prefs();
    world.apply_render_prefs(&settings.render);
    world.editor_cam_near = settings.editor_cam.near.max(0.001);
    world.editor_cam_far = settings.editor_cam.far.max(settings.editor_cam.near + 0.1);
    println!(
        "saved camera 1: pos {:?}, yaw {:.9}, pitch {:.9}, near/far {}/{}, TAA alpha {}",
        prefs.pos,
        prefs.yaw,
        prefs.pitch,
        world.editor_cam_near,
        world.editor_cam_far,
        world.taa_history_alpha
    );
    let root = std::env::var_os("FOG_SAVED_OUT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| artifacts.join("saved_camera"));

    if std::env::var_os("FOG_SAVED_REFERENCE").is_some() {
        let out_dir = root.join("reference");
        std::fs::create_dir_all(&out_dir).expect("saved-camera reference dir");
        for m in [0usize, 1, 2, 3, 4, 8, 12, 16, 20, 23] {
            *renderer = Renderer::new(
                device,
                wgpu::TextureFormat::Bgra8UnormSrgb,
                (WIDTH, HEIGHT),
                1.0,
            );
            let mut frame = Vec::new();
            for _ in 0..=WARMUP + m {
                world.apply_editor_camera_prefs(&prefs);
                world.shift_camera(0.0, 0.1 * (WARMUP + m) as f32);
                frame = render_frame(
                    &mut world,
                    device,
                    queue,
                    renderer,
                    target,
                    target_view,
                    buf,
                    true,
                );
            }
            write_png(&out_dir.join(format!("{m:02}.png")), &frame);
            println!(
                "saved reference: pose {m:02} (absolute strafe frame {})",
                WARMUP + m
            );
        }
        return;
    }

    for (label, fog_on, taa_on, strafe) in [
        ("parked", true, true, 0.0),
        ("strafe_taa_on", true, true, 0.1),
        ("strafe_taa_off", true, false, 0.1),
        ("strafe_fog_off", false, true, 0.1),
    ] {
        world.apply_render_prefs(&settings.render);
        world.fog_enabled = fog_on;
        world.taa_enabled = taa_on;
        *renderer = Renderer::new(
            device,
            wgpu::TextureFormat::Bgra8UnormSrgb,
            (WIDTH, HEIGHT),
            1.0,
        );
        let out_dir = root.join(label);
        std::fs::create_dir_all(&out_dir).expect("saved-camera artifacts dir");
        let mut previous: Option<Vec<u8>> = None;
        let mut diffs = Vec::with_capacity(MEASURED);
        for i in 0..WARMUP + MEASURED {
            world.apply_editor_camera_prefs(&prefs);
            if strafe > 0.0 {
                world.shift_camera(0.0, strafe * i as f32);
            }
            let frame = render_frame(
                &mut world,
                device,
                queue,
                renderer,
                target,
                target_view,
                buf,
                true,
            );
            if i >= WARMUP {
                let m = i - WARMUP;
                if let Some(prev) = previous.as_deref() {
                    let diff = (0..frame.len() / 4)
                        .map(|p| (luma(&frame, p * 4) - luma(prev, p * 4)).abs())
                        .sum::<f64>()
                        / (frame.len() / 4) as f64;
                    diffs.push(diff);
                }
                if m < 4 || m.is_multiple_of(4) || m + 1 == MEASURED {
                    write_png(&out_dir.join(format!("{m:02}.png")), &frame);
                }
                previous = Some(frame);
            }
        }
        let mean_diff = diffs.iter().sum::<f64>() / diffs.len().max(1) as f64;
        let settled = &diffs[diffs.len().min(8)..];
        let settled_diff = settled.iter().sum::<f64>() / settled.len().max(1) as f64;
        println!(
            "saved {label}: adjacent mean |Δluma| {mean_diff:.4}, settled {settled_diff:.4}, frames {}",
            diffs.len() + 1
        );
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
        label: Some("fog temporal smoke"),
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

    let reg = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let scene = SceneData::from_ges_str(SCENE_YAML, &reg).expect("встроенная сцена");
    let mut world = World::from_scene_in(&scene, &reg);
    // Изоляция тумана: ни солнца, ни GI/TAA/bloom — в кадре только ambient +
    // свечение огня (пятно) + фон тумана.
    world.shadows_enabled = false;
    world.taa_enabled = false;
    world.gi_mode = GiMode::Off;
    world.ssao.enabled = false;
    world.bloom_enabled = false;
    world.dof_enabled = false;
    world.auto_exposure_enabled = false;
    world.fog_enabled = true;
    world.fog.density = 0.02;
    world.fog.height_falloff = 0.02; // на y=2 м плотность почти не падает
    world.time_s = 0.0; // ветер 0 — шум статичен, кадры сравнимы

    let artifacts = std::path::Path::new("artifacts/fog_temporal");
    std::fs::create_dir_all(artifacts).expect("artifacts dir");

    if std::env::var_os("FOG_TERRAIN_SAVED").is_some() {
        run_saved_camera_diag(
            &device,
            &queue,
            &mut renderer,
            &target,
            &target_view,
            &buf,
            artifacts,
        );
        return;
    }

    if std::env::var_os("FOG_TERRAIN_DIAG").is_some() {
        run_terrain_diag(
            &device,
            &queue,
            &mut renderer,
            &target,
            &target_view,
            &buf,
            artifacts,
        );
        return;
    }

    if std::env::var_os("FOG_TRAIL_DIAG").is_some() {
        run_vertical_diag(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &target,
            &target_view,
            &buf,
            artifacts,
        );
        return;
    }

    // Серия измерений при непрерывном стрейфе. `bust_key` — режим «без
    // аккумуляции»: мёртвый параметр меняет fog_scene_key каждый кадр.
    let mut run_series = |world: &mut World, bust_key: bool| -> Vec<f64> {
        let mut values = Vec::with_capacity(MEASURED);
        for i in 0..WARMUP + MEASURED {
            if bust_key {
                world.fog.heightmap_height += 1e-5;
            }
            world.set_free_camera(
                Vec3::new(EYE[0] + STRAFE_PER_FRAME * i as f32, EYE[1], EYE[2]),
                Vec3::from(LOOK),
            );
            let frame = render_frame(
                world,
                &device,
                &queue,
                &mut renderer,
                &target,
                &target_view,
                &buf,
                false,
            );
            if i >= WARMUP {
                values.push(top_mean_luma(&frame));
                if i == WARMUP || i == WARMUP + MEASURED - 1 {
                    write_png(
                        &artifacts.join(format!(
                            "{}_{}.png",
                            if bust_key { "b" } else { "a" },
                            i - WARMUP
                        )),
                        &frame,
                    );
                }
            }
        }
        values
    };

    let a = run_series(&mut world, false);
    // Вернуть мёртвый параметр обратно — следующая серия стартует со своего
    // сброса ключа в любом случае (значение уже другое).
    let b = run_series(&mut world, true);

    // Серия C — припаркованная камера: скорость 0 → фаза джиттера и сиды
    // интерлива заморожены, EMA сходится к неподвижной точке. Скачок с
    // позиции стрейфа (~4 м) перекрыт прогревом (EMA сходится за ~33 кадра).
    world.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));
    let mut parked = Vec::with_capacity(MEASURED);
    for i in 0..WARMUP + MEASURED {
        let frame = render_frame(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &target,
            &target_view,
            &buf,
            false,
        );
        if i >= WARMUP {
            parked.push(top_mean_luma(&frame));
        }
    }

    let stats = |v: &[f64]| -> (f64, f64, f64) {
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        let var = v.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / v.len() as f64;
        // MAD соседних кадров: высокочастотная составляющая — именно её
        // глушит EMA (низкочастотный дрейф серии ей не по силам).
        let mad =
            v.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>() / (v.len() - 1).max(1) as f64;
        (mean, var.sqrt(), mad)
    };
    let (mean_a, std_a, mad_a) = stats(&a);
    let (mean_b, std_b, mad_b) = stats(&b);
    let (mean_c, std_c, mad_c) = stats(&parked);
    let cv_a = std_a / mean_a;
    let cv_b = std_b / mean_b.max(1e-9);
    println!("temporal on : mean {mean_a:.2} std {std_a:.3} cv {cv_a:.4} mad {mad_a:.3}");
    println!("temporal off: mean {mean_b:.2} std {std_b:.3} cv {cv_b:.4} mad {mad_b:.3}");
    println!("temporal parked: mean {mean_c:.2} std {std_c:.3} mad {mad_c:.3}");

    // Смысл: обе серии должны видеть одно и то же пятно; при выключенной
    // аккумуляции межкадровое мерцание пятна сильнее ≥3×.
    assert!(
        mean_a > 30.0 && mean_b > 30.0,
        "пятно не найдено (mean {mean_a:.1}/{mean_b:.1}) — сцена смоука устарела?"
    );
    let mad_ratio = mad_a / mad_b.max(1e-9);
    println!("mad ratio on/off: {mad_ratio:.3} (pass ≤ 0.35)");
    if mad_ratio > 0.35 {
        eprintln!("FAIL: temporal-аккумуляция не стабилизирует пятно");
        std::process::exit(1);
    }
    // Статика: замороженная фаза — трепета быть не должно. Тот же масштаб
    // мерцания, что у серии B без аккумуляции, означает, что заморозка
    // не сработала (или EMA не сходится к точке).
    let parked_ratio = mad_c / mad_b.max(1e-9);
    println!("mad ratio parked/off: {parked_ratio:.3} (pass ≤ 0.20)");
    if parked_ratio > 0.20 {
        eprintln!("FAIL: трепет тумана при неподвижной камере (модуляция не заморожена)");
        std::process::exit(1);
    }
    println!("OK: temporal-аккумуляция стабилизирует пятно свечения");
}
