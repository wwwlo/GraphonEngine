use graphon_deform::{
    gpu::{compute::{ComputePipelines, ShaderTier}, simulation_buffers::{BufferConfig, SimulationBuffers}},
    preprocess::{build_cloth, MeshOptions},
    solver::{
        gpu_schedule::{GpuSolverScheduler, PublishedGeometry, SolverHooks},
        schedule::{FrameClock, FrameReport},
        step_params::StepOptions,
        uniforms::CapsuleSet,
        weights::WeightPrecision,
    },
    DeformableBackend, DeformableGpuState, DeformableSolverConfig,
};

fn read_positions(device: &wgpu::Device, queue: &wgpu::Queue, geometry: PublishedGeometry<'_>) -> Vec<f32> {
    let size = u64::from(geometry.vertices) * 16;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("scheduler test readback"),
        size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(geometry.current, 0, &readback, 0, size);
    queue.submit([encoder.finish()]);
    let slice = readback.slice(..);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| { sender.send(result).unwrap(); });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    receiver.recv().unwrap().unwrap();
    let mapped = slice.get_mapped_range().unwrap();
    let values = bytemuck::cast_slice::<u8, f32>(&mapped).to_vec();
    drop(mapped);
    readback.unmap();
    values
}

#[derive(Default)]
struct PublicationCounter {
    frames: u32,
    ticks: u64,
}

impl SolverHooks for PublicationCounter {
    fn publish(&mut self, geometry: PublishedGeometry<'_>, report: FrameReport) {
        assert_eq!(geometry.vertices, 4);
        self.frames += 1;
        self.ticks = report.total_ticks;
    }
}

#[test]
#[ignore = "requires GPU"]
fn gpu_fixed_timestep_trajectory() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features() & wgpu::Features::SHADER_F16,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    })).unwrap();
    let mut gpu = DeformableGpuState::new(&device, &queue);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mesh = build_cloth(
        &[[0., 2., 0.], [1., 2., 0.], [0., 3., 0.], [1., 3., 0.]],
        &[[0, 1, 2], [1, 3, 2]],
        &[true, false, false, false],
        MeshOptions::default(),
    ).unwrap();
    let config = DeformableSolverConfig {
        backend: DeformableBackend::Gpu,
        substeps: 2,
        iterations: 2,
        ..Default::default()
    };
    let dt = f64::from(config.fixed_dt);
    for tier in [ShaderTier::Fp32, ShaderTier::Fp16] {
        if !tier.supported(&device) { continue; }
        let precision = if tier.fp16() { WeightPrecision::Fp16 } else { WeightPrecision::Fp32 };
        let weights = gpu.shared_weights_for(&root, precision).unwrap();
        let pipelines = pollster::block_on(ComputePipelines::create(&device, tier)).unwrap();
        let mut trajectories = Vec::new();
        // 12 physics ticks at 30, 60 and 120 nominal render FPS.
        for frames in [6, 12, 24] {
            let buffers = SimulationBuffers::create(&mut gpu.pool, &mesh, BufferConfig::default(), tier.fp16()).unwrap();
            let solver = pollster::block_on(GpuSolverScheduler::new(&device, &queue, &pipelines, &buffers, weights.clone())).unwrap();
            let before = gpu.pool.stats();
            let mut clock = FrameClock::new(&config, 8).unwrap();
            let mut publications = PublicationCounter::default();
            let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
            for _ in 0..frames {
                solver.advance_frame(
                    &mut clock, &config, dt * 12.0 / f64::from(frames), 0,
                    |tick| (StepOptions { gravity: 9.81 + tick.start_time(), ..Default::default() }, CapsuleSet::default()),
                    &mut publications,
                ).unwrap();
            }
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            assert!(pollster::block_on(scope.pop()).is_none(), "{tier:?} GPU validation");
            assert_eq!(publications.frames, frames);
            assert_eq!(publications.ticks, 12);
            assert_eq!(gpu.pool.stats(), before);
            let positions = read_positions(&device, &queue, solver.geometry());
            assert!(positions.iter().all(|value| value.is_finite()));
            assert!((positions[5] - mesh.positions[1][1]).abs() > 1e-5, "cloth did not move");
            trajectories.push(positions);
            drop(solver);
            buffers.retire(&mut gpu.pool);
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            gpu.pool.collect();
        }
        for trajectory in &trajectories[1..] {
            for (actual, expected) in trajectory.iter().zip(&trajectories[0]) {
                assert!((actual - expected).abs() <= 1e-4, "{tier:?}: {actual} != {expected}");
            }
        }
    }
}
