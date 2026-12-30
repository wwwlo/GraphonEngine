use super::*;

/// A broad Surface is bound to an independently transformed unit XZ footprint.
/// Its centers are visible to the original unbounded captures; the red/green
/// reflected geometry is far outside either rectangle and must NOT be culled.
#[test]
#[ignore = "requires hardware Vulkan"]
fn planar_bounds_follow_each_receiver_without_recapture_gpu() {
    let mut h = Harness::new();
    h.r.set_planar_capture_budget(1);
    let mut s = fixture();
    check(&mut h, &s, "old unbounded planes", [0, 1]);

    let centered = |side: f32| {
        // Local Y is the surface normal. In-plane shear + unequal signed
        // scales ensure that a world AABB or forward transform is not enough.
        let skew = Mat4::from_cols(
            Vec3::new(-1.6, 0., 0.3).extend(0.),
            Vec3::Y.extend(0.),
            Vec3::new(0.3, 0., 0.65).extend(0.),
            glam::Vec4::W,
        );
        let rot = orientation(side) * Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
        let xform = Mat4::from_rotation_translation(rot, center(side)) * skew;
        xform.inverse()
    };
    let a = centered(-1.);
    let b = centered(1.);
    let shift = Mat4::from_translation(Vec3::new(1.3, 0., 0.));
    s.reflection_planes[0].capture.bounds = Some(shift * a);
    s.reflection_planes[1].capture.bounds = Some(b);
    let tick = |h: &mut Harness, s: &RenderSnapshot, expected: [usize; 2]| {
        let cb = h.record(s);
        h.q.submit(cb);
        let w = read_witnesses(h, "light buffer");
        for (c, e) in w.into_iter().zip(expected) {
            assert!(c[e] > 0.45 && c.iter().enumerate().all(|(i,v)| i == e || v.abs() < 0.08),
                "expected channel {e}; got {c:?}");
        }
        assert!(h.r.resources.planar_frame_sizes.iter().all(Option::is_none),
            "receiver-only edit must not consume any mirror capture budget");
    };
    tick(&mut h, &s, [2, 1]);
    s.reflection_planes[0].capture.bounds = Some(a);
    s.reflection_planes[1].capture.bounds = Some(shift * b);
    tick(&mut h, &s, [0, 2]);
    s.reflection_planes[1].capture.bounds = None;
    tick(&mut h, &s, [0, 1]);
}

#[test]
fn planar_bounds_preserve_p1_uniform_prefix_and_fail_closed() {
    use crate::snapshot::PlanarSlotMap;
    assert_eq!(crate::resources::PLANAR_PARAMS_SIZE, 96);
    assert_eq!(crate::resources::PLANAR_TABLE_BYTES, 4 * (96 + 32));
    let mut a = ReflectionPlaneSnapshot { id: A, capture: plane(-1.) };
    for bad in [Mat4::ZERO, Mat4::from_translation(Vec3::splat(f32::NAN)), camera()] {
        a.capture.bounds = Some(bad);
        assert_eq!(PlanarSlotMap::resolve(Default::default(), &[a]).for_material(Some(A)), 0);
    }
    a.capture.bounds = Some(Mat4::IDENTITY);
    assert_ne!(PlanarSlotMap::resolve(Default::default(), &[a]).for_material(Some(A)), 0);
}
