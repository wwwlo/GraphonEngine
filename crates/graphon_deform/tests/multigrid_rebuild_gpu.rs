use graphon_deform::{
    gpu::multigrid_rebuild::{GpuMultigridRebuild, GraphLayout},
    preprocess::{ClusterGraph, Csr},
};
use wgpu::util::DeviceExt;

static GPU_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn read(device: &wgpu::Device, queue: &wgpu::Queue, source: &wgpu::Buffer) -> Vec<u32> {
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: source.size(),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    enc.copy_buffer_to_buffer(source, 0, &staging, 0, source.size());
    queue.submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    staging
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let mapped = staging.slice(..).get_mapped_range().unwrap();
    let words = bytemuck::cast_slice::<u8, u32>(&mapped).to_vec();
    drop(mapped);
    staging.unmap();
    words
}

fn pack(layout: GraphLayout, graph: &Csr) -> Vec<u32> {
    let mut out = vec![0; (layout.input_bytes() / 4) as usize];
    out[0] = (graph.row_ptr.len() - 1) as u32;
    out[1] = graph.neighbors.len() as u32;
    out[4..4 + graph.row_ptr.len()].copy_from_slice(&graph.row_ptr);
    let at = layout.neighbor_offset() as usize;
    out[at..at + graph.neighbors.len()].copy_from_slice(&graph.neighbors);
    out
}

fn check(layout: GraphLayout, actual: &[u32], expected: &ClusterGraph) {
    assert_eq!(
        actual[..4],
        [
            expected.inv_size.len() as u32,
            expected.adjacency.neighbors.len() as u32,
            0,
            expected.id.len() as u32,
        ]
    );
    assert_eq!(
        &actual[4..4 + expected.adjacency.row_ptr.len()],
        &expected.adjacency.row_ptr
    );
    let at = layout.neighbor_offset() as usize;
    assert_eq!(
        &actual[at..at + expected.adjacency.neighbors.len()],
        &expected.adjacency.neighbors
    );
    let at = layout.ids_offset() as usize;
    assert_eq!(&actual[at..at + expected.id.len()], &expected.id);
    let at = layout.inverse_size_offset() as usize;
    for (a, b) in actual[at..].iter().zip(&expected.inv_size) {
        assert!((f32::from_bits(*a) - b).abs() <= 1e-7);
    }
}

#[test]
#[ignore = "physical GPU"]
fn gpu_multigrid_rebuild_matches_cpu_after_split() {
    let _guard = GPU_TEST_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let layout = GraphLayout {
        vertices: 16,
        neighbors: 64,
    };
    let chain = Csr {
        row_ptr: vec![0, 2, 5, 8, 10],
        neighbors: vec![0, 1, 0, 1, 2, 1, 2, 3, 2, 3],
    };
    let split = Csr {
        row_ptr: vec![0, 2, 4, 6, 8, 9],
        neighbors: vec![0, 1, 0, 1, 2, 3, 2, 3, 4],
    };
    let initial = pack(layout, &chain);
    let input = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::cast_slice(&initial),
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
    });
    let rebuild =
        pollster::block_on(GpuMultigridRebuild::new(&device, &input, layout, 2, 2)).unwrap();
    for graph in [&chain, &split, &chain] {
        let coarse = ClusterGraph::build(graph, 2).unwrap();
        let supers = ClusterGraph::build(&coarse.adjacency, 2).unwrap();
        queue.write_buffer(&input, 0, bytemuck::cast_slice(&pack(layout, graph)));
        let mut enc = device.create_command_encoder(&Default::default());
        rebuild.encode(&mut enc);
        queue.submit([enc.finish()]);
        check(layout, &read(&device, &queue, rebuild.coarse()), &coarse);
        check(layout, &read(&device, &queue, rebuild.supers()), &supers);
    }
    let mut bad = pack(layout, &chain);
    bad[0] = 17;
    queue.write_buffer(&input, 0, bytemuck::cast_slice(&bad));
    let mut enc = device.create_command_encoder(&Default::default());
    rebuild.encode(&mut enc);
    queue.submit([enc.finish()]);
    for output in [rebuild.coarse(), rebuild.supers()] {
        assert_eq!(&read(&device, &queue, output)[..3], &[0, 0, 1]);
    }
    println!("physical GPU: {}", adapter.get_info().name);
}

#[test]
fn multigrid_rebuild_shader_validates() {
    let module =
        naga::front::wgsl::parse_str(include_str!("../shaders/multigrid_rebuild.wgsl")).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
}

use graphon_deform::gpu::dynamic_topology::{
    EdgeState, FaceState, GpuTopologyRebuild, TopologyLayout, VertexState, INVALID,
};

fn quad() -> (Vec<VertexState>, Vec<FaceState>, Vec<EdgeState>) {
    let vertices = [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [1., 1., 0.]]
        .into_iter()
        .enumerate()
        .map(|(i, p)| VertexState {
            position: [p[0], p[1], p[2], 4.],
            previous: [p[0] - 0.1, p[1], p[2], 4.],
            velocity: [i as f32, 0.2, 0.3, 0.],
            rest: [p[0], p[1], p[2], 4.],
            pinned: if i == 1 { 1. } else { 0. },
            lineage: i as u32,
            ..Default::default()
        })
        .collect();
    let faces = vec![
        FaceState {
            indices: [0, 1, 2, 0],
            area: 1.,
            dm_inverse: [1., 2., 3., 4.],
            fiber: [1., 0., 0., 1.],
            ..Default::default()
        },
        FaceState {
            indices: [1, 3, 2, 0],
            area: 3.,
            dm_inverse: [4., 3., 2., 1.],
            fiber: [0., 1., 1., 0.],
            ..Default::default()
        },
    ];
    let edges = [
        [0, 1, 0, INVALID],
        [0, 2, 0, INVALID],
        [1, 2, 0, 1],
        [1, 3, 1, INVALID],
        [2, 3, 1, INVALID],
    ]
    .into_iter()
    .map(|metadata| {
        let interior = metadata[3] != INVALID;
        EdgeState {
            metadata,
            damage: [1., 0.25, 1.3, if interior { 1. } else { 0. }],
            hinge_weight: if interior { 0.75 } else { 0. },
            hinge_index: if interior { 0 } else { INVALID },
            ..Default::default()
        }
    })
    .collect();
    (vertices, faces, edges)
}

fn mark_cut(
    device: &wgpu::Device,
    state: &wgpu::Buffer,
    layout: TopologyLayout,
    encoder: &mut wgpu::CommandEncoder,
) {
    // GPU producer of a fracture flag. No queue write or CPU readback between
    // this pass and the topology/hierarchy transaction.
    let at = layout.edge_offset() + 2 * 12 + 8;
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("test fracture producer"),
        source: wgpu::ShaderSource::Wgsl(
            format!(
                "@group(0) @binding(0) var<storage, read_write> state: array<u32>;\n\
             @compute @workgroup_size(1) fn mark() {{ state[{at}u] = 1u; state[{}u] = 0u; }}",
                at + 1
            )
            .into(),
        ),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &shader,
        entry_point: Some("mark"),
        compilation_options: Default::default(),
        cache: None,
    });
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: state.as_entire_binding(),
        }],
    });
    let mut pass = encoder.begin_compute_pass(&Default::default());
    pass.set_pipeline(&pipeline);
    pass.set_bind_group(0, &bind, &[]);
    pass.dispatch_workgroups(1, 1, 1);
}

fn check_fine(layout: GraphLayout, actual: &[u32], expected: &Csr) {
    assert_eq!(
        &actual[..3],
        &[
            (expected.row_ptr.len() - 1) as u32,
            expected.neighbors.len() as u32,
            0
        ]
    );
    assert_eq!(&actual[4..4 + expected.row_ptr.len()], &expected.row_ptr);
    let at = layout.neighbor_offset() as usize;
    assert_eq!(
        &actual[at..at + expected.neighbors.len()],
        &expected.neighbors
    );
}

