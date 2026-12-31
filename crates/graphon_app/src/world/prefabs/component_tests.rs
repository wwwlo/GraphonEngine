use super::*;
use crate::scene::{derived_id, ComponentProperties, GesRef};
use crate::world::prefabs::{graph, propagate::ReloadPlan};

fn property(prop: &str, value: serde_yaml_ng::Value) -> GesPatch {
    GesPatch::Set {
        node: 41,
        prop: prop.into(),
        value,
    }
}
fn object(w: &World, holder: u64) -> &WorldObject {
    &w.instances[w.index_of_id(derived_id(holder, 41)).unwrap()]
}
fn pair(base: &SceneData, patches: &[GesPatch]) -> World {
    let mut w = World::from_scene(&SceneData::demo());
    for (id, p) in [(77, patches), (78, &[][..])] {
        w.spawn_prefab_from_template(id, "local", 0, "unit.gesp".into(), base, p, Mat4::IDENTITY);
    }
    w
}

#[test]
fn prefab_component_selective_revert_reload_and_instance_isolation() {
    let mut base = template();
    base.objects[0].interactable = Some(Default::default());
    let path = "component/interactable/prompt";
    let p = property(path, "Open".into());
    let range = property("component/interactable/distance", 9.into());
    let mut world = pair(&base, &[p.clone(), range.clone()]);
    assert_eq!(
        object(&world, 77).interactable.as_ref().unwrap().prompt,
        "Open"
    );
    assert_eq!(object(&world, 78).interactable.as_ref().unwrap().prompt, "");
    let mut revision = base.clone();
    revision.objects[0].interactable.as_mut().unwrap().action = "pickup".into();
    for index in 0..2 {
        let plan = ReloadPlan::stage(&world, index, &revision).unwrap();
        assert_eq!(plan.changed(), 1);
        world.publish_prefab_reload(plan, &revision);
    }
    assert_eq!(
        object(&world, 77).interactable.as_ref().unwrap().action,
        "pickup"
    );
    let mut editor = crate::editor::test_session();
    editor
        .revert_prefab_property(&mut world, 0, 41, path)
        .unwrap();
    let data = object(&world, 77).interactable.as_ref().unwrap();
    assert_eq!((data.prompt.as_str(), data.distance), ("", 9.));
    assert_eq!(world.prefab_instances[0].patches, [range.clone()]);
    editor.undo(&mut world);
    assert_eq!(
        object(&world, 77).interactable.as_ref().unwrap().prompt,
        "Open"
    );
    editor.redo(&mut world);
    assert_eq!(world.prefab_instances[0].patches, [range]);
    assert!(world.prefab_instances[1].patches.is_empty());
}

#[test]
fn prefab_component_variant_field_apply_with_escaped_schema_and_template_entity_reference() {
    let base_file = FixtureFile::new();
    let variant = FixtureFile::new();
    let dir = variant.0.parent().unwrap();
    let mut world = World::from_scene(&SceneData::demo());
    let mut base = template();
    base.objects[0]
        .gameplay
        .entry("Door~/V1".into())
        .or_default()
        .insert("target/key".into(), GameplayValue::Entity(41));
    base.save_ges(base_file.0.to_str().unwrap(), Some(&world.assets))
        .unwrap();
    let ref_for = |p: &Path| GesRef {
        uid: 0,
        path: p.file_name().unwrap().to_string_lossy().into(),
    };
    let base_ref = ref_for(&base_file.0);
    let variant_ref = ref_for(&variant.0);
    std::fs::write(&variant.0, graph::variant_bytes(&base_ref, &[]).unwrap()).unwrap();
    let original = std::fs::read(&base_file.0).unwrap();
    let selected = "component/gameplay/Door~0~1V1/target~1key";
    let patch = property(
        selected,
        serde_yaml_ng::to_value(GameplayValue::Entity(42)).unwrap(),
    );
    let resolved = graph::resolve_at(&world.assets, dir, &variant_ref).unwrap();
    world.spawn_prefab_from_template(
        77,
        "instance",
        0,
        variant_ref.path.clone(),
        &resolved.template,
        &[patch.clone()],
        Mat4::IDENTITY,
    );
    world.prefab_instances[0].source_dependencies = resolved.dependencies;
    world.prefab_instances[0].source_bytes = Some(resolved.source_bytes);
    let change = world.apply_property_in_root(0, 41, selected, dir).unwrap();
    assert_eq!(original, std::fs::read(&base_file.0).unwrap());
    let next = graph::resolve_at(&world.assets, dir, &variant_ref).unwrap();
    world.spawn_prefab_from_template(
        78,
        "other",
        0,
        variant_ref.path,
        &next.template,
        &[],
        Mat4::IDENTITY,
    );
    for id in [77, 78] {
        assert_eq!(
            object(&world, id).gameplay["Door~/V1"]["target/key"],
            GameplayValue::Entity(derived_id(id, 42))
        );
    }
    change.apply(&mut world, true).unwrap();
    assert_eq!(world.prefab_instances[0].patches, [patch]);
}

