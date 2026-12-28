//! Meteorological seasons begin at local midnight on March/June/September/December 1.
use super::clock::{CivilDateTime, DAY_US};
use graphon_alife::CalendarSeason;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hemisphere {
    #[default]
    Auto,
    North,
    South,
    Off,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SeasonProfile {
    pub tint: [f32; 3],
    pub ambient: f32,
}
impl Default for SeasonProfile {
    fn default() -> Self {
        Self {
            tint: [1.; 3],
            ambient: 1.,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SeasonSettings {
    pub hemisphere: Hemisphere,
    /// Spring, summer, autumn, winter. Each key is reached at its local start.
    pub profiles: [SeasonProfile; 4],
}
impl Default for SeasonSettings {
    fn default() -> Self {
        Self {
            hemisphere: Hemisphere::Auto,
            profiles: [SeasonProfile::default(); 4],
        }
    }
}
impl SeasonSettings {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
    pub fn is_valid(&self) -> bool {
        self.profiles.iter().all(|p| {
            p.tint
                .iter()
                .copied()
                .chain([p.ambient])
                .all(|x| (0.0..=32.0).contains(&x))
        })
    }
    pub fn southern(&self, latitude: f64) -> Option<bool> {
        match self.hemisphere {
            Hemisphere::Off => None,
            Hemisphere::Auto if !latitude.is_finite() || latitude == 0.0 => None,
            Hemisphere::Auto => Some(latitude < 0.),
            Hemisphere::North => Some(false),
            Hemisphere::South => Some(true),
        }
    }
    pub fn season(&self, utc: i64, offset: i16, latitude: f64) -> Option<(CalendarSeason, f32)> {
        let south = self.southern(latitude)?;
        let local = CivilDateTime::from_utc_micros(utc, offset);
        let (year, month, north) = match local.month {
            3..=5 => (local.year, 3, 0),
            6..=8 => (local.year, 6, 1),
            9..=11 => (local.year, 9, 2),
            12 => (local.year, 12, 3),
            _ => (local.year - 1, 12, 3),
        };
        let idx = (north + if south { 2 } else { 0 }) % 4;
        let date = |y, m| {
            CivilDateTime {
                year: y,
                month: m,
                day: 1,
                hour: 0,
                minute: 0,
                second: 0,
            }
            .to_utc_micros(offset)
        };
        let (next_y, next_m) = if month == 12 {
            (year + 1, 3)
        } else {
            (year, month + 3)
        };
        let start = date(year, month).unwrap_or(i64::MIN);
        let end = date(next_y, next_m).unwrap_or(i64::MAX);
        let span = end.saturating_sub(start).max(DAY_US);
        Some((
            CalendarSeason::ALL[idx],
            (utc.saturating_sub(start) as f64 / span as f64).clamp(0., 1.) as f32,
        ))
    }
    pub fn lighting(&self, utc: i64, offset: i16, latitude: f64) -> ([f32; 3], f32) {
        if self.profiles == [SeasonProfile::default(); 4] {
            return ([1.; 3], 1.);
        }
        let Some((season, t)) = self.season(utc, offset, latitude) else {
            return ([1.; 3], 1.);
        };
        let i = season as usize;
        let (a, b) = (self.profiles[i], self.profiles[(i + 1) % 4]);
        let blend = |a: f32, b: f32| a + (b - a) * t;
        (
            std::array::from_fn(|j| blend(a.tint[j], b.tint[j])),
            blend(a.ambient, b.ambient),
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn time_of_day_seasons() {
        let mut s = SeasonSettings::default();
        let utc = |y, m, d| {
            CivilDateTime {
                year: y,
                month: m,
                day: d,
                hour: 0,
                minute: 0,
                second: 0,
            }
            .to_utc_micros(330)
            .unwrap()
        };
        let leap = utc(2024, 2, 29);
        assert_eq!(s.season(leap, 330, 1.).unwrap().0, CalendarSeason::Winter);
        assert_eq!(s.season(leap, 330, -1.).unwrap().0, CalendarSeason::Summer);
        assert_eq!(s.season(leap, 330, 0.), None);
        assert_eq!(
            s.season(utc(2024, 3, 1), 330, 1.),
            Some((CalendarSeason::Spring, 0.))
        );
        let dec = s.season(utc(2023, 12, 1), 330, 1.).unwrap();
        assert_eq!(dec, (CalendarSeason::Winter, 0.));
        assert!((s.season(utc(2024, 1, 1), 330, 1.).unwrap().1 - 31. / 91.).abs() < 1e-6);
        s.hemisphere = Hemisphere::South;
        assert_eq!(s.season(leap, 330, 0.).unwrap().0, CalendarSeason::Summer);
        s.profiles[1].ambient = 0.;
        assert!(s.lighting(leap, 330, 0.).1 > 0.9);
    }
}
