//! Airless solar geometry of date, UTC microseconds since 1970-01-01.
//! Original implementation of the NOAA/Meeus solar equations, not copied calculator code:
//! <https://gml.noaa.gov/grad/solcalc/calcdetails.html>. Civil UTC approximates UT1;
//! no refraction, polar motion or leap-second timestamps. Tested years: 2000–2100.

use super::stars::{equator_to_world, sidereal_radians};
use glam::DVec3;
use serde::{Deserialize, Serialize};

/// East-positive longitude. Positive scene north yaw rotates north toward +X.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "ObserverInput")]
pub struct Observer {
    pub latitude_deg: f64,
    pub longitude_deg: f64,
    pub north_yaw_deg: f64,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ObserverInput {
    latitude_deg: f64,
    longitude_deg: f64,
    north_yaw_deg: f64,
}

impl TryFrom<ObserverInput> for Observer {
    type Error = &'static str;
    fn try_from(v: ObserverInput) -> Result<Self, Self::Error> {
        Self::new(v.latitude_deg, v.longitude_deg, v.north_yaw_deg)
            .ok_or("invalid observer latitude, longitude or north yaw")
    }
}

impl Observer {
    pub fn new(latitude_deg: f64, longitude_deg: f64, north_yaw_deg: f64) -> Option<Self> {
        ((-90.0..=90.0).contains(&latitude_deg)
            && (-180.0..=180.0).contains(&longitude_deg)
            && north_yaw_deg.is_finite())
        .then(|| Self {
            latitude_deg,
            longitude_deg,
            north_yaw_deg,
        })
    }

    /// WGS84 sea-level observer, equatorial coordinates of date, in kilometres.
    pub(super) fn geocentric_km(self, utc_micros: i64) -> DVec3 {
        const A_KM: f64 = 6378.137;
        const E2: f64 = 0.006_694_379_990_141_316_5;
        let (s, c) = self.latitude_deg.to_radians().sin_cos();
        let prime_vertical = A_KM / (1.0 - E2 * s * s).sqrt();
        let (st, ct) = sidereal_radians(utc_micros, self.longitude_deg).sin_cos();
        DVec3::new(
            prime_vertical * c * ct,
            prime_vertical * c * st,
            prime_vertical * (1.0 - E2) * s,
        )
    }
}

/// World azimuth: 0° = −Z, 90° = +X, elevation positive toward +Y.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HorizontalPosition {
    pub azimuth_deg: f64,
    pub elevation_deg: f64,
}

impl HorizontalPosition {
    pub(super) fn from_direction(v: DVec3) -> Self {
        Self {
            azimuth_deg: v.x.atan2(-v.z).to_degrees().rem_euclid(360.0),
            elevation_deg: v.y.atan2(v.x.hypot(v.z)).to_degrees(),
        }
    }

    pub fn direction(self) -> [f64; 3] {
        let (sa, ca) = self.azimuth_deg.to_radians().sin_cos();
        let (se, ce) = self.elevation_deg.to_radians().sin_cos();
        [sa * ce, se, -ca * ce]
    }

    /// Tangents in increasing azimuth and elevation, including at the zenith.
    pub fn disk_axes(self) -> [[f64; 3]; 2] {
        let (sa, ca) = self.azimuth_deg.to_radians().sin_cos();
        let (se, ce) = self.elevation_deg.to_radians().sin_cos();
        [[ca, 0., sa], [-sa * se, ce, ca * se]]
    }
}

pub(super) fn days_j2000(utc_micros: i64) -> f64 {
    // Subtract the epoch in floating point to avoid overflow for any valid i64 timestamp.
    (utc_micros as f64 - 946_728_000_000_000.) / 86_400_000_000.
}

pub(super) fn mean_obliquity(t: f64) -> f64 {
    (23.0 + (26.0 + (21.448 - t * (46.815 + t * (0.00059 - 0.001813 * t))) / 60.0) / 60.0)
        .to_radians()
}

/// Geocentric apparent solar centre in the equator-of-date frame, km.
pub(super) fn equatorial_sun_km(utc_micros: i64) -> DVec3 {
    let t = days_j2000(utc_micros) / 36525.;
    let mean_long = 280.46646 + t * (36000.76983 + 0.0003032 * t);
    let anomaly = (357.52911 + t * (35999.05029 - 0.0001537 * t)).to_radians();
    let center = (1.914602 - t * (0.004817 + 0.000014 * t)) * anomaly.sin()
        + (0.019993 - 0.000101 * t) * (2. * anomaly).sin()
        + 0.000289 * (3. * anomaly).sin();
    let node = (125.04 - 1934.136 * t).to_radians();
    let longitude = (mean_long + center - 0.00569 - 0.00478 * node.sin()).to_radians();
    let (sl, cl) = longitude.sin_cos();
    let (se, ce) = (mean_obliquity(t) + (0.00256 * node.cos()).to_radians()).sin_cos();
    let e = 0.016708634 - t * (0.000042037 + 0.0000001267 * t);
    let distance_au = 1.000001018 * (1. - e * e) / (1. + e * (anomaly + center.to_radians()).cos());
    DVec3::new(cl, ce * sl, se * sl) * (149_597_870.7 * distance_au)
}

pub fn solar_position(utc_micros: i64, observer: Observer) -> HorizontalPosition {
    let topocentric = equatorial_sun_km(utc_micros) - observer.geocentric_km(utc_micros);
    HorizontalPosition::from_direction(equator_to_world(utc_micros, observer) * topocentric)
}

