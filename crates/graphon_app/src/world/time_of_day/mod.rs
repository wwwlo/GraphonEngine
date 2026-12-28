//! Scene-owned clock and daylight profile. Authored World.sun is never overwritten by automation.
pub mod clock;
mod curves;
pub mod events;
pub mod lunar;
mod resolve;
pub mod season;
pub mod solar;
pub mod stars;

pub use curves::{LightKey, SunKey};
pub use resolve::{CelestialCache, ResolvedDaylight, SunOverrides};
use serde::{Deserialize, Serialize};
use solar::{HorizontalPosition, Observer};

pub const MICROS_PER_DAY: i64 = 86_400_000_000;
pub(super) fn local_micros(utc: i64, offset: i16) -> i64 {
    (utc.rem_euclid(MICROS_PER_DAY) + i64::from(offset) * 60_000_000).rem_euclid(MICROS_PER_DAY)
}
pub(super) fn local_hour(utc: i64, offset: i16) -> f32 {
    // Keep civil hours in [0, 24) even during the last half-ULP before midnight.
    ((local_micros(utc, offset) as f64 / 3_600_000_000.) as f32)
        .min(f32::from_bits(24f32.to_bits() - 1))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeMode {
    #[default]
    Manual,
    Curve,
    Astronomy,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NightSettings {
    pub moon_enabled: bool,
    pub stars_enabled: bool,
    /// Authored HDRI/Graph already contain their own sky: do not overlay by default.
    pub overlay_authored_sky: bool,
    pub moon_brightness: f32,
    pub stars_brightness: f32,
    pub moon_ambient: f32,
    /// Optional artist-authored world azimuth/elevation (Curve mode only).
    pub curve_moon_angles: Option<[f32; 2]>,
}
impl Default for NightSettings {
    fn default() -> Self {
        Self {
            moon_enabled: true,
            stars_enabled: true,
            overlay_authored_sky: false,
            moon_brightness: 1.0,
            stars_brightness: 0.65,
            moon_ambient: 0.075,
            curve_moon_angles: None,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TimeOfDaySettings {
    pub mode: TimeMode,
    pub clock: clock::TimeSettings,
    pub observer: Observer,
    pub curve: Vec<SunKey>,
    pub morning: Vec<LightKey>,
    pub evening: Vec<LightKey>,
    pub night: NightSettings,
    pub horizon_deg: f64,
    pub seasons: season::SeasonSettings,
}

impl Default for TimeOfDaySettings {
    fn default() -> Self {
        let sk = |hour, azimuth_deg, elevation_deg| SunKey {
            hour,
            azimuth_deg,
            elevation_deg,
        };
        let profile = vec![
            LightKey {
                elevation_deg: -6.,
                tint: [1.; 3],
                intensity: 0.,
                size: 1.,
                ambient: 0.04,
            },
            LightKey {
                elevation_deg: 0.,
                tint: [1.; 3],
                intensity: 0.,
                size: 1.,
                ambient: 0.35,
            },
            LightKey {
                elevation_deg: 8.,
                tint: [1.; 3],
                intensity: 1.,
                size: 1.,
                ambient: 1.,
            },
        ];
        Self {
            mode: TimeMode::Manual,
            clock: Default::default(),
            observer: Default::default(),
            curve: vec![
                sk(0., 0., -50.),
                sk(6., 90., 0.),
                sk(12., 180., 50.),
                sk(18., 270., 0.),
            ],
            morning: profile.clone(),
            evening: profile,
            night: Default::default(),
            horizon_deg: 0.,
            seasons: Default::default(),
        }
    }
}
impl TimeOfDaySettings {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }
    pub fn is_valid(&self) -> bool {
        fn keys<T>(keys: &[T], valid: impl Fn(&T) -> bool, axis: impl Fn(&T) -> f32) -> bool {
            // Fixed authoring bound also caps per-frame interpolation cost. Nonfinite coordinates
            // and duplicate knot positions cannot describe a single-valued piecewise linear curve.
            !keys.is_empty()
                && keys.len() <= 256
                && keys
                    .iter()
                    .enumerate()
                    .all(|(i, k)| valid(k) && !keys[..i].iter().any(|a| axis(a) == axis(k)))
        }
        let n = &self.night;
        self.clock.is_valid()
            && (-90.0..=90.0).contains(&self.observer.latitude_deg)
            && (-180.0..=180.0).contains(&self.observer.longitude_deg)
            && self.observer.north_yaw_deg.is_finite()
            && (-90.0..=90.0).contains(&self.horizon_deg)
            && self.seasons.is_valid()
            && [n.moon_brightness, n.stars_brightness, n.moon_ambient]
                .into_iter()
                .all(|v| (0.0..=65504.0).contains(&v))
            && n.curve_moon_angles
                .is_none_or(|[az, el]| az.is_finite() && (-90.0..=90.0).contains(&el))
            && keys(&self.curve, SunKey::is_valid, |k| k.hour)
            && keys(&self.morning, LightKey::is_valid, |k| k.elevation_deg)
            && keys(&self.evening, LightKey::is_valid, |k| k.elevation_deg)
    }
    /// The base cycle, without sequence/preview overrides. Manual has no astronomical events.
    pub fn base_position(&self, utc_micros: i64) -> HorizontalPosition {
        match self.mode {
            TimeMode::Astronomy => solar::solar_position(utc_micros, self.observer),
            TimeMode::Curve => {
                let (az, el, _) = curves::sample_sun(
                    &self.curve,
                    local_hour(utc_micros, self.clock.utc_offset_minutes),
                );
                HorizontalPosition {
                    azimuth_deg: az as f64,
                    elevation_deg: el as f64,
                }
            }
            TimeMode::Manual => HorizontalPosition {
                azimuth_deg: 0.,
                elevation_deg: 0.,
            },
        }
    }
}
