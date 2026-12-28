use super::super::time_of_day::clock::{CivilDateTime, DAY_US};
use super::*;
use crate::scene::SceneData;

#[test]
fn time_of_day_scene_save_restore_and_editor_preview_are_independent() {
    let empty = SceneData::empty();
    let mut world = World::from_scene(&empty);
    assert!(!empty.to_ges_string(None).unwrap().contains("time_of_day:"));
    let mut settings = world.time_of_day.clone();
    settings.clock.initial_local = CivilDateTime {
        year: 2024,
        month: 12,
        day: 31,
        hour: 23,
        minute: 59,
        second: 58,
    };
    settings.clock.utc_offset_minutes = 330;
    settings.clock.run_on_play = true;
    settings.clock.speed = 2.5;
    let start = settings.clock.initial_local.to_utc_micros(330).unwrap();
    assert!(world.set_time_of_day_settings(settings.clone()));
    let authored = SceneData::from_world(&world).to_ges_string(None).unwrap();
    assert_eq!(
        SceneData::from_ges_str(&authored, &world.assets)
            .unwrap()
            .time_of_day,
        settings
    );
    let version = world.scene_version;
    assert!(world.preview_time_of_day(start + DAY_US));
    world.set_time_of_day_preview_playing(true);
    world.update(0.5);
    assert_eq!(world.time_state.utc_micros(), start + DAY_US + 1_250_000);
    assert_eq!(world.scene_version, version);
    assert_eq!(SceneData::from_world(&world).time_of_day, settings);
    let snapshot = world.snapshot();
    world.start_play();
    assert!(!world.alife_gameplay_active());
    assert_eq!(world.time_state.utc_micros(), start);
    world.update(0.5);
    let saved = world.capture_save("time").unwrap().to_yaml().unwrap();
    let parsed = crate::world::SaveFile::from_yaml(&saved).unwrap();
    world.update(0.5);
    let expected = world.time_state.utc_micros();
    assert_eq!(expected, start + 2_500_000);
    world.apply_save(&parsed).unwrap();
    assert_eq!(world.time_state.utc_micros(), start + 1_250_000);
    world.update(0.5);
    assert_eq!(world.time_state.utc_micros(), expected);
    let mut legacy = parsed;
    legacy.runtime.time_of_day = None;
    world.apply_save(&legacy).unwrap();
    assert_eq!(world.time_state.utc_micros(), start);
    world.stop_play();
    world.restore(snapshot);
    assert!(world.time_of_day_preview_playing());
    assert_eq!(world.time_state.utc_micros(), start + DAY_US + 1_250_000);
    world.reset_time_of_day_preview();
    assert_eq!(world.time_state.utc_micros(), start);
    assert_eq!(SceneData::from_world(&world).time_of_day, settings);
}

