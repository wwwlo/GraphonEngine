//! CPU cloud geometry, history validity rules and shadow transport helpers
//! shared by tests and mirrored by the cloud WGSL modules.
use glam::Vec3;

pub const CLOUD_PLANET_RADIUS_M: f32 = 6_360_000.;

/// Intersection of a world-space ray with the spherical cloud shell, in metres.
/// Returns `[t0, t1]`; an empty interval (`t1 <= t0`) yields zero light and unit
/// transmittance. Clipped by `max_dist_m` (nearest surface) and the ground sphere.
pub fn cloud_ray_interval(
    origin_m: Vec3,
    dir: Vec3,
    sea_level_m: f32,
    base_m: f32,
    thickness_m: f32,
    max_dist_m: f32,
) -> [f32; 2] {
    let dir = dir.normalize_or_zero();
    if dir == Vec3::ZERO || thickness_m <= 0.0 || max_dist_m <= 0.0 {
        return [0.0, 0.0];
    }
    let r = CLOUD_PLANET_RADIUS_M;
    let h_origin = origin_m.y - sea_level_m;
    if h_origin < -1.0 {
        return [0.0, 0.0];
    }
    let r_origin = r + h_origin;
    let b = r_origin * dir.y;
    let c_at = |h_s: f32| (h_origin - h_s) * (2.0 * r + h_origin + h_s);

    let mut limit = max_dist_m;
    let dg = b * b - c_at(0.0);
    if dg >= 0.0 {
        let tg = -b - dg.sqrt();
        if tg >= 0.0 {
            limit = limit.min(tg);
        }
    }

    let base = base_m.max(0.0);
    let top = base + thickness_m;
    let d_out = b * b - c_at(top);
    if d_out <= 0.0 {
        return [0.0, 0.0];
    }
    let so = d_out.sqrt();
    let mut lo = (-b - so).max(0.0);
    let mut hi = (-b + so).min(limit);

    let d_in = b * b - c_at(base);
    if d_in >= 0.0 {
        let si = d_in.sqrt();
        if h_origin < base {
            lo = lo.max(-b + si);
        } else if -b - si > lo {
            hi = hi.min(-b - si);
        }
    }
    if hi <= lo || !lo.is_finite() || !hi.is_finite() {
        [0.0, 0.0]
    } else {
        [lo, hi]
    }
}

