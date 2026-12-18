use std::{path::Path, sync::Arc};

use graphon_app::{
    asset_ids::{AssetRegistry, ASSETS_ROOT},
    deformable_assets::DeformablePreset,
    deformable_runtime::{collect_cloth_frames, ClothGpuRuntime},
    scene::SceneData,
    world::World,
};
use graphon_deform::{
    damage::{
        DamageEvent, DamageEventBatch, DamageEventKind, DamageReadback, DamageRuntimeSnapshot,
        DynamicClothTopology, TearingComponent, TearingMode,
    },
    preprocess::{build_cloth, MeshOptions, PreparedMesh},
};
use graphon_render::{
    deformable_gpu::{GpuDeformableStream, GpuDeformableTopology},
    Renderer,
};
use wgpu::util::DeviceExt;

const SIZE: (u32, u32) = (192, 128);
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8UnormSrgb;

fn play_tearing_world() -> (World, u64, graphon_render::mesh::MeshId) {
    std::env::set_current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .expect("repository asset root");
    let registry = AssetRegistry::scan(Path::new(ASSETS_ROOT));
    let mut scene = SceneData::demo();
    // Isolate the split surface from the other demo meshes and particles.
    scene.objects.truncate(1);
    scene.instances.clear();
    scene.particles.clear();
    scene.decals.clear();
    let object = scene.objects.first_mut().expect("demo object");
    let entity = object.id;
    object.mesh = "file:assets/deformables/presets/cloth.gltf#cloth".into();
    object.pos = [0.0, 0.0, 0.0];
    object.rot_x = 0.0;
    object.rot_y = 0.0;
    object.rot_z = 0.0;
    object.scale = [1.0; 3];
    object.physics = None;
    object.behavior_graph.clear();
    object.ragdoll = false;

    scene.deformables.clear();
    let mut components = DeformablePreset::Cloth
        .components()
        .expect("Cloth preset components");
    components.tearing = Some(TearingComponent {
        mode: TearingMode::DynamicVertexSplit,
        ..TearingComponent::default()
    });
    scene.deformables.insert(entity, components);

    let mut world = World::from_scene_in(&scene, &registry);
    let source_mesh = world
        .instances
        .iter()
        .find(|object| object.id == entity)
        .expect("cloth scene object")
        .instance
        .mesh;
    world.start_play();
    (world, entity, source_mesh)
}

fn closed_tetra_mesh() -> PreparedMesh {
    build_cloth(
        &[
            [0.0, 0.8, 0.0],
            [-0.7, -0.4, 0.6],
            [0.7, -0.4, 0.6],
            [0.0, -0.4, -0.8],
        ],
        &[[0, 1, 2], [0, 3, 1], [0, 2, 3], [1, 3, 2]],
        &[],
        MeshOptions {
            cluster_size: 2,
            ..Default::default()
        },
    )
    .unwrap()
}

fn damage_runtime(mesh: &PreparedMesh, edge_data: Vec<[f32; 4]>) -> DamageRuntimeSnapshot {
    DamageRuntimeSnapshot {
        positions: mesh.positions.clone(),
        velocities: mesh
            .pinned
            .iter()
            .map(|&pin| [0.0, 0.0, 0.0, pin])
            .collect(),
        face_dm_inv: mesh.face_dm_inv.clone(),
        face_area: mesh.face_area.clone(),
        hinge_weight: mesh.hinge_weight.clone(),
        edge_data,
    }
}

fn edge_event(a: u32, b: u32) -> DamageEvent {
    DamageEvent {
        kind: DamageEventKind::EdgeBroken,
        index: 0,
        a,
        b,
        payload: [0; 4],
    }
}

fn deterministic_split() -> (Vec<u32>, Vec<u32>, u64) {
    let mesh = closed_tetra_mesh();
    let component = TearingComponent {
        mode: TearingMode::DynamicVertexSplit,
        reserve_ratio: 0.0,
        ..TearingComponent::default()
    };
    let damage = component.prepare(&mesh).unwrap();
    let runtime = damage_runtime(&mesh, damage.edge_data.clone());
    let mut topology = DynamicClothTopology::new(mesh, component).unwrap();

    let first = DamageReadback {
        events: DamageEventBatch {
            events: vec![edge_event(0, 1)],
            ..Default::default()
        },
        runtime: runtime.clone(),
    };
    let first_update = topology.apply_readback(&first).unwrap();
    assert!(!first_update.changed, "first edge must remain a crack tip");

    let second = DamageReadback {
        events: DamageEventBatch {
            events: vec![edge_event(0, 2)],
            ..Default::default()
        },
        runtime,
    };
    let update = topology.apply_readback(&second).unwrap();
    assert!(update.changed);
    assert!(update.new_vertices > 0);
    assert!(update.vertex_lineage.len() > 4);
    assert!(update.render_indices.iter().any(|&index| index >= 4));
    (
        update.render_indices,
        update.vertex_lineage,
        update.generation,
    )
}

