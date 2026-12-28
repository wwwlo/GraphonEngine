use super::*;
fn drain(c: &mut EventCursor, s: &TimeOfDaySettings, from: i64, to: i64) -> Vec<CalendarEvent> {
    let mut v = vec![];
    let mut prev = from;
    for _ in 0..200 {
        if let Some(e) = c.poll(s, prev, to) {
            v.push(e)
        }
        prev = to;
        if c.is_empty() {
            return v;
        }
    }
    panic!("calendar scan did not drain");
}
fn curve() -> TimeOfDaySettings {
    TimeOfDaySettings {
        mode: TimeMode::Curve,
        ..Default::default()
    }
}
#[test]
fn time_of_day_preview_events_use_the_local_day_of_the_frame() {
    let mut s = curve();
    s.clock.utc_offset_minutes = 330;
    let h = DAY_US / 24;
    let local_midnight = -5 * h - h / 2;
    let events = day_events(&s, local_midnight + 23 * h);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].utc, local_midnight + 6 * h);
    assert_eq!(events[1].utc, local_midnight + 18 * h);
    assert_eq!(
        events,
        drain(
            &mut EventCursor::default(),
            &s,
            local_midnight - 1,
            local_midnight + DAY_US - 1
        )
    );
}

#[test]
fn time_of_day_crossings() {
    let s = curve();
    let mut c = EventCursor::default();
    let h = DAY_US / 24;
    let batch = drain(&mut c, &s, 0, 2 * DAY_US);
    let mut small = vec![];
    let mut c = EventCursor::default();
    for m in 1..=2880 {
        small.extend(drain(
            &mut c,
            &s,
            (m - 1) * 60 * SECOND_US,
            m * 60 * SECOND_US,
        ));
    }
    assert_eq!(batch, small);
    assert_eq!(
        batch.iter().map(|e| e.utc / h).collect::<Vec<_>>(),
        [6, 18, 30, 42]
    );
    assert_eq!(batch[0].kind, CalendarEventKind::Sunrise);
    assert_eq!(batch[1].kind, CalendarEventKind::Sunset);
    let mut s = s;
    s.horizon_deg = 50.;
    assert!(drain(&mut c, &s, 2 * DAY_US, 4 * DAY_US).is_empty());
    // Tangency, without relying on cursor reset triggered by the profile edit.
    assert!(day_events(&s, 0).is_empty());
    s.mode = TimeMode::Astronomy;
    s.observer.latitude_deg = 71.;
    let winter = CivilDateTime {
        year: 2024,
        month: 12,
        day: 21,
        hour: 0,
        minute: 0,
        second: 0,
    }
    .to_utc_micros(0)
    .unwrap();
    s.horizon_deg = 0.;
    assert!(day_events(&s, winter).is_empty());
}
#[test]
fn time_of_day_solar_crossings_capture_short_polar_window_and_touch() {
    let peak = DAY_US / 2 + SECOND_US * 953;
    // A two-minute window between hourly sample points; near the Arctic circle
    // evaluating only the endpoints would miss both crossings.
    let ev = astronomy_crossings(0, |t| {
        1. - (((t - peak) as f64) / (60 * SECOND_US) as f64).powi(2)
    });
    assert_eq!(ev.len(), 2);
    assert!((ev[0].utc - (peak - 60 * SECOND_US)).abs() < SECOND_US);
    assert!((ev[1].utc - (peak + 60 * SECOND_US)).abs() < SECOND_US);
    let tangent = astronomy_crossings(0, |t| {
        -(((t - peak) as f64) / (60 * SECOND_US) as f64).powi(2)
    });
    assert!(tangent.is_empty());
}
#[test]
fn time_of_day_restore_events() {
    let s = curve();
    let mut c = EventCursor::default();
    let now = 8 * DAY_US;
    let first = c.poll(&s, 0, now).unwrap();
    assert_eq!(first.utc, DAY_US / 4);
    let text = serde_yaml_ng::to_string(&c).unwrap();
    let mut restored: EventCursor = serde_yaml_ng::from_str(&text).unwrap();
    assert!(restored.is_valid_for(now));
    let tail = drain(&mut restored, &s, now, now);
    assert_eq!(tail.len(), 15);
    assert!(tail[0].utc > first.utc);
    assert_eq!(tail, drain(&mut c, &s, now, now));
    c.reset(0);
    assert!(c.poll(&s, 0, 0).is_none());
}
#[test]
fn time_of_day_restore_at_season_boundary() {
    let mut s = curve();
    s.observer.latitude_deg = -33.;
    s.clock.utc_offset_minutes = -210;
    let march = CivilDateTime {
        year: 2024,
        month: 3,
        day: 1,
        hour: 0,
        minute: 0,
        second: 0,
    }
    .to_utc_micros(-210)
    .unwrap();
    let mut c = EventCursor::default();
    let events = drain(&mut c, &s, march - 1, march);
    assert_eq!(
        events,
        vec![CalendarEvent {
            utc: march,
            kind: CalendarEventKind::SeasonChanged
        }]
    );
    let ev = events[0].graph_event(&s);
    assert_eq!(ev.str_of("local_date"), "2024-03-01");
    assert_eq!(ev.str_of("season"), "autumn");
    assert!(drain(&mut c, &s, march, march + SECOND_US).is_empty());
}

