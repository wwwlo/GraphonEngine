use super::*;
use crate::{
    deformable_assets::{DeformableAttachment, SceneDeformableComponents},
    scene::{GameplayValue, GesPatch},
};
use std::path::{Path, PathBuf};

#[path = "component_tests.rs"]
mod component_tests;

struct FixtureFile(PathBuf);
impl FixtureFile {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
            "graphon-prefab-apply-{}-{}.gesp",
            std::process::id(),
            new_scene_id()
        )))
    }
}
impl Drop for FixtureFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn template() -> SceneData {
    let source = SceneData::demo();
    let mut root = source.objects[0].clone();
    root.id = 41;
    root.name = "Fixture".into();
    root.parent = None;
    root.mesh = "cube".into();
    root.script_params
        .insert("target".into(), crate::behavior_graph::BgValue::Entity(42));
    let mut child = root.clone();
    child.id = 42;
    child.name = "Child".into();
    child.parent = Some(41);
    root.gameplay.entry("Custom".into()).or_default().insert(
        "targets".into(),
        GameplayValue::List(vec![
            GameplayValue::Entity(42),
            GameplayValue::Entity(54321),
        ]),
    );
    let mut scene = crate::scene::content_scene(
        "Prefab fixture".into(),
        vec![root, child],
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
    );
    scene.deformables.insert(
        41,
        SceneDeformableComponents {
            attachments: vec![DeformableAttachment {
                vertex: 2,
                target_entity: 42,
                local_offset: [0.; 3],
                stiffness: 0.6,
            }],
            ..Default::default()
        },
    );
    scene
}

fn spawn(world: &mut World, path: &Path) {
    world.spawn_prefab_from_template(
        77,
        "Inst",
        0,
        path.file_name().unwrap().to_string_lossy().to_string(),
        &template(),
        &[GesPatch::Set {
            node: 41,
            prop: "name".into(),
            value: "Renamed".into(),
        }],
        Mat4::IDENTITY,
    );
    world.prefab_instances[0].source_bytes = std::fs::read(path).ok().map(Into::into);
}

#[test]
fn prefab_apply_failure_preserves_instance_override_and_cached_source() {
    // A regular file used as the parent guarantees write failure on both Windows and Unix.
    let blocker = FixtureFile::new();
    std::fs::write(&blocker.0, b"sentinel").unwrap();
    let mut world = World::from_scene(&SceneData::demo());
    spawn(&mut world, &blocker.0.join("unwritable.gesp"));
    let patches = world.prefab_instances[0].patches.clone();
    let before = world.prefab_instances[0]
        .template
        .to_ges_string(None)
        .unwrap();
    assert!(world.apply_instance_in_root(0, &blocker.0).is_err());
    assert_eq!(world.prefab_instances[0].patches, patches);
    assert_eq!(
        world.prefab_instances[0]
            .template
            .to_ges_string(None)
            .unwrap(),
        before
    );
    assert_eq!(std::fs::read(&blocker.0).unwrap(), b"sentinel");
}

#[test]
fn prefab_apply_saved_gameplay_refs_and_deformables_belong_to_new_instance() {
    let file = FixtureFile::new();
    let mut world = World::from_scene(&SceneData::demo());
    template()
        .save_ges(file.0.to_str().unwrap(), Some(&world.assets))
        .unwrap();
    spawn(&mut world, &file.0);
    world
        .apply_instance_in_root(0, file.0.parent().unwrap())
        .unwrap();
    let saved = SceneData::load(file.0.to_str().unwrap(), &world.assets).unwrap();
    assert_eq!(
        saved.objects[0].gameplay["Custom"]["targets"],
        template().objects[0].gameplay["Custom"]["targets"]
    );
    assert_eq!(saved.deformables, template().deformables);
    assert_eq!(
        saved.objects[0].script_params,
        template().objects[0].script_params
    );
    world.spawn_prefab_from_template(
        78,
        "Second",
        0,
        file.0.to_string_lossy().into(),
        &saved,
        &[],
        Mat4::IDENTITY,
    );
    let id = crate::scene::derived_id(78, 41);
    let expected_child = crate::scene::derived_id(78, 42);
    assert_eq!(
        world.instances[world.index_of_id(id).unwrap()].gameplay["Custom"]["targets"],
        GameplayValue::List(vec![
            GameplayValue::Entity(expected_child),
            GameplayValue::Entity(54321)
        ])
    );
    assert_eq!(
        world.deformable_scene[&id].attachments[0].target_entity,
        expected_child
    );
}

