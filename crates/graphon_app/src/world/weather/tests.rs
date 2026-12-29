use super::*;
use crate::{scene::SceneData, world::SaveFile};
use graphon_render::snapshot::SkySource;

#[test]
fn weather_transition_interrupt_and_fixed_time() {
    let mut r = WeatherRuntime::default();
    assert!(!r.transition_to(Profile::Rain, f32::NAN));
    assert!(r.transition_to(Profile::Rain, 30.));
    assert_eq!(r.sample().rain, 0.);
    r.advance(15.);
    let halfway = r.sample().rain;
    assert!(halfway > 0. && halfway < 0.35);
    for fps in [30, 60, 144] {
        let mut run = WeatherRuntime::default();
        run.transition_to(Profile::Rain, 30.);
        for _ in 0..15 * fps {
            run.advance(1. / fps as f32);
        }
        assert_eq!(run.ticks, 150);
        assert!((r.sample().rain - run.sample().rain).abs() < 1e-6);
    }
    r.transition_to(Profile::Clear, 4.);
    assert_eq!(r.sample().rain, halfway);
    r.advance(4.);
    assert_eq!(r.sample().rain, 0.);
    r.transition_to(Profile::Rain, 0.);
    assert_eq!(r.sample().rain, 0.7);
    r.transition_to(Profile::Authored, 1.);
    r.advance(1.);
    assert!(!r.active());
}

#[test]
fn weather_play_save_restore_and_stop() {
    let mut world = World::from_scene(&SceneData::demo());
    world.enable_free_camera();
    world.set_free_camera(glam::vec3(4., 8., 12.), glam::Vec3::ZERO);
    let view = world.free_cam_debug();
    let snapshot = world.snapshot();
    let old = SceneData::from_world(&world).to_ges_string(None).unwrap();
    assert!(!old.contains("weather:"));
    world.start_play();
    assert!(world.transition_weather(Profile::Rain, 30.));
    for _ in 0..150 {
        world.update(0.1);
    }
    assert!((world.weather_runtime.remaining() - 15.).abs() < 1e-4);
    let midway = world.weather_runtime;
    world.paused = true;
    world.update(0.1);
    world.paused = false;
    assert_eq!(world.weather_runtime, midway);
    let yaml = world.capture_save("weather").unwrap().to_yaml().unwrap();
    world.weather_runtime.advance(15.);
    assert_eq!(world.weather_runtime.sample().rain, 0.7);
    world
        .apply_save(&SaveFile::from_yaml(&yaml).unwrap())
        .unwrap();
    assert_eq!(world.weather_runtime, midway);
    world.weather_runtime.advance(15.);
    assert_eq!(world.weather_runtime.sample().rain, 0.7);
    world.stop_play();
    world.restore(snapshot);
    assert_eq!(world.free_cam_debug(), view);
    assert!(!world.weather_runtime.active());
    assert!(world.weather.is_default());
}

#[test]
fn weather_extract_audio_preview_and_settings() {
    let mut world = World::from_scene(&SceneData::demo());
    world.particles_enabled = true;
    let settings = WeatherSettings {
        manual: Some(Profile::Overcast),
        seed: 11,
    };
    world.set_weather_settings(settings);
    let doc = SceneData::from_world(&world).to_ges_string(None).unwrap();
    let loaded = SceneData::from_ges_str(&doc, &world.assets).unwrap();
    assert_eq!(loaded.weather, settings);
    let mut sky = SkySource::Atmosphere(world.atmosphere);
    let mut fog = world.fog.clone();
    let mut day = world.resolved_daylight();
    let old = day.sun.intensity;
    world.transition_weather(Profile::Rain, 0.);
    world.weather_extract(&mut sky, &mut day, &mut fog);
    assert!(day.sun.intensity <= old);
    assert_eq!(fog.wind, [6., 0.]);
    let SkySource::Atmosphere(air) = sky else {
        panic!()
    };
    assert_eq!(air.clouds.coverage, 0.95);
    assert!(world
        .audio_frame()
        .emitters
        .iter()
        .any(|e| e.buffer == "procedural:rain" && e.looping));
    let mut frame = graphon_render::snapshot::ParticleFrame::default();
    world.rain_particles(
        &mut frame,
        glam::Vec3::Y * 1000.,
        glam::Mat4::from_translation(-glam::Vec3::Y * 1000.),
    );
    assert!(!frame.is_empty());
    world.transition_weather(Profile::Authored, 0.);
    assert!(!world
        .audio_frame()
        .emitters
        .iter()
        .any(|e| e.buffer == "procedural:rain"));
}
