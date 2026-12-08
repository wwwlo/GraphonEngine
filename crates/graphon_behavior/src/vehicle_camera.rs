//! Frame-driven third-person camera with collision-safe spring arm.
//! State is local to the Behavior instance and is never shared between cars.

use crate::cx::ExecCx;
use crate::host::{BgHost, BgInput};
use crate::model::{BgNode, BgParamDefault, BgParamSpec, BgParamType, BgPort, EXEC_IN, EXEC_NEXT};
use crate::registry::{BgNodeAccess, BgNodeCategory, BgNodeDef};
use glam::{Quat, Vec2, Vec3};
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
    .with_label("Boom extension and look-ahead damping (1/s)")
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
    .with_label("Keyboard / right stick orbit speed (deg/s)")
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
    BgParamSpec::with_default(
        "orbit.mouse_deg_per_px",
        BgParamType::F32,
        BgParamDefault::F32(0.22),
    )
    .with_label("Mouse sensitivity (deg/px)")
    .with_range(0.0, 2.0),
    BgParamSpec::with_default(
        "orbit.invert_x",
        BgParamType::Bool,
        BgParamDefault::Bool(false),
    )
    .with_label("Invert horizontal orbit (mouse / keys / stick)"),
    BgParamSpec::with_default(
        "orbit.invert_y",
        BgParamType::Bool,
        BgParamDefault::Bool(false),
    )
    .with_label("Invert vertical orbit (mouse / keys / stick)"),
    BgParamSpec::with_default(
        "orbit.return_delay",
        BgParamType::F32,
        BgParamDefault::F32(0.65),
    )
    .with_label("Delay before recentering (s)")
    .with_range(0.0, 5.0),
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
    arm_distance: f32,
    aim_offset: Vec3,
    yaw: f32,
    pitch: f32,
    orbit: OrbitState,
    fov: f32,
}

#[derive(Default)]
struct OrbitState {
    angles: Vec2,
    hold_remaining: f32,
}

impl OrbitState {
    fn advance(
        &mut self,
        delta: Vec2,
        dt: f32,
        hold: f32,
        return_rate: f32,
        pitch_bounds: (f32, f32),
    ) {
        if delta != Vec2::ZERO {
            self.angles += delta;
            self.angles.x = wrap_angle(self.angles.x);
            self.angles.y = self.angles.y.clamp(pitch_bounds.0, pitch_bounds.1);
            self.hold_remaining = hold;
        } else {
            let return_dt = (dt - self.hold_remaining).max(0.0);
            self.hold_remaining = (self.hold_remaining - dt).max(0.0);
            if return_rate > 0.0 {
                self.angles *= 1.0 - damping(return_rate, return_dt);
            }
        }
    }
}

