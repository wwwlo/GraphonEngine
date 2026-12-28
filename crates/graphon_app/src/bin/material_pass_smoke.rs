//! GPU-смоук многопроходного материала: базовый PBR + MaterialPass-оверлей
//! в gi_applied. Проверяет реальную цепочку `.gmat → extract → ensure
//! (пайплайн + layout) → стадия material_passes_post_light → финальный кадр`.
//!
//! Прогон: `cargo run -p graphon_app --bin material_pass_smoke`.

use std::sync::mpsc;

use graphon_app::graphon_material::{
    GraphonMaterial, GraphonMaterialPass, MaterialFrameTarget, MaterialPassColorTarget,
    MaterialPassCompare, MaterialPassDepth, MaterialPassExecution, MaterialPassFormat,
    MaterialPassLoad, MaterialPassPhase, MaterialPassRead, MaterialPassReadAccess,
    MaterialPassStencil, MaterialPassStencilFace, MaterialPassStencilOp, MaterialPassStore,
    MaterialPassTarget, MaterialPassTargetSpec,
};
use graphon_app::world::World;
use graphon_render::shader_graph::{SgFnPin, SgKind, SgNode, SgNodeKind, SgPassReadAccess};
use graphon_render::{Renderer, ShaderGraph};

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FOV_DEG: f32 = 50.0;
const NEAR: f32 = 0.1;
const FAR: f32 = 80.0;
const MATERIAL_UID: u64 = 0xF21E_0000_0000_0100;
const PASS_SHADER_UID: u64 = 0xF21E_0000_0000_0101;
const READ_SHADER_UID: u64 = 0xF21E_0000_0000_0102;

