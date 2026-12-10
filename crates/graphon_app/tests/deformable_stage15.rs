use std::path::Path;

use graphon_app::{
    asset_ids::{AssetRegistry, ASSETS_ROOT},
    deformable_assets::DeformablePreset,
    deformable_runtime::{collect_cloth_frames, ClothGpuRuntime},
    scene::{GesRef, SceneData},
    world::World,
};
use graphon_render::Renderer;

const SIZE: (u32, u32) = (192, 128);
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8UnormSrgb;

fn play_cage_world() -> (World, u64, graphon_render::mesh::MeshId) {
    std::env::set_current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .expect("repository asset root");
    let registry = AssetRegistry::scan(Path::new(ASSETS_ROOT));
    let mut scene = SceneData::demo();
    let object = scene.objects.first_mut().expect("demo object");
    let entity = object.id;
    object.mesh = "file:assets/deformables/presets/cloth.gltf#cloth".into();
    object.pos = [0.0, 2.0, 0.0];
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
    components.asset = Some(GesRef {
        uid: 0,
        path: "deformables/presets/cloth_cage_low.gdf".into(),
    });
    components.simulation_cage.max_binding_distance = 0.01;
    scene.deformables.insert(entity, components);

    // Stage 15 authoring must survive the normal GES roundtrip rather than
    // existing only as a render-thread default.
    let text = scene.to_ges_string(None).expect("serialize Stage 15 scene");
    let scene = SceneData::from_ges_str(&text, &registry).expect("deserialize Stage 15 scene");
    let cage = scene.deformables[&entity].simulation_cage;
    assert_eq!(cage.max_binding_distance, 0.01);

    let mut world = World::from_scene_in(&scene, &registry);
    let source_mesh = world.instances.iter()
        .find(|object| object.id == entity)
        .expect("cage scene object")
        .instance.mesh;
    world.start_play();
    (world, entity, source_mesh)
}

#[test]
fn stage15_play_keeps_visual_mesh_out_of_solver_dimensions() {
    let (mut world, entity, source_mesh) = play_cage_world();
    let frames = collect_cloth_frames(&world);
    assert_eq!(frames.len(), 1);
    let frame = &frames[0];
    assert_eq!(frame.object_id, entity);
    assert_ne!(frame.mesh, source_mesh, "Play must isolate the deforming MeshId");
    assert_eq!(frame.asset.mesh().rest_positions.len(), 4);
    assert_eq!(frame.simulation_cage.max_binding_distance, 0.01);

    let snapshot = world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 100.0);
    let visual_vertices = snapshot.meshes.asset(frame.mesh).cpu.vertices.len();
    assert_eq!(visual_vertices, 81);
    assert!(
        visual_vertices > frame.asset.mesh().rest_positions.len(),
        "visual topology must be denser than the physical cage"
    );
}

#[test]
#[ignore = "requires a physical GPU and tinyNeDO weight files"]
fn stage15_high_poly_visual_runs_through_play_and_stage22() {
    let (mut world, entity, _) = play_cage_world();
    let frames = collect_cloth_frames(&world);
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].object_id, entity);
    assert_eq!(frames[0].asset.mesh().rest_positions.len(), 4);

    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(
        instance.request_adapter(&wgpu::RequestAdapterOptions::default()),
    )
    .expect("GPU adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("Stage 15 Simulation Cage acceptance"),
        required_features: adapter.features() & wgpu::Features::SHADER_F16,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("GPU device");

    let mut renderer = Renderer::new(&device, FORMAT, SIZE, 1.0);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Stage 15 cage acceptance target"),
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
    let mut runtime = ClothGpuRuntime::default();

    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    for frame_index in 0..3 {
        let mut snapshot = world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 100.0);
        snapshot.time_s = frame_index as f32 / 60.0;
        assert_eq!(snapshot.meshes.asset(frames[0].mesh).cpu.vertices.len(), 81);
        runtime
            .update_and_publish(
                &device,
                &queue,
                &mut renderer,
                &mut snapshot,
                &frames,
            )
            .unwrap();
        if frame_index == 2 {
            queue.submit([renderer.render(
                &device,
                &queue,
                &snapshot,
                &view,
                SIZE,
                false,
            )]);
        }
    }

    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert!(
        pollster::block_on(validation.pop()).is_none(),
        "Stage 15 low-poly cage -> 81-vertex visual -> Stage 22 validation error"
    );
}
