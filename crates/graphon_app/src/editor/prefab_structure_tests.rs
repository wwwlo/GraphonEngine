use super::*;
use crate::{
    asset_ids::AssetRegistry,
    scene::{derived_id, GesKind, GesNode, GesPatch, GesRef, SceneData},
};

fn house() -> SceneData {
    SceneData::from_ges_str(
        include_str!("../../../../assets/prefabs/house.gesp"),
        &AssetRegistry::empty(),
    )
    .unwrap()
}

fn group(id: u64) -> GesNode {
    GesNode::bare(id, "group", GesKind::Group, Default::default())
}

fn add(child: GesNode) -> GesPatch {
    GesPatch::Add { node: 101, child }
}

fn spawn(world: &mut World, instance: u64) {
    world.spawn_prefab_from_template(
        instance,
        "house",
        0,
        "prefabs/house.gesp".into(),
        &house(),
        &[add(group(104))],
        Mat4::IDENTITY,
    );
}

#[test]
fn prefab_structural_single_leaf_or_group_deletes_owner_and_undo_restores_link() {
    for template_node in [103, 104] {
        let mut world = World::from_scene(&SceneData::empty());
        let mut session = test_session();
        spawn(&mut world, 70);
        let id = derived_id(70, template_node);
        let mesh_id = derived_id(70, 101);
        world.deformable_scene.insert(mesh_id, Default::default());
        session.set_anchor_by_id(&world, id);
        session.delete_selected(&mut world);
        assert!(
            SceneData::from_world(&world).instances.is_empty(),
            "deleted {template_node}"
        );
        assert!(!world.entity_exists(derived_id(70, 101)));
        assert!(!world.deformable_scene.contains_key(&mesh_id));
        assert!(session.anchor_slot(&world).is_none());
        session.undo(&mut world);
        assert!(world.deformable_scene.contains_key(&mesh_id));
        assert_eq!(world.link_of(id).unwrap().instance_id, 70);
        assert_eq!(SceneData::from_world(&world).instances[0].patches.len(), 1);
        session.redo(&mut world);
        assert!(SceneData::from_world(&world).instances.is_empty());
    }
}

#[test]
fn prefab_structural_multi_delete_deduplicates_owners_and_respects_locked_siblings() {
    let mut scene = house();
    scene.lights.clear();
    let mut world = World::from_scene(&scene);
    let mut session = test_session();
    for instance in [70, 71, 72] {
        spawn(&mut world, instance);
    }
    session.set_anchor_by_id(&world, derived_id(70, 103));
    session.extra_selected = vec![
        derived_id(70, 104),
        derived_id(71, 102),
        derived_id(72, 103),
        102,
    ];
    session.locked.insert(derived_id(72, 101));
    session.delete_selected(&mut world);
    let saved = SceneData::from_world(&world);
    assert_eq!(
        saved
            .instances
            .iter()
            .map(|instance| instance.id)
            .collect::<Vec<_>>(),
        vec![72]
    );
    assert!(world.entity_exists(derived_id(72, 103)));
    assert!(!world.entity_exists(102));
    session.undo(&mut world);
    assert_eq!(SceneData::from_world(&world).instances.len(), 3);
    for instance in [70, 71, 72] {
        assert_eq!(
            world
                .link_of(derived_id(instance, 103))
                .unwrap()
                .instance_id,
            instance
        );
    }
    assert!(world.entity_exists(102));
    session.redo(&mut world);
    assert_eq!(SceneData::from_world(&world).instances.len(), 1);
    assert!(!world.entity_exists(102));
}

#[test]
fn prefab_structural_add_rejects_bad_subtree_atomically_and_preserves_valid_siblings() {
    for bad in [0, 101, 102, 103, 104, 120] {
        let mut scene = house();
        let mut candidate = group(120);
        candidate.children = vec![group(121), group(bad)];
        let warnings = scene.warnings.len();
        scene.apply_patches(
            &[add(group(104)), add(candidate), add(group(130))],
            &AssetRegistry::empty(),
        );
        assert_eq!(
            scene.groups.iter().map(|g| g.id).collect::<Vec<_>>(),
            vec![104, 130],
            "bad={bad}"
        );
        assert!(scene.warnings.len() > warnings);
    }
}

