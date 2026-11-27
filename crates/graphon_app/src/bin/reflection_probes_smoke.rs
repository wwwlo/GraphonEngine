//! Headless-смок reflection-проб (план «аналог HDRP», Этап 4): сцена
//! ssr_fallback_smoke.ges (сфера и куб на полу, небо в фолбэке SSR).
//! ОДИН режим на процесс (по образу ssr_hiz_perf_smoke): последовательности
//! кадров в разных режимах обязаны совпадать бит-в-бит, поэтому каждый
//! режим стартует с чистого renderer'а и одинакового числа кадров.
//!
//! Режимы (GRAPHON_RP_MODE):
//!   off   — пробы выключены (дефолт мира);
//!   empty — включены, нод проб нет (паритет с off обязан быть бит-в-бит:
//!           слот захвата −1, параметры нулевые — gi_apply добавляет
//!           вектор-ноль, фолбэк домножает небо на 1.0);
//!   on    — включены, проба GRAPHON_PROBE=x,y,z,radius,blend,intensity
//!           (этап Г: GRAPHON_PROBE_OBJMODE=off|simple гасит/якорит пробы
//!           на первом инстансе сцены)
//!           (дефолт 0,1.5,2,25): небо-фолбэк в объёме пробы гасится,
//!           gi_apply добавляет радианс захваченной пробы — средняя
//!           разница люмы полосы пола против off.raw печатается и
//!           сверяется с порогом.
//!
//! Вывод строкой `RESULT mode md5=<hex> floor_diff=<f32>` (floor_diff —
//! только в режиме on, при наличии artifacts/refl_probe_off.raw).
//! Прогон всех трёх: см. scripts-образец в конце файла / RENDER_PIPELINE.md.
//! Код 0 — режим отработал (в on — ещё и эффект выше порога).

use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::World;
use graphon_render::Renderer;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
/// Поза как у ssr_fallback_smoke: пол в нижней части кадра.
const EYE: [f32; 3] = [6.0, 3.0, 6.0];
const LOOK: [f32; 3] = [-2.4, 1.0, 0.9];
/// Кадры перед захватом: проба rolling (одна за кадр), одна проба в
/// списке — захват каждый кадр, к первому кадру готова.
const FRAMES: usize = 8;
/// Порог средней разницы люмы полосы пола (0..255) в режиме on.
const FLOOR_DIFF_MIN: f32 = 1.0;

fn md5_hex(data: &[u8]) -> String {
    // Строгий побайтовый отпечаток без зависимостей: двойной FNV по
    // 3.6-МБ кадру — для равенства хэшей достаточно (коллизии двух
    // конкретных кадров на практике исключены).
    let mut h1 = 0xcbf29ce484222325u64;
    let mut h2 = 0x9e3779b97f4a7c15u64;
    for (i, b) in data.iter().enumerate() {
        h1 ^= *b as u64;
        h1 = h1.wrapping_mul(0x100000001b3);
        h2 ^= (*b as u64).wrapping_add(i as u64);
        h2 = h2.rotate_left(5).wrapping_mul(0x100000001b3);
    }
    format!("{h1:016x}{h2:016x}")
}

