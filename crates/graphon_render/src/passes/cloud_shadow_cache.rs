//! Co-moving shadow coordinates. For the existing cloud fields (including both
//! Dynamic2D octaves), density(x,z,t) = density(x - wind.x*t,z - wind.y*t,0).
//! Integrate in that translated world and carry the exact wind displacement to
//! every receiver. Only relocation of the snapped map or changed inputs cause
//! a bake. Vertical altitude, the spherical interval and light direction do not
//! change under this horizontal translation.
use crate::atmosphere::{AtmosphereSnapshot, CloudMode};
use crate::snapshot::RenderSnapshot;
use glam::{Vec2, Vec3};

pub(super) const SHADOW_SIDE: u32 = 1024;
const SHADOW_TEXEL_M: f32 = 24_000.0 / SHADOW_SIDE as f32;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct ShadowKey {
    pub uniform: [[f32; 4]; 5],
    scene: u64,
    mask: Option<(u64, u32, u32)>,
    full_seed: u32,
}

struct Projection {
    // Cache-space centre used for the integration and world-space centre for receivers.
    snapped_uv: [f32; 2],
    world_uv: [f32; 2],
    axis: f32,
    bake_wind: Vec2,
}

fn project(eye: Vec3, sun: Vec3, wind: Vec2, translate: bool) -> Projection {
    let drift = if translate { wind } else { Vec2::ZERO };
    let p = eye - Vec3::new(drift.x, 0., drift.y);
    let up = if sun.y.abs() > 0.98 { Vec3::X } else { Vec3::Y };
    let u = up.cross(sun).normalize();
    let v = sun.cross(u);
    let snap = |x: f32| (x / SHADOW_TEXEL_M).round() * SHADOW_TEXEL_M;
    let plane = Vec2::new(u.dot(p), v.dot(p));
    let snapped = Vec2::new(snap(plane.x), snap(plane.y));
    // World-space projection of the moving cache. Form the small (<0.5 texel)
    // residual before adding it, not a sum of two potentially huge wind terms.
    let world_uv = Vec2::new(u.dot(eye), v.dot(eye)) + (snapped - plane);
    Projection {
        snapped_uv: snapped.to_array(),
        world_uv: world_uv.to_array(),
        // Stay near the receiver even after hours of advection. A snapped step
        // along a parallel solar ray changes no planar ray; for the curved
        // interval its origin remains within half a texel of the receiver.
        axis: if translate {
            snap(sun.dot(p))
        } else {
            sun.dot(eye)
        },
        bake_wind: wind - drift,
    }
}

fn coordinates(s: &RenderSnapshot, a: AtmosphereSnapshot) -> (Vec3, Projection) {
    let c = a.clouds;
    let sun = s
        .sun
        .map_or(Vec3::Y, |l| l.dir_to_light.normalize_or(Vec3::Y));
    let wind = if matches!(c.mode, CloudMode::Dynamic2D | CloudMode::Volumetric) {
        Vec2::from_array(c.wind_mps) * s.time_s
    } else {
        Vec2::ZERO
    };
    // A sub-texel high-frequency signal can alias when translated through an
    // existing bilinear shadow map. Keep the original per-frame integration.
    let map_smooth = super::super::cloud_thickness::identity(s).is_none_or(|(_, w, h)| {
        c.thickness_map_scale_m / w.max(h) as f32 >= SHADOW_TEXEL_M * 0.125
    });
    let smooth = map_smooth && c.scale_m >= 64. * SHADOW_TEXEL_M;
    (sun, project(s.camera.position, sun, wind, smooth))
}

impl ShadowKey {
    pub(super) fn plan(s: &RenderSnapshot) -> Option<(Self, [f32; 2])> {
        let a = s.sky_source.atmosphere()?;
        let c = a.clouds;
        if c.coverage <= 0. || c.density <= 0. {
            return None;
        }
        let kind = match c.mode {
            CloudMode::Off => return None,
            CloudMode::Static => 1.,
            CloudMode::Dynamic2D => 2.,
            CloudMode::Volumetric => 3.,
        };
        let (sun, p) = coordinates(s, a);
        let mask = super::super::cloud_thickness::identity(s);
        let scale = if mask.is_some() {
            c.thickness_map_scale_m
        } else {
            0.
        };
        Some((
            Self {
                uniform: [
                    [c.coverage, c.density, c.base_m, c.thickness_m],
                    [
                        c.scale_m,
                        (c.seed & 0x00ff_ffff) as f32,
                        p.bake_wind.x,
                        p.bake_wind.y,
                    ],
                    [a.sea_level_m, kind, scale, 0.],
                    [p.snapped_uv[0], p.snapped_uv[1], p.axis, 0.],
                    sun.extend(0.).to_array(),
                ],
                scene: s.scene_serial,
                mask,
                full_seed: c.seed,
            },
            p.world_uv,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cloud_shadow_advection_preserves_current_phase_inside_cached_cell() {
        let eye = Vec3::new(0., 2., 0.);
        let sun = Vec3::Y;
        let a = project(eye, sun, Vec2::ZERO, true);
        let b = project(eye, sun, Vec2::new(2., -3.), true);
        assert_eq!(a.snapped_uv, b.snapped_uv);
        assert_eq!(a.bake_wind, b.bake_wind);
        assert_eq!(b.world_uv, [-3., 2.]);
        assert_eq!(a.axis, b.axis);
        let c = project(eye, sun, Vec2::splat(100.), true);
        assert_ne!(b.snapped_uv, c.snapped_uv);
        let fine = project(eye, sun, Vec2::splat(3.), false);
        assert_eq!(fine.world_uv, a.world_uv);
        assert_eq!(fine.bake_wind, Vec2::splat(3.));
    }
}