#[test]
fn prefab_apply_undo_redo_restores_disk_bytes_and_refuses_external_edits() {
    let file = FixtureFile::new();
    let mut world = World::from_scene(&SceneData::demo());
    template()
        .save_ges(file.0.to_str().unwrap(), Some(&world.assets))
        .unwrap();
    let original = std::fs::read(&file.0).unwrap();
    spawn(&mut world, &file.0);
    let mut editor = crate::editor::test_session();
    editor.finish_prefab_apply(world.apply_instance_in_root(0, file.0.parent().unwrap()));
    let applied = std::fs::read(&file.0).unwrap();
    assert_ne!(original, applied);
    assert!(world.prefab_instances[0].patches.is_empty());
    editor.undo(&mut world);
    assert_eq!(std::fs::read(&file.0).unwrap(), original);
    assert_eq!(world.prefab_instances[0].patches.len(), 1);
    editor.redo(&mut world);
    assert_eq!(std::fs::read(&file.0).unwrap(), applied);
    assert!(world.prefab_instances[0].patches.is_empty());
    std::fs::write(&file.0, b"# external edit").unwrap();
    editor.undo(&mut world);
    assert_eq!(std::fs::read(&file.0).unwrap(), b"# external edit");
    assert!(world.prefab_instances[0].patches.is_empty());
    std::fs::write(&file.0, &applied).unwrap();
    editor.undo(&mut world);
    assert_eq!(
        std::fs::read(&file.0).unwrap(),
        original,
        "conflict retained history"
    );
}

#[test]
fn prefab_apply_path_escape_external_edit_and_opaque_fields() {
    let file = FixtureFile::new();
    let mut world = World::from_scene(&SceneData::demo());
    let mut raw = serde_yaml_ng::to_value(template().to_ges(Some(&world.assets))).unwrap();
    raw["extension_data"] = "untouched".into();
    raw["nodes"][0]["tool_data"] = "preserved".into();
    let original = serde_yaml_ng::to_string(&raw).unwrap();
    std::fs::write(&file.0, &original).unwrap();
    spawn(&mut world, &file.0);
    let rel = world.prefab_instances[0].source_path.clone();
    for invalid in [file.0.display().to_string(), format!("../{rel}")] {
        world.prefab_instances[0].source_path = invalid;
        assert!(world
            .apply_instance_in_root(0, file.0.parent().unwrap())
            .is_err());
    }
    world.prefab_instances[0].source_path = rel;
    std::fs::write(
        &file.0,
        format!("# another tool changed only whitespace/comments\n{original}"),
    )
    .unwrap();
    assert!(world
        .apply_instance_in_root(0, file.0.parent().unwrap())
        .is_err());
    assert_eq!(world.prefab_instances[0].patches.len(), 1);
    std::fs::write(&file.0, original).unwrap();
    world
        .apply_instance_in_root(0, file.0.parent().unwrap())
        .unwrap();
    let updated: serde_yaml_ng::Value =
        serde_yaml_ng::from_slice(&std::fs::read(&file.0).unwrap()).unwrap();
    assert_eq!(updated["extension_data"].as_str(), Some("untouched"));
    assert_eq!(updated["nodes"][0]["tool_data"].as_str(), Some("preserved"));
}

