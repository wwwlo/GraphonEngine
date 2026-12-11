use graphon_deform::{
    gpu::{
        compute::{ComputePipelines, ShaderTier},
        simulation_buffers::{BufferConfig, SimulationBuffers},
    },
    preprocess::{build_cloth, MeshOptions},
    solver::{
        gpu_schedule::{AsyncSolverReadback, GpuSolverScheduler, PublishedGeometry, SolverHooks},
        schedule::{FrameClock, FrameReport},
        step_params::StepOptions,
        uniforms::CapsuleSet,
        weights::WeightPrecision,
    },
    DeformableBackend, DeformableGpuState, DeformableSolverConfig, DynamicClothTopology,
    RenderMeshAsset, RodChain, RodComponent, SimulationCageComponent, TearingComponent,
    TearingMode,
};

fn read_positions(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    geometry: PublishedGeometry<'_>,
) -> Vec<f32> {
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
    slice.map_async(wgpu::MapMode::Read, move |result| {
        sender.send(result).unwrap();
    });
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
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features() & wgpu::Features::SHADER_F16,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let mut gpu = DeformableGpuState::new(&device, &queue);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mesh = build_cloth(
        &[[0., 2., 0.], [1., 2., 0.], [0., 3., 0.], [1., 3., 0.]],
        &[[0, 1, 2], [1, 3, 2]],
        &[true, false, false, false],
        MeshOptions::default(),
    )
    .unwrap();
    let config = DeformableSolverConfig {
        backend: DeformableBackend::Gpu,
        substeps: 2,
        iterations: 2,
        ..Default::default()
    };
    let dt = f64::from(config.fixed_dt);
    for tier in [ShaderTier::Fp32, ShaderTier::Fp16] {
        if !tier.supported(&device) {
            continue;
        }
        let precision = if tier.fp16() {
            WeightPrecision::Fp16
        } else {
            WeightPrecision::Fp32
        };
        let weights = gpu.shared_weights_for(&root, precision).unwrap();
        let pipelines = pollster::block_on(ComputePipelines::create(&device, tier)).unwrap();
        let mut trajectories = Vec::new();
        // 12 physics ticks at 30, 60 and 120 nominal render FPS.
        for frames in [6, 12, 24] {
            let buffers = SimulationBuffers::create(
                &mut gpu.pool,
                &mesh,
                BufferConfig::default(),
                tier.fp16(),
            )
            .unwrap();
            let solver = pollster::block_on(GpuSolverScheduler::new(
                &device,
                &queue,
                &pipelines,
                &buffers,
                weights.clone(),
            ))
            .unwrap();
            let before = gpu.pool.stats();
            let mut clock = FrameClock::new(&config, 8).unwrap();
            let mut publications = PublicationCounter::default();
            let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
            for _ in 0..frames {
                solver
                    .advance_frame(
                        &mut clock,
                        &config,
                        dt * 12.0 / f64::from(frames),
                        0,
                        |tick| {
                            (
                                StepOptions {
                                    gravity: 9.81 + tick.start_time(),
                                    ..Default::default()
                                },
                                CapsuleSet::default(),
                            )
                        },
                        &mut publications,
                    )
                    .unwrap();
            }
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            assert!(
                pollster::block_on(scope.pop()).is_none(),
                "{tier:?} GPU validation"
            );
            assert_eq!(publications.frames, frames);
            assert_eq!(publications.ticks, 12);
            assert_eq!(gpu.pool.stats(), before);
            let positions = read_positions(&device, &queue, solver.geometry());
            assert!(positions.iter().all(|value| value.is_finite()));
            assert!(
                (positions[5] - mesh.positions[1][1]).abs() > 1e-5,
                "cloth did not move"
            );
            trajectories.push(positions);
            drop(solver);
            buffers.retire(&mut gpu.pool);
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            gpu.pool.collect();
        }
        for trajectory in &trajectories[1..] {
            for (actual, expected) in trajectory.iter().zip(&trajectories[0]) {
                assert!(
                    (actual - expected).abs() <= 1e-4,
                    "{tier:?}: {actual} != {expected}"
                );
            }
        }
    }
}

