//! Extract scene mirrors after hierarchy composition. The legacy, editor-wide plane is separate.
use super::{GroupNode, World};
use glam::{Mat3, Vec3};
use graphon_render::snapshot::{PlanarSnapshot, ReflectionPlaneSnapshot};

impl GroupNode {
    fn reflection_plane_snapshot(&self) -> Option<ReflectionPlaneSnapshot> {
        let settings = self.reflection_plane.as_ref()?;
        let mut capture = PlanarSnapshot {
            enabled: false,
            normal: Vec3::Y,
            offset: 0.0,
            scale: if settings.scale.is_finite() {
                settings.scale.clamp(0.25, 1.0)
            } else {
                0.5
            },
            shadows: settings.shadows,
            bounds: None,
        };

        // Plane normals transform as covectors, including for a sheared parent hierarchy.
        // Leave a disabled record on invalid transforms so an explicit binding cannot use legacy.
        let linear = Mat3::from_mat4(self.transform);
        let det = linear.determinant();
        if self.id != 0 && self.transform.is_finite() && det.is_finite() && det != 0.0 {
            let inverse = linear.inverse();
            let origin = self.transform.w_axis.truncate();
            if settings.bounded {
                // Invert the composed affine transform, not just its rotation or TRS
                // decomposition: rotated children under nonuniform parents may shear.
                let mut world_to_local = glam::Mat4::from_mat3(inverse);
                world_to_local.w_axis = (-(inverse * origin)).extend(1.0);
                if self.transform.row(3) == glam::Vec4::W && world_to_local.is_finite() {
                    capture.bounds = Some(world_to_local);
                }
            }
            if let Some(normal) = (inverse.transpose() * Vec3::Y).try_normalize() {
                let offset = normal.dot(origin);
                if offset.is_finite() {
                    capture.normal = normal;
                    capture.offset = offset;
                    capture.enabled = settings.enabled && (!settings.bounded || capture.bounds.is_some());
                }
            }
        }
        Some(ReflectionPlaneSnapshot {
            id: self.id,
            capture,
        })
    }
}

impl World {
    /// Resolve within the draw owner's scene, including during additive editing and streaming.
    /// No binding uses the legacy capture. A reference into a different loaded scene is invalid,
    /// even if the numeric ID names a valid plane there; Some(0) is an explicit invalid target.
    pub(crate) fn planar_binding_for(&self, owner: u64, material_uid: u64) -> Option<u64> {
        if material_uid == 0 {
            return None;
        }
        let scope = self.inactive_planar_bindings.get(&owner);
        let bindings = scope.map_or(&self.planar_material_bindings, |m| m.as_ref());
        let target = *bindings.get(&material_uid)?;
        let same_scene = match (scope, self.inactive_planar_bindings.get(&target)) {
            (None, None) => true,
            (Some(owner), Some(plane)) => std::sync::Arc::ptr_eq(owner, plane),
            _ => false,
        };
        Some(if same_scene { target } else { 0 })
    }

