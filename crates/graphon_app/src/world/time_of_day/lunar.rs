//! Truncated lunar periodic series (J. Meeus, Astronomical Algorithms, 2nd ed.,
//! ch. 47). Independently written equations; numeric orbital coefficients only.
//! Original program, no ephemeris kernel, external code or runtime network access.
//! Topocentric parallax is essential: it can approach a degree at the horizon.

use super::solar::{days_j2000, equatorial_sun_km, mean_obliquity, HorizontalPosition, Observer};
use super::stars::equator_to_world;
use glam::DVec3;

#[derive(Debug, Clone, Copy)]
pub struct LunarPosition {
    pub horizontal: HorizontalPosition,
    pub illuminated_fraction: f64,
    /// Dot components against [increasing azimuth, increasing elevation, toward eye].
    pub sun_direction_disk: [f64; 3],
    pub angular_radius_deg: f64,
}

fn equatorial_moon_km(utc_micros: i64) -> DVec3 {
    // Fixed TT−UTC approximation, sufficient for this truncated theory, not for occultations.
    let t = (days_j2000(utc_micros) + 69.184 / 86_400.) / 36_525.;
    let angle = |base: f64, rate: f64, quadratic: f64| {
        (base + t * (rate + t * quadratic))
            .rem_euclid(360.)
            .to_radians()
    };
    let mean_lon = angle(218.3164477, 481267.88123421, -0.0015786);
    let elong = angle(297.8501921, 445267.1114034, -0.0018819);
    let sun = angle(357.5291092, 35999.0502909, -0.0001536);
    let moon = angle(134.9633964, 477198.8675055, 0.0087414);
    let lat_arg = angle(93.2720950, 483202.0175233, -0.0036539);
    let twice = 2. * elong;
    let evection = twice - moon;
    let e = 1. - t * (0.002516 + 0.0000074 * t);
    let delta_long = 6.288774 * moon.sin()
        + 1.274027 * evection.sin()
        + 0.658314 * twice.sin()
        + 0.213618 * (2. * moon).sin()
        - 0.185116 * e * sun.sin()
        - 0.114332 * (2. * lat_arg).sin()
        + 0.058793 * (twice - 2. * moon).sin()
        + 0.057066 * e * (evection - sun).sin()
        + 0.053322 * (twice + moon).sin()
        + 0.045758 * e * (twice - sun).sin()
        - 0.040923 * e * (sun - moon).sin()
        - 0.034720 * elong.sin()
        - 0.030383 * e * (sun + moon).sin();
    let lat = 5.128122 * lat_arg.sin()
        + 0.280602 * (moon + lat_arg).sin()
        + 0.277693 * (moon - lat_arg).sin()
        + 0.173237 * (twice - lat_arg).sin()
        + 0.055413 * (evection + lat_arg).sin()
        + 0.046271 * (evection - lat_arg).sin()
        + 0.032573 * (twice + lat_arg).sin()
        + 0.017198 * (2. * moon + lat_arg).sin()
        + 0.009267 * (twice + moon - lat_arg).sin();
    let km = 385000.56
        - 20905.355 * moon.cos()
        - 3699.111 * evection.cos()
        - 2955.968 * twice.cos()
        - 569.925 * (2. * moon).cos()
        + 246.158 * (twice - 2. * moon).cos()
        - 204.586 * e * (twice - sun).cos()
        - 170.733 * (twice + moon).cos()
        - 152.137 * e * (evection - sun).cos();
    let (sl, cl) = (mean_lon + delta_long.to_radians()).sin_cos();
    let (sb, cb) = lat.to_radians().sin_cos();
    let (se, ce) = mean_obliquity(t).sin_cos();
    km * DVec3::new(cb * cl, cb * sl * ce - sb * se, cb * sl * se + sb * ce)
}

