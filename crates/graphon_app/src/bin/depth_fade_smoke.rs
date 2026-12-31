//! Headless-смоук SG-ноды «Затухание по глубине» (DepthFade) для
//! glass-графов: синий куб (constant-tint → tint, DepthFade → alpha,
//! «Смешение = Alpha») наполовину утоплен в земле.
//!
//! Проверки:
//! (а) нода активна: кадр с fade отличается от кадра с alpha = 1 в зоне
//!     контакта (синяя заливка растворена — проступает земля);
//! (б) силуэт вдали от контакта не тронут: верх куба бит-в-бит тот же;
//! (в) граф реально скомпилировался в glass-вариант: кадр без fade несёт
//!     сплошную синюю заливку (дефолтное стекло — рефракция, не плоский
//!     цвет; молчаливый фолбэк варианта ловится здесь);
//! (г) детерминизм: контрольная пара того же состояния — шум temporal-
//!     стека, толерансы метрик от него.
//!
//! Прогон: `cargo run -p graphon_app --bin depth_fade_smoke` из корня репо.

use std::path::Path;

use graphon_app::scene::{new_scene_id, SceneData, SceneMaterial, SceneObject};
use graphon_app::world::World;
use graphon_render::shader_graph::{
    SgBlend, SgKind, SgNode, SgNodeKind, SgRenderState, ShaderGraph, SG_VERSION,
};
use graphon_render::Renderer;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
/// uid-метка смока в старшем полубайте (как SG21e-метки sg_smoke — с
/// ассетскими fnv1a-uid не пересекается).
const GRAPH_UID: u64 = 0xFADE_0000_0000_0001;

/// Glass-граф смока: синий tint + DepthFade на альфу (blend = Alpha).
/// `with_fade = false` — альфа не подключена (дефолт 1.0): контрольный
/// кадр «фичи нет» тем же пайплайн-вариантом.
fn fade_graph(with_fade: bool) -> ShaderGraph {
    let mut nodes = vec![
        SgNode::new(
            1,
            [60.0, 80.0],
            SgNodeKind::ConstantColor {
                value: [0.15, 0.35, 0.9],
            },
        ),
        SgNode::new(3, [340.0, 80.0], SgNodeKind::GlassOutput),
    ];
    let mut edges = vec![graphon_render::shader_graph::SgEdge {
        from_node: 1,
        from_port: 0,
        to_node: 3,
        to_port: 0,
    }];
    if with_fade {
        nodes.push(SgNode::new(2, [60.0, 220.0], SgNodeKind::DepthFade));
        edges.push(graphon_render::shader_graph::SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 3,
            to_port: 1,
        });
    }
    ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Glass,
        name: "depth-fade-smoke".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes,
        edges,
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        subgraphs: Vec::new(),
        post_stage: Default::default(),
        render_state: SgRenderState {
            blend: SgBlend::Alpha,
            ..Default::default()
        },
        probe: None,
    }
}