    /// The immutable table is shared among all members of one inactive scene. An empty table
    /// matters too: unbound materials must not inherit another scene's active bindings.
    pub(crate) fn store_inactive_planar_bindings<'a>(
        &mut self,
        entities: impl IntoIterator<Item = &'a u64>,
        bindings: &std::collections::BTreeMap<u64, u64>,
    ) {
        let shared = std::sync::Arc::new(bindings.clone());
        self.inactive_planar_bindings
            .extend(entities.into_iter().map(|&id| (id, shared.clone())));
    }

    pub(super) fn reflection_plane_snapshots(&self) -> Vec<ReflectionPlaneSnapshot> {
        let mut planes: Vec<_> = self
            .groups
            .iter()
            .filter_map(GroupNode::reflection_plane_snapshot)
            .collect();
        if self.isolated.is_some() || !self.editor_hidden.is_empty() {
            for plane in &mut planes {
                plane.capture.enabled &= self.visible_in_editor(plane.id);
            }
        }
        planes.sort_unstable_by_key(|plane| plane.id);
        planes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_ids::AssetRegistry;
    use crate::scene::{GesPatch, SceneData, SceneGroup, SceneReflectionPlane};
    use glam::{Mat4, Quat};

    fn group(id: u64, parent: Option<u64>, plane: bool) -> SceneGroup {
        SceneGroup {
            id,
            name: format!("node-{id}"),
            parent,
            scale: [1.0; 3],
            reflection_plane: plane.then(SceneReflectionPlane::default),
            ..Default::default()
        }
    }

    #[test]
    fn reflection_plane_serialization_preserves_finite_mode_and_legacy_absence() {
        let finite: SceneReflectionPlane = serde_yaml_ng::from_str("bounded: true").unwrap();
        let finite_yaml = serde_yaml_ng::to_string(&finite).unwrap();
        assert!(finite_yaml.contains("bounded: true"), "{finite_yaml}");
        let legacy: SceneReflectionPlane = serde_yaml_ng::from_str("enabled: true\nscale: 0.5\nshadows: true").unwrap();
        assert!(!serde_yaml_ng::to_string(&legacy).unwrap().contains("bounded:"));
    }

    #[test]
    fn reflection_plane_scene_roundtrip_stable_ids_and_parent_space() {
        let mut scene = SceneData::empty();
        assert!(!scene
            .to_ges_string(None)
            .unwrap()
            .contains("reflection_plane:"));
        let mut parent = group(12, None, false);
        parent.pos = [3., 6., 1.];
        parent.rot_z = 0.6;
        parent.scale = [-0.5, 2.0, 3.0];
        let mut mirror = group(20, Some(12), true);
        mirror.pos = [0., 2., 1.];
        mirror.rot_x = 0.7;
        mirror.reflection_plane = Some(SceneReflectionPlane {
            enabled: true,
            scale: 0.75,
            shadows: false,
            bounded: true,
        });
        scene.groups = vec![parent, mirror, group(8, None, true)];
        let yaml = scene.to_ges_string(None).unwrap();
        assert_eq!(yaml.matches("kind: reflection_plane").count(), 2);
        let back = SceneData::from_ges_str(&yaml, &AssetRegistry::empty()).unwrap();
        assert_eq!(back.to_ges_string(None).unwrap(), yaml);
        let mut world = World::from_scene(&back);
        let mirror = world.groups.iter().find(|g| g.id == 20).unwrap();
        assert_eq!(mirror.parent, Some(12));
        let matrix = mirror.transform;
        let planes = world.reflection_plane_snapshots();
        assert_eq!(planes.iter().map(|p| p.id).collect::<Vec<_>>(), vec![8, 20]);
        let capture = &planes[1].capture;
        assert!(capture.enabled && !capture.shadows);
        assert_eq!(capture.scale, 0.75);
        assert!(planes[0].capture.bounds.is_none(), "legacy plane is infinite");
        let inverse = capture.bounds.expect("finite selected plane");
        for local in [Vec3::ZERO, Vec3::new(0.5, 0., -0.5), Vec3::new(0.7, 0.3, -1.2)] {
            let from_world = inverse.transform_point3(matrix.transform_point3(local));
            assert!(from_world.abs_diff_eq(local, 1e-5), "{local:?} -> {from_world:?}");
        }
        // All three transformed points on local XZ must still lie on the world mirror.
        for point in [Vec3::ZERO, Vec3::X, Vec3::Z] {
            assert!(
                (capture.normal.dot(matrix.transform_point3(point)) - capture.offset).abs() < 1e-4
            );
        }
        assert!(capture.normal.dot(matrix.transform_vector3(Vec3::Y)) > 0.0);
        world.set_editor_hidden(12, true);
        let hidden = world.reflection_plane_snapshots();
        assert!(hidden[0].capture.enabled && !hidden[1].capture.enabled);
        world.set_editor_hidden(12, false);
        world
            .groups
            .iter_mut()
            .find(|g| g.id == 20)
            .unwrap()
            .transform = Mat4::from_scale(Vec3::ZERO);
        let invalid = world.reflection_plane_snapshots()[1].capture;
        assert!(!invalid.enabled && invalid.bounds.is_none());
    }

    #[test]
    fn reflection_plane_additive_scene_material_bindings_remap_and_do_not_leak() {
        let reg = AssetRegistry::empty();
        let mut a = SceneData::empty();
        a.groups = vec![group(8, None, true), group(11, None, false)];
        a.planar_material_bindings.insert(77, 8);
        a.planar_material_bindings.insert(0, 8);
        let mut world = World::from_scene(&a);
        let mut session = crate::editor::test_session();
        session.reset_scenes("a.ges".into(), &a, &world);
        let handle_a = session.active_scene();

        let mut b = SceneData::empty();
        b.groups = vec![group(8, None, true), group(12, None, false)];
        b.planar_material_bindings.insert(77, 8);
        let b = SceneData::from_ges_str_with_used(
            &b.to_ges_string(None).unwrap(),
            &reg,
            &mut std::collections::HashSet::from([8u64, 11u64]),
        )
        .unwrap();
        let second = b.planar_material_bindings[&77];
        assert_ne!(second, 8);
        assert!(b
            .groups
            .iter()
            .any(|g| g.id == second && g.reflection_plane.is_some()));
        let entities = world.adopt_scene_additive(World::from_scene(&b));
        let handle_b = session.push_scene("b.ges".into(), b, entities);
        assert_eq!(world.planar_binding_for(11, 0), None);
        assert_eq!(world.planar_binding_for(11, 77), Some(8));
        assert_eq!(world.planar_binding_for(12, 77), Some(second));
        assert_eq!(world.planar_binding_for(12, 33), None);

        session.set_active_scene(&mut world, handle_b);
        assert_eq!(world.planar_binding_for(11, 0), None);
        assert_eq!(world.planar_binding_for(11, 77), Some(8));
        assert_eq!(world.planar_binding_for(12, 77), Some(second));
        // Even a manually authored invalid cross-scene reference cannot sample the other map.
        world.planar_material_bindings.insert(77, 8);
        assert_eq!(world.planar_binding_for(12, 77), Some(0));
        session.set_active_scene(&mut world, handle_a);
        assert_eq!(world.planar_binding_for(11, 0), None);
        assert_eq!(world.planar_binding_for(11, 77), Some(8));
        assert_eq!(world.planar_binding_for(12, 77), Some(0));
        world.planar_material_bindings.remove(&77);
        assert_eq!(world.planar_binding_for(11, 77), None);
    }

    #[test]
    fn reflection_plane_prefab_instance_retains_transform_patches_and_identity() {
        let mut world = World::from_scene(&SceneData::empty());
        let mut template = SceneData::empty();
        let mut plane = group(29, None, true);
        plane.pos = [1., 2., 3.];
        template.groups.push(plane);
        let edited = SceneReflectionPlane {
            enabled: false,
            scale: 0.25,
            shadows: false,
            bounded: true,
        };
        let patch = GesPatch::Set {
            node: 29,
            prop: "reflection_plane".into(),
            value: serde_yaml_ng::to_value(&edited).unwrap(),
        };
        let placement =
            Mat4::from_rotation_translation(Quat::from_rotation_x(0.5), Vec3::new(4., 5., 6.));
        let iid = world.spawn_prefab_from_template(
            70,
            "plane",
            0,
            "plane.gesp".into(),
            &template,
            &[patch],
            placement,
        );
        assert_eq!(iid, 70);
        let expected = crate::scene::derived_id(iid, 29);
        assert_eq!(world.prefab_instances[0].root_entity, expected);
        let mirror = world.groups.iter().find(|g| g.id == expected).unwrap();
        assert_eq!(mirror.reflection_plane.as_ref(), Some(&edited));
        assert!(world.instance_trs(iid).abs_diff_eq(placement, 1e-5));
        assert_eq!(
            world
                .instance_content_scene(&world.prefab_instances[0])
                .groups[0]
                .reflection_plane
                .as_ref(),
            Some(&edited)
        );
        let saved = SceneData::from_world(&world);
        let inst = saved.instances.iter().find(|i| i.id == iid).unwrap();
        assert!((inst.transform.pos[1] - 5.).abs() < 1e-4);
    }

    #[test]
    fn reflection_plane_duplicate_delete_and_undo_restore_stable_identity() {
        let mut world = World::from_scene(&SceneData::empty());
        let mut session = crate::editor::test_session();
        session.add_reflection_plane(&mut world, (10., 10.));
        let original = world.groups[session.selected_group.unwrap()].id;
        assert!(world.reflection_plane_snapshots()[0].capture.bounds.is_some());
        session.duplicate_selected(&mut world);
        let duplicate = world.groups[session.selected_group.unwrap()].id;
        assert_ne!(original, duplicate);
        assert!(world.reflection_plane_snapshots().iter().all(|p| p.capture.bounds.is_some()));
        assert_eq!(world.reflection_plane_snapshots().len(), 2);
        session.delete_selected(&mut world);
        assert_eq!(world.reflection_plane_snapshots()[0].id, original);
        session.undo(&mut world);
        assert_eq!(world.reflection_plane_snapshots().len(), 2);
        assert!(world
            .groups
            .iter()
            .any(|g| g.id == duplicate && g.reflection_plane.is_some()));
        assert!(world.reflection_plane_snapshots().iter().all(|p| p.capture.bounds.is_some()));
        session.redo(&mut world);
        assert_eq!(world.reflection_plane_snapshots().len(), 1);
    }
}
