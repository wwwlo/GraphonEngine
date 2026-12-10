use graphon_deform::{
    preprocess::{build_cloth, MeshOptions},
    render_mesh::{fracture::FractureAwareCage, RenderMeshAsset, SimulationCageComponent},
};

fn scene() -> (graphon_deform::preprocess::PreparedMesh, RenderMeshAsset) {
    let cage = build_cloth(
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
    // Two fine triangles lie on each coarse face, and all four share the
    // visual midpoint of the future crack. The source render mesh is denser
    // than the solver mesh and never uses one-to-one binding.
    let visual = RenderMeshAsset {
        positions: vec![
            [0.0, 0.1, 0.0],
            [1.0, 0.1, 0.0],
            [0.0, 0.1, 1.0],
            [1.0, 0.1, 1.0],
            [0.5, 0.1, 0.5],
        ],
        triangles: vec![[0, 2, 4], [0, 4, 1], [1, 4, 3], [3, 4, 2]],
        uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0], [0.5, 0.5]],
    };
    (cage, visual)
}

#[test]
fn fractured_high_poly_mesh_duplicates_the_crack_fan_and_rebinds_only_its_side() {
    let (mut cage, visual) = scene();
    let binder = FractureAwareCage::new(
        &cage,
        visual.clone(),
        vec![0, 0, 1, 1],
        2,
        SimulationCageComponent::default(),
    )
    .unwrap();
    let before = binder.rebuild(&cage, &[0, 1, 2, 3]).unwrap();
    assert_eq!(before.mesh.face_count(), 4);
    assert_eq!(before.mesh.vertex_count(), 5);
    assert_eq!(before.surface_ranges, vec![(0, 6), (6, 6)]);

    // Mirror an actual DynamicVertexSplit: face rows persist, but face 1
    // receives fresh GPU simulation indices for its two shared endpoints.
    for source in [1usize, 2usize] {
        cage.positions.push(cage.positions[source]);
        cage.rest_pos.push(cage.rest_pos[source]);
        cage.pinned.push(cage.pinned[source]);
    }
    let split = cage.faces[1];
    assert_eq!([split[0], split[1]], [1, 2]);
    cage.faces[1][0] = 4;
    cage.faces[1][1] = 5;

    let after = binder.rebuild(&cage, &[0, 1, 2, 3, 1, 2]).unwrap();
    assert_eq!(after.mesh.face_count(), 4);
    assert!(after.mesh.vertex_count() >= 8);
    assert_eq!(after.surface_ranges, vec![(0, 6), (6, 6)]);

    // No index on one side of the torn seam may be shared with the other:
    // normals, tangents and motion history are therefore disjoint.
    let first = &after.mesh.indices[..6];
    let second = &after.mesh.indices[6..];
    let mut left = std::collections::BTreeSet::new();
    left.extend(first.iter().copied());
    let mut right = std::collections::BTreeSet::new();
    right.extend(second.iter().copied());
    assert!(left.is_disjoint(&right));

    // The same original fine center now exists twice, one bound to each
    // current simulation face. Moving one physical side cannot pull the other.
    let mids: Vec<_> = after
        .vertex_lineage
        .iter()
        .enumerate()
        .filter_map(|(i, &source)| (source == 4).then_some(i))
        .collect();
    assert_eq!(mids.len(), 2);
    let mut simulated: Vec<[f32; 3]> = cage.rest_pos.iter().map(|p| [p[0], p[1], p[2]]).collect();
    simulated[4][1] += 1.0;
    simulated[5][1] += 1.0;
    let positions = after.mesh.reconstruct_cpu(&simulated).unwrap();
    assert!((positions[mids[0]][1] - positions[mids[1]][1]).abs() > 0.9);
}

#[test]
fn disabled_coarse_face_updates_visual_surface_ranges_without_stale_triangles() {
    let (mut cage, visual) = scene();
    let binder = FractureAwareCage::new(
        &cage,
        visual,
        vec![0, 0, 1, 1],
        2,
        SimulationCageComponent::default(),
    )
    .unwrap();
    cage.faces[1][3] = 1;
    cage.face_area[1] = 0.0;
    let update = binder.rebuild(&cage, &[0, 1, 2, 3]).unwrap();
    assert_eq!(update.mesh.face_count(), 2);
    assert_eq!(update.surface_ranges, vec![(0, 6), (6, 0)]);
}

#[test]
fn altered_simulation_face_identity_is_rejected_before_render_upload() {
    let (mut cage, visual) = scene();
    let binder = FractureAwareCage::new(
        &cage,
        visual,
        vec![0; 4],
        1,
        SimulationCageComponent::default(),
    )
    .unwrap();
    cage.faces[0].swap(0, 1);
    let error = binder.rebuild(&cage, &[0, 1, 2, 3]).unwrap_err();
    assert!(error.contains("lineage"));
}
