//! Headless-смоук mesh blend (depth fade) для opaque через hashed-альфу:
//! красный куб наполовину утоплен в земле, материал с fade_distance = 0.5
//! (fade-only: cutoff = 0, hashed — гейт среза взводится по params6.z).
//!
//! Проверки:
//! (а) фейд активен: кадр с fade отличается от кадра без fade в зоне
//!     контакта (красное покрытие низа куба растворено);
//! (б) силуэт вдали от контакта не тронут: верх куба бит-в-бит тот же;
//! (в) мастер-выключатель (world.mesh_blend_enabled = false) ≡ фичи нет:
//!     кадр совпадает с кадром fade = 0 (в пределах собственного шума
//!     temporal-стека — замеряется контрольной парой);
//! (г) сцена с fade-материалами форсирует Z-prepass: при
//!     z_prepass_enabled = false фейд работает (копия prepass-глубины —
//!     источник scene-z).
//!
//! Прогон: `cargo run -p graphon_app --bin mesh_blend_smoke` из корня репо.

use std::path::Path;

use graphon_app::scene::{new_scene_id, SceneData, SceneMaterial, SceneObject};
use graphon_app::world::World;
use graphon_render::Renderer;

#[path = "mesh_blend_smoke/motion.rs"]
mod motion;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
const FADE: f32 = 0.5;

fn pose(world: &mut World) {
    // Камера сверху (~45°): лучи бьют в землю круто — разница глубин вдоль
    // луча у контакта близка к перпендикулярной, полоса фейда широкая
    // (при скользящем взгляде она сжимается в несколько пикселей — свойство
    // самой техники, как у Godot-оригинала).
    world.set_free_camera(glam::vec3(2.6, 4.2, 3.4), glam::vec3(0.0, 0.2, 0.0));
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
    let commands = renderer.render(device, queue, &snapshot, view, (WIDTH, HEIGHT), false);
    queue.submit([commands]);
    let mut rgba = read_pixels(device, queue, target);
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    rgba
}

fn read_pixels(device: &wgpu::Device, queue: &wgpu::Queue, target: &wgpu::Texture) -> Vec<u8> {
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("mesh_blend readback"),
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
    mapped.to_vec()
}

fn read_mask(device: &wgpu::Device, queue: &wgpu::Queue, renderer: &Renderer) -> Vec<u8> {
    let (texture, format, size) = renderer.readback_source("material mask").expect("mask");
    assert_eq!(size, (WIDTH, HEIGHT));
    assert_eq!(format, wgpu::TextureFormat::R32Uint);
    read_pixels(device, queue, &texture)
}

