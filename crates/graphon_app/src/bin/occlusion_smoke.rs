//! Headless-смоук окклюзионного куллинга (Hi-Z против пирамиды глубины
//! кадра N−1). Сцена: стена между камерой и красным ящиком (полностью
//! за стеной), малый синий ящик над стеной, в небе (эталон «не
//! окклюдирован»). Проверяется: гейт неинициализированной пирамиды
//! (первый кадр — без отсева), ровно ОДИН инстанс (красный ящик)
//! отсечён при включении, гистерезис по кадрам работает на GPU, видимый
//! объект не тронут, финальная картинка окклюзией не меняется (отсечённое
//! было невидимо). PNG — в artifacts/.
//!
//! Прогон: `cargo run --bin occlusion_smoke` из корня репо.
//! Код возврата 0 — окклюзия работает, 1 — нет.

use glam::Vec3;
use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::{GiMode, World};
use graphon_render::snapshot::{OcclusionSettings, SsaoSettings};
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
/// Камера напротив стены: красный ящик (0.8, 0.5, −3) целиком в её
/// силуэте, синий (0, 4.0, −1) над верхней кромкой, в небе.
const EYE: [f32; 3] = [0.0, 1.6, 6.0];
const LOOK: [f32; 3] = [0.0, 1.2, 0.0];
/// Боковой ракурс: красный ящик ВИДЕН (сброс гистерезиса между фазами).
const EYE_SIDE: [f32; 3] = [6.0, 1.6, -3.0];
const LOOK_SIDE: [f32; 3] = [0.8, 0.5, -3.0];

const SCENE_YAML: &str = r#"
scene:
  version: 1
  name: 'Смоук: окклюзионный куллинг'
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
    sky: [0.35, 0.36, 0.38]
    sky_gain: 1.0
    ground: [0.30, 0.28, 0.26]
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
  name: Стена
  kind: mesh
  transform:
    pos: [0.0, 1.2, 0.0]
    scale: [6.0, 2.4, 0.2]
  mesh:
    source:
      path: procedural:cube
    material:
      albedo: [0.55, 0.55, 0.58]
      roughness: 0.85
      metalness: 0.0
- id: 3
  name: Ящик за стеной
  kind: mesh
  transform:
    pos: [0.8, 0.5, -3.0]
  mesh:
    source:
      path: procedural:cube
    material:
      albedo: [0.85, 0.25, 0.2]
      roughness: 0.7
      metalness: 0.0
- id: 4
  name: Ящик в небе
  kind: mesh
  transform:
    pos: [0.0, 4.0, -1.0]
    scale: [0.5, 0.5, 0.5]
  mesh:
    source:
      path: procedural:cube
    material:
      albedo: [0.2, 0.4, 0.9]
      roughness: 0.7
      metalness: 0.0
"#;

