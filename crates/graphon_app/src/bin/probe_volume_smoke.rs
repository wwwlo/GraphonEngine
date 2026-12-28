//! Смоук объёмов световых проб (APV этап 2, мультивольюмы + этап 4, боксы
//! плотности): бейк из
//! статики демо-сцены (GPU-трассировка по мировому BVH) → ДВА перекрывающихся
//! вольюма (проверка uniform-таблицы meta + SH-атласа + кроссфейда на стыке
//! в probes.wgsl) → бейк с exclusion-боксом (вставки гасятся) → рендер в
//! режиме GI «объём проб» (gi_trace сэмплит объёмы) → оверлей проб + секция
//! «Объём проб» узла «Мир» поверх 3D-кадра.
//! Каждый шаг — ассерты + итоговый composite PNG в
//! artifacts/probe_volume_smoke.png (судить по нему, не по debug-вью).
//! Математику весов кроссфейда покрывают юнит-зеркала в graphon_render
//! (probe.rs), здесь — функциональность GPU-пути (таблица/атлас/шейдер).
//!
//! Прогон: `cargo run -p graphon_app --bin probe_volume_smoke` из корня репо.

use std::sync::mpsc;

use graphon_app::editor::EditorSession;
use graphon_app::world::{GiMode, World};
use graphon_render::Renderer;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;

