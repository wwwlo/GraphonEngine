//! Headless-смоук hashed alpha testing: комбинация «deferred + hashed»
//! (ранее UI её запрещал, а mesh.wgsl резал только жёстким порогом).
//! Стейдж: assets/test_opasity/tree.blend обычным объектом, материал
//! листвы с alpha_hashed на отложенном пути.
//!
//! Проверки:
//! (а) статичная камера — мировой хэш детерминирован, TAA сходится:
//!     межкадровая дельта ~0 (нет мерцания);
//! (б) покрытие hashed близко к покрытию cutoff (средняя альфа сохраняется,
//!     крона не «взрывается» и не аннигилируется);
//! (в) hashed-кадр отличается и от cutoff, и от «срез выключен» — обе
//!     ветки среза реально работают;
//! (г) крона отбрасывает заметную тень (ShadowVis — силуэт тени существует).
//!
//! Прогон: `cargo run -p graphon_app --bin hashed_alpha_smoke` из корня репо
//! (CWD важен: текстуры и .blend резолвятся относительно него).

use std::path::Path;

use graphon_app::gltf::{mesh_materials, resolve_asset_path};
use graphon_app::scene::{new_scene_id, SceneData, SceneMaterial, SceneObject};
use graphon_app::world::World;
use graphon_render::Renderer;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;

/// Статичная поза камеры: крона 14-метрового дерева заполняет кадр.
fn pose(world: &mut World) {
    world.set_free_camera(glam::vec3(13.0, 9.0, 17.0), glam::vec3(0.0, 6.0, 0.0));
}

fn render_rgba(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    view: &wgpu::TextureView,
    target: &wgpu::Texture,
) -> Vec<u8> {
    let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    snapshot_rgba(&snapshot, device, queue, renderer, view, target)
}

/// Рендер готового снапшота + readback (BGRA→RGBA).
fn snapshot_rgba(
    snapshot: &graphon_render::snapshot::RenderSnapshot,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    view: &wgpu::TextureView,
    target: &wgpu::Texture,
) -> Vec<u8> {
    let commands = renderer.render(device, queue, snapshot, view, (WIDTH, HEIGHT), false);
    queue.submit([commands]);
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("hashed_alpha readback"),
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
    let (tx, rx) = std::sync::mpsc::channel();
    readback.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        tx.send(r).expect("приёмник жив");
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("map");
    let mapped = readback.slice(..).get_mapped_range().expect("range");
    let mut out = vec![0u8; (WIDTH * HEIGHT * 4) as usize];
    for (dst, src) in out.chunks_exact_mut(4).zip(mapped.chunks_exact(4)) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = src[3];
    }
    out
}

fn read_camera_target(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &Renderer,
    label: &str,
    format: wgpu::TextureFormat,
    bytes_per_pixel: u32,
) -> Vec<u8> {
    let (texture, actual_format, (width, height)) = renderer
        .readback_source(label)
        .expect("camera target source");
    assert_eq!(actual_format, format);
    assert_eq!((width, height), (WIDTH, HEIGHT));
    let row = (width * bytes_per_pixel).div_ceil(256) * 256;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("camera coverage readback"),
        size: u64::from(row) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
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
    let (tx, rx) = std::sync::mpsc::channel();
    readback.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        tx.send(r).expect("coverage receiver");
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("coverage poll");
    rx.recv().expect("map callback").expect("coverage map");
    let mapped = readback
        .slice(..)
        .get_mapped_range()
        .expect("coverage data");
    mapped
        .chunks_exact(row as usize)
        .flat_map(|line| line[..(width * bytes_per_pixel) as usize].iter().copied())
        .collect()
}

fn read_hashed_coverage(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &Renderer,
) -> Vec<bool> {
    read_camera_target(
        device,
        queue,
        renderer,
        "material mask",
        wgpu::TextureFormat::R32Uint,
        4,
    )
    .chunks_exact(4)
    .map(|pixel| u32::from_le_bytes(pixel.try_into().unwrap()) & 0x4000_0000 != 0)
    .collect()
}

fn half_value(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = i32::from((bits >> 10) & 31);
    let frac = f32::from(bits & 1023) / 1024.0;
    sign * if exp == 0 {
        frac * 2.0f32.powi(-14)
    } else {
        (1.0 + frac) * 2.0f32.powi(exp - 15)
    }
}

