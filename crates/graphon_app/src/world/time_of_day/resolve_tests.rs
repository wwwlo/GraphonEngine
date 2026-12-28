use super::*;
use crate::scene::SceneData;

#[test]
fn time_of_day_resolve_authored_curve_changes_dawn_not_dusk() {
    let mut world = World::from_scene(&SceneData::demo());
    world.time_of_day.mode = TimeMode::Curve;
    world.time_of_day.clock.utc_offset_minutes = 0;
    world.time_of_day.morning = vec![super::super::LightKey {
        elevation_deg: 0.,
        tint: [1., 0.4, 0.2],
        intensity: 0.5,
        size: 2.,
        ambient: 0.1,
    }];
    world.time_of_day.evening = vec![super::super::LightKey {
        elevation_deg: 0.,
        tint: [0.5, 0.6, 1.],
        intensity: 0.7,
        size: 1.,
        ambient: 0.2,
    }];
    world.time_of_day.night.moon_enabled = false;
    world.sun.color = Vec3::ONE;
    world.sun.intensity = 8.;
    world.sun.sun_size = 0.1;
    let at = |world: &World, utc: i64, sky: SkyMode| {
        world.time_of_day.resolve(
            utc,
            world.sun,
            Vec3::ONE,
            Vec3::ONE,
            sky,
            Default::default(),
            &world.sky_time_cache,
            10,
        )
    };
    let morning = at(&world, 6 * 3_600_000_000, SkyMode::Atmosphere);
    let evening = at(&world, 18 * 3_600_000_000, SkyMode::Atmosphere);
    assert_eq!((morning.rising, evening.rising), (true, false));
    assert_eq!((morning.sun.intensity, evening.sun.intensity), (4., 5.6));
    assert_eq!((morning.sun.sun_size, evening.sun.sun_size), (0.2, 0.1));
    assert_eq!(
        (morning.ambient_sky, evening.ambient_ground),
        (Vec3::splat(0.1), Vec3::splat(0.2))
    );
    assert_eq!(morning.sun.color, Vec3::new(1., 0.4, 0.2));
    assert_eq!(evening.sun.color, Vec3::new(0.5, 0.6, 1.));
    // No surface-height Beer attenuation in app output; once in render/frame_data.
    assert_eq!(morning.celestial.atmosphere_sun_rgb, Some([8., 3.2, 1.6]));
}
#[test]
fn time_of_day_resolve_night_layers_and_indirect_only_moon() {
    let world = World::from_scene(&SceneData::demo());
    let mut settings = TimeOfDaySettings::default();
    settings.mode = TimeMode::Curve;
    settings.clock.utc_offset_minutes = 0;
    settings.night.curve_moon_angles = Some([0., 45.]);
    // 2024-03-25 near full Moon; same observer, no hemisphere or Lambert hack.
    let utc = 1711324800_i64 * 1_000_000;
    let at = |s: &TimeOfDaySettings, sky: SkyMode| {
        s.resolve(
            utc,
            world.sun,
            Vec3::ONE,
            Vec3::ONE,
            sky,
            Default::default(),
            &world.sky_time_cache,
            77,
        )
    };
    let night = at(&settings, SkyMode::Procedural);
    assert_eq!(night.sun.intensity, 0.);
    assert!(night.sun.dir_to_light.y < 0. && night.celestial.moon_direction[1] > 0.);
    assert!(night.celestial.moon_radius_rad > 0. && night.celestial.star_radiance > 0.);
    assert_eq!(night.celestial.discontinuity, 77);
    let hdri = at(&settings, SkyMode::Hdri);
    assert_eq!(
        (hdri.celestial.moon_radius_rad, hdri.celestial.star_radiance),
        (0., 0.)
    );
    settings.night.overlay_authored_sky = true;
    assert_eq!(
        at(&settings, SkyMode::Graph).celestial.star_radiance,
        night.celestial.star_radiance
    );
    settings.night.moon_enabled = false;
    let no_moon = at(&settings, SkyMode::Procedural);
    assert_eq!(no_moon.celestial.moon_radius_rad, 0.);
    assert!(
        no_moon.ambient_sky.x < night.ambient_sky.x
            && no_moon.celestial.star_radiance > night.celestial.star_radiance
    );
    assert_eq!(no_moon.sun.dir_to_light, night.sun.dir_to_light);
    settings.mode = TimeMode::Manual;
    assert_eq!(
        at(&settings, SkyMode::Atmosphere).celestial,
        CelestialSnapshot::default()
    );
}
#[test]
fn time_of_day_profiles_reject_ambiguous_or_nonfinite_authoring() {
    let mut s = TimeOfDaySettings::default();
    assert!(s.is_valid());
    s.curve.push(s.curve[0]);
    assert!(!s.is_valid());
    s.curve.pop();
    s.night.curve_moon_angles = Some([f32::NAN, 0.]);
    assert!(!s.is_valid());
}

#[test]
fn time_of_day_local_hour_stays_in_half_open_day() {
    for offset in [-720i16, -330, 0, 345, 840] {
        let midnight = -i64::from(offset) * 60_000_000;
        assert_eq!(super::local_hour(midnight, offset), 0.);
        for day in [-2, 0, 1] {
            let last = midnight + day * super::super::MICROS_PER_DAY - 1;
            assert_eq!(
                super::local_hour(last, offset),
                f32::from_bits(24f32.to_bits() - 1)
            );
        }
    }
}

#[test]
fn time_of_day_seek_resets_temporal_history_once() {
    let mut world = World::from_scene(&SceneData::empty());
    let reset = |w: &World| w.extract(1., 60., 0.1, 100.).reset_history;
    assert!(!reset(&world));
    world.time_of_day.mode = TimeMode::Astronomy;
    assert!(reset(&world));
    assert!(!reset(&world));
    world.set_time_of_day_preview_playing(true);
    world.update(0.125);
    assert!(!reset(&world));
    world.preview_time_of_day(0);
    assert!(reset(&world));
    assert!(!reset(&world));
    world.time_of_day.mode = TimeMode::Manual;
    assert!(reset(&world));
    assert!(!reset(&world));
}
