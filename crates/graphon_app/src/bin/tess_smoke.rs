//! Headless-смоук GPU-тесселяции: шахматная плоскость с материалом
//! «тесселяция + равномерная высота» (слой 0 data-массива — белый
//! плейсхолдер, сэмпл даёт 1.0 → равномерное смещение на height_scale
//! вдоль нормали) против той же плоскости без тесселяции.
//!
//! Метрика — число «шахматных» пикселей (серые, ярче фона): поднятая к
//! камере поверхность покрывает больше кадра. Пасс-критерий: счёт серии A
//! больше серии B на заметную долю — выдавливание реально меняет геометрию
//! (а не только декларации). CPU-референс топологии покрыт юнит-тестами
//! tess.rs (subtriangle_corners/corners_winding_ccw/cpu_plane_dome).
//!
//! Прогон: `cargo run --bin tess_smoke` из корня репо.
//! Код возврата 0 — тесселяция смещает поверхность, 1 — нет.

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
/// Камера над плоскостью, взгляд вниз по наклону: подъём поверхности
/// увеличивает её угловой размер.
const EYE: [f32; 3] = [0.0, 3.0, 7.0];
const LOOK: [f32; 3] = [0.0, 0.0, 0.0];
/// Кадры на серию: static-тесселяция заполняет буферы первым кадром,
/// рендерим несколько для стабилизации (TAA выключен — кадры идентичны).
const FRAMES: usize = 3;
/// Мир. единиц: слой высоты белый (1.0) × height_scale — подъём плоскости.
const LIFT: f32 = 0.6;

const SCENE_YAML: &str = r#"
scene:
  version: 1
  name: 'Смоук: тесселяция'
settings:
  camera:
    orbit_radius: 8.0
    height: 3.0
    target: [0.0, 0.0, 0.0]
  sun:
    dir: [0.4, 0.8, 0.3]
    color: [1.0, 1.0, 1.0]
    intensity: 3.0
  ambient:
    sky: [0.12, 0.12, 0.13]
    sky_gain: 1.0
    ground: [0.08, 0.08, 0.09]
    ground_gain: 1.0
nodes:
- id: 1
  name: Плоскость
  transform:
    scale: [24.0, 1.0, 24.0]
  kind: mesh
  mesh:
    source:
      path: procedural:plane
    material:
      albedo: [0.7, 0.7, 0.7]
      roughness: 0.9
      metalness: 0.0
      checker: true
"#;