fn install(world: &mut World) {
    let make_graph =
        |name: &str, nodes: Vec<SgNode>, edges: Vec<graphon_render::shader_graph::SgEdge>| {
            ShaderGraph {
                version: graphon_render::shader_graph::SG_VERSION,
                kind: SgKind::MaterialPass,
                name: name.into(),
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
                render_state: Default::default(),
                probe: None,
            }
        };
    let out = |default: &str| {
        SgNode::new(
            1,
            [360.0, 160.0],
            SgNodeKind::MaterialPassOutput {
                outputs: vec![SgFnPin {
                    name: "color0".into(),
                    ty: "vec4f".into(),
                    default: default.into(),
                }],
                depth: false,
            },
        )
    };
    let write_graph = make_graph(
        "smoke coat writer",
        vec![out("vec4f(1.0, 0.0, 0.0, 1.0)")],
        Vec::new(),
    );
    let read_graph = make_graph(
        "smoke coat reader",
        vec![
            out("vec4f(0.0)"),
            SgNode::new(
                2,
                [120.0, 160.0],
                SgNodeKind::PassTargetRead {
                    name: "coat".into(),
                    access: SgPassReadAccess::Sample,
                },
            ),
        ],
        vec![graphon_render::shader_graph::SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 1,
            to_port: 0,
        }],
    );
    world.shader_graphs.insert(PASS_SHADER_UID, write_graph);
    world.shader_graphs.insert(READ_SHADER_UID, read_graph);

    let mut write = GraphonMaterialPass::new("coat writer");
    write.shader = Some(graphon_app::scene::GesRef {
        uid: PASS_SHADER_UID,
        path: "shader_graphs/material_pass_smoke_write.gsg".into(),
    });
    write.phase = MaterialPassPhase::PreLighting;
    write.color.push(MaterialPassColorTarget {
        target: MaterialPassTarget::Custom {
            custom: "coat".into(),
        },
        load: MaterialPassLoad::Clear,
        store: MaterialPassStore::Store,
        blend: graphon_app::graphon_material::MaterialPassBlend::Replace,
        write: Default::default(),
        clear: Some([0.0, 0.0, 0.0, 0.0]),
    });
    write.depth = Some(MaterialPassDepth {
        target: Some(MaterialPassTarget::Custom {
            custom: "coat_depth".into(),
        }),
        compare: MaterialPassCompare::LessEqual,
        write: true,
        output: false,
        load: MaterialPassLoad::Clear,
        store: MaterialPassStore::Store,
        clear: 1.0,
        stencil: Some(MaterialPassStencil {
            reference: 1,
            read_mask: 0xff,
            write_mask: 0xff,
            front: MaterialPassStencilFace {
                compare: MaterialPassCompare::Always,
                pass: MaterialPassStencilOp::Replace,
                fail: MaterialPassStencilOp::Keep,
                depth_fail: MaterialPassStencilOp::Keep,
            },
            back: MaterialPassStencilFace {
                compare: MaterialPassCompare::Always,
                pass: MaterialPassStencilOp::Replace,
                fail: MaterialPassStencilOp::Keep,
                depth_fail: MaterialPassStencilOp::Keep,
            },
        }),
    });

    let mut read = GraphonMaterialPass::new("coat reader");
    read.shader = Some(graphon_app::scene::GesRef {
        uid: READ_SHADER_UID,
        path: "shader_graphs/material_pass_smoke_read.gsg".into(),
    });
    read.phase = MaterialPassPhase::PostLighting;
    read.execution = MaterialPassExecution::Fullscreen;
    read.color.push(MaterialPassColorTarget {
        target: MaterialPassTarget::Frame(MaterialFrameTarget::GiApplied),
        load: MaterialPassLoad::Load,
        store: MaterialPassStore::Store,
        blend: graphon_app::graphon_material::MaterialPassBlend::Alpha,
        write: Default::default(),
        clear: None,
    });
    read.reads.push(MaterialPassRead {
        name: "coat".into(),
        target: MaterialPassTarget::Custom {
            custom: "coat".into(),
        },
        material: None,
        access: MaterialPassReadAccess::Sample,
    });

    let mut mat = GraphonMaterial::new("smoke multipass");
    mat.targets.push(MaterialPassTargetSpec {
        sample_count: 1,
        name: "coat".into(),
        format: MaterialPassFormat::Rgba16Float,
        scale: 1.0,
    });
    mat.targets.push(MaterialPassTargetSpec {
        sample_count: 1,
        name: "coat_depth".into(),
        format: MaterialPassFormat::Depth24PlusStencil8,
        scale: 1.0,
    });
    mat.passes.push(write);
    mat.passes.push(read);
    world.materials.insert(MATERIAL_UID, mat);
    world
        .material_paths
        .insert(MATERIAL_UID, "materials/material_pass_smoke.gmat".into());
    // Демо-сцена секционирована: назначаем ассет каждой секции. Базовый
    // проход остаётся дефолтным PBR, оверлей должен покрасить кадр в красный.
    for o in &mut world.instances {
        o.instance.material_asset = MATERIAL_UID;
        for sm in o.instance.surface_mats.values_mut() {
            sm.material_asset = MATERIAL_UID;
        }
    }
}

fn smoke_target(device: &wgpu::Device) -> wgpu::Texture {
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("material pass smoke target"),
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
    })
}

fn read_target(device: &wgpu::Device, queue: &wgpu::Queue, target: &wgpu::Texture) -> Vec<u8> {
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("material pass smoke readback"),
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
        tx.send(r).expect("receiver");
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("map callback").expect("map failed");
    let data = readback.slice(..).get_mapped_range().expect("map");
    let bytes = data.to_vec();
    drop(data);
    readback.unmap();
    bytes
}

fn render_once(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target_view: &wgpu::TextureView,
) -> Vec<u8> {
    let target = smoke_target(device);
    let view = target.create_view(&Default::default());
    let _ = target_view;
    for _ in 0..9 {
        let snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let commands = renderer.render(device, queue, &snapshot, &view, (WIDTH, HEIGHT), false);
        queue.submit([commands]);
    }
    read_target(device, queue, &target)
}