#[test]
fn prefab_apply_root_patch_and_second_root_strip_only_placement() {
    let file = FixtureFile::new();
    let mut data = template();
    data.objects[0].pos = [2., 0., 0.];
    data.objects[1].parent = None;
    data.objects[1].pos = [8., 0., 0.];
    let mut world = World::from_scene(&SceneData::demo());
    data.save_ges(file.0.to_str().unwrap(), Some(&world.assets))
        .unwrap();
    world.spawn_prefab_from_template(
        77,
        "instance",
        0,
        file.0.file_name().unwrap().to_string_lossy().to_string(),
        &data,
        &[GesPatch::Set {
            node: 41,
            prop: "transform.pos".into(),
            value: serde_yaml_ng::to_value([4., 0., 0.]).unwrap(),
        }],
        Mat4::from_translation(vec3(16., 32., 64.)),
    );
    world.prefab_instances[0].source_bytes = Some(std::fs::read(&file.0).unwrap().into());
    world
        .apply_instance_in_root(0, file.0.parent().unwrap())
        .unwrap();
    let updated = SceneData::load(file.0.to_str().unwrap(), &world.assets).unwrap();
    assert_eq!(
        updated.objects.iter().find(|o| o.id == 41).unwrap().pos,
        [4., 0., 0.]
    );
    assert_eq!(
        updated.objects.iter().find(|o| o.id == 42).unwrap().pos,
        [8., 0., 0.]
    );
}

#[test]
fn prefab_apply_unknown_wrong_type_or_missing_target_keeps_disk_and_patch() {
    let file = FixtureFile::new();
    let mut world = World::from_scene(&SceneData::demo());
    template()
        .save_ges(file.0.to_str().unwrap(), Some(&world.assets))
        .unwrap();
    spawn(&mut world, &file.0);
    let original = std::fs::read(&file.0).unwrap();
    let good = world.prefab_instances[0].patches[0].clone();
    for patch in [
        GesPatch::Set {
            node: 41,
            prop: "future.extension".into(),
            value: 1.into(),
        },
        GesPatch::Set {
            node: 41,
            prop: "transform.pos".into(),
            value: "not a vector".into(),
        },
        GesPatch::Set {
            node: 952,
            prop: "name".into(),
            value: "missing".into(),
        },
    ] {
        world.prefab_instances[0].patches = vec![good.clone(), patch.clone()];
        assert!(world
            .apply_instance_in_root(0, file.0.parent().unwrap())
            .is_err());
        assert_eq!(world.prefab_instances[0].patches, [good.clone(), patch]);
        assert_eq!(std::fs::read(&file.0).unwrap(), original);
    }
}

#[test]
fn prefab_property_apply_only_selected_path_and_revert_without_touching_siblings() {
    let file = FixtureFile::new();
    let mut world = World::from_scene(&SceneData::demo());
    template().save_ges(file.0.to_str().unwrap(), Some(&world.assets)).unwrap();
    spawn(&mut world, &file.0);
    let sibling = GesPatch::Set { node: 42, prop: "name".into(), value: "Local child".into() };
    let unknown = GesPatch::Set { node: 41, prop: "future.path".into(), value: 17.into() };
    world.prefab_instances[0].patches.extend([sibling.clone(), unknown.clone()]);
    let structural = GesPatch::Remove { node: 42 };
    world.prefab_instances[0].patches.push(structural.clone());
    let original = std::fs::read(&file.0).unwrap();
    let mut editor = crate::editor::test_session();
    let result = world.apply_property_in_root(0, 41, "name", file.0.parent().unwrap());
    editor.finish_prefab_apply(Ok(result.unwrap()));
    let updated = SceneData::load(file.0.to_str().unwrap(), &world.assets).unwrap();
    assert_eq!(updated.objects[0].name, "Renamed");
    assert_eq!(updated.objects[1].name, "Child");
    assert_eq!(world.prefab_instances[0].patches, [sibling.clone(), unknown.clone(), structural.clone()]);
    editor.undo(&mut world);
    assert_eq!(std::fs::read(&file.0).unwrap(), original);
    assert!(editor.revert_prefab_property(&mut world, 0, 41, "future.path").is_err());
    editor.revert_prefab_property(&mut world, 0, 41, "name").unwrap();
    let id = crate::scene::derived_id(77, 41);
    assert_eq!(world.instances[world.index_of_id(id).unwrap()].name, "Fixture");
    assert_eq!(world.prefab_instances[0].patches, [sibling, unknown, structural]);
    editor.undo(&mut world);
    assert_eq!(world.instances[world.index_of_id(id).unwrap()].name, "Renamed");
    assert_eq!(world.prefab_instances[0].patches.len(), 4);
}

