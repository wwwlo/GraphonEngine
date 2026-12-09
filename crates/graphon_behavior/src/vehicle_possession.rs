//! Reusable vehicle possession: tag-based ownership, safe multi-point exits
//! and camera binding. One instance is assigned to each chassis (Frame).
//! The node deliberately does not know scene entity IDs.

use crate::cx::ExecCx;
use crate::host::BgHost;
use crate::model::{BgNode, BgParamDefault, BgParamSpec, BgParamType, BgPort, EXEC_IN, EXEC_NEXT};
use crate::registry::{BgNodeAccess, BgNodeCategory, BgNodeDef};
use glam::Vec3;

const OCCUPIED: &str = "vehicle.occupied";
const ACCESS: BgNodeAccess = BgNodeAccess {
    reads_world: true,
    writes_world: true,
    ..BgNodeAccess::MAIN_THREAD
};

const PORTS: &[BgPort] = &[EXEC_IN];
const OUT: &[BgPort] = &[EXEC_NEXT];

const PARAMS: &[BgParamSpec] = &[
    BgParamSpec::with_default(
        "player_tag",
        BgParamType::Str,
        BgParamDefault::Str("player"),
    )
    .with_label("Driver tag"),
    BgParamSpec::with_default(
        "vehicle_tag",
        BgParamType::Str,
        BgParamDefault::Str("vehicle"),
    )
    .with_label("Vehicle tag"),
    BgParamSpec::with_default(
        "player_camera_tag",
        BgParamType::Str,
        BgParamDefault::Str("player.camera"),
    )
    .with_label("Player camera tag"),
    BgParamSpec::with_default(
        "vehicle_camera_tag",
        BgParamType::Str,
        BgParamDefault::Str("vehicle.camera"),
    )
    .with_label("Vehicle camera tag"),
    BgParamSpec::with_default("enter_distance", BgParamType::F32, BgParamDefault::F32(3.5))
        .with_label("Enter distance, m")
        .with_range(0.5, 15.0),
    BgParamSpec::with_default("exit.max_speed", BgParamType::F32, BgParamDefault::F32(1.0))
        .with_label("Safe exit speed m/s")
        .with_range(0.0, 40.0),
    BgParamSpec::with_default(
        "exit.allow_moving",
        BgParamType::Bool,
        BgParamDefault::Bool(false),
    )
    .with_label("Allow moving exits"),
    BgParamSpec::with_default("exit.radius", BgParamType::F32, BgParamDefault::F32(0.35))
        .with_label("Exit capsule radius")
        .with_range(0.1, 1.0),
    BgParamSpec::with_default(
        "exit.half_height",
        BgParamType::F32,
        BgParamDefault::F32(0.70),
    )
    .with_label("Exit capsule cylinder half height")
    .with_range(0.2, 1.5),
    BgParamSpec::with_default("exit.lateral", BgParamType::F32, BgParamDefault::F32(2.6))
        .with_label("Exit side distance")
        .with_range(1.0, 7.0),
    BgParamSpec::with_default(
        "exit.longitudinal",
        BgParamType::F32,
        BgParamDefault::F32(3.5),
    )
    .with_label("Exit front/rear distance")
    .with_range(1.0, 8.0),
];

#[derive(Default)]
struct Possession {
    occupant: u64,
    player_camera: u64,
}

pub struct VehiclePossession;

fn clamp_param(node: &BgNode, key: &str, default: f32, lo: f32, hi: f32) -> f32 {
    let v = node.param_f32(key, default);
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        default
    }
}

/// Direct-child cameras are unambiguous when multiple vehicles exist.
/// A solitary globally tagged camera stays supported for legacy scenes.
fn camera_for(host: &dyn BgHost, owner: u64, tag: &str) -> Option<u64> {
    let cameras = host.find_by_tag(tag, false);
    cameras
        .iter()
        .copied()
        .find(|&id| host.entity_parent(id) == Some(owner) && host.camera_pose(id).is_some())
        .or_else(|| {
            if cameras.len() == 1
                && host.entity_parent(cameras[0]).is_none()
                && host.camera_pose(cameras[0]).is_some()
            {
                Some(cameras[0])
            } else {
                None
            }
        })
}

/// Select only the nearest car for the same interact press; node execution
/// order cannot change the car selected, even with multiple near vehicles.
fn nearest_car(host: &dyn BgHost, player: u64, vehicle_tag: &str, radius: f32) -> Option<u64> {
    let pos = host.entity_position(player)?;
    host.find_by_tag(vehicle_tag, false)
        .into_iter()
        .filter_map(|car| {
            let at = host.entity_position(car)?;
            let dist = pos.distance_squared(at);
            (dist.is_finite() && dist <= radius * radius).then_some((car, dist))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)))
        .map(|pair| pair.0)
}