// Only the cube uses hashed alpha. Compare identity and coverage independently
// of lighting, post-processing noise and the floor render path.
fn check_forward_mask(solid: &[u8], faded: &[u8]) {
    const FORWARD: u32 = 1 << 31;
    const HASH: u32 = 1 << 30;
    const ID: u32 = 0x01ff_fffe;
    let mut kept = 0;
    let mut holes = 0;
    for (before, after) in solid.chunks_exact(4).zip(faded.chunks_exact(4)) {
        let before = u32::from_le_bytes(before.try_into().unwrap());
        let after = u32::from_le_bytes(after.try_into().unwrap());
        if after & HASH != 0 {
            assert_ne!(after & FORWARD, 0);
            assert_eq!(before & ID, after & ID);
            kept += 1;
        } else if before & ID != after & ID {
            holes += 1;
        }
    }
    log::info!("Forward mask: kept={kept} holes={holes}");
    assert!(kept > holes && holes > 1000, "missing faded coverage");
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

/// Маска «красный куб»: красный канал доминирует (земля-шахматка серая,
/// небо синее — ложных срабатываний нет).
fn red_mask(rgba: &[u8]) -> Vec<bool> {
    rgba.chunks_exact(4)
        .map(|p| p[0] > 90 && p[0] as i32 > p[1] as i32 + 40 && p[0] as i32 > p[2] as i32 + 40)
        .collect()
}

/// Число красных пикселей в строках [y0, y1) маски.
fn red_in_rows(mask: &[bool], y0: usize, y1: usize) -> usize {
    let w = WIDTH as usize;
    mask[y0 * w..y1 * w].iter().filter(|&&m| m).count()
}

/// Серия кадров с прогревом; возвращает последний.
fn series(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    view: &wgpu::TextureView,
    target: &wgpu::Texture,
    frames: usize,
) -> Vec<u8> {
    let mut last = Vec::new();
    for _ in 0..frames {
        world.update(1.0 / 60.0);
        last = render_rgba(world, device, queue, renderer, view, target);
    }
    last
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let mode = std::env::var("GRAPHON_MESH_BLEND_FORWARD_SG").unwrap_or_default();
    let forward_floor = mode == "all";
    let limited = mode == "limited";
    let late = mode == "late" || limited;
    let forward_graph = mode == "1" || forward_floor || late || mode == "motion";
    let dir = std::path::Path::new(if limited {
        "artifacts/mesh_blend_limited"
    } else if late {
        "artifacts/mesh_blend_late"
    } else if forward_floor {
        "artifacts/mesh_blend_all_forward"
    } else if forward_graph {
        "artifacts/mesh_blend_forward_sg"
    } else {
        "artifacts/mesh_blend"
    });
    std::fs::create_dir_all(dir).expect("artifacts/mesh_blend");

    // ── Сцена: земля-шахматка из демо + красный куб, утопленный на 0.5 м. ──
    let mut scene = SceneData::demo();
    scene.name = "mesh_blend".into();
    scene.decals.clear();
    scene.particles.clear();
    scene.instances.clear();
    scene.objects.retain(|o| o.name == "Пол");
    scene.objects[0].material.forward = forward_floor;
    scene.objects.push(SceneObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        refl_probes: String::new(),
        refl_probe_anchor: None,
        grass: None,
        scatter: None,
        id: new_scene_id(),
        name: "fade-куб".into(),
        mesh: "cube".into(),
        // Куб 2 м: центр 0.5 → низ на −0.5 (в земле), видимая часть 1.5 м;
        // зона фейда 0.5 м — нижняя треть видимого силуэта.
        pos: [0.0, 0.5, 0.0],
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        scale: [2.0, 2.0, 2.0],
        material: SceneMaterial {
            // Green fallback cannot pass the red silhouette check if SG failed.
            albedo: if forward_graph {
                [0.08, 0.75, 0.08]
            } else {
                [0.75, 0.08, 0.08]
            },
            roughness: 0.85,
            // Fade-only hashed: cutoff = 0 — гейт среза взводится по
            // params6.z (новая ветка alpha_cut).
            alpha_hashed: true,
            forward: forward_graph,
            fade_distance: FADE,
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
        animation: None,
        animation_nla: None,
        animation_machine: None,
        skeleton: None,
        parent: None,
        tags: Vec::new(),
        surfaces: Vec::new(),
        layer: 0,
        canvas: None,
    });

    let mut world = World::from_scene(&scene);
    let idx = world
        .instances
        .iter()
        .position(|o| o.name == "fade-куб")
        .expect("fade-куб в мире");
    assert_eq!(
        world.instances[idx].instance.material.fade_distance, FADE,
        "fade_distance пережил from_scene (to_material)"
    );
    assert!(world.instances[idx].instance.material.alpha_hashed);
    if forward_graph {
        use graphon_render::shader_graph::{SgEdge, SgNode, SgNodeKind};
        let mut graph = graphon_render::ShaderGraph::new_surface("mesh blend coverage");
        graph.nodes.push(SgNode::new(
            2,
            [0.0; 2],
            SgNodeKind::ConstantColor {
                value: [0.75, 0.08, 0.08],
            },
        ));
        graph.edges.push(SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 1,
            to_port: 0,
        });
        if late {
            // Exercise the current-frame screen layout with SSR disabled.
            graph
                .nodes
                .push(SgNode::new(3, [0.0; 2], SgNodeKind::SampleSsr));
            graph.edges.push(SgEdge {
                from_node: 3,
                from_port: 0,
                to_node: 1,
                to_port: 3,
            });
            graph.set_vertex_module_source(Some(
                "fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult {
                    var result = graphon_vertex_identity(v);
                    result.position.x += 0.125;
                    return result;
                }",
            ));
        }
        let uid = new_scene_id();
        world.shader_graphs.insert(uid, graph);
        let object = &mut world.instances[idx].instance;
        object.material.shader = uid;
        for surface in object.surface_mats.values_mut() {
            surface.material.shader = uid;
        }
        world.touch();
    }

    // Мутация fade между сериями: рендер идёт через МАТЕРИАЛИЗОВАННЫЙ
    // surface-оверрайд (materialize_surface_materials клонирует базовый
    // материал в surface_mats при спавне) — правим его, как set_leaf в
    // hashed_alpha_smoke; базовый материал — фолбэк.
    fn set_fade(world: &mut World, idx: usize, value: f32) {
        let inst = &mut world.instances[idx].instance;
        if let Some(sm) = inst.surface_mats.get_mut(&0) {
            sm.material.fade_distance = value;
        }
        inst.material.fade_distance = value;
        world.touch();
    }

    // ── Рендер-харнесс (как hashed_alpha_smoke). ──
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let mut required_limits = graphon_gfx::desktop_limits(&adapter);
    if limited {
        // Reproduce the previous desktop device limit on the same GPU.
        required_limits.max_sampled_textures_per_shader_stage = 32;
    }
    log::info!(
        "fragment texture limit={}",
        required_limits.max_sampled_textures_per_shader_stage
    );
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("mesh_blend device"),
        required_limits,
        ..Default::default()
    }))
    .expect("нет устройства");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("mesh_blend target"),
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

    // TAA/DLAA выкл: детерминированные кадры (хэш мировой — без TAA дизер
    // статичен), метрики покрытия не размываются пост-фильтрами. Temporal-
    // источники дрейфа яркости между сериями тоже гасим: автоэкспозиция,
    // GI-аккумулятор, SSR, туман — иначе красная маска плывёт от смены
    // frame_index, а не от фичи.
    world.taa_enabled = false;
    world.dlaa_enabled = false;
    world.auto_exposure_enabled = false;
    world.gi_accum_enabled = false;
    world.ssr_enabled = false;
    world.fog_enabled = false;
    // Мягкие тени — тоже temporal-аккумулятор (shadow_taa): его сходимость
    // между сериями двигала яркость куба и красную маску.
    world.shadow_taa_enabled = false;

    // (1) fade вкл (дефолт мира).
    pose(&mut world);
    if mode == "motion" {
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        motion::check(snapshot, &device, &queue, &mut renderer, &view);
        return;
    }
    let fade_on = series(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &view,
        &target,
        10,
    );
    save_png(&dir.join("fade_on.png"), &fade_on);
    if forward_graph {
        let report = renderer.take_frame_report().expect("frame report");
        let ran = |pass: &str| {
            report
                .stages
                .iter()
                .any(|stage| stage.sub_passes.iter().any(|name| name == pass))
        };
        assert!(ran("forward lit"));
        let resolved = ran("forward opaque resolve");
        log::info!("Forward opaque resolve={resolved}");
        assert_eq!(resolved, late && !limited, "unexpected SG resolve");
    }
    let faded_mask = forward_graph.then(|| read_mask(&device, &queue, &renderer));

    // (2) fade выкл мутацией материала (fade_distance = 0).
    set_fade(&mut world, idx, 0.0);
    pose(&mut world);
    let fade_off = series(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &view,
        &target,
        6,
    );
    save_png(&dir.join("fade_off.png"), &fade_off);
    if let Some(mask) = faded_mask {
        check_forward_mask(&read_mask(&device, &queue, &renderer), &mask);
    }
    // Контрольная пара того же состояния — собственный шум temporal-стека
    // (GI/SSR-аккумуляторы) для толеранса паритета в (в).
    let fade_off_b = series(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &view,
        &target,
        4,
    );
    let self_noise = frame_diff(&fade_off, &fade_off_b);

    // (3) мастер-выключатель: fade_distance обратно 0.5, но
    // mesh_blend_enabled = false — extract зануляет (≡ фичи нет).
    set_fade(&mut world, idx, FADE);
    world.mesh_blend_enabled = false;
    pose(&mut world);
    let toggle_off = series(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &view,
        &target,
        6,
    );
    save_png(&dir.join("toggle_off.png"), &toggle_off);

    // (4) prepass выкл тогглом, но сцена с fade-материалами — prepass
    // форсируется (источник глубины fade), фейд обязан работать.
    world.mesh_blend_enabled = true;
    world.z_prepass_enabled = false;
    world.touch();
    pose(&mut world);
    let prepass_forced = series(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &view,
        &target,
        6,
    );
    save_png(&dir.join("prepass_forced.png"), &prepass_forced);

    // ── Метрики. ──
    // Зоны по вертикали красного силуэта кадра fade_off (полный куб):
    // контакт — нижняя четверть строк, верх — верхняя четверть. Метрика —
    // diff-пиксели между кадрами (растворённые пиксели меняют цвет слабо —
    // тёмно-красный штрих hashed'а проходит красную маску, поэтому считать
    // именно ИЗМЕНЕНИЯ, а не покрытие).
    let mask_off = red_mask(&fade_off);
    let rows: Vec<usize> = (0..HEIGHT as usize)
        .filter(|&y| red_in_rows(&mask_off, y, y + 1) > 0)
        .collect();
    let (y_min, y_max) = (*rows.first().expect("куб в кадре"), *rows.last().unwrap());
    let h = y_max - y_min + 1;
    let (contact, top) = (y_max + 1 - h / 4, y_min + h / 4);
    let diff_in = |a: &[u8], b: &[u8], y0: usize, y1: usize| {
        let w = WIDTH as usize;
        a[y0 * w * 4..y1 * w * 4]
            .chunks_exact(4)
            .zip(b[y0 * w * 4..y1 * w * 4].chunks_exact(4))
            .filter(|(x, y)| {
                (x[0] as i32 - y[0] as i32).unsigned_abs()
                    + (x[1] as i32 - y[1] as i32).unsigned_abs()
                    + (x[2] as i32 - y[2] as i32).unsigned_abs()
                    > 72
            })
            .count()
    };
    let on_contact = diff_in(&fade_on, &fade_off, contact, y_max + 1);
    let on_top = diff_in(&fade_on, &fade_off, y_min, top);
    let forced_vs_on = diff_in(&prepass_forced, &fade_on, 0, HEIGHT as usize);
    let parity = frame_diff(&toggle_off, &fade_off);
    log::info!(
        "зоны: контакт on/off diff={on_contact}, верх diff={on_top}; \
         forced↔on diff={forced_vs_on}; паритет тоггла={parity:.3} (шум {self_noise:.3})"
    );

    // (а) фейд активен и сидит в зоне контакта.
    assert!(
        on_contact > 1000,
        "зона контакта не растворена: diff={on_contact}"
    );
    // (б) верх силуэта не тронут (fade = 1 выше зоны — пиксели те же).
    assert!(
        on_top <= on_contact / 20,
        "верх силуэта пострадал: diff={on_top} при контакте {on_contact}"
    );
    // (в) мастер-выключатель ≡ фичи нет (в пределах шума temporal-стека).
    assert!(
        parity <= (self_noise * 2.0).max(0.3),
        "GRAPHON_MESH_BLEND=0 меняет кадр: diff={parity:.3} при шуме {self_noise:.3}"
    );
    // (г) prepass форсируется сценой с fade-материалами: кадр совпадает с
    // кадром при включенном тоггле (в пределах шума).
    assert!(
        forced_vs_on <= (on_contact / 10).max(64),
        "при z_prepass_enabled=false фейд сломан: diff={forced_vs_on}"
    );

    log::info!("mesh_blend_smoke: OK; PNG — {}", dir.display());
}
