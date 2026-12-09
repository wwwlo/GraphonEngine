use graphon_deform::{mesh::DeformableMesh, topology::DeformableTopology};
use graphon_deform::{
    DeformableAsset, DeformableMaterial, DeformableSolverConfig, DeformableWorld,
};
use std::sync::Arc;

fn cloth() -> DeformableMesh {
    DeformableMesh {
        rest_positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
        topology: DeformableTopology::Triangles(vec![[0, 1, 2]]),
    }
}

#[test]
fn lifecycle_and_shared_assets() {
    let asset = Arc::new(DeformableAsset::new(cloth(), DeformableMaterial::default()).unwrap());
    let mut world = DeformableWorld::default();
    let first = world.spawn(asset.clone()).unwrap();
    let second = world.spawn(asset.clone()).unwrap();
    assert_eq!(world.len(), 2);
    assert_eq!(
        world.get(first).unwrap().positions(),
        asset.mesh().rest_positions.as_slice()
    );
    assert_eq!(world.get(second).unwrap().velocities(), &[[0.; 3]; 3]);
    world.remove(first).unwrap();
    assert!(world.get(first).is_none());
    assert_ne!(world.spawn(asset).unwrap(), first);
}

#[test]
fn rejects_invalid_inputs() {
    let mut mesh = cloth();
    mesh.topology = DeformableTopology::Triangles(vec![[0, 1, 3]]);
    assert!(DeformableAsset::new(mesh, DeformableMaterial::default()).is_err());
    let config = DeformableSolverConfig {
        substeps: 0,
        ..Default::default()
    };
    assert!(DeformableWorld::new(config).is_err());
    let material = DeformableMaterial {
        density: f32::NAN,
        ..Default::default()
    };
    assert!(DeformableAsset::new(cloth(), material).is_err());
}