#[test]
fn prefab_component_missing_repeatable_graphs_and_legacy_gameplay_patch_survive() {
    let mut base = template();
    let obj = &mut base.objects[0];
    obj.behavior_graph = vec!["missing-fixture.geb".into(); 2];
    let direct = pair(&base, &[]);
    let uid = object(&direct, 77).behavior_graph[0];
    assert_ne!(uid, 0);
    assert_eq!(object(&direct, 77).behavior_graph, [uid, uid]);
    let first = (2u64 << 60) | 1;
    let second = first + 1;
    obj_meta(&mut base, uid, first, second);
    let original = base.objects[0].gameplay.clone();
    let mut changed = original.clone();
    changed
        .entry("Legacy".into())
        .or_default()
        .insert("f".into(), GameplayValue::Bool(true));
    let old = property(
        "gameplay.overrides",
        crate::scene::legacy_gameplay_delta(&original, &changed),
    );
    let q = format!("component/enabled/{second}");
    let world = pair(&base, &[old, property(&q, false.into())]);
    assert_eq!(
        object(&world, 77).component_property(&q),
        Some(false.into())
    );
    assert_eq!(object(&world, 78).component_property(&q), Some(true.into()));
    assert_eq!(
        object(&world, 77).gameplay["Legacy"]["f"],
        GameplayValue::Bool(true)
    );
    assert!(!object(&world, 78).gameplay.contains_key("Legacy"));
    let live = object(&world, 77);
    assert_eq!(
        live.component_property(&format!("component/enabled/{first}")),
        Some(true.into())
    );
    assert_eq!(live.behavior_graph, [uid, uid]);
}
#[test]
fn prefab_component_reload_refuses_unpublished_component_and_audio_edits() {
    let mut base = template();
    let mut audio = SceneData::demo().audio.remove(0);
    audio.id = 43;
    audio.parent = Some(41);
    base.audio = vec![audio];
    let mut world = pair(&base, &[]);
    let mut revision = base.clone();
    revision.objects[0].name.push('!');
    let id = world.index_of_id(derived_id(77, 41)).unwrap();
    world.instances[id]
        .component_metadata
        .prefab_set_surface_present(true);
    assert!(ReloadPlan::stage(&world, 0, &revision).is_err());
    assert!(ReloadPlan::stage(&world, 1, &revision).is_ok());
    world.instances[id]
        .component_metadata
        .prefab_set_surface_present(false);
    revision.audio[0].name.push('!');
    let live = world
        .emitters
        .iter_mut()
        .find(|e| e.id == derived_id(77, 43))
        .unwrap();
    live.source.enabled = !live.source.enabled;
    assert!(ReloadPlan::stage(&world, 0, &revision).is_err());
    assert!(ReloadPlan::stage(&world, 1, &revision).is_ok());
}

