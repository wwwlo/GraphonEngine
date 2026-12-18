//! Headless-смоук декалей (50e): демо-сцена рендерится дважды — с декалями
//! и с очищенным `world.decals`, финальные кадры диффятся на CPU. Отличия
//! (области декалей) — пасс жив и пишет в GBuffer; PNG обоих кадров и
//! дифф-карта пишутся в artifacts/ (A/B-прогоны глазами).
//!
//! Прогон: `cargo run --bin decal_smoke` из корня репо. Код возврата 0 —
//! декали влияют на кадр, 1 — кадры совпали (регрессия пасса).

use std::sync::mpsc;

use graphon_app::world::World;
use graphon_render::Renderer;

const WIDTH: u32 = 1280; // bytes_per_row = 5120, кратно 256 (требование COPY)
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
/// Порог значимого отличия пикселя (сумма |ΔRGB|): шум TAA-сходимости ниже.
const PIXEL_DIFF: i32 = 12;
/// Минимум отличившихся пикселей: 3 пятна + листва занимают тысячи.
const MIN_DIFF_PIXELS: usize = 1000;

/// 9 кадров (8 прогрев TAA + сохраняемый): последний копируется в readback.
fn render_frames(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
    target: &wgpu::Texture,
    readback: &wgpu::Buffer,
) {
    for i in 0..9 {
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let commands = renderer.render(
            device,
            queue,
            &snapshot,
            target_view,
            (WIDTH, HEIGHT),
            false,
        );
        if i + 1 < 9 {
            queue.submit([commands]);
            continue;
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
        queue.submit([commands, encoder.finish()]);
    }
}

/// Чтение readback-буфера в RGBA-байты.
fn read_pixels(device: &wgpu::Device, readback: &wgpu::Buffer) -> Vec<u8> {
    let (tx, rx) = mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            tx.send(result).expect("приёмник жив");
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

fn write_png(path: &std::path::Path, rgba: &[u8]) {
    let mut flat = Vec::with_capacity(WIDTH as usize * HEIGHT as usize * 3);
    for px in rgba.chunks_exact(4) {
        flat.extend_from_slice(&px[..3]);
    }
    image_save_rgb(path, &flat);
}

/// PNG-писатель без зависимостей (как в screenshot.rs — zune/png).
fn image_save_rgb(path: &std::path::Path, rgb: &[u8]) {
    let file = std::fs::File::create(path).expect("png file");
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), WIDTH, HEIGHT);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("png header");
    writer.write_image_data(rgb).expect("png data");
}

/// Read the material buffers rather than the temporally filtered final image.
fn capture_gbuffers(
    renderer: &mut Renderer,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    snapshot: &graphon_render::snapshot::RenderSnapshot,
    target_view: &wgpu::TextureView,
) -> Vec<u8> {
    let frame = renderer.render(device, queue, snapshot, target_view, (WIDTH, HEIGHT), false);
    let bytes_per_target = u64::from(WIDTH) * u64::from(HEIGHT) * 4;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("decal overlap gbuffer readback"),
        size: bytes_per_target * 4,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    for (i, label) in ["gbuffer0", "gbuffer1", "gbuffer2", "velocity"]
        .iter()
        .enumerate()
    {
        let (texture, format, size) = renderer.readback_source(label).expect("GBuffer readback");
        assert_eq!(size, (WIDTH, HEIGHT));
        assert_eq!(format.block_copy_size(None), Some(4));
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: i as u64 * bytes_per_target,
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
    }
    queue.submit([frame, encoder.finish()]);
    read_pixels(device, &readback)
}