fn wrap_angle(angle: f32) -> f32 {
    (angle + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}

fn orbit_delta(
    input: &dyn BgInput,
    dt: f32,
    axis_speed: f32,
    mouse_speed: f32,
    invert_x: bool,
    invert_y: bool,
) -> Vec2 {
    let stick = |name| {
        let value = input.axis(name);
        if value.is_finite() && value.abs() > 0.1 {
            value.clamp(-1.0, 1.0)
        } else {
            0.0
        }
    };
    let finite = |value: f32| if value.is_finite() { value } else { 0.0 };
    let (dx, dy) = input.look();
    // Mouse input is displacement for this frame; named axes are rates.
    let mouse = Vec2::new(finite(dx), -finite(dy)) * mouse_speed;
    let axes = Vec2::new(
        stick("vehicle_camera_orbit_x"),
        stick("vehicle_camera_orbit_y"),
    );
    let delta = mouse + axes * (axis_speed * dt);
    delta
        * Vec2::new(
            if invert_x { -1.0 } else { 1.0 },
            if invert_y { -1.0 } else { 1.0 },
        )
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
    from + wrap_angle(to - from) * alpha
}

fn orbit_offset(yaw: f32, pitch: f32, distance: f32) -> Vec3 {
    let (sin, cos) = pitch.sin_cos();
    Quat::from_rotation_y(yaw) * Vec3::new(0.0, sin, cos) * distance
}

fn recover_boom(previous: f32, safe: f32, alpha: f32) -> f32 {
    if safe <= previous {
        safe
    } else {
        previous + (safe - previous) * alpha
    }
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
        let rendered = cx
            .host
            .vehicle_camera_chassis_transform(chassis)
            .filter(|m| m.is_finite());
        let position = rendered.map_or(body.position, |pose| pose.w_axis.truncate());
        let forward = rendered.map_or(body.forward, |pose| -pose.z_axis.truncate());
        let heading = if forward.x * forward.x + forward.z * forward.z > 1e-6 {
            (-forward.x).atan2(-forward.z)
        } else {
            0.0
        };
        let speed = body.linear_velocity.length();
        let ahead = (body.linear_velocity * param(node, "look_ahead.time", 0.25, 0.0, 1.5))
            .clamp_length_max(param(node, "look_ahead.max", 3.0, 0.0, 12.0));
        let pivot = position + Vec3::Y * param(node, "focus.height", 0.65, -2.0, 5.0);
        let pos_rate = param(node, "smooth.position", 9.0, 0.0, 50.0);
        let rot_rate = param(node, "smooth.rotation", 6.0, 0.0, 50.0);
        let orbit_speed = param(node, "orbit.speed_deg", 110.0, 0.0, 360.0).to_radians();
        let orbit_return = param(node, "orbit.return_rate", 0.6, 0.0, 10.0);
        let pitch_limit = param(node, "orbit.max_pitch_deg", 55.0, 5.0, 80.0).to_radians();
        let mouse_speed = param(node, "orbit.mouse_deg_per_px", 0.22, 0.0, 2.0).to_radians();
        let orbit_hold = param(node, "orbit.return_delay", 0.65, 0.0, 5.0);
        let delta = orbit_delta(
            cx.frame.input,
            dt,
            orbit_speed,
            mouse_speed,
            node.param_bool("orbit.invert_x", false),
            node.param_bool("orbit.invert_y", false),
        );
        let arm = param(node, "arm.length", 6.5, 1.0, 20.0);
        let height = param(node, "arm.height", 2.0, 0.0, 8.0);
        let base_pitch = param(node, "arm.pitch_deg", 8.0, -35.0, 65.0).to_radians();
        // Preserve the authored neutral boom position, then orbit that offset
        // at a constant radius about the actual chassis pivot.
        let neutral_boom = Vec2::new(arm * base_pitch.cos(), height + arm * base_pitch.sin());
        let radius = neutral_boom.length();
        let neutral_pitch = neutral_boom
            .y
            .atan2(neutral_boom.x)
            .clamp(-pitch_limit, pitch_limit);

        let base_fov = param(node, "fov.base", 62.0, 30.0, 110.0);
        let fast_fov = param(node, "fov.fast", 78.0, 30.0, 110.0);
        let fov_speed = param(node, "fov.speed", 30.0, 1.0, 100.0);
        let target_fov = base_fov + (fast_fov - base_fov) * (speed / fov_speed).clamp(0.0, 1.0);
        let state = cx.rt.local_entry(cx.node, ChaseState::default);
        if !state.initialized || state.chassis != chassis {
            *state = ChaseState {
                initialized: true,
                chassis,
                arm_distance: radius,
                aim_offset: ahead,
                pitch: neutral_pitch,
                fov: target_fov,
                ..ChaseState::default()
            };
        }
        state.orbit.advance(
            delta,
            dt,
            orbit_hold,
            orbit_return,
            (-pitch_limit - neutral_pitch, pitch_limit - neutral_pitch),
        );
        let turn_alpha = damping(rot_rate, dt);
        state.yaw = smooth_angle(state.yaw, state.orbit.angles.x, turn_alpha);
        let wanted_pitch = (neutral_pitch + state.orbit.angles.y).clamp(-pitch_limit, pitch_limit);
        state.pitch += (wanted_pitch - state.pitch) * turn_alpha;
        let offset = orbit_offset(heading + state.yaw, state.pitch, radius);
        let limit = clipped_eye(
            cx.host,
            pivot,
            pivot + offset,
            chassis,
            param(node, "collision.radius", 0.25, 0.0, 0.75),
            param(node, "collision.margin", 0.18, 0.02, 0.8),
        );
        let safe_distance = (limit - pivot).length().min(radius);
        let extend_alpha = damping(pos_rate, dt);
        state.arm_distance = recover_boom(state.arm_distance, safe_distance, extend_alpha);
        state.aim_offset = state.aim_offset.lerp(ahead, extend_alpha);
        let safe_eye = pivot + offset * (state.arm_distance / radius);
        state.fov += (target_fov - state.fov) * damping(rot_rate, dt);
        cx.host
            .vehicle_camera_look_at(safe_eye, pivot + state.aim_offset);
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
    fn orbit_preserves_chassis_relative_distance_at_any_angle() {
        let radius = 7.0;
        for yaw in [-3.1, -1.6, 0.0, 1.6, 3.1] {
            for pitch in [-0.95, 0.0, 0.95] {
                assert!((orbit_offset(yaw, pitch, radius).length() - radius).abs() < 1e-5);
            }
        }
        let heading = 0.8;
        let turn = 1.4;
        let attached = orbit_offset(heading + turn, 0.3, radius);
        assert!(attached.abs_diff_eq(
            Quat::from_rotation_y(heading) * orbit_offset(turn, 0.3, radius),
            1e-5
        ));
        assert_eq!(recover_boom(6.0, 2.0, 0.2), 2.0);
        assert!(recover_boom(2.0, 6.0, 0.2) < 6.0);
    }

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
    #[test]
    fn mouse_orbit_uses_pixels_and_stick_orbit_uses_time() {
        struct Input {
            look: (f32, f32),
            axis: f32,
        }
        impl BgInput for Input {
            fn look(&self) -> (f32, f32) {
                self.look
            }
            fn axis(&self, name: &str) -> f32 {
                if name == "vehicle_camera_orbit_x" {
                    self.axis
                } else {
                    0.0
                }
            }
        }
        let input = Input {
            look: (20.0, -10.0),
            axis: 0.0,
        };
        let single = orbit_delta(&input, 1.0 / 30.0, 2.0, 0.01, false, false);
        let half = Input {
            look: (10.0, -5.0),
            axis: 0.0,
        };
        assert_eq!(
            single,
            2.0 * orbit_delta(&half, 1.0 / 60.0, 2.0, 0.01, false, false)
        );
        assert!(single.x > 0.0 && single.y > 0.0);
        let stick = Input {
            look: (f32::NAN, f32::INFINITY),
            axis: 1.0,
        };
        let expected = 1.0 / 15.0;
        assert_eq!(
            orbit_delta(&stick, 1.0 / 30.0, 2.0, 0.01, false, false),
            Vec2::new(expected, 0.0)
        );
    }

    #[test]
    fn orbit_axis_inversion_applies_to_mouse_and_controller() {
        struct Input {
            look: (f32, f32),
            axes: (f32, f32),
        }
        impl BgInput for Input {
            fn look(&self) -> (f32, f32) {
                self.look
            }
            fn axis(&self, name: &str) -> f32 {
                match name {
                    "vehicle_camera_orbit_x" => self.axes.0,
                    "vehicle_camera_orbit_y" => self.axes.1,
                    _ => 0.0,
                }
            }
        }
        for input in [
            Input {
                look: (12.0, -9.0),
                axes: (0.0, 0.0),
            },
            Input {
                look: (0.0, 0.0),
                axes: (0.8, -0.5),
            },
        ] {
            let normal = orbit_delta(&input, 1.0 / 60.0, 2.0, 0.01, false, false);
            let inverted = orbit_delta(&input, 1.0 / 60.0, 2.0, 0.01, true, true);
            assert!(inverted.abs_diff_eq(-normal, 1e-6));
            let x_only = orbit_delta(&input, 1.0 / 60.0, 2.0, 0.01, true, false);
            assert!(x_only.abs_diff_eq(Vec2::new(-normal.x, normal.y), 1e-6));
        }
    }

    #[test]
    fn orbit_holds_then_recenters_and_limits_pitch() {
        let mut orbit = OrbitState::default();
        orbit.advance(Vec2::new(0.7, 2.0), 0.1, 0.6, 1.0, (-0.8, 0.8));
        let held = orbit.angles;
        assert_eq!(held.y, 0.8);
        orbit.advance(Vec2::ZERO, 0.5, 0.6, 1.0, (-0.8, 0.8));
        assert_eq!(held, orbit.angles);
        orbit.advance(Vec2::ZERO, 0.2, 0.6, 1.0, (-0.8, 0.8));
        assert!(orbit.angles.abs_diff_eq(held * (-0.1_f32).exp(), 1e-6));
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
