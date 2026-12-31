use super::*;
use std::path::PathBuf;

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "graphon-create-prefab-{}-{}",
            std::process::id(),
            new_scene_id()
        ));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn prefab_create_forest_uids_transform_and_no_overwrite() {
    let source = SceneData::demo();
    let mut a = source.objects[0].clone();
    a.id = 31;
    a.parent = None;
    a.pos = [3., 1., 0.];
    a.mesh = "cube".into();
    let mut b = a.clone();
    b.id = 32;
    b.parent = Some(31);
    b.pos = [1., 0., 0.];
    let mut c = a.clone();
    c.id = 33;
    c.pos = [9., 1., 0.];
    b.script_params
        .insert("target".into(), crate::behavior_graph::BgValue::Entity(33));
    b.script_params.insert(
        "external".into(),
        crate::behavior_graph::BgValue::Entity(777),
    );
    let mut light = source.lights[0].clone();
    light.id = 34;
    light.parent = Some(32);
    let sc = crate::scene::content_scene(
        "room".into(),
        vec![a, b, c],
        vec![light],
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
    );
    let mut world = World::from_scene(&sc);
    let temp = Sandbox::new();
    let rel = world
        .create_hierarchy_prefab_in(&[31, 32, 33], "Test", &temp.0)
        .unwrap();
    let disk = temp.0.join(&rel);
    let original = std::fs::read(&disk).unwrap();
    let uid = crate::asset_ids::read_meta(&disk).unwrap().uid;
    assert_ne!(uid, 0);
    assert_eq!(world.assets.uid_of(&rel), Some(uid));
    assert!(world
        .create_hierarchy_prefab_in(&[31], "Test", &temp.0)
        .is_err());
    assert_eq!(original, std::fs::read(&disk).unwrap());
    assert_eq!(uid, crate::asset_ids::read_meta(&disk).unwrap().uid);
    let t =
        SceneData::from_ges_str(std::str::from_utf8(&original).unwrap(), &world.assets).unwrap();
    assert_eq!(t.objects.len(), 3);
    assert_eq!(t.groups.len(), 1);
    assert_eq!(t.lights[0].parent, Some(32));
    let m = Mat4::from_translation(vec3(3., 1., 0.));
    world
        .try_spawn_prefab_from_template(400, "copy", uid, rel, &t, &[], m)
        .unwrap();
    world.recompute_hierarchy();
    for id in [31, 32, 33, 34] {
        assert!(world.world_transform_of(id).unwrap().abs_diff_eq(
            world
                .world_transform_of(crate::scene::derived_id(400, id))
                .unwrap(),
            1e-4
        ));
    }
    let b = &world.instances[world
        .index_of_id(crate::scene::derived_id(400, 32))
        .unwrap()];
    assert_eq!(
        b.script_params["target"],
        crate::behavior_graph::BgValue::Entity(crate::scene::derived_id(400, 33))
    );
    assert_eq!(
        b.script_params["external"],
        crate::behavior_graph::BgValue::Entity(777)
    );
}

#[test]
fn prefab_create_rejects_stray_sidecar_and_invalid_selection() {
    let mut world = World::from_scene(&SceneData::demo());
    let id = world.instances[0].id;
    let temp = Sandbox::new();
    let dir = temp.0.join("prefabs");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("Box.gesp.meta"), "sentinel").unwrap();
    assert!(world
        .create_hierarchy_prefab_in(&[id], "Box", &temp.0)
        .is_err());
    assert!(world
        .create_hierarchy_prefab_in(&[id], "../escape", &temp.0)
        .is_err());
    assert!(world
        .create_hierarchy_prefab_in(&[], "Empty", &temp.0)
        .is_err());
    assert!(world
        .create_hierarchy_prefab_in(&[0], "Bad", &temp.0)
        .is_err());
    assert!(!dir.join("Box.gesp").exists());
    assert_eq!(
        std::fs::read_to_string(dir.join("Box.gesp.meta")).unwrap(),
        "sentinel"
    );
}

#[test]
fn prefab_create_variant_keeps_uid_link_and_inherits_later_base_edit() {
    let mut scene = SceneData::empty();
    let mut object = SceneData::demo().objects.remove(0);
    object.id = 55;
    object.parent = None;
    object.mesh = "cube".into();
    let id = object.id;
    scene.objects = vec![object];
    let mut world = World::from_scene(&scene);
    let temp = Sandbox::new();
    let base = world
        .create_hierarchy_prefab_at(&[id], "Room", &temp.0, "architecture/rooms")
        .unwrap();
    let base_uid = world.assets.uid_of(&base).unwrap();
    let variant = world
        .create_prefab_variant_in(&base, "Room Variant", &temp.0)
        .unwrap();
    assert_eq!(variant, "architecture/rooms/Room Variant.gesp");
    let uid = world.assets.uid_of(&variant).unwrap();
    assert_ne!(base_uid, uid);
    let bytes = std::fs::read(temp.0.join(&variant)).unwrap();
    let wire: crate::scene::GesDocument = serde_yaml_ng::from_slice(&bytes).unwrap();
    assert!(
        wire.nodes.is_empty(),
        "a variant may not bake the base nodes"
    );
    let link = super::graph::variant_base(&bytes).unwrap().unwrap();
    assert_eq!((link.uid, link.path.as_str()), (base_uid, base.as_str()));

    let path = temp.0.join(&base);
    let mut source: crate::scene::GesDocument =
        serde_yaml_ng::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    source.nodes[0].name = "Edited original".into();
    std::fs::write(&path, serde_yaml_ng::to_string(&source).unwrap()).unwrap();
    let result = super::graph::resolve_at(
        &world.assets,
        &temp.0,
        &GesRef {
            uid,
            path: variant.clone(),
        },
    )
    .unwrap();
    assert_eq!(result.template.objects[0].name, "Edited original");
    assert_eq!(result.template.objects[0].id, id);
    assert!(world
        .create_prefab_variant_in(&base, "Room Variant", &temp.0)
        .is_err());
    assert_eq!(std::fs::read(temp.0.join(&variant)).unwrap(), bytes);
}

#[test]
fn prefab_create_disallows_unsupported_descendants_and_unsafe_directories() {
    let source = SceneData::demo();
    let mut scene = SceneData::empty();
    let mut mesh = source.objects[0].clone();
    mesh.id = 91;
    mesh.parent = None;
    scene.objects.push(mesh);
    let mut world = World::from_scene(&scene);
    let temp = Sandbox::new();
    for dir in [
        "../escape",
        "ok//bad",
        "C:/other",
        "CON",
        ".graphon",
        "foo/../safe",
        "foo/.runtimes",
        "foo/NUL",
    ] {
        assert!(
            world
                .create_hierarchy_prefab_at(&[91], "Bad", &temp.0, dir)
                .is_err(),
            "{dir}"
        );
    }
    world.post_volumes.push(crate::world::PostVolumeNode {
        id: 92,
        parent: Some(91),
        ..Default::default()
    });
    assert!(world
        .create_hierarchy_prefab_in(&[91], "Lost child", &temp.0)
        .is_err());
    assert_eq!(world.post_volumes.last().unwrap().id, 92);
    assert!(!temp.0.join("prefabs/Lost child.gesp").exists());
    assert_eq!(std::fs::read_dir(&temp.0).unwrap().count(), 0);
}
