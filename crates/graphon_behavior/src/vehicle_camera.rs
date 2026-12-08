//! Frame-driven third-person camera with collision-safe spring arm.
//! State is local to the Behavior instance and is never shared between cars.

use crate::cx::ExecCx;
use crate::host::BgHost;
use crate::model::{BgNode, BgParamDefault, BgParamSpec, BgParamType, BgPort, EXEC_IN, EXEC_NEXT};
use crate::registry::{BgNodeAccess, BgNodeCategory, BgNodeDef};
use glam::{Quat, Vec3};
use std::sync::Arc;

const ACCESS: BgNodeAccess = BgNodeAccess {
    reads_world: true,
    writes_world: true,
    ..BgNodeAccess::MAIN_THREAD
};
const IN: &[BgPort] = &[EXEC_IN];
const OUT: &[BgPort] = &[EXEC_NEXT];

const PARAMS: &[BgParamSpec] = &[
    BgParamSpec::with_default(
        "vehicle_tag",
        BgParamType::Str,
        BgParamDefault::Str("vehicle.occupied"),
    )
    .with_label("Occupied vehicle tag"),
    BgParamSpec::with_default("arm.length", BgParamType::F32, BgParamDefault::F32(6.5))
        .with_label("Spring arm length (m)")
        .with_range(1.0, 20.0),
    BgParamSpec::with_default("arm.height", BgParamType::F32, BgParamDefault::F32(2.0))
        .with_label("Camera height (m)")
        .with_range(0.0, 8.0),
    BgParamSpec::with_default("arm.pitch_deg", BgParamType::F32, BgParamDefault::F32(8.0))
        .with_label("Base pitch (degrees)")
        .with_range(-35.0, 65.0),
    BgParamSpec::with_default("focus.height", BgParamType::F32, BgParamDefault::F32(0.65))
        .with_label("Focus above chassis (m)")
        .with_range(-2.0, 5.0),
    BgParamSpec::with_default(
        "smooth.position",
        BgParamType::F32,
        BgParamDefault::F32(9.0),
    )
    .with_label("Position damping (1/s)")
    .with_range(0.0, 50.0),
    BgParamSpec::with_default(
        "smooth.rotation",
        BgParamType::F32,
        BgParamDefault::F32(6.0),
    )
    .with_label("Rotation damping (1/s)")
    .with_range(0.0, 50.0),
    BgParamSpec::with_default(
        "look_ahead.time",
        BgParamType::F32,
        BgParamDefault::F32(0.25),
    )
    .with_label("Velocity anticipation (s)")
    .with_range(0.0, 1.5),
    BgParamSpec::with_default("look_ahead.max", BgParamType::F32, BgParamDefault::F32(3.0))
        .with_label("Max anticipation (m)")
        .with_range(0.0, 12.0),
    BgParamSpec::with_default(
        "collision.radius",
        BgParamType::F32,
        BgParamDefault::F32(0.25),
    )
    .with_label("Camera volume radius (m)")
    .with_range(0.0, 0.75),
    BgParamSpec::with_default(
        "collision.margin",
        BgParamType::F32,
        BgParamDefault::F32(0.18),
    )
    .with_label("Camera surface margin (m)")
    .with_range(0.02, 0.8),
    BgParamSpec::with_default(
        "orbit.speed_deg",
        BgParamType::F32,
        BgParamDefault::F32(110.0),
    )
    .with_label("Right stick orbit speed")
    .with_range(0.0, 360.0),
    BgParamSpec::with_default(
        "orbit.return_rate",
        BgParamType::F32,
        BgParamDefault::F32(0.6),
    )
    .with_label("Idle orbit return (1/s)")
    .with_range(0.0, 10.0),
    BgParamSpec::with_default(
        "orbit.max_pitch_deg",
        BgParamType::F32,
        BgParamDefault::F32(55.0),
    )
    .with_label("Orbit pitch limit")
    .with_range(5.0, 80.0),
    BgParamSpec::with_default("fov.base", BgParamType::F32, BgParamDefault::F32(62.0))
        .with_label("Low-speed FOV (deg)")
        .with_range(30.0, 110.0),
    BgParamSpec::with_default("fov.fast", BgParamType::F32, BgParamDefault::F32(78.0))
        .with_label("High-speed FOV (deg)")
        .with_range(30.0, 110.0),
    BgParamSpec::with_default("fov.speed", BgParamType::F32, BgParamDefault::F32(30.0))
        .with_label("Speed for high FOV (m/s)")
        .with_range(1.0, 100.0),
];

#[derive(Default)]
struct ChaseState {
    chassis: u64,
    initialized: bool,
    position: Vec3,
    focus: Vec3,
    yaw: f32,
    pitch: f32,
    orbit_yaw: f32,
    orbit_pitch: f32,
    fov: f32,
}