/// Candidate coordinates are unscaled physical metres relative to chassis.
/// Probe for support, then run an exact capsule overlap before teleportation.
/// Ground is offset by 5 cm to prevent a false penetration with the floor.
fn safe_exit(
    host: &mut dyn BgHost,
    chassis: u64,
    occupant: u64,
    lateral: f32,
    longitudinal: f32,
    radius: f32,
    half_height: f32,
) -> Option<Vec3> {
    let body = host.physics_body_state(chassis)?;
    let positions = [
        body.right * lateral,
        -body.right * lateral,
        body.forward * longitudinal,
        -body.forward * longitudinal,
    ];
    for offset in positions {
        let start = body.position + offset + Vec3::Y * 2.0;
        let hit = match host.physics_raycast(start, Vec3::NEG_Y, 5.0, u16::MAX, chassis) {
            Some(hit)
                if hit.target != occupant
                    && hit.target != chassis
                    && hit.normal.dot(Vec3::Y) >= 0.6
                    && hit.point.is_finite() =>
            {
                hit
            }
            _ => continue,
        };
        let center = hit.point + Vec3::Y * (radius + half_height + 0.05);
        if host.physics_exit_capsule_clear(center, radius, half_height, occupant, chassis)
            == Some(true)
        {
            return Some(center);
        }
    }
    None
}

