//! World-facing spline API. Scene spline data live on GroupNode; these
//! helpers resolve hierarchy/world transform and expose sampling to editor,
//! gameplay and Behavior without duplicating spline math.

use glam::Vec3;

use super::World;

impl World {
    /// Spline component + composed world transform of its group entity.
    pub fn spline_component(
        &self,
        id: u64,
    ) -> Option<(&crate::scene::SceneSpline, glam::Mat4)> {
        let group = self.groups.iter().find(|group| group.id == id)?;
        Some((group.spline.as_ref()?, group.transform))
    }

    /// Fingerprint of authored spline + composed world transform.
    /// Used by Behavior to reuse one sample across several output pins while
    /// still invalidating immediately after hierarchy/runtime movement.
    pub fn spline_revision(&self, id: u64) -> Option<u64> {
        let (spline, transform) = self.spline_component(id)?;
        Some(crate::spline::revision_key(spline, transform))
    }

    /// World-space arc length. Non-uniform group scale is accounted for.
    pub fn spline_length(&self, id: u64) -> Option<f32> {
        let (spline, transform) = self.spline_component(id)?;
        Some(crate::spline::world_length(spline, transform))
    }

    pub fn spline_sample_distance(
        &self,
        id: u64,
        distance: f32,
    ) -> Option<crate::spline::SplineSample> {
        let (spline, transform) = self.spline_component(id)?;
        crate::spline::sample_world_distance(spline, transform, distance)
    }

    pub fn spline_sample_normalized(
        &self,
        id: u64,
        normalized: f32,
    ) -> Option<crate::spline::SplineSample> {
        let (spline, transform) = self.spline_component(id)?;
        crate::spline::sample_world_normalized(spline, transform, normalized)
    }

    pub fn spline_closest(
        &self,
        id: u64,
        point: Vec3,
    ) -> Option<crate::spline::SplineClosest> {
        let (spline, transform) = self.spline_component(id)?;
        crate::spline::closest_world(spline, transform, point)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Mat4, Vec3};

    #[test]
    fn world_api_uses_composed_group_transform() {
        let mut world = World::from_scene(&crate::scene::SceneData::empty());
        let parent_id = 92000;
        let spline_id = 92001;
        world.groups.push(crate::world::GroupNode {
            id: parent_id,
            name: "Spline Parent".into(),
            local: Mat4::from_translation(Vec3::new(5.0, 0.0, 0.0)),
            transform: Mat4::from_translation(Vec3::new(5.0, 0.0, 0.0)),
            ..Default::default()
        });
        world.groups.push(crate::world::GroupNode {
            id: spline_id,
            name: "Spline".into(),
            parent: Some(parent_id),
            local: Mat4::from_translation(Vec3::new(10.0, 2.0, -3.0)),
            transform: Mat4::from_translation(Vec3::new(10.0, 2.0, -3.0)),
            spline: Some(crate::scene::SceneSpline {
                interpolation: crate::scene::SplineInterpolation::Linear,
                points: vec![
                    crate::scene::SplinePoint {
                        position: [0.0, 0.0, 0.0],
                        ..Default::default()
                    },
                    crate::scene::SplinePoint {
                        position: [4.0, 0.0, 0.0],
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }),
            ..Default::default()
        });
        world.recompute_hierarchy();

        assert!((world.spline_length(spline_id).unwrap() - 4.0).abs() < 1e-4);
        let revision = world.spline_revision(spline_id).unwrap();
        world.groups[0].local =
            Mat4::from_translation(Vec3::new(6.0, 0.0, 0.0));
        world.recompute_hierarchy();
        assert_ne!(world.spline_revision(spline_id).unwrap(), revision);
        // Restore expected parent transform for the remaining assertions.
        world.groups[0].local =
            Mat4::from_translation(Vec3::new(5.0, 0.0, 0.0));
        world.recompute_hierarchy();

        let sample = world.spline_sample_distance(spline_id, 1.5).unwrap();
        assert!(sample.position.abs_diff_eq(Vec3::new(16.5, 2.0, -3.0), 1e-4));

        let closest = world
            .spline_closest(spline_id, Vec3::new(17.0, 4.0, -3.0))
            .unwrap();
        assert!(closest.sample.position.abs_diff_eq(Vec3::new(17.0, 2.0, -3.0), 0.02));
        assert!((closest.distance_to_curve - 2.0).abs() < 0.02);
    }
}
