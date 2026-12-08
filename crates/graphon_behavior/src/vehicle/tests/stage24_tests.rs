//! Stage 24: fixed-step physics regressions for the four-patch vehicle solver.
//! Uses the same public BgHost force/raycast bridge as the runtime controller;
//! the small integrators below advance only the degrees of freedom under test.

use super::*;

const STEP: f32 = 1.0 / 120.0;

fn equilibrium_height(controller: &VehicleController, mass: f32) -> f32 {
    let wheel = controller.wheels[0];
    wheel.radius + wheel.suspension_rest_length
        - wheel.local_position.y
        - mass * 9.81 / (WHEEL_COUNT as f32 * wheel.spring_rate)
}

fn step(
    host: &mut MockHost,
    controller: VehicleController,
    dynamics: &mut VehicleWheelDynamics,
    input: VehicleInput,
) -> VehicleStepResult {
    host.contact_forces.clear();
    controller
        .fixed_pre_step_with_dynamics(host, 1, input, STEP, dynamics)
        .expect("valid chassis and fixed dt")
}

fn contact_force(host: &MockHost) -> Vec3 {
    host.contact_forces.iter().map(|(force, _)| *force).sum()
}

fn advance_horizontal(host: &mut MockHost) {
    // All dynamic forces originate in four tire patches. The vertical DOF is
    // held at suspension equilibrium when isolating straight/braking behavior.
    let acceleration = contact_force(host) / host.body.mass;
    host.body.linear_velocity.x += acceleration.x * STEP;
    host.body.linear_velocity.z += acceleration.z * STEP;
    host.body.position += Vec3::new(
        host.body.linear_velocity.x * STEP,
        0.0,
        host.body.linear_velocity.z * STEP,
    );
}

#[test]
fn stage24_stationary_suspension_equilibrium() {
    let controller = VehicleController::default();
    let mut host = MockHost::new();
    host.body.position.y = equilibrium_height(&controller, host.body.mass);
    let result = step(
        &mut host,
        controller,
        &mut VehicleWheelDynamics::default(),
        VehicleInput::default(),
    );
    assert_eq!(result.grounded_wheels, 4);
    assert_eq!(result.applied_wheels, 4);
    for wheel in &result.wheels {
        assert!(wheel.load_bearing);
        assert!((wheel.normal_load - host.body.mass * 9.81 / 4.0).abs() < 0.01);
        assert!(wheel.damper_force.abs() < 1e-5);
    }
    assert!((contact_force(&host).y - host.body.mass * 9.81).abs() < 0.02);
}

#[test]
fn stage24_spring_response_and_signed_damping() {
    let controller = VehicleController::default();
    let height = equilibrium_height(&controller, 25.0);
    let sample = |vertical_offset: f32, vertical_velocity: f32| {
        let mut host = MockHost::new();
        host.body.position.y = height + vertical_offset;
        host.body.linear_velocity.y = vertical_velocity;
        controller
            .fixed_pre_step(&mut host, 1, VehicleInput::default(), STEP)
            .unwrap()
            .wheels[0]
    };
    let compressed = sample(-0.02, 0.0);
    let extended = sample(0.02, 0.0);
    assert!(compressed.spring_force > extended.spring_force);
    let approaching = sample(0.0, -0.25);
    let receding = sample(0.0, 0.25);
    assert!(approaching.damper_force > 0.0);
    assert!(receding.damper_force < 0.0);
    assert!(approaching.normal_load > receding.normal_load);
}

#[test]
fn stage24_symmetric_straight_acceleration_no_lateral_drift() {
    let controller = VehicleController::default();
    let mut host = MockHost::new();
    host.body.position.y = equilibrium_height(&controller, host.body.mass);
    let mut dynamics = VehicleWheelDynamics::default();
    for _ in 0..240 {
        let result = step(
            &mut host,
            controller,
            &mut dynamics,
            VehicleInput {
                throttle: 1.0,
                ..Default::default()
            },
        );
        assert_eq!(result.grounded_wheels, 4);
        assert!((result.wheels[0].tire_fx - result.wheels[1].tire_fx).abs() < 1e-4);
        assert!((result.wheels[2].tire_fx - result.wheels[3].tire_fx).abs() < 1e-4);
        let yaw_torque: f32 = host
            .contact_forces
            .iter()
            .map(|(force, point)| (*point - host.body.position).cross(*force).y)
            .sum();
        assert!(
            yaw_torque.abs() < 1e-3,
            "unexpected straight-line yaw torque {yaw_torque}"
        );
        advance_horizontal(&mut host);
    }
    assert!(host.body.linear_velocity.z < -0.2);
    assert!(host.body.position.z < -0.4);
    assert!(host.body.position.x.abs() < 1e-3);
}

