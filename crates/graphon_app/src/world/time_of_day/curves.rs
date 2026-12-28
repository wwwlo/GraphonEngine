use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct SunKey {
    pub hour: f32,
    pub azimuth_deg: f32,
    pub elevation_deg: f32,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct LightKey {
    pub elevation_deg: f32,
    pub tint: [f32; 3],
    pub intensity: f32,
    pub size: f32,
    pub ambient: f32,
}

impl SunKey {
    pub fn is_valid(&self) -> bool {
        (0.0..24.0).contains(&self.hour)
            && self.azimuth_deg.is_finite()
            && (-90.0..=90.0).contains(&self.elevation_deg)
    }
}
impl LightKey {
    pub fn is_valid(&self) -> bool {
        (-90.0..=90.0).contains(&self.elevation_deg)
            && self
                .tint
                .iter()
                .copied()
                .chain([self.intensity, self.size, self.ambient])
                .all(|v| (0.0..=32.0).contains(&v))
    }
    const NEUTRAL: Self = Self {
        elevation_deg: 0.,
        tint: [1.; 3],
        intensity: 1.,
        size: 1.,
        ambient: 1.,
    };
}
/// Curve keys are periodic at midnight. Look up both endpoints without allocating
/// or mutating authored order (the inspector may move any key independently).
pub(super) fn sample_sun(keys: &[SunKey], hour: f32) -> (f32, f32, bool) {
    let hour = hour.rem_euclid(24.);
    let Some(a) = keys.iter().min_by(|a, b| {
        (hour - a.hour)
            .rem_euclid(24.)
            .total_cmp(&(hour - b.hour).rem_euclid(24.))
    }) else {
        return (0., 0., false);
    };
    let next = keys.iter().filter(|k| k.hour != a.hour).min_by(|p, q| {
        (p.hour - a.hour)
            .rem_euclid(24.)
            .total_cmp(&(q.hour - a.hour).rem_euclid(24.))
    });
    let Some(b) = next else {
        return (a.azimuth_deg.rem_euclid(360.), a.elevation_deg, false);
    };
    let t = (hour - a.hour).rem_euclid(24.) / (b.hour - a.hour).rem_euclid(24.);
    let az0 = a.azimuth_deg.rem_euclid(360.);
    let arc = (b.azimuth_deg.rem_euclid(360.) - az0 + 180.).rem_euclid(360.) - 180.;
    (
        (az0 + arc * t).rem_euclid(360.),
        a.elevation_deg + (b.elevation_deg - a.elevation_deg) * t,
        b.elevation_deg > a.elevation_deg,
    )
}
pub(super) fn sample_light(keys: &[LightKey], elevation: f32) -> LightKey {
    let lo = keys
        .iter()
        .filter(|k| k.elevation_deg <= elevation)
        .max_by(|a, b| a.elevation_deg.total_cmp(&b.elevation_deg));
    let hi = keys
        .iter()
        .filter(|k| k.elevation_deg > elevation)
        .min_by(|a, b| a.elevation_deg.total_cmp(&b.elevation_deg));
    let (a, b) = match (lo, hi) {
        (Some(a), Some(b)) => (a, b),
        (Some(k), None) | (None, Some(k)) => return *k,
        _ => return LightKey::NEUTRAL,
    };
    let t = (elevation - a.elevation_deg) / (b.elevation_deg - a.elevation_deg);
    let mix = |x: f32, y: f32| x + (y - x) * t;
    LightKey {
        elevation_deg: elevation,
        tint: std::array::from_fn(|i| mix(a.tint[i], b.tint[i])),
        intensity: mix(a.intensity, b.intensity),
        size: mix(a.size, b.size),
        ambient: mix(a.ambient, b.ambient),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn sun(hour: f32, azimuth_deg: f32, elevation_deg: f32) -> SunKey {
        SunKey {
            hour,
            azimuth_deg,
            elevation_deg,
        }
    }
    #[test]
    fn time_of_day_curve_wraps_midnight_and_azimuth_independently() {
        let keys = [sun(1., 1., 10.), sun(23., 359., -10.)];
        let (az, el, rising) = sample_sun(&keys, 0.);
        assert!(az.abs() < 0.0001 && el.abs() < 0.0001 && rising);
        assert_eq!(sample_sun(&keys, 1.), (1., 10., false));
        assert_eq!(sample_sun(&keys, 12.), (0., 0., false));
        assert_eq!(sample_sun(&[sun(7., 90., 23.)], 4.5), (90., 23., false));
    }
    #[test]
    fn time_of_day_lighting_curve_clamps_and_interpolates() {
        let low = LightKey {
            elevation_deg: -6.,
            tint: [0., 0.25, 0.5],
            intensity: 0.,
            size: 2.,
            ambient: 0.,
        };
        let high = LightKey {
            elevation_deg: 6.,
            tint: [1., 0.75, 0.5],
            intensity: 2.,
            size: 0.,
            ambient: 1.,
        };
        let keys = [high, low];
        assert_eq!(sample_light(&keys, -90.), low);
        assert_eq!(sample_light(&keys, 90.), high);
        let sample = sample_light(&keys, 0.);
        assert_eq!(sample.tint, [0.5; 3]);
        assert_eq!(
            (sample.intensity, sample.size, sample.ambient),
            (1., 1., 0.5)
        );
    }
}