#[test]
#[ignore = "physical GPU"]
fn gpu_topology_transaction_preserves_state_and_rebuilds_hierarchy() {
    let _guard = GPU_TEST_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let (vertices, faces, edges) = quad();
    let layout = TopologyLayout {
        vertices: 8,
        faces: 2,
        edges: 6,
    };
    let graph_layout = layout.graph_layout().unwrap();
    let state = layout
        .create_state(&device, &vertices, &faces, &edges)
        .unwrap();
    let rebuild =
        pollster::block_on(GpuTopologyRebuild::new(&device, &state, layout, 2, 2)).unwrap();

    // Initial hierarchy, actual GPU fracture producer, two successful
    // transactions; no CPU involvement in the topology or hierarchy data.
    let mut enc = device.create_command_encoder(&Default::default());
    rebuild.encode(&mut enc);
    mark_cut(&device, &state, layout, &mut enc);
    rebuild.encode(&mut enc);
    rebuild.encode(&mut enc);
    queue.submit([enc.finish()]);
    let words = read(&device, &queue, &state);
    assert_eq!(&words[..11], &[6, 2, 6, 0, 0, 1, 6, 1, 0, 0, 0]);
    let at = layout.vertex_offset() as usize;
    let actual = bytemuck::cast_slice::<u32, VertexState>(&words[at..at + 6 * 20]);
    assert_eq!(actual[4].lineage, 1);
    assert_eq!(actual[5].lineage, 2);
    for v in actual {
        let src = vertices[v.lineage as usize];
        assert_eq!(v.position[..3], src.position[..3]);
        assert_eq!(v.previous[..3], src.previous[..3]);
        assert_eq!(v.velocity, src.velocity);
        assert_eq!(v.rest, src.rest);
        assert_eq!(v.pinned, src.pinned);
        assert_eq!(v.previous[3], v.position[3]);
    }
    for source in 0..4 {
        let mass: f32 = actual
            .iter()
            .filter(|v| v.lineage == source)
            .map(|v| v.position[3])
            .sum();
        assert!((mass - 4.).abs() < 1e-6);
    }
    assert_eq!(actual[1].position[3], 1.);
    assert_eq!(actual[4].position[3], 3.);
    assert_eq!(actual[2].position[3], 1.);
    assert_eq!(actual[5].position[3], 3.);
    let at = layout.face_offset() as usize;
    let actual_faces = bytemuck::cast_slice::<u32, FaceState>(&words[at..at + 2 * 16]);
    assert_eq!(actual_faces[0], faces[0]);
    assert_eq!(
        actual_faces[1],
        FaceState {
            indices: [4, 3, 5, 0],
            ..faces[1]
        }
    );
    let at = layout.edge_offset() as usize;
    let actual_edges = bytemuck::cast_slice::<u32, EdgeState>(&words[at..at + 6 * 12]);
    assert!(actual_edges
        .iter()
        .all(|e| e.metadata[3] == INVALID && e.hinge_index == INVALID && e.fractured == 0));
    assert!(actual_edges
        .iter()
        .all(|e| e.damage[1] == 0.25 && e.hinge_weight == 0.));
    let mean_rest_edge = actual_edges
        .iter()
        .map(|edge| {
            let a = actual[edge.metadata[0] as usize].rest;
            let b = actual[edge.metadata[1] as usize].rest;
            (0..3)
                .map(|k| (f64::from(a[k]) - f64::from(b[k])).powi(2))
                .sum::<f64>()
                .sqrt()
        })
        .sum::<f64>()
        / actual_edges.len() as f64;
    let expected = (2.35 * mean_rest_edge).powi(2);
    assert!((f64::from(f32::from_bits(words[11])) - expected).abs() < 1e-5);

    let at = layout.index_offset() as usize;
    assert_eq!(&words[at..at + 6], &[0, 1, 2, 4, 3, 5]);
    let fine = Csr {
        row_ptr: vec![0, 3, 6, 9, 12, 15, 18],
        neighbors: vec![0, 1, 2, 0, 1, 2, 0, 1, 2, 3, 4, 5, 3, 4, 5, 3, 4, 5],
    };
    fine.validate().unwrap();
    check_fine(graph_layout, &read(&device, &queue, rebuild.fine()), &fine);
    let coarse = ClusterGraph::build(&fine, 2).unwrap();
    let supers = ClusterGraph::build(&coarse.adjacency, 2).unwrap();
    check(
        graph_layout,
        &read(&device, &queue, rebuild.coarse()),
        &coarse,
    );
    check(
        graph_layout,
        &read(&device, &queue, rebuild.supers()),
        &supers,
    );

    // Capacity exhaustion after a previously successful transaction must not
    // destroy the original state or the last committed hierarchy.
    let small = TopologyLayout {
        vertices: 4,
        faces: 2,
        edges: 5,
    };
    let state = small
        .create_state(&device, &vertices, &faces, &edges)
        .unwrap();
    let rebuild =
        pollster::block_on(GpuTopologyRebuild::new(&device, &state, small, 2, 2)).unwrap();
    let mut enc = device.create_command_encoder(&Default::default());
    rebuild.encode(&mut enc);
    queue.submit([enc.finish()]);
    let mut before = read(&device, &queue, &state);
    assert_eq!(&before[..8], &[4, 2, 5, 1, 0, 0, 6, 1]);
    let old_fine = read(&device, &queue, rebuild.fine());
    let old_coarse = read(&device, &queue, rebuild.coarse());
    let old_super = read(&device, &queue, rebuild.supers());
    let mut enc = device.create_command_encoder(&Default::default());
    mark_cut(&device, &state, small, &mut enc);
    rebuild.encode(&mut enc);
    queue.submit([enc.finish()]);
    let at = (small.edge_offset() + 2 * 12 + 8) as usize;
    before[at] = 1;
    before[at + 1] = 0;
    assert_eq!(read(&device, &queue, &state), before);
    assert_eq!(read(&device, &queue, rebuild.transaction())[4], 2);
    assert_ne!(read(&device, &queue, rebuild.candidate_coarse())[2], 0);
    assert_eq!(read(&device, &queue, rebuild.fine()), old_fine);
    assert_eq!(read(&device, &queue, rebuild.coarse()), old_coarse);
    assert_eq!(read(&device, &queue, rebuild.supers()), old_super);
    println!(
        "physical topology transaction GPU: {}",
        adapter.get_info().name
    );
}

#[test]
fn dynamic_topology_shader_validates() {
    let module =
        naga::front::wgsl::parse_str(include_str!("../shaders/dynamic_topology_rebuild.wgsl"))
            .unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
#[ignore = "physical GPU, native neural kernels after GPU topology rebuild"]
fn gpu_rebuilt_multigrid_drives_native_neural_cycle() {
    use graphon_deform::{
        damage::DynamicTopologyCapacity,
        gpu::{
            compute::{ComputePipelines, ShaderTier},
            multigrid_publish::GpuMultigridPublication,
            simulation_buffers::{BufferConfig, SimulationBuffers},
        },
        preprocess::{build_cloth, MeshOptions},
        solver::{
            multigrid::{GridCounts, MultigridCycle},
            weights::WeightPrecision,
        },
        DeformableGpuState, TearingComponent,
    };
    let _guard = GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features()
            & (wgpu::Features::SHADER_F16 | wgpu::Features::SUBGROUP),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    // Force a real workgroup boundary crossing (64 -> 66 active vertices).
    // The isolated vertices also exercise the worst-case hierarchy capacity.
    let (mut vertices, faces, edges) = quad();
    for i in 4..64u32 {
        vertices.push(VertexState {
            position: [10. + i as f32, 0., 0., 1.],
            previous: [10. + i as f32, 0., 0., 1.],
            rest: [10. + i as f32, 0., 0., 1.],
            lineage: i,
            ..Default::default()
        });
    }
    let layout = TopologyLayout {
        vertices: 68,
        faces: 2,
        edges: 6,
    };
    let graph_layout = layout.graph_layout().unwrap();
    let raw: Vec<[f32; 3]> = vertices
        .iter()
        .map(|v| [v.position[0], v.position[1], v.position[2]])
        .collect();
    let mut raw_after = raw.clone();
    raw_after.extend([[4., 0., 0.], [4., 2., 0.]]);
    let mut before_mesh = build_cloth(
        &raw,
        &[[0, 1, 2], [1, 3, 2]],
        &[false; 64],
        MeshOptions::default(),
    )
    .unwrap();
    let mut after_mesh = build_cloth(
        &raw_after,
        &[[0, 1, 2], [64, 3, 65]],
        &[false; 66],
        MeshOptions::default(),
    )
    .unwrap();
    // Independently built CPU CSR, using the exact post-fracture numbering.
    for mesh in [&mut before_mesh, &mut after_mesh] {
        mesh.coarse = ClusterGraph::build(&mesh.fine, 2).unwrap();
        mesh.super_graph = ClusterGraph::build(&mesh.coarse.adjacency, 2).unwrap();
    }
    assert_eq!(before_mesh.positions.len(), 64);
    assert_eq!(after_mesh.positions.len(), 66);
    let damage = TearingComponent::default().prepare(&before_mesh).unwrap();
    let cap = DynamicTopologyCapacity {
        vertices: 68,
        faces: 2,
        edges: 6,
        hinges: 6,
        clusters: 68,
        supers: 68,
    };
    let cfg = BufferConfig::for_mesh(&before_mesh).unwrap();
    let gradients: Vec<[f32; 4]> = (0..66)
        .map(|i| {
            let f = i as f32 + 1.;
            [f * 0.2, -f * 0.1, f * 0.07, if i == 0 { 1. } else { 0. }]
        })
        .collect();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut gpu = DeformableGpuState::new(&device, &queue);
    for tier in [ShaderTier::Fp32, ShaderTier::Fp16, ShaderTier::Fp16Subgroup] {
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
        let buffers = SimulationBuffers::create_with_damage(
            &mut gpu.pool,
            &before_mesh,
            cfg,
            tier.fp16(),
            &damage,
            cap,
            None,
        )
        .unwrap();
        let state = layout
            .create_state(&device, &vertices, &faces, &edges)
            .unwrap();
        let rebuild =
            pollster::block_on(GpuTopologyRebuild::new(&device, &state, layout, 2, 2)).unwrap();
        let publication = pollster::block_on(GpuMultigridPublication::new(
            &device,
            &rebuild,
            graph_layout,
            &pipelines,
        ))
        .unwrap();
        let cycle = pollster::block_on(MultigridCycle::new_gpu_rebuilt(
            &device,
            &pipelines,
            &buffers,
            weights.clone(),
            &publication,
        ))
        .unwrap();
        let before_out = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 64 * 16,
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(buffers.get("grad_u32"), 0, bytemuck::cast_slice(&gradients));
        let mut enc = device.create_command_encoder(&Default::default());
        // Before the first successful topology publication, no neural
        // dispatch may run. Then execute initial and fractured cycles with
        // the SAME native bind groups, and no intervening host mapping.
        publication.encode(&mut enc);
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            cycle.encode(&mut pass);
        }
        rebuild.encode(&mut enc);
        publication.encode(&mut enc);
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            cycle.encode(&mut pass);
        }
        enc.copy_buffer_to_buffer(buffers.get("update_out"), 0, &before_out, 0, 64 * 16);
        mark_cut(&device, &state, layout, &mut enc);
        rebuild.encode(&mut enc);
        publication.encode(&mut enc);
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            cycle.encode(&mut pass);
        }
        queue.submit([enc.finish()]);
        let active = read(&device, &queue, publication.lookup("u_nedo").unwrap());
        assert_eq!(active, [66, 2, after_mesh.coarse.inv_size.len() as u32, 0]);
        let sp = read(&device, &queue, publication.lookup("sp").unwrap());
        assert_eq!(
            sp,
            [
                after_mesh.coarse.inv_size.len() as u32,
                after_mesh.super_graph.inv_size.len() as u32,
                u32::from(tier.fp16()),
                0
            ]
        );
        let args = read(&device, &queue, publication.indirect());
        assert_eq!(args.len(), 39);
        assert_eq!(args[0], 2);
        assert_eq!(args[36], 2);
        assert!(args.chunks_exact(3).all(|a| a[0] > 0 && a[1..] == [1, 1]));
        check_fine(
            graph_layout,
            &read(&device, &queue, rebuild.fine()),
            &after_mesh.fine,
        );
        let got_before = read(&device, &queue, &before_out);
        let got_after = read(&device, &queue, buffers.get("update_out"));
        for (mesh, got) in [(&before_mesh, &got_before), (&after_mesh, &got_after)] {
            let direct = SimulationBuffers::create(&mut gpu.pool, mesh, cfg, tier.fp16()).unwrap();
            let counts = GridCounts {
                vertices: mesh.positions.len() as u32,
                clusters: mesh.coarse.inv_size.len() as u32,
                supers: mesh.super_graph.inv_size.len() as u32,
            };
            let direct_cycle = pollster::block_on(MultigridCycle::new(
                &device,
                &pipelines,
                &direct,
                weights.clone(),
                counts,
            ))
            .unwrap();
            queue.write_buffer(
                direct.get("grad_u32"),
                0,
                bytemuck::cast_slice(&gradients[..counts.vertices as usize]),
            );
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_compute_pass(&Default::default());
                direct_cycle.encode(&mut pass);
            }
            queue.submit([enc.finish()]);
            let want = read(&device, &queue, direct.get("update_out"));
            let count = counts.vertices as usize * 4;
            let a = bytemuck::cast_slice::<u32, f32>(&got[..count]);
            let b = bytemuck::cast_slice::<u32, f32>(&want[..count]);
            assert!(
                b.iter().any(|x| x.abs() > 1e-8),
                "nontrivial CPU-oracle neural output"
            );
            let mut max_err = 0.0f32;
            for (&x, &y) in a.iter().zip(b) {
                assert!(x.is_finite() && y.is_finite());
                max_err = max_err.max((x - y).abs());
                assert!(
                    (x - y).abs() <= 1e-5 + 1e-4 * y.abs(),
                    "{tier:?}: {x} != {y}"
                );
            }
            println!(
                "{tier:?} active={} max_update_error={max_err:e}",
                counts.vertices
            );
        }
    }
    println!(
        "physical GPU neural publication: {}",
        adapter.get_info().name
    );
}