#[test]
fn stage24_steering_left_right_symmetry() {
    let controller = VehicleController::default();
    let steering = |direction: f32| {
        let mut host = MockHost::new();
        host.body.linear_velocity = Vec3::NEG_Z * 7.0;
        let result = controller
            .fixed_pre_step(
                &mut host,
                1,
                VehicleInput {
                    steer: direction,
                    ..Default::default()
                },
                STEP,
            )
            .unwrap();
        let yaw_torque: f32 = host
            .contact_forces
            .iter()
            .map(|(force, point)| (*point - host.body.position).cross(*force).y)
            .sum();
        (result, yaw_torque, contact_force(&host).x)
    };
    let (left, left_yaw, left_lateral) = steering(1.0);
    let (right, right_yaw, right_lateral) = steering(-1.0);
    assert!((left.wheels[0].steer_angle + right.wheels[1].steer_angle).abs() < 1e-5);
    assert!((left.wheels[1].steer_angle + right.wheels[0].steer_angle).abs() < 1e-5);
    assert!(left_yaw * right_yaw < 0.0);
    assert!((left_yaw + right_yaw).abs() < 0.02);
    assert!((left_lateral + right_lateral).abs() < 0.02);
}

fn braking_distance(surface_friction: f32) -> (f32, f32) {
    let controller = VehicleController::default();
    let mut host = MockHost::new();
    host.body.position.y = equilibrium_height(&controller, host.body.mass);
    host.surface_frictions = [surface_friction; WHEEL_COUNT];
    let mut dynamics = VehicleWheelDynamics {
        selector: GearSelector::Neutral,
        ..Default::default()
    };
    let mut speed = 8.0_f32;
    let mut distance = 0.0_f32;
    for _ in 0..1800 {
        if speed <= 0.08 {
            break;
        }
        host.body.linear_velocity = Vec3::NEG_Z * speed;
        step(
            &mut host,
            controller,
            &mut dynamics,
            VehicleInput {
                brake: 1.0,
                ..Default::default()
            },
        );
        let braking_acceleration = contact_force(&host).z / host.body.mass;
        speed = (speed - braking_acceleration * STEP).max(0.0);
        distance += speed * STEP;
    }
    (distance, speed)
}

#[test]
fn stage24_braking_distance_depends_on_surface_grip() {
    let (dry_distance, dry_remaining_speed) = braking_distance(0.95);
    let (wet_distance, wet_remaining_speed) = braking_distance(0.16);
    assert!(
        dry_remaining_speed < 0.1,
        "dry road failed to stop: {dry_remaining_speed}"
    );
    assert!(
        wet_remaining_speed < 0.1,
        "wet road failed to stop: {wet_remaining_speed}"
    );
    assert!(
        dry_distance < 25.0,
        "unreasonably long dry stopping distance {dry_distance}"
    );
    assert!(
        wet_distance > dry_distance + 2.0,
        "grip did not affect braking: dry={dry_distance} wet={wet_distance}"
    );
}

#[test]
fn stage24_combined_grip_never_exceeds_friction_circle() {
    let controller = VehicleController::default();
    let mut host = MockHost::new();
    host.body.linear_velocity = Vec3::new(2.0, 0.0, -6.0);
    host.surface_frictions = [0.16; WHEEL_COUNT];
    let result = controller
        .fixed_pre_step(
            &mut host,
            1,
            VehicleInput {
                throttle: 1.0,
                steer: 0.8,
                ..Default::default()
            },
            STEP,
        )
        .unwrap();
    for wheel in &result.wheels {
        let combined = wheel.tire_fx.hypot(wheel.tire_fy);
        assert!(combined <= wheel.friction_limit + 1e-3);
        assert!(wheel.friction_limit > 0.0);
        assert!(wheel.tire_fx.is_finite() && wheel.tire_fy.is_finite());
    }
}

#[test]
fn stage24_airborne_wheel_has_no_traction_or_suspension_force() {
    let controller = VehicleController::default();
    let mut host = MockHost::new();
    host.surface_heights[1] = None;
    let result = controller
        .fixed_pre_step(
            &mut host,
            1,
            VehicleInput {
                throttle: 1.0,
                brake: 0.4,
                ..Default::default()
            },
            STEP,
        )
        .unwrap();
    assert_eq!(result.grounded_wheels, 3);
    assert!(!result.wheels[1].load_bearing);
    assert_eq!(result.wheels[1].applied_force, Vec3::ZERO);
    assert_eq!(result.wheels[1].normal_load, 0.0);
    assert_eq!(host.contact_forces.len(), 3);
    host.ground = false;
    let fully_airborne = controller
        .fixed_pre_step(
            &mut host,
            1,
            VehicleInput {
                throttle: 1.0,
                ..Default::default()
            },
            STEP,
        )
        .unwrap();
    assert_eq!(fully_airborne.applied_wheels, 0);
    assert!(!fully_airborne.aerodynamic_applied);
}

