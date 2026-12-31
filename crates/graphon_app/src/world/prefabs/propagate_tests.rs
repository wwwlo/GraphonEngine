use super::propagate::ReloadPlan;
use super::*;
fn fixture() -> (World, SceneData) {
    let source = SceneData::demo();
    let mut node = source.objects[0].clone();
    node.id = 101;
    node.parent = None;
    let mut sibling = node.clone();
    sibling.id = 102;
    sibling.parent = Some(101);
    let template = crate::scene::content_scene(
        "base".into(),
        vec![node, sibling],
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
    );
    let mut world = World::from_scene(&SceneData::empty());
    world.spawn_prefab_from_template(
        555,
        "copy",
        0,
        "base.gesp".into(),
        &template,
        &[],
        Mat4::from_translation(Vec3::X * 7.0),
    );
    (world, template)
}
fn sid(tid: u64) -> u64 {
    crate::scene::derived_id(555, tid)
}
#[test]
fn prefab_propagation_updates_only_changed_descendant_and_preserves_live_state() {
    let (mut world, mut template) = fixture();
    let root = world.index_of_id(sid(101)).unwrap();
    world.instances[root].instance.morph_weights = vec![0.731];
    template.objects[1].name = "changed".into();
    let plan = ReloadPlan::stage(&world, 0, &template).unwrap();
    assert_eq!(plan.changed(), 1);
    world.publish_prefab_reload(plan, &template);
    assert_eq!(world.instances[root].instance.morph_weights, vec![0.731]);
    assert_eq!(
        world.instances[world.index_of_id(sid(102)).unwrap()].name,
        "changed"
    );
    assert_eq!(
        ReloadPlan::stage(&world, 0, &template).unwrap().changed(),
        0
    );
}
#[test]
fn prefab_propagation_structure_reuses_id_and_links_then_rejects_conflict_atomically() {
    let (mut world, mut template) = fixture();
    let mut third = template.objects.pop().unwrap();
    third.id = 103;
    template.objects.push(third);
    let plan = ReloadPlan::stage(&world, 0, &template).unwrap();
    assert_eq!(plan.changed(), 2);
    world.publish_prefab_reload(plan, &template);
    assert!(!world.entity_exists(sid(102)));
    assert!(world.link_of(sid(102)).is_none());
    assert_eq!(world.link_of(sid(103)).unwrap().template_id, 103);
    assert_eq!(
        world.instances[world.index_of_id(sid(103)).unwrap()].parent,
        Some(sid(101))
    );
    let mut duplicate = template.clone();
    duplicate.objects.push(template.objects[0].clone());
    assert!(ReloadPlan::stage(&world, 0, &duplicate).is_err());
    assert_eq!(world.prefab_instances[0].template, template);
}
#[test]
fn prefab_propagation_never_applies_during_play_or_drops_orphan_overrides() {
    let (mut world, mut template) = fixture();
    world.playing = true;
    assert!(ReloadPlan::stage(&world, 0, &template).is_err());
    world.playing = false;
    world.prefab_instances[0]
        .patches
        .push(serde_yaml_ng::from_str("op: set\nnode: 102\nprop: name\nvalue: local").unwrap());
    template.objects.pop();
    assert!(ReloadPlan::stage(&world, 0, &template).is_err());
    assert!(world.entity_exists(sid(102)));
}

