use super::*;
use crate::{
    asset_ids,
    behavior_graph::{BehaviorGraph, BgValue, BgVar},
    scene::{ComponentKey, GameplayFields, GameplayValue},
};
use std::{fs, path::PathBuf};
struct Files(PathBuf);
impl Drop for Files {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn fixture() -> (Files, World, u64) {
    let temp = Files(std::env::temp_dir().join(format!(
            "gcs-live-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )));
    let root = &temp.0;
    fs::create_dir_all(root.join("gameplay_components")).unwrap();
    let path = root.join("movement.geb");
    let mut g = BehaviorGraph::new("Movement");
    g.vars = vec![BgVar {
        name: "Speed".into(),
        value: BgValue::F32(1.0),
    }];
    use crate::behavior_graph::{BgEdge, BgNodeKind as K, node_from_kind};
    for name in ["on_start_value", "on_update_value"] {
        g.vars.push(BgVar {
            name: name.into(),
            value: BgValue::F32(-1.0),
        });
    }
    g.nodes = vec![
        node_from_kind(K::OnStart, 1, [0.0; 2]),
        node_from_kind(K::OnUpdate, 2, [0.0; 2]),
        node_from_kind(
            K::GetVar {
                var: "Speed".into(),
            },
            3,
            [0.0; 2],
        ),
        node_from_kind(
            K::SetVar {
                var: "on_start_value".into(),
            },
            4,
            [0.0; 2],
        ),
        node_from_kind(
            K::SetVar {
                var: "on_update_value".into(),
            },
            5,
            [0.0; 2],
        ),
    ];
    let edge = |from_node, to_node, to_port| BgEdge {
        from_node,
        to_node,
        from_port: 0,
        to_port,
    };
    g.edges = vec![edge(1, 4, 0), edge(2, 5, 0), edge(3, 4, 1), edge(3, 5, 1)];
    g.component_fields
        .insert("Speed".into(), Default::default());
    fs::write(&path, g.to_geb_string().unwrap()).unwrap();
    let uid = asset_ids::ensure_uid(&path, asset_ids::MetaKind::BehaviorGraph).unwrap();
    for name in ["Walk", "Run"] {
        fs::write(
            root.join(format!("gameplay_components/{name}.gcs")),
            format!("name: {name}\nbehavior: {{ uid: {uid}, path: movement.geb }}\n"),
        )
        .unwrap();
        asset_ids::ensure_uid(
            &root.join(format!("gameplay_components/{name}.gcs")),
            asset_ids::MetaKind::GameplaySchema,
        )
        .unwrap();
    }
    let mut world = World::from_scene(&crate::scene::SceneData::demo());
    world.reload_component_schemas_in(root).unwrap();
    (temp, world, uid)
}
fn attach(world: &mut World, idx: usize, name: &str, values: GameplayFields) {
    let registry = world.component_schemas.as_ref().unwrap();
    world.instances[idx]
        .add_component(
            crate::scene::ComponentKind::GameplaySchema(name.into()),
            None,
            registry,
        )
        .unwrap();
    world.instances[idx].gameplay.insert(name.into(), values);
}
fn fields(speed: f32) -> GameplayFields {
    GameplayFields::from([("Speed".into(), GameplayValue::Float(speed))])
}
fn index(w: &World, id: u64, local: u64) -> usize {
    w.play_bg
        .iter()
        .position(|p| (p.entity, p.component_id) == (id, local))
        .unwrap()
}
#[test]
fn linked_schemas_run_per_owner_and_slot_without_legacy_script_params() {
    let (_temp, mut w, uid) = fixture();
    let schema = crate::scene::object_components::schema_id;
    let a = w.instances[0].id;
    let b = w.instances[1].id;
    attach(&mut w, 0, "Walk", Default::default());
    attach(&mut w, 0, "Run", fields(3.0));
    attach(&mut w, 1, "Walk", fields(7.0));
    w.instances[0].behavior_graph = vec![uid];
    w.instances[0]
        .script_params
        .insert("Speed".into(), BgValue::F32(22.0));
    let manual = w.instances[0].active_graph_slots()[0].id;
    w.start_play();
    let vals = |w: &World, id, slot| w.play_bg[index(w, id, slot)].rt.vars[0].clone();
    assert_eq!(vals(&w, a, schema("Walk")), BgValue::F32(1.0));
    assert_eq!(vals(&w, a, schema("Run")), BgValue::F32(3.0));
    assert_eq!(vals(&w, b, schema("Walk")), BgValue::F32(7.0));
    assert_eq!(vals(&w, a, manual), BgValue::F32(22.0));
    w.play_bg_tick(0.016);
    let run = &w.play_bg[index(&w, a, schema("Run"))].rt;
    assert!(run.started);
    assert_eq!(
        run.vars[1],
        BgValue::F32(3.0),
        "OnStart executed with Run Speed"
    );
    assert_eq!(
        run.vars[2],
        BgValue::F32(3.0),
        "OnUpdate executed with Run Speed"
    );
    let sibling = index(&w, a, schema("Run"));
    w.play_bg[sibling].rt.vars[0] = BgValue::F32(13.0);
    w.instances[0].gameplay.insert("Walk".into(), fields(9.0));
    w.sync_object_components(a);
    assert_eq!(vals(&w, a, schema("Walk")), BgValue::F32(9.0));
    assert_eq!(vals(&w, a, schema("Run")), BgValue::F32(13.0));
    let save = w.capture_save("components").unwrap();
    let save = crate::world::save_data::SaveFile::from_yaml(&save.to_yaml().unwrap()).unwrap();
    let sibling = index(&w, a, schema("Run"));
    w.play_bg[sibling].rt.vars[0] = BgValue::F32(-50.0);
    w.apply_save_bg(&save);
    assert_eq!(vals(&w, a, schema("Walk")), BgValue::F32(9.0));
    assert_eq!(vals(&w, a, schema("Run")), BgValue::F32(13.0));
    // A pre-component save had no slot ID. It may restore its direct .geb but must
    // neither overwrite nor synthesize a .gcs when the same graph UID is shared.
    let mut legacy = w.capture_save("legacy").unwrap();
    legacy.runtime.bg.retain(|p| p.entity == b);
    assert_eq!(legacy.runtime.bg.len(), 1);
    legacy.runtime.bg[0].component_id = 0;
    let j = index(&w, b, schema("Walk"));
    w.play_bg[j].rt.vars[0] = BgValue::F32(77.0);
    w.apply_save_bg(&legacy);
    assert_eq!(vals(&w, b, schema("Walk")), BgValue::F32(77.0));
    assert_eq!(w.play_bg.iter().filter(|p| p.entity == b).count(), 1);
    let key = ComponentKey {
        owner_id: a,
        local_id: schema("Walk"),
    };
    let before = w.instances[0].clone();
    let mut after = before.clone();
    assert!(after.set_component_enabled(key, false));
    let command = crate::editor::undo::Command::Edit {
        idx: 0,
        before,
        after,
    };
    for undo in [false, true, false] {
        crate::editor::undo::apply_command(&mut w, &command, undo).unwrap();
        assert_eq!(
            w.play_bg
                .iter()
                .filter(|p| p.entity == a && p.component_id == key.local_id)
                .count(),
            usize::from(undo)
        );
        assert_eq!(vals(&w, a, schema("Run")), BgValue::F32(13.0));
    }
}
#[test]
fn linked_schema_missing_replacement_uid_never_hijacks_live_component() {
    let (temp, mut w, uid) = fixture();
    let path = temp.0.join("movement.geb");
    let meta = asset_ids::meta_path_of(&path);
    let saved_meta = fs::read(&meta).unwrap();
    let saved = fs::read(&path).unwrap();
    let id = w.instances[0].id;
    attach(&mut w, 0, "Walk", fields(5.0));
    w.start_play();
    assert!(w.has_behavior(id));
    fs::remove_file(&path).unwrap();
    fs::remove_file(&meta).unwrap();
    w.remove_asset_record_in(&temp.0, "movement.geb");
    assert!(!w.has_behavior(id));
    fs::write(&path, &saved).unwrap();
    assert_ne!(
        asset_ids::ensure_uid(&path, asset_ids::MetaKind::BehaviorGraph),
        Some(uid)
    );
    w.reimport_asset_from_watcher(&temp.0, "movement.geb")
        .unwrap();
    assert!(!w.has_behavior(id));
    fs::write(meta, saved_meta).unwrap();
    w.reimport_asset_from_watcher(&temp.0, "movement.geb")
        .unwrap();
    assert_eq!(w.play_bg.iter().filter(|p| p.entity == id).count(), 1);
    assert_eq!(
        w.play_bg.iter().find(|p| p.entity == id).unwrap().rt.vars[0],
        BgValue::F32(5.0)
    );
}

#[test]
fn shared_profile_public_properties_and_save_reload_use_the_live_slot() {
    use graphon_behavior::BgHost;
    let (temp, mut w, _) = fixture();
    let dir = temp.0.join("gameplay_components");
    let link = w
        .component_schemas
        .as_ref()
        .unwrap()
        .create_profile(&dir, "Standard", "Walk", &fields(3.0))
        .unwrap();
    w.reimport_asset_from_watcher(&temp.0, &link.path).unwrap();
    let id = w.instances[0].id;
    let slot = crate::scene::object_components::schema_id("Walk");
    attach(&mut w, 0, "Walk", Default::default());
    attach(&mut w, 0, "Run", Default::default());
    w.instances[0]
        .component_metadata
        .set_profile("Walk", Some(link.clone()));
    w.start_play();
    assert_eq!(
        BgHost::gameplay_property_get(&w, id, "Walk", "Speed"),
        Some(BgValue::F32(3.0))
    );
    assert_eq!(
        BgHost::gameplay_property_get(&w, id, "Run", "Speed"),
        Some(BgValue::F32(1.0))
    );
    w.component_schemas
        .as_ref()
        .unwrap()
        .save_profile(&dir, &link, "Walk", &fields(4.0))
        .unwrap();
    w.reimport_asset_from_watcher(&temp.0, &link.path).unwrap();
    assert_eq!(w.play_bg[index(&w, id, slot)].rt.vars[0], BgValue::F32(4.0));
    assert!(
        BgHost::gameplay_property_set(&mut w, id, "Walk", "Speed", BgValue::Bool(true)).is_err()
    );
    BgHost::gameplay_property_set(&mut w, id, "Walk", "Speed", BgValue::F32(9.0)).unwrap();
    assert_eq!(
        BgHost::gameplay_property_get(&w, id, "Walk", "Speed"),
        Some(BgValue::F32(9.0))
    );
    w.play_bg_tick(0.016);
    assert_eq!(w.play_bg[index(&w, id, slot)].rt.vars[0], BgValue::F32(9.0));
    assert_eq!(w.play_bg.iter().filter(|p| p.entity == id).count(), 2);
    let save = w.capture_save("profile").unwrap();
    w.apply_save(&save).unwrap();
    assert_eq!(w.play_bg[index(&w, id, slot)].rt.vars[0], BgValue::F32(9.0));
    assert_eq!(
        BgHost::gameplay_property_get(&w, id, "Run", "Speed"),
        Some(BgValue::F32(1.0))
    );
}

#[test]
fn alife_linked_graph_cannot_be_duplicated_or_replaced_while_detached() {
    use graphon_simulation::{SimulationEntityKind, SimulationProfile};
    let (temp, mut w, _) = fixture();
    let node = w.instances[1].id;
    let slot = crate::scene::object_components::schema_id("Walk");
    attach(&mut w, 1, "Walk", fields(7.0));
    w.start_play();
    let entity = w
        .simulation_register_entity(
            node,
            SimulationEntityKind::Dynamic,
            SimulationProfile::default(),
        )
        .unwrap();
    w.simulation_request_behavior(entity, false, 10).unwrap();
    let p = temp.0.join("gameplay_components/Walk.gcs");
    let original = fs::read(&p).unwrap();
    for pending in [true, false] {
        if !pending {
            w.update(0.0);
        }
        assert!(w.simulation_behavior_assignment_locked(node));
        let before = w.play_bg.iter().filter(|x| x.entity == node).count();
        w.sync_object_components(node);
        fs::write(&p, "name: Walk\n").unwrap();
        assert!(w.reload_component_schemas_in(&temp.0).is_err());
        assert_eq!(
            w.play_bg.iter().filter(|x| x.entity == node).count(),
            before
        );
        fs::write(&p, &original).unwrap();
    }
    w.simulation_request_behavior(entity, true, 10).unwrap();
    w.update(0.0);
    assert_eq!(w.play_bg.iter().filter(|p| p.entity == node).count(), 1);
    assert_eq!(
        w.play_bg[index(&w, node, slot)].rt.vars[0],
        BgValue::F32(7.0)
    );
}

#[test]
fn replacing_a_linked_schema_with_the_same_name_never_hijacks_its_owner() {
    let (temp, mut w, _) = fixture();
    let id = w.instances[0].id;
    let legacy = w.instances[1].id;
    attach(&mut w, 0, "Walk", fields(7.0));
    // Legacy generic data did not authorize executing a program.
    w.instances[1].gameplay.insert("Walk".into(), fields(11.0));
    w.start_play();
    assert!(w.has_behavior(id));
    assert!(!w.has_behavior(legacy));
    let rel = "gameplay_components/Walk.gcs";
    let p = temp.0.join(rel);
    let meta = asset_ids::meta_path_of(&p);
    let old = fs::read(&meta).unwrap();
    let pin = w.instances[0]
        .component_metadata
        .linked_schema("Walk")
        .unwrap()
        .uid;
    fs::remove_file(&meta).unwrap();
    let stranger = asset_ids::ensure_uid(&p, asset_ids::MetaKind::GameplaySchema).unwrap();
    assert_ne!(pin, stranger);
    w.reimport_asset_from_watcher(&temp.0, rel).unwrap();
    assert!(!w.has_behavior(id));
    assert!(!w.has_behavior(legacy));
    assert_eq!(
        w.instances[0].gameplay["Walk"],
        fields(7.0),
        "retains authored data, never rebinds by name"
    );
    let old_data = fs::read(&p).unwrap();
    // Name reuse by a *data-only* file cannot bypass the typed property bridge.
    fs::write(
        &p,
        "name: Walk\nproperties:\n  Speed:\n    default: {kind: float, data: 63.0}\n",
    )
    .unwrap();
    w.reimport_asset_from_watcher(&temp.0, rel).unwrap();
    assert_eq!(
        graphon_behavior::BgHost::gameplay_property_get(&w, id, "Walk", "Speed"),
        None
    );
    assert!(
        graphon_behavior::BgHost::gameplay_property_set(
            &mut w,
            id,
            "Walk",
            "Speed",
            BgValue::F32(13.0)
        )
        .is_err()
    );
    assert_eq!(w.instances[0].gameplay["Walk"], fields(7.0));
    // The preexisting unpinned data-only object keeps its original contract.
    assert_eq!(
        graphon_behavior::BgHost::gameplay_property_get(&w, legacy, "Walk", "Speed"),
        Some(BgValue::F32(11.0))
    );
    fs::write(&p, old_data).unwrap();
    fs::write(&meta, old).unwrap();
    w.reimport_asset_from_watcher(&temp.0, rel).unwrap();
    assert!(w.has_behavior(id));
    assert!(!w.has_behavior(legacy));
}
