use super::{
    curves::{sample_light, sample_sun},
    local_hour, local_micros, lunar,
    solar::{self, HorizontalPosition, Observer},
    stars, TimeMode, TimeOfDaySettings,
};
use crate::world::{
    camera::{sun_angles, sun_dir_from_angles},
    SkyMode, World,
};
use glam::Vec3;
use graphon_render::snapshot::{CelestialSnapshot, DirectionalSnapshot};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SunOverrides {
    pub hours: Option<f32>,
    pub azimuth_deg: Option<f32>,
    pub elevation_deg: Option<f32>,
    pub color: Option<[f32; 3]>,
    pub intensity: Option<f32>,
    pub ambient_sky: Option<[f32; 3]>,
    pub ambient_ground: Option<[f32; 3]>,
}
impl SunOverrides {
    pub(crate) fn is_light_path(path: &str) -> bool {
        matches!(
            path,
            "sun.azimuth"
                | "sun.elevation"
                | "sun.intensity"
                | "sun.color"
                | "ambient.sky"
                | "ambient.ground"
        )
    }
    pub(crate) fn apply(&mut self, path: &str, value: crate::sequence::SeqValue) -> bool {
        use crate::sequence::SeqValue;
        // A malformed track cannot replace time, direction or radiance with NaN.
        match (path, value) {
            ("time_of_day.hours", SeqValue::F32(v)) if v.is_finite() => self.hours = Some(v),
            ("sun.azimuth", SeqValue::F32(v)) if v.is_finite() => self.azimuth_deg = Some(v),
            ("sun.elevation", SeqValue::F32(v)) if v.is_finite() => self.elevation_deg = Some(v),
            ("sun.intensity", SeqValue::F32(v)) if v.is_finite() => {
                self.intensity = Some(v.max(0.))
            }
            ("sun.color", SeqValue::Vec3(v)) if v.iter().all(|x| x.is_finite()) => {
                self.color = Some(v)
            }
            ("ambient.sky", SeqValue::Vec3(v)) if v.iter().all(|x| x.is_finite()) => {
                self.ambient_sky = Some(v)
            }
            ("ambient.ground", SeqValue::Vec3(v)) if v.iter().all(|x| x.is_finite()) => {
                self.ambient_ground = Some(v)
            }
            (p, _) => return p == "time_of_day.hours" || Self::is_light_path(p),
        }
        true
    }
    pub fn display_utc(&self, utc: i64, offset: i16) -> i64 {
        let Some(hour) = self.hours.filter(|h| h.is_finite()) else {
            return utc;
        };
        let micros = (hour.rem_euclid(24.) as f64 * 3_600_000_000.).round() as i64;
        utc.saturating_add(micros - local_micros(utc, offset))
    }
}
#[derive(Clone, Copy, Debug)]
pub struct ResolvedDaylight {
    pub sun: DirectionalSnapshot,
    pub ambient_sky: Vec3,
    pub ambient_ground: Vec3,
    pub azimuth_deg: f32,
    pub elevation_deg: f32,
    pub rising: bool,
    pub celestial: CelestialSnapshot,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct OrbitKey {
    utc: i64,
    observer: Observer,
    solar: bool,
    moon: bool,
    stars: bool,
}
#[derive(Clone, Copy, Debug, Default)]
struct Orbits {
    sun_angles: [f32; 2],
    rising: bool,
    moon_angles: [f32; 2],
    moon_phase: f32,
    moon_radius_rad: f32,
    moon_light: [f32; 3],
    star_axes: [[f32; 3]; 3],
}
/// Orbital position is shared by the inspector and every camera extracting this world
/// at the same simulated instant. This derived scratch never enters a save or Undo.
#[derive(Debug, Default)]
pub struct CelestialCache(Mutex<Option<(OrbitKey, Orbits)>>);
impl Clone for CelestialCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}
impl CelestialCache {
    fn sample(&self, key: OrbitKey) -> Orbits {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((old, value)) = *slot {
            if old == key {
                return value;
            }
        }
        let mut value = Orbits::default();
        if key.solar {
            let at = solar::solar_position(key.utc, key.observer);
            let earlier = solar::solar_position(key.utc.saturating_sub(1_000_000), key.observer);
            value.sun_angles = [at.azimuth_deg as f32, at.elevation_deg as f32];
            value.rising = at.elevation_deg >= earlier.elevation_deg;
        }
        if key.moon {
            let at = lunar::lunar_position(key.utc, key.observer);
            value.moon_angles = [
                at.horizontal.azimuth_deg as f32,
                at.horizontal.elevation_deg as f32,
            ];
            value.moon_phase = at.illuminated_fraction as f32;
            value.moon_radius_rad = at.angular_radius_deg.to_radians() as f32;
            value.moon_light = at.sun_direction_disk.map(|v| v as f32);
        }
        if key.stars {
            value.star_axes = stars::star_frame(key.utc, key.observer).map(|a| a.map(|v| v as f32));
        }
        *slot = Some((key, value));
        value
    }
}
fn smooth(edge0: f32, edge1: f32, v: f32) -> f32 {
    let t = ((v - edge0) / (edge1 - edge0)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}
impl TimeOfDaySettings {
    #[allow(clippy::too_many_arguments)]
    fn resolve(
        &self,
        utc: i64,
        base: DirectionalSnapshot,
        sky: Vec3,
        ground: Vec3,
        sky_mode: SkyMode,
        tracks: SunOverrides,
        cache: &CelestialCache,
        discontinuity: u64,
    ) -> ResolvedDaylight {
        if self.mode == TimeMode::Manual {
            let (azimuth_deg, elevation_deg) = sun_angles(base.dir_to_light);
            return ResolvedDaylight {
                sun: base,
                ambient_sky: sky,
                ambient_ground: ground,
                azimuth_deg,
                elevation_deg,
                rising: false,
                celestial: Default::default(),
            };
        }
        let utc = tracks.display_utc(utc, self.clock.utc_offset_minutes);
        let overlay = matches!(sky_mode, SkyMode::Procedural | SkyMode::Atmosphere)
            || self.night.overlay_authored_sky;
        let key = OrbitKey {
            utc,
            observer: self.observer,
            solar: self.mode == TimeMode::Astronomy,
            moon: overlay && self.night.moon_enabled,
            stars: overlay && self.night.stars_enabled,
        };
        let orbits = cache.sample(key);
        let (az, el, rising) = if key.solar {
            (orbits.sun_angles[0], orbits.sun_angles[1], orbits.rising)
        } else {
            sample_sun(&self.curve, local_hour(utc, self.clock.utc_offset_minutes))
        };
        // Curves use the unmodified cycle. A cinematic azimuth/elevation override
        // does not implicitly seize any other animated channel.
        let light = sample_light(if rising { &self.morning } else { &self.evening }, el);
        let (season_tint, season_ambient) = self.seasons.lighting(
            utc,
            self.clock.utc_offset_minutes,
            self.observer.latitude_deg,
        );
        let azimuth_deg = tracks.azimuth_deg.unwrap_or(az).rem_euclid(360.);
        let elevation_deg = tracks.elevation_deg.unwrap_or(el).clamp(-90., 90.);
        let color = tracks.color.map(Vec3::from_array).unwrap_or_else(|| {
            base.color * Vec3::from_array(light.tint) * Vec3::from_array(season_tint)
        });
        let dir = sun_dir_from_angles(azimuth_deg, elevation_deg);
        let sun = DirectionalSnapshot {
            dir_to_light: dir,
            color,
            intensity: tracks
                .intensity
                .unwrap_or(base.intensity * light.intensity)
                .max(0.),
            sun_size: (base.sun_size * light.size).clamp(0., 1.),
        };
        let mut celestial = CelestialSnapshot {
            automatic: true,
            discontinuity,
            // This is the incident solar source before ground-level extinction. Do
            // not extinguish twilight in the atmospheric LUT at a surface sunset.
            atmosphere_sun_rgb: Some(
                (color * tracks.intensity.unwrap_or(base.intensity).max(0.)).to_array(),
            ),
            ..Default::default()
        };
        let night = 1. - smooth(-12., 0., elevation_deg);
        let mut moon_fill = 0.;
        let mut moon_sky_light = 0.;
        if key.moon {
            let [az, el] = if self.mode == TimeMode::Curve {
                self.night.curve_moon_angles.unwrap_or(orbits.moon_angles)
            } else {
                orbits.moon_angles
            };
            let horizontal = HorizontalPosition {
                azimuth_deg: az as f64,
                elevation_deg: el as f64,
            };
            let [right, up] = horizontal.disk_axes();
            celestial.moon_direction = sun_dir_from_angles(az, el).to_array();
            celestial.moon_right = right.map(|v| v as f32);
            celestial.moon_up = up.map(|v| v as f32);
            celestial.sun_direction_disk = orbits.moon_light;
            celestial.moon_radius_rad = orbits.moon_radius_rad;
            celestial.moon_radiance = self.night.moon_brightness;
            moon_sky_light = orbits.moon_phase * smooth(0., 10., el);
            moon_fill = moon_sky_light * night * self.night.moon_ambient;
        }
        if key.stars {
            celestial.star_axes = orbits.star_axes;
            celestial.star_radiance = self.night.stars_brightness
                * night
                * (1. - 0.75 * (moon_sky_light * self.night.moon_brightness).clamp(0., 1.));
        }
        // Keep authored sky and ground gains independent; the optional lunar
        // component is indirect only, never a second directional light.
        let fill = light.ambient * season_ambient;
        let moon = Vec3::new(0.68, 0.78, 1.) * moon_fill;
        ResolvedDaylight {
            sun,
            azimuth_deg,
            elevation_deg,
            rising,
            celestial,
            ambient_sky: tracks
                .ambient_sky
                .map(Vec3::from_array)
                .unwrap_or(sky * fill + moon),
            ambient_ground: tracks
                .ambient_ground
                .map(Vec3::from_array)
                .unwrap_or(ground * fill + moon * 0.25),
        }
    }
}
impl World {
    pub fn resolved_daylight(&self) -> ResolvedDaylight {
        self.time_of_day.resolve(
            self.time_state.utc_micros(),
            self.sun,
            self.ambient_sky,
            self.ambient_ground,
            self.sky_mode(),
            self.time_overrides,
            &self.sky_time_cache,
            self.time_state.discontinuity,
        )
    }
    pub fn displayed_local_hour(&self) -> f32 {
        let offset = self.time_of_day.clock.utc_offset_minutes;
        local_hour(
            self.time_overrides
                .display_utc(self.time_state.utc_micros(), offset),
            offset,
        )
    }
}

#[cfg(test)]
#[path = "resolve_tests.rs"]
mod tests;