/// A second real renderer discards only the extracted journal. It therefore
/// rebuilds membership from the snapshot on every frame, while both GPU
/// renderers receive the same camera, noise phase and graph assets.
fn compare_bucket_frame(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    warm: &mut Renderer,
    rebuild: &mut Renderer,
) -> (Vec<u8>, graphon_render::stage::PrepBreakdown) {
    let a = smoke_target(device);
    let b = smoke_target(device);
    let av = a.create_view(&Default::default());
    let bv = b.create_view(&Default::default());
    let mut first = None;
    for frame in 0..9 {
        let mut snapshot = world.extract(WIDTH as f32 / HEIGHT as f32, FOV_DEG, NEAR, FAR);
        let commands = warm.render(device, queue, &snapshot, &av, (WIDTH, HEIGHT), false);
        queue.submit([commands]);
        first.get_or_insert(warm.prep_breakdown());
        snapshot.foliage = Default::default();
        let commands = rebuild.render(device, queue, &snapshot, &bv, (WIDTH, HEIGHT), false);
        queue.submit([commands]);
        assert!(rebuild.prep_breakdown().graph_membership_full);
        if frame == 0 {
            let first_a = read_target(device, queue, &a);
            let first_b = read_target(device, queue, &b);
            assert_bucket_pixels(&first_a, &first_b);
        }
    }
    let warm_pixels = read_target(device, queue, &a);
    let rebuilt_pixels = read_target(device, queue, &b);
    assert_bucket_pixels(&warm_pixels, &rebuilt_pixels);
    assert_eq!(warm.prep_breakdown().graph_membership_checked, 0);
    (warm_pixels, first.expect("sampled edited membership frame"))
}

fn assert_bucket_pixels(warm: &[u8], rebuilt: &[u8]) {
    let changed = warm
        .chunks_exact(4)
        .zip(rebuilt.chunks_exact(4))
        .filter(|(x, y)| x != y)
        .count();
    assert_eq!(
        changed, 0,
        "incremental versus rebuilt membership changed {changed} pixels"
    );
}