pub fn lunar_position(utc_micros: i64, observer: Observer) -> LunarPosition {
    let moon = equatorial_moon_km(utc_micros);
    let transform = equator_to_world(utc_micros, observer);
    let eye_to_moon = transform * (moon - observer.geocentric_km(utc_micros));
    let sun_from_moon = (transform * (equatorial_sun_km(utc_micros) - moon)).normalize();
    let horizontal = HorizontalPosition::from_direction(eye_to_moon);
    let [right, up] = horizontal.disk_axes().map(DVec3::from_array);
    let mu = sun_from_moon.dot(-eye_to_moon.normalize()).clamp(-1., 1.);
    LunarPosition {
        horizontal,
        illuminated_fraction: (1. + mu) * 0.5,
        sun_direction_disk: [sun_from_moon.dot(right), sun_from_moon.dot(up), mu],
        angular_radius_deg: (1737.4 / eye_to_moon.length()).asin().to_degrees(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::solar::samples;
    use super::*;
    use glam::DVec3;
    #[test]
    fn time_of_day_lunar_reference() {
        // Independent geodetic topocentric Moon: equinoxes/solstices and all
        // four phases (April-May 2024), both hemispheres and polar observer.
        let expected = [
            [
                (273.6131885, -19.6558835, 0.9987581),
                (277.8148898, -0.9231630, 0.0001375),
                (334.7656810, 60.5713880, 0.4987834),
                (173.4901589, 75.1284044, 0.9997265),
                (247.5889583, 11.8335597, 0.5094525),
                (134.5877770, 48.9538731, 0.9832864),
                (302.8186525, -40.3883508, 0.7455090),
                (75.6977451, -32.9406983, 0.7546715),
            ],
            [
                (322.5422974, -25.6070885, 0.9988889),
                (306.2157382, -14.1126864, 0.0000754),
                (252.3469498, 42.2592140, 0.4987442),
                (215.7368049, 12.6175993, 0.9994962),
                (276.7665761, -32.0459593, 0.5070792),
                (185.7181522, 6.0462929, 0.9817584),
                (352.8250870, -10.2685220, 0.7421987),
                (86.9356065, 11.6397543, 0.7547619),
            ],
            [
                (92.7462894, -11.1524087, 0.9976765),
                (100.0570087, -29.1235080, 0.0000541),
                (243.6752441, -74.6899734, 0.4993502),
                (216.1028073, -34.3047204, 0.9998639),
                (133.9495576, -19.2476633, 0.4945325),
                (230.9438890, -7.5795109, 0.9809898),
                (61.0167755, -2.5441565, 0.7328163),
                (324.7042858, 36.0139061, 0.7647910),
            ],
            [
                (308.0047156, -10.0220572, 0.9989089),
                (291.3185914, -0.3023466, 0.0000712),
                (221.5683734, 41.2816190, 0.5009484),
                (197.7553340, 3.5865162, 0.9994951),
                (267.9604015, -23.4560120, 0.5060944),
                (169.9194928, -8.3515293, 0.9820393),
                (336.8957336, 5.4209919, 0.7427255),
                (73.7521455, 6.0411268, 0.7559474),
            ],
        ];
        let (mut worst, mut phase_worst) = (0.0_f64, 0.0_f64);
        for ((lat, lon), row) in samples::SITES.into_iter().zip(expected) {
            for (utc, (azimuth_deg, elevation_deg, phase)) in samples::UTC.into_iter().zip(row) {
                let actual = lunar_position(utc, Observer::new(lat, lon, 0.).unwrap());
                let (az, el) = (f64::to_radians(azimuth_deg), f64::to_radians(elevation_deg));
                let reference = DVec3::new(az.sin() * el.cos(), el.sin(), -az.cos() * el.cos());
                let error = DVec3::from_array(actual.horizontal.direction())
                    .angle_between(reference)
                    .to_degrees();
                let phase_error = (actual.illuminated_fraction - phase).abs();
                assert!(
                    error < 1.0 && phase_error < 0.03,
                    "site {lat}/{lon} UTC {utc}: dir {error} deg, fraction {phase_error}"
                );
                assert!(DVec3::from_array(actual.sun_direction_disk).is_normalized());
                assert!((0.23..0.30).contains(&actual.angular_radius_deg));
                assert!(
                    (actual.illuminated_fraction - (1. + actual.sun_direction_disk[2]) * 0.5).abs()
                        < 1e-10
                );
                worst = worst.max(error);
                phase_worst = phase_worst.max(phase_error);
            }
        }
        println!("32 lunar directions/phases: max {worst:.6} deg / {phase_worst:.6} fraction");
    }
    #[test]
    fn time_of_day_lunar_limb_points_toward_sun() {
        let observer = Observer::new(-33.8688, 151.2093, 34.).unwrap();
        let mut checked = 0;
        for utc in samples::UTC {
            let lunar = lunar_position(utc, observer);
            let sun =
                DVec3::from_array(super::super::solar::solar_position(utc, observer).direction());
            let [right, up] = lunar.horizontal.disk_axes().map(DVec3::from_array);
            let [x, y, _] = lunar.sun_direction_disk;
            let sun_on_disk = glam::DVec2::new(sun.dot(right), sun.dot(up));
            let mapped = glam::DVec2::new(x, y);
            if sun_on_disk.length() > 0.05 {
                checked += 1;
                assert!(mapped.normalize().dot(sun_on_disk.normalize()) > 0.999);
            }
        }
        assert!(checked >= 4);
    }
}
