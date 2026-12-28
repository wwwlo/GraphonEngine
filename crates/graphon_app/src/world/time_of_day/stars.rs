//! An equatorial-of-date star field. No translation, refraction or precession of an authored catalogue.
//! Greenwich mean sidereal time: J. Meeus, Astronomical Algorithms, 2nd ed., ch. 12.
//! Original implementation; no third-party source code or star catalogue is embedded.

use super::solar::{days_j2000, Observer};
use glam::{DMat3, DVec3};

pub(super) fn sidereal_radians(utc_micros: i64, east_longitude_deg: f64) -> f64 {
    let d = days_j2000(utc_micros);
    let t = d / 36525.0;
    (280.46061837
        + 360.98564736629 * d
        + t * t * (0.000387933 - t / 38_710_000.)
        + east_longitude_deg)
        .rem_euclid(360.)
        .to_radians()
}

pub(super) fn equator_to_world(utc_micros: i64, observer: Observer) -> DMat3 {
    let (s, c) = sidereal_radians(utc_micros, observer.longitude_deg).sin_cos();
    let (sp, cp) = observer.latitude_deg.to_radians().sin_cos();
    let (sn, cn) = observer
        .north_yaw_deg
        .rem_euclid(360.)
        .to_radians()
        .sin_cos();
    let east = DVec3::new(cn, 0., sn);
    let north = DVec3::new(sn, 0., -cn);
    // Equatorial x lies on the upper meridian at sidereal angle zero.
    let equator_on_meridian = DVec3::Y * cp - north * sp;
    DMat3::from_cols(
        c * equator_on_meridian - s * east,
        s * equator_on_meridian + c * east,
        DVec3::Y * sp + north * cp,
    )
}

/// World directions of equatorial +X (equinox), +Y (RA 6h), +Z (north pole).
pub fn star_frame(utc_micros: i64, observer: Observer) -> [[f64; 3]; 3] {
    equator_to_world(utc_micros, observer).to_cols_array_2d()
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::DVec3;
    #[test]
    fn time_of_day_stars() {
        let epoch = 946_728_000_000_000; // J2000: Greenwich sidereal angle 280.46061837 deg
        let here = Observer::new(0., 0., 0.).unwrap();
        let [a, b, pole] = star_frame(epoch, here).map(DVec3::from_array);
        let sidereal = 280.46061837_f64.to_radians();
        assert!(a.distance(DVec3::new(-sidereal.sin(), sidereal.cos(), 0.)) < 1e-7);
        assert!(pole.distance(DVec3::NEG_Z) < 1e-10);
        assert!(a.cross(b).distance(pole) < 1e-12);
        let later = star_frame(epoch + 21_600_000_000, here).map(DVec3::from_array);
        assert!((a.angle_between(later[0]).to_degrees() - 90.246412) < 1e-5);
        let observer = Observer::new(-33., 84., 90.).unwrap();
        let p = DVec3::from_array(star_frame(epoch, observer)[2]);
        assert!(
            p.distance(DVec3::new(
                33_f64.to_radians().cos(),
                (-33_f64).to_radians().sin(),
                0.
            )) < 1e-12
        );
    }
}