#[test]
fn multigrid_publish_shader_validates() {
    let source = include_str!("../shaders/multigrid_publish.wgsl");
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
#[ignore = "physical GPU, native solver fracture and subsequent fixed ticks"]
fn gpu_resident_cloth_runs_native_fracture_without_host_snapshot() {
    use graphon_deform::{
        gpu::{
            compute::{ComputePipelines, ShaderTier},
            resident_cloth::GpuResidentCloth,
            simulation_buffers::BufferConfig,
        },
        preprocess::{build_cloth, MeshOptions},
        solver::{
            gpu_schedule::GpuResidentClothScheduler, schedule::FrameClock,
            step_params::StepOptions, uniforms::CapsuleSet, weights::WeightPrecision,
        },
        DeformableBackend, DeformableGpuState, DeformableSolverConfig, TearingComponent,
        TearingMode,
    };
    let _guard = GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features()
            & (wgpu::Features::SHADER_F16 | wgpu::Features::SUBGROUP),
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let mesh = build_cloth(
        &[
            [0., 2., 0.],
            [0.28, 2., 0.],
            [0., 2., 0.28],
            [-0.28, 2., 0.],
            [0., 2., -0.28],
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
        weakening_rate: 200.,
        min_strength: 1.02,
        event_capacity: 256,
        cluster_size: 2,
        ..Default::default()
    };
    let config = DeformableSolverConfig {
        backend: DeformableBackend::Gpu,
        substeps: 2,
        iterations: 1,
        ..Default::default()
    };
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut gpu = DeformableGpuState::new(&device, &queue);
    for tier in [ShaderTier::Fp32, ShaderTier::Fp16, ShaderTier::Fp16Subgroup] {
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
        let (buffers, owner) = pollster::block_on(GpuResidentCloth::allocate(
            &device,
            &queue,
            &mut gpu.pool,
            &mesh,
            BufferConfig::for_mesh(&mesh).unwrap(),
            &pipelines,
            tearing,
            None,
        ))
        .unwrap();
        let solver = pollster::block_on(GpuResidentClothScheduler::new(
            &device, &queue, &pipelines, &buffers, weights, &owner,
        ))
        .unwrap();
        let mut displaced = mesh.positions.clone();
        let root_x = displaced[0][0];
        let root_z = displaced[0][2];
        for p in &mut displaced[1..] {
            p[0] = root_x + (p[0] - root_x) * 2.4;
            p[2] = root_z + (p[2] - root_z) * 2.4;
        }
        queue.write_buffer(buffers.get("pos_curr"), 0, bytemuck::cast_slice(&displaced));
        let options = StepOptions {
            gravity: 0.,
            floor_y: -100.,
            mu: 0.,
            ka: 0.,
            damping: 0.,
            enable_vt: true,
            enable_ee: true,
            rest_excl_r2: mesh.rest_excl_r2,
            ..Default::default()
        };
        let mut clock = FrameClock::new(&config, 8).unwrap();
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        // Actual native TearEdges emits the damage stream in the first
        // physical substep. The next substep runs on GPU-published topology.
        // No mappings or data-dependent host decisions before all ticks end.
        let report = solver
            .advance_frame(&mut clock, &config, f64::from(config.fixed_dt), 0, |_| {
                (options, CapsuleSet::default())
            })
            .unwrap();
        assert_eq!(report.steps, 1);
        let later = StepOptions {
            gravity: 9.81,
            ..options
        };
        let report = solver
            .advance_frame(
                &mut clock,
                &config,
                2. * f64::from(config.fixed_dt),
                0,
                |_| (later, CapsuleSet::default()),
            )
            .unwrap();
        assert_eq!(report.total_ticks, 3);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        assert!(
            pollster::block_on(scope.pop()).is_none(),
            "resident solver GPU validation"
        );
        let state = read(&device, &queue, owner.state());
        let n = state[0] as usize;
        assert!(
            n > mesh.positions.len(),
            "real native tear did not duplicate vertices"
        );
        assert_eq!(state[1], 4);
        assert!(state[5] > 0);
        assert_eq!(state[6], 12);
        let controls = read(&device, &queue, owner.transaction_control());
        assert!(controls[14] > 0, "no committed GPU transaction");
        assert_eq!(controls[13], 0, "final substep should be quiet");
        for slot in [0, 3, 6, 9] {
            assert_eq!(controls[slot], 0);
        }
        let event_header = read(&device, &queue, buffers.get("damage_events"));
        assert_eq!(&event_header[..2], &[0, 0]);
        let active = read(
            &device,
            &queue,
            owner.publication().lookup("u_nedo").unwrap(),
        );
        assert_eq!(active[0], n as u32);
        let state_vertices = owner.layout().vertex_offset() as usize;
        let state_edges = owner.layout().edge_offset() as usize;
        let live_edges = state[2] as usize;
        let mut total = 0.0f64;
        for i in 0..live_edges {
            let a = state[state_edges + i * 12] as usize;
            let b = state[state_edges + i * 12 + 1] as usize;
            total += (0..3)
                .map(|k| {
                    let a = f64::from(f32::from_bits(state[state_vertices + a * 20 + 12 + k]));
                    let b = f64::from(f32::from_bits(state[state_vertices + b * 20 + 12 + k]));
                    (a - b).powi(2)
                })
                .sum::<f64>()
                .sqrt();
        }
        let expected = (2.35 * total / live_edges as f64).powi(2);
        let radius = f64::from(f32::from_bits(state[11]));
        assert!(
            (radius - expected).abs() < 1e-5,
            "GPU rest radius {radius} vs CPU {expected}"
        );
        let sim = read(&device, &queue, buffers.get("sim"));
        let word =
            std::mem::offset_of!(graphon_deform::solver::uniforms::SimParams, rest_excl_r2) / 4;
        assert_eq!(
            sim[word], state[11],
            "native solver must consume committed radius"
        );
        let pos = read(&device, &queue, solver.current_positions());
        let pos = bytemuck::cast_slice::<u32, [f32; 4]>(&pos[..n * 4]);
        let velocities = read(&device, &queue, buffers.get("vel_curr"));
        let velocities = bytemuck::cast_slice::<u32, [f32; 4]>(&velocities[..n * 4]);
        let at = owner.layout().vertex_offset() as usize;
        let lineage = bytemuck::cast_slice::<u32, VertexState>(&state[at..at + n * 20]);
        for (i, p) in pos.iter().enumerate() {
            assert!(p.iter().all(|v| v.is_finite()));
            let original = lineage[i].lineage as usize;
            assert_eq!(velocities[i][3], mesh.pinned[original]);
            if original == 0 {
                assert!((p[1] - 2.).abs() < 1e-4, "pinned root moved");
            } else {
                assert!(
                    p[1] < 2. - 1e-5,
                    "split vertex {i} did not advance under gravity: {}",
                    p[1]
                );
            }
        }
        for source in 0..mesh.positions.len() {
            let mass: f32 = pos
                .iter()
                .zip(lineage)
                .filter(|(_, v)| v.lineage == source as u32)
                .map(|(p, _)| p[3])
                .sum();
            assert!(
                (mass - mesh.positions[source][3]).abs() < 1e-5,
                "mass lost for {source}"
            );
        }
        let indices = &state[(owner.index_offset_bytes() / 4) as usize
            ..(owner.index_offset_bytes() / 4) as usize + 12];
        assert!(indices.iter().any(|&v| v >= mesh.positions.len() as u32));
        assert!(indices.iter().all(|&v| v < n as u32));
        let native_faces = read(&device, &queue, buffers.get("faces"));
        for (tri, face) in indices.chunks_exact(3).zip(native_faces.chunks_exact(4)) {
            assert_eq!(tri, &face[..3]);
        }
        let face_dm = read(&device, &queue, buffers.get("face_dm_area"));
        let original_dm = bytemuck::cast_slice::<[f32; 4], u32>(&mesh.face_dm_inv);
        assert_ne!(
            &face_dm[..original_dm.len()],
            original_dm,
            "plastic deformation was lost"
        );
        // A quiet transaction must not copy even the unused tail of the
        // native graph publication. Poison only a reserved, inactive row.
        let row = owner.publication().lookup("csr_row_ptr").unwrap();
        let slot = owner.layout().vertices;
        assert!(slot > n as u32);
        let sentinel = 0x5aa5_3210u32;
        queue.write_buffer(row, u64::from(slot) * 4, bytemuck::bytes_of(&sentinel));
        let quiet = solver
            .advance_frame(&mut clock, &config, f64::from(config.fixed_dt), 0, |_| {
                (later, CapsuleSet::default())
            })
            .unwrap();
        assert_eq!(quiet.steps, 1);
        assert_eq!(read(&device, &queue, owner.transaction_control())[13], 0);
        assert_eq!(
            read(&device, &queue, row)[slot as usize],
            sentinel,
            "quiet substep copied reserved native CSR data"
        );
        println!(
            "{tier:?} native GPU fracture: vertices {}->{n}, generation={}, commits={}, ticks={}",
            mesh.positions.len(),
            state[5],
            controls[14],
            report.total_ticks
        );
    }
    println!("physical resident cloth GPU: {}", adapter.get_info().name);
}

#[test]
fn dynamic_topology_bridge_shader_validates() {
    let source = include_str!("../shaders/dynamic_topology_bridge.wgsl");
    let module = naga::front::wgsl::parse_str(source).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
}

fn render_cage_fixture() -> (
    graphon_deform::preprocess::PreparedMesh,
    graphon_deform::render_mesh::fracture::GpuFractureRenderPlan,
) {
    use graphon_deform::{
        preprocess::{build_cloth, MeshOptions},
        render_mesh::{fracture::FractureAwareCage, RenderMeshAsset, SimulationCageComponent},
    };
    let mesh = build_cloth(
        &[
            [0., 2., 0.],
            [0.28, 2., 0.],
            [0., 2., 0.28],
            [-0.28, 2., 0.],
            [0., 2., -0.28],
        ],
        &[[0, 1, 2], [0, 2, 3], [0, 3, 4], [0, 4, 1]],
        &[true, false, false, false, false],
        MeshOptions {
            cluster_size: 2,
            ..Default::default()
        },
    )
    .unwrap();
    // One authored visual triangle crosses the future radial crack.
    let visual = RenderMeshAsset {
        positions: vec![[-0.12, 2., 0.12], [0.12, 2., 0.12], [0.12, 2., 0.02]],
        triangles: vec![[0, 1, 2]],
        uvs: vec![[0., 1.], [1., 1.], [1., 0.]],
    };
    let cage = FractureAwareCage::new(
        &mesh,
        visual,
        vec![0],
        1,
        SimulationCageComponent::default(),
    )
    .unwrap();
    let plan = cage.prepare_gpu(&mesh).unwrap();
    (mesh, plan)
}

#[test]
fn gpu_visual_plan_preclips_potential_crack_preserves_attributes_and_area() {
    let (_, plan) = render_cage_fixture();
    assert_eq!(
        plan.vertex_count(),
        9,
        "one triangle should be split into three"
    );
    assert_eq!(plan.indices(), (0..9).collect::<Vec<_>>());
    assert_eq!(plan.surface_ranges, vec![(0, 9)]);
    let area: f32 = plan
        .rest_positions
        .chunks_exact(3)
        .map(|p| {
            let a = glam::Vec3::from_array(p[1]) - glam::Vec3::from_array(p[0]);
            let b = glam::Vec3::from_array(p[2]) - glam::Vec3::from_array(p[0]);
            a.cross(b).length() * 0.5
        })
        .sum();
    assert!((area - 0.012).abs() < 1e-6);
    let source = [[-0.12, 2., 0.12], [0.12, 2., 0.12], [0.12, 2., 0.02]];
    let mut intersection_count = 0;
    for (p, s) in plan.rest_positions.iter().zip(&plan.vertex_sources) {
        assert!((s.weights.iter().sum::<f32>() - 1.).abs() < 1e-6);
        for axis in 0..3 {
            let expected: f32 = s
                .vertices
                .iter()
                .zip(s.weights)
                .map(|(&v, w)| source[v as usize][axis] * w)
                .sum();
            assert!((p[axis] - expected).abs() < 1e-6);
        }
        if p[0].abs() < 1e-6 {
            intersection_count += 1;
        }
    }
    assert!(intersection_count >= 4);
}

#[test]
#[ignore = "physical GPU, fractured visual cage reconstruction and motion history"]
fn gpu_visual_cage_follows_native_fracture_without_host_rebinding() {
    use graphon_deform::{
        gpu::{
            compute::{ComputePipelines, ShaderTier},
            resident_cloth::GpuResidentCloth,
            resident_render_cage::GpuResidentRenderCage,
            simulation_buffers::BufferConfig,
        },
        solver::{
            gpu_schedule::GpuResidentClothScheduler, schedule::FrameClock,
            step_params::StepOptions, uniforms::CapsuleSet, weights::WeightPrecision,
        },
        DeformableBackend, DeformableGpuState, DeformableSolverConfig, TearingComponent,
        TearingMode,
    };
    let _guard = GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let (mesh, plan) = render_cage_fixture();
    let tearing = TearingComponent {
        mode: TearingMode::DynamicVertexSplit,
        enable_plasticity: true,
        yield_threshold: 1.01,
        tear_threshold: 1.08,
        weakening_start: 1.01,
        weakening_rate: 200.,
        min_strength: 1.02,
        event_capacity: 256,
        cluster_size: 2,
        ..Default::default()
    };
    let config = DeformableSolverConfig {
        backend: DeformableBackend::Gpu,
        substeps: 2,
        iterations: 1,
        ..Default::default()
    };
    let mut gpu = DeformableGpuState::new(&device, &queue);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let weights = gpu
        .shared_weights_for(&root, WeightPrecision::Fp32)
        .unwrap();
    let pipelines =
        pollster::block_on(ComputePipelines::create(&device, ShaderTier::Fp32)).unwrap();
    let (native, owner) = pollster::block_on(GpuResidentCloth::allocate(
        &device,
        &queue,
        &mut gpu.pool,
        &mesh,
        BufferConfig::for_mesh(&mesh).unwrap(),
        &pipelines,
        tearing,
        None,
    ))
    .unwrap();
    let solver = pollster::block_on(GpuResidentClothScheduler::new(
        &device, &queue, &pipelines, &native, weights, &owner,
    ))
    .unwrap();
    let cage =
        pollster::block_on(GpuResidentRenderCage::new(&device, &owner, &native, &plan)).unwrap();
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let snapshot = |src: &wgpu::Buffer| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: src.size(),
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    };
    let old_positions = snapshot(cage.current());
    let old_roots = snapshot(cage.roots());
    let old_normals = snapshot(cage.normals());
    let old_tangents = snapshot(cage.tangents());
    let mut enc = device.create_command_encoder(&Default::default());
    cage.encode(&mut enc, true);
    for (a, b) in [
        (cage.current(), &old_positions),
        (cage.roots(), &old_roots),
        (cage.normals(), &old_normals),
        (cage.tangents(), &old_tangents),
    ] {
        enc.copy_buffer_to_buffer(a, 0, b, 0, a.size());
    }
    queue.submit([enc.finish()]);
    let mut displaced = mesh.positions.clone();
    for p in &mut displaced[1..] {
        p[0] *= 2.4;
        p[2] *= 2.4;
    }
    queue.write_buffer(native.get("pos_curr"), 0, bytemuck::cast_slice(&displaced));
    let options = StepOptions {
        gravity: 0.,
        floor_y: -100.,
        mu: 0.,
        ka: 0.,
        damping: 0.,
        enable_vt: true,
        enable_ee: true,
        rest_excl_r2: mesh.rest_excl_r2,
        ..Default::default()
    };
    let mut clock = FrameClock::new(&config, 8).unwrap();
    solver
        .advance_frame(&mut clock, &config, f64::from(config.fixed_dt), 0, |_| {
            (options, CapsuleSet::default())
        })
        .unwrap();
    // A compute-only test producer separates one of the newly independent
    // triangles in Y. No CPU has inspected the fracture topology.
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("GPU crack opening test"),
        source: wgpu::ShaderSource::Wgsl(
            r#"
@group(0) @binding(0) var<storage, read> faces: array<vec4<u32>>;
@group(0) @binding(1) var<storage, read_write> pos: array<vec4<f32>>;
@compute @workgroup_size(1)
fn open_crack(){
    let f=faces[0];
    for(var i=0u;i<3u;i++){pos[f[i]].y+=0.3;}
}
"#
            .into(),
        ),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("open_crack"),
        compilation_options: Default::default(),
        cache: None,
    });
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: native.get("faces").as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: native.get("pos_curr").as_entire_binding(),
            },
        ],
    });
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    cage.encode(&mut enc, false);
    queue.submit([enc.finish()]);
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    assert!(
        pollster::block_on(scope.pop()).is_none(),
        "visual cage validation"
    );
    let state = read(&device, &queue, owner.state());
    assert_eq!(state[0], 12);
    let before = read(&device, &queue, &old_positions);
    assert_eq!(read(&device, &queue, cage.previous()), before);
    let after = read(&device, &queue, cage.current());
    let before = bytemuck::cast_slice::<u32, [f32; 4]>(&before);
    let after = bytemuck::cast_slice::<u32, [f32; 4]>(&after);
    for (p, r) in before.iter().zip(&plan.rest_positions) {
        for axis in 0..3 {
            assert!((p[axis] - r[axis]).abs() < 1e-5);
        }
    }
    let old = read(&device, &queue, &old_roots);
    let new = read(&device, &queue, cage.roots());
    let mut separated = 0;
    for i in 0..old.len() {
        for j in i + 1..old.len() {
            if old[i] == old[j] && new[i] != new[j] {
                separated += 1;
                assert!(
                    (after[i][1] - after[j][1]).abs() > 0.2,
                    "visual crack remained welded"
                );
            }
        }
    }
    assert!(separated >= 2, "no preclipped fan disconnected");
    for (a, b) in [
        (cage.normals(), cage.tangents()),
        (&old_normals, &old_tangents),
    ] {
        let n = read(&device, &queue, a);
        let t = read(&device, &queue, b);
        for (n, t) in bytemuck::cast_slice::<u32, [f32; 4]>(&n)
            .iter()
            .zip(bytemuck::cast_slice::<u32, [f32; 4]>(&t))
        {
            let nv = glam::Vec3::new(n[0], n[1], n[2]);
            let tv = glam::Vec3::new(t[0], t[1], t[2]);
            assert!((nv.length() - 1.).abs() < 1e-5);
            assert!((tv.length() - 1.).abs() < 1e-5);
            assert!(nv.dot(tv).abs() < 1e-5);
            assert_eq!(t[3].abs(), 1.);
        }
    }
    println!(
        "physical visual cage GPU: {}, {} stable slots, {} separated slot pairs",
        adapter.get_info().name,
        cage.vertices(),
        separated
    );
}

