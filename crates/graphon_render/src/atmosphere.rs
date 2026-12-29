//! Scene parameters and the immutable atmosphere inputs shared by all views.
use crate::snapshot::RenderSnapshot;
use glam::Vec3;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudMode {
    #[default]
    Off,
    Static,
    Dynamic2D,
    Volumetric,
}

/// Raymarch budget profile. Never changes `CloudMode` itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudProfile {
    Reference,
    #[default]
    High,
    Medium,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CloudProfileSpec {
    pub axis_divisor: u32,
    pub view_steps: u32,
    pub light_steps: u32,
    pub temporal: bool,
}

impl CloudProfile {
    pub fn spec(self) -> CloudProfileSpec {
        match self {
            Self::Reference => CloudProfileSpec {
                axis_divisor: 1,
                view_steps: 96,
                light_steps: 12,
                temporal: false,
            },
            Self::High => CloudProfileSpec {
                axis_divisor: 2,
                view_steps: 64,
                light_steps: 8,
                temporal: true,
            },
            Self::Medium => CloudProfileSpec {
                axis_divisor: 4,
                view_steps: 40,
                light_steps: 5,
                temporal: true,
            },
        }
    }

    pub(crate) fn code(self) -> f32 {
        match self {
            Self::Reference => 0.,
            Self::High => 1.,
            Self::Medium => 2.,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudSettings {
    pub mode: CloudMode,
    pub coverage: f32,
    pub density: f32,
    pub base_m: f32,
    pub thickness_m: f32,
    /// World-space metres per repeat of the optional linear thickness mask.
    #[serde(skip_serializing_if = "is_default_thickness_scale")]
    pub thickness_map_scale_m: f32,
    pub scale_m: f32,
    pub wind_mps: [f32; 2],
    /// Integrated world-space displacement supplied by manual weather.
    #[serde(skip)]
    pub weather_offset: Option<[f32; 2]>,
    pub seed: u32,
    pub profile: CloudProfile,
}
const DEFAULT_THICKNESS_SCALE_M: f32 = 4200.;

fn is_default_thickness_scale(scale: &f32) -> bool {
    *scale == DEFAULT_THICKNESS_SCALE_M
}

impl Default for CloudSettings {
    fn default() -> Self {
        Self {
            mode: CloudMode::Off,
            coverage: 0.48,
            density: 1.6,
            base_m: 1800.,
            thickness_m: 600.,
            thickness_map_scale_m: DEFAULT_THICKNESS_SCALE_M,
            scale_m: 4200.,
            wind_mps: [12., 4.],
            weather_offset: None,
            seed: 0,
            profile: CloudProfile::default(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuroraMode {
    #[default]
    Off,
    Flat,
    Volumetric,
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AuroraSettings {
    pub mode: AuroraMode,
    pub color: [f32; 3],
    pub height_m: f32,
    pub speed_mps: f32,
    pub intensity: f32,
}
impl Default for AuroraSettings {
    fn default() -> Self {
        Self {
            mode: AuroraMode::Off,
            color: [0.09, 1., 0.53],
            height_m: 85000.,
            speed_mps: 350.,
            intensity: 1.,
        }
    }
}
impl AuroraSettings {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}
fn is_dry(value: &f32) -> bool {
    *value == 0.
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AtmosphereSnapshot {
    pub sea_level_m: f32,
    pub rayleigh: f32,
    pub mie: f32,
    pub anisotropy: f32,
    pub ozone: f32,
    pub ground_albedo: f32,
    pub clouds: CloudSettings,
    #[serde(skip_serializing_if = "AuroraSettings::is_default")]
    pub aurora: AuroraSettings,
    #[serde(skip_serializing_if = "is_dry")]
    pub moisture: f32,
}
impl Default for AtmosphereSnapshot {
    fn default() -> Self {
        Self {
            sea_level_m: 0.,
            rayleigh: 1.,
            mie: 1.,
            anisotropy: 0.8,
            ozone: 1.,
            ground_albedo: 0.15,
            clouds: CloudSettings::default(),
            aurora: AuroraSettings::default(),
            moisture: 0.,
        }
    }
}

impl AtmosphereSnapshot {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
    pub fn validated(mut self) -> Self {
        let d = Self::default();
        macro_rules! bound {
            ($v:expr,$fallback:expr,$lo:expr,$hi:expr) => {
                $v = if $v.is_finite() {
                    $v.clamp($lo, $hi)
                } else {
                    $fallback
                };
            };
        }
        bound!(self.sea_level_m, d.sea_level_m, -100000., 100000.);
        bound!(self.rayleigh, d.rayleigh, 0., 5.);
        bound!(self.mie, d.mie, 0., 10.);
        bound!(self.ozone, d.ozone, 0., 5.);
        bound!(self.anisotropy, d.anisotropy, 0., 0.95);
        bound!(self.ground_albedo, d.ground_albedo, 0., 1.);
        bound!(self.moisture, 0., 0., 1.);
        let a = &mut self.aurora;
        bound!(a.height_m, d.aurora.height_m, 50000., 150000.);
        bound!(a.speed_mps, d.aurora.speed_mps, -3000., 3000.);
        bound!(a.intensity, d.aurora.intensity, 0., 20.);
        for (v, fallback) in a.color.iter_mut().zip(d.aurora.color) {
            bound!(*v, fallback, 0., 1.);
        }
        let c = &mut self.clouds;
        bound!(c.coverage, d.clouds.coverage, 0., 1.);
        bound!(c.density, d.clouds.density, 0., 10.);
        bound!(c.base_m, d.clouds.base_m, 10., 30000.);
        bound!(c.thickness_m, d.clouds.thickness_m, 1., 10000.);
        bound!(
            c.thickness_map_scale_m,
            d.clouds.thickness_map_scale_m,
            1.,
            100000.
        );
        bound!(c.scale_m, d.clouds.scale_m, 10., 100000.);
        for v in &mut c.wind_mps {
            bound!(*v, 0., -200., 200.);
        }
        self
    }

    /// Resolve conflicts on a copy. The editor and scene keep both authored choices.
    pub fn resolved(mut self) -> Self {
        match self.aurora.mode {
            AuroraMode::Volumetric => self.clouds.mode = CloudMode::Off,
            AuroraMode::Flat if self.clouds.mode == CloudMode::Static => {
                self.aurora.mode = AuroraMode::Off
            }
            _ => {}
        }
        self
    }

    pub(crate) fn volume(self) -> (f32, f32, f32) {
        if self.aurora.mode == AuroraMode::Volumetric {
            (self.aurora.height_m, 32000., 1600000.)
        } else {
            (
                self.clouds.base_m,
                self.clouds.thickness_m,
                crate::passes::clouds::MAX_CLOUD_DIST_M,
            )
        }
    }

    pub(crate) fn parameters(self, s: &RenderSnapshot) -> crate::passes::atmosphere::Inputs {
        self.capture_inputs(s, None)
    }

    pub(crate) fn capture_inputs(
        self,
        s: &RenderSnapshot,
        frozen: Option<f32>,
    ) -> crate::passes::atmosphere::Inputs {
        let eye = s.camera.position;
        let c = self.clouds;
        let moving = matches!(c.mode, CloudMode::Dynamic2D | CloudMode::Volumetric);
        let t = if moving && c.coverage > 0. && c.density > 0. {
            (frozen.unwrap_or(s.time_s) * 4.).floor() * 0.25
        } else {
            0.
        };
        let sun = s
            .sun
            .map_or(Vec3::Y, |l| l.dir_to_light.normalize_or(Vec3::Y));
        let light = s
            .celestial
            .atmosphere_sun_rgb
            .map(Vec3::from_array)
            .unwrap_or_else(|| s.sun.map_or(Vec3::ZERO, |l| l.color * l.intensity.max(0.)));
        // The slow scattering LUT/panorama do not need arc-second ephemerides.
        // Screen-visible disks/directional light always retain their exact angles.
        let (sun, light) = if s.celestial.automatic {
            (
                (sun * 1024.).round().normalize_or(Vec3::Y),
                (light * 256.).round() / 256.,
            )
        } else {
            (sun, light)
        };
        let kind = match c.mode {
            CloudMode::Static => 1.,
            CloudMode::Dynamic2D => 2.,
            CloudMode::Volumetric => 3.,
            CloudMode::Off => 0.,
        };
        let shift = if moving && frozen.is_none() {
            c.weather_offset
                .unwrap_or_else(|| c.wind_mps.map(|v| t * v))
        } else {
            c.wind_mps.map(|v| t * v)
        };
        let clouds = if c.mode == CloudMode::Off || c.coverage == 0. || c.density == 0. {
            [[0.; 4]; 2]
        } else {
            [
                [c.coverage, c.density, c.base_m, c.thickness_m],
                [eye.x - shift[0], eye.z - shift[1], c.scale_m, kind],
            ]
        };
        let profile = c.profile.spec();
        let a = self.aurora;
        // Civil twilight to night. An absent light has no daylight contribution.
        let day = ((sun.y + 0.18) / 0.18).clamp(0., 1.);
        let night = if light.max_element() > 0. {
            1. - day * day * (3. - 2. * day)
        } else {
            1.
        };
        let mut emission = [0.; 4];
        let mut ribbons = [0.; 4];
        if a.mode != AuroraMode::Off && a.intensity * night > 0. {
            let time = (frozen.unwrap_or(s.time_s) * 4.).floor() * 0.25;
            let mode = if a.mode == AuroraMode::Flat { 1. } else { 2. };
            emission = (Vec3::from_array(a.color) * a.intensity * night)
                .extend(mode)
                .to_array();
            ribbons = [eye.x, eye.z, a.height_m, time * a.speed_mps];
        }
        [
            [self.rayleigh, self.mie, self.ozone, self.ground_albedo],
            [
                self.anisotropy,
                (eye.y - self.sea_level_m).max(0.) * 0.001,
                0.,
                0.,
            ],
            sun.extend(0.).to_array(),
            light.extend(0.).to_array(),
            clouds[0],
            clouds[1],
            [
                (c.seed & 0x00FF_FFFF) as f32,
                c.profile.code(),
                profile.view_steps as f32,
                profile.light_steps as f32,
            ],
            [
                self.sea_level_m,
                shift[0],
                shift[1],
                if crate::passes::cloud_thickness::identity(s).is_some() {
                    c.thickness_map_scale_m
                } else {
                    0.
                },
            ],
            emission,
            ribbons,
        ]
    }

    // Same spherical optical path as the GPU transmittance table. Evaluate once
    // for the directional light, so every direct lighting path sees it.
    pub fn transmittance(self, height_km: f32, mu: f32) -> Vec3 {
        let h = height_km.max(0.);
        let r = 6360. + h;
        let b = r * mu.clamp(-1., 1.);
        if b < 0. && b * b >= h * (12720. + h) {
            return Vec3::ZERO;
        }
        let disc = b * b + (100. - h) * (12820. + h);
        if disc <= 0. {
            return Vec3::ONE;
        }
        let start = (-b - disc.sqrt()).max(0.);
        let step = ((-b + disc.sqrt()) - start).max(0.) / 64.;
        let mut depth = Vec3::ZERO;
        for i in 0..64 {
            let t = start + (i as f32 + 0.5) * step;
            let y = ((r * r + t * (2. * b + t)).sqrt() - 6360.).max(0.);
            depth += Vec3::new(
                (-y / 8.).exp(),
                (-y / 1.2).exp(),
                (1. - (y - 25.).abs() / 15.).max(0.),
            ) * step;
        }
        let tau = Vec3::new(0.005802, 0.013558, 0.0331) * depth.x * self.rayleigh
            + Vec3::splat(0.00444 * depth.y * self.mie)
            + Vec3::new(0.00065, 0.001881, 0.000085) * depth.z * self.ozone;
        (-tau).exp()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sky_effect_modes() {
        use AuroraMode::{Flat, Volumetric};
        for cloud in [
            CloudMode::Off,
            CloudMode::Static,
            CloudMode::Dynamic2D,
            CloudMode::Volumetric,
        ] {
            for mode in [AuroraMode::Off, Flat, Volumetric] {
                let mut air = AtmosphereSnapshot::default();
                air.clouds.mode = cloud;
                air.aurora.mode = mode;
                let active = air.resolved();
                assert_eq!(
                    active.clouds.mode,
                    if mode == Volumetric {
                        CloudMode::Off
                    } else {
                        cloud
                    }
                );
                assert_eq!(
                    active.aurora.mode,
                    if mode == Flat && cloud == CloudMode::Static {
                        AuroraMode::Off
                    } else {
                        mode
                    }
                );
                assert_eq!((air.clouds.mode, air.aurora.mode), (cloud, mode));
            }
        }
        let mut air = AtmosphereSnapshot::default();
        air.aurora.speed_mps = f32::NAN;
        air.aurora.color[0] = f32::INFINITY;
        air.moisture = -1.;
        assert_eq!(air.validated(), AtmosphereSnapshot::default());
    }

    #[test]
    fn atmosphere_horizon() {
        let a = AtmosphereSnapshot::default();
        assert_eq!(a.transmittance(0., -0.01), Vec3::ZERO);
        assert_eq!(a.transmittance(101., 1.), Vec3::ONE);
        let t = a.transmittance(0., 0.);
        assert!(t.is_finite() && t.x > t.z && t.x < a.transmittance(0., 1.).x);
        assert_eq!(AtmosphereSnapshot { mie: f32::NAN, ..a }.validated(), a);
    }
    #[test]
    fn atmosphere_transport() {
        let a = AtmosphereSnapshot::default();
        let zero = AtmosphereSnapshot {
            mie: 0.,
            rayleigh: 0.,
            ozone: 0.,
            ..a
        };
        assert_eq!(zero.transmittance(0., 0.), Vec3::ONE);
        let mut last = Vec3::ZERO;
        for i in 0..=32 {
            let t = a.transmittance(0., i as f32 / 32.);
            assert!(t.cmpge(last).all() && t.cmple(Vec3::ONE).all());
            last = t;
        }
    }
}