fn param(node: &BgNode, name: &str, fallback: f32, min: f32, max: f32) -> f32 {
    let v = node.param_f32(name, fallback);
    if v.is_finite() {
        v.clamp(min, max)
    } else {
        fallback
    }
}

fn damping(rate: f32, dt: f32) -> f32 {
    if rate <= 0.0 {
        1.0
    } else {
        1.0 - (-rate * dt.max(0.0)).exp()
    }
}

fn smooth_angle(from: f32, to: f32, alpha: f32) -> f32 {
    let delta =
        (to - from + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
    from + delta * alpha
}

/// A child camera follows only its own car, not another occupied car.
/// The single global-camera layout is retained for old test scenes.
fn chassis_for(host: &dyn BgHost, camera: u64, tag: &str) -> Option<u64> {
    let mut parent = host.entity_parent(camera);
    for _ in 0..16 {
        let Some(id) = parent else { break };
        if host.has_tag(id, tag, false) {
            return Some(id);
        }
        parent = host.entity_parent(id);
    }
    let cars = host.find_by_tag(tag, false);
    (cars.len() == 1 && host.entity_parent(camera).is_none())
        .then(|| cars.first().copied())
        .flatten()
}

/// Five parallel rays approximate a small camera sphere. Every query ignores
/// the followed chassis; an obstacle shortens the boom *before* rendering.
fn clipped_eye(
    host: &mut dyn BgHost,
    origin: Vec3,
    wanted: Vec3,
    chassis: u64,
    radius: f32,
    margin: f32,
) -> Vec3 {
    let path = wanted - origin;
    let length = path.length();
    if !length.is_finite() || length < 1e-4 {
        return origin;
    }
    let dir = path / length;
    // Prefer the existing continuous Jolt sphere shape cast. Unlike parallel
    // rays it cannot tunnel past sub-radius obstacles or thin triangles.
    if radius > 0.0 {
        if let Some(hit) = host.physics_camera_sphere_cast(origin, radius, path, chassis) {
            let safe = hit.map_or(length, |toi| {
                if toi.is_finite() {
                    (toi.clamp(0.0, 1.0) * length - margin).max(0.05)
                } else {
                    0.05
                }
            });
            return origin + dir * safe;
        }
    }
    // Other BgHost implementations may not have shape casting. Keep the
    // legacy five-ray volume approximation as a compatibility fallback.
    let right = dir.cross(Vec3::Y).normalize_or_zero();
    let right = if right == Vec3::ZERO { Vec3::X } else { right };
    let up = right.cross(dir).normalize_or_zero();
    let offsets = [
        Vec3::ZERO,
        right * radius,
        -right * radius,
        up * radius,
        -up * radius,
    ];
    let mut safe = length;
    for offset in offsets {
        if let Some(hit) = host.physics_raycast(origin + offset, dir, length, u16::MAX, chassis) {
            if hit.dist.is_finite() && hit.dist >= 0.0 {
                safe = safe.min((hit.dist - margin).max(0.05));
            }
        }
    }
    origin + dir * safe
}

pub struct VehicleChaseCamera;

impl BgNodeDef for VehicleChaseCamera {
    fn kind_id(&self) -> &'static str {
        "vehicle-chase-camera"
    }
    fn title(&self) -> &'static str {
        "Vehicle: spring-arm camera"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn access(&self) -> BgNodeAccess {
        ACCESS
    }
    fn inputs(&self) -> &'static [BgPort] {
        IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        PARAMS
    }

    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        // Other cameras can still tick their Behavior graphs while inactive.
        if cx.host.active_camera() != cx.self_id {
            cx.rt.local_entry(cx.node, ChaseState::default).initialized = false;
            cx.next();
            return;
        }
        let Some(chassis) = chassis_for(
            cx.host,
            cx.self_id,
            node.param_str_or("vehicle_tag", "vehicle.occupied"),
        ) else {
            cx.rt.local_entry(cx.node, ChaseState::default).initialized = false;
            cx.next();
            return;
        };
        let Some(body) = cx.host.physics_body_state(chassis) else {
            cx.next();
            return;
        };
        if !body.position.is_finite() || !body.linear_velocity.is_finite() {
            cx.next();
            return;
        }
        let dt = cx.frame.dt.clamp(0.0, 0.1);
        let horizontal_forward = Vec3::new(body.forward.x, 0.0, body.forward.z).normalize_or_zero();
        let fallback = if horizontal_forward.length_squared() < 1e-6 {
            Vec3::NEG_Z
        } else {
            horizontal_forward
        };
        let heading = (-fallback.x).atan2(-fallback.z);
        let speed = body.linear_velocity.length();
        let ahead = (body.linear_velocity * param(node, "look_ahead.time", 0.25, 0.0, 1.5))
            .clamp_length_max(param(node, "look_ahead.max", 3.0, 0.0, 12.0));
        let wanted_focus =
            body.position + Vec3::Y * param(node, "focus.height", 0.65, -2.0, 5.0) + ahead;
        let pos_rate = param(node, "smooth.position", 9.0, 0.0, 50.0);
        let rot_rate = param(node, "smooth.rotation", 6.0, 0.0, 50.0);
        let orbit_speed = param(node, "orbit.speed_deg", 110.0, 0.0, 360.0).to_radians();
        let orbit_return = param(node, "orbit.return_rate", 0.6, 0.0, 10.0);
        let pitch_limit = param(node, "orbit.max_pitch_deg", 55.0, 5.0, 80.0).to_radians();
        let axis_x = cx
            .frame
            .input
            .axis("vehicle_camera_orbit_x")
            .clamp(-1.0, 1.0);
        let axis_y = cx
            .frame
            .input
            .axis("vehicle_camera_orbit_y")
            .clamp(-1.0, 1.0);
        let arm = param(node, "arm.length", 6.5, 1.0, 20.0);
        let height = param(node, "arm.height", 2.0, 0.0, 8.0);
        let base_pitch = param(node, "arm.pitch_deg", 8.0, -35.0, 65.0).to_radians();
        let base_fov = param(node, "fov.base", 62.0, 30.0, 110.0);
        let fast_fov = param(node, "fov.fast", 78.0, 30.0, 110.0);
        let fov_speed = param(node, "fov.speed", 30.0, 1.0, 100.0);
        let target_fov = base_fov + (fast_fov - base_fov) * (speed / fov_speed).clamp(0.0, 1.0);
        let state = cx.rt.local_entry(cx.node, ChaseState::default);
        if !state.initialized || state.chassis != chassis {
            *state = ChaseState {
                initialized: true,
                chassis,
                focus: wanted_focus,
                yaw: heading,
                pitch: base_pitch,
                fov: target_fov,
                ..ChaseState::default()
            };
            let forward = Quat::from_rotation_y(state.yaw) * Vec3::NEG_Z;
            state.position = wanted_focus - forward * (arm * base_pitch.cos())
                + Vec3::Y * (height + arm * base_pitch.sin());
        }
        if axis_x.is_finite() && axis_x.abs() > 0.1 {
            state.orbit_yaw += axis_x * orbit_speed * dt;
        } else {
            state.orbit_yaw *= 1.0 - damping(orbit_return, dt);
        }
        if axis_y.is_finite() && axis_y.abs() > 0.1 {
            state.orbit_pitch += axis_y * orbit_speed * dt;
        } else {
            state.orbit_pitch *= 1.0 - damping(orbit_return, dt);
        }
        state.orbit_pitch = state.orbit_pitch.clamp(-pitch_limit, pitch_limit);
        state.yaw = smooth_angle(state.yaw, heading + state.orbit_yaw, damping(rot_rate, dt));
        state.pitch += ((base_pitch + state.orbit_pitch).clamp(-pitch_limit, pitch_limit)
            - state.pitch)
            * damping(rot_rate, dt);
        state.focus = state.focus.lerp(wanted_focus, damping(pos_rate, dt));
        let forward = Quat::from_rotation_y(state.yaw) * Vec3::NEG_Z;
        let wanted_eye = state.focus - forward * (arm * state.pitch.cos())
            + Vec3::Y * (height + arm * state.pitch.sin());
        let candidate = state.position.lerp(wanted_eye, damping(pos_rate, dt));
        let safe_eye = clipped_eye(
            cx.host,
            state.focus,
            candidate,
            chassis,
            param(node, "collision.radius", 0.25, 0.0, 0.75),
            param(node, "collision.margin", 0.18, 0.02, 0.8),
        );
        state.position = safe_eye;
        state.fov += (target_fov - state.fov) * damping(rot_rate, dt);
        cx.host.vehicle_camera_look_at(safe_eye, state.focus);
        cx.host.set_camera_fov(cx.self_id, state.fov);
        cx.next();
    }
}

