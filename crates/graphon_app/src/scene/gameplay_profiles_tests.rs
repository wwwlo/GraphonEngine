use super::*;
use crate::scene::{ComponentMetadata, GameplayValue::*};

fn r(uid: u64, path: &str) -> GesRef {
    GesRef {
        uid,
        path: path.into(),
    }
}
fn profile() -> GameplayProfile {
    GameplayProfile {
        schema: r(2, "gameplay_components/Door.gcs"),
        component: "Door".into(),
        values: [("speed".into(), Float(4.))].into(),
    }
}

#[test]
fn shared_profile_requires_stable_schema_identity_and_forbids_nested_entity_ids() {
    let mut profile = profile();
    assert!(
        profile
            .check_identity("Door", &r(9, "gameplay_components/Door.gcs"))
            .is_err()
    );
    assert!(
        profile
            .check_identity("Gate", &r(2, "gameplay_components/Door.gcs"))
            .is_err()
    );
    assert!(
        profile
            .check_identity("Door", &r(2, "gameplay_components/renamed.gcs"))
            .is_ok()
    );
    profile.values.insert(
        "special".into(),
        List(vec![Object([("target".into(), Entity(3))].into())]),
    );
    assert!(profile.validate_shared_values().is_err());
    profile
        .values
        .insert("special".into(), Asset(r(8, "textures/wall.png")));
    assert!(profile.validate_shared_values().is_ok());
}

#[test]
fn profile_reference_is_sparse_and_independent_from_prefab_field_overrides() {
    use crate::scene::{ComponentProperties, SceneData, component_patches::component_diff};
    let mut scene = SceneData::demo();
    let source = scene.objects.remove(0);
    let mut node = source.clone();
    let link = r(14, "gameplay_components/speed.gcp");
    assert!(
        node.component_metadata
            .set_profile("Door", Some(link.clone()))
    );
    let mut diff = vec![];
    component_diff(&source, &node, &mut diff);
    let path = "component/profile/Door";
    assert_eq!(
        diff,
        vec![(path.into(), serde_yaml_ng::to_value(&link).unwrap())]
    );
    assert_eq!(node.component_property(path), Some(diff[0].1.clone()));
    let mut copy = source.clone();
    copy.set_component_property(path, &diff[0].1).unwrap();
    assert_eq!(copy.component_metadata.profile("Door"), Some(&link));
    assert_ne!(source.component_metadata, copy.component_metadata);
    assert_eq!(node.gameplay, source.gameplay);
    let before = serde_yaml_ng::to_string(&copy.component_metadata).unwrap();
    assert_eq!(
        serde_yaml_ng::from_str::<ComponentMetadata>(&before).unwrap(),
        copy.component_metadata
    );
    assert!(!copy.component_metadata.set_profile("Door", Some(link)));
    copy.set_component_property(path, &serde_yaml_ng::Value::Null)
        .unwrap();
    assert_eq!(copy.component_metadata, source.component_metadata);
    let schema = r(67, "gameplay_components/Door.gcs");
    copy.component_metadata
        .set_linked_schema("Door", Some(schema.clone()));
    let mut changes = vec![];
    component_diff(&source, &copy, &mut changes);
    assert_eq!(
        changes,
        vec![(
            "component/linked_schema/Door".into(),
            serde_yaml_ng::to_value(&schema).unwrap()
        )]
    );
    assert_eq!(
        copy.component_property(&changes[0].0),
        Some(changes[0].1.clone())
    );
    copy.set_component_property(&changes[0].0, &serde_yaml_ng::Value::Null)
        .unwrap();
    assert_eq!(copy.component_metadata, source.component_metadata);
}

