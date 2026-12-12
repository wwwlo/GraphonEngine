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
    assert_eq!(&words[..12], &[6, 2, 6, 0, 0, 1, 6, 1, 0, 0, 0, 0]);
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
