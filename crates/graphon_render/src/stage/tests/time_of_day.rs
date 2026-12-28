use crate::{atmosphere::AtmosphereSnapshot, snapshot::CelestialSnapshot};
#[test]
fn time_of_day_night_optics_contract() {
    let source = CelestialSnapshot::default();
    let off = source.gpu(None, 0.0, 0.0);
    assert_eq!(off[7], [0.0; 4], "Manual must not modify even a night sky");
    let night = CelestialSnapshot {
        automatic: true,
        moon_direction: [0., 1., 0.],
        moon_right: [1., 0., 0.],
        moon_up: [0., 0., 1.],
        sun_direction_disk: [0., 0., 1.],
        moon_radius_rad: 0.005,
        moon_radiance: 1.,
        star_radiance: 0.25,
        ..Default::default()
    };
    let air = night.gpu(Some(AtmosphereSnapshot::default()), 0., -0.5);
    assert!(air[0][3] > 0. && air[1][3] == 1. && air[4][3] == 0.25);
    assert!(
        air[8][0] < air[15][0] && air[8][2] < air[15][2],
        "horizon attenuates stars more"
    );
    assert!(air.iter().flatten().all(|v| v.is_finite()));
}

#[test]
fn time_of_day_all_night_consumers_share_gate() {
    for name in [
        include_str!("../../../../../shaders/sky.wgsl"),
        include_str!("../../../../../shaders/sky_selected.wgsl"),
        include_str!("../../../../../shaders/env_spec_bake.wgsl"),
        include_str!("../../../../../shaders/fog_apply.wgsl"),
    ] {
        assert!(
            name.contains("celestial_sky.wgsl"),
            "night sky consumer missing shared layer"
        );
    }
}