#[test]
fn resident_render_cage_shader_validates() {
    let module =
        naga::front::wgsl::parse_str(include_str!("../shaders/resident_render_cage.wgsl")).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
#[ignore = "physical GPU, multi-workgroup hierarchy rebuild"]
fn gpu_parallel_multigrid_matches_cpu_on_grid_star_and_disconnected_graphs() {
    let _guard = GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    fn graph(n: u32, edges: impl IntoIterator<Item = (u32, u32)>) -> Csr {
        let mut rows: Vec<_> = (0..n)
            .map(|i| std::collections::BTreeSet::from([i]))
            .collect();
        for (a, b) in edges {
            rows[a as usize].insert(b);
            rows[b as usize].insert(a);
        }
        let mut csr = Csr {
            row_ptr: vec![0],
            neighbors: Vec::new(),
        };
        for row in rows {
            csr.neighbors.extend(row);
            csr.row_ptr.push(csr.neighbors.len() as u32);
        }
        csr.validate().unwrap();
        csr
    }
    let n = 544;
    let grid_edges: Vec<_> = (0..n)
        .flat_map(|i| {
            [
                (i % 32 != 31).then_some((i, i + 1)),
                (i + 32 < n).then_some((i, i + 32)),
            ]
            .into_iter()
            .flatten()
        })
        .collect();
    let grid = graph(n, grid_edges.iter().copied());
    let split = graph(
        n,
        grid_edges
            .iter()
            .copied()
            .filter(|&(a, b)| a % 32 != 15 || b % 32 != 16),
    );
    let star = graph(n, (1..n - 13).map(|i| (0, i)));
    let interleaved = graph(n, (0..n - 3).map(|i| (i, i + 3)));
    let isolated = graph(n, []);
    let layout = GraphLayout {
        vertices: 560,
        neighbors: grid.neighbors.len() as u32,
    };
    let input = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::cast_slice(&pack(layout, &grid)),
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
    });
    for (coarse_size, super_size) in [(1, 1), (5, 7), (32, 8), (129, 97)] {
        let rebuild = pollster::block_on(GpuMultigridRebuild::new(
            &device,
            &input,
            layout,
            coarse_size,
            super_size,
        ))
        .unwrap();
        for g in [&grid, &split, &star, &interleaved, &isolated, &grid] {
            let expected = ClusterGraph::build(g, coarse_size as usize).unwrap();
            let supers = ClusterGraph::build(&expected.adjacency, super_size as usize).unwrap();
            queue.write_buffer(&input, 0, bytemuck::cast_slice(&pack(layout, g)));
            let mut enc = device.create_command_encoder(&Default::default());
            rebuild.encode(&mut enc);
            queue.submit([enc.finish()]);
            check(layout, &read(&device, &queue, rebuild.coarse()), &expected);
            check(layout, &read(&device, &queue, rebuild.supers()), &supers);
        }
        // Valid header and sorted rows, but asymmetric adjacency in a later
        // workgroup. The parallel validator must reject it.
        let mut bad = isolated.clone();
        let index = 500usize;
        bad.neighbors.insert(index + 1, 501);
        for p in &mut bad.row_ptr[index + 1..] {
            *p += 1;
        }
        queue.write_buffer(&input, 0, bytemuck::cast_slice(&pack(layout, &bad)));
        let mut enc = device.create_command_encoder(&Default::default());
        rebuild.encode(&mut enc);
        queue.submit([enc.finish()]);
        assert_ne!(read(&device, &queue, rebuild.coarse())[2], 0);
        assert_ne!(read(&device, &queue, rebuild.supers())[2], 0);
    }
    println!(
        "physical parallel multigrid: {}, {n} vertices, 24 valid and 4 invalid graph transactions",
        adapter.get_info().name
    );
}

