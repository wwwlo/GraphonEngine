use super::*;

// Keep input irradiance and all lighting fixed. Only the graph's multiplier
// changes; its early Fill always sees the same zero-valued screen-GI stub.
#[test]
#[ignore = "requires hardware Vulkan"]
fn forward_p0_decal_preserves_late_channels_and_partial_opacity_gpu() {
    let mut h = Harness::new();
    let mut s = scene();
    s.probe_gi = true;
    s.gi_enabled = true;
    s.gi_accum_enabled = false;
    s.reset_history = true;
    s.probe_volumes = vec![colored_probe([0.15, 0.05, 0.02])];
    let projector = Mat4::from_scale_rotation_translation(
        Vec3::splat(2.0),
        Quat::from_rotation_x(0.85),
        Vec3::new(0., 0., -2.94),
    );
    let decal = DecalSnapshot {
        id: 72,
        shader: 0,
        sg_identity_hash: 0,
        sg_params_key: 0,
        model: projector,
        inv_model: projector.inverse(),
        color: Vec3::splat(0.1),
        alpha: 1.,
        roughness: 0.5,
        metal: 0.,
        albedo_layer: 0,
        normal_layer: 0,
        mr_layer: 0,
        blend: 0,
    };
    let mut delta = |channel: u32, opacity: f32| {
        s.decals = if channel == 0 {
            vec![]
        } else {
            vec![DecalSnapshot {
                blend: channel,
                alpha: opacity,
                ..decal
            }]
        };
        let mut pixels = [[0.; 3]; 2];
        for (i, pixel) in pixels.iter_mut().enumerate() {
            let src = format!(
                r#"
version: 3
kind: surface
name: Late decal witness
nodes:
- {{id: 1, pos: [0,0], kind: surface-output}}
- {{id: 2, pos: [0,0], kind: sample-screen-gi}}
- {{id: 3, pos: [0,0], kind: constant-scalar, value: {i}.0}}
- {{id: 4, pos: [0,0], kind: multiply}}
edges:
- {{from_node: 2, from_port: 0, to_node: 4, to_port: 0}}
- {{from_node: 3, from_port: 0, to_node: 4, to_port: 1}}
- {{from_node: 4, from_port: 0, to_node: 1, to_port: 0}}
"#
            );
            authored(&mut s, 9230 + i as u64, &src);
            *pixel = center(&draw(&mut h, &mut s, true, "gi applied"));
        }
        pixels[1][0] - pixels[0][0]
    };
    let bare = delta(0, 0.);
    let rough_only = delta(decal_blend::ROUGH, 1.);
    let half = delta(decal_blend::ALBEDO, 0.5);
    let full = delta(decal_blend::ALBEDO, 1.);
    println!(
        "late graph response: bare={bare} rough-only={rough_only} albedo half={half} full={full}"
    );
    assert!(
        bare > 0.015,
        "positive control: late material must respond to GI"
    );
    assert!(
        rough_only > bare * 0.65,
        "roughness-only decal erased the late albedo"
    );
    assert!(
        full.abs() < bare * 0.35,
        "projector does not cover selected receiver"
    );
    assert!(
        (half - (bare + full) * 0.5).abs() < 0.012 + bare * 0.05,
        "decal opacity did not attenuate the live material fraction"
    );
}
