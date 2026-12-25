use super::*;
use crate::{
    asset_ids::AssetRegistry,
    scene::{LocalEffect as E, PostVolumeShape},
};
use graphon_render::shader_graph::SgInt;
fn profile(id: u64, priority: f32, w: f32) -> PostVolumeNode {
    PostVolumeNode {
        id,
        priority,
        unbound: true,
        blend_weight: w,
        ..Default::default()
    }
}
fn snap(w: &World) -> PostSettingsSnapshot {
    w.resolve_local_post(&w.active_post_volumes(Vec3::ZERO))
}
fn near(a: f32, b: f32) {
    assert!((a - b).abs() < 2e-6, "{a} != {b}");
}
#[test]
fn local_post_profile_overlap_blends_effective_gain_not_enable_times_strength() {
    let mut w = World::from_scene(&SceneData::empty());
    w.bloom_enabled = false;
    w.post.bloom_intensity = 3.;
    let mut lower = profile(1, 0., 0.25);
    lower.profile.effects.insert(E::Bloom, true);
    lower
        .overrides
        .insert("bloom_intensity".into(), SgParamValue::Scalar(0.8));
    let mut upper = profile(2, 2., 0.5);
    upper.profile.effects.insert(E::Bloom, true);
    upper
        .overrides
        .insert("bloom_intensity".into(), SgParamValue::Scalar(0.6));
    w.post_volumes = vec![upper.clone(), lower.clone()];
    near(snap(&w).bloom_intensity, 0.4); // 0 -> 0.2 -> 0.4
    w.post_volumes[0].profile.effects.remove(&E::Bloom);
    w.post_volumes[0].blend_weight = 1.;
    near(snap(&w).bloom_intensity, 0.15); // 25% inherited activation * new setting 0.6
    w.post_volumes[0].blend_weight = 0.5;
    w.post_volumes[0].profile.effects.insert(E::Bloom, false);
    near(snap(&w).bloom_intensity, 0.1);
    w.post_volumes[0].blend_weight = 1.;
    near(snap(&w).bloom_intensity, 0.);
    w.post_volumes[0].blend_weight = 0.;
    let mut last = 0.;
    for i in 0..=32 {
        let weight = (i as f32) / 32.;
        w.post_volumes[1].blend_weight = weight;
        let got = snap(&w).bloom_intensity;
        near(got, weight * 0.8);
        assert!(got >= last);
        last = got;
    }
    assert_eq!(w.post.bloom_intensity, 3.);
    w.post_volumes = vec![lower, upper];
    w.post_volumes.iter_mut().for_each(|v| {
        v.blend_weight = 1.;
        v.priority = 1.;
    });
    near(snap(&w).bloom_intensity, 0.6);
}

#[test]
fn local_post_profile_sphere_distance_and_invalid_input() {
    let m = Mat4::from_scale_rotation_translation(
        vec3(2., 4., 1.),
        glam::Quat::from_rotation_z(1.0),
        vec3(3., -4., 2.),
    );
    let mut v = PostVolumeNode {
        id: 7,
        shape: PostVolumeShape::Sphere,
        transform: m,
        blend_radius: 2.,
        ..Default::default()
    };
    let c = vec3(3., -4., 2.);
    for n in [Vec3::X, Vec3::Y, Vec3::Z, vec3(1., 1., 1.).normalize()] {
        near(v.weight_at(c + n), 1.);
        near(v.weight_at(c + n * 3.), 0.5);
        near(v.weight_at(c + n * 4.), 0.);
    }
    v.blend_radius = 0.;
    near(v.weight_at(c + Vec3::X * 2.01), 0.);
    v.blend_weight = 3.;
    near(v.weight_at(c), 1.);
    v.transform = Mat4::from_scale(Vec3::ZERO);
    near(v.weight_at(c), 0.);
    v.unbound = true;
    v.blend_weight = f32::NAN;
    near(v.weight_at(c), 0.);
}

#[test]
fn local_post_profile_integer_colour_switch_and_round_trip() {
    let mut w = World::from_scene(&SceneData::empty());
    w.post.kuwahara.enabled = false;
    w.post.kuwahara.radius = 2;
    w.post.kuwahara.strength = 1.;
    w.post.anamorphic_streaks.tint = [0.0, 0.2, 0.6];
    let mut v = profile(92, 5., 0.49);
    v.name = "Local painter".into();
    v.shape = PostVolumeShape::Sphere;
    v.profile.effects.insert(E::Kuwahara, true);
    v.overrides
        .insert("kuwahara.radius".into(), SgParamValue::Int(SgInt(7)));
    v.overrides
        .insert("kuwahara.strength".into(), SgParamValue::Scalar(0.8));
    v.overrides.insert(
        "anamorphic_streaks.tint".into(),
        SgParamValue::Vec3([1.0, 0.6, 0.2]),
    );
    w.post_volumes = vec![v];
    let a = snap(&w);
    assert!(a.kuwahara.enabled);
    near(a.kuwahara.strength, 0.392);
    assert_eq!(a.kuwahara.radius, 2);
    w.post_volumes[0].blend_weight = 0.5;
    let b = snap(&w);
    assert_eq!(b.kuwahara.radius, 7);
    near(b.kuwahara.strength, 0.4);
    for (a, b) in b.anamorphic_streaks.tint.into_iter().zip([0.5, 0.4, 0.4]) {
        near(a, b);
    }
    let wire = SceneData::from_world(&w).to_ges_string(None).unwrap();
    let scene = SceneData::from_ges_str(&wire, &AssetRegistry::empty()).unwrap();
    let other = scene.to_post_volumes();
    assert_eq!(other[0].shape, w.post_volumes[0].shape);
    assert_eq!(other[0].profile, w.post_volumes[0].profile);
    assert_eq!(other[0].overrides, w.post_volumes[0].overrides);
}

#[test]
fn local_post_profile_outside_restores_scene_and_missing_fields_never_reset_others() {
    let mut w = World::from_scene(&SceneData::empty());
    w.post.kuwahara.enabled = true;
    w.post.kuwahara.strength = 0.8;
    let mut v = profile(31, 1., 1.);
    v.unbound = false;
    v.blend_radius = 1.;
    v.profile.effects.insert(E::Kuwahara, false);
    v.profile.effects.insert(E::BokehDof, true);
    w.dof_enabled = false;
    w.post_volumes = vec![v];
    for (x, expected) in [(0., 1.), (0.75, 0.75), (1.0, 0.5), (1.49, 0.01), (2.0, 0.)] {
        let p = w.resolve_local_post(&w.active_post_volumes(vec3(x, 0., 0.)));
        near(p.kuwahara.strength, 0.8 * (1. - expected));
        assert_eq!(p.bokeh_dof.enabled, expected > 0.);
        if expected > 0. {
            near(
                p.bokeh_dof.max_radius_px,
                w.post.bokeh_dof.max_radius_px * expected,
            );
        }
        near(p.saturation, w.post.saturation);
    }
}
