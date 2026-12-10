//! Stage 17: force both contact streams to overflow on a real adapter and
//! compare the lossless GPU fallback with a generously provisioned stream.
use graphon_deform::{
    DeformableBackend, DeformableGpuState, DeformableSolverConfig,
    gpu::{
        compute::{ComputePipelines, ShaderTier},
        simulation_buffers::{BufferConfig, SimulationBuffers},
    },
    preprocess::{MeshOptions, build_cloth},
    solver::weights::WeightPrecision,
    solver::{
        gpu_schedule::{GpuSolverScheduler, SolverHooks},
        schedule::FrameClock,
        step_params::StepOptions,
        uniforms::CapsuleSet,
    },
};

struct EmptyHooks;
impl SolverHooks for EmptyHooks {}

fn read_positions(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    source: &wgpu::Buffer,
    len: u64,
) -> Vec<f32> {
    let bytes = len * 16;
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("contact overflow vertex readback"),
        size: bytes,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_buffer_to_buffer(source, 0, &staging, 0, bytes);
    queue.submit([enc.finish()]);
    let slice = staging.slice(..);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        sender.send(r).unwrap();
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    receiver.recv().unwrap().unwrap();
    let mapped = slice.get_mapped_range().unwrap();
    let output = bytemuck::cast_slice::<u8, f32>(&mapped).to_vec();
    drop(mapped);
    staging.unmap();
    output
}

#[test]
#[ignore = "requires physical GPU"]
fn forced_vt_ee_overflow_matches_unbounded_reference() {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("GPU adapter");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: wgpu::Features::empty(),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut gpu = DeformableGpuState::new(&device, &queue);
    // Four disjoint sheets with overlapping bounds but distinct physical vertex IDs.
    let mut vertices = Vec::new();
    let mut triangles = Vec::new();
    for sheet in 0..4 {
        let start = vertices.len() as u32;
        let z = sheet as f32 * 0.006;
        vertices.extend([[0., 2., z], [0.2, 2., z], [0., 2.2, z]]);
        triangles.push([start, start + 1, start + 2]);
    }
    let mesh = build_cloth(&vertices, &triangles, &[], MeshOptions::default()).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let weights = gpu
        .shared_weights_for(&root, WeightPrecision::Fp32)
        .unwrap();
    let pipelines =
        pollster::block_on(ComputePipelines::create(&device, ShaderTier::Fp32)).unwrap();
    let config = DeformableSolverConfig {
        backend: DeformableBackend::Gpu,
        substeps: 1,
        iterations: 1,
        ..Default::default()
    };
    let options = StepOptions {
        gravity: 0.0,
        floor_y: -100.,
        query_radius: 0.25,
        contact_radius: 0.05,
        rest_excl_r2: 0.0,
        enable_vt: true,
        enable_ee: true,
        ..Default::default()
    };
    let mut positions = Vec::new();
    for capacity in [1u32, 4096u32] {
        let cfg = BufferConfig {
            max_vt_pairs: capacity,
            max_ee_pairs: capacity,
            hash_size: 32,
            ..BufferConfig::default()
        };
        let mut buffers = SimulationBuffers::create(&mut gpu.pool, &mesh, cfg, false).unwrap();
        let solver = pollster::block_on(GpuSolverScheduler::new(
            &device,
            &queue,
            &pipelines,
            &buffers,
            weights.clone(),
        ))
        .unwrap();
        let mut clock = FrameClock::new(&config, 8).unwrap();
        solver
            .advance_frame(
                &mut clock,
                &config,
                f64::from(config.fixed_dt),
                0,
                |_| (options, CapsuleSet::default()),
                &mut EmptyHooks,
            )
            .unwrap();
        let diag = solver.collect_contact_diagnostics().unwrap();
        eprintln!(
            "capacity={capacity} VT={} EE={} overflow={:#b}",
            diag.vt_pairs, diag.ee_pairs, diag.sticky_overflow
        );
        if capacity == 1 {
            assert!(
                diag.sticky_overflow & 1 != 0,
                "VT overflow was not exercised"
            );
            assert!(
                diag.sticky_overflow & 2 != 0,
                "EE overflow was not exercised"
            );
        } else {
            assert_eq!(diag.current_overflow, 0);
        }
        let current = read_positions(
            &device,
            &queue,
            solver.geometry().current,
            vertices.len() as u64,
        );
        assert!(current.iter().all(|v| v.is_finite()));
        positions.push(current.clone());
        drop(solver);
        if capacity == 1 {
            assert!(
                buffers
                    .grow_contact_capacity(&device, &queue, diag.sticky_overflow)
                    .unwrap()
            );
            assert!(buffers.config.max_vt_pairs >= 36);
            assert!(buffers.config.max_ee_pairs >= 54);
            assert_eq!(
                buffers.grow_contact_capacity(&device, &queue, 0).unwrap(),
                false
            );
            let unchanged = read_positions(
                &device,
                &queue,
                buffers.get("pos_curr"),
                vertices.len() as u64,
            );
            assert_eq!(
                unchanged, current,
                "growth must preserve live simulation positions"
            );
            let solver = pollster::block_on(GpuSolverScheduler::new(
                &device,
                &queue,
                &pipelines,
                &buffers,
                weights.clone(),
            ))
            .unwrap();
            solver
                .advance_frame(
                    &mut clock,
                    &config,
                    f64::from(config.fixed_dt),
                    0,
                    |_| (options, CapsuleSet::default()),
                    &mut EmptyHooks,
                )
                .unwrap();
            let after = solver.collect_contact_diagnostics().unwrap();
            assert_eq!(
                after.sticky_overflow, 0,
                "grown pair buffers must avoid overflow"
            );
            assert!(
                read_positions(
                    &device,
                    &queue,
                    solver.geometry().current,
                    vertices.len() as u64
                )
                .iter()
                .all(|v| v.is_finite())
            );
        }
        buffers.retire(&mut gpu.pool);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        gpu.pool.collect();
    }
    let mut worst = 0f32;
    for (a, b) in positions[0].iter().zip(&positions[1]) {
        worst = worst.max((a - b).abs());
    }
    assert!(
        worst < 0.015,
        "overflow fallback diverges from reference: {worst}"
    );
    assert!(
        pollster::block_on(scope.pop()).is_none(),
        "GPU validation errors"
    );
}
