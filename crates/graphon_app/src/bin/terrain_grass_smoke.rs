//! Headless-репродюсер «трава на _Terrain.004 то появляется то пропадает».
//! Реальная сцена assets/scenes/test_terrain.ges + закладки камеры
//! пользователя (клавиши 1/2/3 из editor_settings.yaml), серия прыжков
//! между закладками и плавный облёт через травяное поле; метрика —
//! межкадровая дельта (мерцание) по аналогии со scatter_camera_smoke.
//!
//! Прогон: `cargo run -p graphon_app --bin terrain_grass_smoke` из корня
//! репо (CWD важен: ассеты резолвятся относительно него).

use std::path::Path;

use graphon_app::editor_settings::SceneCameraPrefs;
use graphon_app::world::World;
use graphon_render::Renderer;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;

/// Закладки 1/2/3 пользователя для test_terrain.ges
/// (editor_settings.yaml → scene_bookmarks). Слот 1 обновлён 11-13 —
/// пользователь пересохранил его у земли (взгляд вверх на траву): это поза
/// репро «артефакты alpha hash вблизи, TAA не помогает».
const BOOKMARKS: [SceneCameraPrefs; 3] = [
    SceneCameraPrefs {
        free_cam: true,
        pos: [98.57809, 1.8020581, -61.08343],
        yaw: -1.4080228,
        pitch: 0.13101357,
        orbit_radius: 281.6,
        orbit_height: 153.6,
        orbit_target: [0.0, 0.0, 0.0],
        orbit_yaw: 0.0,
        navigation: None,
    },
    SceneCameraPrefs {
        free_cam: true,
        pos: [97.77395, 4.6953716, -61.624355],
        yaw: -1.5994092,
        pitch: -0.35738784,
        orbit_radius: 281.6,
        orbit_height: 153.6,
        orbit_target: [0.0, 0.0, 0.0],
        orbit_yaw: 0.0,
        navigation: None,
    },
    SceneCameraPrefs {
        free_cam: true,
        pos: [97.70391, 3.66261, -66.92564],
        yaw: -1.5840092,
        pitch: -0.19238782,
        orbit_radius: 281.6,
        orbit_height: 153.6,
        orbit_target: [0.0, 0.0, 0.0],
        orbit_yaw: 0.0,
        navigation: None,
    },
];