fn run_bucket_deltas(device: &wgpu::Device, queue: &wgpu::Queue) {
    let mut world = World::new();
    world.set_demo_time(1.15);
    for _ in 0..60 {
        world.update(1.0 / 60.0);
    }
    install(&mut world);

    let size = (WIDTH, HEIGHT);
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut warm = Renderer::new(device, format, size, 1.0);
    let mut rebuild = Renderer::new(device, format, size, 1.0);
    let (before, first) = compare_bucket_frame(&mut world, device, queue, &mut warm, &mut rebuild);
    assert!(first.graph_membership_full);

    // Remove a leaf, reorder the surviving canonical slots and append a
    // different identity. Change the added object's material and caster bit.
    let leaf = world
        .instances
        .iter()
        .position(|candidate| {
            !world
                .instances
                .iter()
                .any(|other| other.parent == Some(candidate.id))
        })
        .expect("demo scene leaf");
    let mut added = world.instances.remove(leaf);
    let fresh_id = 0xF21E_0000_0000_0140;
    assert!(!world.instances.iter().any(|object| object.id == fresh_id));
    added.id = fresh_id;
    added.parent = None;
    added.local =
        glam::Mat4::from_translation(glam::vec3(1.1, 0.3, 0.0)) * added.instance.transform;
    added.instance.material_asset = 0;
    added.instance.surface_mats.clear();
    added.instance.cast_shadows = !added.instance.cast_shadows;
    world.instances.rotate_left(1);
    world.instances.push(added);
    world.recompute_hierarchy();
    world.touch();
    let (edited, edits) = compare_bucket_frame(&mut world, device, queue, &mut warm, &mut rebuild);
    assert!(
        !edits.graph_membership_full,
        "a contiguous object edit may not trigger a full rebuild"
    );
    assert!(edits.graph_membership_checked > 0 && edits.graph_membership_changed_groups > 0);
    assert!(
        before != edited,
        "geometry/material mutation was not visible"
    );
    println!(
        "BUCKET DELTA exact: add/remove/remap + material/caster, checked={} groups={}",
        edits.graph_membership_checked, edits.graph_membership_changed_groups
    );

    // Simulate an in-memory shader reload under the same asset UID. Never
    // write the editor's actual .gsg or change its preferences.
    let graph = world
        .shader_graphs
        .get_mut(&PASS_SHADER_UID)
        .expect("coat writer");
    let SgNodeKind::MaterialPassOutput { outputs, .. } = &mut graph.nodes[0].kind else {
        panic!("coat writer output")
    };
    outputs[0].default = "vec4f(0.0, 0.85, 0.25, 1.0)".into();
    world.invalidate_sg_identity_cache();
    world.touch();
    let (reloaded, refresh) =
        compare_bucket_frame(&mut world, device, queue, &mut warm, &mut rebuild);
    assert!(
        refresh.graph_membership_full,
        "pipeline generation must refresh its bindings"
    );
    assert!(
        edited != reloaded,
        "the replacement shader did not reach actual rendering"
    );
    println!(
        "BUCKET DELTA exact: warm shader reload equals rebuilt membership, checked={}",
        refresh.graph_membership_checked
    );
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("material pass smoke device"),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("device");
    if std::env::var("GRAPHON_BUCKET_MEMBERSHIP_SMOKE").as_deref() == Ok("1") {
        run_bucket_deltas(&device, &queue);
    }
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let mut renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let placeholder = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("placeholder"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let placeholder_view = placeholder.create_view(&Default::default());

    let mut world = World::new();
    world.set_demo_time(1.15);
    for _ in 0..60 {
        world.update(1.0 / 60.0);
    }
    let before = render_once(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &placeholder_view,
    );
    install(&mut world);
    let after = render_once(
        &mut world,
        &device,
        &queue,
        &mut renderer,
        &placeholder_view,
    );
    assert_ne!(before, after, "MaterialPass не изменил финальный кадр");

    // base_pass=false без pass-list обязан убрать и indirect PBR, и
    // секционные CPU-дро. Сравнение с пустым миром на отдельных Renderer
    // исключает влияние temporal history и тёплых пайплайнов.
    let mut disabled_world = World::new();
    disabled_world.set_demo_time(1.15);
    for _ in 0..60 {
        disabled_world.update(1.0 / 60.0);
    }
    let mut disabled_mat = GraphonMaterial::new("smoke base disabled");
    disabled_mat.base_pass = false;
    disabled_world.materials.insert(MATERIAL_UID, disabled_mat);
    for (i, o) in disabled_world.instances.iter_mut().enumerate() {
        o.instance.material_asset = MATERIAL_UID;
        if i % 2 == 0 {
            o.instance.surface_mats.clear(); // indirect whole-mesh путь
        } else {
            for sm in o.instance.surface_mats.values_mut() {
                sm.material_asset = MATERIAL_UID;
            }
        }
    }
    let mut disabled_renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let disabled = render_once(
        &mut disabled_world,
        &device,
        &queue,
        &mut disabled_renderer,
        &placeholder_view,
    );

    let mut hidden_world = World::new();
    hidden_world.set_demo_time(1.15);
    for _ in 0..60 {
        hidden_world.update(1.0 / 60.0);
    }
    hidden_world.instances.clear();
    let mut hidden_renderer = Renderer::new(&device, format, (WIDTH, HEIGHT), 1.0);
    let hidden = render_once(
        &mut hidden_world,
        &device,
        &queue,
        &mut hidden_renderer,
        &placeholder_view,
    );
    assert_eq!(
        disabled, hidden,
        "base_pass=false оставил базовую геометрию в кадре"
    );

    std::fs::create_dir_all("artifacts").expect("artifacts");
    let path = std::path::Path::new("artifacts/material_pass_smoke.png");
    write_png(path, &after, WIDTH, HEIGHT, true);
    log::info!(
        "material_pass_smoke: {} — geometry writer → fullscreen reader изменили кадр, base_pass=false совпал с пустым миром",
        path.display()
    );
}

fn write_png(path: &std::path::Path, bytes: &[u8], w: u32, h: u32, bgra: bool) {
    let mut rgba = bytes.to_vec();
    if bgra {
        for px in rgba.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
    }
    let file = std::fs::File::create(path).expect("создать файл");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("png header");
    writer.write_image_data(&rgba).expect("png данные");
}
