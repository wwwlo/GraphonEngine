//! Смоук NLA-композиций .genla: «ручной» прогон монтажа по конвейеру —
//! мир с синтетическим скин-ригом, назначение .genla (ключи + шум),
//! GPU-кадры, палитра скиннинга уходит от бинд-позы и детерминирована
//! (seek_anim), пиксельный диф кадра против «без NLA» + PNG в artifacts/.
//!
//! Прогон: `cargo run -p graphon_app --bin nla_smoke` из корня репо.

use std::sync::mpsc;

use graphon_app::asset_ids::AssetRegistry;
use graphon_app::scene::SceneData;
use graphon_app::world::{Animator, World};
use graphon_render::Renderer;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;

/// rel-путь тестового ассета (под CWD-ROOT тестового/смоук-прогона).
const SMOKE_REL: &str = "anims/__nla_smoke.genla";

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // ── Шаг 1: мир с синтетическим двухджойнтовым скин-ригом ──
    let mut world = World::from_scene_in(&SceneData::demo(), &AssetRegistry::empty());
    let rest = vec![
        graphon_render::anim::LocalTransform::default(),
        graphon_render::anim::LocalTransform {
            t: glam::vec3(0.0, 1.0, 0.0),
            ..Default::default()
        },
    ];
    let cpu = graphon_render::mesh::cube();
    let vert_count = cpu.vertices.len();
    let skin = graphon_render::mesh::SkinAsset {
        joints: vec![[1, 0, 0, 0]; vert_count],
        weights: vec![[1.0, 0.0, 0.0, 0.0]; vert_count],
        skeleton: std::sync::Arc::new(graphon_render::anim::Skeleton {
            name: "смоук".into(),
            parents: vec![-1, 0],
            names: vec!["корень".into(), "кончик".into()],
            rest_local: rest.clone(),
            inverse_binds: vec![glam::Mat4::IDENTITY; 2],
        }),
        clips: std::sync::Arc::new(vec![]),
        modifiers: Vec::new(),
        blend_spaces: Vec::new(),
        sections: Vec::new(),
        clip_tags: Vec::new(),
    };
    let meshes = std::sync::Arc::make_mut(&mut world.meshes);
    let mesh = meshes.push_skinned("nla_риг".into(), cpu, skin);
    world.instances[0].instance.mesh = mesh;
    world.animators.clear();
    world.animators.push(Animator {
        instance: 0,
        mesh,
        controller: graphon_render::anim::LayeredAnimator::new(rest),
        nla: None,
        machine: None,
        skeleton_asset: None,
    });
    log::info!("шаг 1 ок: риг на первом инстансе, {} вершин", vert_count);

    // ── Шаг 2: .genla на диске (ключи + шум), назначение, палитра ──
    let cwd_asset = std::path::Path::new(graphon_app::asset_ids::ASSETS_ROOT).join(SMOKE_REL);
    std::fs::create_dir_all(cwd_asset.parent().expect("parent anims/")).unwrap();
    std::fs::write(
        &cwd_asset,
        "skeleton: смоук\nfps: 24\nlength_frames: 48\nlanes:\n  - name: поворот\n    bone: кончик\n    strips:\n      - name: захват\n        channel: rot\n        mode: rep\n        kind: keys\n        start: 0\n        end: 48\n        axis: [0.0, 0.0, 1.0]\n        keys:\n          - [0.0, 0.0]\n          - [1.0, 90.0]\n      - name: дрожь\n        channel: rot\n        mode: add\n        kind: noise\n        start: 0\n        end: 48\n        weight: 0.5\n        axis: [1.0, 0.0, 0.0]\n        noise:\n          seed: 7\n          freq: 3.0\n          oct: 2\n          amp: 5.0\n",
    )
    .unwrap();
    // Палитра до NLA — бинд-поза.
    let base = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    world.play_nla(0, SMOKE_REL).expect("назначение .genla");
    for _ in 0..12 {
        world.update(1.0 / 60.0);
    }
    let driven = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    assert_eq!(base.skin_palette.len(), driven.skin_palette.len());
    let joint1 = 1;
    assert_ne!(
        base.skin_palette[joint1].to_cols_array(),
        driven.skin_palette[joint1].to_cols_array(),
        "NLA (ключи+шум) уводят палитру «кончика» от бинда"
    );
    log::info!("шаг 2 ок: палитра джойнта 1 ушла от бинда после 12 кадров");

    // Детерминизм: seek_anim на ту же отметку дважды — те же матрицы.
    world.seek_anim(0.5);
    let seek_a = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    world.seek_anim(0.5);
    let seek_b = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    assert_eq!(
        seek_a.skin_palette[joint1].to_cols_array(),
        seek_b.skin_palette[joint1].to_cols_array(),
        "seek дважды — детерминированная поза"
    );
    log::info!("шаг 2б ок: seek детерминирован");

    // ── GPU-окружение (по образцу curve_smoke) ──
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("nla_smoke device"),
        required_features: wgpu::Features::empty(),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("nla_smoke target"),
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

    // ── Шаг 3: кадр с NLA против кадра без — пиксельный диф ──
    let render = |world: &mut World, renderer: &mut Renderer| {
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
    };
    render(&mut world, &mut renderer);
    let with_nla = read_rgba(&device, &queue, &target);
    world.stop_nla(0);
    world.seek_anim(0.5);
    render(&mut world, &mut renderer);
    let without_nla = read_rgba(&device, &queue, &target);
    let diff_px = with_nla
        .chunks_exact(4)
        .zip(without_nla.chunks_exact(4))
        .filter(|(a, b)| {
            a.iter()
                .zip(b.iter())
                .take(3)
                .any(|(x, y)| x.abs_diff(*y) > 6)
        })
        .count();
    assert!(
        diff_px > 500,
        "NLA должна менять кадр: отличий {diff_px} пикселей"
    );
    log::info!("шаг 3 ок: NLA видна в кадре (отличий {diff_px} пикселей)");
    save_png("nla_smoke_frame", &with_nla);
    save_png("nla_smoke_frame_nonla", &without_nla);

    // ── Хвост: тестовый ассет с диска (файл + .meta) ──
    let _ = std::fs::remove_file(&cwd_asset);
    let _ = std::fs::remove_file(graphon_app::asset_ids::meta_path_of(&cwd_asset));
    log::info!("nla_smoke ок");
}

fn read_rgba(device: &wgpu::Device, queue: &wgpu::Queue, target: &wgpu::Texture) -> Vec<u8> {
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("nla_smoke readback"),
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