/// Opt-in проверка Sample Irradiance: albedo × APV идёт в emissive, весь
/// engine-side свет/GI гасится через custom_lighting=2.
fn install_irradiance_graph(world: &mut World) -> bool {
    if std::env::var("GRAPHON_SG_PROBE_NODES").as_deref() != Ok("1") {
        return false;
    }
    use graphon_render::shader_graph::{SgEdge, SgNode, SgNodeKind, ShaderGraph};
    let edge = |from_node, from_port, to_node, to_port| SgEdge {
        from_node,
        from_port,
        to_node,
        to_port,
    };
    let mut graph = ShaderGraph::new_surface("smoke sample irradiance");
    graph.nodes = vec![
        SgNode::new(1, [520.0, 160.0], SgNodeKind::SurfaceOutput),
        SgNode::new(2, [20.0, 40.0], SgNodeKind::ObjectAlbedo),
        SgNode::new(3, [20.0, 220.0], SgNodeKind::SampleIrradiance),
        SgNode::new(4, [280.0, 160.0], SgNodeKind::Multiply),
    ];
    graph.edges = vec![edge(2, 0, 4, 0), edge(3, 0, 4, 1), edge(4, 0, 1, 3)];
    graph.nodes[0]
        .defaults
        .insert("custom_lighting".into(), "2.0".into());
    let uid = 0x7fff_0000_0000_0011;
    world.shader_graphs.insert(uid, graph);
    for object in &mut world.instances {
        object.instance.material.shader = uid;
        for surface in object.instance.surface_mats.values_mut() {
            surface.material.shader = uid;
        }
    }
    true
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // ── Шаг 1: сцена — демо; объём сетки по габаритам статики. ──
    let scene = graphon_app::scene::SceneData::demo();
    let mut world = World::from_scene(&scene);
    let (tris, albedos, emissives) = world.collect_render_triangles();
    assert!(
        !tris.is_empty(),
        "статика для бейка собрана (demo): {} треугольников",
        tris.len()
    );
    let volume = auto_volume(&tris);
    log::info!(
        "шаг 1 ок: {} треугольников, объём {:?} ({}×{}×{})",
        tris.len(),
        volume.size,
        volume.resolution[0],
        volume.resolution[1],
        volume.resolution[2]
    );

    // ── Шаг 2: GPU-бейк (собственное устройство, как у рендера кадра). ──
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("probe_volume_smoke device"),
        required_features: wgpu::Features::empty(),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");
    eprintln!("DBG: device ok");
    let env = bake_env(&world);
    let config = graphon_app::probes::ProbeBakeConfig {
        rays_per_probe: std::env::var("SMOKE_RAYS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(64),
        bounce: std::env::var("SMOKE_BOUNCE").as_deref() != Ok("0"),
        // Адаптивные брики (этап 3) по умолчанию; SMOKE_FLAT=1 — равномерная.
        adaptive: std::env::var("SMOKE_FLAT").as_deref() != Ok("1"),
    };
    eprintln!("DBG: bake start");
    let (bricks, stats) = graphon_app::probes::bake(
        &device,
        &queue,
        &tris,
        &albedos,
        &emissives,
        &env,
        &volume,
        &config,
        1.0,
        &[],
        None,
    )
    .expect("бейк объёма проб");
    eprintln!("DBG: bake done");
    assert_eq!(
        bricks.iter().map(|b| b.probe_count()).sum::<usize>(),
        stats.probes
    );
    assert!(stats.valid > 0, "валидные пробы есть: {stats:?}");
    if config.adaptive {
        assert!(
            stats.bricks >= 2,
            "адаптивный бейк даёт вставки (база + уточнения): {stats:?}"
        );
    }
    // Солнце демо-сцены светит: SH верхних проб базового кирпича ненулевой.
    let base = &bricks[0];
    let top_y = base.dims[1] as usize - 1;
    let mut sh_energy = 0.0f32;
    for z in 0..base.dims[2] as usize {
        for x in 0..base.dims[0] as usize {
            let i = base.index(x as u32, (top_y - 1) as u32, z as u32);
            for k in 0..27 {
                sh_energy += base.sh[i * 27 + k].abs();
            }
        }
    }
    assert!(
        sh_energy > 1.0,
        "запечённый SH несёт свет (солнце+небо): энергия {sh_energy}"
    );
    log::info!(
        "шаг 2 ок: бейк {} мс, кирпичей {} ({} проб, валидных {}), энергия SH {sh_energy:.2}",
        stats.millis,
        stats.bricks,
        stats.probes,
        stats.valid
    );

    // ── Шаг 2b: exclusion-бокс на весь объём гасит вставки (этап 4). ──
    let exclusion = graphon_app::scene::ProbeDensityBox {
        min: [
            volume.center[0] - volume.size[0],
            volume.center[1] - volume.size[1],
            volume.center[2] - volume.size[2],
        ],
        max: [
            volume.center[0] + volume.size[0],
            volume.center[1] + volume.size[1],
            volume.center[2] + volume.size[2],
        ],
        mul: 0.0,
    };
    let (bricks_x, stats_x) = graphon_app::probes::bake(
        &device,
        &queue,
        &tris,
        &albedos,
        &emissives,
        &env,
        &volume,
        &config,
        1.0,
        &[exclusion],
        None,
    )
    .expect("бейк с exclusion-боксом");
    assert_eq!(
        bricks_x.iter().map(|b| b.probe_count()).sum::<usize>(),
        stats_x.probes
    );
    if config.adaptive {
        assert_eq!(
            stats_x.bricks, 1,
            "exclusion на весь объём: только базовая сетка: {stats_x:?}"
        );
        assert!(
            stats_x.probes < stats.probes,
            "exclusion уменьшает число проб: {} vs {}",
            stats_x.probes,
            stats.probes
        );
    }
    log::info!(
        "шаг 2b ок: exclusion-бокс — кирпичей {} ({} проб) против {} ({} проб)",
        stats_x.bricks,
        stats_x.probes,
        stats.bricks,
        stats.probes
    );

    // ── Шаг 3: мир с запечёнными вольюмами + режим GI «объём проб». ──
    eprintln!("DBG: renderer new");
    world
        .probe_volumes
        .push(graphon_app::world::probe_volume::ProbeVolumeRuntime {
            name: "Смоук A".to_string(),
            volume,
            bake: config,
            density: 1.0,
            density_boxes: Vec::new(),
            bricks: Vec::new(),
            rel: None,
        });
    world.set_probe_volume(0, bricks, "probes/smoke_a.gepv".to_string());
    // Второй вольюм — тот же бокс, сдвинутый на 60% ширины вправо: области
    // перекрытия (кроссфейд) и уникальные B (проверка sh_offset атласа).
    let mut volume_b = volume;
    volume_b.center[0] += volume.size[0] * 0.6;
    let (bricks_b, stats_b) = graphon_app::probes::bake(
        &device,
        &queue,
        &tris,
        &albedos,
        &emissives,
        &env,
        &volume_b,
        &config,
        1.0,
        &[],
        None,
    )
    .expect("бейк вольюма B");
    world
        .probe_volumes
        .push(graphon_app::world::probe_volume::ProbeVolumeRuntime {
            name: "Смоук B".to_string(),
            volume: volume_b,
            bake: config,
            density: 1.0,
            density_boxes: vec![graphon_app::scene::ProbeDensityBox {
                min: [
                    volume_b.center[0] - 3.0,
                    volume_b.center[1] - 3.0,
                    volume_b.center[2] - 3.0,
                ],
                max: [
                    volume_b.center[0] + 3.0,
                    volume_b.center[1] + 3.0,
                    volume_b.center[2] + 3.0,
                ],
                mul: 2.0,
            }],
            bricks: Vec::new(),
            rel: None,
        });
    world.set_probe_volume(1, bricks_b, "probes/smoke_b.gepv".to_string());
    world.gi_mode = GiMode::ProbeVolume;
    assert!(matches!(world.gi_mode, GiMode::ProbeVolume));
    assert_eq!(world.probe_volumes.len(), 2);
    log::info!(
        "шаг 3 ок: два вольюма (B: проб {}, валидных {})",
        stats_b.probes,
        stats_b.valid
    );

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("probe_volume_smoke target"),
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
    let graph_mode = install_irradiance_graph(&mut world);

    // ── Шаг 4: 3D-кадры (первый греет/сбрасывает накопители, второй —
    // рабочий; накопление SSRTGI-конвейера в probe-режиме статично). ──
    world.update(1.0 / 60.0);
    let mut commands = renderer.render(
        &device,
        &queue,
        &world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR),
        &target_view,
        (WIDTH, HEIGHT),
        false,
    );
    queue.submit([commands]);
    world.update(1.0 / 60.0);
    commands = renderer.render(
        &device,
        &queue,
        &world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR),
        &target_view,
        (WIDTH, HEIGHT),
        false,
    );
    queue.submit([commands]);
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");

    if graph_mode {
        let on = read_rgba(&device, &queue, &target);
        save_png("probe_graph_irradiance_on", &on);
        world.probe_volumes.clear();
        for _ in 0..2 {
            world.update(1.0 / 60.0);
            let commands = renderer.render(
                &device,
                &queue,
                &world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR),
                &target_view,
                (WIDTH, HEIGHT),
                false,
            );
            queue.submit([commands]);
        }
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        let off = read_rgba(&device, &queue, &target);
        save_png("probe_graph_irradiance_off", &off);
        let sum: u64 = on
            .chunks_exact(4)
            .zip(off.chunks_exact(4))
            .map(|(a, b)| (0..3).map(|i| a[i].abs_diff(b[i]) as u64).sum::<u64>())
            .sum();
        let diff = sum as f64 / (WIDTH * HEIGHT * 3) as f64;
        assert!(
            diff > 0.5,
            "Sample Irradiance не меняет финальный кадр: {diff}"
        );
        log::info!("Sample Irradiance OK: mean |RGBA on-off| = {diff:.3}");
        return;
    }

    // ── Шаг 5: egui-пас — оверлей проб + секция «Объём проб» узла «Мир». ──
    let mut egui_renderer =
        egui_wgpu::Renderer::new(&device, format, egui_wgpu::RendererOptions::default());
    let ctx = egui::Context::default();
    let mut session = graphon_app::editor::test_session();
    let mut texts = Vec::new();
    let mut mesh_shapes = 0usize;
    for _ in 0..2 {
        let (t, clipped, deltas, meshes) = run_overlay(&ctx, &mut world, &mut session);
        apply_deltas(&device, &queue, &mut egui_renderer, deltas);
        texts = t;
        mesh_shapes = meshes;
        draw_egui_over(&device, &queue, &mut egui_renderer, &target_view, clipped);
    }
    for needle in [
        "Отскок непрямого света",
        "Лучей на пробу",
        "Запечь",
        "Разрешение",
    ] {
        assert!(
            texts.iter().any(|t| t.contains(needle)),
            "секция «Объём проб»: «{needle}» пропала: {texts:?}"
        );
    }
    assert!(
        mesh_shapes > 0,
        "оверлей проб рисует точки/каркас ({mesh_shapes} mesh-шейпов)"
    );
    log::info!("шаг 5 ок: оверлей ({mesh_shapes} mesh-шейпов) + секция «Объём проб»");

    // ── Шаг 6: readback — итоговый composite PNG. ──
    let rgba = read_rgba(&device, &queue, &target);
    let lit = rgba
        .chunks_exact(4)
        .filter(|px| px[0] as u32 + px[1] as u32 + px[2] as u32 > 60)
        .count();
    assert!(lit > 10_000, "кадр не пустой: освещённых пикселей {lit}");
    save_png("probe_volume_smoke", &rgba);
    log::info!("шаг 6 ок: artifacts/probe_volume_smoke.png, освещённых пикселей {lit}");
}