fn read_storage_f32(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    source: &wgpu::Buffer,
    floats: usize,
) -> Vec<f32> {
    let size = (floats * std::mem::size_of::<f32>()) as u64;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rod scheduler test readback"),
        size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(source, 0, &readback, 0, size);
    queue.submit([encoder.finish()]);
    let slice = readback.slice(..);
    let (sender, receiver) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        sender.send(result).unwrap();
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    receiver.recv().unwrap().unwrap();
    let mapped = slice.get_mapped_range().unwrap();
    let values = bytemuck::cast_slice::<u8, f32>(&mapped).to_vec();
    drop(mapped);
    readback.unmap();
    values
}

fn segment_length_error(values: &[f32], rest_lengths: &[f32]) -> f32 {
    let mut error = 0.0;
    for (segment, rest) in rest_lengths.iter().copied().enumerate() {
        let a = segment * 4;
        let b = (segment + 1) * 4;
        let dx = values[b] - values[a];
        let dy = values[b + 1] - values[a + 1];
        let dz = values[b + 2] - values[a + 2];
        error += ((dx * dx + dy * dy + dz * dz).sqrt() - rest).abs();
    }
    error
}

#[test]
#[ignore = "requires GPU"]
fn gpu_rod_recovers_stretch_and_keeps_material_frames() {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features() & wgpu::Features::SHADER_F16,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let mut gpu = DeformableGpuState::new(&device, &queue);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let component = RodComponent {
        stretch_stiffness: 64.0,
        bend_stiffness: 0.02,
        twist_stiffness: 0.01,
        ..RodComponent::default()
    };
    let prepared = component
        .prepare(&[RodChain::new(vec![
            [0.0, 2.0, 0.0],
            [1.0, 2.0, 0.0],
            [2.0, 2.0, 0.0],
        ])])
        .unwrap();
    let rest_lengths: Vec<f32> = prepared
        .mesh
        .rod_seg_meta
        .iter()
        .map(|meta| meta[0])
        .collect();
    let config = DeformableSolverConfig {
        backend: DeformableBackend::Gpu,
        substeps: 2,
        iterations: 4,
        ..Default::default()
    };
    let tier = ShaderTier::Fp32;
    let weights = gpu
        .shared_weights_for(&root, WeightPrecision::Fp32)
        .unwrap();
    let pipelines = pollster::block_on(ComputePipelines::create(&device, tier)).unwrap();
    let buffers = SimulationBuffers::create(
        &mut gpu.pool,
        &prepared.mesh,
        BufferConfig::default(),
        false,
    )
    .unwrap();

    let mut displaced = prepared.mesh.positions.clone();
    displaced[1][0] += 0.40;
    displaced[2][0] += 0.40;
    let bytes = bytemuck::cast_slice(&displaced);
    for name in ["pos_curr", "pos_prev", "candidate", "inertial"] {
        queue.write_buffer(buffers.get(name), 0, bytes);
    }
    let before_flat: Vec<f32> = displaced.iter().flatten().copied().collect();
    let before_error = segment_length_error(&before_flat, &rest_lengths);

    let solver = pollster::block_on(GpuSolverScheduler::new(
        &device, &queue, &pipelines, &buffers, weights,
    ))
    .unwrap();
    let mut clock = FrameClock::new(&config, 8).unwrap();
    let mut options = StepOptions {
        gravity: 0.0,
        floor_y: -100.0,
        ..Default::default()
    };
    component.configure_step(&mut options, [0.0, 0.0, 0.0]);
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    for _ in 0..30 {
        solver
            .advance_frame(
                &mut clock,
                &config,
                f64::from(config.fixed_dt),
                0,
                |_| (options, CapsuleSet::default()),
                &mut (),
            )
            .unwrap();
    }
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert!(
        pollster::block_on(scope.pop()).is_none(),
        "rod GPU validation"
    );

    let positions = read_positions(&device, &queue, solver.geometry());
    let after_error = segment_length_error(&positions, &rest_lengths);
    assert!(
        after_error < before_error,
        "rod did not recover stretch: before={before_error}, after={after_error}"
    );
    assert!((positions[0] - displaced[0][0]).abs() < 1.0e-5);
    assert!((positions[1] - displaced[0][1]).abs() < 1.0e-5);
    assert!((positions[2] - displaced[0][2]).abs() < 1.0e-5);

    let geometry = solver.geometry();
    let director_buffer = geometry.rod_directors.expect("rod director buffer");
    let directors = read_storage_f32(
        &device,
        &queue,
        director_buffer,
        geometry.rod_segments as usize * 4,
    );
    assert!(directors.iter().all(|value| value.is_finite()));
    for director in directors.chunks_exact(4) {
        let length =
            (director[0] * director[0] + director[1] * director[1] + director[2] * director[2])
                .sqrt();
        assert!((length - 1.0).abs() < 1.0e-3);
    }

    let ribbons = solver.build_rod_ribbons([0.0, 2.0, 5.0], 0.01).unwrap();
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert_eq!(
        ribbons.vertices,
        prepared.mesh.rod_ribbon_nodes.len() as u32 * 2
    );
    let ribbon_positions = read_storage_f32(
        &device,
        &queue,
        ribbons.positions,
        ribbons.vertices as usize * 4,
    );
    let ribbon_normals = read_storage_f32(
        &device,
        &queue,
        ribbons.normals,
        ribbons.vertices as usize * 4,
    );
    let ribbon_tangents = read_storage_f32(
        &device,
        &queue,
        ribbons.tangents,
        ribbons.vertices as usize * 4,
    );
    assert!(ribbon_positions.iter().all(|value| value.is_finite()));
    assert!(ribbon_normals.iter().all(|value| value.is_finite()));
    assert!(ribbon_tangents.iter().all(|value| value.is_finite()));
    assert!(ribbon_tangents.chunks_exact(4).all(|t| {
        let length = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt();
        (length - 1.0).abs() < 1.0e-3 && (t[3] - 1.0).abs() < 1.0e-6
    }));

    drop(solver);
    buffers.retire(&mut gpu.pool);
}