#[test]
fn prefab_component_additive_collision_remaps_only_entities_inside_document() {
    let mut scene = template();
    let uid = (2u64 << 60) | 9;
    obj_meta(&mut scene, 42, uid, uid + 1);
    let bytes = scene.to_ges_string(None).unwrap();
    let mut used = std::collections::HashSet::from([41, 42]);
    let other = SceneData::from_ges_str_with_used(
        &bytes,
        &crate::asset_ids::AssetRegistry::empty(),
        &mut used,
    )
    .unwrap();
    let root = other.objects.iter().find(|o| o.name == "Fixture").unwrap();
    let child = other.objects.iter().find(|o| o.name == "Child").unwrap();
    assert_ne!(child.id, 42);
    assert_eq!(
        root.gameplay["Custom"]["targets"],
        GameplayValue::List(vec![
            GameplayValue::Entity(child.id),
            GameplayValue::Entity(54321)
        ])
    );
    assert_eq!(root.component_metadata, scene.objects[0].component_metadata);
}
#[test]
fn prefab_component_clipboard_remaps_authored_links_and_keeps_parented_audio() {
    let mut scene = template();
    scene.objects[0].sound_surfaces.default = "Stone".into();
    scene.objects[0].footsteps = Some(Default::default());
    scene.objects[0].behavior_graph = vec!["missing-fixture.geb".into(); 2];
    let mut audio = SceneData::demo().audio.remove(0);
    audio.id = 43;
    audio.parent = Some(41);
    scene.audio = vec![audio];
    let mut world = World::from_scene(&scene);
    let mut editor = crate::editor::test_session();
    let old_len = world.instances.len();
    editor.select_entity_slot(&mut world, EntitySlot::Object(0));
    // Capture the other mesh too: an intra-selection link is local, outsiders remain external.
    editor.extra_selected.push(world.instances[1].id);
    editor.copy_selected(&mut world);
    editor.paste_clipboard(&mut world);
    let root = world.instances[old_len..]
        .iter()
        .find(|o| o.name.starts_with("Fixture"))
        .unwrap();
    let child = world.instances[old_len..]
        .iter()
        .find(|o| o.name.starts_with("Child"))
        .unwrap();
    assert_eq!(
        root.gameplay["Custom"]["targets"],
        GameplayValue::List(vec![
            GameplayValue::Entity(child.id),
            GameplayValue::Entity(54321)
        ])
    );
    assert_eq!(root.behavior_graph, world.instances[0].behavior_graph);
    assert_eq!(root.sound_surfaces.default, "Stone");
    assert!(root.footsteps.is_some());
    let owner = root.id;
    assert_eq!(
        world
            .emitters
            .iter()
            .filter(|e| e.parent == Some(owner))
            .count(),
        1
    );
    editor.undo(&mut world);
    assert_eq!(world.instances.len(), old_len);
    assert!(world.emitters.iter().all(|e| e.parent != Some(owner)));
    editor.redo(&mut world);
    assert_eq!(
        world
            .emitters
            .iter()
            .filter(|e| e.parent == Some(owner))
            .count(),
        1
    );
}
#[test]
fn prefab_component_graph_membership_merges_source_variant_slots_and_rejects_reuse() {
    use crate::scene::{diff_object, ComponentGraphSlot};
    let mut base = template();
    let a = "missing-a.geb".to_string();
    let b = "missing-b.geb".to_string();
    let c = "missing-c.geb".to_string();
    base.objects[0].behavior_graph = vec![a.clone()];
    let uid = World::authored_component_graph_uid;
    let aid = base.objects[0].component_metadata.graph_slots(&[uid(&a)])[0];
    let bid = (2u64 << 60) | 17;
    let cid = (2u64 << 60) | 29;
    let add = |scene: &mut SceneData, asset: &str, id: u64| {
        scene.objects[0].behavior_graph.push(asset.into());
        scene.objects[0]
            .component_metadata
            .prefab_replace_slots(vec![
                aid,
                ComponentGraphSlot {
                    uid: uid(asset),
                    id,
                },
            ]);
    };
    let mut local = base.clone();
    add(&mut local, &b, bid);
    let diffs = diff_object(&base.objects[0], &local.objects[0]);
    assert_eq!(diffs.len(), 1);
    let path = format!("component/graph_add/{bid}");
    assert_eq!(diffs[0].0, path);
    let patches = [property(&path, diffs[0].1.clone())];
    let mut w = pair(&base, &patches);
    let mut colliding = base.clone();
    add(&mut colliding, &c, bid);
    assert!(ReloadPlan::stage(&w, 0, &colliding).is_err());
    assert_eq!(object(&w, 77).behavior_graph, [uid(&a), uid(&b)]);
    let mut source = base.clone();
    add(&mut source, &c, cid);
    let plan = ReloadPlan::stage(&w, 0, &source).unwrap();
    w.publish_prefab_reload(plan, &source);
    assert_eq!(object(&w, 77).behavior_graph, [uid(&a), uid(&c), uid(&b)]);
    let one = w.prefab_property(0, 41, &path).unwrap();
    assert_eq!(
        one.source.objects[0].behavior_graph,
        [a.clone(), c.clone(), b.clone()]
    );
    let mut editor = crate::editor::test_session();
    editor.revert_prefab_property(&mut w, 0, 41, &path).unwrap();
    assert_eq!(object(&w, 77).behavior_graph, [uid(&a), uid(&c)]);
    editor.undo(&mut w);
    assert_eq!(object(&w, 77).behavior_graph, [uid(&a), uid(&c), uid(&b)]);
    let mut without = local.clone();
    without.objects[0].behavior_graph.remove(1);
    without.objects[0]
        .component_metadata
        .prefab_replace_slots(vec![aid]);
    let rm = diff_object(&local.objects[0], &without.objects[0]);
    assert_eq!(rm.len(), 1);
    assert!(rm[0].0.starts_with("component/graph_remove/"));
    let mut replacement = local.clone();
    replacement.objects[0].behavior_graph[1] = c.clone();
    replacement.objects[0]
        .component_metadata
        .prefab_replace_slots(vec![
            aid,
            ComponentGraphSlot {
                uid: uid(&c),
                id: bid,
            },
        ]);
    let rebind = diff_object(&local.objects[0], &replacement.objects[0]);
    assert_eq!(rebind.len(), 1);
    assert!(rebind[0].0.starts_with("component/graph_set/"));
    assert!(replacement
        .apply_spawn_patches(&[property(&rm[0].0, rm[0].1.clone())], &w.assets)
        .is_err());
    local
        .apply_spawn_patches(&[property(&rebind[0].0, rebind[0].1.clone())], &w.assets)
        .unwrap();
    assert_eq!(local.objects[0].behavior_graph, [a, c]);
}