/// Рендер одного кадра. Порядок важен: сначала подбор флагов прошлого
/// кадра (смоку blocking допустим: poll в collect), потом extract с ними,
/// рендер, submit и старт новой копии readback. Возвращает (отсечено по
/// решению cs_cull в ЭТОМ кадре, число инстансов, выкинутых из CPU-бакетов
/// флагами ПРОШЛОГО кадра).
fn render_one(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target: &wgpu::TextureView,
) -> (u32, usize) {
    renderer.collect_occlusion_flags(device);
    world.occlusion_flags = renderer.occlusion_flags();
    let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    let commands = renderer.render(device, queue, &snapshot, target, (WIDTH, HEIGHT), false);
    queue.submit([commands]);
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    renderer.service_occlusion_flags(device, queue, true);
    let n = renderer.occlusion_stats(device, queue).unwrap_or(0);
    // Inspect the actual GPU compacted lists and dispatch args, never the CPU
    // estimate. Every live slot belongs to exactly one classification.
    let phase = renderer
        .occlusion_phase_readback(device, queue)
        .expect("phase diagnostic");
    let cap = (phase.len() - graphon_render::resources::CULL_PHASE_HEADER_WORDS as usize)
        / graphon_render::resources::CULL_PHASE_ARRAYS as usize;
    let live = snapshot.instances.len().min(cap);
    let early = phase[0] as usize;
    let candidates = phase[1] as usize;
    let outside = phase[3] as usize;
    assert_eq!(early + candidates + outside, live);
    assert_eq!(phase[1], n);
    assert_eq!(phase[2], 0);
    assert_eq!(&phase[4..7], &[phase[1].div_ceil(64), 1, 1]);
    let header = graphon_render::resources::CULL_PHASE_HEADER_WORDS as usize;
    let states = &phase[header + 2 * cap..header + 2 * cap + live];
    let mut seen = std::collections::HashSet::new();
    for (&index, expected) in phase[header..header + early].iter().map(|i| (i, 1)).chain(
        phase[header + cap..header + cap + candidates]
            .iter()
            .map(|i| (i, 2)),
    ) {
        assert!((index as usize) < live);
        assert!(seen.insert(index), "duplicate phase index {index}");
        assert_eq!(states[index as usize], expected);
    }
    assert_eq!(states.iter().filter(|&&s| s == 3).count(), outside);
    (n, renderer.occlusion_skipped())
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

fn capture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    target: &wgpu::Texture,
    buf: &wgpu::Buffer,
) -> Vec<u8> {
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
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buf.slice(..).map_async(wgpu::MapMode::Read, move |result| {
        tx.send(result).unwrap();
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let result = buf.slice(..).get_mapped_range().unwrap().to_vec();
    buf.unmap();
    result
}

fn assert_phase_partition(phase: &[u32], live: usize) {
    let cap = (phase.len() - graphon_render::resources::CULL_PHASE_HEADER_WORDS as usize)
        / graphon_render::resources::CULL_PHASE_ARRAYS as usize;
    let h = graphon_render::resources::CULL_PHASE_HEADER_WORDS as usize;
    let (early, candidates, recovered, outside) = (
        phase[0] as usize,
        phase[1] as usize,
        phase[2] as usize,
        phase[3] as usize,
    );
    assert_eq!(early + candidates + outside, live);
    assert_eq!(phase[4], (candidates as u32).div_ceil(64));
    let state = &phase[h + 2 * cap..h + 2 * cap + live];
    let mut seen = std::collections::HashSet::new();
    for &i in &phase[h..h + early] {
        assert!(seen.insert(i));
        assert_eq!(state[i as usize], 1);
    }
    for &i in &phase[h + cap..h + cap + candidates] {
        assert!(seen.insert(i));
        assert!(matches!(state[i as usize], 4 | 5));
    }
    let mut late = std::collections::HashSet::new();
    for &i in &phase[h + 4 * cap..h + 4 * cap + recovered] {
        assert!(late.insert(i));
        assert_eq!(state[i as usize], 4);
    }
    assert_eq!(state.iter().filter(|&&s| s == 4).count(), recovered);
    assert_eq!(
        state.iter().filter(|&&s| s == 5).count(),
        candidates - recovered
    );
    assert_eq!(state.iter().filter(|&&s| s == 3).count(), outside);
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let perf = std::env::var("GRAPHON_OCCLUSION_PERF").as_deref() == Ok("1");
    if perf {
        assert!(adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY));
        println!("adapter: {:?}", adapter.get_info());
    }
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("occlusion smoke"),
        required_features: if perf {
            wgpu::Features::TIMESTAMP_QUERY
        } else {
            wgpu::Features::empty()
        },
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    graphon_render::gpu_timer::set_gpu_timing(perf);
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
    // Только заполняющий свет, детерминированные кадры (как ssao_smoke).
    world.shadows_enabled = false;
    world.taa_enabled = false;
    world.gi_mode = GiMode::Off;
    world.ssao = SsaoSettings {
        enabled: false,
        ..SsaoSettings::default()
    };
    world.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));

    // Фаза 0 (гейт пирамиды): окклюзия включена с самого первого кадра
    // рендерера, но пирамида глубины ещё не валидна — отсва быть не должно
    // (иначе мусор/нули неинициализированной пирамиды дали бы ложный отсев
    // видимых объектов). Со второго кадра — ровно 1 решение (ящик за
    // стеной); фильтр бакетов сказывается ещё на кадр позже (лаг readback).
    world.occlusion = OcclusionSettings {
        enabled: true,
        frames: 1,
        early_prepass: true,
        ..OcclusionSettings::default()
    };
    let mut stats_0 = Vec::new();
    let mut skip_0 = Vec::new();
    for _ in 0..3 {
        let (n, s) = render_one(&mut world, &device, &queue, &mut renderer, &target_view);
        stats_0.push(n);
        skip_0.push(s);
    }

    // Фаза A: окклюзия выключена — решений нет, фильтр не применяется.
    world.occlusion.enabled = false;
    let mut stats_a = Vec::new();
    let mut skip_a = Vec::new();
    for _ in 0..3 {
        let (n, s) = render_one(&mut world, &device, &queue, &mut renderer, &target_view);
        stats_a.push(n);
        skip_a.push(s);
    }

    // Фаза C: боковой ракурс. Два прогрева — смена ракурса против пирамиды
    // прошлого вида даёт транзиент репроекции (ящик в прошлой пирамиде за
    // стеной); считаем кадры после осечки. Ящик виден — решений нет.
    world.set_free_camera(Vec3::from(EYE_SIDE), Vec3::from(LOOK_SIDE));
    world.occlusion.frames = 2;
    world.occlusion.enabled = true;
    for _ in 0..2 {
        render_one(&mut world, &device, &queue, &mut renderer, &target_view);
    }
    let (n_c, s_c) = render_one(&mut world, &device, &queue, &mut renderer, &target_view);

    // Фаза D: камера вернулась, порог 2 кадра. Прогревы гасят транзиент;
    // дальше n=1 < 2 → n=2 → отсев со второго счётного кадра, фильтр
    // бакетов — на кадр позже.
    world.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));
    for _ in 0..2 {
        render_one(&mut world, &device, &queue, &mut renderer, &target_view);
    }
    let mut stats_d = Vec::new();
    let mut skip_d = Vec::new();
    for _ in 0..2 {
        let (n, s) = render_one(&mut world, &device, &queue, &mut renderer, &target_view);
        stats_d.push(n);
        skip_d.push(s);
    }

    // Финальная картинка с окклюзией (порог 1) против эталона фазы A:
    // отсечённое было невидимо — кадры обязаны совпасть.
    world.occlusion.frames = 1;
    let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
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
    let (tx, rx) = std::sync::mpsc::channel();
    buf.slice(..).map_async(wgpu::MapMode::Read, move |result| {
        tx.send(result).expect("приёмник жив");
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("map failed");
    let img_on = buf.slice(..).get_mapped_range().expect("map").to_vec();
    buf.unmap();

    // Эталон без окклюзии (перерендер фазы A).
    world.occlusion.enabled = false;
    let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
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
    let (tx, rx) = std::sync::mpsc::channel();
    buf.slice(..).map_async(wgpu::MapMode::Read, move |result| {
        tx.send(result).expect("приёмник жив");
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("map failed");
    let img_off = buf.slice(..).get_mapped_range().expect("map").to_vec();
    buf.unmap();

    let out = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out).expect("artifacts/");
    write_png(&out.join("occlusion_on.png"), &img_on);
    write_png(&out.join("occlusion_off.png"), &img_off);

    // Пиксельная разница: TAA/шум выключены — кадры должны совпасть точно
    // (допуск на возможный dither композита).
    let diff_px = img_on
        .chunks_exact(4)
        .zip(img_off.chunks_exact(4))
        .filter(|(a, b)| {
            (a[0] as i32 - b[0] as i32).abs() > 2
                || (a[1] as i32 - b[1] as i32).abs() > 2
                || (a[2] as i32 - b[2] as i32).abs() > 2
        })
        .count();

    println!("фаза 0 (гейт, первый кадр рендерера): решения={stats_0:?} бакет-отсев={skip_0:?}");
    println!("фаза A (выкл): решения={stats_a:?} бакет-отсев={skip_a:?}");
    println!("фаза C (боковой ракурс): решения={n_c} бакет-отсев={s_c}");
    println!("фаза D (вкл, порог 2): решения={stats_d:?} бакет-отсев={skip_d:?}");
    println!("|вкл−выкл| пикселей (>2/255): {diff_px}");

    let ok = stats_0 == [0, 1, 1]
        // Фильтр бакетов на кадр позже решений (лаг readback флагов).
        && skip_0 == [0, 0, 1]
        // Выключено — ни решений, ни отсева.
        && stats_a == [0, 0, 0]
        && skip_a == [0, 0, 0]
        // Боковой ракурс после прогрева: ящик виден — всё чисто.
        && n_c == 0
        && s_c == 0
        // Гистерезис 2 после прогревов: отсев со второго счётного кадра,
        // фильтр бакетов — с третьего.
        && stats_d == [1, 1]
        && skip_d == [0, 1]
        && diff_px == 0;
    println!(
        "{}",
        if ok {
            "СМОК OK: Hi-Z окклюзия отсеивает ровно скрытое (решение GPU + фильтр бакетов), гистерезис и гейт пирамиды работают"
        } else {
            "СМОК ПРОВАЛЕН: окклюзия не работает как ожидалось"
        }
    );
    assert!(ok, "legacy smoke regression");
    // Run both the CPU-assigned material bucket and standard indirect paths.
    // Move only the wall: the red object is static, so its early test sees
    // the old occluder. Its late test must recover it in the SAME frame.
    for sectioned in [true, false] {
        world.occlusion.enabled = true;
        world.occlusion.two_phase = true;
        world.occlusion.frames = 1;
        let mut scene = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        scene.reset_history = false;
        scene.occlusion_flags = None;
        // Isolate visibility: procedural checker seams and SSR temporal
        // samples can change between otherwise identical frame renders.
        scene.ssr_enabled = false;
        scene.ssr_temporal_enabled = false;
        scene.fog_enabled = false;
        scene.post.auto_exposure = 0.0;
        scene.post.grain_intensity = 0.0;
        for inst in &mut scene.instances {
            inst.sectioned = sectioned;
            inst.material.checker = false;
        }
        let wall = scene
            .instances
            .iter()
            .position(|i| (i.model.w_axis.y - 1.2).abs() < 0.01 && i.model.w_axis.z.abs() < 0.01)
            .expect("wall");
        let red = scene
            .instances
            .iter()
            .position(|i| (i.model.w_axis.z + 3.0).abs() < 0.01)
            .expect("red");
        for _ in 0..3 {
            queue.submit([renderer.render(
                &device,
                &queue,
                &scene,
                &target_view,
                (WIDTH, HEIGHT),
                false,
            )]);
        }
        let phase = renderer
            .occlusion_phase_readback(&device, &queue)
            .expect("hidden phase");
        assert_phase_partition(&phase, scene.instances.len());
        assert_eq!(
            phase[12] != 0,
            sectioned,
            "camera graph slot count must match the draw path"
        );
        let h = graphon_render::resources::CULL_PHASE_HEADER_WORDS as usize;
        let cap = (phase.len() - graphon_render::resources::CULL_PHASE_HEADER_WORDS as usize)
            / graphon_render::resources::CULL_PHASE_ARRAYS as usize;
        assert_eq!(
            phase[h + 2 * cap + red],
            5,
            "red must be finally occluded, sectioned={sectioned}"
        );
        assert_eq!(renderer.occlusion_skipped(), 0);
        scene.instances[wall].model.w_axis.x += 20.0;
        queue.submit([renderer.render(
            &device,
            &queue,
            &scene,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        )]);
        let phase = renderer
            .occlusion_phase_readback(&device, &queue)
            .expect("recovery phase");
        assert_phase_partition(&phase, scene.instances.len());
        assert_eq!(
            phase[h + 2 * cap + red],
            4,
            "red must recover in same frame, sectioned={sectioned}"
        );
        assert_eq!(renderer.occlusion_skipped(), 0);
        let recovered = capture(&device, &queue, &target, &buf);
        // Same prepass and indirect backend, but no temporal rejects.
        // This isolates recovery from unrelated Z-prepass/legacy differences.
        scene.occlusion.frames = 10;
        queue.submit([renderer.render(
            &device,
            &queue,
            &scene,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        )]);
        let all_early = capture(&device, &queue, &target, &buf);
        let reference_phase = renderer.occlusion_phase_readback(&device, &queue).unwrap();
        assert_eq!(reference_phase[1], 0);
        scene.occlusion.enabled = false;
        queue.submit([renderer.render(
            &device,
            &queue,
            &scene,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        )]);
        let reference = capture(&device, &queue, &target, &buf);
        let diff = |a: &[u8], b: &[u8]| {
            a.chunks_exact(4)
                .zip(b.chunks_exact(4))
                .filter(|(a, b)| (0..3).any(|i| a[i].abs_diff(b[i]) > 2))
                .count()
        };
        let recovery_diff = diff(&recovered, &all_early);
        let off_diff = diff(&recovered, &reference);
        let prepass_diff = diff(&all_early, &reference);
        let max_delta = recovered
            .iter()
            .zip(&all_early)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        println!("two-phase sectioned={sectioned}: candidates={}, recovered={}, recovery_diff={recovery_diff}, off_diff={off_diff}, prepass_diff={prepass_diff}, max_delta={max_delta}", phase[1], phase[2]);
        write_png(
            &out.join(format!("occlusion_recovered_{sectioned}.png")),
            &recovered,
        );
        write_png(
            &out.join(format!("occlusion_all_early_{sectioned}.png")),
            &all_early,
        );
        write_png(
            &out.join(format!("occlusion_reference_{sectioned}.png")),
            &reference,
        );
        assert_eq!(
            recovery_diff, 0,
            "same-frame image parity with identical prepass"
        );

        // Re-establish a hidden receiver after the off frame. History reset
        // and a large camera cut must both fail open on their first frame,
        // without leaking stale indirect entries from the preceding frame.
        scene.occlusion.enabled = true;
        scene.occlusion.frames = 1;
        scene.instances[wall].model.w_axis.x -= 20.0;
        for _ in 0..3 {
            queue.submit([renderer.render(
                &device,
                &queue,
                &scene,
                &target_view,
                (WIDTH, HEIGHT),
                false,
            )]);
        }
        let hidden = renderer.occlusion_phase_readback(&device, &queue).unwrap();
        assert_phase_partition(&hidden, scene.instances.len());
        assert_eq!(hidden[h + 2 * cap + red], 5);

        scene.reset_history = true;
        queue.submit([renderer.render(
            &device,
            &queue,
            &scene,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        )]);
        let reset = renderer.occlusion_phase_readback(&device, &queue).unwrap();
        assert_phase_partition(&reset, scene.instances.len());
        assert_eq!(reset[1], 0, "history reset must not reject candidates");
        assert_eq!(reset[h + 2 * cap + red], 1);

        scene.reset_history = false;
        queue.submit([renderer.render(
            &device,
            &queue,
            &scene,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        )]);
        let warmed = renderer.occlusion_phase_readback(&device, &queue).unwrap();
        assert_phase_partition(&warmed, scene.instances.len());
        assert_eq!(warmed[h + 2 * cap + red], 5);

        // A bounded moving receiver remains eligible for same-frame culling.
        scene.instances[red].model.w_axis.x += 0.01;
        queue.submit([renderer.render(
            &device,
            &queue,
            &scene,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        )]);
        let moved = renderer.occlusion_phase_readback(&device, &queue).unwrap();
        assert_phase_partition(&moved, scene.instances.len());
        assert_eq!(moved[h + 2 * cap + red], 5, "bounded moving receiver");

        // Alpha Hashed now contributes only its phase-invariant opaque
        // core. This smoke wall has alpha=1 everywhere, so it remains a valid
        // stable occluder instead of being globally excluded by the mode bit.
        let saved_hash = scene.instances[wall].material.alpha_hashed;
        let saved_cutoff = scene.instances[wall].material.alpha_cutoff;
        scene.instances[wall].material.alpha_hashed = true;
        scene.instances[wall].material.alpha_cutoff = 0.5;
        queue.submit([renderer.render(
            &device,
            &queue,
            &scene,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        )]);
        let hashed = renderer.occlusion_phase_readback(&device, &queue).unwrap();
        assert_phase_partition(&hashed, scene.instances.len());
        assert_eq!(
            hashed[h + 2 * cap + red],
            5,
            "fully opaque hashed core must remain a stable occluder"
        );
        queue.submit([renderer.render(
            &device,
            &queue,
            &scene,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        )]);
        let history = renderer.occlusion_phase_readback(&device, &queue).unwrap();
        assert_phase_partition(&history, scene.instances.len());
        assert_eq!(
            history[h + 2 * cap + red],
            5,
            "conservative hashed depth must persist in history"
        );
        scene.instances[wall].material.alpha_hashed = saved_hash;
        scene.instances[wall].material.alpha_cutoff = saved_cutoff;

        world.set_free_camera(Vec3::from(EYE_SIDE), Vec3::from(LOOK_SIDE));
        scene.camera = world
            .extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR)
            .camera;
        queue.submit([renderer.render(
            &device,
            &queue,
            &scene,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        )]);
        let cut = renderer.occlusion_phase_readback(&device, &queue).unwrap();
        assert_phase_partition(&cut, scene.instances.len());
        assert_eq!(cut[1], 0, "camera cut must invalidate temporal rejection");
        assert_eq!(cut[h + 2 * cap + red], 1);

        world.set_free_camera(Vec3::from(EYE), Vec3::from(LOOK));
        println!("two-phase history reset/camera cut OK: sectioned={sectioned}");
    }
    println!("TWO PHASE SMOKE OK");
    if perf {
        let mut scene = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        scene.reset_history = false;
        scene.occlusion_flags = None;
        scene.camera_visibility.clear();
        scene.ssr_enabled = false;
        scene.ssr_temporal_enabled = false;
        scene.fog_enabled = false;
        scene.post.auto_exposure = 0.0;
        scene.post.grain_intensity = 0.0;
        scene.z_prepass_enabled = false;
        for inst in &mut scene.instances {
            inst.sectioned = false;
            inst.material.checker = false;
        }
        let template = scene
            .instances
            .iter()
            .find(|i| (i.model.w_axis.z + 3.0).abs() < 0.01)
            .unwrap()
            .clone();
        let base_len = scene.instances.len();
        let wall = scene
            .instances
            .iter()
            .position(|i| (i.model.w_axis.y - 1.2).abs() < 0.01 && i.model.w_axis.z.abs() < 0.01)
            .unwrap();
        let wall_model = scene.instances[wall].model;
        let stage_names = graphon_render::default_stages();
        for count in [1024_usize, 4096] {
            scene.instances.truncate(base_len);
            for i in 0..count {
                let mut inst = template.clone();
                inst.object_id = 1_000_000 + i as u64;
                let x = (i % 32) as f32 * 0.10 - 1.55;
                let y = ((i / 32) % 12) as f32 * 0.10 + 0.30;
                let z = -3.0 - (i / 384) as f32 * 0.14;
                inst.model = glam::Mat4::from_scale_rotation_translation(
                    Vec3::splat(0.09),
                    glam::Quat::IDENTITY,
                    Vec3::new(x, y, z),
                );
                inst.prev_model = inst.model;
                scene.instances.push(inst);
            }
            for open in [false, true] {
                scene.instances[wall].model = wall_model;
                if open {
                    scene.instances[wall].model.w_axis.x += 20.0;
                }
                scene.instances[wall].prev_model = scene.instances[wall].model;
                for (mode, enabled, two_phase) in [
                    ("off", false, false),
                    ("legacy", true, false),
                    ("two_phase", true, true),
                ] {
                    scene.occlusion = OcclusionSettings {
                        enabled,
                        two_phase,
                        early_prepass: two_phase,
                        frames: 1,
                        diagnostics: false,
                        ..Default::default()
                    };
                    let mut gpu = Vec::new();
                    let mut serial = Vec::new();
                    let mut stages = vec![0.0f32; stage_names.len()];
                    for frame in 0..24 {
                        let start = std::time::Instant::now();
                        queue.submit([renderer.render(
                            &device,
                            &queue,
                            &scene,
                            &target_view,
                            (WIDTH, HEIGHT),
                            false,
                        )]);
                        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                        renderer.service_gpu_timer(&device);
                        if let Some(r) = renderer.take_frame_report() {
                            let total: f32 = r.stages.iter().map(|s| s.gpu_ms).sum();
                            if frame >= 8 && total > 0.0 {
                                gpu.push(total as f64);
                                serial.push(elapsed);
                                for (sum, s) in stages.iter_mut().zip(r.stages.iter()) {
                                    *sum += s.gpu_ms;
                                }
                            }
                        }
                    }
                    assert!(!gpu.is_empty(), "no timestamp data");
                    let samples = gpu.len();
                    let p50 = |values: &mut Vec<f64>| {
                        values.sort_by(f64::total_cmp);
                        values[values.len() / 2]
                    };
                    let gpu_p50 = p50(&mut gpu);
                    let gpu_p95 =
                        gpu[((gpu.len() as f64 * 0.95).ceil() as usize).saturating_sub(1)];
                    let serial_p50 = p50(&mut serial);
                    let phase = renderer.occlusion_phase_readback(&device, &queue).unwrap();
                    println!("PERF count={count} open={open} mode={mode} samples={samples} GPU_p50={gpu_p50:.3} GPU_p95={gpu_p95:.3} serial_p50={serial_p50:.3} candidates={} recovered={}",phase[1],phase[2]);
                    for (stage, sum) in stage_names.iter().zip(stages.iter()) {
                        if stage.name.contains("cull")
                            || stage.name.contains("depth")
                            || stage.name == "gbuffer"
                        {
                            println!("  {} {:.3} ms", stage.name, sum / samples as f32);
                        }
                    }
                }
            }
        }
    }
    std::process::exit(0);
}
