//! Bounded calendar delivery. One event per world frame keeps payload / chronology
//! intact in the frame-activated behavior scheduler. Scanning is limited to four
//! civil days per step; an unsatisfied interval is carried by the save checkpoint.
use super::{
    clock::{CivilDateTime, DAY_US, SECOND_US},
    SunKey, TimeMode, TimeOfDaySettings,
};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CalendarEventKind {
    Sunrise,
    Sunset,
    SeasonChanged,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct CalendarEvent {
    pub utc: i64,
    pub kind: CalendarEventKind,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EventCursor {
    scanned: Option<i64>,
    last_clock: Option<i64>,
    signature: Option<u64>,
    ready: VecDeque<CalendarEvent>,
    #[serde(skip)]
    day_cache: Option<(i64, Vec<CalendarEvent>)>,
}
impl EventCursor {
    pub fn reset(&mut self, utc: i64) {
        *self = Self {
            scanned: Some(utc),
            ..Default::default()
        };
    }
    /// Debug stepping advances committed time without running Frame listeners.
    /// Keep the entire unscanned interval in the serializable cursor.
    pub(crate) fn defer(&mut self, previous: i64, current: i64) {
        self.scanned.get_or_insert(previous);
        self.last_clock = Some(current);
    }

    pub fn is_empty(&self) -> bool {
        self.ready.is_empty() && (self.last_clock.is_none() || self.scanned == self.last_clock)
    }
    pub fn is_valid_for(&self, current: i64) -> bool {
        self.ready.len() <= 258
            && (self.ready.is_empty() || (self.signature.is_some() && self.last_clock.is_some()))
            && self.scanned.is_none_or(|s| s <= current)
            && self.last_clock.is_none_or(|t| t == current)
            && self
                .ready
                .iter()
                .all(|e| self.scanned.is_some_and(|s| e.utc <= s))
            && self
                .ready
                .iter()
                .zip(self.ready.iter().skip(1))
                .all(|(a, b)| a < b)
    }
    fn poll(&mut self, s: &TimeOfDaySettings, prev: i64, now: i64) -> Option<CalendarEvent> {
        let sig = source_signature(s);
        if now < prev
            || self.signature.is_some_and(|x| x != sig)
            || self.last_clock.is_some_and(|x| x != prev)
        {
            self.reset(now);
        }
        self.signature = Some(sig);
        self.last_clock = Some(now);
        if let Some(e) = self.ready.pop_front() {
            return Some(e);
        }
        let mut scanned = self.scanned.unwrap_or(prev);
        for _ in 0..4 {
            if scanned >= now {
                break;
            }
            let first = scanned + 1;
            let start = local_midnight(first, s.clock.utc_offset_minutes);
            if self.day_cache.as_ref().is_none_or(|(t, _)| *t != start) {
                self.day_cache = Some((start, day_events(s, start)));
            }
            // Saturation at the end of representable UTC must still progress.
            let end = (i128::from(start) + i128::from(DAY_US) - 1).min(i128::from(now)) as i64;
            if end < first {
                scanned = now;
                break;
            }
            let (_, events) = self.day_cache.as_ref().unwrap();
            self.ready.extend(
                events
                    .iter()
                    .copied()
                    .filter(|e| e.utc >= first && e.utc <= end),
            );
            scanned = end;
            if !self.ready.is_empty() {
                break;
            }
        }
        self.scanned = Some(scanned);
        self.ready.pop_front()
    }
}

/// Persist a deterministic configuration stamp, excluding continuously varying outputs,
/// cinematic overrides and unrelated artistic settings. No scene allocations per frame.
fn source_signature(s: &TimeOfDaySettings) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    let mut mix = |n: u64| h = (h ^ n).wrapping_mul(0x100000001b3);
    mix(s.mode as u64);
    mix(s.clock.utc_offset_minutes as u64);
    mix(s.seasons.hemisphere as u64);
    mix(s.observer.latitude_deg.to_bits());
    mix(s.observer.longitude_deg.to_bits());
    mix(s.horizon_deg.to_bits());
    if s.mode == TimeMode::Curve {
        for k in &s.curve {
            mix(k.hour.to_bits() as u64);
            mix(k.elevation_deg.to_bits() as u64);
        }
    }
    h
}
fn local_midnight(t: i64, offset: i16) -> i64 {
    let o = i128::from(offset) * 60_000_000;
    let start = (i128::from(t) + o).div_euclid(i128::from(DAY_US)) * i128::from(DAY_US) - o;
    start.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}
/// Predictions for the local calendar day containing `utc`. Does not consume Play events.
pub fn day_events(s: &TimeOfDaySettings, utc: i64) -> Vec<CalendarEvent> {
    let start = local_midnight(utc, s.clock.utc_offset_minutes);
    let mut output = match s.mode {
        TimeMode::Manual => return Vec::new(),
        TimeMode::Curve => curve_crossings(&s.curve, s.horizon_deg, start),
        TimeMode::Astronomy => {
            astronomy_crossings(start, |t| s.base_position(t).elevation_deg - s.horizon_deg)
        }
    };
    let date = CivilDateTime::from_utc_micros(start, s.clock.utc_offset_minutes);
    if s.seasons.southern(s.observer.latitude_deg).is_some() && date.day == 1 && date.month % 3 == 0
    {
        output.push(CalendarEvent {
            utc: start,
            kind: CalendarEventKind::SeasonChanged,
        });
    }
    output.sort_unstable();
    output.dedup();
    output
}

/// Linear segments are solved directly. Across a zero plateau use its first knot
/// only if the two nearest nonzero endpoints lie on opposite sides; tangency is silent.
fn curve_crossings(keys: &[SunKey], horizon: f64, midnight: i64) -> Vec<CalendarEvent> {
    let mut knots: Vec<_> = keys
        .iter()
        .filter(|k| k.hour.is_finite() && k.elevation_deg.is_finite())
        .map(|k| {
            (
                (f64::from(k.hour) * 3_600_000_000.).round() as i64,
                f64::from(k.elevation_deg) - horizon,
            )
        })
        .collect();
    knots.sort_by_key(|k| k.0);
    let mut out = Vec::new();
    let n = knots.len();
    for (i, &(t0, v0)) in knots.iter().enumerate() {
        if v0 == 0. {
            continue;
        }
        let mut j = (i + 1) % n;
        let first = j;
        while j != i && knots[j].1 == 0. {
            j = (j + 1) % n
        }
        let (t1, v1) = knots[j];
        if v0.is_sign_positive() == v1.is_sign_positive() {
            continue;
        }
        let at = if first != j {
            knots[first].0
        } else {
            t0 + ((t1 - t0).rem_euclid(DAY_US) as f64 * (-v0 / (v1 - v0))).round() as i64
        };
        out.push(CalendarEvent {
            utc: midnight.saturating_add(at.rem_euclid(DAY_US)),
            kind: if v1 > v0 {
                CalendarEventKind::Sunrise
            } else {
                CalendarEventKind::Sunset
            },
        });
    }
    out
}
fn bisect(mut lo: i64, mut hi: i64, predicate: impl Fn(i64) -> bool, tolerance: i64) -> i64 {
    while hi - lo > tolerance {
        let mid = lo + (hi - lo) / 2;
        if predicate(mid) {
            hi = mid
        } else {
            lo = mid
        }
    }
    hi
}
/// Locate extrema of geometric elevation before solving the monotone brackets. A short
/// polar day/night can contain two roots between adjacent coarse elevation samples.
fn astronomy_crossings(midnight: i64, height: impl Fn(i64) -> f64) -> Vec<CalendarEvent> {
    let end = midnight.saturating_add(DAY_US);
    let lo = midnight.saturating_sub(2 * SECOND_US);
    let hi = end.saturating_add(2 * SECOND_US);
    let slope = |t: i64| height(t.saturating_add(SECOND_US)) - height(t.saturating_sub(SECOND_US));
    let mut knots = vec![lo];
    let mut a = lo;
    let mut da = slope(a);
    while a < hi {
        let b = a.saturating_add(3_600 * SECOND_US).min(hi);
        let db = slope(b);
        if (da > 0.) != (db > 0.) {
            let at = bisect(a, b, |t| (slope(t) > 0.) == (db > 0.), 1_000);
            knots.push(at);
        }
        knots.push(b);
        a = b;
        da = db;
    }
    knots.sort_unstable();
    knots.dedup();
    let mut out = Vec::new();
    let mut last = None;
    let mut first_zero = None;
    for t in knots {
        let h = height(t);
        if h.abs() < 1e-10 {
            first_zero.get_or_insert(t);
            continue;
        }
        if let Some((p, ph)) = last {
            if (h > 0.) != (ph > 0.) {
                let utc =
                    first_zero.unwrap_or_else(|| bisect(p, t, |x| (height(x) > 0.) == (h > 0.), 1));
                if utc >= midnight && utc < end {
                    out.push(CalendarEvent {
                        utc,
                        kind: if h > 0. {
                            CalendarEventKind::Sunrise
                        } else {
                            CalendarEventKind::Sunset
                        },
                    })
                }
            }
        }
        last = Some((t, h));
        first_zero = None;
    }
    out
}

impl CalendarEvent {
    pub(crate) fn graph_event(self, settings: &TimeOfDaySettings) -> graphon_behavior::BgEvent {
        use graphon_behavior::{
            time_nodes::{SEASON_CHANGED, SUNRISE, SUNSET},
            BgEvent, BgValue,
        };
        let name = match self.kind {
            CalendarEventKind::Sunrise => SUNRISE,
            CalendarEventKind::Sunset => SUNSET,
            CalendarEventKind::SeasonChanged => SEASON_CHANGED,
        };
        let r = reading(settings, self.utc, 0.0);
        BgEvent::new(
            name,
            0,
            0,
            [
                ("utc_micros", BgValue::Str(self.utc.to_string())),
                ("local_date", BgValue::Str(r.local_date)),
                ("hours", BgValue::F32(r.local_hours)),
                ("season", BgValue::Str(r.season.unwrap_or("").to_owned())),
            ],
        )
    }
}
pub(crate) fn reading(
    settings: &TimeOfDaySettings,
    utc: i64,
    speed: f64,
) -> graphon_behavior::time_nodes::CalendarReading {
    let offset = settings.clock.utc_offset_minutes;
    let d = CivilDateTime::from_utc_micros(utc, offset);
    let season = settings
        .seasons
        .season(utc, offset, settings.observer.latitude_deg);
    graphon_behavior::time_nodes::CalendarReading {
        utc_micros: utc,
        local_hours: super::local_hour(utc, offset),
        speed: speed as f32,
        local_date: format!("{:04}-{:02}-{:02}", d.year, d.month, d.day),
        season: season.map(|(s, _)| s.as_str()),
        season_fraction: season.map_or(0., |(_, f)| f),
    }
}
impl crate::world::World {
    pub(crate) fn dispatch_time_of_day_interval(&mut self, previous: i64, current: i64) {
        if previous == current && self.time_state.events.is_empty() {
            return;
        }
        if let Some(event) = self
            .time_state
            .events
            .poll(&self.time_of_day, previous, current)
        {
            self.queue_play_event(crate::world::GameEvent::Calendar(
                event.graph_event(&self.time_of_day),
            ));
        }
    }
    pub(crate) fn seek_local_calendar_hour(&mut self, h: f32) -> bool {
        if !(0.0..24.).contains(&h) {
            return false;
        }
        let utc = local_midnight(
            self.time_state.utc_micros,
            self.time_of_day.clock.utc_offset_minutes,
        )
        .saturating_add((f64::from(h) * 3_600_000_000.).round() as i64);
        self.seek_time_of_day(utc)
    }
}

#[cfg(test)]
#[path = "event_tests.rs"]
mod tests;
