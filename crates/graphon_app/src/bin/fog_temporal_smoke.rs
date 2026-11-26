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
//! (Строгий критерий по std не используем: с 64-фазным джиттером и окном
//! EMA ~16 кадров остаётся низкочастотная модуляция ~1 Гц — норма для
//! volumetric fog, см. UE; std её тоже видит. У припаркованной камеры
//! модуляции быть не должно вовсе — фаза джиттера заморожена, см.
//! FOG_STATIC_EPS в fog_scatter.wgsl.)
//!
//! Серия C — регрессия «трепета» статикой: камера стоит, MAD соседних
//! кадров должен обнулиться (EMA сходится к точке; до заморозки фазы
//! цикл из 64 фаз давал видимую модуляцию ~1 Гц — усиление EMA на частоте
//! цикла ≈ 0.53). Пасс-критерий — MAD серии C ≤ 20% от серии B.
//!
//! Прогон: `cargo run --bin fog_temporal_smoke` из корня репо.
//! Код возврата 0 — temporal стабилизирует пятно, 1 — нет.

use std::sync::mpsc;

use glam::Vec3;
use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::{GiMode, World};
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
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
