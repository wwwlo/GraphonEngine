//! Smoke test for the hand-authored tinyNeDO cloth demonstration scene.
//! Runs without a GPU; runtime deformation is exercised by pressing Play in the editor.

use std::{fs, path::Path};

use graphon_app::{
    asset_ids::AssetRegistry,
    deformable_assets::DeformablePlayState,
    scene::SceneData,
};

#[test]
fn tinynedo_cloth_scene_loads_and_instantiates_two_distinct_simulators() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_current_dir(&root).expect("project asset root");
    let source = fs::read_to_string("assets/scenes/tinynedo_cloth_test.ges")
        .expect("tinyNeDO cloth scene must be checked in");
    let registry = AssetRegistry::empty();
    let scene = SceneData::from_ges_str(&source, &registry)
        .expect("scene YAML must parse with GraphonEngine's actual .ges loader");

    assert_eq!(scene.deformables.len(), 2);
    assert!(scene.objects.iter().any(|o| o.id == 10));
    assert!(scene.objects.iter().any(|o| o.id == 20));
    assert!(scene.objects.iter().any(|o| o.id == 201));
    for pin_id in [101, 102] {
        assert!(scene.groups.iter().any(|g| g.id == pin_id));
    }

    let hanging = scene.deformables.get(&10).expect("hanging cloth");
    let falling = scene.deformables.get(&20).expect("falling cloth");
    assert!(hanging.cloth.is_some());
    assert!(falling.cloth.is_some());
    assert_eq!(hanging.attachments.len(), 2);
    assert_eq!(hanging.attachments[0].vertex, 0);
    assert_eq!(hanging.attachments[1].vertex, 8);
    assert_eq!(hanging.attachments[0].target_entity, 101);
    assert_eq!(hanging.attachments[1].target_entity, 102);
    assert_eq!(hanging.wind_volumes.len(), 1);
    assert!(falling.attachments.is_empty());
    assert!(falling.wind_volumes.is_empty());

    for component in [&hanging, &falling] {
        component.validate().expect("valid cloth authoring");
        let asset = component.asset.as_ref().expect("shared .gdf");
        assert!(root.join("assets").join(&asset.path).is_file());
    }

    let running = DeformablePlayState::instantiate(&scene.deformables, &registry)
        .expect("both cloth instances must instantiate from the preset asset");
    assert_eq!(running.instances.len(), 2);
    assert_ne!(running.handles.get(&10), running.handles.get(&20));
    assert_eq!(
        scene.deformables,
        SceneData::from_ges_str(&scene.to_ges_string(None).unwrap(), &registry)
            .unwrap()
            .deformables
    );
}
