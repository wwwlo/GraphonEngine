//! Manual weather lives in simulation time. Extraction is read-only.
use super::World;
use graphon_render::snapshot::{FogSettingsSnapshot, SkySource};
use serde::{Deserialize, Serialize};
mod rain;
pub(super) use rain::RoofCache;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    #[default]
    Authored,
    Clear,
    Cloudy,
    Overcast,
    Rain,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WeatherSettings {
    /// None bypasses all weather changes.
    pub manual: Option<Profile>,
    pub seed: u32,
}
impl WeatherSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
    pub fn runtime(self) -> WeatherRuntime {
        let mut r = WeatherRuntime::default();
        if let Some(p) = self.manual {
            r.transition_to(p, 0.);
        }
        r
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WeatherRuntime {
    from: [f32; 4],
    target: Profile,
    duration_us: u64,
    ticks: u64,
    remainder_us: u64,
    // Fractional microseconds prevent frame-rate dependent drift.
    fraction: f64,
    elapsed_us: u64,
    travel: [f64; 2],
    // Integrated contribution of the original wind, anchored at transition start.
    authored_seconds: f64,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct WeatherSample {
    pub weight: f32,
    pub coverage: f32,
    pub density: f32,
    pub extinction: f32,
    pub rain: f32,
    pub wind: [f32; 2],
    pub dimming: f32,
}
impl Profile {
    fn weights(self) -> [f32; 4] {
        match self {
            Self::Authored => [0.; 4],
            Self::Clear => [1., 0., 0., 0.],
            Self::Cloudy => [0., 1., 0., 0.],
            Self::Overcast => [0., 0., 1., 0.],
            Self::Rain => [0., 0., 0., 1.],
        }
    }
}
const STEP: u64 = 100_000;
impl WeatherRuntime {
    pub fn active(self) -> bool {
        self.target != Profile::Authored || self.elapsed_us < self.duration_us
    }
    pub fn target(self) -> Profile {
        self.target
    }
    pub fn remaining(self) -> f32 {
        (self.duration_us.saturating_sub(self.elapsed_us)) as f32 * 1e-6
    }
    pub(super) fn valid(self) -> bool {
        self.from.iter().all(|v| (0.0..=1.).contains(v))
            && self.from.iter().sum::<f32>() <= 1.00001
            && self.remainder_us < STEP
            && self.elapsed_us <= self.duration_us
            && self.duration_us <= 86_400_000_000
            && (0.0..1.).contains(&self.fraction)
            && (0.0..1e14).contains(&self.authored_seconds)
            && self.travel.iter().all(|v| v.is_finite() && v.abs() < 1e15)
    }
    pub fn transition_to(&mut self, target: Profile, seconds: f32) -> bool {
        if !(0.0..=86400.).contains(&seconds) {
            return false;
        }
        if !self.active() {
            *self = Self::default();
        }
        self.from = self.weights();
        self.target = target;
        self.duration_us = (f64::from(seconds) * 1e6).round() as u64;
        self.elapsed_us = 0;
        true
    }
    fn weights(self) -> [f32; 4] {
        let end = self.target.weights();
        if self.elapsed_us >= self.duration_us {
            return end;
        }
        let t = self.elapsed_us as f32 / self.duration_us as f32;
        let u = t * t * (3. - 2. * t);
        std::array::from_fn(|i| self.from[i] + (end[i] - self.from[i]) * u)
    }
    pub fn sample(self) -> WeatherSample {
        let [a, b, c, d] = self.weights();
        let w = a + b + c + d;
        // The authored contribution is applied by each consumer at extract.
        WeatherSample {
            weight: w.min(1.),
            coverage: 0.1 * a + 0.65 * b + 0.95 * (c + d),
            density: 0.25 * a + 0.40 * b + 0.42 * c + 0.46 * d,
            extinction: 3.912 * (a / 30000. + b / 15000. + c / 8000. + d / 2500.),
            // Water appears after cloud build-up, and clears before the sky.
            rain: 0.7 * ((d - 0.15) / 0.85).clamp(0., 1.),
            wind: [2. * a + 4. * b + 5. * c + 6. * d, 0.],
            dimming: 0.07 * b + 0.14 * c + 0.2 * d,
        }
    }
    pub fn advance(&mut self, dt: f32) {
        if !self.active() || !dt.is_finite() || dt <= 0. {
            return;
        }
        let us = f64::from(dt) * 1e6 + self.fraction;
        self.fraction = us.fract();
        let delta = us as u64;
        let total = self.remainder_us.saturating_add(delta);
        self.ticks = self.ticks.saturating_add(total / STEP);
        self.remainder_us = total % STEP;
        // Split at fixed tick boundaries. Integrate velocity instead of multiplying
        // the new speed by the age of the scene on every change.
        let mut left = delta;
        while left > 0 {
            let n = if self.elapsed_us >= self.duration_us {
                left
            } else {
                left.min(STEP - self.elapsed_us % STEP)
                    .min(self.duration_us - self.elapsed_us)
            };
            let start = self.sample();
            self.elapsed_us = self.elapsed_us.saturating_add(n).min(self.duration_us);
            let end = self.sample();
            self.authored_seconds += f64::from(2. - start.weight - end.weight) * 0.5e-6 * n as f64;
            for i in 0..2 {
                self.travel[i] += f64::from(start.wind[i] + end.wind[i]) * 0.5e-6 * n as f64;
            }
            left -= n;
        }
    }
}
impl World {
    pub fn set_weather_settings(&mut self, s: WeatherSettings) {
        self.weather = s;
        self.weather_runtime = s.runtime();
        self.weather_runtime.authored_seconds = f64::from(self.time_s);
        self.weather_preview = false;
        self.touch();
    }
    pub fn transition_weather(&mut self, p: Profile, seconds: f32) -> bool {
        let starting = !self.weather_runtime.active();
        if !self.weather_runtime.transition_to(p, seconds) {
            return false;
        }
        if starting {
            self.weather_runtime.authored_seconds = f64::from(self.time_s);
        }
        self.weather_preview = !self.playing;
        true
    }
    pub(super) fn weather_extract(
        &self,
        sky: &mut SkySource,
        day: &mut super::time_of_day::ResolvedDaylight,
        fog: &mut FogSettingsSnapshot,
    ) {
        if !self.weather_runtime.active() {
            return;
        }
        let s = self.weather_runtime.sample();
        if let SkySource::Atmosphere(air) = sky {
            let c = &mut air.clouds;
            c.coverage = c.coverage * (1. - s.weight) + s.coverage;
            c.density = c.density * (1. - s.weight) + s.density;
            let r = self.weather_runtime;
            let correction = if r.target == Profile::Authored {
                s.weight / r.from.iter().sum::<f32>().max(1e-6)
            } else {
                1.
            };
            c.weather_offset = Some(std::array::from_fn(|i| {
                let base = c.wind_mps[i];
                let phase = (r.travel[i] + r.authored_seconds * f64::from(base)) as f32;
                phase * correction + self.time_s * base * (1. - correction)
            }));
            for i in 0..2 {
                c.wind_mps[i] = c.wind_mps[i] * (1. - s.weight) + s.wind[i];
            }
        }
        if self.time_overrides.intensity.is_none() {
            day.sun.intensity *= 1. - s.dimming;
        }
        if self.time_overrides.ambient_sky.is_none() {
            day.ambient_sky *= 1. - s.dimming * 0.35;
        }
        if self.time_overrides.ambient_ground.is_none() {
            day.ambient_ground *= 1. - s.dimming * 0.35;
        }
        fog.density = fog.density * (1. - s.weight) + s.extinction;
        for i in 0..2 {
            fog.wind[i] = fog.wind[i] * (1. - s.weight) + s.wind[i];
        }
    }
}
