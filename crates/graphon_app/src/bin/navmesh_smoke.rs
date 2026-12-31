//! Смоук навмеша (этап 55): запекание из статики демо-сцены → агент с
//! шаблоном behaviors/patrol.geb ходит по путям в Play → оверлей сетки +
//! окно «Навмеш» поверх 3D-кадра. Каждый шаг — ассерты + итоговый
//! composite PNG в artifacts/navmesh_smoke.png (судить по нему, не по
//! debug-вью).
//!
//! Прогон: `cargo run -p graphon_app --bin navmesh_smoke` из корня репо.

use std::sync::mpsc;

use graphon_app::editor::EditorSession;
use graphon_app::world::World;
use graphon_render::Renderer;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // ── Шаг 1: сцена — пол демо статикой + препятствие по центру + агент
    // с шаблоном patrol.geb (пин-понг −6,−6 ↔ 6,6 через препятствие). ──
    let mut scene = graphon_app::scene::SceneData::demo();
    let floor = scene
        .objects
        .iter()
        .position(|o| o.name == "Пол")
        .expect("в демо-сцене есть «Пол»");
    scene.objects[floor].physics = Some(graphon_app::scene::GesPhysics {
        body: graphon_app::scene::GesBodyKind::Static,
        collider: graphon_app::scene::GesColliderKind::Box,
        mass: 1.0,
        ..Default::default()
    });
    scene.objects.push(graphon_app::scene::SceneObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        lod_override: None,
        refl_probes: String::new(),
        refl_probe_anchor: None,
        id: 410,
        name: "Препятствие".into(),
        mesh: "cube".into(),
        pos: [0.0, 0.75, 0.0],
        script_params: Default::default(),
        behavior_graph: Vec::new(),
        enabled: true,
        animation: None,
        animation_nla: None,
        animation_machine: None,
        skeleton: None,
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        scale: [1.5, 1.5, 1.5],
        material: graphon_app::scene::SceneMaterial {
            sg_params: Default::default(),
            params: Default::default(),
            material: None,
            alpha_cutoff: 0.0,
            forward: false,
            alpha_hashed: false,
            fade_distance: 0.0,
            albedo: [0.8, 0.6, 0.2],
            roughness: 0.6,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            sss_gain: 1.0,
            ior: 1.5,
            glass_depth: true,
            cull: Default::default(),
            texture: None,
            texture_normal: None,
            texture_mr: None,
            texture_emissive: None,
            texture_height: None,
            tess: None,
            shader: None,
        },
        transparent: false,
        cast_shadows: true,
        physics: Some(graphon_app::scene::GesPhysics {
            body: graphon_app::scene::GesBodyKind::Static,
            collider: graphon_app::scene::GesColliderKind::Box,
            mass: 1.0,
            ..Default::default()
        }),
        ragdoll: false,
        surfaces: Vec::new(),
        parent: None,
        tags: Vec::new(),
        layer: 0,

        canvas: None,
    });
    scene.objects.push(graphon_app::scene::SceneObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        lod_override: None,
        refl_probes: String::new(),
        refl_probe_anchor: None,
        id: 411,
        name: "Агент".into(),
        mesh: "cube".into(),
        pos: [-6.0, 1.0, -6.0],
        script_params: Default::default(),
        behavior_graph: vec!["behaviors/patrol.geb".into()],
        enabled: true,
        animation: None,
        animation_nla: None,
        animation_machine: None,
        skeleton: None,
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        scale: [0.5, 0.5, 0.5],
        material: graphon_app::scene::SceneMaterial {
            sg_params: Default::default(),
            params: Default::default(),
            material: None,
            alpha_cutoff: 0.0,
            forward: false,
            alpha_hashed: false,
            fade_distance: 0.0,
            albedo: [0.2, 0.8, 0.4],
            roughness: 0.5,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            sss_gain: 1.0,
            ior: 1.5,
            glass_depth: true,
            cull: Default::default(),
            texture: None,
            texture_normal: None,
            texture_mr: None,
            texture_emissive: None,
            texture_height: None,
            tess: None,
            shader: None,
        },
        transparent: false,
        cast_shadows: true,
        physics: None,
        ragdoll: false,
        surfaces: Vec::new(),
        parent: None,
        tags: Vec::new(),
        layer: 0,

        canvas: None,
    });
    let mut world = World::from_scene(&scene);
    log::info!(
        "шаг 1 ок: сцена собрана, объектов {}",
        world.instances.len()
    );

    // ── Шаг 2: запекание из статики сцены (collect → bake → set). ──
    let tris = world.collect_static_triangles();
    assert!(
        !tris.is_empty(),
        "статика собралась: пол + препятствие дают треугольники"
    );
    let nav = graphon_app::nav::bake(&tris, &graphon_app::nav::NavBakeConfig::default())
        .expect("запекание навмеша");
    assert!(
        nav.walkable_cells() > 500,
        "ячеек: {}",
        nav.walkable_cells()
    );
    assert!(nav.island_count >= 1, "островов: {}", nav.island_count);
    world.set_navmesh(nav, "nav/smoke.genav".into());
    // Полимеш Recast: полигонов в разы меньше ячеек (план этапа B).
    let cells = world.navmesh.as_ref().unwrap().walkable_cells();
    let polys = world.navmesh.as_ref().unwrap().face_count();
    assert!(
        polys * 4 <= cells,
        "полимеш компактен: {polys} полигонов vs {cells} ячеек"
    );
    assert!(
        polys <= 32,
        "фиксированная сцена не должна деградировать в веер: {polys} полигонов"
    );
    // Путь вокруг препятствия существует (эрозия не съела коридоры).
    let p = world.nav_find_path(glam::vec3(-6.0, 0.0, -6.0), glam::vec3(6.0, 0.0, 6.0));
    assert!(p.is_some(), "путь агента через зал существует");
    assert_eq!(
        world.navmesh_rel.as_deref(),
        Some("nav/smoke.genav"),
        "сетка привязана к сцене (rel-путь для .ges)"
    );
    log::info!(
        "шаг 2 ок: сетка запечена, ячеек {}, полигонов {}, островов {}",
        cells,
        polys,
        world.navmesh.as_ref().unwrap().island_count,
    );

    // ── Шаг 3: Play — агент с patrol.geb ходит по сетке. ──
    let agent = world
        .instances
        .iter()
        .position(|o| o.name == "Агент")
        .expect("агент в мире");
    let agent_id = world.instances[agent].id;
    let start = world.instances[agent].instance.transform.w_axis.truncate();
    world.start_play();
    let frames: u32 = std::env::var("GRAPHON_SMOKE_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(900);
    for _ in 0..frames {
        world.update(1.0 / 60.0);
    }
    let pos = world
        .instances
        .iter()
        .find(|o| o.id == agent_id)
        .and_then(|o| {
            let m = o.instance.transform;
            Some(glam::vec3(m.w_axis.x, m.w_axis.y, m.w_axis.z))
        })
        .expect("позиция агента в Play");
    world.stop_play();
    let moved = ((pos.x - start.x).powi(2) + (pos.z - start.z).powi(2)).sqrt();
    assert!(
        moved > 3.0,
        "агент патрулирует: от старта ушёл на {moved:.2} м (позиция {pos:?})"
    );
    log::info!("шаг 3 ок: агент ушёл от старта на {moved:.2} м");

    // ── GPU-окружение (по образцу curve_smoke). ──
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("navmesh_smoke device"),
        required_features: wgpu::Features::empty(),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("navmesh_smoke target"),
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

    // ── Шаг 4: 3D-кадр (финальная картинка). ──
    world.update(1.0 / 60.0);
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
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");

    // ── Шаг 5: egui-пас — оверлей сетки (первыми шейпами корневого
    // слоя) + док окна «Навмеш»; композит поверх 3D без очистки. ──
    let mut egui_renderer =
        egui_wgpu::Renderer::new(&device, format, egui_wgpu::RendererOptions::default());
    let ctx = egui::Context::default();
    let mut session = graphon_app::editor::test_session();
    session.navmesh_window_open = true;
    session.navmesh_window_docked = true;
    // Первый кадр греет атлас шрифта; второй — рабочий.
    let mut texts = Vec::new();
    let mut mesh_shapes = 0usize;
    for _ in 0..2 {
        let (t, clipped, deltas, meshes) = run_overlay(&ctx, &mut world, &mut session);
        apply_deltas(&device, &queue, &mut egui_renderer, deltas);
        texts = t;
        mesh_shapes = meshes;
        draw_egui_over(&device, &queue, &mut egui_renderer, &target_view, clipped);
    }
    for needle in ["Радиус агента", "Запечь", "Ячейка"] {
        assert!(
            texts.iter().any(|t| t.contains(needle)),
            "окно «Навмеш»: «{needle}» пропало: {texts:?}"
        );
    }
    assert!(
        mesh_shapes > 0,
        "оверлей сетки рисует заливку/границы ({mesh_shapes} mesh-шейпов)"
    );
    log::info!("шаг 5 ок: оверлей ({mesh_shapes} mesh-шейпов) + окно «Навмеш»");

    // ── Шаг 6: readback — итоговый composite PNG. ──
    let rgba = read_rgba(&device, &queue, &target);
    let lit = rgba
        .chunks_exact(4)
        .filter(|px| px[0] as u32 + px[1] as u32 + px[2] as u32 > 60)
        .count();
    assert!(lit > 10_000, "кадр не пустой: освещённых пикселей {lit}");
    save_png("navmesh_smoke", &rgba);
    log::info!("шаг 6 ок: artifacts/navmesh_smoke.png, освещённых пикселей {lit}");
}