/// Автобокс сетки по статике (тот же алгоритм, что кнопка окна).
fn auto_volume(tris: &[[glam::Vec3; 3]]) -> graphon_app::scene::SceneProbeVolume {
    let mut min = glam::Vec3::splat(f32::INFINITY);
    let mut max = glam::Vec3::splat(f32::NEG_INFINITY);
    for tri in tris {
        for v in tri {
            min = min.min(*v);
            max = max.max(*v);
        }
    }
    let pad = 2.0f32;
    graphon_app::scene::SceneProbeVolume {
        center: ((min + max) * 0.5).to_array(),
        size: ((max - min) + glam::Vec3::splat(pad * 2.0))
            .max(glam::Vec3::splat(4.0))
            .to_array(),
        resolution: [
            std::env::var("SMOKE_NX")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(16),
            std::env::var("SMOKE_NY")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(8),
            std::env::var("SMOKE_NZ")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(16),
        ],
    }
}

/// Световая среда бейка (солнце + точечные демо-сцены).
fn bake_env(world: &World) -> graphon_app::probes::BakeEnv {
    let sun = (world.sun.intensity > 0.0).then(|| {
        (
            world.sun.dir_to_light.to_array(),
            (world.sun.color * world.sun.intensity).to_array(),
        )
    });
    let lights = world
        .lights
        .iter()
        .map(|l| graphon_app::probes::BakeLight {
            pos: l.transform.transform_point3(glam::Vec3::ZERO).to_array(),
            radius: l.radius,
            color: (l.color * l.intensity * l.pulse).to_array(),
        })
        .collect();
    graphon_app::probes::BakeEnv {
        sun,
        lights,
        ..Default::default()
    }
}