#[cfg(test)]
pub(super) mod samples {
    // NASA/JPL Horizons DE441 OBSERVER, geodetic sea level, east-positive longitude,
    // target 10 (Sun) or 301 (Moon), quantities 4 and 10; AIRLESS, TIME_TYPE=UT.
    // Reproduce using TLIST=2440587.5+utc_micros/86400000000, CENTER=coord@399.
    pub const UTC: [i64; 8] = [
        953537700000000,  // 2000-03-20T07:35 UTC
        1712599200000000, // 2024-04-08T18:00 UTC
        1713208380000000, // 2024-04-15T19:13 UTC
        1713916140000000, // 2024-04-23T23:49 UTC
        1714562820000000, // 2024-05-01T11:27 UTC
        1718916660000000, // 2024-06-20T20:51 UTC
        1727009040000000, // 2024-09-22T12:44 UTC
        4133101800000000, // 2100-12-21T19:50 UTC
    ];
    pub const SITES: [(f64, f64); 4] = [
        (0.0000000, 0.0000000),
        (55.7558000, 37.6173000),
        (-33.8688000, 151.2093000),
        (70.0000000, 20.0000000),
    ];
}
#[cfg(test)]
mod tests {
    use super::*;
    use glam::DVec3;
    #[test]
    fn time_of_day_solar_reference() {
        let expected = [
            [
                (90.0000038, 21.8906832),
                (277.5872206, 0.4027877),
                (280.6797337, -17.9954081),
                (350.1727208, -76.8514565),
                (25.5219131, 72.9913702),
                (300.3779798, -38.1375503),
                (270.0002764, 77.1280665),
                (243.8648600, -25.4962690),
            ],
            [
                (144.5386192, 29.0043550),
                (305.8204768, -13.1914611),
                (324.4819957, -18.2428788),
                (35.7354422, -15.1966122),
                (221.7983124, 43.4489009),
                (350.6064386, -10.3439385),
                (235.7176590, 20.9763492),
                (320.9254596, -53.0228642),
            ],
            [
                (273.8568534, 5.7204929),
                (100.4677769, -28.3682840),
                (87.2572865, -14.3135833),
                (37.6801209, 34.6196400),
                (249.4506168, -52.4268458),
                (63.2453405, -2.5047698),
                (207.1030253, -52.9860651),
                (110.1916468, 12.1630493),
            ],
            [
                (130.1288055, 13.1994576),
                (290.9472195, 0.5928955),
                (309.3473871, -2.4659888),
                (17.3542875, -6.1378298),
                (194.7117696, 34.7567613),
                (334.6335325, 5.5022166),
                (214.5165082, 16.6916221),
                (309.3981383, -37.3566765),
            ],
        ];
        let mut worst = 0.0_f64;
        for ((lat, lon), row) in samples::SITES.into_iter().zip(expected) {
            for (utc, (azimuth_deg, elevation_deg)) in samples::UTC.into_iter().zip(row) {
                let actual = solar_position(utc, Observer::new(lat, lon, 0.).unwrap());
                let (az, el) = (f64::to_radians(azimuth_deg), f64::to_radians(elevation_deg));
                let reference = DVec3::new(az.sin() * el.cos(), el.sin(), -az.cos() * el.cos());
                let error = DVec3::from_array(actual.direction())
                    .angle_between(reference)
                    .to_degrees();
                assert!(error < 0.5, "site {lat}/{lon}, UTC {utc}: {error} deg");
                worst = worst.max(error);
            }
        }
        println!("32 airless solar directions: maximum error {worst:.6} deg");
    }
    #[test]
    fn time_of_day_observer_preserves_signed_editor_yaw_on_reload() {
        let authored = Observer {
            north_yaw_deg: -45.,
            ..Default::default()
        };
        let yaml = serde_yaml_ng::to_string(&authored).unwrap();
        let loaded: Observer = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(loaded, authored);
    }

    #[test]
    fn time_of_day_solar_edges() {
        for lat in [-90., 0., 90.] {
            for utc in samples::UTC {
                let pos = solar_position(utc, Observer::new(lat, 180., 360.).unwrap());
                let wrapped = solar_position(utc, Observer::new(lat, -180., 0.).unwrap());
                let a = DVec3::from_array(pos.direction());
                assert!(
                    a.is_normalized() && a.distance(DVec3::from_array(wrapped.direction())) < 1e-10
                );
                let plus = solar_position(utc, Observer::new(lat, 180., 90.).unwrap());
                assert!((plus.elevation_deg - pos.elevation_deg).abs() < 1e-8);
                assert!(
                    ((plus.azimuth_deg - pos.azimuth_deg - 90. + 180.).rem_euclid(360.) - 180.)
                        .abs()
                        < 1e-8
                );
            }
        }
        let zenith = HorizontalPosition {
            azimuth_deg: 233.,
            elevation_deg: 90.,
        };
        assert!(DVec3::from_array(zenith.direction()).distance(DVec3::Y) < 1e-12);
        assert!(Observer::new(f64::NAN, 0., 0.).is_none());
        assert!(Observer::new(0., 181., 0.).is_none());
        assert!(Observer::new(-91., 0., 0.).is_none());
        assert!(Observer::new(0., 0., f64::INFINITY).is_none());
    }
}