/// Прогон egui-кадра: оверлей (как в frame.rs — до панелей) + док окна
/// «Навмеш». Возвращает тексты, примитивы, дельты и число mesh-шейпов
/// (заливка островов + границы — пакетные меши оверлея).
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
        // Оверлей — ПЕРВЫМИ шейпами корневого слоя (до панелей).
        graphon_app::editor::navmesh_overlay::navmesh_overlay_ui(ctx, world, session);
        egui::CentralPanel::default()
            .frame(egui::Frame::default().fill(egui::Color32::TRANSPARENT))
            .show(ctx, |ui| {
                graphon_app::navmesh_window::docked_ui(ui, world, session);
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
    let meshes = full
        .shapes
        .iter()
        .filter(|c| matches!(c.shape, egui::epaint::Shape::Mesh(_)))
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
        label: Some("navmesh_smoke egui"),
    });
    let user_cmds = egui_renderer.update_buffers(device, queue, &mut encoder, &clipped, &screen);
    let mut rpass = encoder
        .begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("navmesh_smoke egui"),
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

/// Readback target → RGBA (по образцу curve_smoke).
fn read_rgba(device: &wgpu::Device, queue: &wgpu::Queue, target: &wgpu::Texture) -> Vec<u8> {
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("navmesh_smoke readback"),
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
    rx.recv().expect("map callback").expect("map failed");
    let data = readback.slice(..).get_mapped_range().expect("map failed");
    let mut rgba = data.to_vec();
    drop(data);
    readback.unmap();
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2); // BGRA → RGBA
    }
    rgba
}

fn save_png(name: &str, rgba: &[u8]) {
    let out_dir = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out_dir).expect("artifacts/");
    let path = out_dir.join(format!("{name}.png"));
    let file = std::fs::File::create(&path).expect("создать файл");
    let mut png_enc = png::Encoder::new(std::io::BufWriter::new(file), WIDTH, HEIGHT);
    png_enc.set_color(png::ColorType::Rgba);
    png_enc.set_depth(png::BitDepth::Eight);
    png_enc
        .write_header()
        .expect("png header")
        .write_image_data(rgba)
        .expect("png данные");
    log::info!("saved {}", path.display());
}