#[test]
fn prefab_propagation_rejects_removing_external_script_target_atomically() {
    let (mut w, mut template) = fixture();
    let mut external = w.instances[0].clone();
    external.id = 991;
    external.parent = None;
    external.script_params.insert(
        "target".into(),
        crate::behavior_graph::BgValue::Entity(sid(102)),
    );
    w.instances.push(external);
    template.objects.pop();
    let version = w.scene_version;
    assert!(ReloadPlan::stage(&w, 0, &template).is_err());
    assert_eq!(w.scene_version, version);
    assert!(w.entity_exists(sid(102)));
}
#[test]
fn prefab_propagation_reverse_index_deduplicates_and_defers_play() {
    let (mut w, t) = fixture();
    w.spawn_prefab_from_template(
        556,
        "unrelated",
        0,
        "other.gesp".into(),
        &t,
        &[],
        Mat4::IDENTITY,
    );
    w.prefab_instances[0]
        .source_dependencies
        .insert("prefabs/leaf.gesp".into(), Arc::from(&b"leaf"[..]));
    w.queue_prefab_reload("prefabs/other.gesp");
    assert!(!w.has_pending_prefab_reloads());
    w.playing = true;
    w.queue_prefab_reload("prefabs\\leaf.gesp");
    w.queue_prefab_reload("PREFABS/LEAF.GESP");
    assert!(w.next_prefab_reload().is_none());
    w.playing = false;
    assert!(w.has_pending_prefab_reloads());
    // An unresolved/missing source must not publish half an instance or drop the last good revision.
    let before = w.scene_version;
    assert!(w.next_prefab_reload().unwrap().is_err());
    assert_eq!(w.scene_version, before);
    assert!(!w.has_pending_prefab_reloads());
    assert!(w.entity_exists(sid(102)) && w.entity_exists(crate::scene::derived_id(556, 102)));
}
#[test]
fn prefab_propagation_watcher_preserves_override_selection_dirty_flags_and_safe_history() {
    use crate::editor::{test_session, Command};
    let (mut w, mut source) = fixture();
    let path = std::env::temp_dir().join(format!(
        "graphon-live-prefab-{}.gesp",
        crate::scene::new_scene_id()
    ));
    let name = path.to_string_lossy().to_string();
    let write = |t: &SceneData| {
        std::fs::write(&path, serde_yaml_ng::to_string(&t.to_ges(None)).unwrap()).unwrap()
    };
    let guard = TempPrefab(path.clone());
    write(&source);
    w.prefab_instances[0].source_path = name.clone();
    w.queue_prefab_reload(&name);
    assert!(w.next_prefab_reload().unwrap().is_ok());
    let root = w.index_of_id(sid(101)).unwrap();
    let mut e = test_session();
    e.reset_scenes("fixture.ges".into(), &source, &w);
    let unchanged = w.instances[root].clone();
    e.undo.push(Command::Edit {
        idx: root,
        before: unchanged.clone(),
        after: unchanged,
    });
    e.select_entity_slot(&w, EntitySlot::Object(root));
    let before = w.scene_version;
    w.queue_prefab_reload(&name);
    e.drain_prefab_reloads(&mut w);
    assert_eq!(w.scene_version, before);
    assert_eq!(e.undo.len(), 1);
    std::fs::write(&path, b"nodes: [").unwrap();
    w.queue_prefab_reload(&name);
    e.drain_prefab_reloads(&mut w);
    assert_eq!(w.scene_version, before);
    assert_eq!(e.undo.len(), 1);
    let mut copy = source.objects[1].clone();
    copy.id = 103;
    copy.name = "new source child".into();
    source.objects.push(copy);
    let patch: GesPatch =
        serde_yaml_ng::from_str("op: set\nnode: 101\nprop: name\nvalue: custom").unwrap();
    w.prefab_instances[0].patches.push(patch);
    w.instances[root].name = "custom".into();
    source.objects[0].name = "source rename".into();
    write(&source);
    w.queue_prefab_reload(&name);
    e.drain_prefab_reloads(&mut w);
    assert!(e.undo.is_empty());
    assert_eq!(e.anchor_id(&w), Some(sid(101)));
    assert_eq!(w.instances[root].name, "custom");
    let owner = e
        .scenes
        .iter()
        .find(|s| s.entity_ids.contains(&555))
        .unwrap();
    assert!(!owner.dirty);
    assert!(owner.entity_ids.contains(&sid(103)));
    // Remove the child ahead of the animation target. An object index must never be reused as identity.
    e.anim_object = w.index_of_id(sid(103));
    e.anim_retarget_source = w.index_of_id(sid(102));
    e.anim_retarget_overrides.insert("dst".into(), "src".into());
    e.anim_events_clip = Some(0);
    source.objects.retain(|n| n.id != 102);
    write(&source);
    w.queue_prefab_reload(&name);
    e.drain_prefab_reloads(&mut w);
    assert_eq!(e.anim_object, w.index_of_id(sid(103)));
    assert_eq!(e.anim_retarget_source, None);
    assert!(e.anim_retarget_overrides.is_empty());
    assert_eq!(e.anim_events_clip, None);
    drop(guard);
}
struct TempPrefab(std::path::PathBuf);
impl Drop for TempPrefab {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn prefab_propagation_rejects_kind_reuse_without_touching_live_node() {
    let (world, mut template) = fixture();
    template.objects.pop();
    let mut doc = template.to_ges(None);
    doc.nodes.push(crate::scene::GesNode::bare(
        102,
        "new group",
        crate::scene::GesKind::Group,
        Default::default(),
    ));
    let template = SceneData::from_ges(doc, &world.assets).unwrap();
    assert!(ReloadPlan::stage(&world, 0, &template).is_err());
    assert!(world.index_of_id(sid(102)).is_some());
}

#[test]
fn prefab_propagation_refuses_unrepresented_local_tags_on_changed_and_removed_nodes() {
    let (mut w, mut template) = fixture();
    let i = w.index_of_id(sid(102)).unwrap();
    w.instances[i].tags = vec!["local tag".into()];
    template.objects[1].name = "external".into();
    assert!(ReloadPlan::stage(&w, 0, &template).is_err());
    template.objects.pop();
    assert!(ReloadPlan::stage(&w, 0, &template).is_err());
    assert_eq!(w.instances[i].tags, vec!["local tag"]);
}

#[test]
fn prefab_propagation_shared_nested_variant_resolves_once_for_two_affected_instances() {
    use crate::scene::{GesInstance, GesKind, GesNode, GesRef};
    let root = std::env::temp_dir().join(format!(
        "graphon-propagate-dag-{}",
        crate::scene::new_scene_id()
    ));
    std::fs::create_dir(&root).unwrap();
    let r = |path: &str| GesRef {
        uid: 0,
        path: path.to_owned(),
    };
    let wire = |nodes: Vec<GesNode>| {
        let mut d = SceneData::empty().to_ges(None);
        d.nodes = nodes;
        serde_yaml_ng::to_string(&d).unwrap()
    };
    let group = |id, name: &str| GesNode::bare(id, name, GesKind::Group, Default::default());
    let mut child = group(27, "instance");
    child.kind = GesKind::Instance;
    child.instance = Some(GesInstance {
        source: r("variant.gesp"),
        patches: vec![],
    });
    std::fs::write(root.join("holder.gesp"), wire(vec![child])).unwrap();
    std::fs::write(
        root.join("variant.gesp"),
        graph::variant_bytes(&r("leaf.gesp"), &[]).unwrap(),
    )
    .unwrap();
    std::fs::write(root.join("leaf.gesp"), wire(vec![group(8, "old")])).unwrap();
    let mut w = World::from_scene(&SceneData::empty());
    let rev = graph::resolve_at(&w.assets, &root, &r("holder.gesp")).unwrap();
    for id in [801, 802] {
        w.spawn_prefab_from_template(
            id,
            "copy",
            0,
            "holder.gesp".into(),
            &rev.template,
            &[],
            Mat4::IDENTITY,
        );
        let p = w.prefab_instances.last_mut().unwrap();
        p.source_bytes = Some(rev.source_bytes.clone());
        p.source_dependencies = rev.dependencies.clone();
    }
    std::fs::write(root.join("leaf.gesp"), wire(vec![group(8, "new")])).unwrap();
    w.queue_prefab_reload("leaf.gesp");
    w.queue_prefab_reload("leaf.gesp");
    let mut reads = 0;
    for id in [801, 802] {
        let result = w
            .next_prefab_reload_resolving(|reg, source| {
                reads += 1;
                graph::resolve_at(reg, &root, source)
            })
            .unwrap()
            .unwrap();
        assert_eq!(result.holder, id);
        assert!(result.touched);
        let leaf = crate::scene::derived_id(id, crate::scene::derived_id(27, 8));
        assert_eq!(w.groups.iter().find(|g| g.id == leaf).unwrap().name, "new");
    }
    assert_eq!(reads, 1);
    assert!(!w.has_pending_prefab_reloads());
    for name in ["leaf.gesp", "variant.gesp", "holder.gesp"] {
        std::fs::remove_file(root.join(name)).unwrap();
    }
    std::fs::remove_dir(&root).unwrap();
}