/// Identical projector volumes with independent channels, then two color
/// layers. Compare the actual GBuffer to source-over, allowing UNORM rounding.
fn check_overlap(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
) {
    use graphon_render::snapshot::decal_blend as blend;
    let world = World::new();
    let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    snapshot.taa_enabled = false;
    snapshot.normals_mode = graphon_render::passes::gbuffer::NormalsMode::Rg16Oct;
    let projectors = std::mem::take(&mut snapshot.decals);
    assert!(!projectors.is_empty() && projectors.len() <= graphon_render::snapshot::MAX_DECALS / 2);
    let mut lower = projectors.clone();
    for d in &mut lower {
        d.albedo_layer = 0;
        d.normal_layer = 0;
        d.mr_layer = 0;
        d.color = glam::Vec3::X;
        d.alpha = 0.6;
        d.blend = blend::ALBEDO | blend::NORMAL;
    }
    let mut upper = lower.clone();
    for d in &mut upper {
        d.roughness = 0.11;
        d.metal = 1.0;
        d.blend = blend::ROUGH | blend::METAL;
    }
    let base = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    snapshot.decals = lower.clone();
    let a = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    snapshot.decals = upper.clone();
    let b = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    snapshot.decals = [lower.clone(), upper].concat();
    let ab = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    let stride = WIDTH as usize * HEIGHT as usize * 4;
    let diff = |a: u8, b: u8| a.abs_diff(b);
    let mut overlap = 0usize;
    let mut bad = 0usize;
    for i in (0..stride).step_by(4) {
        let color_changed = (0..3).any(|c| diff(base[i + c], a[i + c]) > 8);
        let metal_changed = diff(base[2 * stride + i], b[2 * stride + i]) > 8;
        if color_changed && metal_changed {
            overlap += 1;
            let color_ok = (0..3).all(|c| diff(ab[i + c], a[i + c]) <= 1);
            let normal_ok = ab[stride + i..stride + i + 4] == a[stride + i..stride + i + 4];
            let rough_ok = diff(ab[i + 3], b[i + 3]) <= 1;
            let metal_ok = diff(ab[2 * stride + i], b[2 * stride + i]) <= 1;
            if !(color_ok && normal_ok && rough_ok && metal_ok) {
                bad += 1;
            }
        }
    }
    assert!(
        overlap > 100,
        "overlap smoke: only {overlap} overlap pixels"
    );
    assert_eq!(
        bad, 0,
        "upper decal erased lower channels in {bad}/{overlap} pixels"
    );

    // Same-channel blending: B and A have identical footprints and opacity.
    let mut blue = lower.clone();
    for d in &mut blue {
        d.color = glam::Vec3::Z;
        d.blend = blend::ALBEDO;
    }
    snapshot.decals = blue.clone();
    let blue_only = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    snapshot.decals = [lower, blue].concat();
    let both = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    let mut checked = 0usize;
    let mut bad = 0usize;
    for i in (0..stride).step_by(4) {
        // Infer effective coverage from the strongest B-vs-base component.
        let target = [0.0, 0.0, 255.0];
        let channel = (0..3)
            .max_by(|&c, &d| {
                (target[c] - f32::from(base[i + c]))
                    .abs()
                    .total_cmp(&(target[d] - f32::from(base[i + d])).abs())
            })
            .unwrap();
        let delta = target[channel] - f32::from(base[i + channel]);
        if delta.abs() < 64.0 {
            continue;
        }
        let alpha = (f32::from(blue_only[i + channel]) - f32::from(base[i + channel])) / delta;
        if !(0.1..0.9).contains(&alpha) || !(0..3).any(|c| diff(a[i + c], base[i + c]) > 8) {
            continue;
        }
        checked += 1;
        if !(0..3).all(|c| {
            let expected = f32::from(a[i + c]) * (1.0 - alpha) + target[c] * alpha;
            (f32::from(both[i + c]) - expected).abs() <= 3.0
        }) {
            bad += 1;
        }
    }
    assert!(
        checked > 100,
        "overlap smoke: only {checked} color blend pixels"
    );
    assert_eq!(bad, 0, "source-over mismatch in {bad}/{checked} pixels");
    println!(
        "decal_overlap: OK ({overlap} independent-channel pixels, {checked} source-over pixels)"
    );
}