impl BgNodeDef for VehiclePossession {
    fn kind_id(&self) -> &'static str {
        "vehicle-possession"
    }
    fn title(&self) -> &'static str {
        "Vehicle: possession / safe exit"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn access(&self) -> BgNodeAccess {
        ACCESS
    }
    fn params(&self) -> &'static [BgParamSpec] {
        PARAMS
    }
    fn inputs(&self) -> &'static [BgPort] {
        PORTS
    }
    fn outputs(&self) -> &'static [BgPort] {
        OUT
    }

    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let car = cx.self_id;
        let player_tag = node.param_str_or("player_tag", "player");
        let vehicle_tag = node.param_str_or("vehicle_tag", "vehicle");
        let occupied = cx.host.has_tag(car, OCCUPIED, false);
        // A map-driven vehicle switch transfers the occupied tag outside this
        // node. Drop stale local driver state on the next unoccupied frame.
        if !occupied {
            *cx.rt.local_entry(cx.node, Possession::default) = Possession::default();
        }
        if occupied && cx.frame.input.action_pressed("vehicle_exit") {
            let state = cx.rt.local_entry(cx.node, Possession::default);
            let player = if state.occupant != 0 {
                state.occupant
            } else {
                cx.host
                    .find_by_tag(player_tag, false)
                    .first()
                    .copied()
                    .unwrap_or(0)
            };
            let max_speed = clamp_param(node, "exit.max_speed", 1.0, 0.0, 40.0);
            let speed = cx
                .host
                .physics_body_state(car)
                .map_or(f32::INFINITY, |b| b.linear_velocity.length());
            if player != 0 && (node.param_bool("exit.allow_moving", false) || speed <= max_speed) {
                let radius = clamp_param(node, "exit.radius", 0.35, 0.1, 1.0);
                let half_height = clamp_param(node, "exit.half_height", 0.7, 0.2, 1.5);
                let side = clamp_param(node, "exit.lateral", 2.6, 1.0, 7.0);
                let front = clamp_param(node, "exit.longitudinal", 3.5, 1.0, 8.0);
                let player_cam = if state.player_camera != 0 {
                    Some(state.player_camera)
                } else {
                    camera_for(
                        cx.host,
                        player,
                        node.param_str_or("player_camera_tag", "player.camera"),
                    )
                };
                if let (Some(position), Some(cam)) = (
                    safe_exit(cx.host, car, player, side, front, radius, half_height),
                    player_cam,
                ) {
                    // Switch camera first. If it is unavailable (e.g. a
                    // timeline owns camera cuts), never move the driver.
                    // Failed teleport restores the active vehicle camera.
                    let old_cam = cx.host.active_camera();
                    if cx.host.activate_camera(cam) {
                        if cx.host.teleport(player, position, true) {
                            cx.host.set_enabled(player, true);
                            cx.host.remove_tag(car, OCCUPIED);
                            let state = cx.rt.local_entry(cx.node, Possession::default);
                            *state = Possession::default();
                        } else if old_cam != 0 {
                            cx.host.activate_camera(old_cam);
                        }
                    }
                }
            }
        } else if !occupied && cx.frame.input.action_pressed("interact") {
            let radius = clamp_param(node, "enter_distance", 3.5, 0.5, 15.0);
            let player = cx
                .host
                .find_by_tag(player_tag, false)
                .into_iter()
                .find(|&id| nearest_car(cx.host, id, vehicle_tag, radius) == Some(car));
            if let Some(player) = player {
                if cx.host.find_by_tag(OCCUPIED, false).is_empty() {
                    let vehicle_cam = camera_for(
                        cx.host,
                        car,
                        node.param_str_or("vehicle_camera_tag", "vehicle.camera"),
                    );
                    let player_cam = camera_for(
                        cx.host,
                        player,
                        node.param_str_or("player_camera_tag", "player.camera"),
                    );
                    if let (Some(vehicle_cam), Some(player_cam)) = (vehicle_cam, player_cam) {
                        if cx.host.activate_camera(vehicle_cam) {
                            cx.host.set_enabled(player, false);
                            cx.host.add_tag(car, OCCUPIED);
                            let state = cx.rt.local_entry(cx.node, Possession::default);
                            state.occupant = player;
                            state.player_camera = player_cam;
                        }
                    }
                }
            }
        }
        cx.next();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{BgEvent, BgPhysicsBodyState, BgRayHit};
    use crate::model::BgValue;
    use std::collections::BTreeMap;

    struct Mock {
        player: u64,
        car: u64,
        other_car: Option<u64>,
        obstacle_right: bool,
        blocked: bool,
    }

    impl BgHost for Mock {
        fn post_event(&mut self, _event: BgEvent) {}
        fn entity_position(&self, id: u64) -> Option<Vec3> {
            if id == self.player {
                Some(Vec3::new(0.0, 0.0, 0.0))
            } else if id == self.car {
                Some(Vec3::new(1.0, 0.0, 0.0))
            } else if self.other_car == Some(id) {
                Some(Vec3::new(0.4, 0.0, 0.0))
            } else {
                None
            }
        }
        fn find_by_tag(&self, tag: &str, _: bool) -> Vec<u64> {
            match tag {
                "player" => vec![self.player],
                "vehicle" => {
                    let mut cars = vec![self.car];
                    if let Some(other) = self.other_car {
                        cars.push(other);
                    }
                    cars
                }
                _ => vec![],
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
        fn physics_body_state(&self, id: u64) -> Option<BgPhysicsBodyState> {
            (id == self.car).then_some(BgPhysicsBodyState {
                position: Vec3::ZERO,
                linear_velocity: Vec3::ZERO,
                angular_velocity: Vec3::ZERO,
                mass: 100.0,
                forward: Vec3::NEG_Z,
                right: Vec3::X,
                up: Vec3::Y,
            })
        }
        fn physics_raycast(
            &mut self,
            origin: Vec3,
            dir: Vec3,
            _: f32,
            _: u16,
            _: u64,
        ) -> Option<BgRayHit> {
            Some(BgRayHit {
                target: 42,
                dist: 2.0,
                point: origin + dir * 2.0,
                normal: Vec3::Y,
            })
        }
        fn physics_exit_capsule_clear(
            &self,
            center: Vec3,
            _: f32,
            _: f32,
            _: u64,
            _: u64,
        ) -> Option<bool> {
            Some(!self.blocked && !(self.obstacle_right && center.x > 0.0))
        }
    }

    #[test]
    fn nearest_vehicle_wins_the_same_interact_press() {
        let host = Mock {
            player: 10,
            car: 40,
            other_car: Some(41),
            obstacle_right: false,
            blocked: false,
        };
        assert_eq!(nearest_car(&host, 10, "vehicle", 3.5), Some(41));
        assert_eq!(nearest_car(&host, 10, "vehicle", 0.2), None);
    }

    #[test]
    fn prefers_second_exit_when_first_capsule_is_obstructed() {
        let mut host = Mock {
            player: 10,
            car: 40,
            other_car: None,
            obstacle_right: true,
            blocked: false,
        };
        let exit = safe_exit(&mut host, 40, 10, 2.6, 3.5, 0.35, 0.7).unwrap();
        assert!(exit.x < -2.0);
        host.blocked = true;
        assert!(safe_exit(&mut host, 40, 10, 2.6, 3.5, 0.35, 0.7).is_none());
    }
}
