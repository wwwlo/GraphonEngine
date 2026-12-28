use super::*;
use std::time::Duration;

fn local(year: i32, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> CivilDateTime {
    CivilDateTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
    }
}

#[test]
fn time_of_day_calendar_roundtrip() {
    assert_eq!(local(1970, 1, 1, 0, 0, 0).to_utc_micros(0), Some(0));
    assert_eq!(
        local(2000, 1, 1, 12, 0, 0).to_utc_micros(0),
        Some(946728000000000)
    );
    for (offset, start, next) in [
        (
            330,
            local(2024, 2, 28, 23, 59, 59),
            local(2024, 2, 29, 0, 0, 0),
        ),
        (
            -210,
            local(2100, 2, 28, 23, 59, 59),
            local(2100, 3, 1, 0, 0, 0),
        ),
        (
            60,
            local(1999, 12, 31, 23, 59, 59),
            local(2000, 1, 1, 0, 0, 0),
        ),
        (
            -720,
            local(1969, 12, 31, 23, 59, 59),
            local(1970, 1, 1, 0, 0, 0),
        ),
    ] {
        let t = start.to_utc_micros(offset).unwrap();
        assert_eq!(CivilDateTime::from_utc_micros(t, offset), start);
        assert_eq!(CivilDateTime::from_utc_micros(t + 1_000_000, offset), next);
    }
    assert_eq!(local(1970, 1, 1, 5, 30, 0).to_utc_micros(330), Some(0));
    assert_eq!(local(1969, 12, 31, 20, 30, 0).to_utc_micros(-210), Some(0));
    assert!(local(2100, 2, 29, 0, 0, 0).to_utc_micros(0).is_none());
    assert!(local(2024, 13, 1, 0, 0, 0).to_utc_micros(0).is_none());
}

#[test]
fn time_of_day_every_day_of_gregorian_cycle_has_unique_roundtrip() {
    // Includes 1700, 1800, 1900 (not leap) and 1600 (leap), and negative Unix time.
    let mut expected = local(1600, 1, 1, 23, 45, 59).to_utc_micros(345).unwrap();
    let mut visited = 0;
    for year in 1600..2000 {
        for month in 1..=12 {
            for day in 1..=31 {
                let date = local(year, month, day, 23, 45, 59);
                if let Some(utc) = date.to_utc_micros(345) {
                    assert_eq!(utc, expected);
                    assert_eq!(CivilDateTime::from_utc_micros(utc, 345), date);
                    expected += DAY_US;
                    visited += 1;
                }
            }
        }
    }
    assert_eq!(visited, 146_097);
    assert_eq!(
        expected,
        local(2000, 1, 1, 23, 45, 59).to_utc_micros(345).unwrap()
    );
}

#[test]
fn time_of_day_replay() {
    let settings = TimeSettings {
        speed: 12.345678,
        run_on_play: true,
        ..Default::default()
    };
    let mut once = settings.initial_state();
    let mut parts = once.clone();
    let start = once.utc_micros();
    once.advance(Duration::from_nanos(1_000_000_001));
    for _ in 0..10 {
        parts.advance(Duration::from_nanos(100_000_000));
    }
    parts.advance(Duration::from_nanos(1));
    assert_eq!(once.utc_micros(), start + 12_345_678);
    assert_eq!(
        (once.utc_micros(), once.scaled_remainder),
        (parts.utc_micros(), parts.scaled_remainder)
    );
    parts.paused = true;
    parts.advance(Duration::from_secs(99));
    assert_eq!(parts.utc_micros(), once.utc_micros());
    assert!(!parts.set_speed(-0.1));
    assert!(!parts.set_speed(f64::NAN));
    assert!(parts.set_speed(0.0));
    parts.paused = false;
    parts.advance(Duration::from_secs(99));
    assert_eq!(parts.utc_micros(), once.utc_micros());
    parts.seek(start);
    assert_eq!(parts.scaled_remainder, 0);
}

#[test]
fn time_of_day_committed_source_skips_debt_and_rebinds_after_restore() {
    let mut state = TimeSettings {
        speed: 60.,
        run_on_play: true,
        ..Default::default()
    }
    .initial_state();
    state.bind_committed_source(Some(8_000_000));
    let start = state.utc_micros();
    assert_eq!(state.utc_at_committed_tick(8_125_000), start + 7_500_000);
    state.step(9.0, Some(8_125_000));
    assert_eq!(state.utc_micros(), start + 7_500_000);
    state.step(100.0, Some(8_125_000));
    state.step(100.0, None);
    assert_eq!(state.utc_micros(), start + 7_500_000);
    state.bind_committed_source(Some(1_000));
    state.step(77.0, Some(1_000));
    assert_eq!(state.utc_micros(), start + 7_500_000);
    state.bind_committed_source(None);
    state.step(0.25, Some(100_000));
    assert_eq!(state.utc_micros(), start + 22_500_000);
}