fn strict_camera_smoke(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    view: &wgpu::TextureView,
    snapshot: &mut graphon_render::snapshot::RenderSnapshot,
) {
    let hdr = wgpu::TextureFormat::Rgba16Float;
    snapshot.shadows.dithering.spatial = false;
    let mut previous = Vec::new();
    let mut paired_holes = 0usize;
    for frame in 0..5 {
        snapshot.reset_history = frame == 0 || frame == 4;
        let parity = renderer.frame_index() & 1;
        queue.submit([renderer.render(device, queue, snapshot, view, (WIDTH, HEIGHT), false)]);
        let read = |label, format, bytes| {
            read_camera_target(device, queue, renderer, label, format, bytes)
        };
        let cur = read("fogged", hdr, 8);
        let raw = read("dither raw history", hdr, 8);
        assert_eq!(cur, raw, "history must be the current raw input");
        let out = read(if parity == 0 { "taa b" } else { "taa a" }, hdr, 8);
        let diag = read("dither diagnostics", hdr, 8);
        let front = read("dither foreground mask", wgpu::TextureFormat::R32Uint, 4);
        let mut holes = 0usize;
        let mut pairs = 0usize;
        for (i, mask) in front.chunks_exact(4).enumerate() {
            let mask = u32::from_le_bytes(mask.try_into().unwrap());
            let hole = mask & 0x4000_0000 != 0 && mask & 1 == 0;
            holes += usize::from(hole);
            let d = &diag[i * 8..i * 8 + 8];
            let paired = u16::from_le_bytes(d[2..4].try_into().unwrap()) == 0x3c00;
            if snapshot.reset_history {
                assert!(!paired);
            }
            if paired {
                pairs += 1;
                paired_holes += usize::from(hole);
                for channel in 0..3 {
                    let lane = i * 8 + channel * 2;
                    let value = |data: &[u8]| {
                        half_value(u16::from_le_bytes(data[lane..lane + 2].try_into().unwrap()))
                    };
                    let expected = 0.5 * (value(&cur) + value(&previous));
                    assert!((value(&out) - expected).abs() <= 0.002 * expected.abs().max(1.0));
                }
            }
        }
        assert!(
            holes > 100,
            "foreground guides must retain discarded fragments"
        );
        if !snapshot.reset_history {
            assert!(
                pairs > 100,
                "strict camera history must accept static samples"
            );
        }
        println!("Strict camera frame {frame}: {holes} foreground holes, {pairs} raw pairs");
        previous = cur;
    }
    assert!(
        paired_holes > 100,
        "strict camera must resolve discarded foreground"
    );
    println!("Strict camera: {paired_holes} paired foreground holes; raw copy, reset and two-frame mean OK");
    snapshot.shadows.dithering.spatial = true;
    snapshot.shadows.dithering.atrous_iterations = 2;
    snapshot.shadows.dithering.adaptive_tiles = true;
    snapshot.reset_history = true;
    let mut changed = 0usize;
    for frame in 0..3 {
        let parity = renderer.frame_index() & 1;
        if std::env::var("GRAPHON_DITHER_ASYNC").as_deref() == Ok("1") {
            let compute = device.compute_queue().expect("physical compute queue");
            let commands = renderer.render_batched_split_async(
                device,
                queue,
                snapshot,
                view,
                (WIDTH, HEIGHT),
                false,
                Some(&compute),
            );
            assert!(commands
                .segments
                .iter()
                .any(|segment| segment.label == "compute_dither"));
            let submissions = commands
                .submit(queue, Some(&compute))
                .expect("native dither submit");
            assert!(submissions.native && submissions.compute.is_some());
        } else {
            queue.submit([renderer.render(device, queue, snapshot, view, (WIDTH, HEIGHT), false)]);
        }
        let read = |label| read_camera_target(device, queue, renderer, label, hdr, 8);
        assert_eq!(read("fogged"), read("dither raw history"));
        let input = read("dither resolved HDR");
        let filtered = read(if parity == 0 { "taa b" } else { "taa a" });
        let stats = read("dither variance stats");
        let coverage = read("dither coverage filtered");
        let seed = read("dither coverage resolved");
        let diagnostics = read("dither diagnostics");
        let mut squared_error = [0.0f64; 3];
        let mut valid = 0u32;
        let fingerprint = |bytes: &[u8]| {
            bytes.iter().fold(0xcbf29ce484222325u64, |hash, byte| {
                (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
            })
        };
        println!(
            "DITHER_AB frame={frame} hdr={:016x} coverage={:016x}",
            fingerprint(&filtered),
            fingerprint(&coverage)
        );
        for (index, pixel) in coverage.chunks_exact(8).enumerate() {
            let lane = |i: usize| {
                half_value(u16::from_le_bytes(
                    pixel[i * 2..i * 2 + 2].try_into().unwrap(),
                ))
            };
            assert!((0.0..=1.0).contains(&lane(0)));
            assert!((0.0..=0.25).contains(&lane(2)));
            assert!((0.0..=2.0).contains(&lane(3)));
            if lane(3) > 0.0 {
                let read_lane = |bytes: &[u8], channel: usize| {
                    let offset = index * 8 + channel * 2;
                    f64::from(half_value(u16::from_le_bytes(
                        bytes[offset..offset + 2].try_into().unwrap(),
                    )))
                };
                // Analytic coverage from the five-bit guide, not an HDR reference.
                let reference = read_lane(&diagnostics, 3);
                let samples = [f64::from(lane(1)), read_lane(&seed, 0), f64::from(lane(0))];
                for (error, sample) in squared_error.iter_mut().zip(samples) {
                    *error += (sample - reference).powi(2);
                }
                valid += 1;
            }
        }
        assert!(valid > 100, "coverage metric requires a hashed foreground");
        let rmse = squared_error.map(|sum| (sum / f64::from(valid)).sqrt());
        println!(
            "DITHER_COVERAGE_QUALITY frame={frame} pixels={valid} raw_rmse={:.6} pair_rmse={:.6} filtered_rmse={:.6}",
            rmse[0], rmse[1], rmse[2]
        );
        for (i, stat) in stats.chunks_exact(8).enumerate() {
            let variance = half_value(u16::from_le_bytes(stat[..2].try_into().unwrap()));
            assert!(variance.is_finite() && variance >= 0.0);
            let start = i * 8;
            let differs = input[start..start + 6] != filtered[start..start + 6];
            if stat[6..8] == [0, 0] {
                assert!(!differs, "opaque or invalid guide modified");
            }
            changed += usize::from(differs);
        }
        snapshot.reset_history = false;
    }
    assert!(
        changed > 100,
        "spatial filter never changed coverage pixels"
    );
    println!(
        "Dither spatial: {changed} filtered pixels; raw history and non-coverage isolation OK"
    );
}

fn save_png(path: &Path, rgba: &[u8]) {
    use png::Encoder;
    let file = std::fs::File::create(path).expect("png create");
    let mut enc = Encoder::new(file, WIDTH, HEIGHT);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("png header");
    writer.write_image_data(rgba).expect("png data");
}

/// Средняя абсолютная разница по каналам RGB, шкала 0..255.
fn frame_diff(a: &[u8], b: &[u8]) -> f32 {
    let sum: u64 = a
        .chunks_exact(4)
        .zip(b.chunks_exact(4))
        .map(|(x, y)| {
            (x[0] as i32 - y[0] as i32).unsigned_abs() as u64
                + (x[1] as i32 - y[1] as i32).unsigned_abs() as u64
                + (x[2] as i32 - y[2] as i32).unsigned_abs() as u64
        })
        .sum();
    sum as f32 / (WIDTH * HEIGHT) as f32 / 3.0
}

/// Число пикселей, заметно отличающихся между кадрами (область среза).
fn diff_pixels(a: &[u8], b: &[u8]) -> usize {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .filter(|(x, y)| {
            (x[0] as i32 - y[0] as i32).unsigned_abs()
                + (x[1] as i32 - y[1] as i32).unsigned_abs()
                + (x[2] as i32 - y[2] as i32).unsigned_abs()
                > 72
        })
        .count()
}

/// Полоса силуэта: пиксели, которых hashed-кадр лишился относительно
/// «срез выключен» (тот же порог, что у diff_pixels, но с координатами).
fn band_mask(a: &[u8], b: &[u8]) -> Vec<bool> {
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .map(|(x, y)| {
            (x[0] as i32 - y[0] as i32).unsigned_abs()
                + (x[1] as i32 - y[1] as i32).unsigned_abs()
                + (x[2] as i32 - y[2] as i32).unsigned_abs()
                > 72
        })
        .collect()
}

/// Дилатация маски на 1 пиксель (8-связная) — полоса → окрестность полосы.
fn dilate1(mask: &[bool]) -> Vec<bool> {
    let w = WIDTH as usize;
    let h = HEIGHT as usize;
    let mut out = mask.to_vec();
    for y in 0..h as i64 {
        for x in 0..w as i64 {
            if !mask[y as usize * w + x as usize] {
                continue;
            }
            for (dx, dy) in [
                (-1, -1),
                (0, -1),
                (1, -1),
                (-1, 0),
                (1, 0),
                (-1, 1),
                (0, 1),
                (1, 1),
            ] {
                let (nx, ny) = (x + dx, y + dy);
                if nx >= 0 && nx < w as i64 && ny >= 0 && ny < h as i64 {
                    out[ny as usize * w + nx as usize] = true;
                }
            }
        }
    }
    out
}

fn luma_at(rgba: &[u8], i: usize) -> i32 {
    (rgba[4 * i] as i32 * 299 + rgba[4 * i + 1] as i32 * 587 + rgba[4 * i + 2] as i32 * 114) / 1000
}

/// «Жёсткие ступеньки» в окрестности полосы: соседние пары (право/низ) с
/// Δluma > 64, где хотя бы один пиксель в полосе. DLAA должен их срезать.
fn hard_steps(rgba: &[u8], band: &[bool]) -> usize {
    let w = WIDTH as usize;
    let h = HEIGHT as usize;
    let mut n = 0;
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if x + 1 < w {
                let j = i + 1;
                if (band[i] || band[j]) && (luma_at(rgba, i) - luma_at(rgba, j)).abs() > 64 {
                    n += 1;
                }
            }
            if y + 1 < h {
                let j = i + w;
                if (band[i] || band[j]) && (luma_at(rgba, i) - luma_at(rgba, j)).abs() > 64 {
                    n += 1;
                }
            }
        }
    }
    n
}

/// Средняя абсолютная разница (0..255, на канал) ВНЕ полосы — контроль,
/// что DLAA не размывает интерьер кроны.
fn mean_diff_outside(a: &[u8], b: &[u8], band: &[bool]) -> f32 {
    let mut sum = 0u64;
    let mut n = 0u64;
    for ((x, y), m) in a.chunks_exact(4).zip(b.chunks_exact(4)).zip(band) {
        if *m {
            continue;
        }
        sum += (x[0] as i32 - y[0] as i32).unsigned_abs() as u64
            + (x[1] as i32 - y[1] as i32).unsigned_abs() as u64
            + (x[2] as i32 - y[2] as i32).unsigned_abs() as u64;
        n += 1;
    }
    sum as f32 / n.max(1) as f32 / 3.0
}