/// Прогон egui-кадра: оверлей проб + секция «Объём проб».
fn run_overlay(
    ctx: &egui::Context,
    world: &mut World,
    session: &mut EditorSession,
) -> (
    Vec<String>,
    Vec<egui::ClippedPrimitive>,
    egui::TexturesDelta,
    usize,
) {
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(WIDTH as f32, HEIGHT as f32),
    ));
    let full = ctx.run_ui(raw, |ctx| {
        graphon_app::editor::probe_overlay::probe_overlay_ui(ctx, world, session);
        egui::CentralPanel::default()
            .frame(egui::Frame::default().fill(egui::Color32::TRANSPARENT))
            .show(ctx, |ui| {
                graphon_app::probe_panel::probe_section_ui(ui, world, session);
            });
    });
    let texts = full
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
            _ => None,
        })
        .collect();
    // Оверлей рисует примитивами (Line/Circle) + панели — пакетных Mesh
    // может не быть; считаем всю геометрию (исключая чистый текст).
    let meshes = full
        .shapes
        .iter()
        .filter(|c| !matches!(c.shape, egui::epaint::Shape::Text(_)))
        .count();
    let clipped = ctx.tessellate(full.shapes, full.pixels_per_point);
    (texts, clipped, full.textures_delta, meshes)
}

fn apply_deltas(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    egui_renderer: &mut egui_wgpu::Renderer,
    mut deltas: egui::TexturesDelta,
) {
    for (id, ds) in &deltas.set {
        for d in ds {
            egui_renderer.update_texture(device, queue, *id, d);
        }
    }
    deltas.clear();
}

/// Рисует egui-кадр ПОВЕРХ target (LoadOp::Load — композит с 3D-кадром).
fn draw_egui_over(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    egui_renderer: &mut egui_wgpu::Renderer,
    target_view: &wgpu::TextureView,
    clipped: Vec<egui::ClippedPrimitive>,
) {
    let screen = egui_wgpu::ScreenDescriptor {
        size_in_pixels: [WIDTH, HEIGHT],
        pixels_per_point: 1.0,
    };
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("probe_volume_smoke egui"),
    });
    let user_cmds = egui_renderer.update_buffers(device, queue, &mut encoder, &clipped, &screen);
    let mut rpass = encoder
        .begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("probe_volume_smoke egui"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        })
        .forget_lifetime();
    egui_renderer.render(&mut rpass, &clipped, &screen);
    drop(rpass);
    let mut cmds = user_cmds;
    cmds.push(encoder.finish());
    queue.submit(cmds);
}

/// Readback target → RGBA (по образцу navmesh_smoke).
fn read_rgba(device: &wgpu::Device, queue: &wgpu::Queue, target: &wgpu::Texture) -> Vec<u8> {
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("probe_volume_smoke readback"),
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

/// PNG в artifacts/<name>.png (по образцу navmesh_smoke).
fn save_png(name: &str, rgba: &[u8]) {
    use png::Encoder;
    let dir = std::path::Path::new("artifacts");
    std::fs::create_dir_all(dir).expect("artifacts/");
    let file = std::fs::File::create(dir.join(format!("{name}.png"))).expect("png create");
    let mut enc = Encoder::new(file, WIDTH, HEIGHT);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("png header");
    writer.write_image_data(rgba).expect("png data");
}
