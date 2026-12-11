use graphon_deform::{
    material::NeoHookeanMaterial,
    soft_body::{
        generate_tetrahedral_asset, stable_neo_hookean_reference, InversionControl,
        SoftBodyComponent, TetrahedralMeshAsset, TetrahedralizeOptions, TriangleSurfaceMesh,
    },
};

fn tetra_surface() -> TriangleSurfaceMesh {
    TriangleSurfaceMesh {
        positions: vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
        ],
        // Deliberately mixed winding: the generator must orient it consistently.
        triangles: vec![[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3]],
    }
}

#[test]
fn lame_parameters_and_rest_state_are_well_behaved() {
    let material = NeoHookeanMaterial::default();
    let lame = material.lame_coefficients().unwrap();
    assert!(lame.mu > 0.0);
    assert!(lame.bulk_modulus > 0.0);

    let rest = stable_neo_hookean_reference(
        [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        material,
        InversionControl::default(),
    )
    .unwrap();
    assert!(rest.energy_density.abs() < 1.0e-9);
    assert!(rest.pk1.iter().flatten().all(|v| v.abs() < 1.0e-9));

    let stretched = stable_neo_hookean_reference(
        [[1.25, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        material,
        InversionControl::default(),
    )
    .unwrap();
    assert!(stretched.energy_density > rest.energy_density);
    assert!(stretched.pk1[0][0] > 0.0);
}

#[test]
fn inversion_barrier_activates_before_tet_flip() {
    let material = NeoHookeanMaterial::default();
    let enabled = stable_neo_hookean_reference(
        [[0.05, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        material,
        InversionControl::default(),
    )
    .unwrap();
    let disabled = stable_neo_hookean_reference(
        [[0.05, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        material,
        InversionControl {
            min_determinant: 0.0,
            stiffness: 0.0,
            max_stress: 0.0,
        },
    )
    .unwrap();
    assert!(enabled.inversion_barrier_active);
    assert!(!disabled.inversion_barrier_active);
    assert!(enabled.pk1[0][0].abs() > disabled.pk1[0][0].abs());
}

#[test]
fn closed_surface_generates_tetrahedra_and_visual_binding() {
    let asset =
        generate_tetrahedral_asset(&tetra_surface(), TetrahedralizeOptions::default()).unwrap();
    assert_eq!(asset.positions.len(), 5);
    assert_eq!(asset.tetrahedra.len(), 4);

    let visual = [[0.15, 0.15, 0.15], [0.0, 0.0, 0.0], [1.0, 0.0, 0.0]];
    let prepared = SoftBodyComponent::default()
        .prepare(&asset, &[], Some(&visual))
        .unwrap();
    assert_eq!(prepared.mesh.tets.len(), 4);
    assert_eq!(
        prepared.visual_binding.as_ref().unwrap().vertices.len(),
        visual.len()
    );
    assert!(prepared.mass_properties.mass > 0.0);
    assert_eq!(
        prepared.mesh.tet_inversion[0],
        InversionControl::default().min_determinant
    );

    let physics: Vec<[f32; 3]> = prepared
        .mesh
        .rest_pos
        .iter()
        .map(|p| [p[0], p[1], p[2]])
        .collect();
    let rebound = prepared.visual_binding.unwrap().apply(&physics).unwrap();
    for (actual, expected) in rebound.iter().zip(visual) {
        for axis in 0..3 {
            assert!((actual[axis] - expected[axis]).abs() < 1.0e-4);
        }
    }
}

#[test]
fn heterogeneous_materials_reach_per_tet_gpu_records_and_mass() {
    let mut asset =
        generate_tetrahedral_asset(&tetra_surface(), TetrahedralizeOptions::default()).unwrap();
    let soft = NeoHookeanMaterial {
        density: 500.0,
        young_modulus: 2_000.0,
        poisson_ratio: 0.30,
    };
    let stiff = NeoHookeanMaterial {
        density: 1_500.0,
        young_modulus: 100_000.0,
        poisson_ratio: 0.45,
    };
    asset.materials = vec![soft, stiff];
    asset.material_ids = vec![0, 1, 0, 1];
    asset.validate().unwrap();

    let prepared = SoftBodyComponent::default()
        .prepare(&asset, &[], None)
        .unwrap();
    assert_eq!(prepared.mesh.tet_mat.len(), 4);
    assert_ne!(prepared.mesh.tet_mat[0][1], prepared.mesh.tet_mat[1][1]);
    assert_ne!(prepared.mesh.tet_mat[0][2], prepared.mesh.tet_mat[1][2]);

    let uniform = SoftBodyComponent {
        material: soft,
        ..Default::default()
    }
    .prepare(
        &TetrahedralMeshAsset {
            materials: Vec::new(),
            material_ids: Vec::new(),
            ..asset.clone()
        },
        &[],
        None,
    )
    .unwrap();
    assert!(prepared.mass_properties.mass > uniform.mass_properties.mass);
}

#[test]
fn open_surface_is_rejected() {
    let mut surface = tetra_surface();
    surface.triangles.pop();
    let error = generate_tetrahedral_asset(&surface, TetrahedralizeOptions::default()).unwrap_err();
    assert!(error.contains("not closed manifold"));
}