/// CPU reference transport over `[t0, t1]` for a homogeneous density, used to
/// verify the empty-interval contract without a GPU.
pub fn integrate_constant_cloud(
    interval: [f32; 2],
    sigma_t: f32,
    source_radiance: Vec3,
) -> (Vec3, f32) {
    let length = (interval[1] - interval[0]).max(0.0);
    if length <= 0.0 || sigma_t <= 0.0 {
        return (Vec3::ZERO, 1.0);
    }
    let transmittance = (-sigma_t * length).exp();
    (source_radiance * (1.0 - transmittance), transmittance)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn altitude_at(origin: Vec3, dir: Vec3, t: f32, sea_level_m: f32) -> f32 {
        let r = CLOUD_PLANET_RADIUS_M;
        let center = Vec3::new(origin.x, sea_level_m - r, origin.z);
        (origin + dir * t - center).length() - r
    }

    fn assert_on_altitude(origin: Vec3, dir: Vec3, t: f32, sea_level_m: f32, expected_m: f32) {
        let h = altitude_at(origin, dir, t, sea_level_m);
        assert!(
            (h - expected_m).abs() < 2.5,
            "altitude {h} != {expected_m} at t={t}"
        );
    }

    #[test]
    fn cloud_ray_interval_cases() {
        let sea = 0.0;
        let base = 1800.0;
        let thick = 600.0;
        let far = 500_000.0;

        // From below, straight up.
        let iv = cloud_ray_interval(Vec3::new(0., 100., 0.), Vec3::Y, sea, base, thick, far);
        assert!(iv[0] > 0.0 && iv[1] > iv[0], "from below interval {iv:?}");
        assert_on_altitude(Vec3::new(0., 100., 0.), Vec3::Y, iv[0], sea, base);
        assert_on_altitude(Vec3::new(0., 100., 0.), Vec3::Y, iv[1], sea, base + thick);

        // Slanted ray from below: length inside shell exceeds vertical thickness.
        let slant_dir = Vec3::new(1.0, 1.0, 0.0).normalize();
        let slant = cloud_ray_interval(Vec3::new(0., 100., 0.), slant_dir, sea, base, thick, far);
        assert!(
            slant[1] - slant[0] > thick * 1.2,
            "slant shell chord {slant:?}"
        );
        assert_on_altitude(Vec3::new(0., 100., 0.), slant_dir, slant[0], sea, base);
        assert_on_altitude(
            Vec3::new(0., 100., 0.),
            slant_dir,
            slant[1],
            sea,
            base + thick,
        );

        // Inside the layer: upward starts at zero, downward stops at base.
        let inside_origin = Vec3::new(0., 2000., 0.);
        let up = cloud_ray_interval(inside_origin, Vec3::Y, sea, base, thick, far);
        assert!(up[0] == 0.0 && up[1] > 0.0, "inside up {up:?}");
        assert_on_altitude(inside_origin, Vec3::Y, up[1], sea, base + thick);
        let down = cloud_ray_interval(inside_origin, Vec3::NEG_Y, sea, base, thick, far);
        assert!(down[0] == 0.0 && down[1] > 0.0, "inside down {down:?}");
        assert_on_altitude(inside_origin, Vec3::NEG_Y, down[1], sea, base);

        // Above the layer looking down enters the top and exits the bottom.
        let above_origin = Vec3::new(0., 5000., 0.);
        let from_above = cloud_ray_interval(above_origin, Vec3::NEG_Y, sea, base, thick, far);
        assert!(
            from_above[0] > 0.0 && from_above[1] > from_above[0],
            "above {from_above:?}"
        );
        assert_on_altitude(above_origin, Vec3::NEG_Y, from_above[0], sea, base + thick);
        assert_on_altitude(above_origin, Vec3::NEG_Y, from_above[1], sea, base);

        // Grazing ray whose perigee lies inside the upper shell: the chord stays
        // above the inner sphere (never reaches cloud base).
        let h_top = base + thick;
        let h_min_wanted = h_top - 15.0;
        let graze_origin = Vec3::new(0., h_top + 20.0, 0.0);
        let r_origin_g = CLOUD_PLANET_RADIUS_M + (h_top + 20.0);
        let r_min_g = CLOUD_PLANET_RADIUS_M + h_min_wanted;
        let mu_g = -(1.0 - (r_min_g / r_origin_g).powi(2)).max(0.0).sqrt();
        let graze_dir = Vec3::new((1.0 - mu_g * mu_g).sqrt(), mu_g, 0.0);
        let graze = cloud_ray_interval(graze_origin, graze_dir, sea, base, thick, far);
        assert!(
            graze[1] > graze[0] && graze[0] > 0.0,
            "grazing chord {graze:?}"
        );
        assert_on_altitude(graze_origin, graze_dir, graze[0], sea, h_top);
        assert_on_altitude(graze_origin, graze_dir, graze[1], sea, h_top);
        let t_perigee = -graze_dir.dot(Vec3::new(0.0, r_origin_g, 0.0));
        assert!(altitude_at(graze_origin, graze_dir, t_perigee, sea) >= base - 1.0);

        // Touching/skimming above the outer sphere without entry: empty interval.
        let miss = cloud_ray_interval(
            Vec3::new(0., h_top + 50.0, 0.0),
            Vec3::new(1.0, 0.00005, 0.0).normalize(),
            sea,
            base,
            thick,
            far,
        );
        let (l_miss, t_miss) = integrate_constant_cloud(miss, 0.02, Vec3::splat(3.0));
        assert_eq!(miss[1], 0.0, "expected miss, got {miss:?}");
        assert_eq!(l_miss, Vec3::ZERO);
        assert_eq!(t_miss, 1.0);

        // Ray pointing away from the layer below it: empty, zero light, unit T.
        let away = cloud_ray_interval(Vec3::new(0., 100., 0.0), Vec3::NEG_Y, sea, base, thick, far);
        let (l_away, t_away) = integrate_constant_cloud(away, 0.05, Vec3::splat(2.0));
        assert_eq!(away, [0.0, 0.0]);
        assert_eq!((l_away, t_away), (Vec3::ZERO, 1.0));

        // Ground impact: ray from inside cloud downward is cut by the ground sphere
        // (cannot pass below base into the planet); surface ray downward is empty.
        let ground_down =
            cloud_ray_interval(Vec3::new(0., 0.5, 0.0), Vec3::NEG_Y, sea, base, thick, far);
        assert_eq!(ground_down, [0.0, 0.0], "ground ray down {ground_down:?}");
        let low_angle_to_ground = cloud_ray_interval(
            Vec3::new(0., 3000.0, 0.0),
            Vec3::new(0.0, -0.08, 1.0).normalize(),
            sea,
            base,
            thick,
            far,
        );
        assert!(low_angle_to_ground[1] > low_angle_to_ground[0]);
        assert_on_altitude(
            Vec3::new(0., 3000.0, 0.0),
            Vec3::new(0.0, -0.08, 1.0).normalize(),
            low_angle_to_ground[1],
            sea,
            base,
        );

        // Mountain occludes the layer: surface closer than base gives empty segment.
        let mountain_close =
            cloud_ray_interval(Vec3::new(0., 100., 0.0), Vec3::Y, sea, base, thick, 900.0);
        assert_eq!(mountain_close, [0.0, 0.0]);
        let (l_occ, t_occ) = integrate_constant_cloud(mountain_close, 0.05, Vec3::splat(4.0));
        assert_eq!((l_occ, t_occ), (Vec3::ZERO, 1.0));

        // Mountain inside the layer: ray ends at mountain, not at cloud top.
        let mountain_mid =
            cloud_ray_interval(Vec3::new(0., 100.0, 0.0), Vec3::Y, sea, base, thick, 1950.0);
        assert!(
            (mountain_mid[1] - 1950.0).abs() < 2.0,
            "mountain clip {mountain_mid:?}"
        );

        // Sun below horizon / zero max distance never divides by zero or yields NaN.
        let zero_dist =
            cloud_ray_interval(Vec3::ZERO, Vec3::new(0.2, 0.0, 0.0), sea, base, thick, 0.0);
        assert_eq!(zero_dist, [0.0, 0.0]);
        assert!(zero_dist.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn cloud_profile_specs_match_plan() {
        use crate::atmosphere::CloudProfile;
        let r = CloudProfile::Reference.spec();
        assert_eq!(
            (r.axis_divisor, r.view_steps, r.light_steps, r.temporal),
            (1, 96, 12, false)
        );
        let h = CloudProfile::High.spec();
        assert_eq!(
            (h.axis_divisor, h.view_steps, h.light_steps, h.temporal),
            (2, 64, 8, true)
        );
        let m = CloudProfile::Medium.spec();
        assert_eq!(
            (m.axis_divisor, m.view_steps, m.light_steps, m.temporal),
            (4, 40, 5, true)
        );
    }
}
