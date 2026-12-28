//! Immutable appearance of the astronomical sky; one snapshot for all six probe faces.
use crate::atmosphere::AtmosphereSnapshot;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CelestialSnapshot {
    pub automatic: bool,
    pub moon_direction: [f32; 3],
    pub moon_right: [f32; 3],
    pub moon_up: [f32; 3],
    /// In the apparent lunar disk basis: screen right, up, toward the observer.
    pub sun_direction_disk: [f32; 3],
    pub moon_radius_rad: f32,
    pub moon_radiance: f32,
    /// Equatorial basis vectors expressed in world space.
    pub star_axes: [[f32; 3]; 3],
    pub star_radiance: f32,
    /// Top-of-atmosphere light, independent from the direct surface shadow gate.
    pub atmosphere_sun_rgb: Option<[f32; 3]>,
    /// Changes on seek/load/configuration cuts, never on a normal clock tick.
    pub discontinuity: u64,
}

pub const SKY_OPTICS_ROWS: usize = 16;
pub type SkyOptics = [[f32; 4]; SKY_OPTICS_ROWS];
#[derive(Default)]
pub(crate) struct ExtinctionCache {
    key: Option<[u32; 4]>,
    value: [[f32; 4]; 8],
}

impl CelestialSnapshot {
    pub fn enabled(&self) -> bool {
        self.automatic || self.moon_radius_rad > 0. || self.star_radiance > 0.
    }
    /// The coarse key is only for convolution/slowly refreshed world transport.
    /// The camera and individual probe faces always evaluate exact directions.
    pub(crate) fn appearance_hash(&self, coarse: bool, h: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        self.automatic.hash(h);
        self.discontinuity.hash(h);
        let mut scalar = |x: f32| {
            if coarse {
                (x * 256.).round().to_bits().hash(h)
            } else {
                x.to_bits().hash(h)
            }
        };
        for x in self
            .moon_direction
            .iter()
            .chain(&self.moon_right)
            .chain(&self.moon_up)
            .chain(&self.sun_direction_disk)
            .chain(self.star_axes.iter().flatten())
            .chain([self.moon_radiance, self.star_radiance].iter())
        {
            scalar(*x);
        }
        if let Some(rgb) = self.atmosphere_sun_rgb {
            for v in rgb {
                scalar(v);
            }
        }
        if coarse {
            (self.moon_radius_rad * 10_000.).round().to_bits().hash(h);
        } else {
            self.moon_radius_rad.to_bits().hash(h);
        }
    }
    /// Uniform ABI shared with celestial_model.wgsl. SQRT-spaced optical samples
    /// retain horizon detail. No texture, sampler or bind-group per clock tick.
    pub fn gpu(
        &self,
        atmosphere: Option<AtmosphereSnapshot>,
        eye_y: f32,
        solar_mu: f32,
    ) -> SkyOptics {
        self.gpu_cached(atmosphere, eye_y, solar_mu, &mut ExtinctionCache::default())
    }
    pub(crate) fn gpu_cached(
        &self,
        atmosphere: Option<AtmosphereSnapshot>,
        eye_y: f32,
        solar_mu: f32,
        cache: &mut ExtinctionCache,
    ) -> SkyOptics {
        let mut u = [[0.; 4]; SKY_OPTICS_ROWS];
        if !self.enabled() {
            return u;
        }
        let row = |v: [f32; 3], w: f32| [v[0], v[1], v[2], w];
        u[0] = row(
            self.moon_direction,
            self.moon_radius_rad.clamp(0., 0.35).tan(),
        );
        u[1] = row(self.moon_right, self.moon_radiance.clamp(0., 256.));
        // The automatically driven Sun already supplies direct specular light.
        u[2] = row(self.moon_up, self.automatic as u32 as f32);
        u[3] = row(self.sun_direction_disk, 0.);
        for (i, axis) in self.star_axes.iter().enumerate() {
            u[4 + i] = row(*axis, 0.);
        }
        u[4][3] = self.star_radiance.clamp(0., 256.);
        let daylight = ((solar_mu + 0.10453) / 0.20806).clamp(0., 1.);
        u[7] = [
            1.,
            if self.automatic {
                0.008 + 0.992 * daylight * daylight * (3. - 2. * daylight)
            } else {
                1.
            },
            0.,
            0.,
        ];
        if let Some(air) = atmosphere {
            let h = ((eye_y - air.sea_level_m) * 0.001).max(0.);
            let horizon = -(h * (12720. + h)).sqrt() / (6360. + h);
            u[7][2] = horizon;
            u[7][3] = 1.;
            let key = [h, air.rayleigh, air.mie, air.ozone].map(f32::to_bits);
            if cache.key != Some(key) {
                for (i, r) in cache.value.iter_mut().enumerate() {
                    let t = i as f32 / 7.;
                    let mu = horizon + (1. - horizon) * t * t;
                    // Tangency belongs to the sky; the table's first sample must be on its sky side.
                    *r = row(air.transmittance(h, (mu + 1e-6).min(1.)).to_array(), 0.);
                }
                cache.key = Some(key);
            }
            u[8..].copy_from_slice(&cache.value);
        }
        u
    }
}