#[test]
#[ignore = "requires GPU"]
fn gpu_tearing_splits_render_topology_and_solver_continues() {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features() & wgpu::Features::SHADER_F16,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();

    let mut gpu = DeformableGpuState::new(&device, &queue);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mesh = build_cloth(
        &[
            [0.0, 2.0, 0.0],
            [0.28, 2.0, 0.0],
            [0.0, 2.0, 0.28],
            [-0.28, 2.0, 0.0],
            [0.0, 2.0, -0.28],
        ],
        &[[0, 1, 2], [0, 2, 3], [0, 3, 4], [0, 4, 1]],
        &[true, false, false, false, false],
        MeshOptions {
            cluster_size: 2,
            ..Default::default()
        },
    )
    .unwrap();

    let tearing = TearingComponent {
        mode: TearingMode::DynamicVertexSplit,
        enable_plasticity: true,
        yield_threshold: 1.01,
        tear_threshold: 1.08,
        weakening_start: 1.01,
        weakening_rate: 200.0,
        min_strength: 1.02,
        event_capacity: 256,
        cluster_size: 2,
        reserve_ratio: 0.5,
        local_rebuild_rings: 1,
        ..TearingComponent::default()
    };
    let mut topology = DynamicClothTopology::new(mesh, tearing).unwrap();
    let original_dm = topology.mesh().face_dm_inv.clone();
    let damage = topology.prepare_damage().unwrap();
    let capacity = topology.capacity();

    let tier = ShaderTier::Fp32;
    let weights = gpu
        .shared_weights_for(&root, WeightPrecision::Fp32)
        .unwrap();
    let pipelines = pollster::block_on(ComputePipelines::create(&device, tier)).unwrap();
    let buffers = SimulationBuffers::create_with_damage(
        &mut gpu.pool,
        topology.mesh(),
        BufferConfig::default(),
        false,
        &damage,
        capacity,
        None,
    )
    .unwrap();

    // Stretch all four radial material connections far beyond the fracture
    // threshold while keeping the root vertex fixed.
    let mut displaced = topology.mesh().positions.clone();
    let root_x = displaced[0][0];
    let root_z = displaced[0][2];
    for position in &mut displaced[1..] {
        let dx = position[0] - root_x;
        let dz = position[2] - root_z;
        position[0] = root_x + dx * 2.4;
        position[2] = root_z + dz * 2.4;
    }
    let bytes = bytemuck::cast_slice(&displaced);
    for name in ["pos_curr", "pos_prev", "candidate", "inertial"] {
        queue.write_buffer(buffers.get(name), 0, bytes);
    }

    let solver = pollster::block_on(GpuSolverScheduler::new(
        &device,
        &queue,
        &pipelines,
        &buffers,
        weights.clone(),
    ))
    .unwrap();
    let config = DeformableSolverConfig {
        backend: DeformableBackend::Gpu,
        substeps: 1,
        iterations: 1,
        ..Default::default()
    };
    let mut clock = FrameClock::new(&config, 8).unwrap();
    let options = StepOptions {
        gravity: 0.0,
        floor_y: -100.0,
        mu: 0.0,
        ka: 0.0,
        damping: 0.0,
        enable_ee: false,
        ..Default::default()
    };

    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    solver
        .advance_frame(
            &mut clock,
            &config,
            f64::from(config.fixed_dt),
            0,
            |_| (options, CapsuleSet::default()),
            &mut (),
        )
        .unwrap();
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert!(
        pollster::block_on(scope.pop()).is_none(),
        "tear fracture GPU validation"
    );

    let synchronous = solver.collect_damage_readback().unwrap();
    let mut slot = AsyncSolverReadback::default();
    assert!(slot.try_damage(&buffers).unwrap().is_none());
    solver.begin_damage_readback(&mut slot).unwrap();
    assert!(slot.is_pending());
    assert!(solver.begin_damage_readback(&mut slot).is_err());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let readback = slot
        .try_damage(&buffers)
        .unwrap()
        .expect("completed damage snapshot");
    assert!(!slot.is_pending());
    assert_eq!(readback.events, synchronous.events);
    assert_eq!(readback.runtime.positions, synchronous.runtime.positions);
    assert_eq!(readback.runtime.velocities, synchronous.runtime.velocities);
    assert_eq!(
        readback.runtime.face_dm_inv,
        synchronous.runtime.face_dm_inv
    );
    assert_eq!(readback.runtime.face_area, synchronous.runtime.face_area);
    assert_eq!(
        readback.runtime.hinge_weight,
        synchronous.runtime.hinge_weight
    );
    assert_eq!(readback.runtime.edge_data, synchronous.runtime.edge_data);
    // Reuse the same staging allocation after unmapping.
    solver.begin_damage_readback(&mut slot).unwrap();
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert_eq!(
        slot.try_damage(&buffers).unwrap().unwrap().events,
        readback.events
    );
    assert!(
        readback
            .runtime
            .face_dm_inv
            .iter()
            .zip(&original_dm)
            .any(|(actual, rest)| { actual.iter().zip(rest).any(|(a, b)| (a - b).abs() > 1.0e-5) }),
        "elastoplastic yield did not update residual rest state"
    );
    assert!(
        readback
            .events
            .events
            .iter()
            .filter(|event| { event.kind == graphon_deform::DamageEventKind::EdgeBroken })
            .count()
            >= 2,
        "expected multiple radial fracture events"
    );
    let old_vertex_count = topology.mesh().positions.len();
    drop(solver);

    let update = topology.apply_readback(&readback).unwrap();
    assert!(update.changed, "fracture did not split material topology");
    assert!(update.new_vertices > 0);
    assert_eq!(
        update.render_indices.len(),
        topology.mesh().faces.len() * 3,
        "dynamic split must keep active triangles visible"
    );
    assert!(
        update
            .render_indices
            .iter()
            .any(|&index| index as usize >= old_vertex_count),
        "render topology does not reference duplicated crack vertices"
    );

    buffers.retire(&mut gpu.pool);
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    gpu.pool.collect();

    // Rebuild only at the safe synchronization point and continue the same
    // physical motion with duplicated velocities and plastic/damage history.
    assert!(
        topology
            .mesh()
            .face_dm_inv
            .iter()
            .zip(&original_dm)
            .any(|(actual, rest)| { actual.iter().zip(rest).any(|(a, b)| (a - b).abs() > 1.0e-5) }),
        "plastic rest state was lost during topology split"
    );
    let rebuilt_damage = topology.prepare_damage().unwrap();
    let rebuilt_buffers = SimulationBuffers::create_with_damage(
        &mut gpu.pool,
        topology.mesh(),
        BufferConfig::default(),
        false,
        &rebuilt_damage,
        update.capacity,
        Some(&update.velocities),
    )
    .unwrap();
    let rebuilt_solver = pollster::block_on(GpuSolverScheduler::new(
        &device,
        &queue,
        &pipelines,
        &rebuilt_buffers,
        weights,
    ))
    .unwrap();
    let mut rebuilt_clock = FrameClock::new(&config, 8).unwrap();
    let stable_options = StepOptions {
        gravity: 0.0,
        floor_y: -100.0,
        mu: 18.0,
        ka: 22.0,
        damping: 0.3,
        enable_ee: true,
        ..Default::default()
    };

    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    for _ in 0..8 {
        rebuilt_solver
            .advance_frame(
                &mut rebuilt_clock,
                &config,
                f64::from(config.fixed_dt),
                0,
                |_| (stable_options, CapsuleSet::default()),
                &mut (),
            )
            .unwrap();
    }
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert!(
        pollster::block_on(scope.pop()).is_none(),
        "post-tear solver GPU validation"
    );
    let final_positions = read_positions(&device, &queue, rebuilt_solver.geometry());
    assert!(final_positions.iter().all(|value| value.is_finite()));

    drop(rebuilt_solver);
    rebuilt_buffers.retire(&mut gpu.pool);
}

