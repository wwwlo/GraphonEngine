use super::*;
use crate::deformable_assets::{DeformableAttachment, SceneDeformableComponents};
use crate::scene::{derived_id, GameplayValue, SceneSurface};

fn fixture() -> (World, usize, u64) {
    let source = SceneData::demo();
    let mut node = source.objects[0].clone();
    node.id = 41;
    node.parent = None;
    node.tags = vec!["template-tag".into()];
    node.layer = 6;
    node.lod_override = Some(2);
    node.refl_probes = "simple".into();
    node.refl_probe_anchor = Some(800);
    node.mesh = "cube".into();
    node.material.shader = Some("absent-for-prefab-revert-test.gsg".into());
    let mut surface = SceneSurface {
        index: 0,
        name: "face".into(),
        material: node.material.clone(),
        params: [("wet".into(), 0.4)].into(),
    };
    surface.material.roughness = 0.37;
    node.surfaces = vec![surface];
    let mut lamp = source.lights[0].clone();
    lamp.id = 42;
    node.gameplay.insert(
        "wiring".into(),
        [("target".into(), GameplayValue::Entity(lamp.id))].into(),
    );
    let mut template = crate::scene::content_scene(
        "template".into(),
        vec![node],
        vec![lamp],
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
    );
    let mut def = SceneDeformableComponents::default();
    def.attachments.push(DeformableAttachment {
        vertex: 1,
        target_entity: 42,
        local_offset: [0.; 3],
        stiffness: 0.7,
    });
    template.deformables.insert(41, def);
    let mut world = World::from_scene(&SceneData::empty());
    let instance_id = 777;
    world.spawn_prefab_from_template(
        instance_id,
        "copy",
        0,
        "prefabs/nonfile.gesp".into(),
        &template,
        &[GesPatch::Add {
            node: 41,
            child: serde_yaml_ng::from_str("id: 43\nname: local-child\nkind: group\n").unwrap(),
        }],
        Mat4::IDENTITY,
    );
    let sid = derived_id(instance_id, 41);
    let idx = world.index_of_id(sid).unwrap();
    (world, idx, sid)
}

#[test]
fn prefab_p0_revert_restores_authored_mesh_and_keeps_runtime_morph_pose() {
    let (mut world, idx, _) = fixture();
    let mut session = crate::editor::test_session();
    let obj = &mut world.instances[idx];
    obj.tags.clear();
    obj.layer = 1;
    obj.instance.surface_mats.clear();
    obj.instance.surface_params.clear();
    obj.instance.morph_weights = vec![0.4, 0.8]; // runtime animation; not an authored override
    session.revert_entity(&mut world, EntitySlot::Object(idx));
    let obj = &world.instances[idx];
    assert_eq!(obj.tags, ["template-tag"]);
    assert_eq!(obj.layer, 6);
    assert_eq!(obj.instance.material.shader, MISSING_SHADER_UID);
    assert_eq!(obj.instance.lod_override, Some(2));
    assert_eq!(obj.instance.reflection_probes, ReflectionProbeUsage::Simple);
    assert_eq!(obj.instance.reflection_probe_anchor, 800);
    assert_eq!(
        obj.instance.surface_mats[&0].material.shader,
        MISSING_SHADER_UID
    );
    assert_eq!(obj.instance.surface_mats[&0].material.roughness, 0.37);
    assert_eq!(obj.instance.surface_params[&0]["wet"], 0.4);
    assert_eq!(obj.instance.morph_weights, [0.4, 0.8]);
    assert_eq!(
        obj.gameplay["wiring"]["target"],
        GameplayValue::Entity(derived_id(777, 42))
    );
    session.undo(&mut world);
    assert_eq!(world.instances[idx].layer, 1);
    session.redo(&mut world);
    assert_eq!(world.instances[idx].layer, 6);
}

#[test]
fn prefab_p0_revert_restores_and_undoes_deformable_attachment_in_same_instance() {
    let (mut world, idx, sid) = fixture();
    let mut session = crate::editor::test_session();
    let original = world.deformable_scene.remove(&sid).unwrap();
    assert_eq!(original.attachments[0].target_entity, derived_id(777, 42));
    session.revert_entity(&mut world, EntitySlot::Object(idx));
    assert_eq!(world.deformable_scene.get(&sid), Some(&original));
    session.undo(&mut world);
    assert!(!world.deformable_scene.contains_key(&sid));
    session.redo(&mut world);
    assert_eq!(world.deformable_scene.get(&sid), Some(&original));
}
#[test]
fn prefab_p0_revert_node_keeps_structural_child_override() {
    let (mut world, idx, _) = fixture();
    let mut session = crate::editor::test_session();
    let before = world.prefab_instances[0].patches.clone();
    assert!(matches!(before.as_slice(), [GesPatch::Add { .. }]));
    session.revert_entity(&mut world, EntitySlot::Object(idx));
    assert_eq!(world.prefab_instances[0].patches, before);
    assert!(world.groups.iter().any(|g| g.id == derived_id(777, 43)));
}

#[test]
fn prefab_p0_revert_keeps_child_light_and_rotated_decal_in_authored_space() {
    let mut template = SceneData::empty();
    let mut root = SceneData::demo().objects[0].clone();
    root.id = 41;
    root.parent = None;
    root.pos = [3., 1., 0.];
    template.objects.push(root);
    let lamp = crate::scene::SceneLight {
        id: 42,
        parent: Some(41),
        pos: [1., 2., 3.],
        ..Default::default()
    };
    let decal = crate::scene::SceneDecal {
        id: 43,
        tags: vec![],
        parent: Some(41),
        center: [2., 1., 0.],
        diameter: 3.,
        rot: [0.3, 1., 0.4],
        color: [1.; 3],
        alpha: 0.8,
        roughness: 0.4,
        material: None,
    };
    let expected = trs(decal.center.into(), decal.rot.into(), vec3(3., 0.08, 3.));
    template.lights.push(lamp);
    template.decals.push(decal);
    let mut world = World::from_scene(&SceneData::empty());
    let place = Mat4::from_rotation_y(0.7);
    world.spawn_prefab_from_template(
        777,
        "copy",
        0,
        "prefabs/fixture.gesp".into(),
        &template,
        &[],
        place,
    );
    let li = world
        .lights
        .iter()
        .position(|v| v.id == derived_id(777, 42))
        .unwrap();
    let di = world
        .decals
        .iter()
        .position(|v| v.id == derived_id(777, 43))
        .unwrap();
    let parent = Some(derived_id(777, 41));
    assert_eq!(world.lights[li].parent, parent);
    assert_eq!(world.decals[di].parent, parent);
    assert!(world.decals[di].local.abs_diff_eq(expected, 1e-5));
    world.lights[li].parent = None;
    world.decals[di].local = Mat4::IDENTITY;
    let mut session = crate::editor::test_session();
    session.revert_entity(&mut world, EntitySlot::Light(li));
    session.revert_entity(&mut world, EntitySlot::Decal(di));
    assert_eq!(world.lights[li].parent, parent);
    assert_eq!(world.lights[li].local.w_axis.truncate(), vec3(1., 2., 3.));
    assert_eq!(world.decals[di].parent, parent);
    assert!(world.decals[di].local.abs_diff_eq(expected, 1e-5));
}