#[test]
fn shared_profile_round_trip_reload_follows_uid_not_slot_or_filename() {
    use crate::{
        asset_ids::{MetaKind, ensure_uid, meta_path_of},
        behavior_graph::{BehaviorGraph, BgValue, BgVar},
    };
    use std::{fs, path::PathBuf};
    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let tmp = Dir(std::env::temp_dir().join(format!(
        "gcp-{}-{}",
        std::process::id(),
        crate::asset_ids::new_uid()
    )));
    let root = &tmp.0;
    let dir = root.join("gameplay_components");
    fs::create_dir_all(&dir).unwrap();
    let graph_path = root.join("movement.geb");
    let mut g = BehaviorGraph::new("Movement");
    g.vars = vec![BgVar {
        name: "Speed".into(),
        value: BgValue::F32(1.),
    }];
    g.component_fields
        .insert("Speed".into(), Default::default());
    fs::write(&graph_path, g.to_geb_string().unwrap()).unwrap();
    let uid = ensure_uid(&graph_path, MetaKind::BehaviorGraph).unwrap();
    let schema_path = dir.join("Door.gcs");
    fs::write(
        &schema_path,
        format!("name: Door\nbehavior: {{ uid: {uid}, path: movement.geb }}\n"),
    )
    .unwrap();
    ensure_uid(&schema_path, MetaKind::GameplaySchema).unwrap();
    let reg = GameplaySchemaRegistry::load_dir(&dir).unwrap();
    let speed = |v| GameplayFields::from([("Speed".into(), Float(v))]);
    let link = reg
        .create_profile(&dir, "Standard", "Door", &speed(3.))
        .unwrap();
    let reg = GameplaySchemaRegistry::load_dir(&dir).unwrap();
    let local_a = reg.instantiate("Door").unwrap();
    let local_b = speed(5.);
    assert!(
        local_a.is_empty(),
        "new instances must inherit later changes"
    );
    let eval = |r: &GameplaySchemaRegistry, local: &GameplayFields| {
        r.effective_fields("Door", local, Some(&link)).unwrap()["Speed"].clone()
    };
    assert_eq!(
        (eval(&reg, &local_a), eval(&reg, &local_b)),
        (Float(3.), Float(5.))
    );
    assert_eq!(reg.profile_choices("Door"), [link.clone()]);
    let mut scene = crate::scene::SceneData::demo();
    let ids = [scene.objects[0].id, scene.objects[1].id];
    for (node, fields) in scene.objects.iter_mut().zip([&local_a, &local_b]) {
        node.behavior_graph.clear();
        node.gameplay.clear();
        node.gameplay.insert("Door".into(), fields.clone());
        node.component_metadata
            .set_linked_schema("Door", reg.schema_ref("Door").cloned());
        node.component_metadata
            .set_profile("Door", Some(link.clone()));
    }
    let mut world = crate::world::World::from_scene(&scene);
    world.reload_component_schemas_in(root).unwrap();
    // A linked component without a shared profile still has an immutable type identity.
    let third = world.instances[2].id;
    let fourth = world.instances[3].id;
    world.instances[2].behavior_graph.clear();
    world.instances[2]
        .add_component(
            crate::scene::ComponentKind::GameplaySchema("Door".into()),
            None,
            &reg,
        )
        .unwrap();
    world.instances[3].behavior_graph.clear();
    world.instances[3]
        .gameplay
        .insert("Door".into(), speed(11.)); // historical data-only attachment
    assert_eq!(
        world.instances[2].component_metadata.linked_schema("Door"),
        reg.schema_ref("Door")
    );
    world.start_play();
    assert_eq!(world.bg_var_f32(third, "Speed"), Some(1.));
    assert_eq!(world.bg_var_f32(fourth, "Speed"), None);
    let live = |world: &crate::world::World| ids.map(|id| world.bg_var_f32(id, "Speed"));
    assert_eq!(live(&world), [Some(3.), Some(5.)]);
    reg.save_profile(&dir, &link, "Door", &speed(8.)).unwrap();
    world.reload_component_schemas_in(root).unwrap();
    assert_eq!(live(&world), [Some(8.), Some(5.)]);
    assert!(
        reg.save_profile(&dir, &link, "Door", &speed(6.)).is_err(),
        "stale save overwrites newer source"
    );
    let reg = GameplaySchemaRegistry::load_dir(&dir).unwrap();
    assert_eq!(
        (eval(&reg, &local_a), eval(&reg, &local_b)),
        (Float(8.), Float(5.))
    );
    let src = dir.join("Standard.gcp");
    let dst = dir.join("Renamed.gcp");
    fs::rename(&src, &dst).unwrap();
    fs::rename(meta_path_of(&src), meta_path_of(&dst)).unwrap();
    let reg = GameplaySchemaRegistry::load_dir(&dir).unwrap();
    assert_eq!(eval(&reg, &local_a), Float(8.));
    assert_ne!(reg.profile_choices("Door")[0].path, link.path);
    let other = reg
        .create_profile(&dir, "Standard", "Door", &speed(6.))
        .unwrap();
    assert_ne!(other.uid, link.uid);
    let copied = dir.join("Duplicate.gcp");
    fs::copy(&dst, &copied).unwrap();
    fs::copy(meta_path_of(&dst), meta_path_of(&copied)).unwrap();
    let duplicate = GameplaySchemaRegistry::load_dir(&dir).unwrap();
    assert!(
        duplicate
            .effective_fields("Door", &local_a, Some(&link))
            .is_err()
    );
    fs::remove_file(&copied).unwrap();
    fs::remove_file(&dst).unwrap();
    world.reload_component_schemas_in(root).unwrap();
    assert_eq!(
        live(&world),
        [None, None],
        "missing profile must not execute a different profile or leave stale runtime"
    );
    for id in ids {
        let o = world.instances.iter().find(|o| o.id == id).unwrap();
        assert_eq!(o.component_metadata.profile("Door"), Some(&link));
    }
    let reg = GameplaySchemaRegistry::load_dir(&dir).unwrap();
    assert!(reg.effective_fields("Door", &local_b, Some(&link)).is_err());
    assert_eq!(
        reg.effective_fields("Door", &local_a, Some(&other))
            .unwrap(),
        speed(6.)
    );
    assert_eq!((local_a, local_b), (GameplayFields::new(), speed(5.)));
    assert_eq!(world.bg_var_f32(third, "Speed"), Some(1.));
    let sidecar = meta_path_of(&schema_path);
    let original_meta = fs::read(&sidecar).unwrap();
    fs::remove_file(&sidecar).unwrap();
    let original_uid = reg.schema_ref("Door").unwrap().uid;
    assert_ne!(
        ensure_uid(&schema_path, MetaKind::GameplaySchema),
        Some(original_uid)
    );
    world.reload_component_schemas_in(root).unwrap();
    assert_eq!(
        world.bg_var_f32(third, "Speed"),
        None,
        "same-name replacement must not execute"
    );
    assert_eq!(world.bg_var_f32(fourth, "Speed"), None);
    assert_eq!(
        world.instances[2]
            .component_metadata
            .linked_schema("Door")
            .unwrap()
            .uid,
        original_uid
    );
    fs::write(&sidecar, &original_meta).unwrap();
    let renamed = dir.join("DoorRenamed.gcs");
    fs::rename(&schema_path, &renamed).unwrap();
    fs::rename(&sidecar, meta_path_of(&renamed)).unwrap();
    world.reload_component_schemas_in(root).unwrap();
    assert_eq!(
        world.bg_var_f32(third, "Speed"),
        Some(1.),
        "same UID remains bound after move"
    );
    assert_eq!(world.bg_var_f32(fourth, "Speed"), None);
}

