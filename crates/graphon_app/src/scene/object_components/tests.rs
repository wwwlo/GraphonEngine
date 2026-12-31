use super::*;
use crate::{scene::SceneData, world::World};

#[test]
fn legacy_rows_are_read_only_and_edit_stabilizes_duplicate_local_ids() {
    let mut scene = SceneData::demo();
    scene.objects[0].behavior_graph.clear();
    let mut w = World::from_scene(&scene);
    let obj = &mut w.instances[0];
    obj.behavior_graph = vec![44, 99, 44];
    let legacy: Vec<_> = obj
        .component_rows()
        .into_iter()
        .filter(|r| r.kind == ComponentKind::BehaviorGraph)
        .collect();
    assert_eq!(legacy.len(), 3);
    assert_ne!(legacy[0].key, legacy[2].key);
    assert!(obj.component_metadata.is_empty());
    assert!(obj.set_component_enabled(legacy[2].key, false));
    assert!(obj.remove_component(legacy[0].key));
    assert_eq!(obj.behavior_graph, [99, 44]);
    let remaining = obj.component_rows();
    assert!(remaining
        .iter()
        .any(|r| r.key == legacy[1].key && r.enabled));
    assert!(remaining
        .iter()
        .any(|r| r.key == legacy[2].key && !r.enabled));
    let yaml = serde_yaml_ng::to_string(&obj.component_metadata).unwrap();
    let restored: ComponentMetadata = serde_yaml_ng::from_str(&yaml).unwrap();
    assert_eq!(restored, obj.component_metadata);
}

#[test]
fn disabled_gameplay_is_preserved_but_not_available_to_runtime() {
    let mut w = World::from_scene(&SceneData::demo());
    let o = &mut w.instances[0];
    o.gameplay
        .insert("MissingSchema".into(), Default::default());
    let row = o
        .component_rows()
        .into_iter()
        .find(|r| r.kind == ComponentKind::GameplaySchema("MissingSchema".into()))
        .unwrap();
    assert!(o.set_component_enabled(row.key, false));
    assert!(o.active_gameplay("MissingSchema").is_none());
    assert!(o.active_gameplay_mut("MissingSchema").is_none());
    assert!(o.gameplay.contains_key("MissingSchema"));
    assert!(o.set_component_enabled(row.key, true));
    assert!(o.active_gameplay("MissingSchema").is_some());
}

#[test]
fn empty_surface_binding_can_be_authored_and_singletons_cannot_be_duplicated() {
    let mut w = World::from_scene(&SceneData::demo());
    let o = &mut w.instances[0];
    o.sound_surfaces = Default::default();
    let schemas = GameplaySchemaRegistry::default();
    let key = o
        .add_component(ComponentKind::SurfaceBinding, None, &schemas)
        .unwrap();
    assert!(o
        .add_component(ComponentKind::SurfaceBinding, None, &schemas)
        .is_err());
    assert!(o.component_rows().iter().any(|r| r.key == key));
    assert!(!o.remove_component(ComponentKey {
        owner_id: o.id.wrapping_add(1),
        ..key
    }));
    assert!(o.remove_component(key));
    assert!(o.component_rows().iter().all(|r| r.key != key));
}

#[test]
fn missing_geb_round_trip_keeps_assignment() {
    let mut s = SceneData::demo();
    let path = "behavior_graphs/missing_component_registry_fixture.geb";
    s.objects[0].behavior_graph = vec![path.into()];
    let world = World::from_scene(&s);
    let obj = world
        .instances
        .iter()
        .find(|o| o.id == s.objects[0].id)
        .unwrap();
    assert_eq!(obj.behavior_graph.len(), 1);
    let uid = obj.behavior_graph[0];
    assert!(world
        .behavior_graph_paths
        .get(&uid)
        .is_some_and(|p| p.ends_with(path)));
    assert!(!world.behavior_graphs.contains_key(&uid));
}

#[test]
fn independent_graph_additions_to_base_and_variant_get_distinct_local_ids() {
    let w = World::from_scene(&SceneData::demo());
    let mut base = w.instances[0].clone();
    let mut variant = base.clone();
    let schemas = GameplaySchemaRegistry::default();
    let a = base
        .add_component(ComponentKind::BehaviorGraph, Some(15), &schemas)
        .unwrap();
    let b = variant
        .add_component(ComponentKind::BehaviorGraph, Some(15), &schemas)
        .unwrap();
    assert_eq!(a.owner_id, b.owner_id);
    assert_ne!(a.local_id, b.local_id);
}

#[test]
fn unavailable_geb_uid_and_path_roundtrip_ges_without_dirtying_legacy_components() {
    let mut scene = SceneData::demo();
    let owner = scene.objects[0].id;
    let marker = "@missing-geb:00000000ff010203:behaviors/does_not_exist_qa.geb";
    scene.objects[0].behavior_graph = vec![marker.into()];
    let world = World::from_scene(&scene);
    let yaml = SceneData::from_world(&world).to_ges_string(None).unwrap();
    let restored =
        SceneData::from_ges_str(&yaml, &crate::asset_ids::AssetRegistry::empty()).unwrap();
    let o = restored.objects.iter().find(|o| o.id == owner).unwrap();
    assert_eq!(o.behavior_graph, vec![marker.to_owned()]);
    assert!(o.component_metadata.is_empty());
}
