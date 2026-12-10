use graphon_deform::{
    cloth::{ClothComponent, ClothPreset},
    gpu::{
        compute::{ComputePipelines, ShaderTier},
        simulation_buffers::{BufferConfig, SimulationBuffers},
    },
    mesh::DeformableMesh,
    render_mesh::{RenderMeshAsset, SimulationCageComponent},
    solver::{
        gpu_schedule::GpuSolverScheduler,
        schedule::FrameClock,
        step_params::StepOptions,
        uniforms::CapsuleSet,
        weights::WeightPrecision,
    },
    topology::DeformableTopology,
    DeformableGpuState,
};

fn device() -> (wgpu::Device, wgpu::Queue) {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(
        instance.request_adapter(&wgpu::RequestAdapterOptions::default()),
    )
    .expect("GPU adapter");
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features() & wgpu::Features::SHADER_F16,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("GPU device")
}

fn read_f32(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    source: &wgpu::Buffer,
    floats: usize,
) -> Vec<f32> {
    let size = (floats * std::mem::size_of::<f32>()) as u64;
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("stage11 cloth readback"),
        size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(source, 0, &staging, 0, size);
    queue.submit([encoder.finish()]);
    let slice = staging.slice(..);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result);
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    receiver.recv().unwrap().unwrap();
    let mapped = slice.get_mapped_range().unwrap();
    let values = bytemuck::cast_slice::<u8, f32>(&mapped).to_vec();
    drop(mapped);
    staging.unmap();
    values
}

fn flag_mesh() -> (DeformableMesh, Vec<[f32; 2]>, RenderMeshAsset) {
    let positions = vec![
        [0.0, 2.0, 0.0],
        [0.0, 3.0, 0.0],
        [1.0, 2.0, 0.0],
        [1.0, 3.0, 0.0],
    ];
    let triangles = vec![[0, 2, 1], [1, 2, 3]];
    let uvs = vec![[0.0, 0.0], [0.0, 1.0], [1.0, 0.0], [1.0, 1.0]];
    (
        DeformableMesh {
            rest_positions: positions.clone(),
            topology: DeformableTopology::Triangles(triangles.clone()),
        },
        uvs.clone(),
        RenderMeshAsset {
            positions,
            triangles,
            uvs,
        },
    )
}

#[test]
#[ignore = "requires physical GPU and tinyNeDO weight files"]
fn stage11_flag_runs_with_pins_wind_anisotropy_and_gpu_cage() {
    let (device, queue) = device();
    let mut gpu = DeformableGpuState::new(&device, &queue);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");

    let (mesh, uvs, render_asset) = flag_mesh();
    let component = ClothComponent {
        wind_drag: 0.7,
        wind_lift: 0.25,
        warp_scale: 1.6,
        weft_scale: 0.65,
        substeps: 2,
        iterations: 4,
        ..ClothPreset::Canvas.component()
    };
    let prepared = component
        .prepare(&mesh, &[true, true, false, false], Some(&uvs))
        .unwrap();
    assert_eq!(prepared.face_fiber.len(), 2);
    let render = SimulationCageComponent::default()
        .bind(&prepared, &render_asset)
        .unwrap();

    let tier = ShaderTier::Fp32;
    let weights = gpu
        .shared_weights_for(&root, WeightPrecision::Fp32)
        .unwrap();
    let pipelines = pollster::block_on(ComputePipelines::create(&device, tier)).unwrap();
    let buffers = SimulationBuffers::create_with_render_mesh(
        &mut gpu.pool,
        &prepared,
        BufferConfig::for_mesh(&prepared).unwrap(),
        false,
        &render,
    )
    .unwrap();
    let solver = pollster::block_on(GpuSolverScheduler::new(
        &device,
        &queue,
        &pipelines,
        &buffers,
        weights,
    ))
    .unwrap();
    let config = component.solver_config(1.0 / 60.0).unwrap();
    let mut clock = FrameClock::new(&config, 8).unwrap();
    let mut options = StepOptions::default();
    component.configure_step(&mut options, [5.0, 0.0, 0.0]);
    options.floor_y = -100.0;
    options.rest_excl_r2 = prepared.rest_excl_r2;

    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    for _ in 0..60 {
        solver
            .advance_frame(
                &mut clock,
                &config,
                f64::from(config.fixed_dt),
                4,
                |_| (options, CapsuleSet::default()),
                &mut (),
            )
            .unwrap();
    }
    let reconstructed = solver.reconstruct_render_mesh().unwrap();
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert!(
        pollster::block_on(scope.pop()).is_none(),
        "Stage 11 GPU validation error"
    );

    let positions = read_f32(&device, &queue, reconstructed.positions, 4 * 4);
    let normals = read_f32(&device, &queue, reconstructed.normals, 4 * 4);
    assert!(positions.iter().all(|value| value.is_finite()));
    assert!(normals.iter().all(|value| value.is_finite()));

    // The pole edge is hard-pinned.
    for vertex in [0usize, 1] {
        let base = vertex * 4;
        let rest = mesh.rest_positions[vertex];
        assert!((positions[base] - rest[0]).abs() < 1.0e-4);
        assert!((positions[base + 1] - rest[1]).abs() < 1.0e-4);
        assert!((positions[base + 2] - rest[2]).abs() < 1.0e-4);
    }

    // At least one free vertex must leave its rest pose under gravity/wind.
    let moved = [2usize, 3].into_iter().any(|vertex| {
        let base = vertex * 4;
        let rest = mesh.rest_positions[vertex];
        (positions[base] - rest[0]).abs()
            + (positions[base + 1] - rest[1]).abs()
            + (positions[base + 2] - rest[2]).abs()
            > 1.0e-3
    });
    assert!(moved, "free flag vertices did not simulate");

    drop(solver);
    buffers.retire(&mut gpu.pool);
}

#[test]
fn stage11_presets_cover_all_planned_materials() {
    let expected = [
        ClothPreset::Silk,
        ClothPreset::Linen,
        ClothPreset::Denim,
        ClothPreset::Rubber,
        ClothPreset::Leather,
        ClothPreset::Canvas,
    ];
    for preset in expected {
        let component = preset.component();
        component.validate().unwrap();
        assert!(component.density > 0.0);
        assert!(component.thickness > 0.0);
        assert!(component.stretch_stiffness > 0.0);
        assert!(component.bending_stiffness > 0.0);
    }
}