#[test]
fn shared_profile_scene_round_trip_serializes_only_link_and_authored_fields() {
    use crate::{asset_ids::AssetRegistry, scene::SceneData};
    let mut scene = SceneData::demo();
    let reference = r(101, "gameplay_components/SharedDoor.gcp");
    let schema = r(87, "gameplay_components/Door.gcs");
    let keys: Vec<_> = scene
        .objects
        .iter_mut()
        .take(2)
        .enumerate()
        .map(|(i, o)| {
            o.component_metadata
                .set_profile("Door", Some(reference.clone()));
            o.component_metadata
                .set_linked_schema("Door", Some(schema.clone()));
            let mut local = GameplayFields::new();
            if i == 1 {
                local.insert("Speed".into(), Float(2.));
            }
            o.gameplay.insert("Door".into(), local);
            o.id
        })
        .collect();
    assert_eq!(keys.len(), 2);
    let text = scene.to_ges_string(None).unwrap();
    let loaded = SceneData::from_ges_str(&text, &AssetRegistry::default()).unwrap();
    for (i, key) in keys.iter().copied().enumerate() {
        let o = loaded.objects.iter().find(|o| o.id == key).unwrap();
        assert_eq!(o.component_metadata.profile("Door"), Some(&reference));
        assert_eq!(o.component_metadata.linked_schema("Door"), Some(&schema));
        assert_eq!(o.gameplay["Door"].len(), i);
        if i != 0 {
            assert_eq!(o.gameplay["Door"]["Speed"], Float(2.));
        }
    }
    let alternate = r(102, "gameplay_components/Other.gcp");
    let patches = [crate::scene::GesPatch::Set {
        node: keys[1],
        prop: "component/profile/Door".into(),
        value: serde_yaml_ng::to_value(&alternate).unwrap(),
    }];
    let mut variant = loaded.clone();
    variant
        .apply_spawn_patches(&patches, &AssetRegistry::default())
        .unwrap();
    let a = variant.objects.iter().find(|o| o.id == keys[0]).unwrap();
    let b = variant.objects.iter().find(|o| o.id == keys[1]).unwrap();
    assert_eq!(a.component_metadata.profile("Door"), Some(&reference));
    assert_eq!(b.component_metadata.profile("Door"), Some(&alternate));
    assert_eq!(b.component_metadata.linked_schema("Door"), Some(&schema));
    assert_eq!(b.gameplay["Door"]["Speed"], Float(2.));
}
