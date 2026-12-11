use graphon_deform::{
    damage::{
        DamageEvent, DamageEventBatch, DamageEventKind, DamageReadback, DamageRuntimeSnapshot,
        DynamicClothTopology, TearingComponent, TearingMode,
    },
    preprocess::{build_cloth, MeshOptions, PreparedMesh},
};

fn fan_mesh() -> PreparedMesh {
    build_cloth(
        &[
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [-1.0, 0.0, 0.0],
            [0.0, 0.0, -1.0],
        ],
        &[[0, 1, 2], [0, 2, 3], [0, 3, 4], [0, 4, 1]],
        &[],
        MeshOptions {
            cluster_size: 2,
            ..Default::default()
        },
    )
    .unwrap()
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

fn snapshot(mesh: &PreparedMesh, edge_data: Vec<[f32; 4]>) -> DamageRuntimeSnapshot {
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

#[test]
fn prepared_damage_contains_edge_incidence_and_rest_lengths() {
    let mesh = fan_mesh();
    let component = TearingComponent::default();
    let prepared = component.prepare(&mesh).unwrap();
    assert_eq!(prepared.edge_meta.len(), mesh.edges.len());
    assert_eq!(prepared.edge_data.len(), mesh.edges.len());
    assert_eq!(prepared.edge_aux.len(), mesh.edges.len());
    assert!(prepared.edge_data.iter().all(|edge| edge[0] > 0.0));
    assert!(prepared.edge_data.iter().all(|edge| edge[1] == 0.0));
    assert!(prepared
        .edge_meta
        .iter()
        .zip(&prepared.edge_data)
        .any(|(meta, data)| meta[3] != u32::MAX && data[3] > 0.0));
    assert!(prepared.event_words() >= 4 + component.event_capacity as usize * 8);
}

#[test]
fn damage_event_buffer_decodes_payload_and_overflow() {
    let capacity = 2u32;
    let mut words = vec![0u32; 4 + capacity as usize * 8];
    words[0] = 3;
    words[1] = 1;
    words[2] = 7;

    let first = 4;
    words[first] = DamageEventKind::EdgeBroken as u32;
    words[first + 1] = 9;
    words[first + 2] = 2;
    words[first + 3] = 5;
    words[first + 4] = 0.75f32.to_bits();

    let second = first + 8;
    words[second] = DamageEventKind::PlasticUpdate as u32;
    words[second + 1] = 3;
    words[second + 4] = 1.0f32.to_bits();
    words[second + 5] = 2.0f32.to_bits();
    words[second + 6] = 3.0f32.to_bits();
    words[second + 7] = 4.0f32.to_bits();

    let batch = DamageEventBatch::decode(&words, capacity).unwrap();
    assert_eq!(batch.events.len(), 2);
    assert!(batch.overflowed);
    assert_eq!(batch.generation, 7);
    assert_eq!(batch.reported_count, 3);
    assert_eq!(batch.events[0].kind, DamageEventKind::EdgeBroken);
    assert_eq!(batch.events[0].payload_f32()[0], 0.75);
    assert_eq!(batch.events[1].payload_f32(), [1.0, 2.0, 3.0, 4.0]);
}

#[test]
fn element_deactivation_updates_render_topology_without_vertex_split() {
    let mesh = fan_mesh();
    let component = TearingComponent {
        mode: TearingMode::ElementDeactivation,
        ..TearingComponent::default()
    };
    let prepared = component.prepare(&mesh).unwrap();
    let runtime = snapshot(&mesh, prepared.edge_data.clone());
    let mut topology = DynamicClothTopology::new(mesh, component).unwrap();
    let batch = DamageEventBatch {
        events: vec![DamageEvent {
            kind: DamageEventKind::FaceDisabled,
            index: 0,
            a: 0,
            b: 1,
            payload: [2, 0, 0, 0],
        }],
        ..Default::default()
    };
    let update = topology
        .apply_readback(&DamageReadback {
            events: batch,
            runtime,
        })
        .unwrap();
    assert!(update.changed);
    assert_eq!(update.new_vertices, 0);
    assert_eq!(update.render_indices.len(), 9);
    assert_eq!(topology.mesh().faces[0][3], 1);
    assert_eq!(topology.mesh().face_area[0], 0.0);
}

#[test]
fn plastic_update_survives_cpu_topology_mirror() {
    let mesh = fan_mesh();
    let component = TearingComponent::default();
    let prepared = component.prepare(&mesh).unwrap();
    let runtime = snapshot(&mesh, prepared.edge_data.clone());
    let mut topology = DynamicClothTopology::new(mesh, component).unwrap();
    let dm = [0.8f32, 0.1, -0.2, 0.9];
    let batch = DamageEventBatch {
        events: vec![DamageEvent {
            kind: DamageEventKind::PlasticUpdate,
            index: 1,
            a: 0,
            b: 2,
            payload: dm.map(f32::to_bits),
        }],
        ..Default::default()
    };
    topology
        .apply_readback(&DamageReadback {
            events: batch,
            runtime,
        })
        .unwrap();
    assert_eq!(topology.mesh().face_dm_inv[1], dm);
}

#[test]
fn crack_tip_is_retained_until_a_second_edge_opens_the_vertex_fan() {
    let mesh = closed_tetra_mesh();
    let initial_mass: f32 = mesh.positions.iter().map(|position| position[3]).sum();
    let component = TearingComponent {
        reserve_ratio: 0.0,
        ..TearingComponent::default()
    };
    let prepared = component.prepare(&mesh).unwrap();
    let runtime = snapshot(&mesh, prepared.edge_data.clone());
    let mut topology = DynamicClothTopology::new(mesh.clone(), component).unwrap();

    let first = DamageReadback {
        events: DamageEventBatch {
            events: vec![edge_event(0, 1)],
            ..Default::default()
        },
        runtime: runtime.clone(),
    };
    let first_update = topology.apply_readback(&first).unwrap();
    assert!(!first_update.changed);
    assert_eq!(topology.mesh().positions.len(), 4);

    let second = DamageReadback {
        events: DamageEventBatch {
            events: vec![edge_event(0, 2)],
            ..Default::default()
        },
        runtime,
    };
    let update = topology.apply_readback(&second).unwrap();
    assert!(update.changed);
    assert!(update.new_vertices >= 1);
    assert!(update.capacity_grew);
    assert_eq!(update.render_indices.len(), 12);
    assert_eq!(update.velocities.len(), topology.mesh().positions.len());
    assert_eq!(
        topology.mesh().render_to_physics.len(),
        topology.mesh().positions.len()
    );

    topology.mesh().fine.validate().unwrap();
    topology.mesh().coarse.adjacency.validate().unwrap();
    topology.mesh().super_graph.adjacency.validate().unwrap();

    let final_mass: f32 = topology
        .mesh()
        .positions
        .iter()
        .map(|position| position[3])
        .sum();
    assert!((initial_mass - final_mass).abs() < 1.0e-5);

    // Rebuilding GPU damage metadata after the split must be valid and must
    // preserve accumulated material-edge damage history.
    let rebuilt = topology.prepare_damage().unwrap();
    assert_eq!(rebuilt.edge_meta.len(), topology.mesh().edges.len());
    assert!(rebuilt.edge_data.iter().all(|edge| edge[0] > 0.0));
}

#[test]
fn overflowed_event_batch_does_not_mutate_cpu_topology() {
    let mesh = fan_mesh();
    let component = TearingComponent::default();
    let prepared = component.prepare(&mesh).unwrap();
    let mut runtime = snapshot(&mesh, prepared.edge_data.clone());
    runtime.positions[0][0] += 10.0;

    let mut topology = DynamicClothTopology::new(mesh.clone(), component).unwrap();
    let before = topology.mesh().positions.clone();
    let result = topology.apply_readback(&DamageReadback {
        events: DamageEventBatch {
            events: vec![edge_event(0, 2)],
            overflowed: true,
            reported_count: component.event_capacity + 1,
            ..Default::default()
        },
        runtime,
    });
    assert!(result.is_err());
    assert_eq!(topology.mesh().positions, before);
}

#[test]
fn invalid_tearing_parameters_are_rejected() {
    assert!(TearingComponent {
        tear_threshold: 1.01,
        yield_threshold: 1.1,
        ..Default::default()
    }
    .validate()
    .is_err());
    assert!(TearingComponent {
        event_capacity: 0,
        ..Default::default()
    }
    .validate()
    .is_err());
}

#[test]
fn streaming_damage_reserves_every_structural_event() {
    let mesh = fan_mesh();
    let bound = mesh.faces.len() + mesh.edges.len() + mesh.hinges.len();
    let component = TearingComponent {
        event_capacity: 1,
        ..Default::default()
    };
    let topology = DynamicClothTopology::new(mesh, component).unwrap();
    assert_eq!(
        topology.prepare_damage().unwrap().component.event_capacity,
        1
    );
    let streaming = topology.prepare_streaming_damage().unwrap();
    assert_eq!(streaming.component.event_capacity as usize, bound);
    assert_eq!(streaming.event_words(), 4 + 8 * bound);
}