#[test]
fn stage24_landing_stability_after_freefall() {
    let controller = VehicleController::default();
    let mut host = MockHost::new();
    let mut dynamics = VehicleWheelDynamics::default();
    let mut height = 1.9_f32;
    let mut vertical_speed = 0.0_f32;
    let mut airborne = false;
    let mut landed = false;
    let mut settled_min = f32::INFINITY;
    let mut settled_max = f32::NEG_INFINITY;
    for tick in 0..960 {
        host.body.position.y = height;
        host.body.linear_velocity = Vec3::Y * vertical_speed;
        let result = step(
            &mut host,
            controller,
            &mut dynamics,
            VehicleInput::default(),
        );
        airborne |= result.grounded_wheels == 0;
        landed |= result.grounded_wheels == 4;
        vertical_speed += (contact_force(&host).y / host.body.mass - 9.81) * STEP;
        height += vertical_speed * STEP;
        if tick > 840 {
            settled_min = settled_min.min(height);
            settled_max = settled_max.max(height);
        }
    }
    assert!(airborne && landed);
    assert!(vertical_speed.abs() < 0.1);
    assert!(settled_max - settled_min < 0.05);
    assert!((height - equilibrium_height(&controller, host.body.mass)).abs() < 0.08);
}

#[test]
fn stage24_moving_ground_subtracts_contact_velocity() {
    let controller = VehicleController::default();
    let mut host = MockHost::new();
    host.platform_velocity = Vec3::NEG_Z * 4.0;
    host.body.linear_velocity = Vec3::NEG_Z * 4.0;
    let on_platform = controller
        .fixed_pre_step(&mut host, 1, VehicleInput::default(), STEP)
        .unwrap();
    assert!(on_platform
        .wheels
        .iter()
        .all(|w| w.relative_velocity.length() < 1e-4));
    assert!(on_platform
        .wheels
        .iter()
        .all(|w| w.longitudinal_speed.abs() < 1e-4));
    host.platform_velocity = Vec3::ZERO;
    let stationary_surface = controller
        .fixed_pre_step(&mut host, 1, VehicleInput::default(), STEP)
        .unwrap();
    assert!(stationary_surface
        .wheels
        .iter()
        .all(|w| (w.longitudinal_speed - 4.0).abs() < 1e-4));
}

#[test]
fn stage24_open_vs_limited_slip_differential_with_lifted_wheel() {
    let mut controller = VehicleController::default();
    controller.drivetrain.drive_layout = DriveLayout::Rwd;
    let mut host = MockHost::new();
    host.surface_heights[2] = None;
    let input = VehicleInput {
        throttle: 1.0,
        ..Default::default()
    };
    let open = controller
        .fixed_pre_step(&mut host, 1, input, STEP)
        .unwrap();
    controller.drivetrain.differential = DifferentialMode::LimitedSlip;
    let locked = controller
        .fixed_pre_step(&mut host, 1, input, STEP)
        .unwrap();
    assert_eq!(open.wheels[2].drive_torque, open.wheels[3].drive_torque);
    assert!(locked.wheels[3].drive_torque > open.wheels[3].drive_torque);
    assert!(locked.wheels[3].drive_torque > locked.wheels[2].drive_torque);
    assert_eq!(locked.wheels[2].applied_force, Vec3::ZERO);
}

fn fixed_step_trajectory(render_hz: usize) -> Vec<[u32; 6]> {
    let controller = VehicleController::default();
    let mut host = MockHost::new();
    host.body.position.y = equilibrium_height(&controller, host.body.mass);
    let mut dynamics = VehicleWheelDynamics::default();
    let fixed = 1.0_f64 / 60.0;
    let render_dt = 1.0_f64 / render_hz as f64;
    let mut accumulator = 0.0_f64;
    let mut trajectory = Vec::new();
    for _ in 0..render_hz * 3 {
        accumulator += render_dt;
        while accumulator + 1e-10 >= fixed {
            accumulator -= fixed;
            host.contact_forces.clear();
            let result = controller
                .fixed_pre_step_with_dynamics(
                    &mut host,
                    1,
                    VehicleInput {
                        throttle: 0.7,
                        steer: 0.0,
                        ..Default::default()
                    },
                    fixed as f32,
                    &mut dynamics,
                )
                .unwrap();
            let acceleration = contact_force(&host) / host.body.mass;
            host.body.linear_velocity.z += acceleration.z * fixed as f32;
            host.body.position.z += host.body.linear_velocity.z * fixed as f32;
            trajectory.push([
                host.body.position.z.to_bits(),
                host.body.linear_velocity.z.to_bits(),
                result.engine_rpm.to_bits(),
                result.wheels[0].angular_speed.to_bits(),
                result.wheels[1].slip_ratio.to_bits(),
                result.total_force.z.to_bits(),
            ]);
        }
    }
    trajectory
}

#[test]
fn stage24_fixed_step_reproducible_across_runs_and_render_fps() {
    let baseline = fixed_step_trajectory(60);
    assert_eq!(baseline.len(), 180);
    assert_eq!(
        baseline,
        fixed_step_trajectory(60),
        "two runs must match bit-for-bit"
    );
    for fps in [30, 120, 144] {
        assert_eq!(
            baseline,
            fixed_step_trajectory(fps),
            "render {fps} Hz changed fixed-step trajectory"
        );
    }
    assert_ne!(baseline[0], baseline[baseline.len() - 1]);
}