/// Средняя модуля разницы люмы по нижней полосе кадра (BGRA8).
fn floor_luma_diff(a: &[u8], b: &[u8]) -> f32 {
    let y0 = HEIGHT as usize * 3 / 4;
    let mut sum = 0.0f64;
    let mut n = 0u64;
    for y in y0..HEIGHT as usize {
        for x in 0..WIDTH as usize {
            let o = (y * WIDTH as usize + x) * 4;
            let la = 0.114 * a[o] as f64 + 0.587 * a[o + 1] as f64 + 0.299 * a[o + 2] as f64;
            let lb = 0.114 * b[o] as f64 + 0.587 * b[o + 1] as f64 + 0.299 * b[o + 2] as f64;
            sum += (la - lb).abs();
            n += 1;
        }
    }
    (sum / n.max(1) as f64) as f32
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

/// Opt-in проверка Sample Reflection Probe: весь непрямой specular идёт из
/// графа, engine-side gi_apply гасится через custom_lighting=2.
fn install_reflection_graph(world: &mut World) -> bool {
    if std::env::var("GRAPHON_SG_PROBE_NODES").as_deref() != Ok("1") {
        return false;
    }
    use graphon_render::shader_graph::{SgEdge, SgNode, SgNodeKind, ShaderGraph};
    let mut graph = ShaderGraph::new_surface("smoke sample reflection probe");
    graph.nodes = vec![
        SgNode::new(1, [360.0, 160.0], SgNodeKind::SurfaceOutput),
        SgNode::new(2, [40.0, 160.0], SgNodeKind::SampleReflectionProbe),
    ];
    graph.edges = vec![SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 1,
        to_port: 3,
    }];
    graph.nodes[0]
        .defaults
        .insert("custom_lighting".into(), "2.0".into());
    let uid = 0x7fff_0000_0000_0012;
    world.shader_graphs.insert(uid, graph);
    for object in &mut world.instances {
        object.instance.material.shader = uid;
        for surface in object.instance.surface_mats.values_mut() {
            surface.material.shader = uid;
        }
    }
    world.ssr_enabled = false;
    true
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let mode = std::env::var("GRAPHON_RP_MODE").unwrap_or_else(|_| "off".into());
    if !matches!(mode.as_str(), "off" | "empty" | "on" | "bake") {
        eprintln!("GRAPHON_RP_MODE должен быть off|empty|on|bake, got {mode}");
        std::process::exit(2);
    }

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("reflection probes smoke"),
        required_features: wgpu::Features::empty(),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("reflection probes smoke target"),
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
        label: Some("reflection probes smoke readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let reg = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let ges = std::fs::read_to_string(format!("{ASSETS_ROOT}/scenes/ssr_fallback_smoke.ges"))
        .expect("прочитать ssr_fallback_smoke.ges");
    let scene = SceneData::from_ges_str(&ges, &reg).expect("сцена ssr_fallback_smoke.ges");
    let mut world = World::from_scene_in(&scene, &reg);
    world.set_free_camera(glam::Vec3::from(EYE), glam::Vec3::from(LOOK));
    world.ssr_enabled = true;
    world.env_spec_enabled = true;
    let graph_mode = install_reflection_graph(&mut world);
    // Пробы — ноды иерархии (план «отражения объектами сцены»): сцена
    // могла принести свои (и мигрированные легаси) — смок управляет
    // списком сам.
    world.reflection_probe_nodes.clear();
    let mut push_probe = |world: &mut World, x: f32, y: f32, z: f32, r: f32, b: f32, i: f32| {
        let local = glam::Mat4::from_translation(glam::vec3(x, y, z));
        world
            .reflection_probe_nodes
            .push(graphon_app::world::ReflectionProbeNode {
                id: 9_000_000 + world.reflection_probe_nodes.len() as u64,
                name: "Проба смока".into(),
                local,
                transform: local,
                radius: r,
                blend_distance: b,
                intensity: i,
                ..Default::default()
            });
        world.recompute_hierarchy();
    };
    match mode.as_str() {
        "off" => {
            world.reflection_probes_enabled = false;
        }
        "empty" => {
            world.reflection_probes_enabled = true;
        }
        // Этап В: бейк кубмапы пробы (форс-слот рендера) → тело .gecube
        // (round-trip кодека в памяти) → та же проба в режиме Baked:
        // сцена статична — кадр обязан совпасть бит-в-бит с realtime «on».
        "bake" => {
            world.reflection_probes_enabled = true;
            push_probe(&mut world, 0.0, 1.5, 2.0, 25.0, 2.0, 1.0);
        }
        _ => {
            world.reflection_probes_enabled = true;
            let mut parsed = false;
            if let Ok(v) = std::env::var("GRAPHON_PROBE") {
                for spec in v.split(';') {
                    let nums: Vec<f32> = spec
                        .split(',')
                        .filter_map(|s| s.trim().parse::<f32>().ok())
                        .collect();
                    if nums.len() >= 3 {
                        push_probe(
                            &mut world,
                            nums[0],
                            nums[1],
                            nums[2],
                            nums.get(3).copied().unwrap_or(25.0),
                            nums.get(4).copied().unwrap_or(2.0),
                            nums.get(5).copied().unwrap_or(1.0),
                        );
                        parsed = true;
                    }
                }
            }
            if !parsed {
                push_probe(&mut world, 0.0, 1.5, 2.0, 25.0, 2.0, 1.0);
            }
            // Этап Б: бокс-форма пробы (GRAPHON_PROBE_SHAPE=box). Полуразмеры/
            // смещение — GRAPHON_PROBE_BOX=hx,hy,bz[,ox,oy,oz] (дефолт
            // 4×2×4 вокруг точки захвата); GRAPHON_PROBE_BOXPROJ=1 — box
            // projection (параллакс).
            if std::env::var("GRAPHON_PROBE_SHAPE").as_deref() == Ok("box") {
                // Дефолт — бокс на всю сцену (покрытие полосы пола как у
                // сферы r=25 — тот же порог floor_diff).
                let mut he = [25.0f32, 25.0, 25.0];
                let mut off = [0.0f32; 3];
                if let Ok(v) = std::env::var("GRAPHON_PROBE_BOX") {
                    let nums: Vec<f32> = v
                        .split(',')
                        .filter_map(|s| s.trim().parse::<f32>().ok())
                        .collect();
                    for (i, n) in nums.iter().take(3).enumerate() {
                        he[i] = *n;
                    }
                    for (i, n) in nums.iter().skip(3).take(3).enumerate() {
                        off[i] = *n;
                    }
                }
                let proj = std::env::var("GRAPHON_PROBE_BOXPROJ").as_deref() == Ok("1");
                for v in &mut world.reflection_probe_nodes {
                    v.shape = graphon_render::snapshot::ProbeShape::Box;
                    v.box_half_extents = glam::Vec3::from_array(he);
                    v.box_offset = glam::Vec3::from_array(off);
                    v.box_projection = proj;
                }
                world.recompute_hierarchy();
            }
        }
    }
    // Этап Г: per-object режим на первом инстансе сцены.
    if let Ok(m) = std::env::var("GRAPHON_PROBE_OBJMODE") {
        let o = &mut world.instances[0];
        match m.as_str() {
            "off" => o.instance.reflection_probes = graphon_app::world::ReflectionProbeUsage::Off,
            // Simple без якоря = Blend (якорь вне активного списка).
            "simple" => {
                o.instance.reflection_probes = graphon_app::world::ReflectionProbeUsage::Simple
            }
            other => {
                eprintln!("GRAPHON_PROBE_OBJMODE: off|simple, got {other}");
                std::process::exit(2);
            }
        }
    }

    let mut frame = Vec::new();
    // Бейк (этап В): первый кадр с форс-слотом 0, readback после submit,
    // дальше — проба в режиме Baked (куб из «ассета» в карте мира).
    let (bake_tx, bake_rx) = std::sync::mpsc::channel();
    if mode == "bake" {
        renderer.request_probe_bake(0, bake_tx);
    }
    for i in 0..FRAMES {
        if mode == "bake" && i == 1 {
            let body = bake_rx
                .recv()
                .expect("ответ бейка")
                .expect("readback бейка");
            // Кодек .gecube: запись→чтение в памяти (файл не пишем —
            // smoke не мусорит в assets/).
            let file = graphon_app::probes::write_gecube(&body).expect("write gecube");
            let body = graphon_app::probes::read_gecube(&file)
                .expect("read gecube")
                .to_vec();
            let node = &mut world.reflection_probe_nodes[0];
            node.mode = graphon_app::world::ProbeMode::Baked;
            node.baked_rel = Some("probes/_smoke.gecube".into());
            world
                .reflection_probe_baked
                .insert(node.id, std::sync::Arc::new(body));
        }
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let commands = renderer.render(
            &device,
            &queue,
            &snapshot,
            &target_view,
            (WIDTH, HEIGHT),
            false,
        );
        queue.submit([commands]);
        renderer.service_probe_bake(&device, &queue);
    }
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &target,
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
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |r| tx.send(r).expect("жив"));
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("map failed");
    frame = readback.slice(..).get_mapped_range().expect("map").to_vec();
    readback.unmap();

    let dir = std::path::Path::new("artifacts");
    let _ = std::fs::create_dir_all(dir);
    let stem = if graph_mode {
        "refl_probe_graph"
    } else {
        "refl_probe"
    };
    write_png(&dir.join(format!("{stem}_{mode}.png")), &frame);
    let off_name = format!("{stem}_off.raw");
    if mode == "off" {
        std::fs::write(dir.join(&off_name), &frame).expect("raw off");
    }

    let hash = md5_hex(&frame);
    if mode == "on" || mode == "bake" {
        let off = std::fs::read(dir.join(&off_name)).expect("off.raw (сначала прогон off)");
        let diff = floor_luma_diff(&off, &frame);
        println!("RESULT {mode} md5={hash} floor_diff={diff:.3}");
        if mode == "bake" {
            // Бит-паритет запечённой и realtime-пробы на статичной сцене.
            // on.raw не пишется — md5 сверяет запуск bake с запуском on
            // по artifacts/refl_probe_on.png не годится (PNG re-encode) —
            // полагаемся на RESULT-строки соседних прогонов.
            log::warn!("bake: сверка md5 с режимом on — вручную по RESULT");
        }
        if diff < FLOOR_DIFF_MIN {
            eprintln!("ЭФФЕКТ НЕ ВИДЕН: разница пола {diff:.3} < {FLOOR_DIFF_MIN}");
            std::process::exit(1);
        }
    } else {
        println!("RESULT {mode} md5={hash}");
    }
}
