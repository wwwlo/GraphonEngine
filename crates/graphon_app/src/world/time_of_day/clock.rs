//! Gregorian scene time. UTC is a signed count of microseconds from 1970-01-01.
//! No OS clock, locale, leap seconds, DST database or render-frame dependency.
use super::events::EventCursor;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

pub const SECOND_US: i64 = 1_000_000;
pub const DAY_US: i64 = 86_400 * SECOND_US;
const RATE_SCALE: u64 = 1_000_000;
// input nanoseconds × rate in millionths / 1e9 = calendar microseconds.
const RATE_DIVISOR: u64 = 1_000_000_000;
const UNIX_EPOCH_DAYS: i64 = days_before_year(1970);
const ERA_DAYS: i64 = 146_097;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CivilDateTime {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl Default for CivilDateTime {
    fn default() -> Self {
        Self {
            year: 2000,
            month: 1,
            day: 1,
            hour: 12,
            minute: 0,
            second: 0,
        }
    }
}

const fn days_before_year(year: i32) -> i64 {
    let y = year as i64 - 1;
    365 * y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400)
}

fn month_days(year: i32, month: u8) -> u8 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl CivilDateTime {
    pub fn to_utc_micros(self, utc_offset_minutes: i16) -> Option<i64> {
        if !(1..=12).contains(&self.month)
            || !(1..=month_days(self.year, self.month)).contains(&self.day)
            || self.hour > 23
            || self.minute > 59
            || self.second > 59
            || !(-1439..=1439).contains(&utc_offset_minutes)
        {
            return None;
        }
        let days = days_before_year(self.year) - UNIX_EPOCH_DAYS
            + (1..self.month)
                .map(|m| i64::from(month_days(self.year, m)))
                .sum::<i64>()
            + i64::from(self.day)
            - 1;
        let seconds = i128::from(days) * 86_400
            + i128::from(self.hour) * 3600
            + i128::from(self.minute) * 60
            + i128::from(self.second)
            - i128::from(utc_offset_minutes) * 60;
        i64::try_from(seconds * i128::from(SECOND_US)).ok()
    }

    pub fn from_utc_micros(utc_micros: i64, utc_offset_minutes: i16) -> Self {
        // Divide before applying offset, so even an extreme save cannot overflow.
        let seconds = utc_micros.div_euclid(SECOND_US) + i64::from(utc_offset_minutes) * 60;
        let day = seconds.div_euclid(86_400) + UNIX_EPOCH_DAYS;
        let within_day = seconds.rem_euclid(86_400);
        let mut year = (day.div_euclid(ERA_DAYS) * 400 + 1) as i32;
        // A 400-year Gregorian era contains 146097 days. Estimate year with the
        // average length; correction is at most one year (no search by age).
        year += (day.rem_euclid(ERA_DAYS) * 400 / ERA_DAYS) as i32;
        if day < days_before_year(year) {
            year -= 1;
        } else if day >= days_before_year(year + 1) {
            year += 1;
        }
        let mut ordinal = day - days_before_year(year);
        let mut month = 1;
        while month < 12 && ordinal >= i64::from(month_days(year, month)) {
            ordinal -= i64::from(month_days(year, month));
            month += 1;
        }
        Self {
            year,
            month,
            day: (ordinal + 1) as u8,
            hour: (within_day / 3600) as u8,
            minute: (within_day % 3600 / 60) as u8,
            second: (within_day % 60) as u8,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TimeSettings {
    pub initial_local: CivilDateTime,
    pub utc_offset_minutes: i16,
    /// Calendar seconds per simulated second (resolution: one millionth).
    pub speed: f64,
    pub run_on_play: bool,
}

impl Default for TimeSettings {
    fn default() -> Self {
        Self {
            initial_local: CivilDateTime::default(),
            utc_offset_minutes: 0,
            speed: 1.,
            run_on_play: false,
        }
    }
}

fn valid_speed(speed: f64) -> bool {
    speed.is_finite() && (0.0..=1_000_000_000.0).contains(&speed)
}

impl TimeSettings {
    pub fn is_valid(&self) -> bool {
        (1..=9999).contains(&self.initial_local.year)
            && self
                .initial_local
                .to_utc_micros(self.utc_offset_minutes)
                .is_some()
            && valid_speed(self.speed)
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn initial_state(&self) -> TimeState {
        let config = if self.is_valid() {
            *self
        } else {
            Self::default()
        };
        let utc = config
            .initial_local
            .to_utc_micros(config.utc_offset_minutes)
            .expect("validated civil date");
        let mut state = TimeState {
            utc_micros: utc,
            speed: config.speed,
            paused: !config.run_on_play,
            scaled_remainder: 0,
            fractional_input_ns: 0.,
            events: EventCursor::default(),
            source: DeltaSource::SimulationFrame,
            discontinuity: next_discontinuity(),
            preview_playing: false,
        };
        state.events.reset(utc);
        state
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum DeltaSource {
    #[default]
    SimulationFrame,
    Committed {
        elapsed_us: u128,
    },
}

fn next_discontinuity() -> u64 {
    static SERIAL: AtomicU64 = AtomicU64::new(1);
    SERIAL.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimeState {
    pub utc_micros: i64,
    pub speed: f64,
    pub paused: bool,
    #[serde(default)]
    scaled_remainder: u64,
    #[serde(default)]
    fractional_input_ns: f64,
    #[serde(default, skip_serializing_if = "EventCursor::is_empty")]
    pub events: EventCursor,
    #[serde(skip)]
    source: DeltaSource,
    #[serde(skip, default = "next_discontinuity")]
    pub discontinuity: u64,
    #[serde(skip)]
    pub(crate) preview_playing: bool,
}

impl Default for TimeState {
    fn default() -> Self {
        TimeSettings::default().initial_state()
    }
}

impl TimeState {
    pub fn utc_micros(&self) -> i64 {
        self.utc_micros
    }

    pub(crate) fn invalidate_history(&mut self) {
        self.discontinuity = next_discontinuity();
    }

    pub fn is_valid(&self) -> bool {
        valid_speed(self.speed)
            && self.scaled_remainder < RATE_DIVISOR
            && (0.0..1.0).contains(&self.fractional_input_ns)
            && self.events.is_valid_for(self.utc_micros)
    }

    pub fn set_speed(&mut self, speed: f64) -> bool {
        if !valid_speed(speed) {
            return false;
        }
        self.speed = speed;
        true
    }

    pub fn seek(&mut self, utc_micros: i64) {
        self.utc_micros = utc_micros;
        self.scaled_remainder = 0;
        self.fractional_input_ns = 0.;
        self.discontinuity = next_discontinuity();
        self.events.reset(utc_micros);
    }

    fn scaled_time_after(&self, nanos: u128) -> (i64, u64) {
        if self.paused || self.speed <= 0. {
            return (self.utc_micros, self.scaled_remainder);
        }
        let rate = (self.speed * RATE_SCALE as f64).round() as u128;
        let scaled = nanos
            .saturating_mul(rate)
            .saturating_add(u128::from(self.scaled_remainder));
        let micros = scaled / u128::from(RATE_DIVISOR);
        let headroom = (i128::from(i64::MAX) - i128::from(self.utc_micros)) as u128;
        if micros >= headroom {
            return (i64::MAX, 0);
        }
        (
            (i128::from(self.utc_micros) + micros as i128) as i64,
            (scaled % u128::from(RATE_DIVISOR)) as u64,
        )
    }

    fn advance_ns(&mut self, nanos: u128) {
        (self.utc_micros, self.scaled_remainder) = self.scaled_time_after(nanos);
    }

    pub fn advance(&mut self, delta: Duration) {
        self.advance_ns(delta.as_nanos());
    }

    pub fn bind_committed_source(&mut self, elapsed: Option<u128>) {
        self.source = elapsed.map_or(DeltaSource::SimulationFrame, |elapsed_us| {
            DeltaSource::Committed { elapsed_us }
        });
    }

    /// A-Life population can query the exact calendar at its own committed tick.
    pub fn utc_at_committed_tick(&self, elapsed_us: u128) -> i64 {
        match self.source {
            DeltaSource::Committed { elapsed_us: base } => {
                self.scaled_time_after(elapsed_us.saturating_sub(base).saturating_mul(1000))
                    .0
            }
            DeltaSource::SimulationFrame => self.utc_micros,
        }
    }

    pub fn step(&mut self, dt: f32, elapsed: Option<u128>) {
        match self.source {
            DeltaSource::Committed { elapsed_us } => {
                if let Some(now) = elapsed {
                    self.advance_ns(now.saturating_sub(elapsed_us).saturating_mul(1000));
                    self.source = DeltaSource::Committed { elapsed_us: now };
                }
            }
            DeltaSource::SimulationFrame
                if !self.paused && self.speed > 0. && dt.is_finite() && dt > 0. =>
            {
                let nanos = f64::from(dt) * 1e9 + self.fractional_input_ns;
                self.fractional_input_ns = nanos.fract();
                self.advance_ns(nanos as u128);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "clock_tests.rs"]
mod tests;