/// Check two materials sharing one graph and their independent dynamic pages.
fn check_decal_graph(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
) {
    use graphon_render::shader_graph::{
        params_page, SgEdge, SgNode, SgNodeKind, SgParam, SgParamValue, ShaderGraph,
    };
    use graphon_render::snapshot::{decal_blend, SgFrameGraph};
    let world = World::new();
    let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    snapshot.taa_enabled = false;
    snapshot.normals_mode = graphon_render::passes::gbuffer::NormalsMode::Rg16Oct;
    let projectors = std::mem::take(&mut snapshot.decals);
    let base = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    assert!(!projectors.is_empty());
    let entry = |uid, color: [f32; 4]| {
        let mut graph = ShaderGraph::new_decal("smoke");
        graph.params.push(SgParam {
            name: "tint".into(),
            default: SgParamValue::Color([1.0; 4]),
            is_static: false,
            exposed: true,
            options: None,
            range: None,
            desc: None,
            sampler: None,
            count: None,
            array_defaults: Vec::new(),
        });
        graph.nodes.push(SgNode::new(
            2,
            [0.0, 0.0],
            SgNodeKind::ParamColor {
                name: "tint".into(),
            },
        ));
        graph.edges.push(SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 1,
            to_port: 0,
        });
        let overrides = [("tint".to_string(), SgParamValue::Color(color))]
            .into_iter()
            .collect();
        let (params_page, _, params_key) = params_page(&graph, &mut |_| None, &overrides);
        SgFrameGraph {
            uid,
            graph,
            params_key,
            params_page,
            params_storage_rows: None,
            statics: Default::default(),
            identity_hash: uid,
            code: None,
        }
    };
    let uid = 0xDECA1;
    let red = entry(uid, [1.0, 0.0, 0.0, 1.0]);
    let blue = entry(uid, [0.0, 0.0, 1.0, 1.0]);
    let red_page = red.params_key;
    let blue_page = blue.params_key;
    assert_ne!(red_page, blue_page);
    snapshot.surface_graphs.extend([red, blue]);
    let mut lower = projectors.clone();
    for decal in &mut lower {
        decal.shader = uid;
        decal.sg_identity_hash = uid;
        decal.sg_params_key = red_page;
        decal.alpha = 0.5;
        decal.color = glam::Vec3::ONE;
        decal.blend = decal_blend::ALBEDO;
    }
    let mut upper = lower.clone();
    for decal in &mut upper {
        decal.sg_params_key = blue_page;
        decal.blend = decal_blend::ALBEDO;
    }
    // First test one layer. Graph is full-box opacity, not the legacy radial mask.
    snapshot.decals = lower.clone();
    let a = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    snapshot.decals = upper.clone();
    let b = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    snapshot.decals = [lower, upper].concat();
    let ab = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    let stride = WIDTH as usize * HEIGHT as usize * 4;
    let mut checked = 0;
    let mut incorrect = 0;
    for i in (0..stride).step_by(4) {
        let delta = 255.0 - f32::from(base[i + 2]);
        if delta < 64.0 {
            continue;
        }
        let alpha = (f32::from(b[i + 2]) - f32::from(base[i + 2])) / delta;
        if !(0.1..0.9).contains(&alpha) || a[i].abs_diff(base[i]) < 8 {
            continue;
        }
        checked += 1;
        let target = [0.0, 0.0, 255.0];
        if !(0..3).all(|c| {
            (f32::from(ab[i + c]) - (f32::from(a[i + c]) * (1.0 - alpha) + target[c] * alpha)).abs()
                <= 3.0
        }) {
            incorrect += 1;
        }
    }
    assert!(
        checked > 100,
        "Decal graphs did not affect the GBuffer: {checked}"
    );
    assert_eq!(incorrect, 0, "Graph overlap: {incorrect}/{checked} pixels");
    println!("decal_graph_overrides: OK ({checked} independent-page pixels)");
}

