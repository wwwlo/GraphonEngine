//! Headless-смоук содержимого зеркала planar-отражений (план доработки
//! отражений, Этап 8): в зеркало теперь рисуются SG surface-варианты
//! (graph_draws) и непрозрачный forward-путь (forward_graph_draws) — раньше
//! оба списка пропускались (v1, только дефолтные deferred-бакеты).
//!
//! Метрика: финальный вид, нижняя водная полоса (y 0.55–0.98) — там вода
//! показывает зеркало. Новые объекты помечены цветом: SG-куб — зелёный
//! альбедо, forward-сфера — оранжевый с эмиссией. Считаем пиксели, где
//! маркер-цвет есть в фазе B (файл-сцена с новыми объектами), но нет в
//! фазе A (inline-база без них): зелёный-excess — SG-путь в зеркале,
//! оранжевый-excess — forward-путь. Заодно страж feedback-рекурсии: граф
//! SG-куба содержит ноду PlanarReflection — шейдер, рисующий В зеркало,
//! получает обнулённые PlanarParams (иначе валидация wgpu роняла бы прогон).
//!
//! Прогон: `cargo run --bin planar_mirror_content_smoke` из корня репо.
//! Код 0 — оба маркера видны в отражении, 1 — нет.

use std::sync::mpsc;

use graphon_app::asset_ids::{AssetRegistry, ASSETS_ROOT};
use graphon_app::scene::SceneData;
use graphon_app::world::World;
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
const EYE: [f32; 3] = [6.0, 3.0, 6.0];
const LOOK: [f32; 3] = [-2.4, 1.0, 0.9];
/// Водная полоса финального вида (доли кадра): отражения живут там.
const WATER_BAND: (f32, f32) = (0.55, 0.98);
/// Маркер-пороги по каналам (PNG RGB).
const GREEN_MARGIN: i32 = 25;
const ORANGE_R_OVER_B: i32 = 40;
const ORANGE_R_OVER_G: i32 = 10;
/// Минимум маркер-пикселей «есть в B, нет в A» для признания пути живым.
const MIN_MARKER_PX: u64 = 150;

/// Базовая сцена — три исходных объекта planar_smoke (inline, без файла).
const SCENE_BASE_YAML: &str = r#"
scene:
  version: 1
  name: 'planar mirror content: base'
settings:
  camera:
    orbit_radius: 9.5
    height: 4.4
    target: [0.0, 0.9, 0.0]
  sun:
    dir: [0.5, 0.487, 0.716]
    color: [1.0, 0.94, 0.86]
    intensity: 8.0
  ambient:
    sky: [0.34, 0.46, 0.66]
    sky_gain: 0.12
    ground: [0.32, 0.26, 0.2]
    ground_gain: 0.08
nodes:
- id: 1
  name: Voda
  kind: mesh
  transform:
    scale: [40.0, 1.0, 40.0]
  mesh:
    source:
      path: procedural:plane
    transparent: false
    material:
      albedo: [0.7, 0.7, 0.7]
      roughness: 0.1
      metalness: 0.0
      emissive: 0.0
      checker: false
      transmission: 0.0
      ior: 1.5
      shader:
        uid: 11700889205914912383
        path: shader_graphs/planar_smoke.gsg
- id: 2
  name: Sfera
  kind: mesh
  transform:
    pos: [-2.4, 1.0, 0.9]
  mesh:
    source:
      path: procedural:sphere
    transparent: false
    material:
      albedo: [0.95, 0.93, 0.9]
      roughness: 0.1
      metalness: 1.0
      emissive: 0.0
      checker: false
      transmission: 0.0
      ior: 1.5
- id: 3
  name: Kub
  kind: mesh
  transform:
    pos: [5.0, 2.5, -6.0]
    scale: [3.0, 3.0, 3.0]
  mesh:
    source:
      path: procedural:cube
    transparent: false
    material:
      albedo: [0.9, 0.06, 0.05]
      roughness: 0.5
      metalness: 0.0
      emissive: 4.0
      checker: false
      transmission: 0.0
      ior: 1.5
"#;

