//! Immutable per-chassis vehicle instrumentation from the physical fixed step.
//! UI reads a copy without calling physics or mutating the Behavior graph.
use crate::vehicle::{VehicleController, VehicleInput, VehicleStepResult, WHEEL_COUNT};
use glam::Vec3;

#[derive(Clone, Copy, Debug, Default)]
pub struct VehicleWheelTelemetry {
    pub anchor_world: Vec3,
    pub contact_point: Vec3,
    pub contact_normal: Vec3,
    /// Exact suspension direction in world space, including chassis roll/pitch.
    pub ray_direction: Vec3,
    pub contact_forward: Vec3,
    pub contact_right: Vec3,
    pub ray_length: f32,
    pub wheel_rpm: f32,
    pub suspension_travel: f32,
    pub suspension_length: f32,
    pub normal_load: f32,
    pub longitudinal_slip: f32,
    pub lateral_slip_rad: f32,
    pub fx: f32,
    pub fy: f32,
    pub friction_limit: f32,
    pub lateral_friction_limit: f32,
    pub abs_pressure: f32,
    pub tcs_cut: f32,
    pub grounded: bool,
    pub load_bearing: bool,
    pub brake_torque: f32,
    pub steer_angle_rad: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct VehicleTelemetry {
    pub chassis: u64,
    pub speed_mps: f32,
    pub forward_speed_mps: f32,
    pub rpm: f32,
    /// Tire curve peak parameters, so diagnosis uses this vehicle's compound.
    pub peak_longitudinal_slip: f32,
    pub peak_lateral_slip_rad: f32,
    pub gear: i32,
    pub requested_gear: i32,
    pub automatic: bool,
    pub awd_available: bool,
    pub diff_lock_available: bool,
    pub parking_brake_available: bool,
    pub gear_selector_available: bool,
    pub drive_layout: crate::vehicle::DriveLayout,
    pub differential: crate::vehicle::DifferentialMode,
    pub parking_brake: bool,
    pub throttle: f32,
    pub brake: f32,
    pub steer: f32,
    pub handbrake: f32,
    pub esc_brake_total: f32,
    pub grounded_wheels: u8,
    pub wheels: [VehicleWheelTelemetry; WHEEL_COUNT],
}

impl VehicleTelemetry {
    pub fn from_step(
        chassis: u64,
        step: &VehicleStepResult,
        config: &VehicleController,
        input: VehicleInput,
        handbrake: f32,
    ) -> Self {
        Self {
            chassis,
            speed_mps: step.state.speed,
            forward_speed_mps: step.state.forward_speed,
            rpm: step.engine_rpm,
            peak_longitudinal_slip: config.tire_model.peak_slip_ratio,
            peak_lateral_slip_rad: config.tire_model.peak_slip_angle,
            gear: step.gear.display_index(),
            requested_gear: step.gear.display_index(),
            automatic: true,
            awd_available: crate::vehicle::DrivetrainControls::awd_available(config),
            diff_lock_available: crate::vehicle::DrivetrainControls::diff_lock_available(config),
            parking_brake_available: crate::vehicle::DrivetrainControls::parking_brake_available(
                config,
            ),
            gear_selector_available: crate::vehicle::DrivetrainControls::gear_selector_available(
                config,
            ),
            drive_layout: config.drivetrain.drive_layout,
            differential: config.drivetrain.differential,
            parking_brake: false,
            throttle: step.throttle_applied,
            brake: input.brake,
            steer: step.steer_input,
            handbrake,
            esc_brake_total: step.esc_brake_total,
            grounded_wheels: step.grounded_wheels,
            wheels: std::array::from_fn(|i| {
                let w = step.wheels[i];
                let cfg = config.wheels[i];
                VehicleWheelTelemetry {
                    anchor_world: w.anchor_world,
                    contact_point: w.contact.map_or(Vec3::ZERO, |c| c.point),
                    contact_normal: w.contact.map_or(Vec3::Y, |c| c.normal),
                    ray_direction: -step.state.body.up,
                    contact_forward: w.contact_forward,
                    contact_right: w.contact_right,
                    ray_length: cfg.radius + cfg.suspension_rest_length + cfg.max_droop,
                    wheel_rpm: w.angular_speed * 60.0 / std::f32::consts::TAU,
                    suspension_travel: w.compression,
                    suspension_length: w.suspension_length,
                    normal_load: w.normal_load,
                    longitudinal_slip: w.slip_ratio,
                    lateral_slip_rad: w.slip_angle,
                    fx: w.tire_fx,
                    fy: w.tire_fy,
                    friction_limit: w.friction_limit,
                    lateral_friction_limit: w.lateral_friction_limit,
                    abs_pressure: w.abs_pressure,
                    tcs_cut: w.tcs_cut,
                    grounded: w.grounded,
                    load_bearing: w.load_bearing,
                    brake_torque: w.brake_torque,
                    steer_angle_rad: w.steer_angle,
                }
            }),
        }
    }