#[test]
#[ignore = "requires GPU"]
fn gpu_render_cage_reconstructs_normals_and_tangents() {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features() & wgpu::Features::SHADER_F16,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();

    let mut gpu = DeformableGpuState::new(&device, &queue);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mesh = build_cloth(
        &[
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 1.0],
        ],
        &[[0, 2, 1], [1, 2, 3]],
        &[],
        MeshOptions {
            cluster_size: 2,
            ..Default::default()
        },
    )
    .unwrap();
    let render_asset = RenderMeshAsset {
        positions: vec![
            [0.0, 0.10, 0.0],
            [1.0, 0.10, 0.0],
            [0.0, 0.10, 1.0],
            [1.0, 0.10, 1.0],
            [0.5, 0.10, 0.5],
        ],
        triangles: vec![[0, 2, 4], [0, 4, 1], [1, 4, 3], [3, 4, 2]],
        uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0], [0.5, 0.5]],
    };
    let render = SimulationCageComponent::default()
        .bind(&mesh, &render_asset)
        .unwrap();

    let tier = ShaderTier::Fp32;
    let weights = gpu
        .shared_weights_for(&root, WeightPrecision::Fp32)
        .unwrap();
    let pipelines = pollster::block_on(ComputePipelines::create(&device, tier)).unwrap();
    let buffers = SimulationBuffers::create_with_render_mesh(
        &mut gpu.pool,
        &mesh,
        BufferConfig::default(),
        false,
        &render,
    )
    .unwrap();
    let solver = pollster::block_on(GpuSolverScheduler::new(
        &device, &queue, &pipelines, &buffers, weights,
    ))
    .unwrap();

    let mut deformed = mesh.positions.clone();
    for position in &mut deformed {
        position[1] += 1.0;
    }
    queue.write_buffer(buffers.get("pos_curr"), 0, bytemuck::cast_slice(&deformed));

    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let published = solver.reconstruct_render_mesh().unwrap();
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert!(
        pollster::block_on(scope.pop()).is_none(),
        "render cage GPU validation"
    );

    assert_eq!(solver.geometry().vertices, 4);
    assert_eq!(published.vertices, 5);
    assert_eq!(published.faces, 4);
    assert_eq!(published.index_count, 12);

    let positions = read_storage_f32(
        &device,
        &queue,
        published.positions,
        published.vertices as usize * 4,
    );
    let normals = read_storage_f32(
        &device,
        &queue,
        published.normals,
        published.vertices as usize * 4,
    );
    let tangents = read_storage_f32(
        &device,
        &queue,
        published.tangents,
        published.vertices as usize * 4,
    );

    assert!(positions.iter().all(|value| value.is_finite()));
    assert!(normals.iter().all(|value| value.is_finite()));
    assert!(tangents.iter().all(|value| value.is_finite()));
    assert!((positions[4 * 4 + 1] - 1.10).abs() < 1.0e-4);

    // Half skin / half simulated pose: translate every cage target by two
    // metres relative to the simulated pose. The visual mesh moves by one
    // metre without changing the solver's authoritative position buffer.
    let mut anim = graphon_deform::animation::AnimationSample::empty(deformed.len());
    for (i, p) in deformed.iter().enumerate() {
        anim.set_pin(i as u32, glam::Vec3::new(p[0], p[1] + 2.0, p[2]), 0.5)
            .unwrap();
    }
    buffers.upload_animation_sample(&queue, &anim, &[]).unwrap();
    let blended = solver.reconstruct_render_mesh().unwrap();
    let blended_positions = read_storage_f32(
        &device,
        &queue,
        blended.positions,
        blended.vertices as usize * 4,
    );
    assert!((blended_positions[4 * 4 + 1] - 2.10).abs() < 1.0e-4);
    assert_eq!(
        read_positions(&device, &queue, solver.geometry()),
        deformed.iter().flatten().copied().collect::<Vec<_>>()
    );

    for (normal, tangent) in normals.chunks_exact(4).zip(tangents.chunks_exact(4)) {
        let n_len = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
        let t_len =
            (tangent[0] * tangent[0] + tangent[1] * tangent[1] + tangent[2] * tangent[2]).sqrt();
        let dot = normal[0] * tangent[0] + normal[1] * tangent[1] + normal[2] * tangent[2];
        assert!((n_len - 1.0).abs() < 1.0e-3);
        assert!((t_len - 1.0).abs() < 1.0e-3);
        assert!(dot.abs() < 1.0e-3);
        assert!((tangent[3].abs() - 1.0).abs() < 1.0e-5);
    }

    drop(solver);
    buffers.retire(&mut gpu.pool);
}