#[test]
fn time_of_day_world_behavior_graph_reads_writes_and_receives_single_crossing() {
    use crate::{
        scene::SceneData,
        world::{bg_event_of, World},
    };
    use graphon_behavior::{
        cx::eval_out,
        runtime::tick,
        testutil::{e, n, plan_of, IDLE},
        BgFrame, BgHost, BgParamValue, BgRuntime, BgValue,
    };
    let mut w = World::from_scene(&SceneData::empty());
    let mut s = curve();
    s.clock.initial_local = CivilDateTime {
        year: 2024,
        month: 2,
        day: 29,
        hour: 5,
        minute: 59,
        second: 59,
    };
    s.clock.utc_offset_minutes = 330;
    s.clock.run_on_play = true;
    s.observer.latitude_deg = 18.;
    assert!(w.set_time_of_day_settings(s.clone()));
    assert!(!w.set_local_hours(6.5));
    w.start_play();
    assert!(!w.set_local_hours(-1.));
    w.tick_time_of_day(2.);
    let ev = w
        .play_events
        .iter()
        .map(bg_event_of)
        .find(|e| e.name == "sunrise")
        .unwrap();
    let date = s.clock.initial_local.to_utc_micros(330).unwrap() + SECOND_US;
    assert_eq!(ev.str_of("utc_micros"), date.to_string());
    let plan = plan_of(
        vec![
            n(1, "on-sunrise", 0., 0., &[]),
            n(2, "set-time-speed", 0., 0., &[]),
            n(
                3,
                "constant-scalar",
                0.,
                0.,
                &[("value", BgParamValue::F32(4.))],
            ),
            n(4, "get-time-of-day", 0., 0., &[]),
            n(5, "set-time-of-day", 0., 0., &[]),
        ],
        vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(2, 0, 5, 0)],
    );
    let mut rt = BgRuntime::from_graph(&plan.graph);
    let frame = BgFrame {
        dt: 0.1,
        play_time: 2.,
        root_plan_uid: 0,
        input: &IDLE,
        events: &[ev],
        trace: false,
        debug: None,
    };
    tick(&mut w, 7, &plan, &mut rt, &frame);
    let mut pin = |node, port| eval_out(&plan, &mut rt, &frame, &w, 7, node, port).unwrap();
    assert_eq!(pin(2, 1), BgValue::Bool(true));
    assert_eq!(pin(5, 1), BgValue::Bool(true));
    assert_eq!(pin(4, 0), BgValue::F32(12.));
    assert_eq!(pin(4, 1), BgValue::Str("2024-02-29".into()));
    assert_eq!(pin(4, 3), BgValue::F32(4.));
    assert_eq!(pin(4, 4), BgValue::Str("winter".into()));
    // A runtime set-hour is a seek, not elapsed time. The authored data is untouched.
    w.play_events.clear();
    w.tick_time_of_day(0.);
    assert!(w.play_events.is_empty());
    assert_eq!(w.time_of_day, s);
}

