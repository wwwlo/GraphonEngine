use graphon_deform::{
    gpu::pipelines::Stage,
    preprocess::{build_cloth, MeshOptions, PreparedMesh},
    solver::{
        schedule::{SolverCommand, StepPlan, TopologyCounts},
        uniforms::NedoUniforms,
    },
    DeformableSolverConfig, RenderMeshAsset, SimulationCageComponent,
};

fn square_cage() -> PreparedMesh {
    build_cloth(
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
    .unwrap()
}

fn visual_patch() -> RenderMeshAsset {
    RenderMeshAsset {
        positions: vec![
            [0.0, 0.10, 0.0],
            [1.0, 0.10, 0.0],
            [0.0, 0.10, 1.0],
            [1.0, 0.10, 1.0],
            [0.5, 0.10, 0.5],
        ],
        triangles: vec![[0, 2, 4], [0, 4, 1], [1, 4, 3], [3, 4, 2]],
        uvs: vec![
            [0.0, 0.0],
            [1.0, 0.0],
            [0.0, 1.0],
            [1.0, 1.0],
            [0.5, 0.5],
        ],
    }
}

#[test]
fn imported_render_mesh_reconstructs_rest_shape_from_barycentric_cage() {
    let cage = square_cage();
    let render = visual_patch();
    let prepared = SimulationCageComponent::default()
        .bind(&cage, &render)
        .unwrap();

    assert_eq!(prepared.vertex_count(), 5);
    assert_eq!(prepared.face_count(), 4);
    assert_eq!(prepared.index_count(), 12);
    assert_eq!(prepared.simulation_vertices, 4);
    assert!(prepared.bindings.iter().all(|binding| {
        (binding.weights.iter().sum::<f32>() - 1.0).abs() <= 2.0e-4
    }));

    let rest: Vec<[f32; 3]> = cage
        .rest_pos
        .iter()
        .map(|p| [p[0], p[1], p[2]])
        .collect();
    let reconstructed = prepared.reconstruct_cpu(&rest).unwrap();
    for (actual, expected) in reconstructed.iter().zip(&render.positions) {
        for axis in 0..3 {
            assert!(
                (actual[axis] - expected[axis]).abs() < 1.0e-5,
                "{actual:?} != {expected:?}"
            );
        }
    }
}

#[test]
fn cage_deformation_moves_high_poly_vertices_without_rebinding() {
    let cage = square_cage();
    let prepared = SimulationCageComponent::default()
        .bind(&cage, &visual_patch())
        .unwrap();
    let deformed: Vec<[f32; 3]> = cage
        .rest_pos
        .iter()
        .map(|p| [p[0] * 1.5, p[1] + 2.0, p[2] * 0.75])
        .collect();
    let reconstructed = prepared.reconstruct_cpu(&deformed).unwrap();

    assert!(reconstructed.iter().all(|p| p.iter().all(|v| v.is_finite())));
    // Rest-space normal offset is retained while the cage translation is applied.
    assert!((reconstructed[4][1] - 2.10).abs() < 1.0e-5);
    assert!((reconstructed[4][0] - 0.75).abs() < 1.0e-5);
    assert!((reconstructed[4][2] - 0.375).abs() < 1.0e-5);
}

#[test]
fn binding_distance_limit_rejects_unrelated_visual_geometry() {
    let cage = square_cage();
    let mut render = visual_patch();
    render.positions[4][1] = 4.0;
    let component = SimulationCageComponent {
        max_binding_distance: 0.5,
        ..Default::default()
    };
    assert!(component.bind(&cage, &render).is_err());
}

#[test]
fn loop_subdivision_builds_four_visual_triangles_per_cage_triangle() {
    let cage = build_cloth(
        &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
        &[[0, 2, 1]],
        &[],
        MeshOptions {
            cluster_size: 2,
            ..Default::default()
        },
    )
    .unwrap();
    let prepared = SimulationCageComponent::default()
        .subdivide_once(
            &cage,
            Some(&[[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]),
        )
        .unwrap();

    assert_eq!(prepared.simulation_vertices, 3);
    assert_eq!(prepared.vertex_count(), 6);
    assert_eq!(prepared.face_count(), 4);
    assert_eq!(prepared.index_count(), 12);
    assert_eq!(&prepared.uvs[..3], &[[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]]);
    assert!(prepared.bindings[3..].iter().all(|binding| {
        (binding.weights.iter().sum::<f32>() - 1.0).abs() < 1.0e-6
    }));

    let rest: Vec<[f32; 3]> = cage
        .rest_pos
        .iter()
        .map(|p| [p[0], p[1], p[2]])
        .collect();
    let reconstructed = prepared.reconstruct_cpu(&rest).unwrap();
    assert_eq!(reconstructed.len(), prepared.vertex_count() as usize);
    assert_eq!(&reconstructed[..3], &rest[..3]);
    assert!(reconstructed.iter().flatten().all(|value| value.is_finite()));
}

#[test]
fn visual_vertex_count_is_not_a_neural_solver_dimension() {
    let cage = square_cage();
    let prepared = SimulationCageComponent::default()
        .bind(&cage, &visual_patch())
        .unwrap();
    assert!(prepared.vertex_count() > cage.positions.len() as u32);

    let counts = TopologyCounts {
        vertices: cage.positions.len() as u32,
        faces: cage.faces.len() as u32,
        hinges: cage.hinges.len() as u32,
        edges: cage.edges.len() as u32,
        ..Default::default()
    };
    let config = DeformableSolverConfig {
        substeps: 2,
        iterations: 3,
        ..Default::default()
    };
    let plan = StepPlan::new(counts, config, 16384, true, 0, 65535).unwrap();
    let mut commands = Vec::new();
    plan.visit(|command| commands.push(command));

    let uniforms = NedoUniforms::new(
        cage.positions.len() as u32,
        cage.coarse.inv_size.len() as u32,
    );
    assert_eq!(uniforms.num_verts, 4);
    assert_eq!(prepared.vertex_count(), 5);

    // Render-only stages are intentionally absent from the physics plan.
    assert!(!commands.iter().any(|command| match command {
        SolverCommand::Direct(stage, _) => matches!(
            stage,
            Stage::UpsampleRender
                | Stage::ClearNormals
                | Stage::AccumNormals
                | Stage::FinalizeNormals
        ),
        _ => false,
    }));
}
