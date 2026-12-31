use super::{AssetRegistry, SceneData, World};
use crate::scene::{derived_id, GesPatch, GesRef, GesTransform, SceneInstance};
use std::path::{Path, PathBuf};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "graphon-prefab-recovery-{}-{}",
            std::process::id(),
            crate::scene::new_scene_id()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Only test-created files under this freshly created directory.
        for name in ["source.gesp", "a.ges", "b.ges"] {
            let _ = std::fs::remove_file(self.file(name));
        }
        let _ = std::fs::remove_dir(&self.0);
    }
}

fn scene_with_instance(source: &Path) -> SceneData {
    let mut scene = SceneData::empty();
    scene.instances.push(SceneInstance {
        id: 7001,
        name: "Recover prefab".into(),
        transform: GesTransform {
            pos: [2.5, 1.0, -0.75],
            rot_x: 0.1,
            rot_y: -0.3,
            rot_z: 0.25,
            scale: [1.0, 0.5, 2.0],
        },
        source: GesRef {
            uid: 0x1000ff1,
            path: source.to_str().unwrap().to_string(),
        },
        patches: vec![GesPatch::Set {
            node: 101,
            prop: "material.roughness".into(),
            value: serde_yaml_ng::to_value(0.375).unwrap(),
        }],
    });
    scene
}

fn write_template(path: &Path) {
    let mut template = SceneData::empty();
    let mut root = SceneData::demo().objects.remove(0);
    root.id = 101;
    root.name = "Box".into();
    root.mesh = "cube".into();
    root.parent = None;
    template.objects.push(root);
    template.save_ges(path.to_str().unwrap(), None).unwrap();
}

#[test]
fn prefab_missing_or_unreadable_source_survives_editor_save_and_recovers() {
    for corrupt in [false, true] {
        let temp = Fixture::new();
        let file = temp.file("a.ges");
        let source = temp.file("source.gesp");
        if corrupt {
            std::fs::write(&source, "broken: [").unwrap();
        }
        let scene = scene_with_instance(&source);
        scene.save_ges(file.to_str().unwrap(), None).unwrap();
        let mut world = World::from_scene(&SceneData::empty());
        let mut session = crate::editor::test_session();
        session.load_scene_from(&mut world, file.to_str().unwrap());
        assert!(world.prefab_instances.is_empty());
        session.save_scene(&world);
        let back = SceneData::load(file.to_str().unwrap(), &AssetRegistry::empty()).unwrap();
        assert_eq!(
            back.instances, scene.instances,
            "Ctrl+S must retain the complete source record"
        );
        assert!(session
            .load_warnings
            .iter()
            .any(|w| w.contains("source.gesp") && w.contains("Recover prefab")));
        write_template(&source);
        session.load_scene_from(&mut world, file.to_str().unwrap());
        assert_eq!(world.prefab_instances.len(), 1);
        let child = world.index_of_id(derived_id(7001, 101)).unwrap();
        assert_eq!(world.instances[child].instance.material.roughness, 0.375);
        assert_eq!(
            world.prefab_instances[0].patches,
            scene.instances[0].patches
        );
        assert_eq!(SceneData::from_world(&world).instances.len(), 1);
    }
}

#[test]
fn prefab_missing_sources_stay_owned_by_their_additive_scene() {
    let temp = Fixture::new();
    let a = temp.file("a.ges");
    let b = temp.file("b.ges");
    let source = temp.file("source.gesp");
    let scene = scene_with_instance(&source);
    scene.save_ges(a.to_str().unwrap(), None).unwrap();
    scene.save_ges(b.to_str().unwrap(), None).unwrap();
    let mut world = World::from_scene(&SceneData::empty());
    let mut session = crate::editor::test_session();
    session.load_scene_from(&mut world, a.to_str().unwrap());
    session.load_scene_additive(&mut world, b.to_str().unwrap());
    let added = session.scenes[1].handle;
    assert!(session.save_scene_by_handle(&mut world, added));
    session.save_scene(&world);
    let primary = SceneData::load(a.to_str().unwrap(), &AssetRegistry::empty()).unwrap();
    let additional = SceneData::load(b.to_str().unwrap(), &AssetRegistry::empty()).unwrap();
    assert_eq!(primary.instances, scene.instances);
    assert_eq!(additional.instances.len(), 1);
    assert_ne!(primary.instances[0].id, additional.instances[0].id);
    assert_eq!(
        primary.instances[0].patches,
        additional.instances[0].patches
    );
    session.close_scene(&mut world, added);
    assert_eq!(SceneData::from_world(&world).instances, primary.instances);
}

