//! Headless-смоук темпоральной стабильности SSR: глянцевый пол (roughness
//! 0.7) отражает яркий куб, камера стоит. Направление отражённого луча
//! джиттерится blue-noise внутри GGX-лобы (ssr.wgsl), усредняет TAA. Баг:
//! целочисленный сдвиг noise-тайла на (13,7) текселей за кадр двигал
//! весь шумовой паттерн когерентно в верхний левый угол — на статике
//! заметен «дождь» из несконвергированного TAA остатка. Фикс: золотая
//! фаза по кадрам (идиома shadow.wgsl) — паттерн эволюционирует на месте.
//!
//! Метрика: E1 — средняя |разница| люмы соседних кадров в пробе пола;
//! E64 — то же между кадрами, разнесёнными на 64 кадра. У старого
//! целочисленного скролла тайла на (13,7) текселей за кадр паттерн имел
//! точный период 64 кадра (64·(13,7) ≡ 0 mod 64): кадры f и f+64 — один и
//! тот же шум, E64 ≈ 0. Золотая фаза (фикс) периода не имеет — E64 ≈ E1.
//! Пасс: E64/E1 > 0.5 при живом отражении (проба ярче без SSR) и
//! измеримом шуме (E1 > 1e-4; с темпоральным накопителем SSR Этапа 3
//! плана «аналог HDRP» E1 стягивается к ~0.01 — маленький E1 это цель
//! накопителя, а не провал смока).
//!
//! Фаза 3 (хвост «динамика Э2», 2026-11-23): шлейф отражения на грубом
//! полу при движении камеры. Валидация TAA (глубина/нормаль/id) описывает
//! ПОВЕРХНОСТЬ (пол) — отражённый контент (куб) в истории не отслеживается:
//! вернувшись на стартовую позу после орбиты, принятая история содержит
//! устаревшее отражение, гасится только цветовым клампом 3×3 (∝ 10 кадров
//! при alpha 0.1). Орбита: 28 кадров × 1.5° вокруг цели LOOK, затем возврат
//! и измерение RMSE(блок 8×8, маска = проба) против P_ref на 1/4/16/64-м
//! кадре после остановки. Шумовой пол — RMSE двух сходящихся статических
//! кадров (P_ref vs P_settled). Критерий: trail_16 > noise*3 + 0.5 —
//! видимая структура-шлейф через 16 кадров после остановки. A/B:
//! SSR_TRAIL_ALPHA (0.3: шлейф ∝ 1/alpha ⇒ живёт в истории TAA, не в SSR —
//! накопителя у SSR нет), SSR_TRAIL_TAA_OFF=1 (контроль: шлейф невозможен).
//!
//! Фаза 4 (регрессия 2026-11-24): панорама камеры на месте — белый куб
//! и кромка горизонта сметаются по небу. Баг: накопитель смешивал ВЕСЬ
//! кадр (reflect = scene + отражение) без дисокклюзионной валидации —
//! шлейф на небе (там velocity = 0, speed rejection молчит). Фикс:
//! накапливается только дельта отражения (на небе ≡ 0). A/B одного пана
//! с накопителем вкл/выкл: небо обязано совпасть (max-блок 8×8 < 2).
//!
//! Прогон: `cargo run --bin ssr_temporal_smoke` из корня репо.
//! Код возврата 0 — SSR-шум не дрейфует, шлейф сходится и небо чистое,
//! 1 — дрейф/нет отражения/нет шума/стойкий шлейф/шлейф на небе.

use std::sync::mpsc;

use glam::{Mat3, Vec3};
use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::{GiMode, World};
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
/// Камера низко над полом — дно кадра смотрит на пол под скользящим
/// углом: fresnel ≈ 1, отражение яркое (при крутом взгляде было бы ~5%).
const EYE: [f32; 3] = [-4.5, 0.9, 4.2];
const LOOK: [f32; 3] = [0.0, 0.6, -0.5];
/// Проба (доля кадра): средняя полоса пола — по карте |on−off| там
/// отражательная дельта ~9–17 люм (нижняя полоса слабее, ~1–3).
const PROBE: (f32, f32, f32, f32) = (0.06, 0.52, 0.88, 0.22);
/// Период старого скролла тайла: 64·(13,7) ≡ 0 (mod 64) — кадры f и f+64
/// у багованной последовательности совпадают целиком.
const PERIOD: usize = 64;
/// Кадры прогрева TAA (история 0.9ⁿ: 80 кадров ≈ 2e-4 остатка).
const WARMUP: usize = 80;