#[test]
fn prefab_property_variant_apply_retains_base_and_blocks_undo_after_parent_revision_change() {
    let base = FixtureFile::new();
    let leaf = FixtureFile::new();
    let root = base.0.parent().unwrap();
    let mut world = World::from_scene(&SceneData::demo());
    template().save_ges(base.0.to_str().unwrap(),Some(&world.assets)).unwrap();
    let base_ref = crate::scene::GesRef {uid:0,path:base.0.file_name().unwrap().to_str().unwrap().into()};
    let leaf_ref = crate::scene::GesRef {uid:0,path:leaf.0.file_name().unwrap().to_str().unwrap().into()};
    let selected = GesPatch::Set {node:41,prop:"name".into(),value:"instance root".into()};
    let sibling = GesPatch::Set {node:42,prop:"name".into(),value:"instance child".into()};
    let mut original=super::graph::variant_bytes(&base_ref,&[]).unwrap();
    original.extend_from_slice(b"fixture_extension: retained\n");
    std::fs::write(&leaf.0,&original).unwrap();
    let parent=std::fs::read(&base.0).unwrap();
    let resolved=super::graph::resolve_at(&world.assets,root,&leaf_ref).unwrap();
    let index=world.prefab_instances.len();
    world.spawn_prefab_from_template(77,"instance",0,leaf_ref.path.clone(),&resolved.template,&[selected.clone(),sibling.clone()],Mat4::IDENTITY);
    let inst=&mut world.prefab_instances[index];
    inst.source_bytes=Some(resolved.source_bytes);
    inst.source_dependencies=resolved.dependencies;
    let transaction=world.apply_property_in_root(index,41,"name",root).unwrap();
    let leaf_new=std::fs::read(&leaf.0).unwrap();
    let doc:serde_yaml_ng::Value=serde_yaml_ng::from_slice(&leaf_new).unwrap();
    assert_eq!(doc["prefab_variant"]["base"]["path"].as_str(),Some(base_ref.path.as_str()));
    assert_eq!(doc["fixture_extension"].as_str(),Some("retained"));
    assert_eq!(doc["prefab_variant"]["patches"].as_sequence().unwrap().len(),1);
    assert_eq!(world.prefab_instances[index].patches,[sibling.clone()]);
    assert_eq!(parent,std::fs::read(&base.0).unwrap());
    // An external edit to *another* file in the dependency chain must
    // prevent publishing either version, even if its typed result is unchanged.
    let mut changed_parent=parent.clone();
    changed_parent.extend_from_slice(b"\n# new parent source revision\n");
    std::fs::write(&base.0,changed_parent).unwrap();
    assert!(transaction.apply(&mut world,true).is_err());
    assert_eq!(leaf_new,std::fs::read(&leaf.0).unwrap());
    assert_eq!(world.prefab_instances[index].patches,[sibling.clone()]);
    std::fs::write(&base.0,&parent).unwrap();
    transaction.apply(&mut world,true).unwrap();
    assert_eq!(original,std::fs::read(&leaf.0).unwrap());
    assert_eq!(world.prefab_instances[index].patches,[selected,sibling]);
}

#[test]
fn prefab_property_noop_malformed_or_nonfinite_does_not_consume_patch() {
    let file=FixtureFile::new();
    let mut world=World::from_scene(&SceneData::demo());
    template().save_ges(file.0.to_str().unwrap(),Some(&world.assets)).unwrap();
    spawn(&mut world,&file.0);
    let original=std::fs::read(&file.0).unwrap();
    for (prop,value) in [("name",serde_yaml_ng::Value::from("Fixture")),
                         ("mesh.lod_override",serde_yaml_ng::Value::from(-1)),
                         ("transform.rot_y",serde_yaml_ng::Value::from(f64::INFINITY)),
                         ("material.texture",serde_yaml_ng::Value::from(123))] {
        let patch=GesPatch::Set{node:41,prop:prop.into(),value};
        world.prefab_instances[0].patches=vec![patch.clone()];
        assert!(world.apply_property_in_root(0,41,prop,file.0.parent().unwrap()).is_err(),"{prop}");
        assert_eq!(world.prefab_instances[0].patches,[patch]);
        assert_eq!(original,std::fs::read(&file.0).unwrap());
    }
}