#[test]
fn prefab_additive_cross_scene_derived_id_collision_is_atomic() {
    let temp = Fixture::new();
    let a = temp.file("a.ges");
    let b = temp.file("b.ges");
    let source = temp.file("source.gesp");
    write_template(&source);
    let collision = derived_id(7001, 101);
    let mut scene = SceneData::empty();
    let mut existing = SceneData::demo().objects.remove(0);
    existing.id = collision;
    existing.name = "Primary unaffected".into();
    existing.mesh = "cube".into();
    existing.parent = None;
    scene.objects.push(existing);
    scene.save_ges(a.to_str().unwrap(), None).unwrap();
    scene_with_instance(&source)
        .save_ges(b.to_str().unwrap(), None)
        .unwrap();

    let mut world = World::from_scene(&SceneData::empty());
    let mut session = crate::editor::test_session();
    session.load_scene_from(&mut world, a.to_str().unwrap());
    let primary = session.scenes[0].handle;
    let before = SceneData::from_world(&world).to_ges_string(None).unwrap();
    session.load_scene_additive(&mut world, b.to_str().unwrap());
    assert_eq!(session.scenes.len(), 1);
    assert_eq!(session.active_scene, primary);
    assert!(session
        .load_error
        .as_deref()
        .is_some_and(|s| s.contains(&collision.to_string())));
    assert_eq!(
        SceneData::from_world(&world).to_ges_string(None).unwrap(),
        before
    );
    assert!(world.prefab_instances.is_empty());
    assert!(world.link_of(collision).is_none());
}

#[test]
fn prefab_load_reserves_later_authored_holder_before_spawning_earlier_children() {
    let temp = Fixture::new();
    let source = temp.file("source.gesp");
    write_template(&source);
    let mut scene = scene_with_instance(&source);
    let first = scene.instances[0].clone();
    let reserved_id = derived_id(first.id, 101);
    let mut later = first.clone();
    later.id = reserved_id;
    later.name = "Later holder".into();
    scene.instances.push(later);
    let world = World::from_scene(&scene);
    assert_eq!(
        world.unresolved_prefab_ids().collect::<Vec<_>>(),
        vec![first.id]
    );
    assert!(world
        .unresolved_prefab_warnings()
        .any(|w| w.contains(&reserved_id.to_string())));
    assert!(world.index_of_id(reserved_id).is_none());
    assert_eq!(world.prefab_instances.len(), 1);
    assert_eq!(world.prefab_instances[0].instance_id, reserved_id);
    assert_eq!(
        world
            .link_of(derived_id(reserved_id, 101))
            .unwrap()
            .instance_id,
        reserved_id
    );
    let saved = SceneData::from_world(&world);
    assert_eq!(saved.instances.len(), 2);
    assert!(saved.instances.contains(&first));
}

#[test]
fn prefab_missing_and_live_records_restore_after_play_scene_replacement() {
    let temp = Fixture::new();
    let source = temp.file("source.gesp");
    write_template(&source);
    let mut scene = scene_with_instance(&source);
    let mut missing = scene.instances[0].clone();
    missing.id = 7002;
    missing.source.path = temp.file("not-found.gesp").to_str().unwrap().into();
    scene.instances.push(missing.clone());
    let snapshot = World::from_scene(&scene).snapshot();
    let mut other_scene = World::from_scene(&SceneData::empty());
    other_scene.restore(snapshot);
    let authored = SceneData::from_world(&other_scene);
    assert_eq!(authored.instances.len(), 2);
    assert!(authored.instances.contains(&missing));
    assert_eq!(other_scene.prefab_instances.len(), 1);
    assert_eq!(
        other_scene
            .link_of(derived_id(7001, 101))
            .unwrap()
            .instance_id,
        7001
    );
    assert!(
        authored.objects.is_empty(),
        "linked child is not saved twice"
    );
}