const SCENE_YAML: &str = r#"
scene:
  version: 1
  name: 'Смоук: темпоральный SSR'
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
      albedo: [0.35, 0.35, 0.35]
      roughness: 0.85
      metalness: 0.0
- id: 2
  name: Куб
  kind: mesh
  transform:
    pos: [0.0, 0.8, 0.0]
    scale: [1.6, 1.6, 1.6]
  mesh:
    source:
      path: procedural:cube
    material:
      albedo: [0.95, 0.95, 0.95]
      roughness: 0.4
      metalness: 0.0
      checker: true
- id: 3
  name: Свет со стороны камеры
  kind: light
  transform:
    pos: [-2.0, 3.5, 2.5]
  light:
    color: [1.0, 0.95, 0.85]
    intensity: 30.0
    radius: 12.0
"#;

/// Only SSR is active; keeps every A/B path on the same lighting baseline.
/// The scene contains actual shaded geometry, not a synthetic reflection.
fn configure_ssr_only(world: &mut World) {
    world.sun.intensity = 0.0;
    world.shadows_enabled = false;
    world.gi_mode = GiMode::Off;
    world.gi_accum_enabled = false;
    world.fog_enabled = false;
    world.env_spec_enabled = false;
    world.ssr_roughness_threshold = 1.0;
    world.glass_enabled = false;
    world.bloom_enabled = false;
    world.dof_enabled = false;
    world.dlaa_enabled = false;
    world.flares_enabled = false;
    world.auto_exposure_enabled = false;
}

fn luma(bgra: &[u8], i: usize) -> f64 {
    0.2126 * bgra[i + 2] as f64 + 0.7152 * bgra[i + 1] as f64 + 0.0722 * bgra[i] as f64
}

fn probe_bounds() -> (usize, usize, usize, usize) {
    let (bx, by, w, h) = PROBE;
    let x0 = (bx * WIDTH as f32) as usize;
    let y0 = (by * HEIGHT as f32) as usize;
    let x1 = (x0 + (w * WIDTH as f32) as usize).min(WIDTH as usize);
    let y1 = (y0 + (h * HEIGHT as f32) as usize).min(HEIGHT as usize);
    (x0, y0, x1, y1)
}

/// Средняя люма пробы.
fn mean_luma(bgra: &[u8]) -> f64 {
    let (x0, y0, x1, y1) = probe_bounds();
    let mut sum = 0.0;
    let mut n = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            sum += luma(bgra, (y * WIDTH as usize + x) * 4);
            n += 1;
        }
    }
    sum / n.max(1) as f64
}

/// Средняя |разница| люмы кадров a/b в пробе (пиксель в пиксель).
fn mean_luma_diff(a: &[u8], b: &[u8]) -> f64 {
    let (x0, y0, x1, y1) = probe_bounds();
    let mut sum = 0.0;
    let mut n = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let la = luma(a, (y * WIDTH as usize + x) * 4);
            let lb = luma(b, (y * WIDTH as usize + x) * 4);
            sum += (la - lb).abs();
            n += 1;
        }
    }
    sum / n.max(1) as f64
}

