//! Stage 20 GPU acceptance tests. Run explicitly on a Vulkan/DX12 GPU.
use std::collections::BTreeMap;

use glam::{Mat4, Vec3};
use graphon_deform::{
    coupling::{
        jolt_bridge::HybridCoupling,
        rigid_gpu::{CouplingMode, RigidBody, RigidGpu, RigidParams},
        ReactionLimits,
    },
    gpu::{
        compute::{ComputePipelines, ShaderTier},
        simulation_buffers::{BufferConfig, SimulationBuffers},
    },
    preprocess::{build_cloth, MeshOptions},
    solver::{
        gpu_schedule::GpuSolverScheduler, schedule::FrameClock, step_params::StepOptions,
        uniforms::CapsuleSet, weights::WeightPrecision,
    },
    DeformableBackend, DeformableGpuState, DeformableSolverConfig,
};
use graphon_physics::{BodyKind, BodyParams, ColliderKind, PhysicsWorld};

fn gpu_device() -> (wgpu::Device, wgpu::Queue) {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features() & wgpu::Features::SHADER_F16,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap()
}
fn params(config: &DeformableSolverConfig, gravity: f32, stiffness: f32) -> RigidParams {
    RigidParams {
        num_verts: 4,
        num_bodies: 1,
        dt: config.fixed_dt / config.substeps as f32,
        gravity,
        contact_r: 0.1,
        sdf_k: stiffness,
        friction: 0.0,
        floor_y: -100.0,
        restitution: 0.0,
        lin_damp: 0.0,
        ang_damp: 0.0,
        impulse_gain: 1.0,
    }
}
fn cloth() -> graphon_deform::preprocess::PreparedMesh {
    build_cloth(
        &[[0., 2., 0.], [0.5, 2., 0.], [0., 2., 0.5], [0.5, 2., 0.5]],
        &[[0, 1, 2], [1, 3, 2]],
        &[true, true, false, false],
        MeshOptions::default(),
    )
    .unwrap()
}
fn read_storage(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    source: &wgpu::Buffer,
    count: usize,
) -> Vec<f32> {
    let size = (count * 4) as u64;
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("coupling acceptance readback"),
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

#[test]
#[ignore = "requires a physical GPU"]
fn hybrid_heavy_box_deforms_cloth_and_receives_measurable_reaction() {
    let (device, queue) = gpu_device();
    let config = DeformableSolverConfig {
        backend: DeformableBackend::Gpu,
        substeps: 2,
        iterations: 3,
        ..Default::default()
    };
    let mut gpu = DeformableGpuState::new(&device, &queue);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let weights = gpu
        .shared_weights_for(&root, WeightPrecision::Fp32)
        .unwrap();
    let mesh = cloth();
    let buffers =
        SimulationBuffers::create(&mut gpu.pool, &mesh, BufferConfig::default(), false).unwrap();
    let pipelines =
        pollster::block_on(ComputePipelines::create(&device, ShaderTier::Fp32)).unwrap();
    let solver = pollster::block_on(GpuSolverScheduler::new(
        &device, &queue, &pipelines, &buffers, weights,
    ))
    .unwrap();
    let mut physics = PhysicsWorld::new(Vec3::new(0.0, -9.81, 0.0));
    physics.add_body(
        7,
        &BodyParams {
            kind: BodyKind::Dynamic,
            collider: ColliderKind::Box,
            mass: 10.0,
            ..BodyParams::default()
        },
        Mat4::from_translation(Vec3::new(0.25, 2.35, 0.25)),
    );
    let generations = BTreeMap::from([(7, 1)]);
    let mut coupled = pollster::block_on(HybridCoupling::new(
        &device,
        &buffers,
        params(&config, 0.0, 350.0),
        &physics,
        vec![7],
        &generations,
        ReactionLimits::default(),
        2,
        8,
    ))
    .unwrap();
    let mut clock = FrameClock::new(&config, 8).unwrap();
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    solver
        .advance_frame_hybrid(
            &mut clock,
            &config,
            f64::from(config.fixed_dt),
            0,
            |_| {
                (
                    StepOptions {
                        gravity: 0.0,
                        floor_y: -100.0,
                        ..Default::default()
                    },
                    CapsuleSet::default(),
                )
            },
            &mut physics,
            &generations,
            &mut coupled,
            |tick, world| {
                world.step(tick.dt as f32);
                Ok(())
            },
        )
        .unwrap();
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert!(
        pollster::block_on(scope.pop()).is_none(),
        "hybrid GPU validation"
    );
    assert_eq!(coupled.pending_readbacks(), 2);
    let applied = coupled.apply_ready(&mut physics, 1, &generations).unwrap();
    assert_eq!(applied, 2, "each substep must produce one rigid reaction");
    assert_eq!(coupled.pending_readbacks(), 0);
    let (v, _) = physics.body_velocities(7).unwrap();
    let free_fall = -9.81 * config.fixed_dt;
    assert!(
        v.y > free_fall + 1e-5,
        "cloth did not exert an upward reaction on the heavy Jolt body: {v:?}"
    );
    let deformation = read_storage(&device, &queue, solver.geometry().current, 16);
    assert!(
        deformation[9] < 2.0 || deformation[13] < 2.0,
        "heavy object did not deform unpinned cloth vertices"
    );
}

#[test]
#[ignore = "requires a physical GPU"]
fn gpu_only_rigid_advances_without_host_reaction_readback() {
    let (device, queue) = gpu_device();
    let config = DeformableSolverConfig {
        backend: DeformableBackend::Gpu,
        substeps: 2,
        iterations: 2,
        ..Default::default()
    };
    let mut gpu = DeformableGpuState::new(&device, &queue);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let weights = gpu
        .shared_weights_for(&root, WeightPrecision::Fp32)
        .unwrap();
    let mesh = cloth();
    let buffers =
        SimulationBuffers::create(&mut gpu.pool, &mesh, BufferConfig::default(), false).unwrap();
    let pipelines =
        pollster::block_on(ComputePipelines::create(&device, ShaderTier::Fp32)).unwrap();
    let solver = pollster::block_on(GpuSolverScheduler::new(
        &device, &queue, &pipelines, &buffers, weights,
    ))
    .unwrap();
    let body = RigidBody {
        pos_invm: [2.0, 3.0, 0.0, 1.0],
        vel_rad: [0.0, 0.0, 0.0, 0.5],
        quat: [0.0, 0.0, 0.0, 1.0],
        omega_invi: [0.0, 0.0, 0.0, 1.0],
        half_kind: [0.0, 0.0, 0.0, 1.0],
    };
    let mut rigid = pollster::block_on(RigidGpu::new(
        &device,
        &buffers,
        params(&config, 9.81, 0.0),
        &[body],
        CouplingMode::GpuOnly,
    ))
    .unwrap();
    let mut clock = FrameClock::new(&config, 8).unwrap();
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    solver
        .advance_frame(
            &mut clock,
            &config,
            f64::from(config.fixed_dt),
            0,
            |_| {
                (
                    StepOptions {
                        gravity: 0.0,
                        floor_y: -100.0,
                        ..Default::default()
                    },
                    CapsuleSet::default(),
                )
            },
            &mut rigid,
        )
        .unwrap();
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert!(
        pollster::block_on(scope.pop()).is_none(),
        "GPU-only rigid validation"
    );
    // Explicit readback is only for this test; the GPU-only runtime does not
    // allocate staging buffers or depend on any CPU rigid state.
    let values = read_storage(&device, &queue, rigid.body_buffer(), 20);
    assert!(
        values[1] < body.pos_invm[1],
        "GPU rigid position was not integrated"
    );
    assert!(values[5] < 0.0, "GPU rigid velocity was not integrated");
}