/// Deliberately color-code mip 0 red and every coarser mip blue.
fn check_decal_mip_and_motion(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
) {
    use graphon_render::shader_graph::{
        params_page, SgEdge, SgMipMode, SgNode, SgNodeKind, SgParam, SgParamValue, SgTexture,
        ShaderGraph,
    };
    use graphon_render::snapshot::{decal_blend, SgFrameGraph};
    use graphon_render::textures::TEXTURE_SIZE;
    let world = World::new();
    let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
    snapshot.taa_enabled = false;
    snapshot.normals_mode = graphon_render::passes::gbuffer::NormalsMode::Rg16Oct;
    let projectors = std::mem::take(&mut snapshot.decals);
    let base = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    assert!(!projectors.is_empty());

    let mips: Vec<_> = (1..=TEXTURE_SIZE.ilog2())
        .map(|level| {
            let n = TEXTURE_SIZE >> level;
            (n, n, [0u8, 0, 255, 255].repeat((n * n) as usize))
        })
        .collect();
    let layer = std::sync::Arc::make_mut(&mut snapshot.textures).push_mips(
        "procedural:decal_mip_test".into(),
        &[255, 0, 0, 255],
        1,
        1,
        &mips,
    );
    let entry = |mip, uid| {
        let mut graph = ShaderGraph::new_decal("mip test");
        graph.params.push(SgParam {
            name: "tex".into(),
            default: SgParamValue::Texture(SgTexture {
                path: "procedural:decal_mip_test".into(),
                tiling: [128.0; 2],
                offset: [0.0; 2],
            }),
            is_static: false,
            exposed: true,
            options: None,
            range: None,
            desc: None,
            sampler: None,
            count: None,
            array_defaults: Vec::new(),
        });
        graph.nodes.push(SgNode::new(
            2,
            [0.0, 0.0],
            SgNodeKind::ParamTexture {
                name: "tex".into(),
                clamp: false,
                mip,
            },
        ));
        graph.edges.push(SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 1,
            to_port: 0,
        });
        let (params_page, _, params_key) =
            params_page(&graph, &mut |_| Some((layer, false)), &Default::default());
        SgFrameGraph {
            uid,
            graph,
            params_key,
            params_page,
            params_storage_rows: None,
            statics: Default::default(),
            identity_hash: uid,
            code: None,
        }
    };
    let standard = entry(SgMipMode::Standard, 0xDECA101);
    let lod = entry(SgMipMode::Lod, 0xDECA102);
    let mut projectors = projectors;
    for (i, d) in projectors.iter_mut().enumerate() {
        d.id = 0xDECA200 + i as u64;
        d.color = glam::Vec3::ONE;
        d.alpha = 1.0;
        d.blend = decal_blend::ALBEDO;
        d.shader = lod.uid;
        d.sg_identity_hash = lod.identity_hash;
        d.sg_params_key = lod.params_key;
    }
    snapshot.surface_graphs.extend([lod, standard.clone()]);
    snapshot.decals = projectors;
    let lod0 = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    for d in &mut snapshot.decals {
        d.shader = standard.uid;
        d.sg_identity_hash = standard.identity_hash;
        d.sg_params_key = standard.params_key;
    }
    let automatic = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    let stride = WIDTH as usize * HEIGHT as usize * 4;
    let mut red_pixels = 0;
    let mut mip_pixels = 0;
    for i in (0..stride).step_by(4) {
        if lod0[i] > 230 && lod0[i + 2] < 25 && base[i].abs_diff(lod0[i]) > 25 {
            red_pixels += 1;
            if automatic[i] < 25 && automatic[i + 2] > 230 {
                mip_pixels += 1;
            }
        }
    }
    assert!(
        red_pixels > 100 && mip_pixels * 10 > red_pixels * 9,
        "Expected automatic blue coarser mip, got {mip_pixels}/{red_pixels}"
    );
    println!("decal_mip: OK ({mip_pixels}/{red_pixels} automatic mip pixels)");

    // Stationary and moving projectors on unchanged scene. Translation is in
    // camera-right direction so the expected x component is positive.
    let stationary = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    assert_eq!(
        &stationary[3 * stride..],
        &automatic[3 * stride..],
        "static velocity changed"
    );
    let right = snapshot.camera.view.inverse().x_axis.truncate().normalize();
    for d in &mut snapshot.decals {
        d.model = glam::Mat4::from_translation(right * 0.25) * d.model;
        d.inv_model = d.model.inverse();
    }
    let moved = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    let mut motion_pixels = 0;
    let mut positive_x = 0;
    for i in (3 * stride..4 * stride).step_by(4) {
        let x = u16::from_le_bytes([moved[i], moved[i + 1]]);
        let old = u16::from_le_bytes([stationary[i], stationary[i + 1]]);
        // RG16Float x: finite positive and appreciably different from the
        // stationary frame (half 0x1400 ~= 0.001).
        if x != old && (x & 0x7fff) > 0x1400 && (x & 0x7c00) != 0x7c00 {
            motion_pixels += 1;
            if x & 0x8000 == 0 {
                positive_x += 1;
            }
        }
    }
    assert!(
        motion_pixels > 100 && positive_x * 10 > motion_pixels * 9,
        "Expected positive decal velocity: {positive_x}/{motion_pixels}"
    );
    let settled = capture_gbuffers(renderer, device, queue, &snapshot, target_view);
    // IEEE half-float +0 and -0 have identical motion semantics. A
    // different decal footprint can change the sign of a written zero.
    let mismatches = settled[3 * stride..]
        .chunks_exact(2)
        .zip(stationary[3 * stride..].chunks_exact(2))
        .filter(|(a, b)| {
            let a = u16::from_le_bytes([a[0], a[1]]);
            let b = u16::from_le_bytes([b[0], b[1]]);
            a != b && (a & 0x7fff != 0 || b & 0x7fff != 0)
        })
        .count();
    assert_eq!(mismatches, 0, "static geometry velocity not restored");
    println!("decal_motion: OK ({positive_x}/{motion_pixels} moving pixels)");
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
        label: Some("decal smoke device"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("decal smoke target"),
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
        label: Some("decal smoke readback"),
        size: (WIDTH * HEIGHT * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    // Кадр A: декали сцены (демо: 3 цветных пятна + листва .gdm).
    let mut world = World::new();
    let decals_on = world.decals.len();
    render_frames(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
    let on = read_pixels(&device, &readback);

    // Кадр B: декали убраны — тот же мир, та же камера.
    let mut world = World::new();
    world.decals.clear();
    render_frames(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &target_view,
        &target,
        &readback,
    );
    let off = read_pixels(&device, &readback);

    let out_dir = std::path::Path::new("artifacts");
    std::fs::create_dir_all(out_dir).expect("artifacts/");
    write_png(&out_dir.join("decal_smoke_on.png"), &on);
    write_png(&out_dir.join("decal_smoke_off.png"), &off);

    let mut diff_px = 0usize;
    let mut diff_map = Vec::with_capacity(on.len() / 4 * 3);
    for (a, b) in on.chunks_exact(4).zip(off.chunks_exact(4)) {
        let d = (a[0] as i32 - b[0] as i32).abs()
            + (a[1] as i32 - b[1] as i32).abs()
            + (a[2] as i32 - b[2] as i32).abs();
        if d > PIXEL_DIFF {
            diff_px += 1;
            diff_map.extend_from_slice(&[255, 255, 255]);
        } else {
            diff_map.extend_from_slice(&[0, 0, 0]);
        }
    }
    image_save_rgb(&out_dir.join("decal_smoke_diff.png"), &diff_map);

    log::info!(
        "decal_smoke: декалей в сцене {decals_on}, отличившихся пикселей {diff_px} (порог {MIN_DIFF_PIXELS})"
    );
    if decals_on == 0 {
        log::error!("в сцене нет декалей — смок ничего не проверяет");
        std::process::exit(1);
    }
    if diff_px < MIN_DIFF_PIXELS {
        log::error!("кадры с декалями и без совпадают — decals-пасс не влияет на картинку");
        std::process::exit(1);
    }
    log::info!("decal_smoke: OK — artifacts/decal_smoke_{{on,off,diff}}.png");
    check_overlap(&device, &queue, &mut renderer, &target_view);
    check_decal_graph(&device, &queue, &mut renderer, &target_view);
    check_decal_mip_and_motion(&device, &queue, &mut renderer, &target_view);
}
