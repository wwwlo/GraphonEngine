//! Four-contact-patch vehicle dynamics used by Behavior.
//!
//! The controller is deliberately host-agnostic: Behavior remains the top-level
//! scheduler, while this module only consumes the physics bridge exposed by
//! `BgHost`. It never applies a force or torque at the chassis centre. Every
//! force that can control the vehicle is emitted through a wheel contact patch.

use crate::host::{
    BgHost, BgPhysicsBodyState, BgPhysicsRayHit, BgPhysicsRayQuery, BgPhysicsSurface,
};
use glam::{Quat, Vec3};

pub const WHEEL_COUNT: usize = 4;

#[derive(Clone, Copy, Debug, Default)]
pub struct VehicleInput {
    pub throttle: f32,
    pub brake: f32,
    pub steer: f32,
}

impl VehicleInput {
    pub fn sanitized(self) -> Self {
        Self {
            throttle: finite_or_zero(self.throttle).clamp(-1.0, 1.0),
            brake: finite_or_zero(self.brake).clamp(0.0, 1.0),
            steer: finite_or_zero(self.steer).clamp(-1.0, 1.0),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct VehicleState {
    pub body: BgPhysicsBodyState,
    pub speed: f32,
    pub forward_speed: f32,
    pub lateral_speed: f32,
    pub yaw_rate: f32,
}

impl VehicleState {
    fn from_body(body: BgPhysicsBodyState) -> Option<Self> {
        if body.mass <= 0.0
            || !body.mass.is_finite()
            || !body.position.is_finite()
            || !body.linear_velocity.is_finite()
            || !body.angular_velocity.is_finite()
        {
            return None;
        }
        let forward = safe_dir(body.forward, Vec3::NEG_Z);
        let right = safe_dir(body.right, Vec3::X);
        let up = safe_dir(body.up, Vec3::Y);
        Some(Self {
            speed: body.linear_velocity.length(),
            forward_speed: body.linear_velocity.dot(forward),
            lateral_speed: body.linear_velocity.dot(right),
            yaw_rate: body.angular_velocity.dot(up),
            body: BgPhysicsBodyState {
                forward,
                right,
                up,
                ..body
            },
        })
    }
}

/// Independent physical wheel parameters in unscaled chassis-local metres.
/// Local -Z is forward, +X is right, +Y is the suspension up axis.
#[derive(Clone, Copy, Debug)]
pub struct WheelConfig {
    pub local_position: Vec3,
    pub radius: f32,
    pub suspension_rest_length: f32,
    pub max_compression: f32,
    pub max_droop: f32,
    pub spring_rate: f32,
    pub damper_rate: f32,
    pub steer: bool,
    pub driven: bool,
    pub brake: bool,
}

impl WheelConfig {
    fn valid(self) -> bool {
        self.local_position.is_finite()
            && self.radius.is_finite()
            && self.radius > 0.0
            && self.suspension_rest_length.is_finite()
            && self.suspension_rest_length >= 0.0
            && self.max_compression.is_finite()
            && self.max_compression >= 0.0
            && self.max_droop.is_finite()
            && self.max_droop >= 0.0
            && self.spring_rate.is_finite()
            && self.spring_rate >= 0.0
            && self.damper_rate.is_finite()
            && self.damper_rate >= 0.0
    }

    /// The ray reaches the wheel's fully extended position plus its radius.
    fn ray_length(self) -> f32 {
        self.radius + self.suspension_rest_length + self.max_droop
    }
}

impl Default for WheelConfig {
    fn default() -> Self {
        // At a 25 kg chassis, 4 * (1200 N/m) supports gravity with roughly
        // 5.1 cm of compression; 140 N*s/m is near critical corner damping.
        Self {
            local_position: Vec3::ZERO,
            radius: 0.30,
            suspension_rest_length: 1.0,
            max_compression: 0.40,
            max_droop: 0.40,
            spring_rate: 1200.0,
            damper_rate: 140.0,
            steer: false,
            driven: true,
            brake: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct WheelState {
    pub index: usize,
    pub front: bool,
    pub anchor_world: Vec3,
    /// A valid geometric ray contact; can be Some when the spring is unloaded.
    pub contact: Option<BgPhysicsRayHit>,
    /// Geometric ground contact from the wheel's raycast.
    pub grounded: bool,
    /// Non-zero spring/damper reaction; the only state eligible for tire forces.
    pub load_bearing: bool,
    pub suspension_length: f32,
    pub compression: f32,
    /// Positive when the mounting point moves away from the contact surface.
    /// Negative when the suspension compresses.
    pub suspension_velocity: f32,
    pub spring_force: f32,
    pub damper_force: f32,
    pub normal_load: f32,
    /// Rigidbody velocity at this wheel's actual contact point (includes omega x r).
    pub chassis_contact_velocity: Vec3,
    /// Ground/platform velocity at the same world point.
    pub surface_velocity: Vec3,
    /// Orthonormal wheel axes projected to the measured contact plane.
    pub contact_forward: Vec3,
    pub contact_right: Vec3,
    /// Chassis contact velocity minus surface velocity.
    pub relative_velocity: Vec3,
    /// Slip-frame velocity along the steered, ground-projected wheel axis.
    pub longitudinal_speed: f32,
    pub lateral_speed: f32,
    /// (wheel_angular_speed * radius - longitudinal_speed) / reference speed.
    pub slip_ratio: f32,
    /// Signed lateral slip angle in radians.
    pub slip_angle: f32,
    /// Signed rotational velocity in rad/s, persisted per Behavior instance.
    pub angular_speed: f32,
    /// Alias for angular_speed for physics/animation integrations.
    pub angular_velocity: f32,
    /// Wheel rotation around its axle in radians, wrapped to [0, TAU).
    pub rotation_angle: f32,
    /// Actual braking torque opposing wheel rotation (N*m).
    pub brake_torque: f32,
    /// Contact reaction torque after host force acceptance (N*m).
    pub tire_reaction_torque: f32,
    /// Independent braking channels (N*m); ABS acts only on service/ESC.
    pub service_brake_torque: f32,
    pub handbrake_torque: f32,
    pub engine_brake_torque: f32,
    pub esc_brake_torque: f32,
    /// ABS pressure fraction and TCS torque reduction fraction, [0, 1].
    pub abs_pressure: f32,
    pub tcs_cut: f32,
    /// Tire forces in ground-tangent local axes after the friction ellipse.
    pub tire_fx: f32,
    pub tire_fy: f32,
    pub friction_limit: f32,
    pub lateral_friction_limit: f32,
    pub steer_angle: f32,
    /// Signed contribution of anti-roll coupling to this wheel load (N).
    pub anti_roll_force: f32,
    /// Engine torque transmitted to this wheel after ratios and clutch.
    pub drive_torque: f32,
    pub applied_force: Vec3,
}

/// Shared suspension safety limiter; travel and spring/damper rates are per wheel.
#[derive(Clone, Copy, Debug)]
pub struct Suspension {
    /// Maximum supported wheel load as a factor of the static corner weight.
    pub max_load_factor: f32,
    /// Anti-roll stiffness in N/m of left-minus-right suspension compression.
    pub front_anti_roll_rate: f32,
    pub rear_anti_roll_rate: f32,
}

impl Default for Suspension {
    fn default() -> Self {
        Self {
            max_load_factor: 4.0,
            front_anti_roll_rate: 450.0,
            rear_anti_roll_rate: 380.0,
        }
    }
}

impl Suspension {
    fn anti_roll_delta(
        self,
        pair: [usize; 2],
        wheels: &[WheelState; WHEEL_COUNT],
        stiffness: f32,
    ) -> [f32; 2] {
        let [left, right] = pair;
        if !wheels[left].load_bearing || !wheels[right].load_bearing {
            // An unloaded wheel cannot pull the ground. No anti-roll force
            // may be created across a broken axle contact pair.
            return [0.0, 0.0];
        }
        let delta = (wheels[left].compression - wheels[right].compression) * stiffness.max(0.0);
        // More-compressed spring gains upward reaction (anti-roll resists
        // leaning into that side); the opposite loses the same amount.
        // Never allow either corner to pull the road surface.
        let correction = delta.clamp(-wheels[left].normal_load, wheels[right].normal_load);
        [correction, -correction]
    }

    fn sample_length(self, config: WheelConfig, hit_distance: f32) -> (f32, f32) {
        let min_length = (config.suspension_rest_length - config.max_compression).max(0.0);
        let max_length = config.suspension_rest_length + config.max_droop;
        let length = (hit_distance - config.radius).clamp(min_length, max_length);
        let compression = (config.suspension_rest_length - length).max(0.0);
        (length, compression)
    }

    fn normal_load(
        self,
        config: WheelConfig,
        corner_mass: f32,
        compression: f32,
        suspension_velocity: f32,
    ) -> (f32, f32, f32) {
        if compression <= 0.0 || corner_mass <= 0.0 || !suspension_velocity.is_finite() {
            return (0.0, 0.0, 0.0);
        }
        // x = rest_length - current_length, so dx/dt = -velocity_along_up.
        // F_spring = k*x, F_damper = c*dx/dt (signed).
        let max_force = corner_mass * 9.81 * self.max_load_factor.max(1.0).min(100.0);
        // Clamp the terms before summation too: extreme authored rates and
        // landing velocity cannot overflow into NaN/Inf or launch the car.
        let spring = (config.spring_rate * compression).clamp(0.0, max_force);
        let damper = (-config.damper_rate * suspension_velocity).clamp(-max_force, max_force);
        let force = (spring + damper).clamp(0.0, max_force);
        (spring, damper, force)
    }
}

/// Stable piecewise/brush-like tire curve, with combined-slip friction ellipse.
#[derive(Clone, Copy, Debug)]
pub struct TireModel {
    /// Tire compound multiplier on top of the hit's physics-material friction.
    pub friction: f32,
    /// Slip ratio at peak longitudinal grip (typically 10-18%).
    pub peak_slip_ratio: f32,
    /// Lateral slip angle at peak grip, in radians (typically 6-10 degrees).
    pub peak_slip_angle: f32,
    /// Remaining grip once the tire is sliding (0..1, smaller = stronger skid).
    pub sliding_grip: f32,
    /// Rolling resistance coefficient Crr (typically 0.008–0.025 on roads).
    /// The force is Crr * normal_load, opposing the direction of rolling.
    pub rolling_resistance: f32,
    /// Wheel rotational inertia as a fraction of corner_mass * radius^2.
    pub wheel_inertia_factor: f32,
    /// Regularization of slip at low ground speeds, m/s.
    pub reference_speed: f32,
    /// Upper bound for simulated wheel angular speed, rad/s.
    pub max_angular_speed: f32,
}

impl Default for TireModel {
    fn default() -> Self {
        Self {
            friction: 1.15,
            peak_slip_ratio: 0.12,
            peak_slip_angle: 0.12,
            sliding_grip: 0.72,
            rolling_resistance: 0.015,
            wheel_inertia_factor: 0.6,
            reference_speed: 0.5,
            max_angular_speed: 300.0,
        }
    }
}

impl TireModel {
    /// Peak grip with smooth rise (2t-t^2), followed by an asymptotic
    /// decay toward sliding grip. Unlike a linear damper this can skid.
    fn brush_response(self, slip: f32, peak: f32) -> f32 {
        if !slip.is_finite() {
            return 0.0;
        }
        let t = (slip.abs() / peak.max(0.001)).min(1.0e6);
        let magnitude = if t <= 1.0 {
            t * (2.0 - t)
        } else {
            let slide = self.sliding_grip.clamp(0.0, 1.0);
            let beyond = t - 1.0;
            slide + (1.0 - slide) / (1.0 + beyond * beyond)
        };
        slip.signum() * magnitude
    }

    fn slip_ratio(self, angular_speed: f32, radius: f32, longitudinal_speed: f32) -> f32 {
        let rolling_speed = angular_speed * radius;
        let reference = self
            .reference_speed
            .max(0.05)
            .max(rolling_speed.abs())
            .max(longitudinal_speed.abs());
        ((rolling_speed - longitudinal_speed) / reference).clamp(-10.0, 10.0)
    }

    fn slip_angle(self, longitudinal_speed: f32, lateral_speed: f32) -> f32 {
        lateral_speed.atan2(longitudinal_speed.abs().max(self.reference_speed.max(0.05)))
    }

    fn friction_limit(self, normal_load: f32, surface_friction: f32) -> f32 {
        // A zero-friction surface must not silently revert to dry pavement.
        // material==0 denotes the inline physics material; its coefficient
        // is still conveyed in hit.surface.friction.
        if !normal_load.is_finite() || !surface_friction.is_finite() {
            return 0.0;
        }
        let mu = self.friction.clamp(0.0, 4.0) * surface_friction.clamp(0.0, 4.0);
        (mu * normal_load.max(0.0)).max(0.0)
    }

    /// Legacy isotropic brush for hosts without directional grip.
    fn forces(self, slip_ratio: f32, slip_angle: f32, load_limit: f32) -> (f32, f32) {
        self.forces_anisotropic(slip_ratio, slip_angle, load_limit, load_limit)
    }

    /// Directional tire brush with combined-slip friction ellipse.
    fn forces_anisotropic(
        self,
        slip_ratio: f32,
        slip_angle: f32,
        longitudinal_limit: f32,
        lateral_limit: f32,
    ) -> (f32, f32) {
        let fx =
            longitudinal_limit.max(0.0) * self.brush_response(slip_ratio, self.peak_slip_ratio);
        let fy = -lateral_limit.max(0.0) * self.brush_response(slip_angle, self.peak_slip_angle);
        tire_friction_ellipse(fx, fy, longitudinal_limit, lateral_limit)
    }

    fn surface_limits(self, normal_load: f32, surface: BgPhysicsSurface) -> (f32, f32) {
        (
            self.friction_limit(
                normal_load,
                surface
                    .vehicle_grip_longitudinal
                    .unwrap_or(surface.friction),
            ),
            self.friction_limit(
                normal_load,
                surface.vehicle_grip_lateral.unwrap_or(surface.friction),
            ),
        )
    }

    fn rolling_force(self, longitudinal_speed: f32, normal_load: f32) -> f32 {
        // Smooth sign around zero to avoid a fixed kinetic friction step
        // reversing a nearly stopped vehicle. Independent of tire radius.
        let regularized = longitudinal_speed.abs() + 0.25;
        -self.rolling_resistance.clamp(0.0, 0.2) * normal_load.max(0.0) * longitudinal_speed
            / regularized
    }

    fn inertia(self, corner_mass: f32, radius: f32) -> f32 {
        (corner_mass * radius * radius * self.wheel_inertia_factor.max(0.05)).max(0.01)
    }
}

/// Elliptical combined-slip constraint with independent directional limits.
/// Zero grip on either axis strictly prohibits force on that axis.
fn tire_friction_ellipse(fx: f32, fy: f32, long_limit: f32, lat_limit: f32) -> (f32, f32) {
    let long_limit = if long_limit.is_finite() {
        long_limit.max(0.0)
    } else {
        0.0
    };
    let lat_limit = if lat_limit.is_finite() {
        lat_limit.max(0.0)
    } else {
        0.0
    };
    let fx = if long_limit > 0.0 && fx.is_finite() {
        fx
    } else {
        0.0
    };
    let fy = if lat_limit > 0.0 && fy.is_finite() {
        fy
    } else {
        0.0
    };
    let norm = (fx / long_limit.max(1e-10)).hypot(fy / lat_limit.max(1e-10));
    let scale = if norm > 1.0 { 1.0 / norm } else { 1.0 };
    (fx * scale, fy * scale)
}

/// Persistent per-wheel angular velocities, isolated per Behavior node/vehicle.
/// This is stored in BgRuntime.local rather than in a global World subsystem.
#[derive(Clone, Copy, Debug, Default)]
pub struct VehicleWheelDynamics {
    /// Source Rigidbody for this node's spin history. Changing target resets it.
    pub entity: u64,
    /// Independent wheel angular velocities (rad/s).
    pub angular_speeds: [f32; WHEEL_COUNT],
    /// Integrated wheel rotation angles (radians), independently per wheel.
    pub rotation_angles: [f32; WHEEL_COUNT],
    pub slip_ratios: [f32; WHEEL_COUNT],
    /// Local feedback state for ABS and TCS, never shared between vehicles.
    pub abs_pressures: [f32; WHEEL_COUNT],
    pub tcs_cuts: [f32; WHEEL_COUNT],
    pub initialized: [bool; WHEEL_COUNT],
    pub last_radii: [f32; WHEEL_COUNT],
    /// Filtered steering command, shared across wheel toe geometry.
    pub steer_input: f32,
    pub engine_rpm: f32,
    pub throttle_applied: f32,
    pub gear: TransmissionGear,
    pub selector: GearSelector,
    pub shift_remaining: f32,
    /// Stage 17: filtered physical controls, persistent across fixed steps.
    pub input_filtered: VehicleInput,
    pub handbrake_filtered: f32,
    /// Manual gearbox request, separate from engaged gear until safety checks pass.
    pub requested_gear: TransmissionGear,
    pub shift_up_held: bool,
    pub shift_down_held: bool,
    /// Configurations applied to the live Jolt rigidbody (reset on entity change).
    pub mass_distribution_configured: bool,
    pub last_center_of_mass: Vec3,
    pub last_inertia_scale: Vec3,
}

impl VehicleWheelDynamics {
    /// Persist the rotor state once per FixedPre step, including unloaded wheels.
    fn integrate_spin(&mut self, index: usize, omega: f32, dt: f32) -> f32 {
        self.angular_speeds[index] = omega;
        let next = self.rotation_angles[index] + omega * dt;
        self.rotation_angles[index] = if next.is_finite() {
            next.rem_euclid(std::f32::consts::TAU)
        } else {
            0.0
        };
        self.rotation_angles[index]
    }
}

/// Gear state actually engaged by the automatic gearbox.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TransmissionGear {
    Reverse,
    Neutral,
    #[default]
    Forward1,
    Forward2,
    Forward3,
    Forward4,
    Forward5,
}

impl TransmissionGear {
    pub fn display_index(self) -> i32 {
        match self {
            Self::Reverse => -1,
            Self::Neutral => 0,
            Self::Forward1 => 1,
            Self::Forward2 => 2,
            Self::Forward3 => 3,
            Self::Forward4 => 4,
            Self::Forward5 => 5,
        }
    }

    fn from_forward(index: usize) -> Self {
        match index {
            1 => Self::Forward1,
            2 => Self::Forward2,
            3 => Self::Forward3,
            4 => Self::Forward4,
            _ => Self::Forward5,
        }
    }
}

/// Gear request. Automatic infers R from negative gas only near a stop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GearSelector {
    #[default]
    Automatic,
    Drive,
    Neutral,
    Reverse,
    /// Gear is requested explicitly by the driver, without auto shift.
    Manual,
}

/// Which axles receive engine torque. WheelConfig::driven additionally gates
/// each individual wheel for custom vehicle rigs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DriveLayout {
    Fwd,
    Rwd,
    #[default]
    Awd,
}

/// An open axle transmits equal torque, limited by its weaker contact.
/// A clutch-type limited-slip axle may bias torque toward the grippier wheel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DifferentialMode {
    #[default]
    Open,
    LimitedSlip,
    /// Both driven rotors on an axle share angular velocity.
    Locked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrivetrainCommand {
    ToggleAwd,
    ToggleDiffLock,
    ToggleParkingBrake,
    Automatic,
    SelectGear(TransmissionGear),
}

/// Per-controller overrides; the authored asset is never mutated.
#[derive(Clone, Copy, Debug, Default)]
pub struct DrivetrainControls {
    awd_override: Option<bool>,
    lock_override: Option<bool>,
    pub parking_brake: bool,
}

impl DrivetrainControls {
    pub fn awd_available(config: &VehicleController) -> bool {
        config.drivetrain.drive_layout == DriveLayout::Awd
            && config.drivetrain.awd_front_split > 0.0
            && config.drivetrain.awd_front_split < 1.0
            && config.wheels[..2].iter().any(|w| w.valid() && w.driven)
            && config.wheels[2..].iter().any(|w| w.valid() && w.driven)
    }

    pub fn diff_lock_available(config: &VehicleController) -> bool {
        let driven = config.drivetrain.driven_mask(&config.wheels);
        (driven[0] && driven[1]) || (driven[2] && driven[3])
    }

    pub fn parking_brake_available(config: &VehicleController) -> bool {
        let axle = match config.brakes.handbrake_axle {
            HandbrakeAxle::Front => &config.wheels[..2],
            HandbrakeAxle::Rear => &config.wheels[2..],
        };
        config.brakes.handbrake_force.is_finite()
            && config.brakes.handbrake_force > 0.0
            && axle.iter().any(|wheel| wheel.valid())
    }

    pub fn gear_selector_available(config: &VehicleController) -> bool {
        config
            .drivetrain
            .driven_mask(&config.wheels)
            .into_iter()
            .any(|driven| driven)
            && config.drivetrain.peak_torque_nm > 0.0
            && config.drivetrain.final_drive > 0.0
    }

    pub fn effective(self, mut config: VehicleController) -> VehicleController {
        if Self::awd_available(&config) && self.awd_override == Some(false) {
            config.drivetrain.drive_layout = DriveLayout::Rwd;
        }
        match self.lock_override {
            Some(true) => config.drivetrain.differential = DifferentialMode::Locked,
            Some(false) if config.drivetrain.differential == DifferentialMode::Locked => {
                config.drivetrain.differential = DifferentialMode::Open;
            }
            _ => {}
        }
        config
    }

    pub fn apply(
        &mut self,
        command: DrivetrainCommand,
        config: &VehicleController,
        dynamics: &mut VehicleWheelDynamics,
    ) {
        match command {
            DrivetrainCommand::ToggleAwd if Self::awd_available(config) => {
                self.awd_override = Some(!self.awd_override.unwrap_or(true));
            }
            DrivetrainCommand::ToggleAwd => {}
            DrivetrainCommand::ToggleDiffLock
                if Self::diff_lock_available(&self.effective(*config)) =>
            {
                let locked =
                    self.effective(*config).drivetrain.differential == DifferentialMode::Locked;
                self.lock_override = Some(!locked);
            }
            DrivetrainCommand::ToggleParkingBrake if Self::parking_brake_available(config) => {
                self.parking_brake = !self.parking_brake;
            }
            DrivetrainCommand::Automatic if Self::gear_selector_available(config) => {
                dynamics.selector = GearSelector::Automatic;
            }
            DrivetrainCommand::SelectGear(gear) if Self::gear_selector_available(config) => {
                dynamics.selector = GearSelector::Manual;
                dynamics.requested_gear = gear;
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Drivetrain {
    pub drive_layout: DriveLayout,
    pub differential: DifferentialMode,
    /// Fraction of AWD driveline torque allocated to the front axle.
    pub awd_front_split: f32,
    /// Maximum torque bias toward the grippier side of a limited-slip axle.
    pub lsd_torque_bias_ratio: f32,
    /// Additional clutch torque transfer when one side has negligible grip.
    pub lsd_preload_nm: f32,
    /// Closed-throttle engine friction, expressed at the crankshaft (N*m).
    pub engine_braking_nm: f32,
    /// Engine torque at the peak of its three-segment torque curve (N*m).
    pub peak_torque_nm: f32,
    pub idle_rpm: f32,
    pub peak_torque_rpm: f32,
    pub redline_rpm: f32,
    /// Five forward ratios, ordered from low to high vehicle speed.
    pub forward_ratios: [f32; 5],
    /// Positive absolute reverse gear ratio; sign is applied by the gearbox.
    pub reverse_ratio: f32,
    pub final_drive: f32,
    pub efficiency: f32,
    pub throttle_response: f32,
    /// Engine RPM moves toward clutch/wheel synchronization at this rate.
    pub clutch_response: f32,
    pub upshift_rpm: f32,
    pub downshift_rpm: f32,
    pub shift_duration: f32,
    /// Max vehicle speed for engaging the opposite direction (m/s).
    pub direction_change_speed: f32,
}

impl Default for Drivetrain {
    fn default() -> Self {
        Self {
            // AWD retains the historical four driven wheels on old scenes.
            drive_layout: DriveLayout::Awd,
            differential: DifferentialMode::Open,
            awd_front_split: 0.5,
            lsd_torque_bias_ratio: 3.0,
            lsd_preload_nm: 12.0,
            engine_braking_nm: 1.8,
            // Small 25 kg test chassis; torque, gearing and grip—not a force
            // constant—define the acceleration and terminal speed.
            peak_torque_nm: 22.0,
            idle_rpm: 850.0,
            peak_torque_rpm: 3500.0,
            redline_rpm: 6600.0,
            forward_ratios: [3.3, 2.2, 1.52, 1.12, 0.84],
            reverse_ratio: 3.15,
            final_drive: 3.7,
            efficiency: 0.86,
            throttle_response: 6.0,
            clutch_response: 14.0,
            upshift_rpm: 5300.0,
            downshift_rpm: 2000.0,
            shift_duration: 0.30,
            direction_change_speed: 0.75,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct EngineStep {
    wheel_torque: f32,
    engine_torque: f32,
    gear_ratio: f32,
    throttle: f32,
    brake_override: f32,
}

impl Drivetrain {
    fn driven_mask(self, configs: &[WheelConfig; WHEEL_COUNT]) -> [bool; WHEEL_COUNT] {
        std::array::from_fn(|i| {
            let on_axle = match self.drive_layout {
                DriveLayout::Fwd => i < 2,
                DriveLayout::Rwd => i >= 2,
                // A zero/one axle split must not couple engine RPM to wheels
                // receiving no torque at the opposite end of the chassis.
                DriveLayout::Awd if self.awd_front_split <= 0.0 => i >= 2,
                DriveLayout::Awd if self.awd_front_split >= 1.0 => i < 2,
                DriveLayout::Awd => true,
            };
            on_axle && configs[i].valid() && configs[i].driven
        })
    }

    /// Approximate the traction-limited torque transfer of a differential.
    /// The small free-spin allowance represents rotor inertia / internal drag:
    /// a fully unloaded open axle can still spin but cannot pull the vehicle
    /// with the torque available at its grounded counterpart.
    fn axle_torques(
        self,
        pair: [usize; 2],
        enabled: [bool; WHEEL_COUNT],
        configs: &[WheelConfig; WHEEL_COUNT],
        wheels: &[WheelState; WHEEL_COUNT],
        tire: TireModel,
        dynamics: &VehicleWheelDynamics,
        requested: f32,
        result: &mut [f32; WHEEL_COUNT],
    ) {
        let [left, right] = pair;
        if !enabled[left] && !enabled[right] {
            return;
        }
        // Single driven wheels have no axle differential.
        if !enabled[left] || !enabled[right] {
            let index = if enabled[left] { left } else { right };
            result[index] = requested;
            return;
        }
        let capacity = |i: usize| {
            let wheel = wheels[i];
            let friction = wheel.contact.map_or(0.0, |hit| {
                hit.surface
                    .vehicle_grip_longitudinal
                    .unwrap_or(hit.surface.friction)
            });
            tire.friction_limit(wheel.normal_load, friction) * configs[i].radius
        };
        if self.differential == DifferentialMode::Locked {
            // A spool has no weak-wheel or LSD torque cap. Actual contact
            // traction is limited by the tires and shared rotor constraint.
            result[left] = requested * 0.5;
            result[right] = requested * 0.5;
            return;
        }
        let mut caps = [capacity(left), capacity(right)];
        if self.differential == DifferentialMode::LimitedSlip {
            // A persistently over-spinning wheel should not be preferred merely
            // because its material reports the same static coefficient.
            for (slot, (i, j)) in [(left, right), (right, left)].into_iter().enumerate() {
                let excess_slip =
                    (dynamics.slip_ratios[i].abs() - dynamics.slip_ratios[j].abs()).max(0.0);
                let excess_speed =
                    (dynamics.angular_speeds[i].abs() - dynamics.angular_speeds[j].abs()).max(0.0)
                        * configs[i].radius
                        / 5.0;
                let penalty = 1.0 + 2.0 * excess_slip.min(5.0) + excess_speed.min(5.0);
                caps[slot] /= penalty;
            }
        }
        let free_spin_nm = 3.0;
        let magnitude = requested.abs();
        let sign = requested.signum();
        if self.differential == DifferentialMode::Open {
            // Equal side-gear torque: grip of the weakest wheel limits both.
            let equal = (magnitude * 0.5).min(caps[0].min(caps[1]) + free_spin_nm);
            result[left] = sign * equal;
            result[right] = sign * equal;
        } else {
            let (low, high) = if caps[0] <= caps[1] {
                (0usize, 1usize)
            } else {
                (1usize, 0usize)
            };
            let low_torque = (magnitude * 0.5).min(caps[low] + free_spin_nm);
            let bias = self.lsd_torque_bias_ratio.clamp(1.0, 20.0);
            let preload = self.lsd_preload_nm.max(0.0);
            let high_torque = (magnitude - low_torque)
                .min(caps[high] + free_spin_nm)
                .min((caps[low] + free_spin_nm) * bias + preload);
            result[pair[low]] = sign * low_torque;
            result[pair[high]] = sign * high_torque;
        }
    }

    fn distribute_torque(
        self,
        configs: &[WheelConfig; WHEEL_COUNT],
        wheels: &[WheelState; WHEEL_COUNT],
        tire: TireModel,
        dynamics: &VehicleWheelDynamics,
        engine_wheel_torque: f32,
    ) -> [f32; WHEEL_COUNT] {
        let enabled = self.driven_mask(configs);
        let count = enabled.iter().filter(|&&drive| drive).count();
        let total = engine_wheel_torque * count as f32;
        let front = enabled[0] || enabled[1];
        let rear = enabled[2] || enabled[3];
        let front_share = if !rear {
            1.0
        } else if !front {
            0.0
        } else {
            self.awd_front_split.clamp(0.0, 1.0)
        };
        let mut torques = [0.0; WHEEL_COUNT];
        self.axle_torques(
            [0, 1],
            enabled,
            configs,
            wheels,
            tire,
            dynamics,
            total * front_share,
            &mut torques,
        );
        self.axle_torques(
            [2, 3],
            enabled,
            configs,
            wheels,
            tire,
            dynamics,
            total * (1.0 - front_share),
            &mut torques,
        );
        torques
    }

    fn ratio(self, gear: TransmissionGear) -> f32 {
        let gear_ratio = match gear {
            TransmissionGear::Reverse => -self.reverse_ratio,
            TransmissionGear::Neutral => 0.0,
            TransmissionGear::Forward1 => self.forward_ratios[0],
            TransmissionGear::Forward2 => self.forward_ratios[1],
            TransmissionGear::Forward3 => self.forward_ratios[2],
            TransmissionGear::Forward4 => self.forward_ratios[3],
            TransmissionGear::Forward5 => self.forward_ratios[4],
        };
        gear_ratio * self.final_drive.max(0.0)
    }

    /// Three-segment piecewise linear torque curve: usable idle torque,
    /// high midrange torque, then a soft falloff and a hard redline cut.
    fn torque_at_rpm(self, rpm: f32) -> f32 {
        if !rpm.is_finite() || rpm >= self.redline_rpm {
            return 0.0;
        }
        let idle = self.idle_rpm.max(100.0);
        let peak = self
            .peak_torque_rpm
            .clamp(idle + 1.0, self.redline_rpm - 1.0);
        let normalized = if rpm <= peak {
            let t = ((rpm - idle) / (peak - idle)).clamp(0.0, 1.0);
            0.68 + 0.32 * t
        } else {
            let t = ((rpm - peak) / (self.redline_rpm - peak)).clamp(0.0, 1.0);
            1.0 - 0.75 * t
        };
        normalized * self.peak_torque_nm.max(0.0)
    }

    fn step(
        self,
        wheel_configs: &[WheelConfig; WHEEL_COUNT],
        dynamics: &mut VehicleWheelDynamics,
        input: VehicleInput,
        forward_speed: f32,
        dt: f32,
    ) -> EngineStep {
        let stop_speed = self.direction_change_speed.max(0.05);
        let desired = match dynamics.selector {
            GearSelector::Neutral => TransmissionGear::Neutral,
            GearSelector::Drive => TransmissionGear::Forward1,
            GearSelector::Reverse => TransmissionGear::Reverse,
            GearSelector::Manual => dynamics.requested_gear,
            GearSelector::Automatic if input.throttle < -0.01 => TransmissionGear::Reverse,
            GearSelector::Automatic => TransmissionGear::Forward1,
        };
        let direction_change = matches!(
            (dynamics.gear, desired),
            (TransmissionGear::Reverse, TransmissionGear::Forward1)
                | (TransmissionGear::Forward1, TransmissionGear::Reverse)
                | (TransmissionGear::Forward2, TransmissionGear::Reverse)
                | (TransmissionGear::Forward3, TransmissionGear::Reverse)
                | (TransmissionGear::Forward4, TransmissionGear::Reverse)
                | (TransmissionGear::Forward5, TransmissionGear::Reverse)
        );
        let can_change_direction = forward_speed.abs() <= stop_speed;
        let moving_opposite = match desired {
            TransmissionGear::Reverse => forward_speed > stop_speed,
            TransmissionGear::Forward1
            | TransmissionGear::Forward2
            | TransmissionGear::Forward3
            | TransmissionGear::Forward4
            | TransmissionGear::Forward5 => forward_speed < -stop_speed,
            TransmissionGear::Neutral => false,
            _ => false,
        };
        let direction_blocked = (direction_change && !can_change_direction) || moving_opposite;
        let mut brake_override = 0.0;
        if direction_blocked {
            // Do not instantaneously slam the drivetrain into R at speed:
            // negative throttle requests braking until a near-stop.
            brake_override = input.throttle.abs().max(input.brake);
        } else {
            match desired {
                gear if dynamics.selector == GearSelector::Manual
                    && dynamics.gear != gear
                    && dynamics.shift_remaining <= 0.0 =>
                {
                    dynamics.gear = gear;
                    dynamics.shift_remaining = self.shift_duration.max(dt);
                }
                TransmissionGear::Neutral | TransmissionGear::Reverse
                    if dynamics.gear != desired =>
                {
                    dynamics.gear = desired;
                    dynamics.shift_remaining = self.shift_duration.max(0.0);
                }
                TransmissionGear::Forward1
                    if matches!(
                        dynamics.gear,
                        TransmissionGear::Neutral | TransmissionGear::Reverse
                    ) =>
                {
                    dynamics.gear = TransmissionGear::Forward1;
                    dynamics.shift_remaining = self.shift_duration.max(0.0);
                }
                _ => {}
            }
        }

        let throttle_target = match dynamics.gear {
            TransmissionGear::Reverse
                if matches!(
                    dynamics.selector,
                    GearSelector::Reverse | GearSelector::Manual
                ) =>
            {
                input.throttle.abs()
            }
            TransmissionGear::Reverse => (-input.throttle).max(0.0),
            TransmissionGear::Neutral => input.throttle.abs(),
            _ => input.throttle.max(0.0),
        };
        // At the instant of reversing input against current gear, cut engine
        // torque until it is safe to change direction.
        let throttle_target = if direction_blocked {
            0.0
        } else {
            throttle_target
        };
        let blend = 1.0 - (-self.throttle_response.max(0.1) * dt).exp();
        dynamics.throttle_applied +=
            (throttle_target - dynamics.throttle_applied) * blend.clamp(0.0, 1.0);
        dynamics.shift_remaining = (dynamics.shift_remaining - dt).max(0.0);

        let driven = self.driven_mask(wheel_configs);
        let mut count = 0usize;
        let mut wheel_rpm_sum = 0.0;
        for (i, active) in driven.into_iter().enumerate() {
            if active {
                count += 1;
                wheel_rpm_sum += dynamics.angular_speeds[i].abs() * (60.0 / std::f32::consts::TAU);
            }
        }
        let mean_wheel_rpm = if count == 0 {
            0.0
        } else {
            wheel_rpm_sum / count as f32
        };

        // A low-speed clutch slips to keep idle RPM; otherwise engine RPM
        // is coupled to driven-wheel RPM through the engaged gear/final drive.
        let ratio = self.ratio(dynamics.gear);
        let free_rev =
            self.idle_rpm + dynamics.throttle_applied * (self.redline_rpm - self.idle_rpm) * 0.68;
        let rpm_target = if ratio == 0.0 || dynamics.shift_remaining > 0.0 {
            free_rev
        } else {
            (mean_wheel_rpm * ratio.abs()).max(self.idle_rpm + 300.0 * dynamics.throttle_applied)
        };
        if dynamics.engine_rpm <= 0.0 || !dynamics.engine_rpm.is_finite() {
            dynamics.engine_rpm = self.idle_rpm;
        }
        let response = if ratio == 0.0 {
            self.throttle_response
        } else {
            self.clutch_response
        };
        dynamics.engine_rpm +=
            (rpm_target - dynamics.engine_rpm) * (1.0 - (-response.max(0.1) * dt).exp());
        dynamics.engine_rpm = dynamics
            .engine_rpm
            .clamp(self.idle_rpm, self.redline_rpm + 300.0);

        // Separate thresholds and the shift timer give true RPM hysteresis,
        // preventing a gear from flipping on successive FixedPre ticks.
        if dynamics.shift_remaining <= 0.0
            && dynamics.selector != GearSelector::Manual
            && matches!(
                dynamics.gear,
                TransmissionGear::Forward1
                    | TransmissionGear::Forward2
                    | TransmissionGear::Forward3
                    | TransmissionGear::Forward4
                    | TransmissionGear::Forward5
            )
        {
            let index = dynamics.gear.display_index() as usize;
            if dynamics.engine_rpm >= self.upshift_rpm && index < 5 {
                dynamics.gear = TransmissionGear::from_forward(index + 1);
                dynamics.shift_remaining = self.shift_duration.max(dt);
            } else if dynamics.engine_rpm <= self.downshift_rpm && index > 1 {
                dynamics.gear = TransmissionGear::from_forward(index - 1);
                dynamics.shift_remaining = self.shift_duration.max(dt);
            }
        }

        let rpm = dynamics.engine_rpm;
        let engine_torque = self.torque_at_rpm(rpm) * dynamics.throttle_applied;
        let gear_ratio = self.ratio(dynamics.gear);
        let wheel_torque = if count == 0 || dynamics.shift_remaining > 0.0 || brake_override > 0.0 {
            0.0
        } else {
            engine_torque * gear_ratio * self.efficiency.clamp(0.0, 1.0) / count as f32
        };
        EngineStep {
            wheel_torque,
            engine_torque,
            gear_ratio,
            throttle: dynamics.throttle_applied,
            brake_override,
        }
    }
}

/// Handbrake applies a wheel torque on one chosen axle, independent of the
/// service brake and its front/rear distribution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HandbrakeAxle {
    Front,
    #[default]
    Rear,
}

#[derive(Clone, Copy, Debug)]
pub struct Brakes {
    /// Total service brake force equivalent at the contact patches (N).
    pub max_brake_force: f32,
    pub dead_speed: f32,
    /// Fraction of service braking reserved for the front axle.
    pub front_bias: f32,
    /// Total handbrake force equivalent at the selected axle (N).
    pub handbrake_force: f32,
    pub handbrake_axle: HandbrakeAxle,
}

impl Default for Brakes {
    fn default() -> Self {
        Self {
            max_brake_force: 700.0,
            dead_speed: 0.08,
            front_bias: 0.60,
            handbrake_force: 650.0,
            handbrake_axle: HandbrakeAxle::Rear,
        }
    }
}

impl Brakes {
    fn service_torque(self, index: usize, brake: f32, radius: f32, equipped_on_axle: usize) -> f32 {
        if equipped_on_axle == 0 {
            return 0.0;
        }
        let axle_share = if index < 2 {
            self.front_bias.clamp(0.0, 1.0)
        } else {
            1.0 - self.front_bias.clamp(0.0, 1.0)
        };
        brake.clamp(0.0, 1.0) * self.max_brake_force.max(0.0) * axle_share * radius
            / equipped_on_axle as f32
    }

    fn handbrake_torque(
        self,
        index: usize,
        handbrake: f32,
        radius: f32,
        equipped_on_axle: usize,
    ) -> f32 {
        let on_axle = match self.handbrake_axle {
            HandbrakeAxle::Front => index < 2,
            HandbrakeAxle::Rear => index >= 2,
        };
        if !on_axle || equipped_on_axle == 0 {
            return 0.0;
        }
        handbrake.clamp(0.0, 1.0) * self.handbrake_force.max(0.0) * radius / equipped_on_axle as f32
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Steering {
    /// Maximum steering angle at standstill, radians.
    pub max_angle_rad: f32,
    /// Asymptotic steering angle at high vehicle speed.
    pub min_angle_rad: f32,
    /// Characteristic speed (m/s) at which the wheel angle starts declining.
    pub speed_reference: f32,
    /// Maximum commanded lateral acceleration (m/s²). At high speed,
    /// limits front-wheel curvature before it exceeds the tire grip budget.
    /// Set to zero to disable the cap for deliberate drift setups.
    pub max_lateral_accel: f32,
    /// Change rate of normalized steering input, units per second.
    pub input_rate: f32,
    /// Return-to-center rate while steering input is released, units per second.
    pub return_rate: f32,
}

impl Default for Steering {
    fn default() -> Self {
        Self {
            max_angle_rad: 32.0_f32.to_radians(),
            min_angle_rad: 8.0_f32.to_radians(),
            speed_reference: 12.0,
            max_lateral_accel: 7.0,
            input_rate: 7.0,
            return_rate: 4.0,
        }
    }
}

impl Steering {
    fn filtered_input(self, current: f32, target: f32, dt: f32) -> f32 {
        let target = finite_or_zero(target).clamp(-1.0, 1.0);
        let rate = if target.abs() <= 0.001 {
            self.return_rate
        } else {
            self.input_rate
        };
        let maximum_step = rate.max(0.0) * dt;
        (current + (target - current).clamp(-maximum_step, maximum_step)).clamp(-1.0, 1.0)
    }

    fn max_angle(self, forward_speed: f32) -> f32 {
        let low_speed = self.max_angle_rad.clamp(0.0, 1.4);
        let high_speed = self.min_angle_rad.clamp(0.0, low_speed);
        let normalized_speed = forward_speed.abs() / self.speed_reference.max(0.1);
        high_speed + (low_speed - high_speed) / (1.0 + normalized_speed * normalized_speed)
    }

    /// Positive input steers right. Graphon uses -Z as forward, so right
    /// steering is negative yaw about world/local +Y.
    /// A fixed high-speed angle alone can demand many g of cornering force:
    /// cap the requested curvature to a configurable lateral acceleration.
    fn central_angle(self, input: f32, forward_speed: f32, wheelbase: f32) -> f32 {
        let mut angle = self.max_angle(forward_speed);
        if self.max_lateral_accel.is_finite() && self.max_lateral_accel > 0.0 {
            let speed_sq = forward_speed * forward_speed;
            if speed_sq > 0.01 {
                angle = angle.min((self.max_lateral_accel * wheelbase.max(0.1) / speed_sq).atan());
            }
        }
        -input * angle
    }

    /// Ackermann for a front-steered axle; geometrical inner/outer angle
    /// computed from front and rear wheel mounts, not visual mesh scale.
    /// No steering input = exact zero, avoiding tan/cot singularities.
    fn wheel_angle(
        self,
        central_angle: f32,
        local_position: Vec3,
        front_axle_z: f32,
        rear_axle_z: f32,
        left_x: f32,
        right_x: f32,
    ) -> f32 {
        if central_angle.abs() <= f32::EPSILON || local_position.z >= 0.0 {
            return central_angle;
        }
        let wheelbase = (rear_axle_z - front_axle_z).abs().max(0.1);
        let half_track = (right_x - left_x).abs() * 0.5;
        // Interpret the speed-dependent steering limit as the INNER-wheel
        // angle. Adding half-track to the turn radius ensures Ackermann
        // never exceeds that maximum on the inside wheel.
        let radius = wheelbase / central_angle.abs().tan().max(1e-5) + half_track;
        let is_right_turn = central_angle < 0.0;
        let is_right_wheel = local_position.x > (left_x + right_x) * 0.5;
        let inner = is_right_turn == is_right_wheel;
        let wheel_radius = if inner {
            (radius - half_track).max(0.05)
        } else {
            radius + half_track
        };
        central_angle.signum() * (wheelbase / wheel_radius).atan()
    }
}

/// Electronic assists only change physical torque requests. The tire solver,
/// suspension and rigid-body contact patch remain the sole force producers.
#[derive(Clone, Copy, Debug)]
pub struct VehicleAssist {
    pub abs_enabled: bool,
    pub tcs_enabled: bool,
    pub esc_enabled: bool,
    /// TCS drive-torque reduction gain, 0..1 (historical tuning field).
    pub traction_control: f32,
    /// ESC yaw error gain (historical tuning field; no lateral-force override).
    pub stability_assist: f32,
    pub abs_target_slip: f32,
    pub abs_min_speed: f32,
    pub abs_release_rate: f32,
    pub abs_apply_rate: f32,
    pub tcs_target_slip: f32,
    pub tcs_response: f32,
    pub esc_min_speed: f32,
    pub esc_yaw_deadband: f32,
    pub esc_max_brake_fraction: f32,
}

impl Default for VehicleAssist {
    fn default() -> Self {
        Self {
            // Existing graphs retain the untreated physical model until an
            // individual electronic assist is explicitly enabled.
            abs_enabled: false,
            tcs_enabled: false,
            esc_enabled: false,
            traction_control: 0.65,
            stability_assist: 0.35,
            abs_target_slip: 0.15,
            abs_min_speed: 1.5,
            abs_release_rate: 18.0,
            abs_apply_rate: 8.0,
            tcs_target_slip: 0.15,
            tcs_response: 15.0,
            esc_min_speed: 2.0,
            esc_yaw_deadband: 0.12,
            esc_max_brake_fraction: 0.65,
        }
    }
}

impl VehicleAssist {
    fn tcs_scale(self, cut: &mut f32, signed_slip: f32, dt: f32) -> f32 {
        if !self.tcs_enabled || self.traction_control <= 0.0 {
            *cut = 0.0;
            return 1.0;
        }
        let threshold = self.tcs_target_slip.max(0.01);
        let excess = (signed_slip - threshold).max(0.0);
        let target = (excess / threshold).clamp(0.0, 1.0) * self.traction_control.clamp(0.0, 1.0);
        let blend = 1.0 - (-self.tcs_response.max(0.1) * dt).exp();
        *cut = (*cut + (target - *cut) * blend).clamp(0.0, 1.0);
        1.0 - *cut
    }

    fn abs_pressure(
        self,
        pressure: &mut f32,
        slip_in_direction: f32,
        longitudinal_speed: f32,
        wheel_speed: f32,
        radius: f32,
        inertia: f32,
        dt: f32,
        brake_request: f32,
        unassisted_braking: f32,
    ) -> f32 {
        if !self.abs_enabled
            || brake_request <= 0.0
            || longitudinal_speed.abs() < self.abs_min_speed.max(0.0)
        {
            *pressure = 1.0;
            return 1.0;
        }
        let threshold = self.abs_target_slip.clamp(0.02, 0.95);
        let rate = if slip_in_direction > threshold {
            -self.abs_release_rate.max(0.0)
        } else if slip_in_direction < threshold * 0.6 {
            self.abs_apply_rate.max(0.0)
        } else {
            0.0
        };
        *pressure = (*pressure + rate * dt).clamp(0.0, 1.0);
        // Predictive non-lock threshold: do not permit service/ESC torque to
        // remove all angular momentum in one fixed step. The handbrake and
        // engine drag deliberately bypass ABS.
        let direction = longitudinal_speed.signum();
        let target_speed = (longitudinal_speed.abs() / radius) * (1.0 - threshold);
        let available = (wheel_speed * direction - target_speed).max(0.0) * inertia / dt;
        let pressure_cap =
            ((available - unassisted_braking).max(0.0) / brake_request).clamp(0.0, 1.0);
        (*pressure).min(pressure_cap)
    }

    /// Build individual corrective wheel torques for the desired yaw response.
    /// No chassis torque or transform/velocity write is ever performed.
    fn esc_torques(
        self,
        state: VehicleState,
        steering_angle: f32,
        wheels: &[WheelConfig; WHEEL_COUNT],
        brakes: Brakes,
    ) -> [f32; WHEEL_COUNT] {
        let mut result = [0.0; WHEEL_COUNT];
        if !self.esc_enabled
            || self.stability_assist <= 0.0
            || state.forward_speed.abs() < self.esc_min_speed.max(0.0)
        {
            return result;
        }
        let front_z = (wheels[0].local_position.z + wheels[1].local_position.z) * 0.5;
        let rear_z = (wheels[2].local_position.z + wheels[3].local_position.z) * 0.5;
        let wheelbase = (rear_z - front_z).abs().max(0.1);
        let desired = (state.forward_speed * steering_angle.tan() / wheelbase).clamp(-3.0, 3.0);
        let error = desired - state.yaw_rate;
        let beyond_deadband = (error.abs() - self.esc_yaw_deadband.max(0.0)).max(0.0);
        if beyond_deadband <= 0.0 {
            return result;
        }
        // In forward motion, braking the left tire produces +yaw and the
        // right tire -yaw. In reverse the sign is inverted.
        let correction = error.signum() * state.forward_speed.signum();
        let right = correction < 0.0;
        let oversteer = desired.abs() <= 0.01 || desired.signum() != error.signum();
        let index = match (oversteer, right) {
            (true, false) => 0,  // left front: counter oversteer
            (true, true) => 1,   // right front
            (false, false) => 2, // left rear: reduce understeer
            (false, true) => 3,  // right rear
        };
        if !wheels[index].valid() || !wheels[index].brake {
            return result;
        }
        let strength = (beyond_deadband * self.stability_assist.max(0.0) * 3.0).clamp(0.0, 1.0);
        result[index] = strength
            * self.esc_max_brake_fraction.clamp(0.0, 1.0)
            * brakes.max_brake_force.max(0.0)
            * wheels[index].radius
            / 4.0;
        result
    }
}

/// Aerodynamic drag and downforce. The centre is relative to the chassis
/// origin in unscaled local metres (X right, Y up, Z rearward).
#[derive(Clone, Copy, Debug)]
pub struct Aerodynamics {
    pub air_density: f32,
    pub drag_coefficient: f32,
    pub frontal_area: f32,
    /// Downforce coefficient, positive to push down.
    pub downforce_coefficient: f32,
    pub downforce_area: f32,
    pub center_local: Vec3,
}

impl Default for Aerodynamics {
    fn default() -> Self {
        Self {
            air_density: 1.225,
            drag_coefficient: 0.40,
            frontal_area: 0.75,
            downforce_coefficient: 0.10,
            downforce_area: 0.75,
            center_local: Vec3::new(0.0, 0.1, 0.0),
        }
    }
}

impl Aerodynamics {
    fn forces(self, air_velocity_relative: Vec3, up: Vec3) -> (Vec3, Vec3) {
        if !air_velocity_relative.is_finite() {
            return (Vec3::ZERO, Vec3::ZERO);
        }
        let v2 = air_velocity_relative.length_squared();
        if !v2.is_finite() || v2 <= 1e-10 {
            return (Vec3::ZERO, Vec3::ZERO);
        }
        let dynamic_pressure = 0.5 * self.air_density.clamp(0.0, 3.0) * v2;
        if !dynamic_pressure.is_finite() {
            return (Vec3::ZERO, Vec3::ZERO);
        }
        let drag = -air_velocity_relative.normalize_or_zero()
            * dynamic_pressure
            * self.drag_coefficient.clamp(0.0, 4.0)
            * self.frontal_area.clamp(0.0, 25.0);
        let downforce = -up
            * dynamic_pressure
            * self.downforce_coefficient.clamp(0.0, 4.0)
            * self.downforce_area.clamp(0.0, 25.0);
        (drag, downforce)
    }

    fn center_world(self, state: VehicleState) -> Vec3 {
        state.body.position
            + state.body.right * self.center_local.x
            + state.body.up * self.center_local.y
            - state.body.forward * self.center_local.z
    }
}

/// Rigid-body mass distribution tuning. No artificial chassis restoring torque.
#[derive(Clone, Copy, Debug)]
pub struct ChassisMass {
    /// Local offset of the physical centre of mass relative to the chassis origin.
    pub center_of_mass_offset: Vec3,
    /// Multipliers applied to the local inertia tensor about the COM.
    pub inertia_scale: Vec3,
}

impl Default for ChassisMass {
    fn default() -> Self {
        Self {
            center_of_mass_offset: Vec3::ZERO,
            inertia_scale: Vec3::ONE,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct VehicleController {
    pub wheels: [WheelConfig; WHEEL_COUNT],
    pub collision_mask: u16,
    pub suspension: Suspension,
    pub tire_model: TireModel,
    pub aerodynamics: Aerodynamics,
    pub chassis_mass: ChassisMass,
    pub drivetrain: Drivetrain,
    pub brakes: Brakes,
    pub steering: Steering,
    pub assist: VehicleAssist,
}

impl Default for VehicleController {
    fn default() -> Self {
        Self {
            // LF, RF, LR, RR. Metre offsets mirror the test chassis wheel
            // centres, after removing parent mesh scale.
            wheels: [
                WheelConfig {
                    local_position: Vec3::new(-0.90, 0.15, -1.15),
                    steer: true,
                    ..WheelConfig::default()
                },
                WheelConfig {
                    local_position: Vec3::new(0.90, 0.15, -1.15),
                    steer: true,
                    ..WheelConfig::default()
                },
                WheelConfig {
                    local_position: Vec3::new(-0.90, 0.15, 1.15),
                    ..WheelConfig::default()
                },
                WheelConfig {
                    local_position: Vec3::new(0.90, 0.15, 1.15),
                    ..WheelConfig::default()
                },
            ],
            collision_mask: u16::MAX,
            suspension: Suspension::default(),
            tire_model: TireModel::default(),
            aerodynamics: Aerodynamics::default(),
            chassis_mass: ChassisMass::default(),
            drivetrain: Drivetrain::default(),
            brakes: Brakes::default(),
            steering: Steering::default(),
            assist: VehicleAssist::default(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct VehicleStepResult {
    pub state: VehicleState,
    pub wheels: [WheelState; WHEEL_COUNT],
    pub grounded_wheels: u8,
    pub applied_wheels: u8,
    pub total_force: Vec3,
    pub steer_input: f32,
    pub gear: TransmissionGear,
    pub gear_ratio: f32,
    pub engine_rpm: f32,
    pub engine_torque: f32,
    pub throttle_applied: f32,
    pub esc_brake_total: f32,
    /// Body-space forces from the aerodynamic pass (N).
    pub aerodynamic_drag: Vec3,
    pub aerodynamic_downforce: Vec3,
    /// Number of successfully applied vehicle aerodynamic forces.
    pub aerodynamic_applied: bool,
}

impl VehicleController {
    pub(crate) fn suspension_queries(
        &self,
        body: BgPhysicsBodyState,
        entity: u64,
    ) -> [BgPhysicsRayQuery; WHEEL_COUNT] {
        self.wheels.map(|wheel| {
            let local = wheel.local_position;
            BgPhysicsRayQuery {
                origin: body.position + body.right * local.x + body.up * local.y
                    - body.forward * local.z,
                dir: -body.up,
                max_dist: if wheel.valid() {
                    wheel.ray_length()
                } else {
                    0.0
                },
                mask: self.collision_mask,
                exclude: entity,
            }
        })
    }

    /// Run one fixed pre-physics vehicle step.
    ///
    /// The only write operation performed by this method is
    /// `physics_apply_force_at_point` at a wheel contact returned by raycast.
    /// No chassis-centre force and no direct chassis torque are used.
    pub fn fixed_pre_step(
        self,
        host: &mut dyn BgHost,
        entity: u64,
        input: VehicleInput,
        dt: f32,
    ) -> Option<VehicleStepResult> {
        // Convenience/stateless entry point for tools and isolated tests.
        // Behavior uses the persistent state entry point below.
        let mut dynamics = VehicleWheelDynamics::default();
        self.fixed_pre_step_with_dynamics(host, entity, input, dt, &mut dynamics)
    }

    /// Stateful fixed-step entry point for actual driving: spin and slip
    /// history belong to the Behavior instance, not to the render scene.
    pub fn fixed_pre_step_with_dynamics(
        self,
        host: &mut dyn BgHost,
        entity: u64,
        input: VehicleInput,
        dt: f32,
        dynamics: &mut VehicleWheelDynamics,
    ) -> Option<VehicleStepResult> {
        self.fixed_pre_step_with_controls(host, entity, input, 0.0, dt, dynamics)
    }

    /// Additional handbrake input without changing the existing VehicleInput
    /// struct or the compatibility surface used by older Behavior graphs.
    pub fn fixed_pre_step_with_controls(
        self,
        host: &mut dyn BgHost,
        entity: u64,
        input: VehicleInput,
        handbrake: f32,
        dt: f32,
        dynamics: &mut VehicleWheelDynamics,
    ) -> Option<VehicleStepResult> {
        if !dt.is_finite() || dt <= 0.0 {
            return None;
        }
        let input = input.sanitized();
        let state = VehicleState::from_body(host.physics_body_state(entity)?)?;
        if dynamics.entity != entity {
            // The gear selector is an external command set by the Behavior
            // node before the step. Changing target must clear old RPM/spin,
            // but must not silently overwrite an explicit Reverse/Neutral.
            let selector = dynamics.selector;
            *dynamics = VehicleWheelDynamics {
                entity,
                selector,
                abs_pressures: [1.0; WHEEL_COUNT],
                ..VehicleWheelDynamics::default()
            };
        }
        // Update real rigidbody mass distribution only if configuration
        // changed; never integrate an artificial stabilizing yaw/roll torque.
        let com = self.chassis_mass.center_of_mass_offset;
        let inertia = self.chassis_mass.inertia_scale;
        if com.is_finite()
            && inertia.is_finite()
            && inertia.min_element() >= 0.05
            && inertia.max_element() <= 20.0
            && (!dynamics.mass_distribution_configured
                || dynamics.last_center_of_mass != com
                || dynamics.last_inertia_scale != inertia)
        {
            if host.physics_set_mass_distribution(entity, com, inertia) {
                dynamics.mass_distribution_configured = true;
                dynamics.last_center_of_mass = com;
                dynamics.last_inertia_scale = inertia;
            }
        }
        dynamics.steer_input = self
            .steering
            .filtered_input(dynamics.steer_input, input.steer, dt);
        let front = [self.wheels[0], self.wheels[1]];
        let rear = [self.wheels[2], self.wheels[3]];
        let front_z = (front[0].local_position.z + front[1].local_position.z) * 0.5;
        let rear_z = (rear[0].local_position.z + rear[1].local_position.z) * 0.5;
        let steering_angle = self.steering.central_angle(
            dynamics.steer_input,
            state.forward_speed,
            (rear_z - front_z).abs(),
        );
        let left_x = front[0].local_position.x.min(front[1].local_position.x);
        let right_x = front[0].local_position.x.max(front[1].local_position.x);
        let mut wheels = [WheelState::default(); WHEEL_COUNT];
        let ray_queries = self.suspension_queries(state.body, entity);

        for (index, config) in self.wheels.into_iter().enumerate() {
            // Basis comes from live Rigidbody state rather than a scaled
            // render Mat4. Unscaled local offsets stay in physical metres.
            let local = config.local_position;
            let anchor = ray_queries[index].origin;
            wheels[index] = WheelState {
                index,
                front: local.z < 0.0,
                anchor_world: anchor,
                suspension_length: config.suspension_rest_length + config.max_droop,
                steer_angle: if config.steer {
                    self.steering.wheel_angle(
                        steering_angle,
                        local,
                        front_z,
                        rear_z,
                        left_x,
                        right_x,
                    )
                } else {
                    0.0
                },
                ..Default::default()
            };
        }

        // One public Behavior API call for all four suspension contacts.
        // The application host overrides this with a fused single BroadTree traversal.
        let grip_scales = host.vehicle_wheel_grip_scales(entity);
        let ray_hits = host.physics_raycast_batch(ray_queries);
        for (index, hit) in ray_hits.into_iter().enumerate() {
            let Some(mut hit) = hit else {
                continue;
            };
            if !self.wheels[index].valid()
                || hit.target == entity
                || !hit.dist.is_finite()
                || hit.dist < 0.0
                || hit.dist > ray_queries[index].max_dist
                || !hit.point.is_finite()
                || !hit.normal.is_finite()
                || hit.normal.length_squared() <= f32::EPSILON
                || hit.normal.dot(state.body.up) <= 0.05
            {
                continue;
            }
            // Scale each wheel's actual contact surface once, so the same
            // damage affects both the differential's torque cap and tire forces.
            let grip = grip_scales[index];
            if grip.is_finite() && grip < 1.0 {
                let scale = grip.clamp(0.0, 1.0);
                hit.surface.vehicle_grip_longitudinal = Some(
                    hit.surface
                        .vehicle_grip_longitudinal
                        .unwrap_or(hit.surface.friction)
                        * scale,
                );
                hit.surface.vehicle_grip_lateral = Some(
                    hit.surface
                        .vehicle_grip_lateral
                        .unwrap_or(hit.surface.friction)
                        * scale,
                );
            }
            let wheel = &mut wheels[index];
            let (length, compression) = self.suspension.sample_length(self.wheels[index], hit.dist);
            wheel.contact = Some(hit);
            wheel.grounded = true;
            wheel.suspension_length = length;
            wheel.compression = compression;
            // A damper measures vertical relative velocity of its chassis
            // attachment and the surface. Tire slip, instead, uses velocity
            // at the CONTACT; rotating chassis makes those points different.
            let attachment_velocity = host
                .physics_velocity_at_point(entity, wheel.anchor_world)
                .unwrap_or(state.body.linear_velocity);
            let contact_velocity = host
                .physics_velocity_at_point(entity, hit.point)
                .unwrap_or(state.body.linear_velocity);
            let surface_velocity = if hit.target == 0 || hit.target == entity {
                Vec3::ZERO
            } else {
                host.physics_velocity_at_point(hit.target, hit.point)
                    .unwrap_or(Vec3::ZERO)
            };
            wheel.chassis_contact_velocity = contact_velocity;
            wheel.surface_velocity = surface_velocity;
            wheel.relative_velocity = contact_velocity - surface_velocity;
            let normal = safe_dir(hit.normal, state.body.up);
            let wheel_forward = if self.wheels[index].steer {
                Quat::from_axis_angle(state.body.up, wheel.steer_angle) * state.body.forward
            } else {
                state.body.forward
            };
            let mut contact_forward = project_on_plane(wheel_forward, normal).normalize_or_zero();
            if contact_forward.length_squared() <= f32::EPSILON {
                contact_forward = safe_dir(state.body.forward, Vec3::NEG_Z);
            }
            let mut contact_right = contact_forward.cross(normal).normalize_or_zero();
            if contact_right.length_squared() <= f32::EPSILON {
                contact_right = safe_dir(state.body.right, Vec3::X);
            }
            wheel.contact_forward = contact_forward;
            wheel.contact_right = contact_right;
            wheel.longitudinal_speed = wheel.relative_velocity.dot(contact_forward);
            wheel.lateral_speed = wheel.relative_velocity.dot(contact_right);
            wheel.suspension_velocity = (attachment_velocity - surface_velocity).dot(state.body.up);
            let (spring, damper, load) = self.suspension.normal_load(
                self.wheels[index],
                state.body.mass / WHEEL_COUNT as f32,
                compression,
                wheel.suspension_velocity,
            );
            wheel.spring_force = spring;
            wheel.damper_force = damper;
            wheel.normal_load = load;
            wheel.load_bearing = load > f32::EPSILON;
        }

        // Fz is independent of the tire model. A ray can hit at full
        // droop with no load; that wheel cannot produce any tire force.
        // Couple paired springs only when both sides support the chassis.
        // Equal and opposite load corrections generate roll resistance via
        // suspension contact forces, not through a hidden body torque.
        for (pair, rate) in [
            ([0usize, 1usize], self.suspension.front_anti_roll_rate),
            ([2usize, 3usize], self.suspension.rear_anti_roll_rate),
        ] {
            let transfers = self.suspension.anti_roll_delta(pair, &wheels, rate);
            for (slot, &index) in pair.iter().enumerate() {
                let wheel = &mut wheels[index];
                wheel.anti_roll_force = transfers[slot];
                wheel.normal_load += transfers[slot];
                wheel.load_bearing = wheel.normal_load > f32::EPSILON;
            }
        }

        let grounded_wheels = wheels.iter().filter(|w| w.grounded).count();
        let front_braked = self.wheels[0..2]
            .iter()
            .filter(|w| w.valid() && w.brake)
            .count();
        let rear_braked = self.wheels[2..4]
            .iter()
            .filter(|w| w.valid() && w.brake)
            .count();
        let front_handbrake = self.wheels[0..2].iter().filter(|w| w.valid()).count();
        let rear_handbrake = self.wheels[2..4].iter().filter(|w| w.valid()).count();
        let driven = self.drivetrain.driven_mask(&self.wheels);
        let driven_count = driven.iter().filter(|&&active| active).count().max(1);
        // Deliberate handbrake maneuvers must not trigger counter-steering
        // ESC interventions while rear (or configured front) wheels are locked.
        let esc_torques = if finite_or_zero(handbrake) > 0.05 {
            [0.0; WHEEL_COUNT]
        } else {
            self.assist
                .esc_torques(state, steering_angle, &self.wheels, self.brakes)
        };
        let corner_mass = state.body.mass / WHEEL_COUNT as f32;
        let locked = self.drivetrain.differential == DifferentialMode::Locked;
        if locked {
            for [left, right] in [[0, 1], [2, 3]] {
                if driven[left]
                    && driven[right]
                    && dynamics.initialized[left]
                    && dynamics.initialized[right]
                {
                    let a = self
                        .tire_model
                        .inertia(corner_mass, self.wheels[left].radius);
                    let b = self
                        .tire_model
                        .inertia(corner_mass, self.wheels[right].radius);
                    let common = (a * dynamics.angular_speeds[left]
                        + b * dynamics.angular_speeds[right])
                        / (a + b);
                    dynamics.angular_speeds[left] = common;
                    dynamics.angular_speeds[right] = common;
                }
            }
        }
        let lateral_stop_speed = self.tire_model.reference_speed.max(0.05);
        let lateral_stop = state.speed < lateral_stop_speed;
        let inverse_inertia = lateral_stop
            .then(|| host.physics_mass_properties(entity))
            .flatten()
            .map(|props| props.local_inverse_inertia)
            .filter(|inertia| inertia.is_finite() && inertia.min_element() >= 0.0);
        let com = if com.is_finite() { com } else { Vec3::ZERO };
        let com_world = state.body.position + state.body.right * com.x + state.body.up * com.y
            - state.body.forward * com.z;

        let engine = self
            .drivetrain
            .step(&self.wheels, dynamics, input, state.forward_speed, dt);
        // Compute axle torque after contact loads are known, before integrating
        // tire rotation. Unlike a constant force, this is limited by the open
        // or limited-slip differential and each contact's usable grip.
        let drive_torques = self.drivetrain.distribute_torque(
            &self.wheels,
            &wheels,
            self.tire_model,
            dynamics,
            engine.wheel_torque,
        );
        let mut applied_wheels = 0u8;
        let mut total_force = Vec3::ZERO;

        for (index, wheel) in wheels.iter_mut().enumerate() {
            let config = self.wheels[index];
            if !config.valid() {
                dynamics.initialized[index] = false;
                dynamics.angular_speeds[index] = 0.0;
                dynamics.rotation_angles[index] = 0.0;
                dynamics.slip_ratios[index] = 0.0;
                dynamics.abs_pressures[index] = 1.0;
                dynamics.tcs_cuts[index] = 0.0;
                dynamics.last_radii[index] = 0.0;
                continue;
            }
            let radius = config.radius;
            let surface_speed = if wheel.grounded {
                wheel.longitudinal_speed
            } else {
                state.forward_speed
            };
            // Initial rolling condition avoids an artificial full skid when
            // entering Play at nonzero vehicle/platform speed. Thereafter
            // wheel rotation is integrated independently of the chassis.
            if !dynamics.initialized[index] || !dynamics.angular_speeds[index].is_finite() {
                dynamics.angular_speeds[index] = surface_speed / radius;
                dynamics.rotation_angles[index] = 0.0;
                dynamics.slip_ratios[index] = 0.0;
                dynamics.abs_pressures[index] = 1.0;
                dynamics.tcs_cuts[index] = 0.0;
                dynamics.initialized[index] = true;
            } else if dynamics.last_radii[index] > 0.0 && dynamics.last_radii[index] != radius {
                // Editing wheel radius must preserve peripheral rolling
                // speed, not create a spurious slip spike.
                dynamics.angular_speeds[index] *= dynamics.last_radii[index] / radius;
            }
            dynamics.last_radii[index] = radius;
            if !dynamics.rotation_angles[index].is_finite() {
                dynamics.rotation_angles[index] = 0.0;
            }
            let inertia = self.tire_model.inertia(corner_mass, radius);
            let max_omega = self.tire_model.max_angular_speed.max(1.0);
            let omega_before = dynamics.angular_speeds[index];
            let raw_drive_torque = drive_torques[index];
            // TCS senses positive driven slip in the direction of transmitted
            // torque; negative slip from braking must not cut engine power.
            let prospective =
                (omega_before + raw_drive_torque * dt / inertia).clamp(-max_omega, max_omega);
            let observed_slip = if wheel.load_bearing {
                self.tire_model
                    .slip_ratio(prospective, radius, wheel.longitudinal_speed)
            } else {
                0.0
            };
            let signed_slip = observed_slip * raw_drive_torque.signum();
            let drive_torque = raw_drive_torque
                * self
                    .assist
                    .tcs_scale(&mut dynamics.tcs_cuts[index], signed_slip, dt);
            wheel.tcs_cut = dynamics.tcs_cuts[index];
            wheel.drive_torque = drive_torque;
            let omega_driven =
                (omega_before + drive_torque * dt / inertia).clamp(-max_omega, max_omega);
            let service = if config.brake {
                self.brakes.service_torque(
                    index,
                    input.brake.max(engine.brake_override),
                    radius,
                    if index < 2 { front_braked } else { rear_braked },
                )
            } else {
                0.0
            };
            let hand = self.brakes.handbrake_torque(
                index,
                finite_or_zero(handbrake),
                radius,
                if self.brakes.handbrake_axle == HandbrakeAxle::Front {
                    front_handbrake
                } else {
                    rear_handbrake
                },
            );
            // Closed-throttle drag is transmitted only through a coupled,
            // engaged gearbox to driven wheels. It always resists spin.
            let engine_drag = if driven[index]
                && engine.gear_ratio != 0.0
                && dynamics.shift_remaining <= 0.0
                && input.throttle.abs() <= 0.01
            {
                self.drivetrain.engine_braking_nm.max(0.0)
                    * engine.gear_ratio.abs()
                    * self.drivetrain.efficiency.clamp(0.0, 1.0)
                    * (1.0 - dynamics.throttle_applied).clamp(0.0, 1.0)
                    / driven_count as f32
            } else {
                0.0
            };
            let active_request = service + esc_torques[index];
            let brake_slip =
                self.tire_model
                    .slip_ratio(omega_before, radius, wheel.longitudinal_speed)
                    * -wheel.longitudinal_speed.signum();
            let abs_fraction = if wheel.load_bearing {
                self.assist.abs_pressure(
                    &mut dynamics.abs_pressures[index],
                    brake_slip,
                    wheel.longitudinal_speed,
                    omega_driven,
                    radius,
                    inertia,
                    dt,
                    active_request,
                    hand + engine_drag,
                )
            } else {
                dynamics.abs_pressures[index] = 1.0;
                1.0
            };
            let brake_torque = active_request * abs_fraction + hand + engine_drag;
            wheel.service_brake_torque = service * abs_fraction;
            wheel.esc_brake_torque = esc_torques[index] * abs_fraction;
            wheel.handbrake_torque = hand;
            wheel.engine_brake_torque = engine_drag;
            wheel.abs_pressure = abs_fraction;
            wheel.brake_torque = brake_torque;
            // Braking opposes the signed current wheel rotation, never crosses
            // through zero. Engine braking and handbrake intentionally bypass
            // ABS, allowing parking locks and controlled handbrake turns.
            let brake_step = (brake_torque * dt / inertia).max(0.0);
            let brake_spin = |omega: f32| omega.signum() * (omega.abs() - brake_step).max(0.0);
            let omega_predicted = brake_spin(omega_driven);
            wheel.angular_speed = omega_predicted;
            wheel.angular_velocity = omega_predicted;

            // Airborne or fully unloaded wheel: free-spin the rotor but do
            // not push the chassis, even if a ray reaches the surface.
            if !wheel.load_bearing {
                wheel.rotation_angle = dynamics.integrate_spin(index, omega_predicted, dt);
                dynamics.slip_ratios[index] = 0.0;
                continue;
            }
            let Some(hit) = wheel.contact else {
                continue;
            };
            let normal_load = wheel.normal_load;
            let (friction_limit, lateral_limit) =
                self.tire_model.surface_limits(normal_load, hit.surface);
            let slip_ratio =
                self.tire_model
                    .slip_ratio(omega_predicted, radius, wheel.longitudinal_speed);
            let slip_angle = self
                .tire_model
                .slip_angle(wheel.longitudinal_speed, wheel.lateral_speed);
            wheel.slip_ratio = slip_ratio;
            wheel.slip_angle = slip_angle;
            wheel.friction_limit = friction_limit;
            wheel.lateral_friction_limit = lateral_limit;

            // Anisotropy comes from the hit's road material, not ESC.
            let (fx_requested, mut fy) = self.tire_model.forces_anisotropic(
                slip_ratio,
                slip_angle,
                friction_limit,
                lateral_limit,
            );
            if lateral_stop {
                // A stiff brush becomes an explicit spring near zero slip.
                // Bound the lateral impulse by the patch's effective mass,
                // sharing the stopping impulse across the four contacts.
                let effective_mass = inverse_inertia.map_or(state.body.mass * 0.25, |inertia| {
                    let arm = (hit.point - com_world).cross(wheel.contact_right);
                    let local_arm = Vec3::new(
                        arm.dot(state.body.right),
                        arm.dot(state.body.up),
                        arm.dot(state.body.forward),
                    );
                    (state.body.mass.recip() + (local_arm * local_arm).dot(inertia)).recip()
                });
                let limit = effective_mass * wheel.lateral_speed.abs() / (dt * WHEEL_COUNT as f32);
                // Blend out the bound at the edge of the low-speed range.
                let blend = (state.forward_speed.abs() / lateral_stop_speed)
                    .clamp(0.0, 1.0)
                    .powi(2);
                let limit = limit + blend * (lateral_limit - limit).max(0.0);
                fy = fy.clamp(-limit, limit);
            }
            // Contact cannot remove more longitudinal rotor slip in one step
            // than the wheel's angular momentum permits. Without this bound,
            // even tiny open-differential torque produces unrealistically large
            // chassis thrust because the tire brush peaks on the first tick.
            let rolling_omega = wheel.longitudinal_speed / radius;
            let torque_balance_force = (omega_predicted - rolling_omega) * inertia / (dt * radius);
            let fx = if fx_requested >= 0.0 {
                fx_requested.min(torque_balance_force.max(0.0))
            } else {
                fx_requested.max(torque_balance_force.min(0.0))
            };
            // Rolling resistance is dissipative and competes for the same
            // combined-slip friction budget as the brush force.
            let (tire_fx, tire_fy) = tire_friction_ellipse(
                fx + self
                    .tire_model
                    .rolling_force(wheel.longitudinal_speed, normal_load),
                fy,
                friction_limit,
                lateral_limit,
            );
            wheel.tire_fx = tire_fx;
            wheel.tire_fy = tire_fy;
            let force = state.body.up * normal_load
                + wheel.contact_forward * wheel.tire_fx
                + wheel.contact_right * wheel.tire_fy;

            // Both the suspension force and the coupled tire force act at
            // the measured patch. Never apply a direct chassis torque.
            let applied =
                force.is_finite() && host.physics_apply_force_at_point(entity, force, hit.point);
            if applied {
                wheel.applied_force = force;
                total_force += force;
                applied_wheels = applied_wheels.saturating_add(1);
            }

            // The equal-and-opposite tire torque changes wheel spin. Use
            // contact reaction only if the host accepted the chassis force.
            let reaction = if applied { wheel.tire_fx * radius } else { 0.0 };
            wheel.tire_reaction_torque = reaction;
            // Integrate all torques once. The tire's opposite reaction may
            // unlock a wheel, but only when it exceeds the braking torque.
            // Applying brakes before *and* after reaction would double-count.
            let omega_unbraked = (omega_before + (drive_torque - reaction) * dt / inertia)
                .clamp(-max_omega, max_omega);
            let mut omega_next = brake_spin(omega_unbraked);
            // Do not overshoot the rolling speed during a single explicit
            // step: contact friction cannot reverse slip in one instant.
            let error_before = omega_predicted - rolling_omega;
            let error_after = omega_next - rolling_omega;
            if error_before != 0.0 && error_before.signum() != error_after.signum() {
                omega_next = rolling_omega.clamp(-max_omega, max_omega);
            }
            dynamics.slip_ratios[index] =
                self.tire_model
                    .slip_ratio(omega_next, radius, wheel.longitudinal_speed);
            wheel.rotation_angle = dynamics.integrate_spin(index, omega_next, dt);
            wheel.angular_speed = omega_next;
            wheel.angular_velocity = omega_next;
        }

        if locked {
            // Discrete rigid axle projection conserves angular momentum of
            // the integrated rotors, including an airborne wheel.
            for [left, right] in [[0, 1], [2, 3]] {
                if !driven[left] || !driven[right] {
                    continue;
                }
                let a = self
                    .tire_model
                    .inertia(corner_mass, self.wheels[left].radius);
                let b = self
                    .tire_model
                    .inertia(corner_mass, self.wheels[right].radius);
                let common = (a * dynamics.angular_speeds[left]
                    + b * dynamics.angular_speeds[right])
                    / (a + b);
                for index in [left, right] {
                    let correction = (common - dynamics.angular_speeds[index]) * dt;
                    dynamics.angular_speeds[index] = common;
                    dynamics.rotation_angles[index] = (dynamics.rotation_angles[index]
                        + correction)
                        .rem_euclid(std::f32::consts::TAU);
                    let wheel = &mut wheels[index];
                    wheel.angular_speed = common;
                    wheel.angular_velocity = common;
                    wheel.rotation_angle = dynamics.rotation_angles[index];
                    dynamics.slip_ratios[index] = if wheel.load_bearing {
                        self.tire_model.slip_ratio(
                            common,
                            self.wheels[index].radius,
                            wheel.longitudinal_speed,
                        )
                    } else {
                        0.0
                    };
                }
            }
        }

        // Drag is quadratic in the local air-relative speed; use velocity
        // at the actual aerodynamic centre to include yaw/pitch motion.
        let aero_center = self.aerodynamics.center_world(state);
        let air_velocity = host
            .physics_velocity_at_point(entity, aero_center)
            .unwrap_or(state.body.linear_velocity);
        let (drag, downforce) = self.aerodynamics.forces(air_velocity, state.body.up);
        let aerodynamic_force = drag + downforce;
        let aerodynamic_applied = aerodynamic_force.length_squared() > 0.0
            && aerodynamic_force.is_finite()
            && host.physics_apply_force_at_point(entity, aerodynamic_force, aero_center);
        if aerodynamic_applied {
            total_force += aerodynamic_force;
        }

        Some(VehicleStepResult {
            state,
            wheels,
            grounded_wheels: grounded_wheels.min(u8::MAX as usize) as u8,
            applied_wheels,
            total_force,
            steer_input: dynamics.steer_input,
            gear: dynamics.gear,
            gear_ratio: engine.gear_ratio,
            engine_rpm: dynamics.engine_rpm,
            engine_torque: engine.engine_torque,
            throttle_applied: engine.throttle,
            esc_brake_total: esc_torques.iter().sum(),
            aerodynamic_drag: drag,
            aerodynamic_downforce: downforce,
            aerodynamic_applied,
        })
    }
}

fn finite_or_zero(v: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

fn safe_dir(v: Vec3, fallback: Vec3) -> Vec3 {
    let n = v.normalize_or_zero();
    if n.length_squared() > f32::EPSILON {
        n
    } else {
        fallback
    }
}

fn project_on_plane(v: Vec3, normal: Vec3) -> Vec3 {
    v - normal * v.dot(normal)
}

fn clamp_length(v: Vec3, max_length: f32) -> Vec3 {
    let max_length = max_length.max(0.0);
    let len2 = v.length_squared();
    if len2 > max_length * max_length && len2 > f32::EPSILON {
        v * (max_length / len2.sqrt())
    } else {
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::BgEvent;
    use std::collections::BTreeMap;

    struct MockHost {
        body: BgPhysicsBodyState,
        contact_forces: Vec<(Vec3, Vec3)>,
        forbidden_centre_writes: usize,
        mass_updates: Vec<(u64, Vec3, Vec3)>,
        ground: bool,
        single_rays: usize,
        batch_calls: usize,
        surface_heights: [Option<f32>; WHEEL_COUNT],
        surface_normals: [Vec3; WHEEL_COUNT],
        surface_frictions: [f32; WHEEL_COUNT],
        surface_vehicle_grips: [(Option<f32>, Option<f32>); WHEEL_COUNT],
        platform_velocity: Vec3,
        platform_angular_velocity: Vec3,
        last_queries: [BgPhysicsRayQuery; WHEEL_COUNT],
    }

    impl MockHost {
        fn new() -> Self {
            Self {
                body: BgPhysicsBodyState {
                    position: Vec3::new(0.0, 1.05, 0.0),
                    linear_velocity: Vec3::ZERO,
                    angular_velocity: Vec3::ZERO,
                    mass: 25.0,
                    forward: Vec3::NEG_Z,
                    right: Vec3::X,
                    up: Vec3::Y,
                },
                contact_forces: Vec::new(),
                forbidden_centre_writes: 0,
                mass_updates: Vec::new(),
                ground: true,
                single_rays: 0,
                batch_calls: 0,
                surface_heights: [Some(0.0); WHEEL_COUNT],
                surface_normals: [Vec3::Y; WHEEL_COUNT],
                surface_frictions: [0.9; WHEEL_COUNT],
                surface_vehicle_grips: [(None, None); WHEEL_COUNT],
                platform_velocity: Vec3::ZERO,
                platform_angular_velocity: Vec3::ZERO,
                last_queries: [BgPhysicsRayQuery::default(); WHEEL_COUNT],
            }
        }
    }

    impl BgHost for MockHost {
        fn post_event(&mut self, _ev: BgEvent) {}
        fn entity_position(&self, id: u64) -> Option<Vec3> {
            (id == 1).then_some(self.body.position)
        }
        fn translate(&mut self, _id: u64, _delta: Vec3) {}
        fn rotate_deg(&mut self, _id: u64, _delta_deg: Vec3) {}
        fn set_enabled(&mut self, _id: u64, _on: bool) {}
        fn set_position(&mut self, _id: u64, _pos: Vec3) {}
        fn camera_look_at(&mut self, _eye: Vec3, _at: Vec3) {}
        fn move_character(
            &mut self,
            _id: u64,
            _delta: Vec3,
            _radius: f32,
            _half_height: f32,
            _dt: f32,
        ) -> Option<bool> {
            None
        }
        fn spawn_script_object(
            &mut self,
            _mesh: &str,
            _pos: Vec3,
            _collider: bool,
            _script: Option<&str>,
            _params: &BTreeMap<String, crate::model::BgValue>,
        ) -> u64 {
            0
        }
        fn spawn_light(&mut self, _pos: Vec3, _color: Vec3, _intensity: f32, _radius: f32) -> u64 {
            0
        }
        fn destroy_entity(&mut self, _id: u64) {}

        fn physics_body_state(&self, id: u64) -> Option<BgPhysicsBodyState> {
            (id == 1).then_some(self.body)
        }

        fn physics_velocity_at_point(&self, id: u64, point: Vec3) -> Option<Vec3> {
            if id == 1 {
                Some(
                    self.body.linear_velocity
                        + self.body.angular_velocity.cross(point - self.body.position),
                )
            } else if id == 99 {
                Some(
                    self.platform_velocity
                        + self.platform_angular_velocity.cross(point - Vec3::ZERO),
                )
            } else {
                None
            }
        }

        fn physics_set_mass_distribution(&mut self, id: u64, com: Vec3, scale: Vec3) -> bool {
            if id != 1 {
                return false;
            }
            self.mass_updates.push((id, com, scale));
            true
        }

        fn physics_apply_force(&mut self, _id: u64, _force: Vec3) -> bool {
            self.forbidden_centre_writes += 1;
            false
        }

        fn physics_apply_torque(&mut self, _id: u64, _torque: Vec3) -> bool {
            self.forbidden_centre_writes += 1;
            false
        }

        fn physics_apply_force_at_point(&mut self, id: u64, force: Vec3, point: Vec3) -> bool {
            if id != 1 || !force.is_finite() || !point.is_finite() {
                return false;
            }
            self.contact_forces.push((force, point));
            true
        }

        fn physics_raycast(
            &mut self,
            origin: Vec3,
            dir: Vec3,
            max_dist: f32,
            _mask: u16,
            exclude: u64,
        ) -> Option<crate::host::BgRayHit> {
            self.single_rays += 1;
            if !self.ground || exclude != 1 || dir.y >= -0.5 || origin.y <= 0.0 {
                return None;
            }
            let dist = origin.y / -dir.y;
            (dist <= max_dist).then_some(crate::host::BgRayHit {
                target: 99,
                dist,
                point: origin + dir * dist,
                normal: Vec3::Y,
            })
        }

        fn physics_raycast_batch(
            &mut self,
            queries: [crate::host::BgPhysicsRayQuery; crate::host::BG_PHYSICS_BATCH_RAYS],
        ) -> [Option<crate::host::BgPhysicsRayHit>; crate::host::BG_PHYSICS_BATCH_RAYS] {
            self.batch_calls += 1;
            self.last_queries = queries;
            std::array::from_fn(|i| {
                let query = queries[i];
                let surface_y = self.surface_heights[i]?;
                if !self.ground
                    || query.exclude != 1
                    || query.dir.y >= -0.5
                    || !query.origin.is_finite()
                    || query.max_dist <= 0.0
                    || query.origin.y <= surface_y
                {
                    return None;
                }
                let dir = query.dir.normalize_or_zero();
                let dist = (query.origin.y - surface_y) / -dir.y;
                (dist >= 0.0 && dist <= query.max_dist).then_some(crate::host::BgPhysicsRayHit {
                    target: 99,
                    dist,
                    point: query.origin + dir * dist,
                    normal: self.surface_normals[i],
                    surface: crate::host::BgPhysicsSurface {
                        material: 7,
                        friction: self.surface_frictions[i],
                        restitution: 0.0,
                        vehicle_grip_longitudinal: self.surface_vehicle_grips[i].0,
                        vehicle_grip_lateral: self.surface_vehicle_grips[i].1,
                    },
                })
            })
        }
    }

    #[test]
    fn controller_writes_only_four_contact_patches() {
        let mut host = MockHost::new();
        let result = VehicleController::default()
            .fixed_pre_step(
                &mut host,
                1,
                VehicleInput {
                    throttle: 1.0,
                    brake: 0.0,
                    steer: 0.45,
                },
                1.0 / 60.0,
            )
            .expect("dynamic body");

        assert_eq!(result.grounded_wheels, 4);
        assert_eq!(result.applied_wheels, 4);
        assert_eq!(host.contact_forces.len(), 4);
        assert_eq!(host.forbidden_centre_writes, 0);
        assert_eq!(
            host.batch_calls, 1,
            "four wheels must use one batch request"
        );
        assert_eq!(
            host.single_rays, 0,
            "vehicle solver must not issue four single rays"
        );
        for (force, point) in &host.contact_forces {
            assert!(force.is_finite() && force.length_squared() > 0.0);
            assert!(
                point.y.abs() < 1e-4,
                "force is not at ground contact: {point:?}"
            );
        }
    }

    #[test]
    fn four_wheels_have_independent_contacts_and_travel_limits() {
        let mut controller = VehicleController::default();
        controller.wheels[0].local_position.x -= 0.25;
        controller.wheels[1].radius = 0.40;
        controller.wheels[1].max_compression = 0.18;
        controller.wheels[2].max_droop = 0.10;

        let mut host = MockHost::new();
        host.surface_heights = [Some(0.0), Some(0.14), None, Some(-0.30)];
        host.surface_normals[1] = Vec3::new(0.0, 0.8, 0.6).normalize();
        let result = controller
            .fixed_pre_step(&mut host, 1, VehicleInput::default(), 1.0 / 60.0)
            .expect("valid chassis");

        assert_eq!(host.batch_calls, 1);
        assert_eq!(host.single_rays, 0);
        assert_eq!(result.grounded_wheels, 3);
        assert_eq!(result.applied_wheels, 2);
        assert!(result.wheels[0].grounded);
        assert!(result.wheels[1].grounded);
        assert!(!result.wheels[2].grounded);
        assert!(
            result.wheels[3].grounded,
            "ray hit means geometrically grounded"
        );
        assert!(
            !result.wheels[3].load_bearing,
            "full droop has zero support"
        );
        assert!(result.wheels[2].contact.is_none());
        assert!(
            (result.wheels[2].suspension_length
                - (controller.wheels[2].suspension_rest_length + controller.wheels[2].max_droop))
                .abs()
                < 1e-5,
            "airborne wheel should remain at full droop"
        );
        assert!(
            result.wheels[3].contact.is_some(),
            "ray contact at droop with zero load"
        );
        assert_eq!(result.wheels[3].normal_load, 0.0);
        assert_eq!(result.wheels[3].applied_force, Vec3::ZERO);
        assert!(
            (result.wheels[0].anchor_world.x + 1.15).abs() < 1e-4,
            "per-wheel local mount offset must be used"
        );
        assert!(
            (result.wheels[1].compression - 0.18).abs() < 1e-5,
            "compression must saturate at its wheel-specific bump stop"
        );
        assert!(
            (result.wheels[1].contact.unwrap().normal - host.surface_normals[1]).length() < 1e-5
        );
        for (i, config) in controller.wheels.iter().enumerate() {
            assert_eq!(host.last_queries[i].exclude, 1, "chassis self-filter");
            assert_eq!(host.last_queries[i].mask, u16::MAX);
            assert!(
                (host.last_queries[i].max_dist
                    - (config.radius + config.suspension_rest_length + config.max_droop))
                    .abs()
                    < 1e-5
            );
        }
    }

    #[test]
    fn rotated_chassis_produces_independent_world_ray_origins_and_directions() {
        let mut host = MockHost::new();
        let rotation = Quat::from_rotation_x(0.25) * Quat::from_rotation_y(0.40);
        host.body.forward = rotation * Vec3::NEG_Z;
        host.body.right = rotation * Vec3::X;
        host.body.up = rotation * Vec3::Y;
        let config = VehicleController::default();
        let result = config
            .fixed_pre_step(&mut host, 1, VehicleInput::default(), 1.0 / 60.0)
            .unwrap();
        for (i, wheel) in config.wheels.iter().enumerate() {
            let expected = host.body.position
                + host.body.right * wheel.local_position.x
                + host.body.up * wheel.local_position.y
                - host.body.forward * wheel.local_position.z;
            assert!((result.wheels[i].anchor_world - expected).length() < 1e-5);
            assert!((host.last_queries[i].origin - expected).length() < 1e-5);
            assert!(
                (host.last_queries[i].dir + host.body.up).length() < 1e-5,
                "wheel suspension must follow chassis-local down"
            );
        }
    }

    #[test]
    fn steering_drive_and_brakes_are_per_wheel() {
        let mut controller = VehicleController::default();
        // Isolate independent service brake flags from separate engine drag.
        controller.drivetrain.engine_braking_nm = 0.0;
        controller.wheels[0].driven = false;
        controller.wheels[1].brake = false;
        controller.wheels[2].steer = true;
        let mut host = MockHost::new();

        let drive = controller
            .fixed_pre_step(
                &mut host,
                1,
                VehicleInput {
                    throttle: 1.0,
                    brake: 0.0,
                    steer: 0.5,
                },
                1.0 / 60.0,
            )
            .unwrap();
        assert!(
            drive.wheels[1].steer_angle.abs() > drive.wheels[0].steer_angle.abs(),
            "right-hand turn must steer inner RF wheel more than outer LF wheel"
        );
        assert!(drive.wheels[2].steer_angle.abs() > 0.01);
        assert!(
            !drive.wheels[2].front,
            "rear-steer does not change axle identity"
        );
        assert!(drive.wheels[0].front);
        assert_eq!(drive.wheels[3].steer_angle, 0.0);
        assert!(
            drive.wheels[0].applied_force.dot(Vec3::NEG_Z).abs() < 1e-4,
            "non-driven wheel must not get engine force"
        );
        assert!(drive.wheels[1].applied_force.dot(Vec3::NEG_Z) > 0.0);

        host.contact_forces.clear();
        host.body.linear_velocity = Vec3::NEG_Z * 2.0;
        let braking = controller
            .fixed_pre_step(
                &mut host,
                1,
                VehicleInput {
                    throttle: 0.0,
                    brake: 1.0,
                    steer: 0.0,
                },
                1.0 / 60.0,
            )
            .unwrap();
        // Non-braked wheel has only rolling resistance, not brake force.
        let braked = braking.wheels[0].applied_force.dot(Vec3::Z);
        let non_braked = braking.wheels[1].applied_force.dot(Vec3::Z);
        assert!(braked > non_braked * 5.0, "braking must honor wheel flags");
    }

    #[test]
    fn signed_suspension_damping_clamps_and_unloads() {
        let suspension = Suspension::default();
        let wheel = WheelConfig::default();
        let corner_mass = 6.25;
        let (spring_compress, damper_compress, force_compress) =
            suspension.normal_load(wheel, corner_mass, 0.05, -0.5);
        let (spring_extend, damper_extend, force_extend) =
            suspension.normal_load(wheel, corner_mass, 0.05, 0.5);
        assert!((spring_compress - wheel.spring_rate * 0.05).abs() < 1e-5);
        assert_eq!(spring_compress, spring_extend);
        assert!(damper_compress > 0.0);
        assert!(damper_extend < 0.0);
        assert!(force_compress > force_extend);
        assert_eq!(suspension.normal_load(wheel, corner_mass, 0.0, -5.0).2, 0.0);
        assert_eq!(
            suspension.normal_load(wheel, corner_mass, 0.05, 15.0).2,
            0.0
        );
        let extreme = suspension.normal_load(wheel, corner_mass, 0.40, -10000.0);
        let upper = corner_mass * 9.81 * suspension.max_load_factor;
        assert!((extreme.2 - upper).abs() < 1e-4);
        let extreme_rates = WheelConfig {
            spring_rate: f32::MAX,
            damper_rate: f32::MAX,
            ..wheel
        };
        let runaway = suspension.normal_load(extreme_rates, corner_mass, 0.40, -f32::MAX);
        assert!(runaway.2.is_finite() && runaway.2 <= upper);
    }

    #[test]
    fn landing_and_road_height_step_settle_without_perpetual_oscillation() {
        // Vertical rigid-body integration around the public BgHost wheel
        // controller. All four forces are emitted through ground patches.
        // Ground rises at one corner halfway through the run.
        let controller = VehicleController::default();
        let mut host = MockHost::new();
        let mass = host.body.mass;
        let dt = 1.0 / 120.0;
        let mut height = 1.80_f32;
        let mut velocity = 0.0_f32;
        let mut saw_airborne = false;
        let mut saw_landing = false;
        let mut final_heights = Vec::new();

        for step in 0..1200 {
            if step == 600 {
                host.surface_heights[0] = Some(0.10);
            }
            host.body.position.y = height;
            host.body.linear_velocity = Vec3::Y * velocity;
            host.contact_forces.clear();
            let result = controller
                .fixed_pre_step(&mut host, 1, VehicleInput::default(), dt)
                .unwrap();
            saw_airborne |= result.grounded_wheels == 0;
            saw_landing |= result.grounded_wheels > 0;
            let support: f32 = host.contact_forces.iter().map(|(f, _)| f.y).sum();
            assert!(support.is_finite());
            velocity += (support / mass - 9.81) * dt;
            height += velocity * dt;
            if step >= 1080 {
                final_heights.push(height);
            }
        }

        assert!(
            saw_airborne && saw_landing,
            "vehicle must fall and contact ground"
        );
        assert!(
            velocity.abs() < 0.07,
            "suspension still oscillates: {velocity}"
        );
        let min = final_heights.iter().copied().fold(f32::INFINITY, f32::min);
        let max = final_heights
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(max - min < 0.04, "undamped residual bounce: {}", max - min);
        assert!(
            height > 0.9 && height < 1.3,
            "invalid resting height: {height}"
        );
        assert_eq!(host.forbidden_centre_writes, 0);
        assert_eq!(host.single_rays, 0);
        assert_eq!(host.batch_calls, 1200);
    }

    #[test]
    fn yaw_produces_different_left_and_right_contact_velocities() {
        let mut host = MockHost::new();
        host.body.angular_velocity = Vec3::Y * 2.0;
        let result = VehicleController::default()
            .fixed_pre_step(&mut host, 1, VehicleInput::default(), 1.0 / 60.0)
            .unwrap();
        let lf = result.wheels[0];
        let rf = result.wheels[1];
        // v(point) = v_com + omega cross r. The two sides have opposite
        // longitudinal velocities under pure yaw (the COM has zero velocity).
        assert!((lf.longitudinal_speed + 1.8).abs() < 1e-4);
        assert!((rf.longitudinal_speed - 1.8).abs() < 1e-4);
        assert!((lf.chassis_contact_velocity - rf.chassis_contact_velocity).length() > 3.0);
        assert!((lf.relative_velocity - lf.chassis_contact_velocity).length() < 1e-5);
        assert!(lf.slip_angle.abs() > 0.1);
        assert!((lf.slip_angle - rf.slip_angle).abs() < 1e-5);
        assert_eq!(host.batch_calls, 1);
        assert_eq!(host.single_rays, 0);
    }

    #[test]
    fn moving_and_rotating_platform_velocities_are_subtracted_per_wheel() {
        let controller = VehicleController::default();
        let mut host = MockHost::new();
        host.body.linear_velocity = Vec3::NEG_Z * 4.0;
        let static_ground = controller
            .fixed_pre_step(&mut host, 1, VehicleInput::default(), 1.0 / 60.0)
            .unwrap();
        host.platform_velocity = Vec3::NEG_Z * 2.5;
        let translated_ground = controller
            .fixed_pre_step(&mut host, 1, VehicleInput::default(), 1.0 / 60.0)
            .unwrap();
        for index in 0..WHEEL_COUNT {
            let stationary = static_ground.wheels[index];
            let moving = translated_ground.wheels[index];
            assert!(
                (moving.longitudinal_speed - (stationary.longitudinal_speed - 2.5)).abs() < 1e-4
            );
            assert!((moving.surface_velocity - host.platform_velocity).length() < 1e-5);
            assert!(
                (moving.chassis_contact_velocity - stationary.chassis_contact_velocity).length()
                    < 1e-5
            );
        }
        host.platform_angular_velocity = Vec3::Y;
        let rotating_ground = controller
            .fixed_pre_step(&mut host, 1, VehicleInput::default(), 1.0 / 60.0)
            .unwrap();
        assert!(
            rotating_ground.wheels[0].longitudinal_speed
                > rotating_ground.wheels[1].longitudinal_speed + 1.0,
            "platform omega cross contact offset must differ between sides"
        );
    }

    #[test]
    fn brush_curve_skids_and_combined_slip_stays_within_friction_circle() {
        let tire = TireModel::default();
        let limit = tire.friction_limit(100.0, 0.75);
        assert!((limit - 86.25).abs() < 1e-4);
        assert_eq!(tire.friction_limit(100.0, 0.0), 0.0);
        assert_eq!(tire.forces(1.0, 1.0, 0.0), (0.0, 0.0));
        let (fx_peak, _) = tire.forces(tire.peak_slip_ratio, 0.0, limit);
        let (fx_slide, _) = tire.forces(5.0, 0.0, limit);
        assert!((fx_peak - limit).abs() < 1e-4, "peak must reach mu * Fz");
        assert!(
            fx_slide < fx_peak && fx_slide > fx_peak * 0.6,
            "high slip should retain sliding friction but lose peak grip"
        );
        let (fx, fy) = tire.forces(tire.peak_slip_ratio, tire.peak_slip_angle, limit);
        assert!((fx * fx + fy * fy).sqrt() <= limit + 1e-4);
        assert!(
            fx.abs() < limit && fy.abs() < limit,
            "combined slip trades Fx against Fy"
        );
        assert!(tire.forces(-0.2, 0.0, limit).0 < 0.0);
        assert!(tire.forces(0.0, 0.2, limit).1 < 0.0);
        assert_eq!(tire.forces(0.0, 0.0, limit), (0.0, 0.0));
    }

    #[test]
    fn material_friction_controls_each_wheel_grip_without_fallback() {
        let mut host = MockHost::new();
        host.surface_frictions = [0.0, 0.12, 0.5, 1.0];
        let result = VehicleController::default()
            .fixed_pre_step(
                &mut host,
                1,
                VehicleInput {
                    throttle: 1.0,
                    brake: 0.0,
                    steer: 0.0,
                },
                1.0 / 60.0,
            )
            .unwrap();
        assert_eq!(result.grounded_wheels, 4);
        assert_eq!(result.applied_wheels, 4);
        assert_eq!(result.wheels[0].friction_limit, 0.0);
        assert_eq!(result.wheels[0].tire_fx, 0.0);
        assert!(result.wheels[1].friction_limit < result.wheels[2].friction_limit);
        assert!(result.wheels[2].friction_limit < result.wheels[3].friction_limit);
        for wheel in &result.wheels {
            let demand = (wheel.tire_fx * wheel.tire_fx + wheel.tire_fy * wheel.tire_fy).sqrt();
            assert!(
                demand <= wheel.friction_limit + 1e-5,
                "wheel {} exceeded mu * Fz",
                wheel.index
            );
            assert!(wheel.applied_force.is_finite());
        }
    }

    #[test]
    fn driven_wheels_spin_and_skid_instead_of_instantaneous_chassis_force() {
        let mut host = MockHost::new();
        let mut dynamics = VehicleWheelDynamics::default();
        let controller = VehicleController::default();
        let input = VehicleInput {
            throttle: 1.0,
            brake: 0.0,
            steer: 0.0,
        };
        host.ground = false;
        for _ in 0..15 {
            let result = controller
                .fixed_pre_step_with_dynamics(&mut host, 1, input, 1.0 / 60.0, &mut dynamics)
                .unwrap();
            assert_eq!(result.applied_wheels, 0);
        }
        assert!(
            dynamics.angular_speeds[0] > 1.0,
            "engine spins airborne wheels"
        );
        host.ground = true;
        host.surface_frictions = [0.08; WHEEL_COUNT];
        let result = controller
            .fixed_pre_step_with_dynamics(&mut host, 1, input, 1.0 / 60.0, &mut dynamics)
            .unwrap();
        assert_eq!(result.applied_wheels, 4);
        assert!(
            result.wheels[0].slip_ratio > 0.5,
            "wheelspin must produce slip"
        );
        assert!(result.wheels[0].tire_fx > 0.0);
        assert!(result.wheels[0].tire_fx < result.wheels[0].normal_load * 0.1);
        assert_eq!(host.forbidden_centre_writes, 0);
    }

    #[test]
    fn braking_changes_wheel_rotation_and_generates_negative_longitudinal_slip() {
        let controller = VehicleController::default();
        let mut host = MockHost::new();
        host.body.linear_velocity = Vec3::NEG_Z * 5.0;
        let mut dynamics = VehicleWheelDynamics::default();
        let dt = 1.0 / 60.0;
        let coasting = controller
            .fixed_pre_step_with_dynamics(&mut host, 1, VehicleInput::default(), dt, &mut dynamics)
            .unwrap();
        let initial_omega = coasting.wheels[0].angular_speed;
        let braking = controller
            .fixed_pre_step_with_dynamics(
                &mut host,
                1,
                VehicleInput {
                    throttle: 0.0,
                    brake: 1.0,
                    steer: 0.0,
                },
                dt,
                &mut dynamics,
            )
            .unwrap();
        assert!(
            braking.wheels[0].slip_ratio < -0.05,
            "braking must slip/lock the wheel"
        );
        assert!(
            braking.wheels[0].tire_fx < 0.0,
            "braking force opposes motion"
        );
        assert!(braking.wheels[0].angular_speed < initial_omega);
    }

    #[test]
    fn steered_tire_forces_turn_chassis_through_patches_not_direct_torque() {
        let controller = VehicleController::default();
        let mut host = MockHost::new();
        host.body.linear_velocity = Vec3::NEG_Z * 5.0;
        let result = controller
            .fixed_pre_step(
                &mut host,
                1,
                VehicleInput {
                    throttle: 0.0,
                    brake: 0.0,
                    steer: 0.65,
                },
                1.0 / 60.0,
            )
            .unwrap();
        assert_eq!(result.applied_wheels, 4);
        assert!(result.wheels[0].slip_angle.abs() > 0.01);
        assert!(result.wheels[1].slip_angle.abs() > 0.01);
        assert!(result.wheels[0].tire_fy.abs() > 0.01);
        // Friction-limited tire forces at front wheel offsets must create
        // a real steering moment instead of calling physics_apply_torque.
        let yaw_moment: f32 = host
            .contact_forces
            .iter()
            .map(|(force, point)| (*point - host.body.position).cross(*force).y)
            .sum();
        assert!(
            yaw_moment.abs() > 0.5,
            "turning moment must come from tire patches"
        );
        assert_eq!(host.forbidden_centre_writes, 0);
        for wheel in &result.wheels {
            let tire_load = (wheel.tire_fx * wheel.tire_fx + wheel.tire_fy * wheel.tire_fy).sqrt();
            assert!(tire_load <= wheel.friction_limit + 1e-4);
        }
    }

    #[test]
    fn persistent_spin_resets_if_behavior_node_changes_target() {
        let mut host = MockHost::new();
        let mut dynamics = VehicleWheelDynamics {
            entity: 42,
            angular_speeds: [200.0; WHEEL_COUNT],
            slip_ratios: [1.0; WHEEL_COUNT],
            initialized: [true; WHEEL_COUNT],
            last_radii: [0.3; WHEEL_COUNT],
            ..VehicleWheelDynamics::default()
        };
        let result = VehicleController::default()
            .fixed_pre_step_with_dynamics(
                &mut host,
                1,
                VehicleInput::default(),
                1.0 / 60.0,
                &mut dynamics,
            )
            .unwrap();
        assert_eq!(dynamics.entity, 1);
        for wheel in &result.wheels {
            assert!(
                wheel.slip_ratio.abs() < 1e-5,
                "old vehicle spin leaked into new target"
            );
            assert!(wheel.angular_speed.abs() < 1e-5);
        }
    }

    #[test]
    fn high_speed_steering_limits_commanded_lateral_acceleration() {
        let steer = Steering::default();
        let wheelbase = 2.3;
        assert!(
            (steer.central_angle(1.0, 0.0, wheelbase).abs() - steer.max_angle(0.0)).abs() < 1e-6,
            "parking manoeuvres must retain the full steering range"
        );
        for speed in [6.0_f32, 12.0, 25.0] {
            let angle = steer.central_angle(1.0, speed, wheelbase).abs();
            let requested_lateral_accel = speed * speed * angle.tan() / wheelbase;
            assert!(
                requested_lateral_accel <= steer.max_lateral_accel + 1e-4,
                "{speed} m/s steering demands {requested_lateral_accel} m/s²"
            );
            assert!(
                (steer.central_angle(-1.0, -speed, wheelbase) - angle).abs() < 1e-6,
                "reverse and opposite steering must use the same physical limit"
            );
        }
        let unrestricted = Steering {
            max_lateral_accel: 0.0,
            ..steer
        };
        assert!(
            unrestricted.central_angle(1.0, 25.0, wheelbase).abs()
                > steer.central_angle(1.0, 25.0, wheelbase).abs(),
            "a drift setup must be able to disable the speed-based curvature cap"
        );
    }

    #[test]
    fn full_vehicle_step_respects_high_speed_steering_limit() {
        let controller = VehicleController::default();
        let mut host = MockHost::new();
        host.body.linear_velocity = Vec3::NEG_Z * 20.0;
        let mut dynamics = VehicleWheelDynamics {
            entity: 1,
            steer_input: 1.0,
            ..VehicleWheelDynamics::default()
        };
        let result = controller
            .fixed_pre_step_with_dynamics(
                &mut host,
                1,
                VehicleInput {
                    steer: 1.0,
                    ..VehicleInput::default()
                },
                1.0 / 60.0,
                &mut dynamics,
            )
            .unwrap();
        let wheelbase = 2.3;
        let angle_cap = (controller.steering.max_lateral_accel * wheelbase / 400.0).atan();
        assert!(
            result.wheels[1].steer_angle.abs() <= angle_cap + 1e-5,
            "inside-wheel Ackermann steering must obey the grip-aware cap"
        );
        assert!(result.wheels[0].tire_fy.abs() > 0.0);
        assert!(result.wheels[1].tire_fy.abs() > 0.0);
        assert_eq!(host.forbidden_centre_writes, 0);
    }

    #[test]
    fn ackermann_inner_outer_angles_reverse_with_turn_direction() {
        let steer = Steering::default();
        let lf = Vec3::new(-0.9, 0.15, -1.15);
        let rf = Vec3::new(0.9, 0.15, -1.15);
        let right_l = steer.wheel_angle(-0.45, lf, -1.15, 1.15, -0.9, 0.9);
        let right_r = steer.wheel_angle(-0.45, rf, -1.15, 1.15, -0.9, 0.9);
        assert!(right_r.abs() > right_l.abs(), "inside wheel must turn more");
        assert!(right_l < 0.0 && right_r < 0.0);
        let left_l = steer.wheel_angle(0.45, lf, -1.15, 1.15, -0.9, 0.9);
        let left_r = steer.wheel_angle(0.45, rf, -1.15, 1.15, -0.9, 0.9);
        assert!(
            left_l.abs() > left_r.abs(),
            "left wheel is inside in left turn"
        );
        assert!(left_l > 0.0 && left_r > 0.0);
        assert_eq!(steer.wheel_angle(0.0, lf, -1.15, 1.15, -0.9, 0.9), 0.0);
    }

    #[test]
    fn steering_is_smoothed_returns_to_center_and_tapers_with_speed() {
        let steer = Steering::default();
        assert!(steer.max_angle(0.0) > steer.max_angle(18.0));
        assert!(steer.max_angle(18.0) > steer.max_angle(60.0));
        assert!(steer.max_angle(60.0) >= steer.min_angle_rad);
        let dt = 1.0 / 60.0;
        let mut current = 0.0;
        let first = steer.filtered_input(current, 1.0, dt);
        assert!(first > 0.0 && first < 1.0);
        for _ in 0..60 {
            current = steer.filtered_input(current, 1.0, dt);
        }
        assert!((current - 1.0).abs() < 1e-5);
        for _ in 0..60 {
            current = steer.filtered_input(current, 0.0, dt);
        }
        assert_eq!(current, 0.0, "return to center must converge to zero");
        // No steering torque is written directly to the Rigidbody; an input
        // changes only the tire basis in the solver.
        let mut host = MockHost::new();
        host.body.linear_velocity = Vec3::NEG_Z * 3.0;
        let mut dyn_state = VehicleWheelDynamics::default();
        let result = VehicleController::default()
            .fixed_pre_step_with_dynamics(
                &mut host,
                1,
                VehicleInput {
                    throttle: 0.0,
                    brake: 0.0,
                    steer: 1.0,
                },
                dt,
                &mut dyn_state,
            )
            .unwrap();
        assert!(result.wheels[0].steer_angle < 0.0);
        assert!(result.wheels[1].steer_angle < result.wheels[0].steer_angle);
        assert!(result.wheels[0].tire_fy.abs() > 0.0);
        assert_eq!(host.forbidden_centre_writes, 0);
    }

    #[test]
    fn torque_curve_idle_peak_redline_and_gear_speed_dependence() {
        let engine = Drivetrain::default();
        let peak = engine.torque_at_rpm(engine.peak_torque_rpm);
        assert!((peak - engine.peak_torque_nm).abs() < 1e-5);
        assert!(engine.torque_at_rpm(engine.idle_rpm) < peak);
        assert!(engine.torque_at_rpm(engine.redline_rpm - 10.0) < peak);
        assert_eq!(engine.torque_at_rpm(engine.redline_rpm), 0.0);
        assert_eq!(engine.torque_at_rpm(engine.redline_rpm + 1000.0), 0.0);
        assert!(engine.ratio(TransmissionGear::Reverse) < 0.0);
        assert_eq!(engine.ratio(TransmissionGear::Neutral), 0.0);
        assert!(
            engine.ratio(TransmissionGear::Forward1) > engine.ratio(TransmissionGear::Forward5)
        );
        // Mechanical redline speed = circumference * wheel revolutions/s.
        let speed_at_redline = |gear: TransmissionGear, radius: f32| {
            (engine.redline_rpm / engine.ratio(gear).abs()) * std::f32::consts::TAU * radius / 60.0
        };
        let first = speed_at_redline(TransmissionGear::Forward1, 0.3);
        let fifth = speed_at_redline(TransmissionGear::Forward5, 0.3);
        assert!(first > 5.0 && first < fifth);
        assert!((speed_at_redline(TransmissionGear::Forward1, 0.6) - 2.0 * first).abs() < 1e-4);
    }

    #[test]
    fn automatic_upshift_downshift_hysteresis_and_clutch_disengagement() {
        let engine = Drivetrain::default();
        let configs = VehicleController::default().wheels;
        let mut dyn_state = VehicleWheelDynamics {
            gear: TransmissionGear::Forward1,
            engine_rpm: 6000.0,
            throttle_applied: 1.0,
            angular_speeds: [52.0; WHEEL_COUNT],
            initialized: [true; WHEEL_COUNT],
            ..Default::default()
        };
        let first = engine.step(
            &configs,
            &mut dyn_state,
            VehicleInput {
                throttle: 1.0,
                brake: 0.0,
                steer: 0.0,
            },
            12.0,
            1.0 / 60.0,
        );
        assert_eq!(dyn_state.gear, TransmissionGear::Forward2);
        assert!(dyn_state.shift_remaining > 0.0);
        assert_eq!(
            first.wheel_torque, 0.0,
            "clutch must disengage during shift"
        );
        for _ in 0..6 {
            let _ = engine.step(
                &configs,
                &mut dyn_state,
                VehicleInput {
                    throttle: 1.0,
                    brake: 0.0,
                    steer: 0.0,
                },
                12.0,
                1.0 / 60.0,
            );
            assert_eq!(
                dyn_state.gear,
                TransmissionGear::Forward2,
                "hysteresis must not change gears during shift timeout"
            );
        }
        assert!(engine.upshift_rpm > engine.downshift_rpm);
        let mut down = VehicleWheelDynamics {
            gear: TransmissionGear::Forward3,
            engine_rpm: 1000.0,
            angular_speeds: [4.0; WHEEL_COUNT],
            ..Default::default()
        };
        let _ = engine.step(
            &configs,
            &mut down,
            VehicleInput::default(),
            1.0,
            1.0 / 60.0,
        );
        assert_eq!(down.gear, TransmissionGear::Forward2);
        assert!(down.shift_remaining > 0.0);
    }

    #[test]
    fn reverse_neutral_and_direction_interlock() {
        let engine = Drivetrain::default();
        let configs = VehicleController::default().wheels;
        let mut dyn_state = VehicleWheelDynamics::default();
        let gas_back = VehicleInput {
            throttle: -1.0,
            brake: 0.0,
            steer: 0.0,
        };

        let guarded = engine.step(&configs, &mut dyn_state, gas_back, 8.0, 1.0 / 60.0);
        assert_eq!(dyn_state.gear, TransmissionGear::Forward1);
        assert_eq!(guarded.wheel_torque, 0.0);
        assert!(guarded.brake_override > 0.0);

        let _ = engine.step(&configs, &mut dyn_state, gas_back, 0.0, 1.0 / 60.0);
        assert_eq!(dyn_state.gear, TransmissionGear::Reverse);
        let mut reverse_torque = 0.0;
        for _ in 0..35 {
            reverse_torque = engine
                .step(&configs, &mut dyn_state, gas_back, 0.0, 1.0 / 60.0)
                .wheel_torque;
        }
        assert!(
            reverse_torque < 0.0,
            "reverse gear must deliver negative wheel torque"
        );
        dyn_state.selector = GearSelector::Neutral;
        let neutral = engine.step(
            &configs,
            &mut dyn_state,
            VehicleInput {
                throttle: 1.0,
                brake: 0.0,
                steer: 0.0,
            },
            0.0,
            1.0 / 60.0,
        );
        assert_eq!(dyn_state.gear, TransmissionGear::Neutral);
        assert_eq!(neutral.gear_ratio, 0.0);
        assert_eq!(
            neutral.wheel_torque, 0.0,
            "neutral must never transmit motor torque"
        );

        // Explicit Reverse acts as a gear selection. The pedal controls
        // engine torque by magnitude; it need not remain negative.
        let mut manual_reverse = VehicleWheelDynamics {
            selector: GearSelector::Reverse,
            gear: TransmissionGear::Reverse,
            engine_rpm: engine.idle_rpm,
            ..Default::default()
        };
        let mut manual_torque = 0.0;
        for _ in 0..30 {
            manual_torque = engine
                .step(
                    &configs,
                    &mut manual_reverse,
                    VehicleInput {
                        throttle: 1.0,
                        brake: 0.0,
                        steer: 0.0,
                    },
                    0.0,
                    1.0 / 60.0,
                )
                .wheel_torque;
        }
        assert!(manual_torque < 0.0, "manual R should accept positive pedal");
    }

    #[test]
    fn higher_gear_reduces_wheel_torque_at_same_engine_rpm() {
        let engine = Drivetrain::default();
        let configs = VehicleController::default().wheels;
        let source = VehicleWheelDynamics {
            engine_rpm: engine.peak_torque_rpm,
            throttle_applied: 1.0,
            angular_speeds: [30.0; WHEEL_COUNT],
            shift_remaining: 0.0,
            ..Default::default()
        };
        let mut first = VehicleWheelDynamics {
            gear: TransmissionGear::Forward1,
            ..source
        };
        let mut fifth = VehicleWheelDynamics {
            gear: TransmissionGear::Forward5,
            ..source
        };
        let input = VehicleInput {
            throttle: 1.0,
            brake: 0.0,
            steer: 0.0,
        };
        let low = engine.step(&configs, &mut first, input, 8.0, 1.0 / 120.0);
        let high = engine.step(&configs, &mut fifth, input, 8.0, 1.0 / 120.0);
        assert!(low.wheel_torque > high.wheel_torque);
        assert!(high.wheel_torque > 0.0);
    }

    #[test]
    fn initial_behavior_target_preserves_explicit_gear_selector() {
        let controller = VehicleController::default();
        let mut host = MockHost::new();
        let mut dynamics = VehicleWheelDynamics {
            entity: 0,
            selector: GearSelector::Neutral,
            ..Default::default()
        };
        let result = controller
            .fixed_pre_step_with_dynamics(
                &mut host,
                1,
                VehicleInput {
                    throttle: 1.0,
                    brake: 0.0,
                    steer: 0.0,
                },
                1.0 / 60.0,
                &mut dynamics,
            )
            .unwrap();
        assert_eq!(dynamics.selector, GearSelector::Neutral);
        assert_eq!(result.gear, TransmissionGear::Neutral);
        assert_eq!(result.gear_ratio, 0.0);
        assert_eq!(result.wheels[0].drive_torque, 0.0);
        assert_eq!(dynamics.entity, 1);
    }

    #[test]
    fn full_solver_acceleration_responds_to_gear_ratio_and_clutch_efficiency() {
        let input = VehicleInput {
            throttle: 1.0,
            brake: 0.0,
            steer: 0.0,
        };
        let standard = VehicleController::default();
        let mut tall_gear = standard;
        tall_gear.drivetrain.final_drive = 1.2;
        let mut disconnected = standard;
        disconnected.drivetrain.efficiency = 0.0;

        let mut host_a = MockHost::new();
        let mut host_b = MockHost::new();
        let mut host_c = MockHost::new();
        let a = standard
            .fixed_pre_step(&mut host_a, 1, input, 1.0 / 60.0)
            .unwrap();
        let b = tall_gear
            .fixed_pre_step(&mut host_b, 1, input, 1.0 / 60.0)
            .unwrap();
        let c = disconnected
            .fixed_pre_step(&mut host_c, 1, input, 1.0 / 60.0)
            .unwrap();

        assert!(a.wheels[0].drive_torque > b.wheels[0].drive_torque);
        assert!(b.wheels[0].drive_torque > 0.0);
        assert_eq!(c.wheels[0].drive_torque, 0.0);
        assert!(a.wheels[0].tire_fx > b.wheels[0].tire_fx);
        assert!(b.wheels[0].tire_fx > 0.0);
        assert_eq!(c.wheels[0].tire_fx, 0.0);
        assert!(a.engine_rpm >= standard.drivetrain.idle_rpm);
        assert!(a.engine_torque > 0.0);
        assert_eq!(host_a.forbidden_centre_writes, 0);
        assert_eq!(host_b.forbidden_centre_writes, 0);
        assert_eq!(host_c.forbidden_centre_writes, 0);
    }

    #[test]
    fn fwd_rwd_awd_and_front_split_use_different_driven_wheels() {
        let input = VehicleInput {
            throttle: 1.0,
            brake: 0.0,
            steer: 0.0,
        };
        let dt = 1.0 / 60.0;
        let mut controller = VehicleController::default();
        controller.drivetrain.drive_layout = DriveLayout::Fwd;
        let fwd = controller
            .fixed_pre_step(&mut MockHost::new(), 1, input, dt)
            .unwrap();
        assert!(fwd.wheels[0].drive_torque > 0.0);
        assert!(fwd.wheels[1].drive_torque > 0.0);
        assert_eq!(fwd.wheels[2].drive_torque, 0.0);
        assert_eq!(fwd.wheels[3].drive_torque, 0.0);

        controller.drivetrain.drive_layout = DriveLayout::Rwd;
        let rwd = controller
            .fixed_pre_step(&mut MockHost::new(), 1, input, dt)
            .unwrap();
        assert_eq!(rwd.wheels[0].drive_torque, 0.0);
        assert_eq!(rwd.wheels[1].drive_torque, 0.0);
        assert!(rwd.wheels[2].drive_torque > 0.0);
        assert!(rwd.wheels[3].drive_torque > 0.0);

        controller.drivetrain.drive_layout = DriveLayout::Awd;
        controller.drivetrain.awd_front_split = 0.8;
        let awd = controller
            .fixed_pre_step(&mut MockHost::new(), 1, input, dt)
            .unwrap();
        assert!(awd.wheels.iter().all(|w| w.drive_torque > 0.0));
        assert!(awd.wheels[0].drive_torque > awd.wheels[2].drive_torque * 2.0);
        assert_eq!(awd.wheels[0].drive_torque, awd.wheels[1].drive_torque);
        assert_eq!(awd.wheels[2].drive_torque, awd.wheels[3].drive_torque);

        controller.drivetrain.awd_front_split = 1.0;
        let front_only = controller
            .fixed_pre_step(&mut MockHost::new(), 1, input, dt)
            .unwrap();
        assert!(front_only.wheels[0].drive_torque > 0.0);
        assert_eq!(front_only.wheels[2].drive_torque, 0.0);
        controller.drivetrain.awd_front_split = 0.0;
        let rear_only = controller
            .fixed_pre_step(&mut MockHost::new(), 1, input, dt)
            .unwrap();
        assert_eq!(rear_only.wheels[0].drive_torque, 0.0);
        assert!(rear_only.wheels[2].drive_torque > 0.0);
    }

    #[test]
    fn open_diff_loses_traction_on_lifted_wheel_lsd_recovers_it() {
        let mut controller = VehicleController::default();
        controller.drivetrain.drive_layout = DriveLayout::Rwd;
        let input = VehicleInput {
            throttle: 1.0,
            brake: 0.0,
            steer: 0.0,
        };
        let mut open_host = MockHost::new();
        // One rear wheel cannot generate a contact reaction at all.
        open_host.surface_heights[2] = None;
        let open = controller
            .fixed_pre_step(&mut open_host, 1, input, 1.0 / 60.0)
            .unwrap();
        assert!(!open.wheels[2].load_bearing);
        assert!(open.wheels[3].load_bearing);
        assert!(open.wheels[2].drive_torque > 0.0);
        assert_eq!(open.wheels[2].drive_torque, open.wheels[3].drive_torque);
        assert!(open.wheels[3].drive_torque <= 3.001);

        controller.drivetrain.differential = DifferentialMode::LimitedSlip;
        let mut lsd_host = MockHost::new();
        lsd_host.surface_heights[2] = None;
        let lsd = controller
            .fixed_pre_step(&mut lsd_host, 1, input, 1.0 / 60.0)
            .unwrap();
        assert!(lsd.wheels[3].drive_torque > open.wheels[3].drive_torque * 2.0);
        assert!(lsd.wheels[3].tire_fx > open.wheels[3].tire_fx);
        assert_eq!(lsd.wheels[2].applied_force, Vec3::ZERO);
        assert_eq!(lsd_host.forbidden_centre_writes, 0);

        // Independent AWD axles keep front traction even if one rear wheel
        // is unloaded; RWD relies exclusively on the compromised rear axle.
        controller.drivetrain.drive_layout = DriveLayout::Awd;
        controller.drivetrain.differential = DifferentialMode::Open;
        let mut awd_host = MockHost::new();
        awd_host.surface_heights[2] = None;
        let awd = controller
            .fixed_pre_step(&mut awd_host, 1, input, 1.0 / 60.0)
            .unwrap();
        assert!(awd.wheels[0].drive_torque > 0.0);
        assert!(awd.wheels[1].drive_torque > 0.0);
        assert!(
            awd.wheels.iter().map(|w| w.drive_torque.abs()).sum::<f32>()
                > open
                    .wheels
                    .iter()
                    .map(|w| w.drive_torque.abs())
                    .sum::<f32>()
        );
    }

    #[test]
    fn split_mu_reduces_open_axle_torque_and_lsd_biases_grippy_side() {
        let input = VehicleInput {
            throttle: 1.0,
            brake: 0.0,
            steer: 0.0,
        };
        let mut controller = VehicleController::default();
        controller.drivetrain.drive_layout = DriveLayout::Rwd;
        let mut host_open = MockHost::new();
        host_open.surface_frictions[2] = 0.05;
        let open = controller
            .fixed_pre_step(&mut host_open, 1, input, 1.0 / 60.0)
            .unwrap();
        assert!(open.wheels[2].friction_limit < open.wheels[3].friction_limit);
        assert_eq!(open.wheels[2].drive_torque, open.wheels[3].drive_torque);

        controller.drivetrain.differential = DifferentialMode::LimitedSlip;
        let mut host_lsd = MockHost::new();
        host_lsd.surface_frictions[2] = 0.05;
        let lsd = controller
            .fixed_pre_step(&mut host_lsd, 1, input, 1.0 / 60.0)
            .unwrap();
        assert!(lsd.wheels[3].drive_torque > open.wheels[3].drive_torque);
        assert!(lsd.wheels[3].drive_torque > lsd.wheels[2].drive_torque);
        assert!(lsd.wheels[3].tire_fx > open.wheels[3].tire_fx);
        for wheel in &lsd.wheels {
            assert!(wheel.tire_fx.is_finite());
            assert!(wheel.tire_fx.abs() <= wheel.friction_limit + 1e-4);
        }
    }

    #[test]
    fn lsd_uses_previous_wheel_speed_and_slip_when_biasing_torque() {
        let mut controller = VehicleController::default();
        controller.drivetrain.drive_layout = DriveLayout::Rwd;
        let sample = controller
            .fixed_pre_step(&mut MockHost::new(), 1, VehicleInput::default(), 1.0 / 60.0)
            .unwrap();
        let mut dynamics = VehicleWheelDynamics::default();
        dynamics.angular_speeds[2] = 80.0;
        dynamics.slip_ratios[2] = 3.0;
        controller.drivetrain.differential = DifferentialMode::LimitedSlip;
        let lsd = controller.drivetrain.distribute_torque(
            &controller.wheels,
            &sample.wheels,
            controller.tire_model,
            &dynamics,
            20.0,
        );
        assert_eq!(lsd[0], 0.0);
        assert_eq!(lsd[1], 0.0);
        assert!(
            lsd[3] > lsd[2],
            "fast/slipping left wheel must lose torque bias"
        );

        controller.drivetrain.differential = DifferentialMode::Open;
        let open = controller.drivetrain.distribute_torque(
            &controller.wheels,
            &sample.wheels,
            controller.tire_model,
            &dynamics,
            20.0,
        );
        assert_eq!(open[2], open[3], "open axle cannot bias torque");

        controller.drivetrain.differential = DifferentialMode::LimitedSlip;
        let reverse = controller.drivetrain.distribute_torque(
            &controller.wheels,
            &sample.wheels,
            controller.tire_model,
            &dynamics,
            -20.0,
        );
        assert!(reverse[2] < 0.0 && reverse[3] < 0.0);
        assert!((reverse[2] + lsd[2]).abs() < 1e-5);
        assert!((reverse[3] + lsd[3]).abs() < 1e-5);
    }

    #[test]
    fn locked_differential_couples_airborne_and_grounded_rotors() {
        let mut controller = VehicleController::default();
        controller.drivetrain.drive_layout = DriveLayout::Rwd;
        controller.assist.tcs_enabled = false;
        let input = VehicleInput {
            throttle: 1.0,
            brake: 0.0,
            steer: 0.0,
        };
        let dt = 1.0 / 60.0;
        let mut open_host = MockHost::new();
        open_host.surface_heights[2] = None;
        let open = controller
            .fixed_pre_step(&mut open_host, 1, input, dt)
            .unwrap();
        controller.drivetrain.differential = DifferentialMode::Locked;
        let mut host = MockHost::new();
        host.surface_heights[2] = None;
        let mut dynamics = VehicleWheelDynamics::default();
        let mut result = controller
            .fixed_pre_step_with_dynamics(&mut host, 1, input, dt, &mut dynamics)
            .unwrap();
        assert_eq!(
            result.wheels[2].angular_velocity,
            result.wheels[3].angular_velocity
        );
        assert!(result.wheels[3].drive_torque > open.wheels[3].drive_torque);
        for _ in 0..30 {
            result = controller
                .fixed_pre_step_with_dynamics(&mut host, 1, input, dt, &mut dynamics)
                .unwrap();
            assert_eq!(
                result.wheels[2].angular_velocity,
                result.wheels[3].angular_velocity
            );
        }
        assert!(!result.wheels[2].load_bearing);
        assert_eq!(result.wheels[2].applied_force, Vec3::ZERO);
        assert!(result.wheels[3].tire_fx > 0.0);
    }

    #[test]
    fn unavailable_drivetrain_commands_do_not_change_state() {
        let mut config = VehicleController::default();
        config.drivetrain.drive_layout = DriveLayout::Fwd;
        config.wheels[0].driven = false;
        config.wheels[1].driven = false;
        config.brakes.handbrake_force = 0.0;
        let mut controls = DrivetrainControls::default();
        let mut dynamics = VehicleWheelDynamics::default();
        for command in [
            DrivetrainCommand::ToggleAwd,
            DrivetrainCommand::ToggleDiffLock,
            DrivetrainCommand::ToggleParkingBrake,
            DrivetrainCommand::SelectGear(TransmissionGear::Reverse),
        ] {
            controls.apply(command, &config, &mut dynamics);
        }
        let effective = controls.effective(config);
        assert_eq!(effective.drivetrain.drive_layout, DriveLayout::Fwd);
        assert_eq!(effective.drivetrain.differential, DifferentialMode::Open);
        assert!(!controls.parking_brake);
        assert_eq!(dynamics.selector, GearSelector::Automatic);
    }

    #[test]
    fn drivetrain_controls_keep_authored_configuration_and_independent_state() {
        let config = VehicleController::default();
        let mut controls = DrivetrainControls::default();
        let mut dynamics = VehicleWheelDynamics::default();
        controls.apply(DrivetrainCommand::ToggleAwd, &config, &mut dynamics);
        assert_eq!(
            controls.effective(config).drivetrain.drive_layout,
            DriveLayout::Rwd
        );
        controls.apply(DrivetrainCommand::ToggleAwd, &config, &mut dynamics);
        assert_eq!(
            controls.effective(config).drivetrain.drive_layout,
            DriveLayout::Awd
        );
        controls.apply(DrivetrainCommand::ToggleDiffLock, &config, &mut dynamics);
        controls.apply(
            DrivetrainCommand::ToggleParkingBrake,
            &config,
            &mut dynamics,
        );
        controls.apply(
            DrivetrainCommand::SelectGear(TransmissionGear::Neutral),
            &config,
            &mut dynamics,
        );
        assert!(controls.parking_brake);
        assert_eq!(dynamics.requested_gear, TransmissionGear::Neutral);
        assert_eq!(dynamics.selector, GearSelector::Manual);
        assert_eq!(config.drivetrain.differential, DifferentialMode::Open);
        assert_eq!(
            controls.effective(config).drivetrain.differential,
            DifferentialMode::Locked
        );
        controls.apply(DrivetrainCommand::ToggleDiffLock, &config, &mut dynamics);
        assert_eq!(
            controls.effective(config).drivetrain.differential,
            DifferentialMode::Open
        );
        assert!(!DrivetrainControls::default().parking_brake);
    }

    #[test]
    fn wheel_rotation_integrates_in_air_and_is_reset_on_target_change() {
        let controller = VehicleController::default();
        let mut host = MockHost::new();
        host.ground = false;
        let mut dynamics = VehicleWheelDynamics::default();
        let input = VehicleInput {
            throttle: 1.0,
            brake: 0.0,
            steer: 0.0,
        };
        let dt = 1.0 / 60.0;
        let first = controller
            .fixed_pre_step_with_dynamics(&mut host, 1, input, dt, &mut dynamics)
            .unwrap();
        let second = controller
            .fixed_pre_step_with_dynamics(&mut host, 1, input, dt, &mut dynamics)
            .unwrap();
        for index in 0..WHEEL_COUNT {
            let a = first.wheels[index];
            let b = second.wheels[index];
            assert_eq!(b.angular_velocity, b.angular_speed);
            assert!(b.angular_velocity > a.angular_velocity);
            let expected =
                (a.rotation_angle + b.angular_velocity * dt).rem_euclid(std::f32::consts::TAU);
            assert!((b.rotation_angle - expected).abs() < 1e-5);
            assert_eq!(b.rotation_angle, dynamics.rotation_angles[index]);
            assert!(b.rotation_angle >= 0.0 && b.rotation_angle < std::f32::consts::TAU);
        }

        // A new target must not inherit the previous rotor angle.
        dynamics.entity = 999;
        dynamics.rotation_angles = [5.0; WHEEL_COUNT];
        host.ground = true;
        let reset = controller
            .fixed_pre_step_with_dynamics(&mut host, 1, VehicleInput::default(), dt, &mut dynamics)
            .unwrap();
        assert!(reset.wheels.iter().all(|w| w.rotation_angle.abs() < 1e-5));
    }

    #[test]
    fn locked_wheel_stays_locked_under_brakes_then_recovers_on_release() {
        let mut controller = VehicleController::default();
        // Engine drag is independent of service brake release.
        controller.drivetrain.engine_braking_nm = 0.0;
        let mut host = MockHost::new();
        host.body.linear_velocity = Vec3::NEG_Z * 5.0;
        let mut dynamics = VehicleWheelDynamics::default();
        let dt = 1.0 / 60.0;
        let input = VehicleInput {
            throttle: 0.0,
            brake: 1.0,
            steer: 0.0,
        };
        for _ in 0..50 {
            let braking = controller
                .fixed_pre_step_with_dynamics(&mut host, 1, input, dt, &mut dynamics)
                .unwrap();
            assert!(braking.wheels[0].angular_velocity >= 0.0);
        }
        let locked = controller
            .fixed_pre_step_with_dynamics(&mut host, 1, input, dt, &mut dynamics)
            .unwrap();
        assert_eq!(locked.wheels[0].angular_velocity, 0.0);
        assert!(locked.wheels[0].slip_ratio < -0.5);
        assert!(locked.wheels[0].brake_torque > 0.0);
        assert!(locked.wheels[0].tire_reaction_torque < 0.0);

        let released = controller
            .fixed_pre_step_with_dynamics(&mut host, 1, VehicleInput::default(), dt, &mut dynamics)
            .unwrap();
        assert_eq!(released.wheels[0].brake_torque, 0.0);
        assert!(released.wheels[0].angular_velocity > 0.0);
        assert!(released.wheels[0].rotation_angle != locked.wheels[0].rotation_angle);
        assert!(
            released.wheels[0].angular_velocity * controller.wheels[0].radius
                < released.wheels[0].longitudinal_speed
        );
    }

    #[test]
    fn service_brake_bias_and_handbrake_axle_are_independent() {
        let mut controller = VehicleController::default();
        controller.drivetrain.engine_braking_nm = 0.0;
        controller.brakes.front_bias = 0.75;
        let mut host = MockHost::new();
        host.body.linear_velocity = Vec3::NEG_Z * 6.0;
        let dt = 1.0 / 60.0;
        let input = VehicleInput {
            throttle: 0.0,
            brake: 1.0,
            steer: 0.0,
        };
        let braking = controller.fixed_pre_step(&mut host, 1, input, dt).unwrap();
        assert!(
            braking.wheels[0].service_brake_torque > braking.wheels[2].service_brake_torque * 2.9
        );
        assert!(braking.wheels[0].service_brake_torque > 0.0);
        assert_eq!(braking.wheels[0].handbrake_torque, 0.0);

        let input = VehicleInput::default();
        let mut dynamics = VehicleWheelDynamics::default();
        let rear = controller
            .fixed_pre_step_with_controls(&mut host, 1, input, 1.0, dt, &mut dynamics)
            .unwrap();
        assert_eq!(rear.wheels[0].handbrake_torque, 0.0);
        assert_eq!(rear.wheels[1].handbrake_torque, 0.0);
        assert!(rear.wheels[2].handbrake_torque > 0.0);
        assert_eq!(
            rear.wheels[2].handbrake_torque,
            rear.wheels[3].handbrake_torque
        );
        assert_eq!(rear.wheels[0].service_brake_torque, 0.0);

        controller.brakes.handbrake_axle = HandbrakeAxle::Front;
        let front = controller
            .fixed_pre_step_with_controls(
                &mut host,
                1,
                input,
                1.0,
                dt,
                &mut VehicleWheelDynamics::default(),
            )
            .unwrap();
        assert!(front.wheels[0].handbrake_torque > 0.0);
        assert_eq!(front.wheels[2].handbrake_torque, 0.0);
    }

    #[test]
    fn service_brake_stops_rotation_without_reversing_it() {
        let mut controller = VehicleController::default();
        controller.drivetrain.engine_braking_nm = 0.0;
        controller.brakes.max_brake_force = 4000.0;
        let dt = 1.0 / 30.0;
        for speed in [6.0_f32, -6.0] {
            let mut host = MockHost::new();
            host.body.linear_velocity = Vec3::NEG_Z * speed;
            let mut dynamics = VehicleWheelDynamics::default();
            let input = VehicleInput {
                throttle: 0.0,
                brake: 1.0,
                steer: 0.0,
            };
            let first = controller
                .fixed_pre_step_with_dynamics(&mut host, 1, input, dt, &mut dynamics)
                .unwrap();
            let wheel = first.wheels[0];
            assert_eq!(
                wheel.angular_velocity, 0.0,
                "service brakes must lock even at the opposite direction: {speed}"
            );
            assert!(wheel.brake_torque > 0.0);
            let second = controller
                .fixed_pre_step_with_dynamics(&mut host, 1, input, dt, &mut dynamics)
                .unwrap();
            assert_eq!(
                second.wheels[0].angular_velocity, 0.0,
                "brake torque must never reverse wheel spin"
            );
        }
    }

    #[test]
    fn abs_does_not_override_handbrake_or_neutral_parking_lock() {
        let mut controller = VehicleController::default();
        controller.assist.abs_enabled = true;
        controller.drivetrain.engine_braking_nm = 0.0;
        controller.brakes.handbrake_force = 1600.0;
        let mut host = MockHost::new();
        host.body.linear_velocity = Vec3::NEG_Z * 6.0;
        let dt = 1.0 / 60.0;
        let mut dynamics = VehicleWheelDynamics {
            selector: GearSelector::Neutral,
            ..VehicleWheelDynamics::default()
        };
        let input = VehicleInput::default();
        let held = controller
            .fixed_pre_step_with_controls(&mut host, 1, input, 1.0, dt, &mut dynamics)
            .unwrap();
        assert_eq!(held.gear, TransmissionGear::Neutral);
        assert!(held.wheels[2].handbrake_torque > 0.0);
        assert_eq!(held.wheels[2].service_brake_torque, 0.0);
        assert_eq!(held.wheels[2].abs_pressure, 1.0);
        assert_eq!(held.wheels[2].brake_torque, held.wheels[2].handbrake_torque);
        assert_eq!(held.wheels[0].handbrake_torque, 0.0);
    }

    #[test]
    fn handbrake_turn_reduces_rear_cornering_grip_without_direct_yaw_torque() {
        let mut controller = VehicleController::default();
        controller.drivetrain.engine_braking_nm = 0.0;
        controller.assist.esc_enabled = true;
        controller.assist.stability_assist = 1.0;
        controller.assist.esc_yaw_deadband = 0.0;
        let mut host_a = MockHost::new();
        let mut host_b = MockHost::new();
        for host in [&mut host_a, &mut host_b] {
            host.body.linear_velocity = Vec3::NEG_Z * 8.0;
            host.body.angular_velocity = Vec3::Y * 0.8;
        }
        let dt = 1.0 / 60.0;
        let input = VehicleInput {
            throttle: 0.0,
            brake: 0.0,
            steer: 0.6,
        };
        let normal = controller
            .fixed_pre_step_with_controls(
                &mut host_a,
                1,
                input,
                0.0,
                dt,
                &mut VehicleWheelDynamics::default(),
            )
            .unwrap();
        let handbrake = controller
            .fixed_pre_step_with_controls(
                &mut host_b,
                1,
                input,
                1.0,
                dt,
                &mut VehicleWheelDynamics::default(),
            )
            .unwrap();
        assert!(normal.esc_brake_total > 0.0);
        assert_eq!(
            handbrake.esc_brake_total, 0.0,
            "ESC must not cancel an intentional handbrake turn"
        );
        assert_eq!(handbrake.wheels[0].handbrake_torque, 0.0);
        assert!(handbrake.wheels[2].handbrake_torque > 0.0);
        assert!(
            handbrake.wheels[2].tire_fy.abs() < normal.wheels[2].tire_fy.abs(),
            "handbrake rear longitudinal slip must consume combined tire grip"
        );
        assert_eq!(host_a.forbidden_centre_writes, 0);
        assert_eq!(host_b.forbidden_centre_writes, 0);
    }

    #[test]
    fn closed_throttle_engine_braking_requires_engaged_drivetrain() {
        let mut controller = VehicleController::default();
        controller.drivetrain.engine_braking_nm = 3.0;
        controller.drivetrain.drive_layout = DriveLayout::Rwd;
        let mut host = MockHost::new();
        host.body.linear_velocity = Vec3::NEG_Z * 5.0;
        let dt = 1.0 / 60.0;
        let drive = controller
            .fixed_pre_step_with_dynamics(
                &mut host,
                1,
                VehicleInput::default(),
                dt,
                &mut VehicleWheelDynamics::default(),
            )
            .unwrap();
        assert_eq!(drive.wheels[0].engine_brake_torque, 0.0);
        assert!(drive.wheels[2].engine_brake_torque > 0.0);

        let mut neutral_state = VehicleWheelDynamics {
            selector: GearSelector::Neutral,
            ..VehicleWheelDynamics::default()
        };
        let neutral = controller
            .fixed_pre_step_with_dynamics(
                &mut host,
                1,
                VehicleInput::default(),
                dt,
                &mut neutral_state,
            )
            .unwrap();
        assert_eq!(neutral.gear, TransmissionGear::Neutral);
        assert!(neutral.wheels.iter().all(|w| w.engine_brake_torque == 0.0));
    }

    #[test]
    fn abs_prevents_persistent_lock_and_can_be_completely_disabled() {
        let mut controller = VehicleController::default();
        controller.drivetrain.engine_braking_nm = 0.0;
        let mut locked_host = MockHost::new();
        locked_host.body.linear_velocity = Vec3::NEG_Z * 8.0;
        let mut abs_host = MockHost::new();
        abs_host.body.linear_velocity = Vec3::NEG_Z * 8.0;
        let mut locked_state = VehicleWheelDynamics::default();
        let mut abs_state = VehicleWheelDynamics::default();
        let input = VehicleInput {
            throttle: 0.0,
            brake: 1.0,
            steer: 0.0,
        };
        let dt = 1.0 / 60.0;
        let mut locked = controller
            .fixed_pre_step_with_dynamics(&mut locked_host, 1, input, dt, &mut locked_state)
            .unwrap();
        controller.assist.abs_enabled = true;
        let mut controlled = controller
            .fixed_pre_step_with_dynamics(&mut abs_host, 1, input, dt, &mut abs_state)
            .unwrap();
        for _ in 0..32 {
            controller.assist.abs_enabled = false;
            locked = controller
                .fixed_pre_step_with_dynamics(&mut locked_host, 1, input, dt, &mut locked_state)
                .unwrap();
            controller.assist.abs_enabled = true;
            controlled = controller
                .fixed_pre_step_with_dynamics(&mut abs_host, 1, input, dt, &mut abs_state)
                .unwrap();
        }
        assert_eq!(locked.wheels[0].angular_velocity, 0.0);
        assert!(controlled.wheels[0].angular_velocity > 0.0);
        assert!(controlled.wheels[0].abs_pressure < 1.0);
        assert!(controlled.wheels[0].brake_torque < locked.wheels[0].brake_torque);
        assert!(controlled.wheels[0].tire_fx <= 0.0);
        assert_eq!(locked.wheels[0].abs_pressure, 1.0);
        assert_eq!(locked_host.forbidden_centre_writes, 0);
        assert_eq!(abs_host.forbidden_centre_writes, 0);
    }

    #[test]
    fn traction_control_reduces_wheelspin_without_chassis_force_injection() {
        let mut controller = VehicleController::default();
        controller.drivetrain.engine_braking_nm = 0.0;
        controller.assist.traction_control = 1.0;
        let mut raw_host = MockHost::new();
        let mut tcs_host = MockHost::new();
        raw_host.surface_frictions = [0.04; WHEEL_COUNT];
        tcs_host.surface_frictions = [0.04; WHEEL_COUNT];
        let mut raw_dynamics = VehicleWheelDynamics::default();
        let mut tcs_dynamics = VehicleWheelDynamics::default();
        let input = VehicleInput {
            throttle: 1.0,
            brake: 0.0,
            steer: 0.0,
        };
        let dt = 1.0 / 60.0;
        let mut raw = controller
            .fixed_pre_step_with_dynamics(&mut raw_host, 1, input, dt, &mut raw_dynamics)
            .unwrap();
        controller.assist.tcs_enabled = true;
        let mut controlled = controller
            .fixed_pre_step_with_dynamics(&mut tcs_host, 1, input, dt, &mut tcs_dynamics)
            .unwrap();
        for _ in 0..70 {
            controller.assist.tcs_enabled = false;
            raw = controller
                .fixed_pre_step_with_dynamics(&mut raw_host, 1, input, dt, &mut raw_dynamics)
                .unwrap();
            controller.assist.tcs_enabled = true;
            controlled = controller
                .fixed_pre_step_with_dynamics(&mut tcs_host, 1, input, dt, &mut tcs_dynamics)
                .unwrap();
        }
        assert!(controlled.wheels[0].tcs_cut > 0.10);
        assert!(controlled.wheels[0].drive_torque < raw.wheels[0].drive_torque);
        assert!(controlled.wheels[0].angular_velocity < raw.wheels[0].angular_velocity);
        assert_eq!(raw.wheels[0].tcs_cut, 0.0);
        assert_eq!(raw_host.forbidden_centre_writes, 0);
        assert_eq!(tcs_host.forbidden_centre_writes, 0);
    }

    #[test]
    fn esc_uses_individual_brake_to_oppose_oversteer_and_reduce_understeer() {
        let mut controller = VehicleController::default();
        controller.drivetrain.engine_braking_nm = 0.0;
        controller.assist.esc_enabled = true;
        controller.assist.stability_assist = 1.0;
        controller.assist.esc_yaw_deadband = 0.0;
        let mut host = MockHost::new();
        host.body.linear_velocity = Vec3::NEG_Z * 8.0;
        host.body.angular_velocity = Vec3::Y * -1.5;
        let oversteer = controller
            .fixed_pre_step(&mut host, 1, VehicleInput::default(), 1.0 / 60.0)
            .unwrap();
        assert!(oversteer.wheels[0].esc_brake_torque > 0.0);
        assert_eq!(oversteer.wheels[1].esc_brake_torque, 0.0);
        assert_eq!(oversteer.wheels[2].esc_brake_torque, 0.0);
        assert_eq!(oversteer.wheels[3].esc_brake_torque, 0.0);

        host.body.angular_velocity = Vec3::ZERO;
        let understeer = controller
            .fixed_pre_step(
                &mut host,
                1,
                VehicleInput {
                    throttle: 0.0,
                    brake: 0.0,
                    steer: 1.0,
                },
                1.0 / 60.0,
            )
            .unwrap();
        assert!(understeer.wheels[3].esc_brake_torque > 0.0);
        assert_eq!(understeer.wheels[0].esc_brake_torque, 0.0);
        assert!(understeer.esc_brake_total > 0.0);
        assert_eq!(host.forbidden_centre_writes, 0);

        controller.assist.esc_enabled = false;
        let disabled = controller
            .fixed_pre_step(
                &mut host,
                1,
                VehicleInput {
                    throttle: 0.0,
                    brake: 0.0,
                    steer: 1.0,
                },
                1.0 / 60.0,
            )
            .unwrap();
        assert_eq!(disabled.esc_brake_total, 0.0);
        assert!(disabled.wheels.iter().all(|w| w.esc_brake_torque == 0.0));
    }

    #[test]
    fn disabled_assists_do_not_modify_the_physical_tire_forces() {
        let mut controller = VehicleController::default();
        controller.drivetrain.engine_braking_nm = 0.0;
        assert!(!controller.assist.abs_enabled);
        assert!(!controller.assist.tcs_enabled);
        assert!(!controller.assist.esc_enabled);
        let mut host_a = MockHost::new();
        let mut host_b = MockHost::new();
        host_a.body.linear_velocity = Vec3::NEG_Z * 5.0;
        host_b.body.linear_velocity = Vec3::NEG_Z * 5.0;
        let mut other = controller;
        other.assist.traction_control = 0.0;
        other.assist.stability_assist = 0.0;
        let input = VehicleInput {
            throttle: 0.6,
            brake: 0.2,
            steer: 0.6,
        };
        let a = controller
            .fixed_pre_step(&mut host_a, 1, input, 1.0 / 60.0)
            .unwrap();
        let b = other
            .fixed_pre_step(&mut host_b, 1, input, 1.0 / 60.0)
            .unwrap();
        for i in 0..WHEEL_COUNT {
            assert_eq!(a.wheels[i].drive_torque, b.wheels[i].drive_torque);
            assert_eq!(a.wheels[i].tire_fx, b.wheels[i].tire_fx);
            assert_eq!(a.wheels[i].tire_fy, b.wheels[i].tire_fy);
            assert_eq!(a.wheels[i].brake_torque, b.wheels[i].brake_torque);
        }
        assert_eq!(host_a.contact_forces, host_b.contact_forces);
    }

    #[test]
    fn aerodynamic_drag_and_downforce_scale_with_speed_squared() {
        let aero = Aerodynamics::default();
        let (drag_10, down_10) = aero.forces(Vec3::NEG_Z * 10.0, Vec3::Y);
        let (drag_20, down_20) = aero.forces(Vec3::NEG_Z * 20.0, Vec3::Y);
        assert!(drag_10.z > 0.0 && down_10.y < 0.0);
        assert!((drag_20.length() / drag_10.length() - 4.0).abs() < 1e-5);
        assert!((down_20.length() / down_10.length() - 4.0).abs() < 1e-5);
        let (reverse, _) = aero.forces(Vec3::Z * 10.0, Vec3::Y);
        assert!(reverse.z < 0.0);
        assert_eq!(aero.forces(Vec3::ZERO, Vec3::Y), (Vec3::ZERO, Vec3::ZERO));
        assert_eq!(aero.forces(Vec3::NAN, Vec3::Y), (Vec3::ZERO, Vec3::ZERO));
    }

    #[test]
    fn rolling_resistance_scales_with_vertical_load_not_linearly_with_speed() {
        let tire = TireModel::default();
        assert_eq!(tire.rolling_force(0.0, 100.0), 0.0);
        let at_5 = tire.rolling_force(5.0, 100.0);
        let at_10 = tire.rolling_force(10.0, 100.0);
        assert!(at_5 < 0.0 && at_10 < at_5);
        assert!(
            at_10.abs() / at_5.abs() < 1.1,
            "Crr is force per normal load, not a velocity damper"
        );
        assert!((tire.rolling_force(10.0, 200.0) / at_10 - 2.0).abs() < 1e-5);
        assert!((tire.rolling_force(-5.0, 100.0) + at_5).abs() < 1e-5);
    }

    #[test]
    fn aero_force_acts_at_authored_aerodynamic_center_even_in_air() {
        let mut controller = VehicleController::default();
        controller.aerodynamics.center_local = Vec3::new(0.45, 0.25, 0.3);
        let mut host = MockHost::new();
        host.ground = false;
        host.body.linear_velocity = Vec3::NEG_Z * 12.0;
        let result = controller
            .fixed_pre_step(&mut host, 1, VehicleInput::default(), 1.0 / 60.0)
            .unwrap();
        assert_eq!(result.grounded_wheels, 0);
        assert_eq!(result.applied_wheels, 0);
        assert!(result.aerodynamic_applied);
        assert_eq!(
            host.contact_forces.len(),
            1,
            "aero force must not be hidden in suspension contact"
        );
        let (force, point) = host.contact_forces[0];
        let expected = host.body.position + Vec3::X * 0.45 + Vec3::Y * 0.25 + Vec3::Z * 0.3;
        assert!((point - expected).length() < 1e-5);
        assert!((force - (result.aerodynamic_drag + result.aerodynamic_downforce)).length() < 1e-5);
        assert_eq!(result.total_force, force);
        assert_eq!(host.forbidden_centre_writes, 0);
    }

    #[test]
    fn aerodynamic_power_balance_creates_finite_equilibrium_speed() {
        let aero = Aerodynamics {
            downforce_coefficient: 0.0,
            ..Aerodynamics::default()
        };
        // At fixed available engine power the propulsive force is P/v,
        // whereas aerodynamic force increases as v^2. The crossover
        // defines a finite terminal speed without arbitrary linear drag.
        let power = 2500.0;
        let net = |speed: f32| {
            let (drag, _) = aero.forces(Vec3::NEG_Z * speed, Vec3::Y);
            power / speed - drag.length()
        };
        assert!(net(5.0) > 0.0);
        assert!(net(60.0) < 0.0);
        let mut lo = 5.0_f32;
        let mut hi = 60.0_f32;
        for _ in 0..40 {
            let mid = 0.5 * (hi + lo);
            if net(mid) > 0.0 {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let terminal = (lo + hi) * 0.5;
        let predicted =
            (2.0 * power / (aero.air_density * aero.drag_coefficient * aero.frontal_area)).cbrt();
        assert!((terminal - predicted).abs() < 1e-3);
    }

    #[test]
    fn anti_roll_bar_transfers_load_only_between_grounded_axle_wheels() {
        let suspension = Suspension::default();
        let mut wheels = [WheelState::default(); WHEEL_COUNT];
        wheels[0].load_bearing = true;
        wheels[1].load_bearing = true;
        wheels[0].compression = 0.2;
        wheels[1].compression = 0.1;
        wheels[0].normal_load = 80.0;
        wheels[1].normal_load = 60.0;
        let transfer = suspension.anti_roll_delta([0, 1], &wheels, 500.0);
        assert!((transfer[0] - 50.0).abs() < 1e-5);
        assert!((transfer[1] + 50.0).abs() < 1e-5);
        assert_eq!(transfer[0] + transfer[1], 0.0);
        assert!(wheels[1].normal_load + transfer[1] >= 0.0);
        assert_eq!(suspension.anti_roll_delta([0, 1], &wheels, 0.0), [0.0; 2]);
        let limited = suspension.anti_roll_delta([0, 1], &wheels, 5000.0);
        assert_eq!(limited, [60.0, -60.0]);
        wheels[1].load_bearing = false;
        assert_eq!(
            suspension.anti_roll_delta([0, 1], &wheels, 5000.0),
            [0.0; 2]
        );
    }

    #[test]
    fn chassis_mass_config_applies_once_until_parameters_change() {
        let mut controller = VehicleController::default();
        controller.chassis_mass.center_of_mass_offset = Vec3::new(0.0, -0.3, 0.1);
        controller.chassis_mass.inertia_scale = Vec3::new(1.3, 0.8, 1.5);
        let mut host = MockHost::new();
        let mut dynamics = VehicleWheelDynamics::default();
        for _ in 0..10 {
            controller
                .fixed_pre_step_with_dynamics(
                    &mut host,
                    1,
                    VehicleInput::default(),
                    1.0 / 60.0,
                    &mut dynamics,
                )
                .unwrap();
        }
        assert_eq!(host.mass_updates.len(), 1);
        assert_eq!(
            host.mass_updates[0].1,
            controller.chassis_mass.center_of_mass_offset
        );
        assert_eq!(
            host.mass_updates[0].2,
            controller.chassis_mass.inertia_scale
        );
        controller.chassis_mass.inertia_scale = Vec3::splat(1.2);
        controller
            .fixed_pre_step_with_dynamics(
                &mut host,
                1,
                VehicleInput::default(),
                1.0 / 60.0,
                &mut dynamics,
            )
            .unwrap();
        assert_eq!(host.mass_updates.len(), 2);
        assert_eq!(host.forbidden_centre_writes, 0);
    }

    #[test]
    fn anisotropic_ellipse_respects_both_tire_axes() {
        let (fx, fy) = tire_friction_ellipse(90.0, 90.0, 100.0, 50.0);
        let squared = (fx / 100.0).powi(2) + (fy / 50.0).powi(2);
        assert!((squared - 1.0).abs() < 1e-5);
        assert_eq!(tire_friction_ellipse(30.0, 25.0, 0.0, 50.0).0, 0.0);
        assert_eq!(tire_friction_ellipse(30.0, 25.0, 50.0, 0.0).1, 0.0);
    }

    #[test]
    fn same_vehicle_has_less_contact_grip_on_ice_than_asphalt() {
        let mut asphalt = MockHost::new();
        asphalt.body.linear_velocity = Vec3::new(2.0, 0.0, -12.0);
        asphalt.surface_vehicle_grips = [(Some(1.0), Some(1.0)); WHEEL_COUNT];
        let mut ice = MockHost::new();
        ice.body.linear_velocity = asphalt.body.linear_velocity;
        ice.surface_vehicle_grips = [(Some(0.09), Some(0.075)); WHEEL_COUNT];
        let input = VehicleInput {
            throttle: 0.5,
            brake: 0.0,
            steer: 0.6,
        };
        let controller = VehicleController::default();
        let road = controller
            .fixed_pre_step(&mut asphalt, 1, input, 1.0 / 60.0)
            .unwrap();
        let frozen = controller
            .fixed_pre_step(&mut ice, 1, input, 1.0 / 60.0)
            .unwrap();
        assert_eq!(road.grounded_wheels, 4);
        assert_eq!(frozen.grounded_wheels, 4);
        assert!(road.wheels[0].friction_limit > frozen.wheels[0].friction_limit * 8.0);
        assert!(
            road.wheels[0].lateral_friction_limit > frozen.wheels[0].lateral_friction_limit * 8.0
        );
        assert!(road.wheels[0].tire_fy.abs() > frozen.wheels[0].tire_fy.abs() * 4.0);
    }

    #[test]
    fn manual_gear_request_bypasses_automatic_upshift_rules() {
        let drive = Drivetrain::default();
        let wheels = [WheelConfig::default(); WHEEL_COUNT];
        let mut state = VehicleWheelDynamics {
            gear: TransmissionGear::Forward1,
            requested_gear: TransmissionGear::Forward3,
            selector: GearSelector::Manual,
            ..Default::default()
        };
        let _ = drive.step(
            &wheels,
            &mut state,
            VehicleInput {
                throttle: 0.5,
                ..Default::default()
            },
            0.0,
            1.0 / 60.0,
        );
        assert_eq!(state.gear, TransmissionGear::Forward3);
        assert!(state.shift_remaining > 0.0);
    }

    #[test]
    fn unsafe_manual_reverse_is_blocked_until_near_stop() {
        let drive = Drivetrain::default();
        let wheels = [WheelConfig::default(); WHEEL_COUNT];
        let mut state = VehicleWheelDynamics {
            gear: TransmissionGear::Forward1,
            requested_gear: TransmissionGear::Reverse,
            selector: GearSelector::Manual,
            ..Default::default()
        };
        let result = drive.step(
            &wheels,
            &mut state,
            VehicleInput {
                throttle: 0.8,
                ..Default::default()
            },
            15.0,
            1.0 / 60.0,
        );
        assert_eq!(state.gear, TransmissionGear::Forward1);
        assert_eq!(result.wheel_torque, 0.0);
    }

    #[test]
    fn airborne_vehicle_receives_no_control_force() {
        let mut host = MockHost::new();
        host.ground = false;
        let result = VehicleController::default()
            .fixed_pre_step(
                &mut host,
                1,
                VehicleInput {
                    throttle: 1.0,
                    brake: 1.0,
                    steer: 1.0,
                },
                1.0 / 60.0,
            )
            .unwrap();
        assert_eq!(result.grounded_wheels, 0);
        assert_eq!(result.applied_wheels, 0);
        assert!(host.contact_forces.is_empty());
        assert_eq!(host.forbidden_centre_writes, 0);
        assert_eq!(host.batch_calls, 1);
        assert_eq!(host.single_rays, 0);
    }
    // Stage 24 black-box physics regressions for the fixed-step controller.
    mod stage24_tests;
}