fn pose(world: &mut World) {
    // Камера сверху (~45°): лучи бьют в землю круто — разница глубин вдоль
    // луча у контакта близка к перпендикулярной, полоса фейда широкая
    // (как в mesh_blend_smoke).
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
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("depth_fade readback"),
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

/// Маска «синий куб»: синий канал доминирует (земля-шахматка серая,
/// небо — нет: кадр сверху, неба в зоне силуэта нет).
fn blue_mask(rgba: &[u8]) -> Vec<bool> {
    rgba.chunks_exact(4)
        .map(|p| p[2] > 90 && p[2] as i32 > p[0] as i32 + 40 && p[2] as i32 > p[1] as i32 + 20)
        .collect()
}

/// Число пикселей маски в строках [y0, y1).
fn mask_in_rows(mask: &[bool], y0: usize, y1: usize) -> usize {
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
    let dir = std::path::Path::new("artifacts/depth_fade");
    std::fs::create_dir_all(dir).expect("artifacts/depth_fade");

    // ── Сцена: земля-шахматка из демо + синий glass-куб, утопленный на
    // 0.5 м (куб 2 м: центр 0.5 → низ на −0.5; зона фейда — нижняя треть
    // видимого силуэта). ──
    let mut scene = SceneData::demo();
    scene.name = "depth_fade".into();
    scene.decals.clear();
    scene.particles.clear();
    scene.instances.clear();
    scene.objects.retain(|o| o.name == "Пол");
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
        name: "fade-стекло".into(),
        mesh: "cube".into(),
        pos: [0.0, 0.5, 0.0],
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        scale: [2.0, 2.0, 2.0],
        material: SceneMaterial {
            albedo: [0.9, 0.9, 0.9],
            roughness: 0.4,
            ..Default::default()
        },
        transparent: true,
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
        .position(|o| o.name == "fade-стекло")
        .expect("fade-стекло в мире");

    // Назначение glass-графа: с 41b поверхностные слоты главенствуют —
    // лить и в объектный материал, и в материализованные surface_mats
    // (паттерн assign_object_shader из sg_smoke).
    world.shader_graphs.insert(GRAPH_UID, fade_graph(true));
    {
        let inst = &mut world.instances[idx].instance;
        inst.material.shader = GRAPH_UID;
        for sm in inst.surface_mats.values_mut() {
            sm.material.shader = GRAPH_UID;
        }
    }
    world.touch();

    // ── Рендер-харнесс (как mesh_blend_smoke). ──
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("depth_fade device"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("depth_fade target"),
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

    // Temporal-источники дрейфа гасим (как mesh_blend_smoke): иначе маска
    // плывёт от смены frame_index, а не от фичи.
    world.taa_enabled = false;
    world.dlaa_enabled = false;
    world.auto_exposure_enabled = false;
    world.gi_accum_enabled = false;
    world.ssr_enabled = false;
    world.fog_enabled = false;
    world.shadow_taa_enabled = false;

    // (1) fade вкл (DepthFade → alpha).
    pose(&mut world);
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

    // (2) fade выкл: тот же граф без ребра на альфу (дефолт 1.0) — тот же
    // uid, новый хэш графа → перекомпиляция варианта.
    world.shader_graphs.insert(GRAPH_UID, fade_graph(false));
    world.touch();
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
    // Контрольная пара того же состояния — собственный шум temporal-стека.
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

    // ── Метрики. Зоны по вертикали синего силуэта кадра fade_off (полный
    // куб): контакт — нижняя четверть строк, верх — верхняя четверть.
    // Метрика — diff-пиксели между кадрами (растворённая заливка меняет
    // цвет слабо — считать именно ИЗМЕНЕНИЯ, а не покрытие). ──
    let mask_off = blue_mask(&fade_off);
    let blue_total: usize = mask_off.iter().filter(|&&m| m).count();
    let rows: Vec<usize> = (0..HEIGHT as usize)
        .filter(|&y| mask_in_rows(&mask_off, y, y + 1) > 0)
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
    log::info!(
        "синяя заливка fade_off={blue_total} пикс; зоны: контакт diff={on_contact}, \
         верх diff={on_top}; шум={self_noise:.3}"
    );

    // (в) граф скомпилировался в glass-вариант: сплошная синяя заливка
    // (дефолтное стекло — рефракция сцены, плоского синего не даст).
    assert!(
        blue_total > 20_000,
        "glass-вариант не поднялся (нет синей заливки): {blue_total} пикс"
    );
    // (а) фейд активен и сидит в зоне контакта.
    assert!(
        on_contact > 1000,
        "зона контакта не растворена: diff={on_contact}"
    );
    // (б) верх силуэта не тронут (fade = 1 выше зоны — пиксели те же).
    assert!(
        on_top <= (on_contact / 20).max(64),
        "верх силуэта пострадал: diff={on_top} при контакте {on_contact}"
    );
    // (г) детерминизм: шум temporal-стека мал относительно эффекта.
    assert!(
        self_noise < 1.0,
        "temporal-стек не угаслен: шум {self_noise:.3}"
    );

    log::info!("depth_fade_smoke: OK; PNG — artifacts/depth_fade/");
}