#[test]
fn prefab_component_edit_preserves_unrecognized_local_overrides() {
    let mut scene = template();
    scene.objects[0].interactable = Some(Default::default());
    let future = property("future.opaque", "keep raw data".into());
    let mut w = pair(&scene, std::slice::from_ref(&future));
    let idx = w.index_of_id(derived_id(77, 41)).unwrap();
    let before = EntityValue::Object(w.instances[idx].clone());
    w.instances[idx].interactable.as_mut().unwrap().prompt = "Use".into();
    let after = EntityValue::Object(w.instances[idx].clone());
    let mut editor = crate::editor::test_session();
    editor.push_entity_edit(&mut w, EntitySlot::Object(idx), before, after);
    assert!(w.prefab_instances[0].patches.contains(&future));
    assert!(w.prefab_instances[0]
        .patches
        .contains(&property("component/interactable/prompt", "Use".into())));
}

fn obj_meta(base: &mut SceneData, uid: u64, one: u64, two: u64) {
    base.objects[0].component_metadata = serde_yaml_ng::from_str(&format!(
        "graph_slots: [{{uid: {uid}, id: {one}}}, {{uid: {uid}, id: {two}}}]\nnext_id: 3\n"
    ))
    .unwrap();
}

#[test]
fn prefab_component_audio_add_edit_remove_with_structural_undo() {
    let mut base = template();
    let mut audio = SceneData::demo().audio.remove(0);
    audio.id = 43;
    audio.parent = Some(41);
    base.audio = vec![audio];
    let mut w = pair(&base, &[]);
    let owner = derived_id(77, 41);
    let inherited = derived_id(77, 43);
    let other = derived_id(78, 43);
    let mut editor = crate::editor::test_session();
    let input = w
        .emitters
        .iter()
        .find(|e| e.id == inherited)
        .unwrap()
        .clone();
    let added = editor
        .prefab_audio_source_add(&mut w, owner, &input)
        .unwrap();
    assert_ne!(added, inherited);
    let link = w.link_of(added).unwrap();
    assert_eq!(link.instance_id, 77);
    let mut live = w.emitters.iter().find(|e| e.id == added).unwrap().clone();
    live.source.enabled = !live.source.enabled;
    let diff = w.entity_template_diff(link, &EntityValue::Emitter(live.clone()));
    assert!(diff.iter().any(|(p, _)| p == "audio.source.enabled"));
    let mut replay = base.clone();
    replay
        .apply_spawn_patches(&w.prefab_instances[0].patches, &w.assets)
        .unwrap();
    let child = replay
        .audio
        .iter()
        .find(|a| a.id == link.template_id)
        .unwrap();
    assert_eq!(child.parent, Some(41));
    editor
        .prefab_audio_source_remove(&mut w, inherited)
        .unwrap();
    assert!(w.link_of(inherited).is_none());
    assert!(w.link_of(other).is_some());
    assert!(w.link_of(added).is_some());
    assert!(w.link_of(owner).is_some());
    let mut revision = base.clone();
    revision.objects[0].name = "Changed only in adjacent instance".into();
    let plan = ReloadPlan::stage(&w, 1, &revision).unwrap();
    w.publish_prefab_reload(plan, &revision);
    editor.undo(&mut w);
    assert_eq!(
        w.prefab_instances[1].template.objects[0].name,
        "Changed only in adjacent instance"
    );
    assert_eq!(object(&w, 78).name, "Changed only in adjacent instance");
    assert!(w.link_of(inherited).is_some());
    editor.redo(&mut w);
    assert!(w.link_of(inherited).is_none());
    editor.prefab_audio_source_remove(&mut w, added).unwrap();
    assert_eq!(
        w.prefab_instances[0].patches,
        [GesPatch::Remove { node: 43 }]
    );
    assert!(w.prefab_instances[1].patches.is_empty());
}