#[test]
#[ignore = "physical GPU, animation lineage expansion after real fracture"]
fn gpu_resident_animation_follows_material_lineage_across_batched_ticks() {
    use graphon_deform::{
        animation::{AnimationCursor, AnimationFrame, AnimationSample},
        collision::PackedCollisionFrame,
        gpu::{
            compute::{ComputePipelines, ShaderTier},
            resident_cloth::GpuResidentCloth,
            resident_render_cage::GpuResidentRenderCage,
            simulation_buffers::BufferConfig,
        },
        solver::{
            gpu_schedule::{GpuResidentClothScheduler, SolverSubmissionBatch},
            schedule::FrameClock,
            step_params::StepOptions,
            weights::WeightPrecision,
        },
        DeformableBackend, DeformableGpuState, DeformableSolverConfig, TearingComponent,
        TearingMode,
    };
    let _guard = GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let (mesh, plan) = render_cage_fixture();
    let tearing = TearingComponent {
        mode: TearingMode::DynamicVertexSplit,
        enable_plasticity: true,
        yield_threshold: 1.01,
        tear_threshold: 1.08,
        weakening_start: 1.01,
        weakening_rate: 200.,
        min_strength: 1.02,
        event_capacity: 256,
        cluster_size: 2,
        ..Default::default()
    };
    let config = DeformableSolverConfig {
        backend: DeformableBackend::Gpu,
        substeps: 2,
        iterations: 1,
        ..Default::default()
    };
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut gpu = DeformableGpuState::new(&device, &queue);
    let weights = gpu
        .shared_weights_for(&root, WeightPrecision::Fp32)
        .unwrap();
    let pipelines =
        pollster::block_on(ComputePipelines::create(&device, ShaderTier::Fp32)).unwrap();
    let (buffers, owner) = pollster::block_on(GpuResidentCloth::allocate(
        &device,
        &queue,
        &mut gpu.pool,
        &mesh,
        BufferConfig::for_mesh(&mesh).unwrap(),
        &pipelines,
        tearing,
        None,
    ))
    .unwrap();
    let solver = pollster::block_on(GpuResidentClothScheduler::new(
        &device, &queue, &pipelines, &buffers, weights, &owner,
    ))
    .unwrap();
    let cage =
        pollster::block_on(GpuResidentRenderCage::new(&device, &owner, &buffers, &plan)).unwrap();
    let mut displaced = mesh.positions.clone();
    for p in &mut displaced[1..] {
        p[0] *= 2.4;
        p[2] *= 2.4;
    }
    queue.write_buffer(buffers.get("pos_curr"), 0, bytemuck::cast_slice(&displaced));
    let options = StepOptions {
        gravity: 0.,
        floor_y: -100.,
        mu: 0.,
        ka: 0.,
        damping: 0.,
        enable_vt: true,
        enable_ee: true,
        rest_excl_r2: mesh.rest_excl_r2,
        ..Default::default()
    };
    let rigid = PackedCollisionFrame {
        current: Default::default(),
        poses: Vec::new(),
    };
    let mut clock = FrameClock::new(&config, 8).unwrap();
    let mut cursor = AnimationCursor::default();
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut batch = SolverSubmissionBatch::new(&device, &queue);
    let mut sample = AnimationSample::empty(mesh.positions.len());
    sample.set_pin(0, glam::Vec3::new(0., 2., 0.), 1.).unwrap();
    sample
        .set_pin(1, glam::Vec3::new(0.7, 2., 0.), 0.25)
        .unwrap();
    sample
        .set_soft_attachment(2, glam::Vec3::new(0., 2., 0.7), 0.4)
        .unwrap();
    let first = AnimationFrame::next(None, sample.clone(), 0., 1);
    let dt = f64::from(config.fixed_dt);
    let report = solver
        .advance_batched(
            &mut clock,
            &config,
            dt,
            0,
            options,
            Some((&first, &mut cursor)),
            &mut (),
            &rigid,
            &mut batch,
        )
        .unwrap();
    assert_eq!(report.steps, 1);
    sample.targets[0][1] = 2.4;
    sample.targets[1][1] = 2.3;
    sample.targets[2][1] = 2.2;
    let second = AnimationFrame::next(Some(&first), sample.clone(), config.fixed_dt as f32, 1);
    let report = solver
        .advance_batched(
            &mut clock,
            &config,
            dt,
            0,
            options,
            Some((&second, &mut cursor)),
            &mut (),
            &rigid,
            &mut batch,
        )
        .unwrap();
    assert_eq!(report.total_ticks, 2);
    cage.encode(batch.encoder(), true);
    batch.flush();
    assert_eq!(batch.submissions, 1);
    assert_eq!(batch.maps_started, 0);
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
    let state = read(&device, &queue, owner.state());
    let n = state[0] as usize;
    assert!(n > mesh.positions.len());
    let at = owner.layout().vertex_offset() as usize;
    let lineage = bytemuck::cast_slice::<u32, VertexState>(&state[at..at + n * 20]);
    let pin = read(&device, &queue, buffers.get("pin_targets"));
    let visual = read(&device, &queue, owner.visual_animation_targets());
    let pos = read(&device, &queue, solver.current_positions());
    let pin = bytemuck::cast_slice::<u32, [f32; 4]>(&pin[..n * 4]);
    let visual = bytemuck::cast_slice::<u32, [f32; 4]>(&visual[..n * 4]);
    let pos = bytemuck::cast_slice::<u32, [f32; 4]>(&pos[..n * 4]);
    let expected = sample.pin_buffer();
    let mut pinned = 0;
    for (i, v) in lineage.iter().enumerate() {
        let src = v.lineage as usize;
        assert_eq!(pin[i], expected[src]);
        assert_eq!(visual[i], sample.targets[src]);
        if src == 0 {
            assert!(
                (pos[i][1] - 2.4).abs() < 1e-4,
                "split hard pin {i} did not follow animated target: {:?}",
                pos[i]
            );
            pinned += 1;
        }
    }
    assert!(pinned > 1);
    // Zero-tick animation updates are also GPU-expanded, and removing
    // animation clears all material and visual targets without a host remap.
    let mut zero = SolverSubmissionBatch::new(&device, &queue);
    solver
        .advance_batched(
            &mut clock,
            &config,
            0.,
            0,
            options,
            None,
            &mut (),
            &rigid,
            &mut zero,
        )
        .unwrap();
    zero.flush();
    assert!(read(&device, &queue, owner.visual_animation_targets())
        .iter()
        .all(|&x| x == 0));
    assert!(read(&device, &queue, buffers.get("pin_targets"))[..n * 4]
        .iter()
        .all(|&x| x == 0));
    println!(
        "physical resident animation: {}, {n} live vertices, {pinned} animated hard-pin copies",
        adapter.get_info().name
    );
}