#[test]
fn time_of_day_astronomy_equinoctial_roots_bracket_actual_elevation() {
    let mut s = TimeOfDaySettings::default();
    s.mode = TimeMode::Astronomy;
    s.clock.utc_offset_minutes = 330;
    s.observer.latitude_deg = 0.;
    s.observer.longitude_deg = 80.;
    s.horizon_deg = -0.833;
    let midnight = CivilDateTime {
        year: 2024,
        month: 3,
        day: 20,
        hour: 0,
        minute: 0,
        second: 0,
    }
    .to_utc_micros(330)
    .unwrap();
    let e = day_events(&s, midnight);
    assert_eq!(e.len(), 2);
    for (i, crossing) in e.iter().enumerate() {
        let before = s.base_position(crossing.utc - SECOND_US).elevation_deg;
        let after = s.base_position(crossing.utc + SECOND_US).elevation_deg;
        assert_eq!(before < s.horizon_deg, i == 0);
        assert_eq!(after < s.horizon_deg, i == 1);
        let h = (crossing.utc - midnight) as f64 / 3_600_000_000.;
        assert!((h - if i == 0 { 6. } else { 18. }).abs() < 1.);
    }
}

#[test]
fn time_of_day_manual_suppresses_calendar_events_without_disabling_season_reads() {
    use graphon_alife::CalendarSeason;
    let mut s = curve();
    s.seasons.hemisphere = super::super::season::Hemisphere::North;
    let midnight = CivilDateTime {
        year: 2025,
        month: 3,
        day: 1,
        hour: 0,
        minute: 0,
        second: 0,
    }
    .to_utc_micros(0)
    .unwrap();
    for mode in [TimeMode::Manual, TimeMode::Curve, TimeMode::Astronomy] {
        s.mode = mode;
        let ev = drain(
            &mut EventCursor::default(),
            &s,
            midnight - SECOND_US,
            midnight,
        );
        assert_eq!(ev.len(), usize::from(mode != TimeMode::Manual), "{mode:?}");
        if let Some(e) = ev.first() {
            assert_eq!(e.kind, CalendarEventKind::SeasonChanged);
        }
        assert_eq!(
            s.seasons.season(midnight, 0, 0.).unwrap().0,
            CalendarSeason::Spring
        );
    }
}

#[test]
fn time_of_day_real_gesave_keeps_only_undelivered_crossings() {
    use crate::{
        scene::SceneData,
        world::{bg_event_of, SaveFile, World},
    };
    let mut s = curve();
    s.clock.initial_local = CivilDateTime {
        year: 2024,
        month: 4,
        day: 2,
        hour: 0,
        minute: 0,
        second: 0,
    };
    s.clock.speed = 86_400.;
    s.clock.run_on_play = true;
    let mut w = World::from_scene(&SceneData::empty());
    assert!(w.set_time_of_day_settings(s));
    w.start_play();
    w.tick_time_of_day(1.);
    assert_eq!(
        w.play_events
            .iter()
            .map(bg_event_of)
            .filter(|e| e.name == "sunrise")
            .count(),
        1
    );
    // Simulate frame listener consuming the first event before a save.
    w.play_events.clear();
    let yaml = w.capture_save("calendar").unwrap().to_yaml().unwrap();
    let save = SaveFile::from_yaml(&yaml).unwrap();
    w.tick_time_of_day(0.);
    let original = w
        .play_events
        .iter()
        .map(bg_event_of)
        .find(|e| e.name == "sunset")
        .unwrap();
    w.apply_save(&save).unwrap();
    w.play_events.clear();
    w.tick_time_of_day(0.);
    let events = w.play_events.iter().map(bg_event_of).collect::<Vec<_>>();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].name, "sunset");
    assert_eq!(
        events[0].str_of("utc_micros"),
        original.str_of("utc_micros")
    );
    w.play_events.clear();
    w.tick_time_of_day(0.);
    assert!(w.play_events.is_empty());
}