    /// Saturation of the combined-slip friction ellipse.
    /// 1 means available grip is fully used; >0.9 warrants inspection.
    pub fn grip_usage(w: &VehicleWheelTelemetry) -> f32 {
        if !w.load_bearing {
            return 0.0;
        }
        let x = if w.friction_limit > 0.0 {
            w.fx / w.friction_limit
        } else if w.fx == 0.0 {
            0.0
        } else {
            return 1.0;
        };
        let y = if w.lateral_friction_limit > 0.0 {
            w.fy / w.lateral_friction_limit
        } else if w.fy == 0.0 {
            0.0
        } else {
            return 1.0;
        };
        (x * x + y * y).sqrt().clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_step_report_preserves_wheel_forces_and_independent_input() {
        use crate::host::BgPhysicsBodyState;
        use crate::vehicle::{TransmissionGear, VehicleState, WheelState};
        let controller = VehicleController::default();
        let mut wheels = [WheelState::default(); 4];
        wheels[0].grounded = true;
        wheels[0].load_bearing = true;
        wheels[0].normal_load = 140.0;
        wheels[0].tire_fx = 65.0;
        wheels[0].tire_fy = -32.0;
        wheels[0].friction_limit = 160.0;
        wheels[0].lateral_friction_limit = 150.0;
        wheels[0].slip_ratio = 0.17;
        wheels[0].slip_angle = -0.10;
        wheels[0].abs_pressure = 0.70;
        wheels[0].tcs_cut = 0.25;
        wheels[0].angular_speed = std::f32::consts::TAU * 10.0;
        let result = VehicleStepResult {
            state: VehicleState {
                body: BgPhysicsBodyState {
                    mass: 25.0,
                    forward: Vec3::NEG_Z,
                    right: Vec3::X,
                    up: Vec3::Y,
                    ..Default::default()
                },
                speed: 12.0,
                forward_speed: 11.0,
                lateral_speed: 1.0,
                yaw_rate: 0.0,
            },
            wheels,
            grounded_wheels: 1,
            applied_wheels: 1,
            total_force: Vec3::ZERO,
            steer_input: 0.3,
            gear: TransmissionGear::Forward2,
            gear_ratio: 2.2,
            engine_rpm: 3300.0,
            engine_torque: 20.0,
            throttle_applied: 0.8,
            esc_brake_total: 0.0,
            aerodynamic_drag: Vec3::ZERO,
            aerodynamic_downforce: Vec3::ZERO,
            aerodynamic_applied: false,
        };
        let report = VehicleTelemetry::from_step(
            42,
            &result,
            &controller,
            VehicleInput {
                throttle: 0.8,
                brake: 0.2,
                steer: 0.3,
            },
            0.1,
        );
        assert_eq!(report.chassis, 42);
        assert_eq!(report.gear, 2);
        assert_eq!(report.rpm, 3300.0);
        assert_eq!(report.brake, 0.2);
        assert_eq!(report.grounded_wheels, 1);
        assert!((report.wheels[0].wheel_rpm - 600.0).abs() < 0.001);
        assert_eq!(report.wheels[0].fx, 65.0);
        assert_eq!(report.wheels[0].fy, -32.0);
        assert_eq!(report.wheels[0].normal_load, 140.0);
        assert_eq!(report.wheels[0].longitudinal_slip, 0.17);
        assert_eq!(report.wheels[0].abs_pressure, 0.70);
        assert_eq!(report.wheels[0].tcs_cut, 0.25);
        assert_eq!(report.wheels[0].ray_direction, Vec3::NEG_Y);
    }

    #[test]
    fn grip_usage_detects_saturated_ellipse_and_airborne_wheels() {
        let mut w = VehicleWheelTelemetry {
            load_bearing: true,
            fx: 30.0,
            fy: 40.0,
            friction_limit: 50.0,
            lateral_friction_limit: 50.0,
            ..Default::default()
        };
        assert!((VehicleTelemetry::grip_usage(&w) - 1.0).abs() < 1e-6);
        w.load_bearing = false;
        assert_eq!(VehicleTelemetry::grip_usage(&w), 0.0);
    }
}
