//! Stage 21 acceptance: GES scene serialization, asset re-use, Play/Stop.
use glam::{Mat4, Vec3};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use graphon_app::{
    asset_ids::AssetRegistry,
    deformable_assets::{
        DeformableAttachment, DeformablePlayState, SceneDeformableComponents, WindVolume,
    },
    scene::{GesRef, SceneData, SceneGroup},
    world::World,
};
use graphon_deform::{cloth::ClothComponent, material::DeformableMaterial};

fn group(id: u64) -> SceneGroup {
    SceneGroup {
        id,
        name: format!("Deformable {id}"),
        tags: vec!["cloth".into()],
        pos: [0.0, 0.0, 0.0],
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        scale: [1.0; 3],
        parent: None,
        behavior_graph: Vec::new(),
        script_params: BTreeMap::new(),
        canvas: None,
        spline: None,
        reflection_plane: None,
    }
}
fn cloth() -> SceneDeformableComponents {
    std::env::set_current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .expect("repository asset root");
    SceneDeformableComponents {
        asset: Some(GesRef {
            uid: 0,
            path: "deformables/cloth_stage21.gdf".into(),
        }),
        cloth: Some(ClothComponent::default()),
        attachments: vec![DeformableAttachment {
            vertex: 0,
            target_entity: 73,
            local_offset: [0.0, 1.0, 0.0],
            stiffness: 1.0,
        }],
        wind_volumes: vec![WindVolume {
            half_extents: [10.; 3],
            velocity: [0., 0., 1.],
            turbulence: 0.2,
        }],
        ..Default::default()
    }
}
#[test]
fn legacy_ges_and_stage21_ges_are_compatible_and_deterministic() {
    let registry = AssetRegistry::empty();
    let mut scene = SceneData::empty();
    scene.groups.push(group(73));
    let old_text = scene.to_ges_string(None).unwrap();
    assert!(!old_text.contains("deformable:"));
    let old = SceneData::from_ges_str(&old_text, &registry).unwrap();
    assert!(old.deformables.is_empty());

    scene.deformables.insert(73, cloth());
    let yaml = scene.to_ges_string(None).unwrap();
    assert!(yaml.contains("deformable:"));
    let roundtrip = SceneData::from_ges_str(&yaml, &registry).unwrap();
    assert_eq!(roundtrip.deformables.get(&73), scene.deformables.get(&73));
    assert_eq!(roundtrip.to_ges_string(None).unwrap(), yaml);
    assert_eq!(roundtrip.objects.len(), scene.objects.len());
}

#[test]
fn prefab_subset_and_world_snapshot_keep_stage21_components() {
    let registry = AssetRegistry::empty();
    let mut scene = SceneData::empty();
    scene.groups.push(group(73));
    scene.deformables.insert(73, cloth());
    let mut world = World::from_scene_in(&scene, &registry);
    let authored = SceneData::from_world(&world);
    assert_eq!(authored.deformables.get(&73), scene.deformables.get(&73));

    let prefab = SceneData::from_world_subset(&world, &HashSet::from([73]));
    let yaml = prefab.to_ges_string(None).unwrap();
    assert_eq!(
        SceneData::from_ges_str(&yaml, &registry)
            .unwrap()
            .deformables
            .len(),
        1
    );
    let snapshot = world.snapshot();
    world.deformable_scene.clear();
    world.restore(snapshot);
    assert_eq!(world.deformable_scene.get(&73), scene.deformables.get(&73));
}

#[test]
fn play_reuses_shared_asset_but_separates_instance_and_material_overrides() {
    let registry = AssetRegistry::empty();
    let mut shared = cloth();
    shared.attachments.clear();
    shared.wind_volumes.clear();
    let mut authoring = BTreeMap::from([(1, shared.clone()), (2, shared.clone())]);
    let first = DeformablePlayState::instantiate(&authoring, &registry).unwrap();
    let one = first.entities[&1].asset.as_ref().unwrap();
    let two = first.entities[&2].asset.as_ref().unwrap();
    assert!(
        Arc::ptr_eq(one, two),
        "identical asset/material should be cached"
    );
    assert_ne!(first.handles[&1], first.handles[&2]);
    assert_eq!(first.instances.len(), 2);
    // With no explicit override, the .gdf-linked .gdfm defines the physical
    // material. ClothComponent defaults apply only when no material is linked.
    let linked = graphon_deform::asset_formats::DeformableMaterialFile::load(std::path::Path::new(
        "assets/deformables/materials/fabric.gdfm",
    ))
    .unwrap()
    .material;
    let effective = one.material();
    assert_eq!(effective.density, linked.density);
    assert_eq!(effective.stretch_stiffness, linked.stretch_stiffness);
    assert_eq!(effective.bending_stiffness, linked.bending_stiffness);
    assert_eq!(effective.thickness, linked.thickness);
    assert_eq!(effective.damping, linked.damping);
    assert_eq!(effective.friction, linked.friction);

    let mut other = shared.clone();
    other.physical_material = Some(DeformableMaterial {
        density: 4.5,
        ..DeformableMaterial::default()
    });
    authoring.insert(2, other);
    let different = DeformablePlayState::instantiate(&authoring, &registry).unwrap();
    assert!(!Arc::ptr_eq(
        different.entities[&1].asset.as_ref().unwrap(),
        different.entities[&2].asset.as_ref().unwrap(),
    ));
    assert_eq!(different.source_files.len(), 1);
    assert_eq!(different.assets.len(), 2);
}

#[test]
fn full_play_stop_disposes_runtime_and_preserves_authoring() {
    let registry = AssetRegistry::empty();
    let mut scene = SceneData::empty();
    scene.groups.push(group(73));
    scene.deformables.insert(73, cloth());
    let mut world = World::from_scene_in(&scene, &registry);
    let before = world.snapshot();
    world.start_play();
    assert!(world.playing);
    assert!(
        world.deformable_load_error.is_none(),
        "{:?}",
        world.deformable_load_error
    );
    assert_eq!(world.deformable_play.as_ref().unwrap().instances.len(), 1);
    world.stop_play();
    assert!(world.deformable_play.is_none());
    world.restore(before);
    assert_eq!(world.deformable_scene.get(&73), scene.deformables.get(&73));
}

#[test]
fn separate_scene_transforms_produce_independent_rest_states() {
    let registry = AssetRegistry::empty();
    let mut value = cloth();
    value.attachments.clear();
    value.wind_volumes.clear();
    let authoring = BTreeMap::from([(1, value.clone()), (2, value)]);
    let transforms = BTreeMap::from([
        (1, Mat4::IDENTITY),
        (2, Mat4::from_translation(Vec3::new(5.0, 0.0, 0.0))),
    ]);
    let state =
        DeformablePlayState::instantiate_with_transforms(&authoring, &registry, &transforms)
            .unwrap();
    let first = state.instances.get(state.handles[&1]).unwrap().positions()[0];
    let second = state.instances.get(state.handles[&2]).unwrap().positions()[0];
    assert!((second[0] - first[0] - 5.0).abs() < 1e-6);
    assert_eq!(first[1], second[1]);
}