#[test]
fn stage14_scene_play_collects_dynamic_tearing() {
    let (world, entity, source_mesh) = play_tearing_world();
    let frames = collect_cloth_frames(&world);
    assert_eq!(frames.len(), 1);
    let frame = &frames[0];
    assert_eq!(frame.object_id, entity);
    assert_ne!(
        frame.mesh, source_mesh,
        "Play must isolate the deforming MeshId"
    );
    let tearing = frame.tearing.expect("Stage 14 tearing component");
    assert_eq!(tearing.mode, TearingMode::DynamicVertexSplit);
    tearing.validate().unwrap();
}

#[test]
fn stage14_cpu_split_changes_vertex_and_index_topology() {
    let (indices, lineage, generation) = deterministic_split();
    assert_eq!(indices.len(), 12);
    assert!(lineage.len() > 4);
    assert!(generation > 0);
}

fn bytes<T>(slice: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(slice.as_ptr().cast::<u8>(), std::mem::size_of_val(slice)) }
}

#[test]
#[ignore = "requires a physical GPU and tinyNeDO weight files"]
fn stage14_dynamic_split_renders_through_stage22() {
    let (mut world, entity, _) = play_tearing_world();
    let frames = collect_cloth_frames(&world);
    assert_eq!(frames.len(), 1);
    let frame = &frames[0];

    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("GPU adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("Stage 14 topology-changing rendering acceptance"),
        required_features: adapter.features() & wgpu::Features::SHADER_F16,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("GPU device");

    let mut renderer = Renderer::new(&device, FORMAT, SIZE, 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Stage 14 acceptance target"),
        size: wgpu::Extent3d {
            width: SIZE.0,
            height: SIZE.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);

    // First exercise the real Stage 14 Play owner and damage-capable solver
    // allocation. At t=0 no fracture is required for this initialization gate.
    world.set_free_camera(glam::vec3(0.0, 1.5, 0.5), glam::Vec3::ZERO);
    let mut snapshot = world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 100.0);
    snapshot.time_s = 0.0;
    let mut runtime = ClothGpuRuntime::default();
    runtime
        .update_and_publish(&device, &queue, &mut renderer, &mut snapshot, &frames)
        .unwrap();

    // Then feed the exact topology produced by the deterministic Stage 14
    // DynamicClothTopology split into Stage 22. The renderer must accept both
    // the larger vertex stream and replacement triangle indices.
    let (indices, material_lineage, generation) = deterministic_split();
    let source = snapshot.meshes.asset(frame.mesh);
    let source_map = [0u32, 1, 10, 9];
    let lineage: Vec<u32> = material_lineage
        .iter()
        .map(|&source_vertex| source_map[source_vertex as usize])
        .collect();

    let mut positions = Vec::<[f32; 4]>::with_capacity(lineage.len());
    let mut normals = Vec::<[f32; 4]>::with_capacity(lineage.len());
    let mut tangents = Vec::<[f32; 4]>::with_capacity(lineage.len());
    for &source_vertex in &lineage {
        let v = source.cpu.vertices[source_vertex as usize];
        positions.push([v[0], v[1], v[2], 1.0]);
        normals.push([v[3], v[4], v[5], 0.0]);
        tangents.push([v[8], v[9], v[10], v[11]]);
    }
    println!(
        "split positions={positions:?} camera={:?}",
        snapshot.camera.view
    );
    let storage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC;
    let make = |label: &str, data: &[[f32; 4]]| {
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: bytes(data),
            usage: storage,
        })
    };
    let current = make("Stage14 split positions", &positions);
    let previous = make("Stage14 split previous", &positions);
    let normal_buffer = make("Stage14 split normals", &normals);
    let tangent_buffer = make("Stage14 split tangents", &tangents);

    renderer
        .publish_gpu_deformable(GpuDeformableStream {
            object_id: entity,
            mesh: frame.mesh,
            current,
            previous,
            normals: normal_buffer,
            tangents: tangent_buffer,
            vertices: lineage.len() as u32,
            topology: Some(GpuDeformableTopology {
                indices: Arc::from(indices.into_boxed_slice()),
                vertex_lineage: Arc::from(lineage.into_boxed_slice()),
                vertex_sources: None,
                surface_ranges: Arc::from(vec![(0, 12)].into_boxed_slice()),
            }),
            topology_generation: generation.max(2),
            reset_history: true,
        })
        .unwrap();

    queue.submit([renderer.render(&device, &queue, &snapshot, &view, SIZE, false)]);
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert!(
        pollster::block_on(validation.pop()).is_none(),
        "Stage 14 Dynamic Vertex Split -> Stage 22 renderer validation error"
    );

    // Stage 3–4 acceptance: the same fractured geometry must pass through
    // the post-solver raw WGSL GPU modifier before all raster/RT consumers.
    // Re-rendering with a new modifier must also reset the previous frame.
    let mut shader =
        graphon_render::shader_graph::ShaderGraph::new_surface("fractured cloth post-solver WGSL");
    shader.set_vertex_module_source(Some(
        "fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult { \
         var out = graphon_vertex_identity(v); \
         out.position.y += 0.25; return out; }",
    ));
    const UID: u64 = 0x4745_434c_4f54_4856;
    for instance in &mut snapshot.instances {
        if instance.mesh == frame.mesh {
            instance.material.shader = UID;
        }
    }
    snapshot
        .surface_graphs
        .push(graphon_render::snapshot::SgFrameGraph {
            uid: UID,
            graph: shader,
            params_key: 0,
            params_page: [0.0; graphon_render::shader_graph::SG_PARAMS_PAGE_FLOATS],
            params_storage_rows: None,
            statics: Default::default(),
            identity_hash: 0x4745_434c_4f54_4856,
            code: None,
        });
    let modifier_validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    queue.submit([renderer.render(&device, &queue, &snapshot, &view, SIZE, false)]);
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert!(
        pollster::block_on(modifier_validation.pop()).is_none(),
        "fractured cloth post-modifier must validate across raster, shadow, motion and RT"
    );

    // Reuse the published split and post-solver modifier on the Forward path.
    // The test surface is the only Forward object. Read its actual coverage,
    // since an empty draw would pass wgpu validation as well.
    for instance in &mut snapshot.instances {
        instance.material.forward = instance.mesh == frame.mesh;
        println!(
            "cloth forward={} model={:?} transparent={} base={} sectioned={}",
            instance.material.forward,
            instance.model,
            instance.transparent,
            instance.material.base_pass,
            instance.sectioned
        );
    }
    snapshot.has_forward = snapshot.instances.iter().any(|i| i.material.forward);
    assert!(snapshot.has_forward);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    queue.submit([renderer.render(&device, &queue, &snapshot, &view, SIZE, false)]);
    let report = renderer.take_frame_report().expect("Forward frame report");
    for name in ["forward lit", "deformable per-vertex motion"] {
        assert!(
            report
                .stages
                .iter()
                .any(|stage| stage.sub_passes.iter().any(|pass| pass == name)),
            "missing {name}"
        );
    }
    let (mask, format, size) = renderer.readback_source("material mask").expect("mask");
    assert_eq!(format, wgpu::TextureFormat::R32Uint);
    assert_eq!(size, SIZE);
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("split cloth mask"),
        size: u64::from(SIZE.0 * SIZE.1 * 4),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        mask.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(SIZE.0 * 4),
                rows_per_image: None,
            },
        },
        mask.size(),
    );
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert_eq!(
        pollster::block_on(validation.pop()).map(|e| e.to_string()),
        None
    );
    rx.recv().unwrap().unwrap();
    let mapped = readback.slice(..).get_mapped_range().unwrap();
    let covered = mapped
        .chunks_exact(4)
        .filter(|pixel| pixel[3] & 0x80 != 0)
        .count();
    println!("Forward split cloth pixels={covered}");
    assert!(covered > 0, "missing Forward split cloth");
}