#[test]
#[ignore = "physical GPU, persistent structural events and conditional snapshot"]
fn gpu_streaming_damage_retains_events_without_freezing_quiet_ticks() {
    use graphon_deform::{damage::DamageEventKind, solver::gpu_schedule::SolverSubmissionBatch};
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    let info = adapter.get_info();
    assert!(matches!(
        info.device_type,
        wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
    ));
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features() & wgpu::Features::SHADER_F16,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let mut gpu = DeformableGpuState::new(&device, &queue);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let weights = gpu
        .shared_weights_for(&root, WeightPrecision::Fp32)
        .unwrap();
    let pipelines =
        pollster::block_on(ComputePipelines::create(&device, ShaderTier::Fp32)).unwrap();
    // Two disjoint fans: the second fracture can be generated after the
    // first positive header was submitted, without ambiguity about adjacency.
    let mut positions = Vec::new();
    let mut triangles = Vec::new();
    for fan in 0..2u32 {
        let x = fan as f32 * 4.0;
        positions.extend([
            [x, 2.0, 0.0],
            [x + 0.28, 2.0, 0.0],
            [x, 2.0, 0.28],
            [x - 0.28, 2.0, 0.0],
            [x, 2.0, -0.28],
        ]);
        let o = fan * 5;
        triangles.extend([
            [o, o + 1, o + 2],
            [o, o + 2, o + 3],
            [o, o + 3, o + 4],
            [o, o + 4, o + 1],
        ]);
    }
    let mesh = build_cloth(
        &positions,
        &triangles,
        &[
            true, false, false, false, false, true, false, false, false, false,
        ],
        MeshOptions {
            cluster_size: 2,
            ..Default::default()
        },
    )
    .unwrap();
    let config = DeformableSolverConfig {
        backend: DeformableBackend::Gpu,
        substeps: 1,
        iterations: 1,
        ..Default::default()
    };
    let dt = f64::from(config.fixed_dt);
    let options = StepOptions {
        gravity: 0.0,
        floor_y: -100.0,
        mu: 0.0,
        ka: 0.0,
        damping: 0.0,
        enable_ee: false,
        enable_vt: false,
        ..Default::default()
    };
    for tearing_enabled in [false, true] {
        let component = TearingComponent {
            mode: TearingMode::DynamicVertexSplit,
            enable_tearing: tearing_enabled,
            enable_plasticity: true,
            yield_threshold: 1.01,
            tear_threshold: 1.08,
            weakening_start: 1.01,
            weakening_rate: 200.0,
            min_strength: 1.02,
            event_capacity: 1,
            cluster_size: 2,
            ..Default::default()
        };
        let mut topology = DynamicClothTopology::new(mesh.clone(), component).unwrap();
        let damage = topology.prepare_streaming_damage().unwrap();
        let mut buffers = SimulationBuffers::create_with_damage(
            &mut gpu.pool,
            topology.mesh(),
            BufferConfig::default(),
            false,
            &damage,
            topology.capacity(),
            None,
        )
        .unwrap();
        buffers.enable_streaming_damage().unwrap();
        let solver = pollster::block_on(GpuSolverScheduler::new(
            &device,
            &queue,
            &pipelines,
            &buffers,
            weights.clone(),
        ))
        .unwrap();
        let mut clock = FrameClock::new(&config, 8).unwrap();
        let mut probe = AsyncSolverReadback::default();
        let mut full = AsyncSolverReadback::default();
        let step = |clock: &mut FrameClock| {
            solver
                .advance_frame(
                    clock,
                    &config,
                    dt,
                    0,
                    |_| (options, CapsuleSet::default()),
                    &mut (),
                )
                .unwrap()
        };
        let stretch = |fan: usize| {
            let raw = read_positions(&device, &queue, solver.geometry());
            let mut current: Vec<[f32; 4]> =
                raw.chunks_exact(4).map(|p| p.try_into().unwrap()).collect();
            let start = fan * 5;
            let root = current[start];
            for v in start + 1..start + 5 {
                for axis in 0..3 {
                    current[v][axis] =
                        root[axis] + (mesh.positions[v][axis] - mesh.positions[start][axis]) * 2.4;
                }
            }
            for name in ["pos_curr", "pos_prev", "candidate", "inertial"] {
                queue.write_buffer(buffers.get(name), 0, bytemuck::cast_slice(&current));
            }
        };
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        assert_eq!(step(&mut clock).total_ticks, 1);
        {
            let mut batch = SolverSubmissionBatch::new(&device, &queue);
            solver.begin_damage_probe(&mut probe, &mut batch).unwrap();
            assert!(probe.is_pending());
            assert!(probe.try_damage_header().unwrap().is_none());
            batch.flush();
        }
        // While the quiet header is outstanding, submit additional simulation.
        stretch(0);
        assert_eq!(step(&mut clock).total_ticks, 2);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        assert_eq!(probe.try_damage_header().unwrap().unwrap().count, 0);
        {
            let mut batch = SolverSubmissionBatch::new(&device, &queue);
            solver.begin_damage_probe(&mut probe, &mut batch).unwrap();
            batch.flush();
        }
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let first = probe.try_damage_header().unwrap().unwrap();
        assert!(!first.overflowed);
        if tearing_enabled {
            assert!(
                first.count > 0,
                "first fan did not produce structural events"
            );
        } else {
            assert_eq!(
                first.count, 0,
                "plastic-only changes must not fill structural stream"
            );
        }
        stretch(1);
        assert_eq!(step(&mut clock).total_ticks, 3);
        let expected = solver.collect_damage_readback().unwrap();
        assert!(!expected.events.overflowed);
        assert!(
            expected
                .runtime
                .face_dm_inv
                .iter()
                .zip(&mesh.face_dm_inv)
                .any(|(a, b)| a != b),
            "plastic state must still be updated"
        );
        if tearing_enabled {
            assert!(
                expected.events.reported_count > first.count,
                "late fracture must join the persistent stream"
            );
            assert!(expected
                .events
                .events
                .iter()
                .all(|e| e.kind != DamageEventKind::PlasticUpdate));
            assert!(expected
                .events
                .events
                .iter()
                .any(|e| e.kind == DamageEventKind::EdgeBroken && e.a < 5 && e.b < 5));
            assert!(expected
                .events
                .events
                .iter()
                .any(|e| e.kind == DamageEventKind::EdgeBroken && e.a >= 5 && e.b >= 5));
            {
                let mut batch = SolverSubmissionBatch::new(&device, &queue);
                solver
                    .begin_streaming_damage_snapshot(&mut full, &mut batch)
                    .unwrap();
                batch.flush();
            }
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let snapshot = full.try_damage(&buffers).unwrap().unwrap();
            assert_eq!(snapshot.events, expected.events);
            assert_eq!(snapshot.runtime.positions, expected.runtime.positions);
            assert_eq!(snapshot.runtime.velocities, expected.runtime.velocities);
            assert_eq!(snapshot.runtime.face_dm_inv, expected.runtime.face_dm_inv);
            assert_eq!(snapshot.runtime.face_area, expected.runtime.face_area);
            assert_eq!(snapshot.runtime.hinge_weight, expected.runtime.hinge_weight);
            assert_eq!(snapshot.runtime.edge_data, expected.runtime.edge_data);
            let update = topology.apply_readback(&snapshot).unwrap();
            assert!(update.new_vertices > 0);
            {
                let mut batch = SolverSubmissionBatch::new(&device, &queue);
                solver.begin_damage_probe(&mut probe, &mut batch).unwrap();
                batch.flush();
            }
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            assert_eq!(
                probe.try_damage_header().unwrap().unwrap().count,
                0,
                "snapshot must drain events exactly once"
            );
            println!(
                "streaming fracture: early={} latest={} new_vertices={} capacity={}",
                first.count,
                snapshot.events.reported_count,
                update.new_vertices,
                damage.component.event_capacity
            );
        } else {
            assert_eq!(expected.events.reported_count, 0);
            assert!(!full.is_pending());
            println!("plastic-only: 3 fixed ticks, zero structural events, no full snapshot");
        }
        assert!(pollster::block_on(scope.pop()).is_none());
        drop(solver);
        buffers.retire(&mut gpu.pool);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        gpu.pool.collect();
    }
    println!("physical GPU: {}", info.name);
}