/// Число «шахматных» пикселей: серые (малый разброс каналов) и заметно
/// ярче чёрного фона. Небо без ассета чёрное — в счёт не попадает.
fn checker_pixels(bgra: &[u8]) -> usize {
    bgra.chunks_exact(4)
        .filter(|px| {
            let luma = 0.2126 * px[2] as f32 + 0.7152 * px[1] as f32 + 0.0722 * px[0] as f32;
            let spread = px[0].max(px[1]).max(px[2]) - px[0].min(px[1]).min(px[2]);
            luma > 40.0 && spread < 14
        })
        .count()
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

/// Один кадр: экстракт + рендер + readback. Возвращает BGRA последнего
/// кадра серии (кадры идентичны — TAA выключен).
fn render_series(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target: &wgpu::Texture,
    target_view: &wgpu::TextureView,
    buf: &wgpu::Buffer,
) -> Vec<u8> {
    let mut frame = Vec::new();
    for _ in 0..FRAMES {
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
        frame = buf
            .slice(..)
            .get_mapped_range()
            .expect("map failed")
            .to_vec();
        buf.unmap();
    }
    frame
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
        label: Some("tess smoke"),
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
    let forward = std::env::var("GRAPHON_FORWARD_OPAQUE_SMOKE").as_deref() == Ok("1");
    let opaque_scene = |yaml: &str| {
        let mut scene = SceneData::from_ges_str(yaml, &reg).expect("opaque tessellation scene");
        if forward {
            for object in &mut scene.objects {
                object.material.forward = true;
            }
        }
        scene
    };
    println!("Opaque tessellation forward={forward}");
    let scene = opaque_scene(SCENE_YAML);
    let mut world = World::from_scene_in(&scene, &reg);
    // Изоляция геометрии: пост-эффекты/накопления не нужны — кадры серии
    // должны быть бит-в-бит повторяемыми.
    world.shadows_enabled = false;
    world.taa_enabled = false;
    world.gi_mode = GiMode::Off;
    world.ssao.enabled = false;
    world.bloom_enabled = false;
    world.dof_enabled = false;
    world.auto_exposure_enabled = false;
    world.fog_enabled = false;
    world.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));

    let artifacts = std::path::Path::new(if forward {
        "artifacts/tess_smoke_forward"
    } else {
        "artifacts/tess_smoke"
    });
    std::fs::create_dir_all(artifacts).expect("artifacts dir");

    // Серия B: плоскость без тесселяции (базовая геометрия). Материал
    // пишем и в объект, и в surface_mats[0]: загрузчик материализует
    // поверхности (41b), и секционный экстракт берёт материал секции.
    assert!(!world.instances.is_empty(), "в сцене нет плоскости");
    world.instances[0].instance.material.tess = None;
    if let Some(sm) = world.instances[0].instance.surface_mats.get_mut(&0) {
        sm.material.tess = None;
    }
    let frame_b = render_series(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target,
        &target_view,
        &buf,
    );
    let count_b = checker_pixels(&frame_b);
    write_png(&artifacts.join("b_flat.png"), &frame_b);

    // Серия A: тесселяция, равномерная высота (белый слой) — подъём на LIFT.
    let tess_settings = graphon_render::tess::TessSettings {
        factor: 8,
        height_scale: LIFT,
        ..Default::default()
    };
    world.instances[0].instance.material.tess = Some(tess_settings);
    if let Some(sm) = world.instances[0].instance.surface_mats.get_mut(&0) {
        sm.material.tess = Some(tess_settings);
    }
    let frame_a = render_series(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target,
        &target_view,
        &buf,
    );
    let count_a = checker_pixels(&frame_a);
    write_png(&artifacts.join("a_lifted.png"), &frame_a);

    println!(
        "checker pixels: flat {count_b}, lifted {count_a} (Δ {})",
        count_a as i64 - count_b as i64
    );
    assert!(
        count_b > 1000,
        "плоскость не найдена в кадре ({count_b} пикселей) — сцена смоука устарела?"
    );
    // Подъём к камере увеличивает покрытие. Порог — 2% плюс абсолютный
    // запас против шума квантования 8-битного кадра.
    let gain = (count_a as f64 - count_b as f64) / count_b as f64;
    println!("coverage gain: {gain:.4} (pass ≥ 0.02)");
    if gain < 0.02 {
        eprintln!("FAIL: тесселяция не сместила поверхность");
        std::process::exit(1);
    }
    println!("OK: тесселяция смещает поверхность (подъём {LIFT} м виден в кадре)");

    // Серия C: цепная стадия 2 — вторая октава высоты поднимает плоскость
    // ещё выше (покрытие растёт сверх серии A). Камера близко — проксимити
    // активна; если бы стадия 2 не включилась, gain_c == gain_a и падение.
    world.instances[0].instance.material.tess = Some(graphon_render::tess::TessSettings {
        factor: 8,
        height_scale: LIFT,
        stage2: Some(graphon_render::tess::TessStage2 {
            factor: 2,
            height_scale: 0.3,
            ..Default::default()
        }),
        ..Default::default()
    });
    let stage2_settings = world.instances[0].instance.material.tess;
    if let Some(sm) = world.instances[0].instance.surface_mats.get_mut(&0) {
        sm.material.tess = stage2_settings;
    }
    let frame_c = render_series(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target,
        &target_view,
        &buf,
    );
    let count_c = checker_pixels(&frame_c);
    write_png(&artifacts.join("c_stage2.png"), &frame_c);
    let gain_c = (count_c as f64 - count_b as f64) / count_b as f64;
    println!("stage2: checker {count_c}, gain over flat {gain_c:.4} (pass > stage1 {gain:.4})");
    if gain_c <= gain {
        eprintln!("FAIL: стадия 2 цепной тесселяции не добавила смещения");
        std::process::exit(1);
    }
    println!("OK: стадия 2 цепной тесселяции активна и смещает поверхность");

    // Серия E: стадия 2 с РЕАЛЬНОЙ текстурой высот (assets/-путь, .meta из
    // скана) — регрессия «stage2 + texture = осколки», найденная скриншотами.
    let yaml_e = SCENE_YAML.replacen(
        "      checker: true",
        "      checker: true
      texture_height: { uid: 844778974777449484, path: \"textures/tess_bumps_p.png\" }",
        1,
    );
    let scene_e = opaque_scene(&yaml_e);
    let mut world_e = World::from_scene_in(&scene_e, &reg);
    // Эффекты ВКЛЮЧЕНЫ (как в screenshot-бине: дефолты мира) — серия E
    // тестирует stage2+texture именно в этой конфигурации.
    world_e.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));
    let e_settings = graphon_render::tess::TessSettings {
        factor: 8,
        height_scale: 0.3,
        stage2: Some(graphon_render::tess::TessStage2 {
            factor: 2,
            height_scale: 0.15,
            ..Default::default()
        }),
        ..Default::default()
    };
    world_e.instances[0].instance.material.tess = Some(e_settings);
    if let Some(sm) = world_e.instances[0].instance.surface_mats.get_mut(&0) {
        sm.material.tess = Some(e_settings);
    }
    let frame_e = render_series(
        &mut world_e,
        &device,
        &queue,
        &mut renderer,
        &target,
        &target_view,
        &buf,
    );
    let count_e = checker_pixels(&frame_e);
    write_png(&artifacts.join("e_stage2_textured.png"), &frame_e);
    // Текстура даёт рельеф: счёт отличается от равномерного подъёма серии C,
    // главное — кадр без «осколков»: доля «плоскостных» пикселей сохраняется.
    assert!(
        count_e > 1000,
        "плоскость с текстурой stage2 пропала ({count_e}) — регрессия «stage2+texture»!"
    );
    println!("OK: stage2 с текстурой рендерится ({count_e} px)");

    // Серия E1.5: прогрев ДЕМО-миром (как screenshot-бин) перед тесс-сценой —
    // проверка загрязнения состояния рендерера между мирами.
    {
        let mut world_demo = World::new();
        world_demo.update(1.0 / 60.0);
        let snap = world_demo.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let cmds = renderer.render(&device, &queue, &snap, &target_view, (WIDTH, HEIGHT), false);
        queue.submit([cmds]);
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
    }

    // Серия E2: пересоздание мира при живом рендерере (как screenshot-бин:
    // он грузит сцену заново для каждого debug-вида). Если тесс-состояние
    // залипает по старым буферам — здесь осколки.
    let scene_e2 = opaque_scene(&yaml_e);
    let mut world_e2 = World::from_scene_in(&scene_e2, &reg);
    world_e2.shadows_enabled = false;
    world_e2.taa_enabled = false;
    world_e2.gi_mode = GiMode::Off;
    world_e2.ssao.enabled = false;
    world_e2.bloom_enabled = false;
    world_e2.dof_enabled = false;
    world_e2.auto_exposure_enabled = false;
    world_e2.fog_enabled = false;
    world_e2.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));
    world_e2.instances[0].instance.material.tess = Some(e_settings);
    if let Some(sm) = world_e2.instances[0].instance.surface_mats.get_mut(&0) {
        sm.material.tess = Some(e_settings);
    }
    let frame_e2 = render_series(
        &mut world_e2,
        &device,
        &queue,
        &mut renderer,
        &target,
        &target_view,
        &buf,
    );
    let count_e2 = checker_pixels(&frame_e2);
    write_png(&artifacts.join("e2_world_rebuild.png"), &frame_e2);
    println!("E2 world-rebuild: {count_e2} px (эталон {count_e})");
    assert!(
        count_e2 > 1000 && (count_e2 as f64 - count_e as f64).abs() < 0.2 * count_e as f64,
        "мир пересоздан — тесселяция сломана ({count_e2} vs {count_e}): залипшие состояния?"
    );
    println!("OK: пересоздание мира при живом рендерере не ломает тесселяцию");

    // Серия E3: 6 миров подряд (как screenshot-бин: мир на каждый debug-вид) —
    // залипание состояний/поколений при многократной перезагрузке.
    for round in 0..6 {
        let scene_r = opaque_scene(&yaml_e);
        let mut world_r = World::from_scene_in(&scene_r, &reg);
        world_r.shadows_enabled = false;
        world_r.taa_enabled = false;
        world_r.gi_mode = GiMode::Off;
        world_r.ssao.enabled = false;
        world_r.bloom_enabled = false;
        world_r.dof_enabled = false;
        world_r.auto_exposure_enabled = false;
        world_r.fog_enabled = false;
        world_r.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));
        world_r.instances[0].instance.material.tess = Some(e_settings);
        if let Some(sm) = world_r.instances[0].instance.surface_mats.get_mut(&0) {
            sm.material.tess = Some(e_settings);
        }
        let frame_r = render_series(
            &mut world_r,
            &device,
            &queue,
            &mut renderer,
            &target,
            &target_view,
            &buf,
        );
        let count_r = checker_pixels(&frame_r);
        println!("E3 round {round}: {count_r} px");
        assert!(
            count_r > 1000 && (count_r as f64 - count_e as f64).abs() < 0.2 * count_e as f64,
            "E3 round {round}: многократная перезагрузка мира сломала тесселяцию ({count_r})"
        );
    }
    println!("OK: 6 перезагрузок мира подряд — тесселяция стабильна");

    // Серия E4: debug-view override (режим 44) между рендерами — как
    // screenshot-бин, перебирающий виды на одном рендерере.
    {
        let scene_r = opaque_scene(&yaml_e);
        let mut world_r = World::from_scene_in(&scene_r, &reg);
        world_r.shadows_enabled = false;
        world_r.taa_enabled = false;
        world_r.gi_mode = GiMode::Off;
        world_r.ssao.enabled = false;
        world_r.bloom_enabled = false;
        world_r.dof_enabled = false;
        world_r.auto_exposure_enabled = false;
        world_r.fog_enabled = false;
        world_r.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));
        world_r.instances[0].instance.material.tess = Some(e_settings);
        if let Some(sm) = world_r.instances[0].instance.surface_mats.get_mut(&0) {
            sm.material.tess = Some(e_settings);
        }
        // Финальный кадр.
        let f1 = render_series(
            &mut world_r,
            &device,
            &queue,
            &mut renderer,
            &target,
            &target_view,
            &buf,
        );
        // Override-вид 44.
        world_r.debug_view = graphon_render::DebugView::Tessellated;
        let f2 = render_series(
            &mut world_r,
            &device,
            &queue,
            &mut renderer,
            &target,
            &target_view,
            &buf,
        );
        let _ = f2;
        // И снова финальный (как следующий вид screenshot-бина).
        world_r.debug_view = graphon_render::DebugView::Final;
        let f3 = render_series(
            &mut world_r,
            &device,
            &queue,
            &mut renderer,
            &target,
            &target_view,
            &buf,
        );
        let c1 = checker_pixels(&f1);
        let c3 = checker_pixels(&f3);
        println!("E4: final {c1} -> dbg44 -> final {c3}");
        assert!(
            (c1 as f64 - c3 as f64).abs() < 0.2 * c1 as f64,
            "override-вид испортил тесселяцию ({c1} vs {c3})"
        );
    }
    println!("OK: override debug-виды не ломают тесселяцию");

    // Серия D: прозрачная плоскость (forward alpha-blend) с тесселяцией —
    // тот же силуэтный gain через trans-аргументы и биндинг forward-пасса.
    // Прозрачность живёт на уровне ноды (mesh.transparent → инстанс),
    // а не в материале (transmission/alpha — отдельная семантика).
    let yaml_t = SCENE_YAML.replacen(
        "      path: procedural:plane",
        "      transparent: true
      path: procedural:plane",
        1,
    );
    let scene_t = SceneData::from_ges_str(&yaml_t, &reg).expect("прозрачная сцена");
    let mut world_t = World::from_scene_in(&scene_t, &reg);
    world_t.shadows_enabled = false;
    world_t.taa_enabled = false;
    world_t.gi_mode = GiMode::Off;
    world_t.ssao.enabled = false;
    world_t.bloom_enabled = false;
    world_t.dof_enabled = false;
    world_t.auto_exposure_enabled = false;
    world_t.fog_enabled = false;
    world_t.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));
    world_t.instances[0].instance.material.tess = None;
    if let Some(sm) = world_t.instances[0].instance.surface_mats.get_mut(&0) {
        sm.material.tess = None;
    }
    let frame_bd = render_series(
        &mut world_t,
        &device,
        &queue,
        &mut renderer,
        &target,
        &target_view,
        &buf,
    );
    let count_bd = checker_pixels(&frame_bd);
    write_png(&artifacts.join("d_flat.png"), &frame_bd);
    let lift_settings = graphon_render::tess::TessSettings {
        factor: 8,
        height_scale: LIFT,
        ..Default::default()
    };
    world_t.instances[0].instance.material.tess = Some(lift_settings);
    if let Some(sm) = world_t.instances[0].instance.surface_mats.get_mut(&0) {
        sm.material.tess = Some(lift_settings);
    }
    let frame_ad = render_series(
        &mut world_t,
        &device,
        &queue,
        &mut renderer,
        &target,
        &target_view,
        &buf,
    );
    let count_ad = checker_pixels(&frame_ad);
    write_png(&artifacts.join("d_lifted.png"), &frame_ad);
    assert!(
        count_bd > 1000,
        "прозрачная плоскость не найдена ({count_bd}) — forward-путь смоука устарел?"
    );
    let gain_d = (count_ad as f64 - count_bd as f64) / count_bd as f64;
    println!("transparent: flat {count_bd}, lifted {count_ad}, gain {gain_d:.4} (pass ≥ 0.02)");
    if gain_d < 0.02 {
        eprintln!("FAIL: прозрачная тесселяция не сместила поверхность");
        std::process::exit(1);
    }
    println!("OK: прозрачная тесселяция смещает поверхность (forward-пасс)");
}