#[test]
fn resident_animation_shader_validates() {
    let module =
        naga::front::wgsl::parse_str(include_str!("../shaders/resident_animation.wgsl")).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
#[ignore = "physical GPU, hierarchical prefix scan across many workgroups"]
fn gpu_multigrid_prefix_scan_handles_block_boundaries_and_capacity_reuse() {
    let _guard = GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let capacity = 8257u32;
    let layout = GraphLayout {
        vertices: capacity,
        neighbors: capacity * 3,
    };
    let graph = |n: u32, cut: bool| {
        let mut row_ptr = vec![0];
        let mut neighbors = Vec::new();
        let link = |i: u32| !cut || i % 11 != 0;
        for i in 0..n {
            if i > 0 && link(i - 1) {
                neighbors.push(i - 1);
            }
            neighbors.push(i);
            if i + 1 < n && link(i) {
                neighbors.push(i + 1);
            }
            row_ptr.push(neighbors.len() as u32);
        }
        Csr { row_ptr, neighbors }
    };
    let input = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("multi-block scan input"),
        contents: bytemuck::cast_slice(&pack(layout, &graph(capacity, false))),
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
    });
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut transactions = 0;
    for (a, b) in [(1, 1), (3, 5), (16, 7)] {
        let rebuild =
            pollster::block_on(GpuMultigridRebuild::new(&device, &input, layout, a, b)).unwrap();
        for n in [8193, 1, 63, 64, 65, 127, 128, 129, 4095, 4096, 4097, 8257] {
            let csr = graph(n, transactions % 2 == 0);
            let expected = ClusterGraph::build(&csr, a as usize).unwrap();
            let supers = ClusterGraph::build(&expected.adjacency, b as usize).unwrap();
            queue.write_buffer(&input, 0, bytemuck::cast_slice(&pack(layout, &csr)));
            let mut enc = device.create_command_encoder(&Default::default());
            rebuild.encode(&mut enc);
            queue.submit([enc.finish()]);
            check(layout, &read(&device, &queue, rebuild.coarse()), &expected);
            check(layout, &read(&device, &queue, rebuild.supers()), &supers);
            transactions += 1;
        }
    }
    assert!(pollster::block_on(scope.pop()).is_none());
    println!("physical hierarchical prefix scan: {}, {capacity} vertex capacity, {transactions} transactions",adapter.get_info().name);
}