#[test]
fn time_of_day_real_alife_clock_ignores_pending_debt_and_rebases_saved_ticks() {
    // A real, opt-in A-Life session, not a shim standing in for its clock.
    let mut scene = SceneData::empty();
    scene.time_of_day.clock.speed = 2.0;
    scene.time_of_day.clock.run_on_play = true;
    let registry = crate::asset_ids::AssetRegistry::from_uids(
        "entries: [{rel: scenes/calendar-fixture.ges, uid: 42}]",
    )
    .unwrap();
    let mut world = World::from_scene_in(&scene, &registry);
    world.scene_path = "assets/scenes/calendar-fixture.ges".into();
    let folder = std::env::temp_dir().join(format!(
        "graphon-time-of-day-{}-{}",
        std::process::id(),
        world.scene_serial
    ));
    std::fs::create_dir_all(&folder).unwrap();
    let config_file = folder.join("simulation_world.yaml");
    std::fs::write(
        &config_file,
        "primary: 1\nregions: [{ id: 1, scene: 42 }]\nportals: []\nagents: []\n",
    )
    .unwrap();
    world.project_path = folder.join("fixture.geproj");
    world.project.alife =
        graphon_simulation::SimulationConfig::try_new(graphon_simulation::SimulationSettings {
            enabled: true,
            tick_micros: 100_000,
            max_catch_up_ticks: 1,
            ..Default::default()
        })
        .unwrap();
    world.start_play();
    assert!(world.alife_gameplay_active());
    let start = world.time_state.utc_micros();
    world.update(0.03125); // Less than one committed 100-ms tick.
    assert_eq!(world.time_state.utc_micros(), start);
    world.update(0.5); // Only one tick may commit; the rest is debt.
    assert_eq!(world.time_state.utc_micros(), start + 200_000);
    let save = world.capture_save("alife calendar").unwrap();
    world.update(0.0);
    assert_eq!(world.time_state.utc_micros(), start + 400_000);
    world.apply_save(&save).unwrap();
    assert_eq!(world.time_state.utc_micros(), start + 200_000);
    world.update(0.0);
    assert_eq!(world.time_state.utc_micros(), start + 400_000);
    assert!(world.set_time_of_day_paused(true));
    world.update(0.125);
    let at_pause = world.time_state.utc_micros();
    world.update(0.125);
    assert_eq!(world.time_state.utc_micros(), at_pause);
    assert!(world.set_time_of_day_paused(false));
    world.update(0.125);
    assert_eq!(world.time_state.utc_micros(), at_pause + 200_000);
    let before = world.committed_calendar_source();
    world.seek_time_of_day(start + DAY_US);
    assert_eq!(world.committed_calendar_source(), before);

    // Debug steps commit the calendar while Frame listeners are suspended.
    // Both sunrises must survive a save before the next World::update.
    world.time_of_day.mode = super::super::time_of_day::TimeMode::Curve;
    world.seek_time_of_day(0);
    assert!(world.set_time_of_day_speed(864_000.));
    world.alife_debug_pause(true).unwrap();
    world.alife_debug_step().unwrap();
    world.alife_debug_step().unwrap();
    assert_eq!(world.time_state.utc_micros(), 2 * DAY_US);
    let save = crate::world::SaveFile::from_yaml(
        &world
            .capture_save("debug steps")
            .unwrap()
            .to_yaml()
            .unwrap(),
    )
    .unwrap();
    world.apply_save(&save).unwrap();
    world.alife_debug_pause(true).unwrap();
    for expected in ["sunrise", "sunset", "sunrise", "sunset"] {
        world.drain_game_events();
        world.tick_time_of_day(0.);
        let names: Vec<_> = world
            .drain_game_events()
            .iter()
            .map(crate::world::bg_event_of)
            .map(|event| event.name)
            .collect();
        assert_eq!(names, [expected]);
    }
    // The scan stops on the last day with a crossing. The next frame checks
    // the inclusive midnight boundary, which could also carry a season change.
    world.tick_time_of_day(0.);
    assert!(world.drain_game_events().is_empty());
    assert!(world.time_state.events.is_empty());
    world.stop_play();
    std::fs::remove_file(config_file).unwrap();
    std::fs::remove_dir(&folder).unwrap();
}

#[test]
fn time_of_day_fractional_gesave_replay_is_exact() {
    let mut scene = SceneData::empty();
    scene.time_of_day.clock.speed = 12.345678;
    scene.time_of_day.clock.run_on_play = true;
    let mut world = World::from_scene(&scene);
    let dt = 1.0 / 1_048_576.0; // 953.674... ns, partial input ns and output us.
    assert!(!world.set_time_of_day_paused(true));
    world.start_play();
    world.update(dt);
    let save = crate::world::SaveFile::from_yaml(
        &world.capture_save("fractional").unwrap().to_yaml().unwrap(),
    )
    .unwrap();
    let expected: Vec<_> = (0..100)
        .map(|_| {
            world.update(dt);
            world.time_state.utc_micros()
        })
        .collect();
    world.apply_save(&save).unwrap();
    for utc in expected {
        world.update(dt);
        assert_eq!(world.time_state.utc_micros(), utc);
    }
}

#[test]
fn time_of_day_rejects_invalid_authored_and_saved_clock() {
    let mut world = World::from_scene(&SceneData::empty());
    let mut invalid = world.time_of_day.clone();
    invalid.clock.speed = -1.;
    let version = world.scene_version;
    assert!(!world.set_time_of_day_settings(invalid));
    assert_eq!(world.scene_version, version);
    let mut invalid = SceneData::empty();
    invalid.time_of_day.clock.initial_local.day = 0;
    let yaml = invalid.to_ges_string(None).unwrap();
    assert!(SceneData::from_ges_str(&yaml, &world.assets).is_err());
    world.start_play();
    let mut save = world.capture_save("invalid").unwrap();
    save.runtime.time_of_day.as_mut().unwrap().speed = f64::NAN;
    let old = world.time_state.utc_micros();
    assert!(world.apply_save(&save).is_err());
    assert_eq!(world.time_state.utc_micros(), old);
}