#[test]
fn prefab_property_revert_position_preserves_unpatched_live_scale() {
    let file=FixtureFile::new();
    let mut world=World::from_scene(&SceneData::demo());
    template().save_ges(file.0.to_str().unwrap(),Some(&world.assets)).unwrap();
    let patch=GesPatch::Set{node:42,prop:"transform.pos".into(),value:serde_yaml_ng::to_value([10.0,20.0,30.0]).unwrap()};
    world.spawn_prefab_from_template(77,"instance",0,file.0.file_name().unwrap().to_str().unwrap().into(),&template(),&[patch],Mat4::IDENTITY);
    let id=crate::scene::derived_id(77,42);
    let i=world.index_of_id(id).unwrap();
    let old=world.instances[i].local;
    world.instances[i].local = old * Mat4::from_scale(glam::Vec3::splat(1.75));
    let before=world.instances[i].local;
    world.recompute_hierarchy();
    let mut editor=crate::editor::test_session();
    editor.revert_prefab_property(&mut world,0,42,"transform.pos").unwrap();
    let after=world.instances[i].local;
    assert!((before.x_axis.length()-after.x_axis.length()).abs()<1e-4);
    assert!(after.w_axis.truncate().abs_diff_eq(template().objects[1].pos.into(),1e-4));
    editor.undo(&mut world);
    assert_eq!(world.instances[i].local,before);
}

#[test]
fn prefab_property_tags_editor_edit_round_trip_and_revert() {
    let file = FixtureFile::new();
    let mut source = template();
    source.objects[0].tags = vec!["source_tag".into()];
    let mut world = World::from_scene(&SceneData::empty());
    source.save_ges(file.0.to_str().unwrap(), Some(&world.assets)).unwrap();
    let sibling=GesPatch::Set{node:41,prop:"name".into(),value:"local name".into()};
    world.spawn_prefab_from_template(77,"instance",0,file.0.file_name().unwrap().to_str().unwrap().into(),&source,&[sibling.clone()],Mat4::IDENTITY);
    let id=crate::scene::derived_id(77,41);
    let slot=EntitySlot::Object(world.index_of_id(id).unwrap());
    let before=world.get_entity(slot).unwrap();
    *world.tags_of_mut(id).unwrap()=vec!["local_tag".into()];
    let after=world.get_entity(slot).unwrap();
    let mut editor=crate::editor::test_session();
    editor.push_entity_edit(&mut world,slot,before,after);
    let current=serde_yaml_ng::to_value(vec!["local_tag"]).unwrap();
    let tag_patch=GesPatch::Set{node:41,prop:"tags".into(),value:current.clone()};
    assert!(world.prefab_instances[0].patches.contains(&tag_patch));
    let mut reopened=source.clone();
    reopened.apply_spawn_patches(&world.prefab_instances[0].patches,&world.assets).unwrap();
    assert_eq!(reopened.objects[0].tags,vec!["local_tag"]);
    let mut malformed=source.clone();
    assert!(malformed.set_entity_value_checked(41,"tags",&serde_yaml_ng::to_value(vec![3]).unwrap(),&world.assets).is_none());
    assert_eq!(malformed.objects[0].tags,vec!["source_tag"]);
    let before_version=world.tag_version;
    editor.revert_prefab_property(&mut world,0,41,"tags").unwrap();
    assert_eq!(world.tags_of(id).unwrap(),["source_tag"]);
    assert!(world.tag_version>before_version);
    assert!(world.prefab_instances[0].patches.contains(&sibling));
    assert!(!world.prefab_instances[0].patches.contains(&tag_patch));
    editor.undo(&mut world);
    assert_eq!(world.tags_of(id).unwrap(),["local_tag"]);
    assert!(world.prefab_instances[0].patches.contains(&tag_patch));
}