#[test]
#[ignore = "physical GPU, parallel fine CSR across large fractured topology"]
fn gpu_fine_csr_rebuild_matches_independent_triangle_oracle_after_many_cuts() {
    let _guard = GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let quads = 1025u32;
    let original = quads * 4;
    let layout = TopologyLayout {
        vertices: quads * 6,
        faces: quads * 2,
        edges: quads * 6,
    };
    let graph_layout = layout.graph_layout().unwrap();
    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    let mut edges = Vec::new();
    for q in 0..quads {
        let (mut vs, mut fs, mut es) = quad();
        for v in &mut vs {
            v.lineage += q * 4;
        }
        for f in &mut fs {
            for v in &mut f.indices[..3] {
                *v += q * 4;
            }
        }
        for e in &mut es {
            e.metadata[0] += q * 4;
            e.metadata[1] += q * 4;
            e.metadata[2] += q * 2;
            if e.metadata[3] != INVALID {
                e.metadata[3] += q * 2;
            }
        }
        vertices.extend(vs);
        faces.extend(fs);
        edges.extend(es);
    }
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let state = layout
        .create_state(&device, &vertices, &faces, &edges)
        .unwrap();
    let rebuild =
        pollster::block_on(GpuTopologyRebuild::new(&device, &state, layout, 3, 5)).unwrap();
    let mut enc = device.create_command_encoder(&Default::default());
    rebuild.encode(&mut enc);
    queue.submit([enc.finish()]);
    let initial = read(&device, &queue, &state);
    assert_eq!(
        &initial[..6],
        &[original, quads * 2, quads * 5, quads, 0, 0]
    );

    // Device-only damage producer marks alternating interior edges.
    // The initial transaction preserves source edge order.
    let offset = layout.edge_offset();
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("multi-quad GPU fracture producer"),
        source: wgpu::ShaderSource::Wgsl(
            format!(
                r#"
@group(0) @binding(0) var<storage,read_write> state:array<u32>;
@compute @workgroup_size(64)
fn mark(@builtin(global_invocation_id) id:vec3<u32>){{
    let q=id.x*2u;
    if(q>={quads}u){{return;}}
    let at={offset}u+(q*5u+2u)*12u;
    state[at+8u]=1u;state[at+9u]=0u;
}}
"#
            )
            .into(),
        ),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("mark"),
        compilation_options: Default::default(),
        cache: None,
    });
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: state.as_entire_binding(),
        }],
    });
    let cuts = quads.div_ceil(2);
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.dispatch_workgroups(cuts.div_ceil(64), 1, 1);
    }
    rebuild.encode(&mut enc);
    // Repeated transaction ensures cursor and scratch reset.
    rebuild.encode(&mut enc);
    queue.submit([enc.finish()]);
    let words = read(&device, &queue, &state);
    let n = original + cuts * 2;
    assert_eq!(
        &words[..8],
        &[
            n,
            quads * 2,
            quads * 5 + cuts,
            quads - cuts,
            0,
            1,
            quads * 6,
            1
        ]
    );
    let mut rows: Vec<_> = (0..n)
        .map(|i| std::collections::BTreeSet::from([i]))
        .collect();
    let mut expected_indices = Vec::new();
    let mut next = original;
    for q in 0..quads {
        let a = q * 4;
        let second = if q % 2 == 0 {
            let t = [next, a + 3, next + 1];
            next += 2;
            t
        } else {
            [a + 1, a + 3, a + 2]
        };
        for tri in [[a, a + 1, a + 2], second] {
            expected_indices.extend(tri);
            for u in tri {
                for v in tri {
                    rows[u as usize].insert(v);
                }
            }
        }
    }
    assert_eq!(next, n);
    let index_at = layout.index_offset() as usize;
    assert_eq!(
        &words[index_at..index_at + expected_indices.len()],
        &expected_indices
    );

    let mut masses = vec![0.0f32; original as usize];
    let at = layout.vertex_offset() as usize;
    let live = bytemuck::cast_slice::<u32, VertexState>(&words[at..at + n as usize * 20]);
    for v in live {
        let authored = vertices[v.lineage as usize];
        assert_eq!(v.position[..3], authored.position[..3]);
        assert_eq!(v.previous[..3], authored.previous[..3]);
        assert_eq!(v.velocity, authored.velocity);
        assert_eq!(v.rest, authored.rest);
        assert_eq!(v.pinned, authored.pinned);
        assert_eq!(v.position[3], v.previous[3]);
        masses[v.lineage as usize] += v.position[3];
    }
    assert!(masses.iter().all(|&m| (m - 4.).abs() < 1e-6));
    let edge_at = layout.edge_offset() as usize;
    let actual_edges =
        bytemuck::cast_slice::<u32, EdgeState>(&words[edge_at..edge_at + words[2] as usize * 12]);
    let hinge_at = layout.hinge_offset() as usize;
    let actual_hinges = &words[hinge_at..hinge_at + words[3] as usize * 8];
    let mut edge_id = 0;
    let mut hinge_id = 0;
    for authored in &edges {
        let [a, b, f0, f1] = authored.metadata;
        let map = |f: u32, v: u32| {
            let k = faces[f as usize].indices[..3]
                .iter()
                .position(|&x| x == v)
                .unwrap();
            expected_indices[f as usize * 3 + k]
        };
        let (a0, b0) = (map(f0, a), map(f0, b));
        let check_edge = |id: usize, u: u32, v: u32, left: u32, right: u32, hinge: u32| {
            let e = actual_edges[id];
            assert_eq!(e.metadata, [u.min(v), u.max(v), left, right]);
            assert_eq!(e.hinge_index, hinge);
            assert_eq!(e.damage[..3], authored.damage[..3]);
            assert_eq!(e.fractured, 0);
            if right == INVALID {
                assert_eq!(e.hinge_weight, 0.);
                assert_eq!(e.damage[3], 0.);
            } else {
                assert_eq!(e.hinge_weight, authored.hinge_weight);
                assert_eq!(e.damage[3], authored.damage[3]);
            }
        };
        if f1 == INVALID {
            check_edge(edge_id, a0, b0, f0, INVALID, INVALID);
            edge_id += 1;
        } else {
            let (a1, b1) = (map(f1, a), map(f1, b));
            if a0 == a1 && b0 == b1 {
                check_edge(edge_id, a0, b0, f0, f1, hinge_id as u32);
                let opposite = |f: u32| {
                    expected_indices[f as usize * 3..f as usize * 3 + 3]
                        .iter()
                        .copied()
                        .find(|&v| v != a0 && v != b0)
                        .unwrap()
                };
                assert_eq!(
                    &actual_hinges[hinge_id * 8..hinge_id * 8 + 8],
                    &[
                        opposite(f0),
                        opposite(f1),
                        a0.min(b0),
                        a0.max(b0),
                        authored.hinge_weight.to_bits(),
                        0,
                        0,
                        0
                    ]
                );
                hinge_id += 1;
                edge_id += 1;
            } else {
                check_edge(edge_id, a0, b0, f0, INVALID, INVALID);
                check_edge(edge_id + 1, a1, b1, f1, INVALID, INVALID);
                edge_id += 2;
            }
        }
    }
    assert_eq!(edge_id, actual_edges.len());
    assert_eq!(hinge_id, words[3] as usize);

    let mut expected = Csr {
        row_ptr: vec![0],
        neighbors: Vec::new(),
    };
    for row in rows {
        expected.neighbors.extend(row);
        expected.row_ptr.push(expected.neighbors.len() as u32);
    }
    expected.validate().unwrap();
    check_fine(
        graph_layout,
        &read(&device, &queue, rebuild.fine()),
        &expected,
    );
    let coarse = ClusterGraph::build(&expected, 3).unwrap();
    let supers = ClusterGraph::build(&coarse.adjacency, 5).unwrap();
    check(
        graph_layout,
        &read(&device, &queue, rebuild.coarse()),
        &coarse,
    );
    check(
        graph_layout,
        &read(&device, &queue, rebuild.supers()),
        &supers,
    );
    assert!(pollster::block_on(scope.pop()).is_none());
    println!(
        "physical parallel fine CSR: {}, {} -> {} vertices, {} independent cuts, {} CSR entries",
        adapter.get_info().name,
        original,
        n,
        cuts,
        expected.neighbors.len()
    );
}

#[test]
#[ignore = "physical GPU, independent edge-capacity rollback and retry"]
fn gpu_parallel_edge_allocation_rolls_back_without_losing_last_hierarchy() {
    let _guard = GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let (vertices, faces, edges) = quad();
    // Splitting has sufficient vertex reserve; only the edge allocator
    // must reject the transaction. This is distinct from vertex overflow.
    let layout = TopologyLayout {
        vertices: 8,
        faces: 2,
        edges: 5,
    };
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let state = layout
        .create_state(&device, &vertices, &faces, &edges)
        .unwrap();
    let rebuild =
        pollster::block_on(GpuTopologyRebuild::new(&device, &state, layout, 2, 2)).unwrap();
    let mut enc = device.create_command_encoder(&Default::default());
    rebuild.encode(&mut enc);
    queue.submit([enc.finish()]);
    let initial = read(&device, &queue, &state);
    assert_eq!(&initial[..8], &[4, 2, 5, 1, 0, 0, 6, 1]);
    let fine = read(&device, &queue, rebuild.fine());
    let coarse = read(&device, &queue, rebuild.coarse());
    let supers = read(&device, &queue, rebuild.supers());
    let mut enc = device.create_command_encoder(&Default::default());
    mark_cut(&device, &state, layout, &mut enc);
    rebuild.encode(&mut enc);
    queue.submit([enc.finish()]);
    let candidate = read(&device, &queue, rebuild.transaction());
    assert_eq!(candidate[0], 6, "vertex allocation must have succeeded");
    assert_eq!(candidate[4], 2, "edge capacity must reject the transaction");
    let at = (layout.edge_offset() + 2 * 12 + 8) as usize;
    let mut marked = initial.clone();
    marked[at] = 1;
    marked[at + 1] = 0;
    assert_eq!(read(&device, &queue, &state), marked);
    assert_eq!(read(&device, &queue, rebuild.fine()), fine);
    assert_eq!(read(&device, &queue, rebuild.coarse()), coarse);
    assert_eq!(read(&device, &queue, rebuild.supers()), supers);
    // Correct the test-only damage input, then retry with the same buffers.
    queue.write_buffer(
        &state,
        at as u64 * 4,
        bytemuck::cast_slice(&initial[at..at + 2]),
    );
    let mut enc = device.create_command_encoder(&Default::default());
    rebuild.encode(&mut enc);
    queue.submit([enc.finish()]);
    let recovered = read(&device, &queue, &state);
    assert_eq!(&recovered[..8], &initial[..8]);
    // The failed transaction may have touched inactive candidate capacity;
    // compare only the authoritative live streams and graph rows.
    for (offset, words) in [
        (layout.vertex_offset(), 4 * 20),
        (layout.face_offset(), 2 * 16),
        (layout.edge_offset(), 5 * 12),
        (layout.hinge_offset(), 8),
        (layout.index_offset(), 6),
    ] {
        let at = offset as usize;
        assert_eq!(&recovered[at..at + words], &initial[at..at + words]);
    }
    let expected = Csr {
        row_ptr: vec![0, 3, 7, 11, 14],
        neighbors: vec![0, 1, 2, 0, 1, 2, 3, 0, 1, 2, 3, 1, 2, 3],
    };
    check_fine(
        layout.graph_layout().unwrap(),
        &read(&device, &queue, rebuild.fine()),
        &expected,
    );
    assert!(pollster::block_on(scope.pop()).is_none());
    println!(
        "physical edge allocation rollback and retry: {}",
        adapter.get_info().name
    );
}