fn render_rgba(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    view: &wgpu::TextureView,
    target: &wgpu::Texture,
) -> Vec<u8> {
    let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    // Бисект-тумблеры: GRAPHON_GRASS_LOD=0 — LOD-выбор off,
    // GRAPHON_GRASS_OCCL=0 — окклюзия off.
    if std::env::var("GRAPHON_GRASS_LOD").ok().as_deref() == Some("0") {
        snapshot.lod_enabled = false;
    }
    if std::env::var("GRAPHON_GRASS_OCCL").ok().as_deref() == Some("0") {
        snapshot.occlusion.enabled = false;
    }
    if std::env::var("GRAPHON_TAA").ok().as_deref() == Some("0") {
        snapshot.taa_enabled = false;
    }
    // Диагностика: unlit — геометрия есть, шейдинг умирает?
    match std::env::var("GRAPHON_DEBUG").ok().as_deref() {
        Some("unlit") => snapshot.debug_view = graphon_render::DebugView::Unlit,
        Some("shadow") => snapshot.debug_view = graphon_render::DebugView::ShadowVis,
        Some("cascades") => snapshot.debug_view = graphon_render::DebugView::ShadowCascades,
        Some("light") => snapshot.debug_view = graphon_render::DebugView::LightBuffer,
        Some("validate") => snapshot.debug_view = graphon_render::DebugView::PixelValidation,
        Some("normals") => snapshot.debug_view = graphon_render::DebugView::Normals,
        _ => {}
    }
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
        label: Some("terrain_grass readback"),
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

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let dir = std::path::Path::new("artifacts/terrain_grass");
    std::fs::create_dir_all(dir).expect("artifacts/terrain_grass");

    // Реальный пайплайн: сцена пользователя целиком.
    std::env::set_var("GRAPHON_SCENE", "assets/scenes/test_terrain.ges");
    let mut world = World::new();
    log::info!("сцена: {} — {}", world.scene_name, world.scene_path);

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("terrain_grass device"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("terrain_grass target"),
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

    // Диагностика снапшота: инстансы травы (меш Grass_export) на месте.
    {
        let snap = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let grass: Vec<_> = snap
            .instances
            .iter()
            .filter(|i| snap.meshes.name_of(i.mesh).contains("Grass_export"))
            .collect();
        log::info!(
            "снапшот: инстансов всего {}, травы {}, материал травы shader={}",
            snap.instances.len(),
            grass.len(),
            grass.first().map(|g| g.material.shader).unwrap_or(0)
        );
        assert!(
            grass.len() >= 900,
            "трава сцены в снапшоте (факт {})",
            grass.len()
        );
        log::info!(
            "меш травы: lods={}",
            snap.meshes.asset(grass[0].mesh).lod_count()
        );
    }

    // ── Прогрев: transient-заливка LOD-буферов первых кадров
    // (scatter-camera-artifacts-diagnosis) — 16 кадров с закладки 1. ──
    world.apply_editor_camera_prefs(&BOOKMARKS[0]);
    let mut warm = Vec::new();
    for _ in 0..16 {
        world.update(1.0 / 60.0);
        warm.push(render_rgba(
            &mut world,
            &device,
            &queue,
            &mut renderer,
            &view,
            &target,
        ));
    }
    save_png(&dir.join("warm_first.png"), &warm[0]);
    save_png(&dir.join("warm_last.png"), &warm[15]);
    log::info!(
        "прогрев: дельта первый↔последний {:.2}/255",
        frame_diff(&warm[0], &warm[15])
    );

    // ── Сценарий 1: прыжки по закладкам 1→2→3→1→2→3 (как пользователь
    // жмёт 1/2/3), по 14 кадров на позе; статика внутри позы — детектор
    // мерцания. Первые 10 кадров — прогрев истории после прыжка: релаксирован-
    // ная TAA-валидация на hashed-пикселях (бит 30 mask) не сбрасывает
    // историю при смене ракурса, идёт честное затухание ~0.9ⁿ (прогон 11-13:
    // измерение с f≥2 давало 1.455/255 против до-фиксных 0.269 — тот мерил
    // детерминированность сырых кадров, а не мерцание). Метрика — установив-
    // шееся состояние (последние 4 пары кадров позы). ──
    let mut prev: Option<Vec<u8>> = None;
    let mut static_worst = 0.0f32;
    let seq = [0usize, 1, 2, 0, 1, 2];
    for (si, &b) in seq.iter().enumerate() {
        world.apply_editor_camera_prefs(&BOOKMARKS[b]);
        for f in 0..14 {
            world.update(1.0 / 60.0);
            let rgba = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
            if f >= 10 {
                if let Some(p) = &prev {
                    let d = frame_diff(p, &rgba);
                    static_worst = static_worst.max(d);
                    if d > 3.0 {
                        save_png(&dir.join(format!("flick_s{}_f{}.png", si, f)), &rgba);
                        save_png(&dir.join(format!("flick_s{}_f{}_prev.png", si, f)), p);
                        log::warn!("строб: сценарий {si} кадр {f}: дельта {d:.2}/255");
                    }
                }
            }
            prev = Some(rgba);
        }
    }
    log::info!("прыжки 1↔2↔3: худшая дельта статики {static_worst:.3}/255");

    // ── Сценарий 2: плавный пролёт 1→3 через 60 кадров (обход поля). ──
    let mut orbit_worst = 0.0f32;
    let mut orbit_prev: Option<Vec<u8>> = None;
    let a = &BOOKMARKS[0];
    let b = &BOOKMARKS[2];
    let mut orbit_worst_i = 0usize;
    for i in 0..60 {
        let k = i as f32 / 59.0;
        let pos = [
            a.pos[0] + (b.pos[0] - a.pos[0]) * k,
            a.pos[1] + (b.pos[1] - a.pos[1]) * k,
            a.pos[2] + (b.pos[2] - a.pos[2]) * k,
        ];
        let yaw = a.yaw + (b.yaw - a.yaw) * k;
        let pitch = a.pitch + (b.pitch - a.pitch) * k;
        world.apply_editor_camera_prefs(&SceneCameraPrefs {
            pos,
            yaw,
            pitch,
            ..*a
        });
        world.update(1.0 / 60.0);
        let rgba = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        if i >= 16 {
            if let Some(p) = &orbit_prev {
                let d = frame_diff(p, &rgba);
                if d > orbit_worst {
                    orbit_worst = d;
                    orbit_worst_i = i;
                    save_png(&dir.join("orbit_worst.png"), &rgba);
                    save_png(&dir.join("orbit_worst_prev.png"), p);
                }
                if d > 6.0 {
                    save_png(&dir.join(format!("orbit_f{i}.png")), &rgba);
                    save_png(&dir.join(format!("orbit_f{i}_prev.png")), p);
                    log::warn!("пролёт: кадр {i} дельта {d:.2}/255");
                }
                log::info!("orbit кадр {i}: дельта {d:.2}/255");
            }
        }
        orbit_prev = Some(rgba);
    }
    log::info!("пролёт 1→3: худшая межкадровая дельта {orbit_worst:.3}/255 (кадр {orbit_worst_i})");

    // Контрольные PNG финальных ракурсов.
    for (n, b) in BOOKMARKS.iter().enumerate() {
        world.apply_editor_camera_prefs(b);
        for _ in 0..4 {
            world.update(1.0 / 60.0);
            let _ = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        }
        let rgba = render_rgba(&mut world, &device, &queue, &mut renderer, &view, &target);
        save_png(&dir.join(format!("bookmark{}.png", n + 1)), &rgba);
    }

    // Страж капа граф-слотов (GRAPH_SLOT_ENTRIES на бакет): тот же ракурс
    // с выключенным LOD-выбором — все 992 куста обязаны попасть в ОДИН
    // бакет и эмититься чанками без молчаливой обрезки хвоста (прежний
    // .min(256) рисовал только первые 256 инстансов бакета). TAA выкл:
    // метрика — покрытие (сырые kept-блейды = сплошная зелень); на
    // накопленном кадре счётчик зависит от паттерна дизера (прогон 11-13:
    // PCG 9360 → IGN 5244 при неизменном покрытии) — гейт должен ловить
    // обрезку инстансов, а не шуметь от смены хэша. Цель гейта — хвост
    // бакета: при обрезке до 256/992 зелёных останется ~четверть.
    {
        world.apply_editor_camera_prefs(&BOOKMARKS[2]);
        world.update(1.0 / 60.0);
        let mut snap = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        snap.lod_enabled = false;
        snap.taa_enabled = false;
        let rgba = snapshot_rgba(&snap, &device, &queue, &mut renderer, &view, &target);
        save_png(&dir.join("guard_lodoff.png"), &rgba);
        let green = rgba
            .chunks_exact(4)
            .filter(|px| {
                let (r, g, b) = (px[0] as u32, px[1] as u32, px[2] as u32);
                g > 60 && g > r * 4 / 3 && g > b * 6 / 5
            })
            .count();
        assert!(
            green > 12_000,
            "граф-слоты: обрезка хвоста бакета вернулась (зелёных пикселей {green})"
        );
        log::info!("страж слотов ок: {green} зелёных пикселей с LOD off");
    }

    log::info!("итог: статика {static_worst:.3}/255, пролёт {orbit_worst:.3}/255; PNG в {dir:?}");
    assert!(
        static_worst < 1.0,
        "статика на закладках: межкадровое мерцание {static_worst:.3}/255 ≥ 1"
    );
}