/// Маркер-пиксели «есть в кадре b, но не в a» в водной полосе.
/// Буфер BGRA. Возврат: (зелёный-excess, оранжевый-excess).
fn marker_excess(a: &[u8], b: &[u8]) -> (u64, u64) {
    let (by0, by1) = WATER_BAND;
    let y0 = (by0 * HEIGHT as f32) as usize;
    let y1 = (by1 * HEIGHT as f32) as usize;
    // BGRA: [0]=B, [1]=G, [2]=R.
    let is_green = |px: &[u8]| px[1] as i32 - px[2] as i32 > GREEN_MARGIN;
    let is_orange = |px: &[u8]| {
        px[2] as i32 - px[0] as i32 > ORANGE_R_OVER_B
            && px[2] as i32 - px[1] as i32 > ORANGE_R_OVER_G
    };
    let mut green = 0u64;
    let mut orange = 0u64;
    for y in y0..y1.min(HEIGHT as usize) {
        for x in 0..WIDTH as usize {
            let i = (y * WIDTH as usize + x) * 4;
            let pa = &a[i..i + 4];
            let pb = &b[i..i + 4];
            if is_green(pb) && !is_green(pa) {
                green += 1;
            }
            if is_orange(pb) && !is_orange(pa) {
                orange += 1;
            }
        }
    }
    (green, orange)
}

fn render_capture(
    world: &mut World,
    frames: usize,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target: &wgpu::Texture,
    target_view: &wgpu::TextureView,
    readback: &wgpu::Buffer,
) -> Vec<u8> {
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
    queue.submit([encoder.finish()]);
    let (tx, rx) = mpsc::channel();
    readback.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        tx.send(r).expect("приёмник жив");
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

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("planar mirror content smoke"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("planar mirror content target"),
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
        label: Some("planar mirror content readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let reg = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let make_world = |ges: &str| {
        let scene = SceneData::from_ges_str(ges, &reg).expect("сцена смока");
        let mut world = World::from_scene_in(&scene, &reg);
        world.set_free_camera(glam::Vec3::from(EYE), glam::Vec3::from(LOOK));
        world.planar_reflections_enabled = true;
        world.planar_plane_y = 0.0;
        world
    };

    // Фаза A: база (только дефолтные deferred-объекты в зеркале).
    let mut world_a = make_world(SCENE_BASE_YAML);
    let cap_a = render_capture(
        &mut world_a,
        6,
        &device,
        &queue,
        &mut renderer,
        &target,
        &target_view,
        &readback,
    );

    // Фаза B: файл-сцена + SG-куб (граф с нодой planar) и forward-сфера.
    let ges_b = std::fs::read_to_string(format!("{ASSETS_ROOT}/scenes/planar_smoke.ges"))
        .expect("прочитать planar_smoke.ges");
    let mut world_b = make_world(&ges_b);
    let cap_b = render_capture(
        &mut world_b,
        6,
        &device,
        &queue,
        &mut renderer,
        &target,
        &target_view,
        &readback,
    );
    let (green, orange) = marker_excess(&cap_a, &cap_b);

    let out = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out).expect("artifacts/");
    // PNG для глаз — конвертация BGRA→RGB.
    let write_png = |name: &str, bgra: &[u8]| {
        let mut flat = Vec::with_capacity(bgra.len() / 4 * 3);
        for px in bgra.chunks_exact(4) {
            flat.extend_from_slice(&[px[2], px[1], px[0]]);
        }
        let file = std::fs::File::create(out.join(name)).expect("png file");
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), WIDTH, HEIGHT);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .expect("png header")
            .write_image_data(&flat)
            .expect("png data");
    };
    write_png("planar_mirror_content_a.png", &cap_a);
    write_png("planar_mirror_content_b.png", &cap_b);

    println!(
        "водная полоса {WATER_BAND:?}: зелёный-excess (SG-куб в зеркале) {green} px, \
         оранжевый-excess (forward-сфера в зеркале) {orange} px"
    );
    let ok = green >= MIN_MARKER_PX && orange >= MIN_MARKER_PX;
    println!(
        "{}",
        if ok {
            "СМОК OK: SG и forward-объекты рисуются в зеркале"
        } else {
            "СМОК ПРОВАЛЕН: маркер-объекты в отражении не появились (или feedback-ошибка)"
        }
    );
    std::process::exit(if ok { 0 } else { 1 });
}