/// Моторная серия с латеральным сдвигом камеры (step м/кадр — доля пикселя
/// на дистанции до кроны): TAA должен усреднять скользящий по экрану
/// хэш-паттерн. Возвращает (худшая средняя дельта кадр-к-кадру, суммарное
/// число крупных флипов между соседними кадрами). Флипы — рабочая метрика:
/// рассеянный дизер хэша живёт по ВСЕЙ кроне (alpha 0.5–0.8 срезает 20–50%
/// ячеек), и бленд 0.1 гасит флип ниже порога (0.1·Δ ≈ 20 < 72), тогда как
/// без TAA флип = полный Δ (100–200). Силуэтная полоса историю накапливает
/// только при релаксированной валидации (бит 30 mask, taa.wgsl) — до фикса
/// on≈off именно там. Первые 2 кадра — прогрев истории; серия заканчивается
/// с камерой в eye0 + step·11 (нужно сериям «затухания после остановки»).
fn motion_series(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    view: &wgpu::TextureView,
    target: &wgpu::Texture,
    eye0: glam::Vec3,
    look: glam::Vec3,
    step: f32,
) -> (f32, u64) {
    let mut prev: Option<Vec<u8>> = None;
    let mut worst = 0.0f32;
    let mut flips = 0u64;
    for i in 0..12 {
        world.set_free_camera(eye0 + glam::vec3(step * i as f32, 0.0, 0.0), look);
        world.update(1.0 / 60.0);
        let rgba = render_rgba(world, device, queue, renderer, view, target);
        if i >= 2 {
            if let Some(p) = &prev {
                worst = worst.max(frame_diff(p, &rgba));
                flips += diff_pixels(p, &rgba) as u64;
            }
        }
        prev = Some(rgba);
    }
    (worst, flips)
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let dir = std::path::Path::new("artifacts/hashed_alpha");
    std::fs::create_dir_all(dir).expect("artifacts/hashed_alpha");

    // ── Шаг 1: дерево с альфа-вырезом (реальный .blend → ensure_glb). ──
    let blend = resolve_asset_path("assets/test_opasity/tree.blend");
    let glb = graphon_app::blend::ensure_glb(&blend).expect("конверсия tree.blend");
    let mats = mesh_materials(&glb, "tree");
    assert!(
        !mats.is_empty(),
        "tree.blend: меши с материалами не найдены"
    );
    for m in &mats {
        log::info!(
            "меш «{}»: albedo={:?} rough={:.2} cutoff={:.2} tex={:?}",
            m.mesh,
            m.albedo,
            m.roughness,
            m.alpha_cutoff,
            m.texture.as_ref().map(|(k, _)| k)
        );
    }
    // Листва — отдельная ПОВЕРХНОСТЬ меша (bark на всех верхнеуровневых
    // полях). Ищем поверхность с текстурой листвы; порог в источнике может
    // быть не задан (Opaque) — фикстура выставляет сама, hashed vs cutoff
    // сравниваем при ОДНОМ пороге.
    let src = &mats[0];
    for (si, s) in src.surfaces.iter().enumerate() {
        log::info!(
            "поверхность #{si} «{}»: cutoff={:.2} tex={:?}",
            s.name,
            s.alpha_cutoff,
            s.texture.as_ref().map(|(k, _)| k)
        );
    }
    let leaf = src
        .surfaces
        .iter()
        .position(|s| {
            s.texture
                .as_ref()
                .map(|(k, _)| k.to_lowercase())
                .is_some_and(|k| k.contains("leaves") || k.contains("leaf"))
        })
        .expect("поверхность листвы (текстура leaves)");
    let leaf_mat = &src.surfaces[leaf];
    assert!(leaf_mat.texture.is_some(), "листва с текстурой");
    let cutoff = if leaf_mat.alpha_cutoff > 0.0 {
        leaf_mat.alpha_cutoff
    } else {
        0.5
    };
    let mesh_ref = format!("file:assets/test_opasity/tree.blend#{}", src.mesh);
    let mesh_ref = mesh_ref
        .strip_suffix("_LOD0")
        .unwrap_or(&mesh_ref)
        .to_string();
    log::info!("сажаем «{mesh_ref}», листва = поверхность #{leaf} (порог {cutoff})");

    // ── Шаг 2: сцена — ОДНО дерево, deferred + hashed (ранее невозможно). ──
    // Объекты демо (плоскость-земля — приёмник тени) сохраняем; убираем
    // только декали/частицы/инстансы-группы.
    let mut scene = SceneData::demo();
    scene.name = "hashed_alpha".into();
    scene.decals.clear();
    scene.particles.clear();
    scene.instances.clear();
    scene.objects.push(SceneObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        id: new_scene_id(),
        name: "дерево".into(),
        mesh: mesh_ref,
        pos: [0.0, 0.0, 0.0],
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        scale: [1.0; 3],
        material: SceneMaterial {
            albedo: src.surfaces[0].albedo,
            roughness: src.surfaces[0].roughness,
            texture: src.surfaces[0].texture.as_ref().map(|(k, _)| k.clone()),
            ..Default::default()
        },
        transparent: false,
        physics: None,
        ragdoll: false,
        behavior_graph: Vec::new(),
        script_params: Default::default(),
        enabled: true,
        cast_shadows: true,
        lod_override: None,
        refl_probes: String::new(),
        refl_probe_anchor: None,
        animation: None,
        animation_nla: None,
        animation_machine: None,
        skeleton: None,
        parent: None,
        tags: Vec::new(),
        // Оверрайд листвы: deferred + hashed (ранеше невозможная комбинация).
        surfaces: vec![graphon_app::scene::SceneSurface {
            index: leaf as u32,
            name: leaf_mat.name.clone(),
            material: SceneMaterial {
                albedo: leaf_mat.albedo,
                roughness: leaf_mat.roughness,
                alpha_cutoff: cutoff,
                forward: false,
                alpha_hashed: true,
                texture: leaf_mat.texture.as_ref().map(|(k, _)| k.clone()),
                texture_mr: leaf_mat.texture_mr.as_ref().map(|(k, _)| k.clone()),
                ..Default::default()
            },
            params: Default::default(),
        }],
        layer: 0,

        canvas: None,
    });

    // ── Шаг 3: реальный пайплайн загрузки — флаги доезжают до мира. ──
    let mut world = World::from_scene(&scene);
    let idx = world
        .instances
        .iter()
        .position(|o| o.name == "дерево")
        .expect("дерево в мире");
    {
        let m = &world.instances[idx]
            .instance
            .surface_mats
            .get(&(leaf as u32))
            .expect("оверрайд листвы в мире")
            .material;
        assert_eq!(m.alpha_cutoff, cutoff, "порог фикстуры");
        assert!(!m.forward, "отложенный путь");
        assert!(
            m.alpha_hashed,
            "hashed-флаг пережил from_scene (to_material)"
        );
        assert_ne!(m.texture, 0, "текстура листвы подтянулась");
    }

    // Мутация режима листвы между сериями (world → extract читает снимок).
    fn set_leaf(world: &mut World, idx: usize, leaf: usize, hashed: bool, cut: f32, forward: bool) {
        let sm = world.instances[idx]
            .instance
            .surface_mats
            .get_mut(&(leaf as u32))
            .expect("оверрайд листвы");
        sm.material.alpha_hashed = hashed;
        sm.material.alpha_cutoff = cut;
        sm.material.forward = forward;
        world.touch();
    }

    // ── Шаг 4: рендер-харнесс. ──
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let benchmark = std::env::var("GRAPHON_DITHER_PERF").as_deref() == Ok("1");
    let features = if benchmark {
        assert!(adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY));
        wgpu::Features::TIMESTAMP_QUERY
    } else {
        wgpu::Features::empty()
    };
    let native = std::env::var("GRAPHON_DITHER_ASYNC").as_deref() == Ok("1");
    let descriptor = wgpu::DeviceDescriptor {
        label: Some("hashed_alpha device"),
        required_features: features,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    };
    let (device, queue) = if native {
        assert!(
            adapter.async_compute_supported(),
            "dedicated Vulkan compute family required"
        );
        pollster::block_on(adapter.request_device_async_compute(&descriptor))
    } else {
        pollster::block_on(adapter.request_device(&descriptor))
    }
    .expect("нет устройства");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    if benchmark {
        if native {
            assert!(
                graphon_gfx::native_compute_timestamps(&device),
                "native GPU timestamps unavailable"
            );
        }
        graphon_render::gpu_timer::set_gpu_timing(true);
        world.shadows.dithering.complementary_alpha = true;
        world.shadows.dithering.camera_two_frame = true;
        world.shadows.dithering.full_coverage = true;
        world.shadows.dithering.alternate_phases = true;
        world.taa_enabled = false;
        world.dlaa_enabled = false;
        pose(&mut world);
        set_leaf(&mut world, idx, leaf, true, cutoff, false);
        let info = adapter.get_info();
        println!("DITHER_GPU {} {:?}", info.name, info.backend);
        let size = std::env::var("GRAPHON_DITHER_SIZE")
            .ok()
            .map(|value| {
                let (w, h) = value.split_once('x').expect("WIDTHxHEIGHT");
                (
                    w.parse::<u32>().expect("width"),
                    h.parse::<u32>().expect("height"),
                )
            })
            .unwrap_or((WIDTH, HEIGHT));
        assert!(size.0 > 0 && size.1 > 0);
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("dither benchmark target"),
            size: wgpu::Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let mut renderer = Renderer::new(&device, format, size, 1.0);
        let mut snapshot = world.extract(size.0 as f32 / size.1 as f32, FOV_DEG, NEAR, FAR);
        snapshot.render_scale = 1.0;
        snapshot.shadows.dithering.temporal = true;
        snapshot.shadows.dithering.max_history = 2;
        snapshot.shadows.dithering.spatial = true;
        snapshot.shadows.dithering.adaptive_tiles = true;
        let fast = std::env::var("GRAPHON_DITHER_FAST_PERF").as_deref() == Ok("1");
        if fast {
            assert!(!native, "stable resolve runs on graphics");
            snapshot.shadows.dithering.full_coverage = false;
        }
        let mode = if fast {
            "stable"
        } else if native && std::env::var("GRAPHON_DITHER_NATIVE_SPARSE").as_deref() == Ok("1") {
            "native_sparse"
        } else if native {
            "native"
        } else if std::env::var("GRAPHON_DITHER_DENSE_REFERENCE").as_deref() == Ok("1") {
            "dense"
        } else {
            "sparse"
        };
        for iterations in [1, 3, 5] {
            snapshot.shadows.dithering.atrous_iterations = iterations;
            let mut sums = std::collections::BTreeMap::<String, f64>::new();
            let mut wall = 0.0;
            let mut samples = 0;
            for frame in 0..24 {
                snapshot.reset_history = frame == 0;
                let start = std::time::Instant::now();
                if native {
                    let compute = device.compute_queue().expect("physical compute queue");
                    let commands = renderer.render_batched_split_async(
                        &device,
                        &queue,
                        &snapshot,
                        &view,
                        size,
                        false,
                        Some(&compute),
                    );
                    assert!(commands
                        .segments
                        .iter()
                        .any(|segment| segment.label == "compute_dither"));
                    let submissions = commands
                        .submit(&queue, Some(&compute))
                        .expect("native dithering submit");
                    assert!(submissions.native && submissions.compute.is_some());
                } else {
                    queue.submit([renderer.render(&device, &queue, &snapshot, &view, size, false)]);
                }
                renderer.service_gpu_timer(&device);
                device
                    .poll(wgpu::PollType::wait_indefinitely())
                    .expect("GPU completion");
                renderer.service_gpu_timer(&device);
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                let report = renderer.take_frame_report().expect("frame report");
                if frame < 8 {
                    continue;
                }
                let mut resolved = false;
                let mut native_hdr = false;
                let mut native_coverage = false;
                for stage in &report.stages {
                    for (label, ms) in stage.sub_passes.iter().zip(&stage.pass_gpu_ms) {
                        if label.starts_with("dither ")
                            || label == "strict two-frame camera resolve"
                        {
                            resolved |= label == "strict two-frame camera resolve" && *ms > 0.0;
                            native_hdr |= label == "dither native HDR atrous" && *ms > 0.0;
                            native_coverage |=
                                label == "dither native coverage atrous" && *ms > 0.0;
                            *sums.entry(label.clone()).or_default() += f64::from(*ms);
                        }
                    }
                }
                assert!(resolved, "missing resolve GPU timestamp");
                assert!(
                    !native || (native_hdr && native_coverage),
                    "missing physical compute timestamps"
                );
                samples += 1;
                wall += elapsed;
            }
            println!("DITHER_PERF mode={mode} size={}x{} iterations={iterations} samples={samples} timed_ms={:.4} wall_ms={:.4}",size.0,size.1,sums.values().sum::<f64>() / f64::from(samples),wall / f64::from(samples));
            for (label, total) in sums {
                println!("DITHER_PASS {label}: {:.4} ms", total / f64::from(samples));
            }
            if size == (WIDTH, HEIGHT) {
                let label = if renderer.frame_index() & 1 == 0 {
                    "taa a"
                } else {
                    "taa b"
                };
                let fingerprint = |label| {
                    read_camera_target(
                        &device,
                        &queue,
                        &renderer,
                        label,
                        wgpu::TextureFormat::Rgba16Float,
                        8,
                    )
                    .iter()
                    .fold(0xcbf29ce484222325u64, |hash, byte| {
                        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
                    })
                };
                println!(
                    "DITHER_NATIVE_AB iterations={iterations} hdr={:016x} coverage={:016x}",
                    fingerprint(label),
                    fingerprint("dither coverage filtered")
                );
            }
        }
        return;
    }
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("hashed_alpha target"),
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

    if std::env::var("GRAPHON_STRICT_GRAPH_SMOKE").as_deref() == Ok("1") {
        use graphon_render::shader_graph::{
            SgEdge, SgKind, SgNode, SgNodeKind, ShaderGraph, SG_PARAMS_PAGE_FLOATS,
        };
        world.shadows.dithering.complementary_alpha = true;
        world.shadows.dithering.camera_two_frame = true;
        world.shadows.dithering.full_coverage = true;
        world.shadows.dithering.alternate_phases = true;
        world.taa_enabled = true;
        world.dlaa_enabled = false;
        pose(&mut world);
        set_leaf(&mut world, idx, leaf, true, cutoff, false);
        let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        snapshot.render_scale = 1.0;
        snapshot.gi_enabled = true;
        snapshot.gi_accum_enabled = true;
        snapshot.indirect_enabled = false;
        snapshot.ssr_enabled = true;
        snapshot.ssr_temporal_enabled = true;
        snapshot.fog_enabled = true;
        snapshot.fog.density = 0.02;
        snapshot.shadows.dithering.temporal = true;
        snapshot.shadows.dithering.max_history = 2;
        snapshot.shadows.dithering.spatial = true;
        snapshot.shadows.dithering.atrous_iterations = 2;
        let mut graph = ShaderGraph::new_surface("coverage smoke");
        graph.kind = SgKind::Post;
        graph.nodes[0].kind = SgNodeKind::PostOutput;
        graph
            .nodes
            .push(SgNode::new(2, [0.0, 0.0], SgNodeKind::DitherCoverage));
        graph.nodes.push(SgNode::new(
            3,
            [0.0, 0.0],
            SgNodeKind::Swizzle { mask: "xyz".into() },
        ));
        graph.edges.extend([
            SgEdge {
                from_node: 2,
                from_port: 0,
                to_node: 3,
                to_port: 0,
            },
            SgEdge {
                from_node: 3,
                from_port: 0,
                to_node: 1,
                to_port: 0,
            },
        ]);
        snapshot
            .post_graphs
            .push(graphon_render::snapshot::SgFrameGraph {
                uid: 900001,
                graph,
                params_key: 0,
                params_page: [0.0; SG_PARAMS_PAGE_FLOATS],
                params_storage_rows: None,
                statics: Default::default(),
                identity_hash: 900001,
                code: None,
            });
        let hdr = wgpu::TextureFormat::Rgba16Float;
        for frame in 0..5 {
            snapshot.reset_history = frame == 0;
            snapshot.shadows.dithering.camera_two_frame = frame != 3;
            snapshot.shadows.dithering.max_history = if frame == 4 { 1 } else { 2 };
            let parity = renderer.frame_index() & 1;
            queue.submit([renderer.render(
                &device,
                &queue,
                &snapshot,
                &view,
                (WIDTH, HEIGHT),
                false,
            )]);
            let read = |label| read_camera_target(&device, &queue, &renderer, label, hdr, 8);
            let out = read(if parity == 0 { "taa b" } else { "taa a" });
            if frame == 3 {
                assert!(
                    out.chunks_exact(8).all(|p| p[..6] == [0, 60, 0, 60, 0, 0]),
                    "disabled coverage fallback"
                );
                continue;
            }
            assert_eq!(read("fogged"), read("dither raw history"));
            let coverage = read("dither coverage filtered");
            let mut valid = 0;
            let mut paired = 0;
            for (p, q) in coverage.chunks_exact(8).zip(out.chunks_exact(8)) {
                let count = half_value(u16::from_le_bytes(p[6..8].try_into().unwrap()));
                assert!(count <= if frame == 0 || frame == 4 { 1.0 } else { 2.0 });
                if count > 0.0 {
                    assert_eq!(
                        p[..6],
                        q[..6],
                        "Post graph must sample reconstructed coverage"
                    );
                    valid += 1;
                    paired += usize::from(count > 1.0);
                } else {
                    assert_eq!(q[..6], [0, 60, 0, 60, 0, 0]);
                }
            }
            assert!(valid > 100);
            if frame == 1 || frame == 2 {
                assert!(paired > 100);
            }
            println!("Strict graph frame {frame}: {valid} valid, {paired} paired, raw history and Post coverage OK");
        }
        return;
    }

    if std::env::var("GRAPHON_SIGNAL_ATROUS_SMOKE").as_deref() == Ok("1") {
        world.shadows.dithering.complementary_alpha = true;
        world.shadows.dithering.camera_two_frame = true;
        world.shadows.dithering.full_coverage = true;
        world.shadows.dithering.alternate_phases = true;
        world.taa_enabled = false;
        world.dlaa_enabled = false;
        pose(&mut world);
        set_leaf(&mut world, idx, leaf, true, cutoff, false);
        let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        snapshot.render_scale = 1.0;
        snapshot.gi_enabled = true;
        snapshot.gi_accum_enabled = true;
        snapshot.indirect_enabled = false;
        snapshot.ssr_enabled = true;
        snapshot.fog_enabled = true;
        snapshot.fog.density = 0.02;
        snapshot.ssao.enabled = true;
        snapshot.directional_gi.spatial = true;
        snapshot.shadows.dithering.spatial = true;
        snapshot.shadows.dithering.adaptive_tiles = true;
        let hdr = wgpu::TextureFormat::Rgba16Float;
        for directional in [false, true] {
            snapshot.directional_gi_enabled = directional;
            renderer.set_directional_sh_enabled(directional);
            for iterations in [1, 3, 5] {
                snapshot.shadows.dithering.atrous_iterations = iterations;
                snapshot.reset_history = true;
                queue.submit([renderer.render(
                    &device,
                    &queue,
                    &snapshot,
                    &view,
                    (WIDTH, HEIGHT),
                    false,
                )]);
                let report = renderer.take_frame_report().expect("frame report");
                let passes: Vec<_> = report
                    .stages
                    .iter()
                    .flat_map(|stage| stage.sub_passes.iter().map(String::as_str))
                    .collect();
                for label in [
                    "GTAO variance-guided atrous",
                    "SSR delta variance-guided atrous",
                    "froxel variance-guided atrous",
                    if directional {
                        "SH GI variance-guided atrous"
                    } else {
                        "RGB GI variance-guided atrous"
                    },
                ] {
                    assert!(passes.contains(&label), "missing pass {label}");
                }
                let coverage = read_camera_target(
                    &device,
                    &queue,
                    &renderer,
                    "dither coverage filtered",
                    hdr,
                    8,
                );
                let mut valid = 0;
                for pixel in coverage.chunks_exact(8) {
                    let lane = |i: usize| {
                        half_value(u16::from_le_bytes(
                            pixel[i * 2..i * 2 + 2].try_into().unwrap(),
                        ))
                    };
                    let value = lane(0);
                    let variance = lane(2);
                    assert!(value.is_finite() && (0.0..=1.0).contains(&value));
                    assert!(variance.is_finite() && (0.0..=0.25).contains(&variance));
                    valid += usize::from(lane(3) > 0.0);
                }
                assert!(valid > 100);
                assert_eq!(
                    read_camera_target(&device, &queue, &renderer, "fogged", hdr, 8),
                    read_camera_target(&device, &queue, &renderer, "dither raw history", hdr, 8)
                );
                println!("Universal atrous directional={directional} iterations={iterations}: {valid} coverage pixels, all adapters executed");
            }
        }
        return;
    }

    if std::env::var("GRAPHON_DITHER_CAMERA_SMOKE").as_deref() == Ok("1") {
        world.shadows.dithering.complementary_alpha = true;
        world.shadows.dithering.camera_two_frame = true;
        world.shadows.dithering.full_coverage = true;
        world.shadows.dithering.alternate_phases = true;
        world.taa_enabled = false;
        world.dlaa_enabled = false;
        pose(&mut world);
        for forward in [false, true] {
            set_leaf(&mut world, idx, leaf, true, cutoff, forward);
            let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
            snapshot.render_scale = 1.0;
            strict_camera_smoke(&device, &queue, &mut renderer, &view, &mut snapshot);
        }
        return;
    }

    if std::env::var("GRAPHON_DITHER_STABLE_SMOKE").as_deref() == Ok("1") {
        world.shadows.dithering.complementary_alpha = true;
        world.shadows.dithering.camera_two_frame = true;
        world.taa_enabled = false;
        world.dlaa_enabled = false;
        pose(&mut world);
        for forward in [false, true] {
            set_leaf(&mut world, idx, leaf, true, cutoff, forward);
            let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
            snapshot.render_scale = 1.0;
            let mut previous_mask = None;
            let mut previous_raw: Option<Vec<u8>> = None;
            for frame in 0..4 {
                snapshot.reset_history = frame == 0;
                let parity = renderer.frame_index() & 1;
                queue.submit([renderer.render(
                    &device,
                    &queue,
                    &snapshot,
                    &view,
                    (WIDTH, HEIGHT),
                    false,
                )]);
                let mask = read_hashed_coverage(&device, &queue, &renderer);
                assert!(mask.iter().filter(|&&v| v).count() > 100);
                if let Some(old) = &previous_mask {
                    assert_eq!(&mask, old, "stable strict alpha mask flickers");
                }
                previous_mask = Some(mask);
                let read = |label| {
                    read_camera_target(
                        &device,
                        &queue,
                        &renderer,
                        label,
                        wgpu::TextureFormat::Rgba16Float,
                        8,
                    )
                };
                let raw = read("fogged");
                assert_eq!(raw, read("dither raw history"));
                let output = read(if parity == 0 { "taa b" } else { "taa a" });
                let diag = read("dither diagnostics");
                let mut paired = 0;
                for (i, d) in diag.chunks_exact(8).enumerate() {
                    if u16::from_le_bytes(d[2..4].try_into().unwrap()) != 0x3c00 {
                        continue;
                    }
                    paired += 1;
                    let old = previous_raw.as_ref().expect("previous raw");
                    for channel in 0..3 {
                        let offset = i * 8 + channel * 2;
                        let lane = |bytes: &[u8]| {
                            half_value(u16::from_le_bytes(
                                bytes[offset..offset + 2].try_into().unwrap(),
                            ))
                        };
                        let expected = 0.5 * (lane(&raw) + lane(old));
                        assert!(
                            (lane(&output) - expected).abs() <= 0.002 * expected.abs().max(1.0)
                        );
                    }
                }
                if frame == 0 {
                    assert_eq!(paired, 0);
                } else {
                    assert!(paired > 100);
                }
                previous_raw = Some(raw);
                println!(
                    "Stable strict forward={forward} frame={frame} pairs={paired} zero phase flips"
                );
            }
        }
        return;
    }

    if std::env::var("GRAPHON_COMPLEMENTARY_ALPHA_SMOKE").as_deref() == Ok("1") {
        world.shadows.dithering.complementary_alpha = true;
        world.shadows.dithering.camera_two_frame = true;
        world.shadows.dithering.full_coverage = true;
        world.shadows.dithering.alternate_phases = true;
        world.taa_enabled = false;
        world.dlaa_enabled = false;
        pose(&mut world);
        for forward in [false, true] {
            set_leaf(&mut world, idx, leaf, true, cutoff, forward);
            let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
            snapshot.render_scale = 1.0;
            snapshot.reset_history = true;
            snapshot.z_prepass_enabled = true;
            let mut masks = Vec::new();
            for frame in 0..6 {
                if frame == 4 {
                    snapshot.z_prepass_enabled = false;
                }
                queue.submit([renderer.render(
                    &device,
                    &queue,
                    &snapshot,
                    &view,
                    (WIDTH, HEIGHT),
                    false,
                )]);
                masks.push(read_hashed_coverage(&device, &queue, &renderer));
            }
            assert_eq!(masks[0], masks[2], "phase A repeats");
            assert_eq!(masks[1], masks[3], "phase B repeats");
            assert_eq!(masks[0], masks[4], "phase A prepass parity");
            assert_eq!(masks[1], masks[5], "phase B prepass parity");
            let changed = masks[0]
                .iter()
                .zip(&masks[1])
                .filter(|(a, b)| a != b)
                .count();
            let covered_a = masks[0].iter().filter(|&&v| v).count();
            let covered_b = masks[1].iter().filter(|&&v| v).count();
            assert!(changed > 100 && covered_a > 100 && covered_b > 100);
            println!(
                "Complementary alpha forward={forward}: {changed} phase flips, {covered_a}/{covered_b} covered; repeat/prepass parity OK"
            );
            for (strict, temporal, history) in [(false, true, 2), (true, false, 2), (true, true, 1)]
            {
                snapshot.shadows.dithering.camera_two_frame = strict;
                snapshot.shadows.dithering.temporal = temporal;
                snapshot.shadows.dithering.max_history = history;
                snapshot.z_prepass_enabled = true;
                let mut stable = Vec::new();
                for frame in 0..4 {
                    if frame == 2 {
                        snapshot.z_prepass_enabled = false;
                    }
                    queue.submit([renderer.render(
                        &device,
                        &queue,
                        &snapshot,
                        &view,
                        (WIDTH, HEIGHT),
                        false,
                    )]);
                    stable.push(read_hashed_coverage(&device, &queue, &renderer));
                }
                assert!(stable[0].iter().filter(|&&v| v).count() > 100);
                assert!(stable.iter().all(|mask| mask == &stable[0]),
                    "static coverage flickers: forward={forward} strict={strict} temporal={temporal} history={history}");
                println!("Static blue noise forward={forward} strict={strict} temporal={temporal} history={history}: zero phase flips");
            }
        }
        return;
    }

    // (а) серия с неподвижной камерой: прогрев TAA (холодная история не
    // мерцание сцены — пропускаем первые кадры), затем межкадровая дельта.
    // Связка «hashed + TAA + DLAA»: серии (а)–(г) изолируют hashed+TAA
    // (DLAA выкл — иначе его пост-размытие краёв подмешается в метрики
    // покрытия), DLAA включается только в своей A/B-серии (з).
    world.taa_enabled = true;
    world.dlaa_enabled = false;
    pose(&mut world);
    let mut prev: Option<Vec<u8>> = None;
    let mut flicker_worst = 0.0f32;
    let mut hashed_frame: Option<Vec<u8>> = None;
    for i in 0..14 {
        world.update(1.0 / 60.0);
        let rgba = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        if i >= 6 {
            if let Some(p) = &prev {
                flicker_worst = flicker_worst.max(frame_diff(p, &rgba));
            }
        }
        prev = Some(rgba.clone());
        if i == 13 {
            save_png(&dir.join("hashed.png"), &rgba);
            hashed_frame = Some(rgba);
        }
    }
    let hashed_frame = hashed_frame.expect("hashed-кадр снят");
    log::info!("(а) статика: худшая межкадровая дельта {flicker_worst:.3}/255");

    // (б) та же поза, жёсткий порог: сравнение покрытия.
    set_leaf(&mut world, idx, leaf, false, cutoff, false);
    pose(&mut world);
    let mut cutoff_frame: Option<Vec<u8>> = None;
    for i in 0..8 {
        world.update(1.0 / 60.0);
        let rgba = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        if i == 7 {
            save_png(&dir.join("cutoff.png"), &rgba);
            cutoff_frame = Some(rgba);
        }
    }
    let cutoff_frame = cutoff_frame.expect("cutoff-кадр снят");

    // (в) срез выключен совсем: контроль, что срез активен.
    set_leaf(&mut world, idx, leaf, false, 0.0, false);
    pose(&mut world);
    let mut noclip_frame: Option<Vec<u8>> = None;
    for i in 0..8 {
        world.update(1.0 / 60.0);
        let rgba = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        if i == 7 {
            save_png(&dir.join("noclip.png"), &rgba);
            noclip_frame = Some(rgba);
        }
    }
    let noclip_frame = noclip_frame.expect("noclip-кадр снят");

    // (д) ДИСТАНЦИОННАЯ серия — главный аргумент scaled-варианта: мип
    // усредняет альфу листвы до доли покрытия; жёсткий порог 0.5 выше неё
    // аннигилирует крону целиком, hashed сохраняет долю покрытия. Ракурс —
    // ~55 м (~4+ mip по текстуре листвы).
    world.set_free_camera(glam::vec3(32.0, 12.0, 42.0), glam::vec3(0.0, 6.0, 0.0));
    let mut far_cutoff_frame: Option<Vec<u8>> = None;
    set_leaf(&mut world, idx, leaf, false, cutoff, false);
    for i in 0..8 {
        world.update(1.0 / 60.0);
        let rgba = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        if i == 7 {
            save_png(&dir.join("far_cutoff.png"), &rgba);
            far_cutoff_frame = Some(rgba);
        }
    }
    let mut far_hashed_frame: Option<Vec<u8>> = None;
    set_leaf(&mut world, idx, leaf, true, cutoff, false);
    for i in 0..8 {
        world.update(1.0 / 60.0);
        let rgba = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        if i == 7 {
            save_png(&dir.join("far_hashed.png"), &rgba);
            far_hashed_frame = Some(rgba);
        }
    }
    let mut far_noclip_frame: Option<Vec<u8>> = None;
    set_leaf(&mut world, idx, leaf, false, 0.0, false);
    for i in 0..8 {
        world.update(1.0 / 60.0);
        let rgba = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        if i == 7 {
            far_noclip_frame = Some(rgba);
        }
    }
    let far_cutoff_frame = far_cutoff_frame.expect("far cutoff-кадр снят");
    let far_hashed_frame = far_hashed_frame.expect("far hashed-кадр снят");
    let far_noclip_frame = far_noclip_frame.expect("far noclip-кадр снят");

    // (е) паритет рендер-путей: та же близкая поза, но forward+hashed —
    // кадр обязан быть близок к deferred+hashed (общий shading-стек).
    set_leaf(&mut world, idx, leaf, true, cutoff, true);
    pose(&mut world);
    let mut forward_frame: Option<Vec<u8>> = None;
    for i in 0..8 {
        world.update(1.0 / 60.0);
        let rgba = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        if i == 7 {
            save_png(&dir.join("forward_hashed.png"), &rgba);
            forward_frame = Some(rgba);
        }
    }
    let forward_frame = forward_frame.expect("forward-кадр снят");

    // (г) hashed обратно (deferred) + ShadowVis: крона отбрасывает тень.
    // Ракурс — сверху вниз на зону приземления тени (за деревом по
    // горизонтали против солнца), а не на саму крону.
    set_leaf(&mut world, idx, leaf, true, cutoff, false);
    world.set_free_camera(glam::vec3(6.0, 24.0, 16.0), glam::vec3(-6.0, 0.0, -8.0));
    let mut shadow_frame: Option<Vec<u8>> = None;
    for i in 0..8 {
        world.update(1.0 / 60.0);
        if i == 7 {
            let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
            snapshot.debug_view = graphon_render::DebugView::ShadowVis;
            let rgba = snapshot_rgba(&snapshot, &device, &queue, &mut renderer, &view, &target);
            save_png(&dir.join("shadow_vis.png"), &rgba);
            shadow_frame = Some(rgba);
        } else {
            let _ = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        }
    }
    let shadow_frame = shadow_frame.expect("shadow-кадр снят");

    // (ж) нога 2 связки — TAA под движением: мировой хэш инвариантен к
    // джиттеру, но при движении камеры паттерн скользит по экрану; TAA
    // (velocity-репроекция + кламп) усредняет покрытие. Сравнение одной и
    // той же моторики со TAA и без: худшая средняя дельта + число флипов.
    set_leaf(&mut world, idx, leaf, true, cutoff, false);
    world.taa_enabled = true;
    let eye_far = glam::vec3(13.0, 9.0, 17.0);
    let look_crown = glam::vec3(0.0, 6.0, 0.0);
    let (motion_diff_on, flips_on) = motion_series(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &view,
        &target,
        eye_far,
        look_crown,
        0.03,
    );
    world.taa_enabled = false;
    let (motion_diff_off, flips_off) = motion_series(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &view,
        &target,
        eye_far,
        look_crown,
        0.03,
    );
    log::info!(
        "(ж) моторика: дельта со TAA {motion_diff_on:.3}/255 vs без {motion_diff_off:.3}/255; \
         флипов со TAA {flips_on} vs без {flips_off}"
    );

    // (к) моторика ВБЛИЗИ — регресс-репро «вблизи на alpha hash артефакты,
    // TAA не помогает»: в ~3.5 м от кроны ячейки хэша покрывают десятки
    // пикселей, силуэтная полоса широкая, и покрытие в ней флипает
    // «выживший/дырка» от каждой фазы джиттера и шага камеры. До фикса
    // валидация TAA сбрасывала историю на каждом флипе (полоса мерцала
    // сырым 1-сэмпловым дизером); бит 30 mask релаксит валидацию на
    // hashed-пикселях, полоса накапливается. Гейты: те же флипы on/off, что
    // у (ж), плюс затухание после остановки — покрытие сходится, дельта → 0.
    let eye_near = glam::vec3(2.2, 6.8, 2.6);
    let look_near = glam::vec3(0.0, 6.2, 0.0);
    set_leaf(&mut world, idx, leaf, true, cutoff, false);
    world.taa_enabled = true;
    let (near_diff_on, near_flips_on) = motion_series(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &view,
        &target,
        eye_near,
        look_near,
        0.015,
    );
    let near_frame = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
    save_png(&dir.join("near_hashed.png"), &near_frame);
    world.taa_enabled = false;
    let (near_diff_off, near_flips_off) = motion_series(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &view,
        &target,
        eye_near,
        look_near,
        0.015,
    );
    // Затухание: камера стоит в конечной точке дрейфа, TAA снова вкл,
    // прогрев истории (6 кадров), затем межкадровая дельта.
    world.taa_enabled = true;
    let mut settle_prev: Option<Vec<u8>> = None;
    let mut settle_worst = 0.0f32;
    for i in 0..14 {
        world.update(1.0 / 60.0);
        let rgba = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        if i >= 6 {
            if let Some(p) = &settle_prev {
                settle_worst = settle_worst.max(frame_diff(p, &rgba));
            }
        }
        settle_prev = Some(rgba);
    }
    log::info!(
        "(к) вблизи: дельта со TAA {near_diff_on:.3}/255 vs без {near_diff_off:.3}/255; \
         флипов со TAA {near_flips_on} vs без {near_flips_off}; затухание {settle_worst:.3}/255"
    );

    // (з) нога 3 — DLAA по краям хэш-среза: статика (TAA сошёлся),
    // A/B world.dlaa_enabled. Полоса силуэта — из серий (а)/(в).
    world.taa_enabled = true;
    world.dlaa_enabled = false;
    pose(&mut world);
    for _ in 0..8 {
        world.update(1.0 / 60.0);
        let _ = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
    }
    world.update(1.0 / 60.0);
    let dlaa_off_frame = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
    save_png(&dir.join("dlaa_off.png"), &dlaa_off_frame);
    world.dlaa_enabled = true;
    world.update(1.0 / 60.0);
    let dlaa_on_frame = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
    save_png(&dir.join("dlaa_on.png"), &dlaa_on_frame);
    // (и) голд всей связки: hashed + TAA + DLAA.
    save_png(&dir.join("combo.png"), &dlaa_on_frame);

    // (к) нога 4 — SMAA по краям хэш-среза: та же статика, DLAA выключен
    // (изолированный эффект), dlaa_off_frame — база. SMAA пространственный
    // (истории нет) — прогрев не нужен, кадр после включения сразу честный.
    world.dlaa_enabled = false;
    world.smaa_enabled = true;
    world.update(1.0 / 60.0);
    let smaa_on_frame = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
    save_png(&dir.join("smaa_on.png"), &smaa_on_frame);
    let d_smaa = frame_diff(&dlaa_off_frame, &smaa_on_frame);
    log::info!("(к) SMAA: diff к базе {d_smaa:.3}/255");
    world.smaa_debug = true;
    world.update(1.0 / 60.0);
    let smaa_debug_frame = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
    save_png(&dir.join("smaa_debug.png"), &smaa_debug_frame);
    let d_smaa_debug = frame_diff(&smaa_on_frame, &smaa_debug_frame);
    log::info!("(к) SMAA debug: diff к on {d_smaa_debug:.3}/255");
    world.smaa_debug = false;
    world.smaa_enabled = false;

    // (л) нога «brute force»: render scale 1.5× (внутренний кадр больше
    // свопчейна, blit даунсэмплит). Гейт: resolve-пайплайн жив (кадр
    // рендерится) и картинка близка к нативной — SSAA усредняет дизер,
    // а не рисует другую сцену.
    world.render_scale = 1.5;
    world.dlaa_enabled = false;
    world.taa_enabled = true;
    pose(&mut world);
    for _ in 0..8 {
        world.update(1.0 / 60.0);
        let _ = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
    }
    let ssaa_frame = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
    save_png(&dir.join("ssaa_1_5.png"), &ssaa_frame);
    let d_ssaa = frame_diff(&hashed_frame, &ssaa_frame);
    log::info!("(л) render scale 1.5×: diff к нативу {d_ssaa:.3}/255");
    world.render_scale = 1.0;

    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");

    // ── Шаг 5: метрики. Покрытие — через область среза: пиксели, которых
    // нет относительно «срез выключен». Паритет hashed/cutoff — те же
    // тексели листвы, тот же порог; пространственный паттерн разный. ──
    assert!(
        flicker_worst < 1.0,
        "неподвижная камера: межкадровое мерцание {flicker_worst:.3}/255 ≥ 1"
    );
    let removed_cutoff = diff_pixels(&cutoff_frame, &noclip_frame);
    let removed_hashed = diff_pixels(&hashed_frame, &noclip_frame);
    let d_hashed_cutoff = frame_diff(&hashed_frame, &cutoff_frame);
    log::info!(
        "срез: cutoff убрал {removed_cutoff} px, hashed убрал {removed_hashed} px; diff(h,c)={d_hashed_cutoff:.2}"
    );
    assert!(
        removed_cutoff > 1_000,
        "жёсткий срез ничего не убрал ({removed_cutoff} px) — фикстура без альфы?"
    );
    assert!(
        removed_hashed > removed_cutoff / 2 && removed_hashed < removed_cutoff.saturating_mul(2),
        "покрытие hashed ({removed_hashed}) разошлось с cutoff ({removed_cutoff}) — крона «взорвалась» или аннигилировала?"
    );
    assert!(
        d_hashed_cutoff > 0.3,
        "hashed-кадр == cutoff-кадру ({d_hashed_cutoff:.3}) — hashed-ветка не работает?"
    );
    // (г) ShadowVis: тёмные пиксели = пиксели в тени; крона обязана дать
    // заметную теневую площадь (толерантно: доля от среза листвы).
    let shadow_dark = shadow_frame
        .chunks_exact(4)
        .filter(|px| (px[0] as u32) + (px[1] as u32) + (px[2] as u32) < 300)
        .count();
    assert!(
        shadow_dark > removed_hashed / 8,
        "тень кроны не читается в ShadowVis: тёмных {shadow_dark} при срезе листвы {removed_hashed}"
    );
    // (д) дистанция: мип усреднил альфу кроны ниже порога 0.5 — жёсткий
    // срез убирает крону ПОЧТИ ЦЕЛИКОМ, hashed сохраняет долю покрытия
    // (именно за этим scaled-вариант и ставился). Потолок 95%: после
    // релаксации TAA-валидации на hashed-пикселях (бит 30 mask) накопленный
    // дальний кадр — сглаженное частичное покрытие, оно отличается от
    // сплошного noclip у бо́льшей доли кроны, чем бинарный дизер со
    // сбросами истории (прогон 11-13: 10872/12173 = 89% против до-фиксных
    // 82%). Смысл гейта — аннигиляция (ratio → 100%, hashed сломался и пошёл
    // по ветке cutoff) и взрыв (ratio → 0, срез не работает); оба ловятся.
    let removed_far_cutoff = diff_pixels(&far_cutoff_frame, &far_noclip_frame);
    let removed_far_hashed = diff_pixels(&far_hashed_frame, &far_noclip_frame);
    log::info!(
        "дистанция: cutoff убрал {removed_far_cutoff} px, hashed убрал {removed_far_hashed} px"
    );
    assert!(
        removed_far_cutoff > 500,
        "дальний cutoff ничего не убрал ({removed_far_cutoff} px) — ракурс мимо кроны?"
    );
    assert!(
        removed_far_hashed < removed_far_cutoff * 95 / 100
            && removed_far_hashed > removed_far_cutoff / 7,
        "scaled-аннигиляция на дистанции: hashed убрал {removed_far_hashed} vs cutoff {removed_far_cutoff} (ожидалось заметно МЕНЬШЕ, но не пусто)"
    );
    // (е) паритет рендер-путей: forward+hashed ≈ deferred+hashed.
    let d_paths = frame_diff(&forward_frame, &hashed_frame);
    log::info!("diff(deferred, forward) = {d_paths:.2}/255");
    assert!(
        d_paths < 4.0,
        "рендер-пути разошлись: diff(deferred, forward) = {d_paths:.2}/255 ≥ 4"
    );
    // (ж) TAA — вторая нога связки: усреднение скользящего хэш-паттерна
    // кратно режет число крупных межкадровых флипов под движением
    // (прогон 11-12: 42704 против 93425 — 2.2×; порог с маржой).
    assert!(
        flips_on < flips_off * 3 / 5,
        "TAA не подавляет дизер в движении: флипов со TAA {flips_on}, без {flips_off}"
    );
    // (к) та же моторика вблизи + затухание после остановки. До фикса
    // силуэтная полоса историю не накапливала (валидация сбрасывала каждый
    // флип покрытия) — и в движении, и в покое после дрейфа шла сырым дизером.
    assert!(
        near_flips_on < near_flips_off * 3 / 5,
        "TAA вблизи не подавляет дизер: флипов со TAA {near_flips_on}, без {near_flips_off}"
    );
    assert!(
        settle_worst < 1.0,
        "вблизи после остановки покрытие не сходится: межкадровая дельта {settle_worst:.3}/255 ≥ 1"
    );
    // (з) DLAA — третья нога: жёстких ступенек по силуэту становится
    // меньше (прогон 11-12: 23011 → 4251), интерьер кроны вне полосы
    // почти не тронут (0.334/255; порог с маржой).
    let band = dilate1(&band_mask(&hashed_frame, &noclip_frame));
    let steps_off = hard_steps(&dlaa_off_frame, &band);
    let steps_on = hard_steps(&dlaa_on_frame, &band);
    let interior = mean_diff_outside(&dlaa_off_frame, &dlaa_on_frame, &band);
    log::info!("(з) DLAA: жёстких ступенек {steps_off} → {steps_on}, интерьер {interior:.3}/255");
    assert!(
        steps_on < steps_off / 2,
        "DLAA не сгладил силуэт: ступенек {steps_on} ≥ половины от {steps_off}"
    );
    assert!(
        interior < 2.0,
        "DLAA размывает интерьер кроны: дельта вне полосы {interior:.3}/255 ≥ 2"
    );
    // (к) SMAA — четвёртая нога: жёстких ступенек по силуэту меньше,
    // интерьер вне полосы не тронут; debug-визуализация весов отличается
    // от обычного кадра (иначе знак-порог в шейдер не дошёл).
    let steps_smaa = hard_steps(&smaa_on_frame, &band);
    let interior_smaa = mean_diff_outside(&dlaa_off_frame, &smaa_on_frame, &band);
    log::info!(
        "(к) SMAA: жёстких ступенек {steps_off} → {steps_smaa}, интерьер {interior_smaa:.3}/255"
    );
    assert!(
        d_smaa > 0.02,
        "SMAA не изменил кадр ({d_smaa:.3}/255) — проходы не сработали?"
    );
    assert!(
        steps_smaa < steps_off * 3 / 4,
        "SMAA не сгладил силуэт: ступенек {steps_smaa} ≥ 3/4 от {steps_off}"
    );
    assert!(
        interior_smaa < 2.0,
        "SMAA размывает интерьер кроны: дельта вне полосы {interior_smaa:.3}/255 ≥ 2"
    );
    assert!(
        d_smaa_debug > 0.5,
        "SMAA debug не отличается от on ({d_smaa_debug:.3}/255) — знак порога не дошёл до шейдера"
    );
    // (л) SSAA-даунсэмпл: картинка близка к нативной (усреднение дизера).
    assert!(
        d_ssaa < 6.0,
        "render scale 1.5× разошёлся с нативом: {d_ssaa:.3}/255 ≥ 6"
    );
    log::info!(
        "шаг 5 ок: мерцание {flicker_worst:.3}/255, срез {removed_hashed}/{removed_cutoff} px, \
         дистанция {removed_far_hashed}/{removed_far_cutoff} px, shadowvis тёмных {shadow_dark} px, \
         моторика TAA дельта {motion_diff_on:.3} vs {motion_diff_off:.3}, флипы {flips_on} vs {flips_off}, \
         DLAA ступеньки {steps_off}→{steps_on}, SMAA ступеньки {steps_off}→{steps_smaa}; \
         PNG в {dir:?}"
    );
}