#[test]
fn prefab_structural_spawn_rejects_derived_collision_without_partial_mutation() {
    // Absolute fixture path is read-only. The ordinary light deliberately owns
    // the ID a new group would derive in the same scene.
    let mut scene = house();
    scene.lights[0].id = derived_id(70, 104);
    let mut world = World::from_scene(&scene);
    let n = world.total_entities();
    let source = GesRef {
        uid: 0,
        path: std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/prefabs/house.gesp")
            .to_string_lossy()
            .into_owned(),
    };
    let result = world.spawn_prefab_ref(70, &source, "house", Mat4::IDENTITY, &[add(group(104))]);
    let error = result.expect_err("collision must not overwrite live light or prefab links");
    assert!(error.contains(&derived_id(70, 104).to_string()), "{error}");
    assert_eq!(world.total_entities(), n);
    assert!(world.prefab_instances.is_empty());
    assert!(world.link_of(derived_id(70, 104)).is_none());
}

#[test]
fn prefab_structural_checked_spawn_rejects_missing_parent_leaf_parent_and_unsupported_children() {
    let source = house();
    let mut invalid = vec![
        GesPatch::Add {
            node: 404,
            child: group(104),
        },
        GesPatch::Add {
            node: 103,
            child: group(104),
        },
    ];
    let mut nested = group(106);
    nested.children.push(GesNode::bare(
        107,
        "Camera",
        GesKind::Camera,
        Default::default(),
    ));
    invalid.push(add(nested));
    let mut leaf = GesNode::bare(108, "Light", GesKind::Light, Default::default());
    leaf.children.push(group(109));
    invalid.push(add(leaf));
    for patch in invalid {
        let mut world = World::from_scene(&SceneData::empty());
        let res = world.try_spawn_prefab_from_template(
            80,
            "test",
            0,
            "test.gesp".into(),
            &source,
            &[add(group(105)), patch],
            Mat4::IDENTITY,
        );
        assert!(res.is_err());
        assert_eq!(world.total_entities(), 0);
        assert!(world.prefab_instances.is_empty());
    }
}

#[test]
fn prefab_structural_source_ids_are_checked_before_scene_remapping() {
    let template = house();
    for invalid_id in [0, 101] {
        let mut document = template.to_ges(None);
        document.nodes[0].children[0].id = invalid_id;
        assert!(SceneData::validate_prefab_document_ids(&document).is_err());
    }
    assert!(SceneData::validate_prefab_document_ids(&template.to_ges(None)).is_ok());
}

#[test]
fn prefab_structural_mesh_referenced_only_by_set_patch_is_loaded_before_materialization() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/Grass/Grass_export.gem")
        .canonicalize()
        .unwrap();
    let path = path.to_string_lossy().to_string();
    let key = format!("file:{path}");
    let mut world = World::from_scene(&SceneData::empty());
    assert!(world.meshes.id_of(&key).is_none());
    let patch = GesPatch::Set {
        node: 102,
        prop: "mesh.source".into(),
        value: path.into(),
    };
    world
        .try_spawn_prefab_from_template(
            80,
            "test",
            0,
            "test.gesp".into(),
            &house(),
            &[patch],
            Mat4::IDENTITY,
        )
        .unwrap();
    let runtime_mesh = world
        .meshes
        .id_of(&key)
        .expect("patched mesh should be loaded");
    assert_eq!(
        world
            .instances
            .iter()
            .find(|obj| obj.id == derived_id(80, 102))
            .unwrap()
            .instance
            .mesh,
        runtime_mesh
    );
}

#[test]
fn prefab_structural_base_document_rejects_children_under_unsupported_nodes() {
    for parent in [GesKind::Camera, GesKind::ReflectionProbe, GesKind::Light] {
        for child in [
            GesKind::Group,
            GesKind::Mesh,
            GesKind::Audio,
            GesKind::Particles,
        ] {
            let mut document = house().to_ges(None);
            let mut non_container =
                GesNode::bare(104, "unsupported parent", parent, Default::default());
            non_container
                .children
                .push(GesNode::bare(105, "child", child, Default::default()));
            document.nodes.push(non_container);
            let result = SceneData::validate_prefab_document_ids(&document);
            assert!(result.is_err(), "{parent:?} -> {child:?}");
        }
    }
}

#[test]
fn prefab_structural_materialized_parents_must_exist_and_be_containers() {
    for parent in [999, 103] {
        let mut template = house();
        // 103 is the template light; 999 is missing. Both would otherwise
        // materialize as a detached mesh or fail when indexing a group parent.
        template.objects[1].parent = Some(parent);
        let mut world = World::from_scene(&SceneData::empty());
        let pool = world.meshes.clone();
        let result = world.try_spawn_prefab_from_template(
            80,
            "test",
            0,
            "test.gesp".into(),
            &template,
            &[add(group(104))],
            Mat4::IDENTITY,
        );
        assert!(result.unwrap_err().contains(&parent.to_string()));
        assert_eq!(world.total_entities(), 0);
        assert!(world.prefab_instances.is_empty());
        assert!(std::sync::Arc::ptr_eq(&pool, &world.meshes));
    }
}