pub fn vehicle_camera_defs() -> Vec<Arc<dyn BgNodeDef>> {
    vec![Arc::new(VehicleChaseCamera)]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn angle_short_way_across_wrap() {
        let a = smooth_angle(179f32.to_radians(), -179f32.to_radians(), 0.5);
        assert!((a.to_degrees() - 180.0).abs() < 0.001);
    }
    #[test]
    fn damping_is_frame_rate_independent() {
        let a = damping(5.0, 1.0 / 60.0);
        let b = damping(5.0, 1.0 / 120.0);
        assert!((1.0 - a - (1.0 - b).powi(2)).abs() < 1e-5);
    }
    use crate::host::{BgEvent, BgRayHit};
    use crate::model::BgValue;
    use std::collections::BTreeMap;

    struct Mock {
        obstacle_dist: Option<f32>,
        sphere_toi: Option<Option<f32>>,
        rays: usize,
        wrong_exclusion: bool,
    }

    impl BgHost for Mock {
        fn post_event(&mut self, _: BgEvent) {}
        fn entity_position(&self, _: u64) -> Option<Vec3> {
            None
        }
        fn find_by_tag(&self, tag: &str, _: bool) -> Vec<u64> {
            if tag == "vehicle.occupied" {
                vec![40, 50]
            } else {
                vec![]
            }
        }
        fn has_tag(&self, id: u64, tag: &str, _: bool) -> bool {
            tag == "vehicle.occupied" && (id == 40 || id == 50)
        }
        fn entity_parent(&self, id: u64) -> Option<u64> {
            if id == 1001 {
                Some(40)
            } else if id == 1002 {
                Some(50)
            } else {
                None
            }
        }
        fn set_enabled(&mut self, _: u64, _: bool) {}
        fn translate(&mut self, _: u64, _: Vec3) {}
        fn rotate_deg(&mut self, _: u64, _: Vec3) {}
        fn set_position(&mut self, _: u64, _: Vec3) {}
        fn camera_look_at(&mut self, _: Vec3, _: Vec3) {}
        fn move_character(&mut self, _: u64, _: Vec3, _: f32, _: f32, _: f32) -> Option<bool> {
            None
        }
        fn spawn_script_object(
            &mut self,
            _: &str,
            _: Vec3,
            _: bool,
            _: Option<&str>,
            _: &BTreeMap<String, BgValue>,
        ) -> u64 {
            0
        }
        fn spawn_light(&mut self, _: Vec3, _: Vec3, _: f32, _: f32) -> u64 {
            0
        }
        fn destroy_entity(&mut self, _: u64) {}
        fn physics_camera_sphere_cast(
            &mut self,
            _: Vec3,
            _: f32,
            _: Vec3,
            exclude: u64,
        ) -> Option<Option<f32>> {
            self.wrong_exclusion |= exclude != 40;
            self.sphere_toi
        }
        fn physics_raycast(
            &mut self,
            origin: Vec3,
            dir: Vec3,
            max: f32,
            _: u16,
            exclude: u64,
        ) -> Option<BgRayHit> {
            self.rays += 1;
            self.wrong_exclusion |= exclude != 40;
            let dist = self.obstacle_dist?;
            (dist <= max).then(|| BgRayHit {
                target: 77,
                dist,
                point: origin + dir * dist,
                normal: Vec3::Z,
            })
        }
    }

    #[test]
    fn collision_limits_camera_boom_and_ignores_chassis() {
        let mut host = Mock {
            obstacle_dist: Some(2.0),
            sphere_toi: None,
            rays: 0,
            wrong_exclusion: false,
        };
        let eye = clipped_eye(&mut host, Vec3::ZERO, Vec3::NEG_Z * 6.0, 40, 0.25, 0.15);
        assert!((eye.length() - 1.85).abs() < 1e-4);
        assert_eq!(host.rays, 5);
        assert!(!host.wrong_exclusion);
        host.obstacle_dist = None;
        let clear = clipped_eye(&mut host, Vec3::ZERO, Vec3::NEG_Z * 6.0, 40, 0.25, 0.15);
        assert_eq!(clear, Vec3::NEG_Z * 6.0);
    }

    #[test]
    fn continuous_sphere_sweep_prevents_tunneling_without_ray_fallback() {
        let mut host = Mock {
            obstacle_dist: None,
            sphere_toi: Some(Some(0.4)),
            rays: 0,
            wrong_exclusion: false,
        };
        let eye = clipped_eye(&mut host, Vec3::ZERO, Vec3::NEG_Z * 6.0, 40, 0.25, 0.2);
        assert!((eye.length() - 2.2).abs() < 1e-4);
        assert_eq!(host.rays, 0, "exact cast replaces five approximate rays");
        assert!(!host.wrong_exclusion);
        host.sphere_toi = Some(None);
        assert_eq!(
            clipped_eye(&mut host, Vec3::ZERO, Vec3::NEG_Z * 6.0, 40, 0.25, 0.2),
            Vec3::NEG_Z * 6.0,
        );
        assert_eq!(host.rays, 0);
    }

    #[test]
    fn separate_child_cameras_bind_to_their_own_car() {
        let host = Mock {
            obstacle_dist: None,
            sphere_toi: None,
            rays: 0,
            wrong_exclusion: false,
        };
        assert_eq!(chassis_for(&host, 1001, "vehicle.occupied"), Some(40));
        assert_eq!(chassis_for(&host, 1002, "vehicle.occupied"), Some(50));
        assert_eq!(chassis_for(&host, 1003, "vehicle.occupied"), None);
    }
}
