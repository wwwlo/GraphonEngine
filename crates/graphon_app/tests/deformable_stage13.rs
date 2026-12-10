use std::path::Path;

use graphon_app::{
    asset_ids::{AssetRegistry, ASSETS_ROOT},
    deformable_assets::DeformablePreset,
    deformable_runtime::{collect_rod_frames, RodGpuRuntime, RodPlayComponent},
    scene::SceneData,
    world::World,
};
use graphon_deform::DeformableKind;
use graphon_render::Renderer;

const SIZE: (u32, u32) = (192, 128);
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8UnormSrgb;

fn play_rod_world(
    preset: DeformablePreset,
) -> (World, u64, graphon_render::mesh::MeshId) {
    std::env::set_current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .expect("repository asset root");
    let registry = AssetRegistry::scan(Path::new(ASSETS_ROOT));
    let mut scene = SceneData::demo();
    let object = scene.objects.first_mut().expect("demo object");
    let entity = object.id;
    object.mesh = preset.visual_ref().expect("rod/hair visual preset");
    object.pos = [0.0, 2.0, 0.0];
    object.rot_x = 0.0;
    object.rot_y = 0.0;
    object.rot_z = 0.0;
    object.scale = [1.0; 3];
    object.physics = None;
    object.behavior_graph.clear();
    object.ragdoll = false;

    scene.deformables.clear();
    scene.deformables.insert(
        entity,
        preset.components().expect("rod/hair preset components"),
    );

    let mut world = World::from_scene_in(&scene, &registry);
    let source_mesh = world.instances.iter()
        .find(|object| object.id == entity)
        .expect("rod/hair scene object")
        .instance.mesh;
    world.start_play();
    (world, entity, source_mesh)
}

#[test]
fn stage13_play_collects_isolated_rod_and_hair_frames() {
    for preset in [DeformablePreset::ElasticRod, DeformablePreset::Hair] {
        let (world, entity, source_mesh) = play_rod_world(preset);
        let frames = collect_rod_frames(&world);
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert_eq!(frame.object_id, entity);
        assert_eq!(frame.asset.kind(), DeformableKind::Rods);
        assert_ne!(frame.mesh, source_mesh, "Play must fork the deforming MeshId");
        match (preset, frame.component) {
            (DeformablePreset::ElasticRod, RodPlayComponent::Rod(_)) => {}
            (DeformablePreset::Hair, RodPlayComponent::Hair(_)) => {}
            _ => panic!("preset/component mismatch"),
        }
        let render_vertices = world.meshes.asset(frame.mesh).cpu.vertices.len();
        assert_eq!(
            render_vertices,
            frame.asset.mesh().rest_positions.len() * 2,
            "preset render mesh must contain two ribbon vertices per source node"
        );
    }
}

#[test]
#[ignore = "requires a physical GPU and tinyNeDO weight files"]
fn stage13_rods_and_hair_run_through_play_and_renderer_bridge() {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(
        instance.request_adapter(&wgpu::RequestAdapterOptions::default()),
    )
    .expect("GPU adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("Stage 13 rod/hair scene acceptance"),
        required_features: adapter.features() & wgpu::Features::SHADER_F16,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("GPU device");

    for preset in [DeformablePreset::ElasticRod, DeformablePreset::Hair] {
        let (mut world, entity, _) = play_rod_world(preset);
        let frames = collect_rod_frames(&world);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].object_id, entity);

        let mut renderer = Renderer::new(&device, FORMAT, SIZE, 1.0);
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Stage 13 rod/hair acceptance target"),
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
        let mut runtime = RodGpuRuntime::default();
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);

        for frame_index in 0..8 {
            let mut snapshot =
                world.extract(SIZE.0 as f32 / SIZE.1 as f32, 50.0, 0.1, 100.0);
            snapshot.time_s = frame_index as f32 / 60.0;
            runtime
                .update_and_publish(
                    &device,
                    &queue,
                    &mut renderer,
                    &mut snapshot,
                    &frames,
                )
                .unwrap();
            if frame_index == 7 {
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
            "Stage 13 {:?} scene/runtime/renderer GPU validation error",
            preset
        );
    }
}