/// Рендер `frames` кадров с readback трёх из них: `capture_at` — их индексы
/// (0-based, по возрастанию). Возврат — захваченные кадры в том же порядке.
fn render_captures(
    world: &mut World,
    frames: usize,
    capture_at: [usize; 3],
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target: &wgpu::Texture,
    target_view: &wgpu::TextureView,
    bufs: &[wgpu::Buffer; 3],
) -> [Vec<u8>; 3] {
    let mut captured = [Vec::new(), Vec::new(), Vec::new()];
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
        let slot = capture_at.iter().position(|&c| c == i);
        if slot.is_none() {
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
                buffer: &bufs[slot.unwrap()],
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
    for (slot, out) in captured.iter_mut().enumerate() {
        let (tx, rx) = mpsc::channel();
        bufs[slot]
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                tx.send(result).expect("приёмник жив");
            });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        rx.recv().expect("map callback").expect("map failed");
        *out = bufs[slot]
            .slice(..)
            .get_mapped_range()
            .expect("map failed")
            .to_vec();
        bufs[slot].unmap();
    }
    captured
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

/// Один кадр с readback (паттерн pt_trail_smoke::render_one).
fn render_one(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
    target: &wgpu::Texture,
    readback: &wgpu::Buffer,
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

/// N кадров без чтения (прогрев/пропуск).
fn skip_frames(
    world: &mut World,
    frames: usize,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
) {
    for _ in 0..frames {
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let commands = renderer.render(
            device,
            queue,
            &snapshot,
            target_view,
            (WIDTH, HEIGHT),
            false,
        );
        queue.submit([commands]);
    }
}

/// Маска-прямоугольник пробы (вся проба — там живёт отражение).
fn probe_mask() -> Vec<bool> {
    let (x0, y0, x1, y1) = probe_bounds();
    let mut m = vec![false; (WIDTH * HEIGHT) as usize];
    for y in y0..y1 {
        for x in x0..x1 {
            m[y * WIDTH as usize + x] = true;
        }
    }
    m
}

/// Структурный RMSE по блокам 8×8 внутри маски (паттерн pt_trail_smoke):
/// усреднение блоком вычитает 1-spp шум — остаётся структура (шлейф).
fn rmse_block8(mask: &[bool], a: &[u8], b: &[u8]) -> f64 {
    let w = WIDTH as usize;
    let (mut sum, mut n) = (0.0f64, 0usize);
    for by in 0..(HEIGHT as usize / 8) {
        for bx in 0..w / 8 {
            if !mask[(by * 8) * w + bx * 8] {
                continue;
            }
            let (mut ma, mut mb) = ([0.0f64; 3], [0.0f64; 3]);
            for dy in 0..8 {
                for dx in 0..8 {
                    let p = ((by * 8 + dy) * w + bx * 8 + dx) * 4;
                    for c in 0..3 {
                        ma[c] += a[p + c] as f64;
                        mb[c] += b[p + c] as f64;
                    }
                }
            }
            for c in 0..3 {
                let d = (ma[c] - mb[c]) / 64.0;
                sum += d * d;
            }
            n += 1;
        }
    }
    if n == 0 {
        0.0
    } else {
        (sum / (n as f64 * 3.0)).sqrt()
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
        label: Some("ssr temporal smoke"),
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
    let readback = |label: &'static str| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (WIDTH * HEIGHT * 4) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        })
    };
    let bufs = [
        readback("smoke readback 0"),
        readback("smoke readback 1"),
        readback("smoke readback 2"),
    ];

    let reg = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let scene = SceneData::from_ges_str(SCENE_YAML, &reg).expect("встроенная сцена");
    let mut world = World::from_scene_in(&scene, &reg);
    // Только SSR: весь прочий шум/накопления выключены, дифfs — чисто
    // отражательные. TAA обязан остаться вкл — он усредняет джиттер.
    configure_ssr_only(&mut world);
    // 0 — однокадровый 3×3-денойз без истории (A/B temporal vs single-frame).
    // До фазы 1: дрейф-метрики E1/E64 должны видеть выбранный режим.
    if std::env::var("GRAPHON_SSR_TEMPORAL").as_deref() == Ok("0") {
        world.ssr_temporal_enabled = false;
    }
    world.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));

    // Фаза 1: SSR вкл — прогрев истории TAA, захват кадров f, f+1, f+64
    // (период старого скролла тайла: у бага кадры ровно через 64 совпадают).
    let base = WARMUP;
    let [f0, f1, f64] = render_captures(
        &mut world,
        base + PERIOD + 1,
        [base - 1, base, base - 1 + PERIOD],
        &device,
        &queue,
        &mut renderer,
        &target,
        &target_view,
        &bufs,
    );

    // Фаза 2: SSR выкл — контроль «отражение живо»: проба темнеет без
    // отражения куба. Свой прогрев — история TAA иначе взвешена по фазе 1.
    world.ssr_enabled = false;
    let [_, last_off, _] = render_captures(
        &mut world,
        WARMUP + 2,
        [WARMUP, WARMUP + 1, WARMUP + 1],
        &device,
        &queue,
        &mut renderer,
        &target,
        &target_view,
        &bufs,
    );

    let out = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out).expect("artifacts/");
    write_png(&out.join("ssr_temporal_on_f0.png"), &f0);
    write_png(&out.join("ssr_temporal_on_f1.png"), &f1);
    write_png(&out.join("ssr_temporal_off.png"), &last_off);

    let e1 = mean_luma_diff(&f0, &f1);
    let e64 = mean_luma_diff(&f0, &f64);
    let luma_on = mean_luma(&f1);
    let luma_off = mean_luma(&last_off);
    let ratio = e64 / e1.max(1e-6);
    println!(
        "E1 {e1:.3}, E64 {e64:.3}, E64/E1 {ratio:.2} \
         (люма пробы: ssr {luma_on:.1} / без ssr {luma_off:.1})"
    );

    // SSR жив (отражение меняет пробу заметно в любую сторону), шум 1-spp
    // есть (иначе нечем мерить), периода 64 нет: золотая фаза паттерн не
    // повторяет. Сломанная последовательность давала E64 ≈ 0 — отношение
    // уходит к нулю. Порог шума — 1e-4 (не 0.05): темпоральный накопитель
    // SSR (план «аналог HDRP», Этап 3) СТЯГИВАЕТ E1 к ~0.01 — маленький
    // E1 здесь цель, а не провал; вырожденный «шум ровно 0» (сломанный
    // джиттер) ловит живость отражения плюс нижний порог.
    let drift_ok = (luma_on - luma_off).abs() > 5.0 && luma_on > 5.0 && e1 > 1e-4 && ratio > 0.5;
    println!(
        "{}",
        if drift_ok {
            "дрейфа нет: SSR-шум темпорально стабилен"
        } else {
            "СМОК ПРОВАЛЕН (фаза 1): дрейф SSR-шума, нет отражения или нет шума"
        }
    );

    // ── Фаза 3: шлейф отражения на грубом полу при движении камеры ──────
    // A/B-хуки: SSR_TRAIL_ALPHA — вес истории TAA (шлейф ∝ 1/alpha
    // подтверждает, что след живёт в TAA, не в SSR), SSR_TRAIL_TAA_OFF=1 —
    // контроль (без истории шлейф невозможен, остаётся 1-spp шум).
    if let Ok(v) = std::env::var("SSR_TRAIL_ALPHA") {
        if let Ok(alpha) = v.parse::<f32>() {
            world.taa_history_alpha = alpha;
        }
    }
    if std::env::var("SSR_TRAIL_TAA_OFF").as_deref() == Ok("1") {
        world.taa_enabled = false;
    }
    world.ssr_enabled = true;
    // Прогрев после фазы 2 (история TAA взвешена иначе) и позиционирование.
    world.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));
    skip_frames(
        &mut world,
        WARMUP,
        &device,
        &queue,
        &mut renderer,
        &target_view,
    );
    let one = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("trail readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let p_ref = render_one(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &one,
    );
    // Орбита: 28 кадров × 1.5° вокруг цели LOOK (радиус = |EYE−LOOK|,
    // высота сохранена) — отражение куба сметается по пробе пола.
    let look_at = Vec3::from(LOOK);
    let radius = (Vec3::from(EYE) - look_at).length();
    let height = EYE[1];
    let start = std::env::var("SSR_TRAIL_ORBIT_DEG")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(1.5);
    for i in 0..28 {
        let a = (i as f32 + 1.0) * start.to_radians();
        let eye = look_at + Vec3::new(radius * a.sin(), height - look_at.y, radius * a.cos());
        world.set_free_camera(eye, look_at);
        skip_frames(&mut world, 1, &device, &queue, &mut renderer, &target_view);
    }
    // Возврат на стартовую позу: валидация TAA по поверхности поля проходит,
    // история принимается — устаревшее отражение = шлейф, гаснет клампом.
    world.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));
    skip_frames(&mut world, 1, &device, &queue, &mut renderer, &target_view);
    let p1 = render_one(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &one,
    );
    skip_frames(&mut world, 3, &device, &queue, &mut renderer, &target_view);
    let p4 = render_one(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &one,
    );
    skip_frames(&mut world, 12, &device, &queue, &mut renderer, &target_view);
    let p16 = render_one(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &one,
    );
    skip_frames(&mut world, 48, &device, &queue, &mut renderer, &target_view);
    let p64 = render_one(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &one,
    );
    // Шумовой пол: два сходящихся статических кадра одной позы.
    skip_frames(
        &mut world,
        100,
        &device,
        &queue,
        &mut renderer,
        &target_view,
    );
    let p_settled = render_one(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &one,
    );

    let mask = probe_mask();
    let noise = rmse_block8(&mask, &p_ref, &p_settled);
    let t1 = rmse_block8(&mask, &p_ref, &p1);
    let t4 = rmse_block8(&mask, &p_ref, &p4);
    let t16 = rmse_block8(&mask, &p_ref, &p16);
    let t64 = rmse_block8(&mask, &p_ref, &p64);
    println!(
        "шлейф: noise {noise:.2} | trail@1 {t1:.2} | @4 {t4:.2} | @16 {t16:.2} | @64 {t64:.2}"
    );
    write_png(&out.join("ssr_trail_ref.png"), &p_ref);
    write_png(&out.join("ssr_trail_p1.png"), &p1);
    write_png(&out.join("ssr_trail_p16.png"), &p16);
    // Стойкий шлейф: структурный остаток заметно выше шумового пола
    // спустя 16 кадров после остановки (кламп 3×3 при alpha 0.1 должен
    // резать его за ~10 кадров).
    let trail_bad = t16 > noise * 3.0 + 0.5;
    println!(
        "{}",
        if trail_bad {
            "СМОК ПРОВАЛЕН (фаза 3): стойкий шлейф отражения на грубом полу"
        } else {
            "шлейф сходится: отражение на грубом полу после движения камеры стабильно"
        }
    );

    // ── Фаза 4: панорама камеры — небо без шлейфа накопителя ─────────
    // Регрессия 2026-11-24: накопитель смешивал ВЕСЬ кадр (reflect =
    // scene + отражение) без дисокклюзионной валидации — при панораме
    // белый куб и тёмная кромка горизонта оставляли шлейф на небе
    // (на небе velocity = 0 → speed rejection молчит, α = 0.1 держит
    // историю ~10 кадров). Фикс: накапливается только дельта отражения
    // (на небе ≡ 0). A/B: один и тот же пан с накопителем вкл/выкл —
    // небо обязано совпасть (расхождение = шлейф накопителя в небе).
    // Нельзя называть верхние 45% изображения небом: при повороте камеры
    // яркий куб пересекает эту область, и его законные SSR-изменения дают
    // ложноположительный результат. Маску строим из DebugView::Depth на
    // ТОЙ ЖЕ позе, где захвачены A/B-кадры, с отступом от границ геометрии.

    // Максимум по блокам 8×8: шлейф локален, средний rmse его размывает.
    let max_block_diff = |mask: &[bool], a: &[u8], b: &[u8]| {
        let w = WIDTH as usize;
        let mut worst = 0.0f64;
        for by in 0..(HEIGHT as usize / 8) {
            for bx in 0..w / 8 {
                // Ни один пиксель блока не должен принадлежать геометрии:
                // иначе SSR на ярком кубе принимается за шлейф в небе.
                let all_sky =
                    (0..8).all(|dy| (0..8).all(|dx| mask[(by * 8 + dy) * w + bx * 8 + dx]));
                if !all_sky {
                    continue;
                }
                let (mut sum, mut n) = (0.0f64, 0usize);
                for dy in 0..8 {
                    for dx in 0..8 {
                        let p = ((by * 8 + dy) * w + bx * 8 + dx) * 4;
                        sum += (luma(a, p) - luma(b, p)).abs();
                        n += 1;
                    }
                }
                worst = worst.max(sum / n as f64);
            }
        }
        worst
    };
    // Медленная панорама на месте (позиция неподвижна, взгляд крутится
    // вокруг Y): куб и горизонт сметаются по небу, capture на середине.
    let mut pan_run = |world: &mut World, temporal: bool, capture_step: usize| -> Vec<u8> {
        world.ssr_temporal_enabled = temporal;
        world.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));
        // Прогрев + сброс истории накопителя по смене тогла (copy-режим).
        skip_frames(world, 30, &device, &queue, &mut renderer, &target_view);
        let eye_v = Vec3::from(EYE);
        let base_dir = (Vec3::from(LOOK) - eye_v).normalize();
        let mut cap = Vec::new();
        for i in 0..36 {
            let a = (i + 1) as f32 * 1.0f32.to_radians();
            let dir = Mat3::from_rotation_y(a) * base_dir;
            world.set_free_camera(eye_v, eye_v + dir * 10.0);
            if i + 1 == capture_step {
                cap = render_one(
                    world,
                    &device,
                    &queue,
                    &mut renderer,
                    &target_view,
                    &target,
                    &one,
                );
            } else {
                skip_frames(world, 1, &device, &queue, &mut renderer, &target_view);
            }
        }
        cap
    };
    let pan_on = pan_run(&mut world, true, 18);
    let pan_off = pan_run(&mut world, false, 18);

    // Маска измеряется по реальной depth-поверхности после A/B-захвата,
    // поэтому диагностический кадр не влияет на сравниваемые истории.
    let eye_v = Vec3::from(EYE);
    let base_dir = (Vec3::from(LOOK) - eye_v).normalize();
    let capture_dir = Mat3::from_rotation_y(18.0_f32.to_radians()) * base_dir;
    world.set_free_camera(eye_v, eye_v + capture_dir * 10.0);
    world.debug_view = graphon_render::DebugView::Depth;
    let depth_debug = render_one(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &one,
    );
    world.debug_view = graphon_render::DebugView::Final;
    write_png(&out.join("ssr_sky_depth_capture.png"), &depth_debug);

    let width = WIDTH as usize;
    let height = HEIGHT as usize;
    // Depth debug: фон d=1 → чёрный; непрозрачная поверхность → >0.
    // Держим 8px отступ от силуэтов, чтобы TAA edge pixels не загрязняли
    // измерение настоящего неба при движении светлого куба.
    let is_background = |x: usize, y: usize| luma(&depth_debug, (y * width + x) * 4) <= 2.0;
    let mut sky_mask = vec![false; width * height];
    let x0 = (0.02 * WIDTH as f32) as usize + 8;
    let x1 = (0.98 * WIDTH as f32) as usize - 8;
    let y1 = (0.45 * HEIGHT as f32) as usize;
    for y in 16..y1.saturating_sub(8) {
        for x in x0..x1 {
            if is_background(x, y)
                && is_background(x - 8, y)
                && is_background(x + 8, y)
                && is_background(x, y - 8)
                && is_background(x, y + 8)
            {
                sky_mask[y * width + x] = true;
            }
        }
    }
    let sky_pixels = sky_mask.iter().filter(|pixel| **pixel).count();
    println!("панорама: реальных пикселей неба {sky_pixels}");
    assert!(
        sky_pixels > width * height / 100,
        "Depth debug did not produce a usable sky mask"
    );

    write_png(&out.join("ssr_sky_pan_on.png"), &pan_on);
    write_png(&out.join("ssr_sky_pan_off.png"), &pan_off);
    let sky_diff = max_block_diff(&sky_mask, &pan_on, &pan_off);
    println!("панорама: небо on/off max-блок {sky_diff:.2}");
    // Небо обязано совпасть: накопитель на небе пишет текущий кадр
    // (дельта ≡ 0), расхождение — только фаза джиттера TAA (< 1).
    // Шлейф (баг) — десятки люм в блоках по следу куба/горизонта.
    let sky_bad = sky_diff > 2.0;
    println!(
        "{}",
        if sky_bad {
            "СМОК ПРОВАЛЕН (фаза 4): шлейф накопителя SSR на небе при панораме"
        } else {
            "панорама: небо чистое — накопитель не тащит сцену"
        }
    );

    // ── Фаза 5: реальные четыре комбинации источника/приёмника SSR ─────
    // Пол — приёмник; освещённый куб — отражаемый источник. Меняем только
    // render_path, а не физические свойства/материалы/свет. Отключаем TAA
    // и temporal SSR, чтобы предыдущее содержимое истории не создавало
    // ложное отражение при последовательных сравнениях A/B.
    let mut matrix_deltas = [0.0_f64; 4];
    for (index, (receiver_forward, source_forward)) in
        [(false, false), (false, true), (true, false), (true, true)]
            .into_iter()
            .enumerate()
    {
        let mut variant = scene.clone();
        let receiver = variant
            .objects
            .iter_mut()
            .find(|obj| obj.name == "Пол")
            .expect("SSR receiver in test scene");
        receiver.material.forward = receiver_forward;
        let source = variant
            .objects
            .iter_mut()
            .find(|obj| obj.name == "Куб")
            .expect("SSR source in test scene");
        source.material.forward = source_forward;
        let mut trial = World::from_scene_in(&variant, &reg);
        configure_ssr_only(&mut trial);
        trial.taa_enabled = false;
        trial.ssr_temporal_enabled = false;
        trial.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));
        trial.ssr_enabled = true;
        skip_frames(&mut trial, 3, &device, &queue, &mut renderer, &target_view);
        let on = render_one(
            &mut trial,
            &device,
            &queue,
            &mut renderer,
            &target_view,
            &target,
            &one,
        );
        trial.ssr_enabled = false;
        skip_frames(&mut trial, 3, &device, &queue, &mut renderer, &target_view);
        let off = render_one(
            &mut trial,
            &device,
            &queue,
            &mut renderer,
            &target_view,
            &target,
            &one,
        );
        let luma_on = mean_luma(&on);
        let luma_off = mean_luma(&off);
        let delta = (luma_on - luma_off).abs();
        matrix_deltas[index] = delta;
        println!(
            "SSR_MATRIX receiver={} source={} luma_on={:.3} luma_off={:.3} delta={:.3}",
            if receiver_forward {
                "Forward"
            } else {
                "Deferred"
            },
            if source_forward {
                "Forward"
            } else {
                "Deferred"
            },
            luma_on,
            luma_off,
            delta,
        );
        write_png(
            &out.join(format!(
                "ssr_matrix_{}_{}_on.png",
                if receiver_forward {
                    "forward"
                } else {
                    "deferred"
                },
                if source_forward {
                    "forward"
                } else {
                    "deferred"
                },
            )),
            &on,
        );
        write_png(
            &out.join(format!(
                "ssr_matrix_{}_{}_off.png",
                if receiver_forward {
                    "forward"
                } else {
                    "deferred"
                },
                if source_forward {
                    "forward"
                } else {
                    "deferred"
                },
            )),
            &off,
        );
    }
    let baseline_delta = matrix_deltas[0];
    let matrix_ok = baseline_delta > 2.0
        && matrix_deltas.iter().all(|&delta| {
            delta > 2.0 && delta >= baseline_delta * 0.5 && delta <= baseline_delta * 2.0
        });
    println!("SSR_MATRIX {}", if matrix_ok { "OK" } else { "FAILED" });

    let ok = drift_ok && !trail_bad && !sky_bad && matrix_ok;
    println!(
        "{}",
        if ok {
            "СМОК OK"
        } else {
            "СМОК ПРОВАЛЕН"
        }
    );
    std::process::exit(if ok { 0 } else { 1 });
}