#[test]
#[ignore = "physical GPU, native element deactivation without readback"]
fn gpu_resident_element_deactivation_compacts_indices_and_removes_visual_faces() {
    use graphon_deform::{
        gpu::{
            compute::{ComputePipelines, ShaderTier},
            resident_cloth::GpuResidentCloth,
            resident_render_cage::GpuResidentRenderCage,
            simulation_buffers::BufferConfig,
        },
        preprocess::{build_cloth, MeshOptions},
        render_mesh::{fracture::FractureAwareCage, RenderMeshAsset, SimulationCageComponent},
        solver::{
            gpu_schedule::GpuResidentClothScheduler, schedule::FrameClock,
            step_params::StepOptions, uniforms::CapsuleSet, weights::WeightPrecision,
        },
        DeformableBackend, DeformableGpuState, DeformableSolverConfig, TearingComponent,
        TearingMode,
    };
    let _guard = GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();
    let positions = [
        [0., 2., 0.],
        [0.28, 2., 0.],
        [0., 2., 0.28],
        [10., 2., 0.],
        [10.28, 2., 0.],
        [10., 2., 0.28],
    ];
    let triangles = [[0, 1, 2], [3, 4, 5]];
    let mesh = build_cloth(
        &positions,
        &triangles,
        &[true, false, false, true, false, false],
        MeshOptions {
            cluster_size: 2,
            ..Default::default()
        },
    )
    .unwrap();
    let visual = RenderMeshAsset {
        positions: positions.to_vec(),
        triangles: triangles.to_vec(),
        uvs: vec![[0., 0.], [1., 0.], [0., 1.], [0., 0.], [1., 0.], [0., 1.]],
    };
    let plan = FractureAwareCage::new(
        &mesh,
        visual,
        vec![0, 0],
        1,
        SimulationCageComponent::default(),
    )
    .unwrap()
    .prepare_gpu(&mesh)
    .unwrap();
    let config = DeformableSolverConfig {
        backend: DeformableBackend::Gpu,
        substeps: 2,
        iterations: 1,
        ..Default::default()
    };
    let tearing = TearingComponent {
        mode: TearingMode::ElementDeactivation,
        enable_plasticity: false,
        yield_threshold: 1.01,
        tear_threshold: 1.08,
        weakening_start: 1.01,
        weakening_rate: 200.,
        min_strength: 1.02,
        event_capacity: 64,
        cluster_size: 2,
        ..Default::default()
    };
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut gpu = DeformableGpuState::new(&device, &queue);
    let weights = gpu
        .shared_weights_for(&root, WeightPrecision::Fp32)
        .unwrap();
    let pipelines =
        pollster::block_on(ComputePipelines::create(&device, ShaderTier::Fp32)).unwrap();
    let (buffers, owner) = pollster::block_on(GpuResidentCloth::allocate(
        &device,
        &queue,
        &mut gpu.pool,
        &mesh,
        BufferConfig::for_mesh(&mesh).unwrap(),
        &pipelines,
        tearing,
        None,
    ))
    .unwrap();
    let solver = pollster::block_on(GpuResidentClothScheduler::new(
        &device, &queue, &pipelines, &buffers, weights, &owner,
    ))
    .unwrap();
    let cage =
        pollster::block_on(GpuResidentRenderCage::new(&device, &owner, &buffers, &plan)).unwrap();
    let mut displaced = mesh.positions.clone();
    for p in &mut displaced[1..3] {
        p[0] *= 3.;
        p[2] *= 3.;
    }
    queue.write_buffer(buffers.get("pos_curr"), 0, bytemuck::cast_slice(&displaced));
    let options = StepOptions {
        gravity: 0.,
        floor_y: -100.,
        mu: 0.,
        ka: 0.,
        damping: 0.,
        enable_vt: true,
        enable_ee: true,
        rest_excl_r2: mesh.rest_excl_r2,
        ..Default::default()
    };
    let mut clock = FrameClock::new(&config, 8).unwrap();
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let dt = f64::from(config.fixed_dt);
    solver
        .advance_frame(&mut clock, &config, dt, 0, |_| {
            (options, CapsuleSet::default())
        })
        .unwrap();
    let mut enc = device.create_command_encoder(&Default::default());
    cage.encode(&mut enc, true);
    queue.submit([enc.finish()]);
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let err = pollster::block_on(scope.pop());
    assert!(err.is_none(), "{err:?}");
    let state = read(&device, &queue, owner.state());
    assert_eq!(&state[..8], &[6, 2, 3, 0, 0, 1, 3, 1]);
    let f = owner.layout().face_offset() as usize;
    assert_eq!(state[f + 3], 1);
    assert_eq!(state[f + 4], 0);
    assert_eq!(state[f + 16 + 3], 0);
    let at = owner.layout().index_offset() as usize;
    assert_eq!(&state[at..at + 3], &mesh.faces[1][..3]);
    let positions = read(&device, &queue, cage.current());
    let positions = bytemuck::cast_slice::<u32, [f32; 4]>(&positions);
    assert_eq!(positions[0], positions[1]);
    assert_eq!(positions[1], positions[2]);
    assert_ne!(positions[3], positions[4]);
    assert_eq!(
        &read(&device, &queue, buffers.get("damage_events"))[..2],
        &[0, 0]
    );
    let edge_tail = read(&device, &queue, buffers.get("edges"));
    assert!(edge_tail[6..].iter().all(|&x| x == INVALID));
    let before = state;
    // Stretch the remaining intact triangle using its original material
    // vertex IDs. Even an entirely deactivated mesh must retain a valid
    // singleton neural graph and execute subsequent ticks without a map.
    for p in &mut displaced[4..6] {
        p[0] = 10. + (p[0] - 10.) * 3.;
        p[2] *= 3.;
    }
    queue.write_buffer(
        buffers.get("pos_curr"),
        3 * 16,
        bytemuck::cast_slice(&displaced[3..]),
    );
    solver
        .advance_frame(&mut clock, &config, dt * 2., 0, |_| {
            (options, CapsuleSet::default())
        })
        .unwrap();
    let mut enc = device.create_command_encoder(&Default::default());
    cage.encode(&mut enc, false);
    queue.submit([enc.finish()]);
    let state = read(&device, &queue, owner.state());
    assert_eq!(&state[..8], &[6, 2, 0, 0, 0, 2, 0, 1]);
    assert_eq!(state[11], 0);
    assert!(state[5] > before[5]);
    assert_eq!(
        &read(&device, &queue, buffers.get("damage_events"))[..2],
        &[0, 0]
    );
    let graph = read(
        &device,
        &queue,
        owner.publication().lookup("csr_row_ptr").unwrap(),
    );
    assert_eq!(&graph[..7], &[0, 1, 2, 3, 4, 5, 6]);

    // Hinge-only/edge-only damage in ElementDeactivation must not trigger
    // vertex splitting, and surviving cut boundaries must stay excluded.
    let (vertices, faces, edges) = quad();
    let layout = TopologyLayout {
        vertices: 8,
        faces: 2,
        edges: 6,
    };
    let state = layout
        .create_state(&device, &vertices, &faces, &edges)
        .unwrap();
    let transaction = pollster::block_on(GpuTopologyRebuild::new_with_mode(
        &device,
        &state,
        layout,
        2,
        2,
        TearingMode::ElementDeactivation,
    ))
    .unwrap();
    let mut enc = device.create_command_encoder(&Default::default());
    transaction.encode(&mut enc);
    mark_cut(&device, &state, layout, &mut enc);
    transaction.encode(&mut enc);
    queue.submit([enc.finish()]);
    let cut = read(&device, &queue, &state);
    assert_eq!(&cut[..8], &[4, 2, 5, 1, 0, 0, 6, 1]);
    let e = (layout.edge_offset() + 2 * 12) as usize;
    assert_eq!(&cut[e + 8..e + 11], &[1, 0, 0]);
    let face = layout.face_offset() + 16;
    queue.write_buffer(&state, (face + 3) * 4, bytemuck::cast_slice(&[1u32, 0]));
    let mut enc = device.create_command_encoder(&Default::default());
    transaction.encode(&mut enc);
    queue.submit([enc.finish()]);
    let deactivated = read(&device, &queue, &state);
    assert_eq!(&deactivated[..8], &[4, 2, 3, 0, 0, 1, 3, 1]);
    let at = layout.index_offset() as usize;
    assert_eq!(&deactivated[at..at + 3], &[0, 1, 2]);
    let at = layout.edge_offset() as usize;
    let live = bytemuck::cast_slice::<u32, EdgeState>(&deactivated[at..at + 36]);
    assert!(live
        .iter()
        .any(|e| e.metadata[..2] == [1, 2] && e.fractured == 1 && e.hinge_index == INVALID));

    println!(
        "physical element deactivation: {}, 6 fixed vertices, 2 -> 1 -> 0 active triangles",
        adapter.get_info().name
    );
}

#[test]
#[ignore = "physical GPU, reject duplicate and missing face incidence claims"]
fn gpu_parallel_incidence_rejects_bad_claims_without_overwriting_committed_graphs() {
    let _guard = GPU_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let (vertices, faces, edges) = quad();
    let layout = TopologyLayout {
        vertices: 8,
        faces: 2,
        edges: 6,
    };
    let state = layout
        .create_state(&device, &vertices, &faces, &edges)
        .unwrap();
    let rebuild =
        pollster::block_on(GpuTopologyRebuild::new(&device, &state, layout, 2, 2)).unwrap();
    let run = || {
        let mut enc = device.create_command_encoder(&Default::default());
        rebuild.encode(&mut enc);
        queue.submit([enc.finish()]);
    };
    run();
    let original = read(&device, &queue, &state);
    let graph = read(&device, &queue, rebuild.fine());
    let coarse = read(&device, &queue, rebuild.coarse());
    let supers = read(&device, &queue, rebuild.supers());
    let at = layout.edge_offset() as usize;
    // Replace one boundary incidence by a duplicate of another.
    queue.write_buffer(
        &state,
        (at + 12) as u64 * 4,
        bytemuck::cast_slice(&original[at..at + 12]),
    );
    let mut invalid_state = original.clone();
    invalid_state[at + 12..at + 24].copy_from_slice(&original[at..at + 12]);
    run();
    assert_eq!(read(&device, &queue, rebuild.transaction())[4], 1);
    assert_eq!(read(&device, &queue, &state), invalid_state);
    assert_eq!(read(&device, &queue, rebuild.fine()), graph);
    assert_eq!(read(&device, &queue, rebuild.coarse()), coarse);
    assert_eq!(read(&device, &queue, rebuild.supers()), supers);
    queue.write_buffer(
        &state,
        (at + 12) as u64 * 4,
        bytemuck::cast_slice(&original[at + 12..at + 24]),
    );
    run();
    assert_eq!(read(&device, &queue, &state), original);
    println!("physical incidence rollback: {}", adapter.get_info().name);
}
