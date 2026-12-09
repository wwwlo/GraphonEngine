//! Behavior wrapper for the four-contact-patch vehicle controller.
//!
//! The graph owns scheduling and input composition. The physics node is an
//! action intended to live under `on-pre-physics` / `BgSchedule::FixedPre`.

use crate::cx::{own_or, EvalCx, ExecCx};
use crate::host::BgVehicleWheelVisual;
use crate::model::{
    data_in, data_out, BgNode, BgParamDefault, BgParamSpec, BgParamType, BgPort, BgType, BgValue,
    EXEC_IN, EXEC_NEXT,
};
use crate::registry::{BgNodeAccess, BgNodeCategory, BgNodeDef};
use crate::vehicle::{
    DifferentialMode, DriveLayout, DrivetrainCommand, DrivetrainControls, GearSelector,
    HandbrakeAxle, VehicleController, VehicleInput, VehicleStepResult, VehicleWheelDynamics,
};
use crate::vehicle_config::VehicleConfig;
use glam::Vec3;
use std::sync::Arc;

const VEHICLE_ACCESS: BgNodeAccess = BgNodeAccess {
    reads_world: true,
    writes_world: true,
    ..BgNodeAccess::MAIN_THREAD
};

const VEHICLE_IN: &[BgPort] = &[
    EXEC_IN,
    data_in("газ / задний ход", BgValue::F32(0.0)),
    data_in("тормоз", BgValue::F32(0.0)),
    data_in("руль", BgValue::F32(0.0)),
    data_in("кузов (0 = себя)", BgValue::Entity(0)),
    // Disable driver commands while preserving suspension at every FixedPre.
    data_in("управление разрешено", BgValue::Bool(true)),
    // -1=R, 0=automatic, 1=D, 2=N. Append-only input index 6.
    data_in("селектор КПП (-1=R, 0=A, 1=D, 2=N)", BgValue::F32(0.0)),
    // Append-only input 7. Existing driving graphs keep handbrake released.
    data_in("ручник (0..1)", BgValue::F32(0.0)),
    // Append-only stage 15 bindings: connect direct child mesh entity ports.
    data_in("LF mesh (ребёнок кузова)", BgValue::Entity(0)),
    data_in("RF mesh (ребёнок кузова)", BgValue::Entity(0)),
    data_in("LR mesh (ребёнок кузова)", BgValue::Entity(0)),
    data_in("RR mesh (ребёнок кузова)", BgValue::Entity(0)),
];

const VEHICLE_OUT: &[BgPort] = &[
    EXEC_NEXT,
    data_out("выполнено", BgType::Bool),
    data_out("колёс на земле", BgType::F32),
    data_out("скорость, м/с", BgType::F32),
    data_out("LF: нагружено", BgType::Bool),
    data_out("LF: контакт", BgType::Vec3),
    data_out("LF: normal", BgType::Vec3),
    data_out("LF: compression, м", BgType::F32),
    data_out("LF: load, Н", BgType::F32),
    data_out("RF: нагружено", BgType::Bool),
    data_out("RF: контакт", BgType::Vec3),
    data_out("RF: normal", BgType::Vec3),
    data_out("RF: compression, м", BgType::F32),
    data_out("RF: load, Н", BgType::F32),
    data_out("LR: нагружено", BgType::Bool),
    data_out("LR: контакт", BgType::Vec3),
    data_out("LR: normal", BgType::Vec3),
    data_out("LR: compression, м", BgType::F32),
    data_out("LR: load, Н", BgType::F32),
    data_out("RR: нагружено", BgType::Bool),
    data_out("RR: контакт", BgType::Vec3),
    data_out("RR: normal", BgType::Vec3),
    data_out("RR: compression, м", BgType::F32),
    data_out("RR: load, Н", BgType::F32),
    // Append-only telemetry: existing output port indices never change.
    data_out("LF: slip ratio", BgType::F32),
    data_out("LF: slip angle, rad", BgType::F32),
    data_out("RF: slip ratio", BgType::F32),
    data_out("RF: slip angle, rad", BgType::F32),
    data_out("LR: slip ratio", BgType::F32),
    data_out("LR: slip angle, rad", BgType::F32),
    data_out("RR: slip ratio", BgType::F32),
    data_out("RR: slip angle, rad", BgType::F32),
    data_out("RPM двигателя", BgType::F32),
    data_out("передача (-1=R, 0=N, 1..5=D)", BgType::F32),
    data_out("момент двигателя, Н·м", BgType::F32),
    data_out("передаточное отношение", BgType::F32),
    data_out("руль (фильтр)", BgType::F32),
    // Append-only wheel rotation telemetry for animation/ABS/differential diagnostics.
    data_out("LF: angular velocity, рад/с", BgType::F32),
    data_out("LF: rotation angle, рад", BgType::F32),
    data_out("LF: drive torque, Н·м", BgType::F32),
    data_out("LF: brake torque, Н·м", BgType::F32),
    data_out("RF: angular velocity, рад/с", BgType::F32),
    data_out("RF: rotation angle, рад", BgType::F32),
    data_out("RF: drive torque, Н·м", BgType::F32),
    data_out("RF: brake torque, Н·м", BgType::F32),
    data_out("LR: angular velocity, рад/с", BgType::F32),
    data_out("LR: rotation angle, рад", BgType::F32),
    data_out("LR: drive torque, Н·м", BgType::F32),
    data_out("LR: brake torque, Н·м", BgType::F32),
    data_out("RR: angular velocity, рад/с", BgType::F32),
    data_out("RR: rotation angle, рад", BgType::F32),
    data_out("RR: drive torque, Н·м", BgType::F32),
    data_out("RR: brake torque, Н·м", BgType::F32),
    // Append-only stage 11/12 feedback, 6 fields for each wheel.
    data_out("LF: service brake, Н·м", BgType::F32),
    data_out("LF: handbrake, Н·м", BgType::F32),
    data_out("LF: engine braking, Н·м", BgType::F32),
    data_out("LF: ESC brake, Н·м", BgType::F32),
    data_out("LF: ABS pressure", BgType::F32),
    data_out("LF: TCS cut", BgType::F32),
    data_out("RF: service brake, Н·м", BgType::F32),
    data_out("RF: handbrake, Н·м", BgType::F32),
    data_out("RF: engine braking, Н·м", BgType::F32),
    data_out("RF: ESC brake, Н·м", BgType::F32),
    data_out("RF: ABS pressure", BgType::F32),
    data_out("RF: TCS cut", BgType::F32),
    data_out("LR: service brake, Н·м", BgType::F32),
    data_out("LR: handbrake, Н·м", BgType::F32),
    data_out("LR: engine braking, Н·м", BgType::F32),
    data_out("LR: ESC brake, Н·м", BgType::F32),
    data_out("LR: ABS pressure", BgType::F32),
    data_out("LR: TCS cut", BgType::F32),
    data_out("RR: service brake, Н·м", BgType::F32),
    data_out("RR: handbrake, Н·м", BgType::F32),
    data_out("RR: engine braking, Н·м", BgType::F32),
    data_out("RR: ESC brake, Н·м", BgType::F32),
    data_out("RR: ABS pressure", BgType::F32),
    data_out("RR: TCS cut", BgType::F32),
    data_out("ESC: requested total, Н·м", BgType::F32),
    // Append-only stage 13/14 telemetry (old ports 0..77 are stable).
    data_out("аэродинамическое сопротивление, Н", BgType::Vec3),
    data_out("прижимная сила, Н", BgType::Vec3),
    data_out("аэродинамика: сила приложена", BgType::Bool),
    data_out("LF: anti-roll, Н", BgType::F32),
    data_out("RF: anti-roll, Н", BgType::F32),
    data_out("LR: anti-roll, Н", BgType::F32),
    data_out("RR: anti-roll, Н", BgType::F32),
];

// Each wheel has independent, editable node parameters. They default to
// VehicleController's physical calibration and remain omitted from old .geb
// assets until explicitly changed. No dynamic string allocation in FixedPre.
const VEHICLE_PARAMS: &[BgParamSpec] = &[
    BgParamSpec::with_default("idle.sleep", BgParamType::Bool, BgParamDefault::Bool(false))
        .with_label("Park idle vehicle"),
    BgParamSpec::with_default("config.asset", BgParamType::Str, BgParamDefault::Str(""))
        .with_label("VehicleConfig (.gevc)")
        .with_hint("vehicle_configs/vehicle_test.gevc"),
    BgParamSpec::with_default(
        "wheel_lf.local_position",
        BgParamType::Vec3,
        BgParamDefault::Vec3([-0.9, 0.15, -1.15]),
    )
    .with_label("LF local position"),
    BgParamSpec::with_default(
        "wheel_lf.radius",
        BgParamType::F32,
        BgParamDefault::F32(0.3),
    )
    .with_label("LF radius"),
    BgParamSpec::with_default(
        "wheel_lf.suspension_rest_length",
        BgParamType::F32,
        BgParamDefault::F32(1.0),
    )
    .with_label("LF rest length"),
    BgParamSpec::with_default(
        "wheel_lf.max_compression",
        BgParamType::F32,
        BgParamDefault::F32(0.4),
    )
    .with_label("LF max compression"),
    BgParamSpec::with_default(
        "wheel_lf.max_droop",
        BgParamType::F32,
        BgParamDefault::F32(0.4),
    )
    .with_label("LF max droop"),
    BgParamSpec::with_default(
        "wheel_lf.spring_rate",
        BgParamType::F32,
        BgParamDefault::F32(1200.0),
    )
    .with_label("LF spring N/m"),
    BgParamSpec::with_default(
        "wheel_lf.damper_rate",
        BgParamType::F32,
        BgParamDefault::F32(140.0),
    )
    .with_label("LF damper N s/m"),
    BgParamSpec::with_default(
        "wheel_lf.steer",
        BgParamType::Bool,
        BgParamDefault::Bool(true),
    )
    .with_label("LF steer"),
    BgParamSpec::with_default(
        "wheel_lf.driven",
        BgParamType::Bool,
        BgParamDefault::Bool(true),
    )
    .with_label("LF driven"),
    BgParamSpec::with_default(
        "wheel_lf.brake",
        BgParamType::Bool,
        BgParamDefault::Bool(true),
    )
    .with_label("LF brake"),
    BgParamSpec::with_default(
        "wheel_rf.local_position",
        BgParamType::Vec3,
        BgParamDefault::Vec3([0.9, 0.15, -1.15]),
    )
    .with_label("RF local position"),
    BgParamSpec::with_default(
        "wheel_rf.radius",
        BgParamType::F32,
        BgParamDefault::F32(0.3),
    )
    .with_label("RF radius"),
    BgParamSpec::with_default(
        "wheel_rf.suspension_rest_length",
        BgParamType::F32,
        BgParamDefault::F32(1.0),
    )
    .with_label("RF rest length"),
    BgParamSpec::with_default(
        "wheel_rf.max_compression",
        BgParamType::F32,
        BgParamDefault::F32(0.4),
    )
    .with_label("RF max compression"),
    BgParamSpec::with_default(
        "wheel_rf.max_droop",
        BgParamType::F32,
        BgParamDefault::F32(0.4),
    )
    .with_label("RF max droop"),
    BgParamSpec::with_default(
        "wheel_rf.spring_rate",
        BgParamType::F32,
        BgParamDefault::F32(1200.0),
    )
    .with_label("RF spring N/m"),
    BgParamSpec::with_default(
        "wheel_rf.damper_rate",
        BgParamType::F32,
        BgParamDefault::F32(140.0),
    )
    .with_label("RF damper N s/m"),
    BgParamSpec::with_default(
        "wheel_rf.steer",
        BgParamType::Bool,
        BgParamDefault::Bool(true),
    )
    .with_label("RF steer"),
    BgParamSpec::with_default(
        "wheel_rf.driven",
        BgParamType::Bool,
        BgParamDefault::Bool(true),
    )
    .with_label("RF driven"),
    BgParamSpec::with_default(
        "wheel_rf.brake",
        BgParamType::Bool,
        BgParamDefault::Bool(true),
    )
    .with_label("RF brake"),
    BgParamSpec::with_default(
        "wheel_lr.local_position",
        BgParamType::Vec3,
        BgParamDefault::Vec3([-0.9, 0.15, 1.15]),
    )
    .with_label("LR local position"),
    BgParamSpec::with_default(
        "wheel_lr.radius",
        BgParamType::F32,
        BgParamDefault::F32(0.3),
    )
    .with_label("LR radius"),
    BgParamSpec::with_default(
        "wheel_lr.suspension_rest_length",
        BgParamType::F32,
        BgParamDefault::F32(1.0),
    )
    .with_label("LR rest length"),
    BgParamSpec::with_default(
        "wheel_lr.max_compression",
        BgParamType::F32,
        BgParamDefault::F32(0.4),
    )
    .with_label("LR max compression"),
    BgParamSpec::with_default(
        "wheel_lr.max_droop",
        BgParamType::F32,
        BgParamDefault::F32(0.4),
    )
    .with_label("LR max droop"),
    BgParamSpec::with_default(
        "wheel_lr.spring_rate",
        BgParamType::F32,
        BgParamDefault::F32(1200.0),
    )
    .with_label("LR spring N/m"),
    BgParamSpec::with_default(
        "wheel_lr.damper_rate",
        BgParamType::F32,
        BgParamDefault::F32(140.0),
    )
    .with_label("LR damper N s/m"),
    BgParamSpec::with_default(
        "wheel_lr.steer",
        BgParamType::Bool,
        BgParamDefault::Bool(false),
    )
    .with_label("LR steer"),
    BgParamSpec::with_default(
        "wheel_lr.driven",
        BgParamType::Bool,
        BgParamDefault::Bool(true),
    )
    .with_label("LR driven"),
    BgParamSpec::with_default(
        "wheel_lr.brake",
        BgParamType::Bool,
        BgParamDefault::Bool(true),
    )
    .with_label("LR brake"),
    BgParamSpec::with_default(
        "wheel_rr.local_position",
        BgParamType::Vec3,
        BgParamDefault::Vec3([0.9, 0.15, 1.15]),
    )
    .with_label("RR local position"),
    BgParamSpec::with_default(
        "wheel_rr.radius",
        BgParamType::F32,
        BgParamDefault::F32(0.3),
    )
    .with_label("RR radius"),
    BgParamSpec::with_default(
        "wheel_rr.suspension_rest_length",
        BgParamType::F32,
        BgParamDefault::F32(1.0),
    )
    .with_label("RR rest length"),
    BgParamSpec::with_default(
        "wheel_rr.max_compression",
        BgParamType::F32,
        BgParamDefault::F32(0.4),
    )
    .with_label("RR max compression"),
    BgParamSpec::with_default(
        "wheel_rr.max_droop",
        BgParamType::F32,
        BgParamDefault::F32(0.4),
    )
    .with_label("RR max droop"),
    BgParamSpec::with_default(
        "wheel_rr.spring_rate",
        BgParamType::F32,
        BgParamDefault::F32(1200.0),
    )
    .with_label("RR spring N/m"),
    BgParamSpec::with_default(
        "wheel_rr.damper_rate",
        BgParamType::F32,
        BgParamDefault::F32(140.0),
    )
    .with_label("RR damper N s/m"),
    BgParamSpec::with_default(
        "wheel_rr.steer",
        BgParamType::Bool,
        BgParamDefault::Bool(false),
    )
    .with_label("RR steer"),
    BgParamSpec::with_default(
        "wheel_rr.driven",
        BgParamType::Bool,
        BgParamDefault::Bool(true),
    )
    .with_label("RR driven"),
    BgParamSpec::with_default(
        "wheel_rr.brake",
        BgParamType::Bool,
        BgParamDefault::Bool(true),
    )
    .with_label("RR brake"),
    BgParamSpec::with_default("tire.friction", BgParamType::F32, BgParamDefault::F32(1.15))
        .with_label("friction multiplier")
        .with_range(0.0, 4.0),
    BgParamSpec::with_default(
        "tire.peak_slip_ratio",
        BgParamType::F32,
        BgParamDefault::F32(0.12),
    )
    .with_label("longitudinal peak slip")
    .with_range(0.01, 2.0),
    BgParamSpec::with_default(
        "tire.peak_slip_angle",
        BgParamType::F32,
        BgParamDefault::F32(0.12),
    )
    .with_label("lateral peak angle rad")
    .with_range(0.01, 1.0),
    BgParamSpec::with_default(
        "tire.sliding_grip",
        BgParamType::F32,
        BgParamDefault::F32(0.72),
    )
    .with_label("sliding grip fraction")
    .with_range(0.0, 1.0),
    BgParamSpec::with_default(
        "tire.rolling_resistance",
        BgParamType::F32,
        BgParamDefault::F32(0.015),
    )
    .with_label("rolling resistance coefficient Crr")
    .with_range(0.0, 0.2),
    BgParamSpec::with_default(
        "tire.wheel_inertia_factor",
        BgParamType::F32,
        BgParamDefault::F32(0.6),
    )
    .with_label("wheel inertia factor")
    .with_range(0.05, 10.0),
    BgParamSpec::with_default(
        "tire.reference_speed",
        BgParamType::F32,
        BgParamDefault::F32(0.5),
    )
    .with_label("slip regularization m/s")
    .with_range(0.05, 5.0),
    BgParamSpec::with_default(
        "tire.max_angular_speed",
        BgParamType::F32,
        BgParamDefault::F32(300.0),
    )
    .with_label("max wheel angular speed")
    .with_range(10.0, 2000.0),
    BgParamSpec::with_default(
        "assist.traction_control",
        BgParamType::F32,
        BgParamDefault::F32(0.65),
    )
    .with_label("traction control")
    .with_range(0.0, 1.0),
    BgParamSpec::with_default(
        "assist.stability_assist",
        BgParamType::F32,
        BgParamDefault::F32(0.35),
    )
    .with_label("stability response")
    .with_range(0.0, 4.0),
    BgParamSpec::with_default(
        "steering.max_angle_deg",
        BgParamType::F32,
        BgParamDefault::F32(32.00),
    )
    .with_label("max steer low speed deg")
    .with_range(5.00, 75.00),
    BgParamSpec::with_default(
        "steering.min_angle_deg",
        BgParamType::F32,
        BgParamDefault::F32(8.00),
    )
    .with_label("max steer high speed deg")
    .with_range(0.00, 45.00),
    BgParamSpec::with_default(
        "steering.speed_reference",
        BgParamType::F32,
        BgParamDefault::F32(12.00),
    )
    .with_label("steer speed reference m/s")
    .with_range(0.50, 100.00),
    BgParamSpec::with_default(
        "steering.max_lateral_accel",
        BgParamType::F32,
        BgParamDefault::F32(7.0),
    )
    .with_label("max commanded lateral acceleration m/s² (0 = off)")
    .with_range(0.0, 25.0),
    BgParamSpec::with_default(
        "steering.input_rate",
        BgParamType::F32,
        BgParamDefault::F32(7.00),
    )
    .with_label("steer input rate /s")
    .with_range(0.10, 50.00),
    BgParamSpec::with_default(
        "steering.return_rate",
        BgParamType::F32,
        BgParamDefault::F32(4.00),
    )
    .with_label("steer return rate /s")
    .with_range(0.10, 50.00),
    BgParamSpec::with_default(
        "engine.peak_torque_nm",
        BgParamType::F32,
        BgParamDefault::F32(22.00),
    )
    .with_label("peak engine torque Nm")
    .with_range(0.00, 2000.00),
    BgParamSpec::with_default(
        "engine.idle_rpm",
        BgParamType::F32,
        BgParamDefault::F32(850.00),
    )
    .with_label("engine idle RPM")
    .with_range(100.00, 2500.00),
    BgParamSpec::with_default(
        "engine.peak_torque_rpm",
        BgParamType::F32,
        BgParamDefault::F32(3500.00),
    )
    .with_label("peak engine torque RPM")
    .with_range(1000.00, 12000.00),
    BgParamSpec::with_default(
        "engine.redline_rpm",
        BgParamType::F32,
        BgParamDefault::F32(6600.00),
    )
    .with_label("engine redline RPM")
    .with_range(1500.00, 14000.00),
    BgParamSpec::with_default(
        "engine.throttle_response",
        BgParamType::F32,
        BgParamDefault::F32(6.00),
    )
    .with_label("throttle response /s")
    .with_range(0.10, 50.00),
    BgParamSpec::with_default(
        "engine.clutch_response",
        BgParamType::F32,
        BgParamDefault::F32(14.00),
    )
    .with_label("clutch coupling /s")
    .with_range(0.10, 80.00),
    BgParamSpec::with_default(
        "gearbox.ratio_1",
        BgParamType::F32,
        BgParamDefault::F32(3.30),
    )
    .with_label("forward gear 1")
    .with_range(0.10, 10.00),
    BgParamSpec::with_default(
        "gearbox.ratio_2",
        BgParamType::F32,
        BgParamDefault::F32(2.20),
    )
    .with_label("forward gear 2")
    .with_range(0.10, 10.00),
    BgParamSpec::with_default(
        "gearbox.ratio_3",
        BgParamType::F32,
        BgParamDefault::F32(1.52),
    )
    .with_label("forward gear 3")
    .with_range(0.10, 10.00),
    BgParamSpec::with_default(
        "gearbox.ratio_4",
        BgParamType::F32,
        BgParamDefault::F32(1.12),
    )
    .with_label("forward gear 4")
    .with_range(0.10, 10.00),
    BgParamSpec::with_default(
        "gearbox.ratio_5",
        BgParamType::F32,
        BgParamDefault::F32(0.84),
    )
    .with_label("forward gear 5")
    .with_range(0.10, 10.00),
    BgParamSpec::with_default(
        "gearbox.reverse_ratio",
        BgParamType::F32,
        BgParamDefault::F32(3.15),
    )
    .with_label("reverse gear ratio")
    .with_range(0.10, 10.00),
    BgParamSpec::with_default(
        "gearbox.final_drive",
        BgParamType::F32,
        BgParamDefault::F32(3.70),
    )
    .with_label("final drive")
    .with_range(0.10, 10.00),
    BgParamSpec::with_default(
        "gearbox.efficiency",
        BgParamType::F32,
        BgParamDefault::F32(0.86),
    )
    .with_label("drivetrain efficiency")
    .with_range(0.00, 1.00),
    BgParamSpec::with_default(
        "gearbox.upshift_rpm",
        BgParamType::F32,
        BgParamDefault::F32(5300.00),
    )
    .with_label("automatic upshift RPM")
    .with_range(1500.00, 14000.00),
    BgParamSpec::with_default(
        "gearbox.downshift_rpm",
        BgParamType::F32,
        BgParamDefault::F32(2000.00),
    )
    .with_label("automatic downshift RPM")
    .with_range(500.00, 13000.00),
    BgParamSpec::with_default(
        "gearbox.shift_duration",
        BgParamType::F32,
        BgParamDefault::F32(0.30),
    )
    .with_label("shift clutch timeout seconds")
    .with_range(0.01, 2.00),
    BgParamSpec::with_default(
        "gearbox.direction_change_speed",
        BgParamType::F32,
        BgParamDefault::F32(0.75),
    )
    .with_label("reverse/drive speed guard m/s")
    .with_range(0.01, 5.00),
    BgParamSpec::with_default(
        "drivetrain.layout",
        BgParamType::F32,
        BgParamDefault::F32(2.0),
    )
    .with_label("drive layout (0=FWD 1=RWD 2=AWD)")
    .with_range(0.0, 2.0),
    BgParamSpec::with_default(
        "drivetrain.awd_front_split",
        BgParamType::F32,
        BgParamDefault::F32(0.5),
    )
    .with_label("AWD front axle torque fraction")
    .with_range(0.0, 1.0),
    BgParamSpec::with_default(
        "differential.mode",
        BgParamType::F32,
        BgParamDefault::F32(0.0),
    )
    .with_label("axle differential (0=open 1=LSD 2=locked)")
    .with_range(0.0, 2.0),
    BgParamSpec::with_default(
        "differential.lsd_bias",
        BgParamType::F32,
        BgParamDefault::F32(3.0),
    )
    .with_label("limited-slip torque bias ratio")
    .with_range(1.0, 20.0),
    BgParamSpec::with_default(
        "differential.lsd_preload_nm",
        BgParamType::F32,
        BgParamDefault::F32(12.0),
    )
    .with_label("limited-slip preload N*m")
    .with_range(0.0, 250.0),
    BgParamSpec::with_default(
        "brakes.front_bias",
        BgParamType::F32,
        BgParamDefault::F32(0.60),
    )
    .with_label("service brake front fraction")
    .with_range(0.0, 1.0),
    BgParamSpec::with_default(
        "brakes.handbrake_force",
        BgParamType::F32,
        BgParamDefault::F32(650.0),
    )
    .with_label("handbrake force N")
    .with_range(0.0, 4000.0),
    BgParamSpec::with_default(
        "brakes.handbrake_axle",
        BgParamType::F32,
        BgParamDefault::F32(1.0),
    )
    .with_label("handbrake axle (0=front 1=rear)")
    .with_range(0.0, 1.0),
    BgParamSpec::with_default(
        "engine.engine_braking_nm",
        BgParamType::F32,
        BgParamDefault::F32(1.8),
    )
    .with_label("engine braking crank torque Nm")
    .with_range(0.0, 300.0),
    BgParamSpec::with_default(
        "assist.abs_enabled",
        BgParamType::Bool,
        BgParamDefault::Bool(false),
    )
    .with_label("ABS enabled"),
    BgParamSpec::with_default(
        "assist.abs_target_slip",
        BgParamType::F32,
        BgParamDefault::F32(0.15),
    )
    .with_label("ABS slip limit")
    .with_range(0.02, 0.95),
    BgParamSpec::with_default(
        "assist.abs_min_speed",
        BgParamType::F32,
        BgParamDefault::F32(1.5),
    )
    .with_label("ABS minimum speed m/s")
    .with_range(0.0, 20.0),
    BgParamSpec::with_default(
        "assist.abs_release_rate",
        BgParamType::F32,
        BgParamDefault::F32(18.0),
    )
    .with_label("ABS pressure release per s")
    .with_range(0.0, 100.0),
    BgParamSpec::with_default(
        "assist.abs_apply_rate",
        BgParamType::F32,
        BgParamDefault::F32(8.0),
    )
    .with_label("ABS pressure reapply per s")
    .with_range(0.0, 100.0),
    BgParamSpec::with_default(
        "assist.tcs_enabled",
        BgParamType::Bool,
        BgParamDefault::Bool(false),
    )
    .with_label("TCS enabled"),
    BgParamSpec::with_default(
        "assist.tcs_target_slip",
        BgParamType::F32,
        BgParamDefault::F32(0.15),
    )
    .with_label("TCS positive wheelspin target")
    .with_range(0.01, 1.0),
    BgParamSpec::with_default(
        "assist.tcs_response",
        BgParamType::F32,
        BgParamDefault::F32(15.0),
    )
    .with_label("TCS torque response per s")
    .with_range(0.1, 100.0),
    BgParamSpec::with_default(
        "assist.esc_enabled",
        BgParamType::Bool,
        BgParamDefault::Bool(false),
    )
    .with_label("ESC enabled"),
    BgParamSpec::with_default(
        "assist.esc_min_speed",
        BgParamType::F32,
        BgParamDefault::F32(2.0),
    )
    .with_label("ESC minimum speed m/s")
    .with_range(0.0, 30.0),
    BgParamSpec::with_default(
        "assist.esc_yaw_deadband",
        BgParamType::F32,
        BgParamDefault::F32(0.12),
    )
    .with_label("ESC yaw rate deadband rad/s")
    .with_range(0.0, 2.0),
    BgParamSpec::with_default(
        "assist.esc_max_brake_fraction",
        BgParamType::F32,
        BgParamDefault::F32(0.65),
    )
    .with_label("ESC max wheel brake fraction")
    .with_range(0.0, 1.0),
    BgParamSpec::with_default(
        "aero.air_density",
        BgParamType::F32,
        BgParamDefault::F32(1.225),
    )
    .with_label("air density kg/m3")
    .with_range(0.0, 3.0),
    BgParamSpec::with_default(
        "aero.drag_coefficient",
        BgParamType::F32,
        BgParamDefault::F32(0.40),
    )
    .with_label("aerodynamic Cd")
    .with_range(0.0, 4.0),
    BgParamSpec::with_default(
        "aero.frontal_area",
        BgParamType::F32,
        BgParamDefault::F32(0.75),
    )
    .with_label("aero frontal area m2")
    .with_range(0.0, 25.0),
    BgParamSpec::with_default(
        "aero.downforce_coefficient",
        BgParamType::F32,
        BgParamDefault::F32(0.10),
    )
    .with_label("aero downforce Cl")
    .with_range(0.0, 4.0),
    BgParamSpec::with_default(
        "aero.downforce_area",
        BgParamType::F32,
        BgParamDefault::F32(0.75),
    )
    .with_label("aero downforce area m2")
    .with_range(0.0, 25.0),
    BgParamSpec::with_default(
        "aero.center_local",
        BgParamType::Vec3,
        BgParamDefault::Vec3([0.0, 0.1, 0.0]),
    )
    .with_label("aero centre in local metres"),
    BgParamSpec::with_default(
        "chassis.center_of_mass_offset",
        BgParamType::Vec3,
        BgParamDefault::Vec3([0.0, 0.0, 0.0]),
    )
    .with_label("physical COM offset metres"),
    BgParamSpec::with_default(
        "chassis.inertia_scale",
        BgParamType::Vec3,
        BgParamDefault::Vec3([1.0, 1.0, 1.0]),
    )
    .with_label("local inertia XYZ multipliers"),
    BgParamSpec::with_default(
        "suspension.front_anti_roll_rate",
        BgParamType::F32,
        BgParamDefault::F32(450.0),
    )
    .with_label("front anti-roll N/m")
    .with_range(0.0, 10000.0),
    BgParamSpec::with_default(
        "suspension.rear_anti_roll_rate",
        BgParamType::F32,
        BgParamDefault::F32(380.0),
    )
    .with_label("rear anti-roll N/m")
    .with_range(0.0, 10000.0),
    BgParamSpec::with_default(
        "input.use_actions",
        BgParamType::Bool,
        BgParamDefault::Bool(false),
    )
    .with_label("Read named vehicle axes/actions"),
    BgParamSpec::with_default(
        "input.deadzone",
        BgParamType::F32,
        BgParamDefault::F32(0.08),
    )
    .with_label("Vehicle input deadzone")
    .with_range(0.0, 0.5),
    BgParamSpec::with_default(
        "input.response_curve",
        BgParamType::F32,
        BgParamDefault::F32(1.3),
    )
    .with_label("Vehicle input exponent")
    .with_range(0.2, 4.0),
    BgParamSpec::with_default(
        "input.smoothing",
        BgParamType::F32,
        BgParamDefault::F32(12.0),
    )
    .with_label("Vehicle input response / s")
    .with_range(0.0, 50.0),
];

const WHEEL_PARAM_KEYS: [[&str; 10]; 4] = [
    [
        "wheel_lf.local_position",
        "wheel_lf.radius",
        "wheel_lf.suspension_rest_length",
        "wheel_lf.max_compression",
        "wheel_lf.max_droop",
        "wheel_lf.spring_rate",
        "wheel_lf.damper_rate",
        "wheel_lf.steer",
        "wheel_lf.driven",
        "wheel_lf.brake",
    ],
    [
        "wheel_rf.local_position",
        "wheel_rf.radius",
        "wheel_rf.suspension_rest_length",
        "wheel_rf.max_compression",
        "wheel_rf.max_droop",
        "wheel_rf.spring_rate",
        "wheel_rf.damper_rate",
        "wheel_rf.steer",
        "wheel_rf.driven",
        "wheel_rf.brake",
    ],
    [
        "wheel_lr.local_position",
        "wheel_lr.radius",
        "wheel_lr.suspension_rest_length",
        "wheel_lr.max_compression",
        "wheel_lr.max_droop",
        "wheel_lr.spring_rate",
        "wheel_lr.damper_rate",
        "wheel_lr.steer",
        "wheel_lr.driven",
        "wheel_lr.brake",
    ],
    [
        "wheel_rr.local_position",
        "wheel_rr.radius",
        "wheel_rr.suspension_rest_length",
        "wheel_rr.max_compression",
        "wheel_rr.max_droop",
        "wheel_rr.spring_rate",
        "wheel_rr.damper_rate",
        "wheel_rr.steer",
        "wheel_rr.driven",
        "wheel_rr.brake",
    ],
];

#[derive(Default)]
struct VehicleNodeRuntime {
    dynamics: VehicleWheelDynamics,
    asset_path: String,
    asset: Option<(f32, VehicleController)>,
    idle: VehicleIdle,
    mass_applied_to: u64,
    driver_controls: DrivetrainControls,
    controls_target: u64,
    toggle_held: [bool; 3],
}

#[derive(Default)]
struct VehicleIdle {
    quiet_seconds: f32,
    probe_in: f32,
    contacts: Option<[(u64, f32, Vec3); 4]>,
}

impl VehicleIdle {
    fn can_skip(
        &mut self,
        host: &mut dyn crate::BgHost,
        controller: &VehicleController,
        target: u64,
        dt: f32,
    ) -> bool {
        let Some(contacts) = self.contacts else {
            return false;
        };
        if host.vehicle_body_sleeping(target) {
            self.probe_in -= dt;
            if self.probe_in > 0.0 {
                return true;
            }
            self.probe_in = 0.5;
            if let Some(body) = host.physics_body_state(target) {
                let hits = host.physics_raycast_batch(controller.suspension_queries(body, target));
                if hits
                    .into_iter()
                    .zip(contacts)
                    .all(|(hit, (id, distance, normal))| {
                        hit.is_some_and(|hit| {
                            hit.target == id
                                && (hit.dist - distance).abs() <= 0.01
                                && hit.normal.dot(normal) >= 0.999
                        })
                    })
                {
                    return true;
                }
            }
        }
        if host.vehicle_body_sleeping(target) {
            host.vehicle_wake_body(target);
        }
        *self = Self::default();
        false
    }

    fn observe(
        &mut self,
        host: &mut dyn crate::BgHost,
        target: u64,
        dt: f32,
        step: &VehicleStepResult,
    ) {
        let quiet = step.state.body.linear_velocity.length_squared() < 0.03_f32.powi(2)
            && step.state.body.angular_velocity.length_squared() < 0.03_f32.powi(2)
            && step.wheels.iter().all(|wheel| {
                wheel.load_bearing
                    && wheel.angular_velocity.abs() < 0.1
                    && wheel.contact.is_some_and(|hit| hit.normal.y >= 0.995)
            });
        if !quiet {
            self.quiet_seconds = 0.0;
            return;
        }
        self.quiet_seconds += dt;
        if self.quiet_seconds < 1.0 {
            return;
        }
        self.quiet_seconds = 0.0;
        let contacts = step.wheels.map(|wheel| {
            let hit = wheel.contact.expect("load-bearing wheel on level ground");
            (hit.target, hit.dist, hit.normal)
        });
        if host.vehicle_try_park(target, contacts.map(|contact| contact.0)) {
            self.contacts = Some(contacts);
            // Stagger support checks across the fleet.
            self.probe_in = 0.25 + (target % 16) as f32 / 60.0;
        }
    }
}

fn controller_from_node(node: &BgNode) -> VehicleController {
    let mut controller = VehicleController::default();
    for (wheel, keys) in controller.wheels.iter_mut().zip(WHEEL_PARAM_KEYS.iter()) {
        wheel.local_position =
            Vec3::from_array(node.param_vec3(keys[0], wheel.local_position.to_array()));
        wheel.radius = node.param_f32(keys[1], wheel.radius);
        wheel.suspension_rest_length = node.param_f32(keys[2], wheel.suspension_rest_length);
        wheel.max_compression = node.param_f32(keys[3], wheel.max_compression);
        wheel.max_droop = node.param_f32(keys[4], wheel.max_droop);
        wheel.spring_rate = node.param_f32(keys[5], wheel.spring_rate);
        wheel.damper_rate = node.param_f32(keys[6], wheel.damper_rate);
        wheel.steer = node.param_bool(keys[7], wheel.steer);
        wheel.driven = node.param_bool(keys[8], wheel.driven);
        wheel.brake = node.param_bool(keys[9], wheel.brake);
    }
    fn setting(node: &BgNode, key: &str, fallback: f32, min: f32, max: f32) -> f32 {
        let authored = node.param_f32(key, fallback);
        if authored.is_finite() {
            authored.clamp(min, max)
        } else {
            fallback
        }
    }
    let suspension = &mut controller.suspension;
    suspension.front_anti_roll_rate = setting(
        node,
        "suspension.front_anti_roll_rate",
        suspension.front_anti_roll_rate,
        0.0,
        10000.0,
    );
    suspension.rear_anti_roll_rate = setting(
        node,
        "suspension.rear_anti_roll_rate",
        suspension.rear_anti_roll_rate,
        0.0,
        10000.0,
    );
    let aero = &mut controller.aerodynamics;
    aero.air_density = setting(node, "aero.air_density", aero.air_density, 0.0, 3.0);
    aero.drag_coefficient = setting(
        node,
        "aero.drag_coefficient",
        aero.drag_coefficient,
        0.0,
        4.0,
    );
    aero.frontal_area = setting(node, "aero.frontal_area", aero.frontal_area, 0.0, 25.0);
    aero.downforce_coefficient = setting(
        node,
        "aero.downforce_coefficient",
        aero.downforce_coefficient,
        0.0,
        4.0,
    );
    aero.downforce_area = setting(node, "aero.downforce_area", aero.downforce_area, 0.0, 25.0);
    let authored_center =
        Vec3::from_array(node.param_vec3("aero.center_local", aero.center_local.to_array()));
    if authored_center.is_finite() {
        aero.center_local = authored_center.clamp(Vec3::splat(-20.0), Vec3::splat(20.0));
    }
    let mass = &mut controller.chassis_mass;
    let authored_com = Vec3::from_array(node.param_vec3(
        "chassis.center_of_mass_offset",
        mass.center_of_mass_offset.to_array(),
    ));
    if authored_com.is_finite() {
        mass.center_of_mass_offset = authored_com.clamp(Vec3::splat(-20.0), Vec3::splat(20.0));
    }
    let authored_inertia =
        Vec3::from_array(node.param_vec3("chassis.inertia_scale", mass.inertia_scale.to_array()));
    if authored_inertia.is_finite() {
        mass.inertia_scale = authored_inertia.clamp(Vec3::splat(0.05), Vec3::splat(20.0));
    }
    let tire = &mut controller.tire_model;
    tire.friction = setting(node, "tire.friction", tire.friction, 0.0, 4.0);
    tire.peak_slip_ratio = setting(
        node,
        "tire.peak_slip_ratio",
        tire.peak_slip_ratio,
        0.01,
        2.0,
    );
    tire.peak_slip_angle = setting(
        node,
        "tire.peak_slip_angle",
        tire.peak_slip_angle,
        0.01,
        1.0,
    );
    tire.sliding_grip = setting(node, "tire.sliding_grip", tire.sliding_grip, 0.0, 1.0);
    tire.rolling_resistance = setting(
        node,
        "tire.rolling_resistance",
        tire.rolling_resistance,
        0.0,
        0.2,
    );
    tire.wheel_inertia_factor = setting(
        node,
        "tire.wheel_inertia_factor",
        tire.wheel_inertia_factor,
        0.05,
        10.0,
    );
    tire.reference_speed = setting(
        node,
        "tire.reference_speed",
        tire.reference_speed,
        0.05,
        5.0,
    );
    tire.max_angular_speed = setting(
        node,
        "tire.max_angular_speed",
        tire.max_angular_speed,
        10.0,
        2000.0,
    );
    let assist = &mut controller.assist;
    assist.traction_control = setting(
        node,
        "assist.traction_control",
        assist.traction_control,
        0.0,
        1.0,
    );
    assist.stability_assist = setting(
        node,
        "assist.stability_assist",
        assist.stability_assist,
        0.0,
        4.0,
    );
    assist.abs_enabled = node.param_bool("assist.abs_enabled", assist.abs_enabled);
    assist.tcs_enabled = node.param_bool("assist.tcs_enabled", assist.tcs_enabled);
    assist.esc_enabled = node.param_bool("assist.esc_enabled", assist.esc_enabled);
    assist.abs_target_slip = setting(
        node,
        "assist.abs_target_slip",
        assist.abs_target_slip,
        0.02,
        0.95,
    );
    assist.abs_min_speed = setting(
        node,
        "assist.abs_min_speed",
        assist.abs_min_speed,
        0.0,
        20.0,
    );
    assist.abs_release_rate = setting(
        node,
        "assist.abs_release_rate",
        assist.abs_release_rate,
        0.0,
        100.0,
    );
    assist.abs_apply_rate = setting(
        node,
        "assist.abs_apply_rate",
        assist.abs_apply_rate,
        0.0,
        100.0,
    );
    assist.tcs_target_slip = setting(
        node,
        "assist.tcs_target_slip",
        assist.tcs_target_slip,
        0.01,
        1.0,
    );
    assist.tcs_response = setting(node, "assist.tcs_response", assist.tcs_response, 0.1, 100.0);
    assist.esc_min_speed = setting(
        node,
        "assist.esc_min_speed",
        assist.esc_min_speed,
        0.0,
        30.0,
    );
    assist.esc_yaw_deadband = setting(
        node,
        "assist.esc_yaw_deadband",
        assist.esc_yaw_deadband,
        0.0,
        2.0,
    );
    assist.esc_max_brake_fraction = setting(
        node,
        "assist.esc_max_brake_fraction",
        assist.esc_max_brake_fraction,
        0.0,
        1.0,
    );
    let brakes = &mut controller.brakes;
    brakes.front_bias = setting(node, "brakes.front_bias", brakes.front_bias, 0.0, 1.0);
    brakes.handbrake_force = setting(
        node,
        "brakes.handbrake_force",
        brakes.handbrake_force,
        0.0,
        4000.0,
    );
    brakes.handbrake_axle = if setting(node, "brakes.handbrake_axle", 1.0, 0.0, 1.0) < 0.5 {
        HandbrakeAxle::Front
    } else {
        HandbrakeAxle::Rear
    };
    let steering = &mut controller.steering;
    steering.max_angle_rad = setting(node, "steering.max_angle_deg", 32.0, 5.0, 75.0).to_radians();
    steering.min_angle_rad = setting(node, "steering.min_angle_deg", 8.0, 0.0, 45.0)
        .to_radians()
        .min(steering.max_angle_rad);
    steering.speed_reference = setting(
        node,
        "steering.speed_reference",
        steering.speed_reference,
        0.5,
        100.0,
    );
    steering.max_lateral_accel = setting(
        node,
        "steering.max_lateral_accel",
        steering.max_lateral_accel,
        0.0,
        25.0,
    );
    steering.input_rate = setting(node, "steering.input_rate", steering.input_rate, 0.1, 50.0);
    steering.return_rate = setting(
        node,
        "steering.return_rate",
        steering.return_rate,
        0.1,
        50.0,
    );

    let drivetrain = &mut controller.drivetrain;
    drivetrain.peak_torque_nm = setting(
        node,
        "engine.peak_torque_nm",
        drivetrain.peak_torque_nm,
        0.0,
        2000.0,
    );
    drivetrain.engine_braking_nm = setting(
        node,
        "engine.engine_braking_nm",
        drivetrain.engine_braking_nm,
        0.0,
        300.0,
    );
    drivetrain.idle_rpm = setting(node, "engine.idle_rpm", drivetrain.idle_rpm, 100.0, 2500.0);
    drivetrain.redline_rpm = setting(
        node,
        "engine.redline_rpm",
        drivetrain.redline_rpm,
        drivetrain.idle_rpm + 500.0,
        14000.0,
    );
    drivetrain.peak_torque_rpm = setting(
        node,
        "engine.peak_torque_rpm",
        drivetrain.peak_torque_rpm,
        drivetrain.idle_rpm + 1.0,
        drivetrain.redline_rpm - 1.0,
    );
    drivetrain.throttle_response = setting(
        node,
        "engine.throttle_response",
        drivetrain.throttle_response,
        0.1,
        50.0,
    );
    drivetrain.clutch_response = setting(
        node,
        "engine.clutch_response",
        drivetrain.clutch_response,
        0.1,
        80.0,
    );
    for (i, ratio) in drivetrain.forward_ratios.iter_mut().enumerate() {
        let key = [
            "gearbox.ratio_1",
            "gearbox.ratio_2",
            "gearbox.ratio_3",
            "gearbox.ratio_4",
            "gearbox.ratio_5",
        ][i];
        *ratio = setting(node, key, *ratio, 0.1, 10.0);
    }
    drivetrain.reverse_ratio = setting(
        node,
        "gearbox.reverse_ratio",
        drivetrain.reverse_ratio,
        0.1,
        10.0,
    );
    drivetrain.final_drive = setting(
        node,
        "gearbox.final_drive",
        drivetrain.final_drive,
        0.1,
        10.0,
    );
    drivetrain.efficiency = setting(node, "gearbox.efficiency", drivetrain.efficiency, 0.0, 1.0);
    drivetrain.upshift_rpm = setting(
        node,
        "gearbox.upshift_rpm",
        drivetrain.upshift_rpm,
        drivetrain.idle_rpm + 200.0,
        drivetrain.redline_rpm - 1.0,
    );
    drivetrain.downshift_rpm = setting(
        node,
        "gearbox.downshift_rpm",
        drivetrain.downshift_rpm,
        drivetrain.idle_rpm,
        drivetrain.upshift_rpm - 1.0,
    );
    drivetrain.shift_duration = setting(
        node,
        "gearbox.shift_duration",
        drivetrain.shift_duration,
        0.01,
        2.0,
    );
    drivetrain.direction_change_speed = setting(
        node,
        "gearbox.direction_change_speed",
        drivetrain.direction_change_speed,
        0.01,
        5.0,
    );
    let layout = setting(node, "drivetrain.layout", 2.0, 0.0, 2.0);
    drivetrain.drive_layout = if layout < 0.5 {
        DriveLayout::Fwd
    } else if layout < 1.5 {
        DriveLayout::Rwd
    } else {
        DriveLayout::Awd
    };
    drivetrain.awd_front_split = setting(
        node,
        "drivetrain.awd_front_split",
        drivetrain.awd_front_split,
        0.0,
        1.0,
    );
    drivetrain.differential = match setting(node, "differential.mode", 0.0, 0.0, 2.0).round() as i32
    {
        2 => DifferentialMode::Locked,
        1 => DifferentialMode::LimitedSlip,
        _ => DifferentialMode::Open,
    };
    drivetrain.lsd_torque_bias_ratio = setting(
        node,
        "differential.lsd_bias",
        drivetrain.lsd_torque_bias_ratio,
        1.0,
        20.0,
    );
    drivetrain.lsd_preload_nm = setting(
        node,
        "differential.lsd_preload_nm",
        drivetrain.lsd_preload_nm,
        0.0,
        250.0,
    );
    controller
}

/// Shape joystick/trigger values without degrading the digital end points.
/// Deadzone is remapped so an analog value of 1 always stays 1.
fn shape_vehicle_axis(raw: f32, deadzone: f32, exponent: f32, signed: bool) -> f32 {
    let v = if raw.is_finite() {
        raw.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let v = if signed { v } else { v.max(0.0) };
    let deadzone = if deadzone.is_finite() {
        deadzone.clamp(0.0, 0.5)
    } else {
        0.08
    };
    let exponent = if exponent.is_finite() {
        exponent.clamp(0.2, 4.0)
    } else {
        1.3
    };
    let t = ((v.abs() - deadzone).max(0.0) / (1.0 - deadzone)).clamp(0.0, 1.0);
    v.signum() * t.powf(exponent)
}

fn smooth_vehicle_axis(from: f32, to: f32, speed: f32, dt: f32) -> f32 {
    let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
    let rate = if speed.is_finite() {
        speed.clamp(0.0, 50.0)
    } else {
        12.0
    };
    if rate == 0.0 {
        return to;
    } // 0 disables filtering, not input itself.
    from + (to - from) * (1.0 - (-rate * dt).exp())
}

/// Move one position on the R/N/1..5 manual shifter track.
fn manual_shift(
    current: crate::vehicle::TransmissionGear,
    direction: i32,
) -> crate::vehicle::TransmissionGear {
    use crate::vehicle::TransmissionGear;
    let index = (current.display_index() + direction).clamp(-1, 5);
    match index {
        -1 => TransmissionGear::Reverse,
        0 => TransmissionGear::Neutral,
        1 => TransmissionGear::Forward1,
        2 => TransmissionGear::Forward2,
        3 => TransmissionGear::Forward3,
        4 => TransmissionGear::Forward4,
        _ => TransmissionGear::Forward5,
    }
}

pub struct VehicleControllerStep;

impl BgNodeDef for VehicleControllerStep {
    fn kind_id(&self) -> &'static str {
        "vehicle-controller"
    }

    fn title(&self) -> &'static str {
        "Vehicle: 4-wheel controller"
    }

    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }

    fn access(&self) -> BgNodeAccess {
        VEHICLE_ACCESS
    }

    fn params(&self) -> &'static [BgParamSpec] {
        VEHICLE_PARAMS
    }

    fn inputs(&self) -> &'static [BgPort] {
        VEHICLE_IN
    }

    fn outputs(&self) -> &'static [BgPort] {
        VEHICLE_OUT
    }

    fn bake(&self, node: &BgNode) -> Result<Option<Arc<dyn std::any::Any + Send + Sync>>, String> {
        Ok(Some(Arc::new(controller_from_node(node))))
    }

    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let target = own_or(cx.self_id, cx.eval_in_entity(4));
        let controls_enabled = cx.eval_in_bool(5);
        // A nonempty config path is authoritative: missing or invalid assets
        // fail closed rather than silently driving with unrelated defaults.
        // Per-instance script_params.vehicle_config overrides the shared
        // graph's config.asset, enabling independent cars with the same .geb.
        let asset_path = cx
            .plan
            .graph
            .var_slot("vehicle_config")
            .and_then(|slot| cx.rt.vars.get(slot))
            .and_then(|value| match value {
                BgValue::Str(path) if !path.is_empty() => Some(path.as_str()),
                _ => None,
            })
            .unwrap_or_else(|| node.param_str("config.asset"));
        let changed = cx
            .rt
            .local_ref::<VehicleNodeRuntime>(cx.node)
            .is_none_or(|runtime| runtime.asset_path != asset_path);
        if changed {
            let asset_path = asset_path.to_owned();
            let runtime = cx.rt.local_entry(cx.node, VehicleNodeRuntime::default);
            runtime.asset_path = asset_path;
            runtime.idle = VehicleIdle::default();
            runtime.driver_controls = DrivetrainControls::default();
            let asset_path = runtime.asset_path.as_str();
            if !asset_path.is_empty() {
                runtime.mass_applied_to = 0;
                runtime.asset = cx
                    .host
                    .vehicle_config_source(asset_path)
                    .and_then(|source| match VehicleConfig::parse(&source) {
                        Ok(asset) => Some(asset),
                        Err(error) => {
                            log::warn!("VehicleConfig {asset_path}: {error}");
                            None
                        }
                    })
                    .and_then(|asset| {
                        let unknown = asset.parameters.keys().find(|key| {
                            !VEHICLE_PARAMS.iter().any(|spec| spec.name == key.as_str())
                        });
                        if let Some(key) = unknown {
                            log::warn!("VehicleConfig {asset_path}: unknown parameter {key}");
                            return None;
                        }
                        let configured = controller_from_node(&asset.applied_to(node));
                        let positions = configured.wheels.map(|w| w.local_position.to_array());
                        if let Err(error) = asset.check_wheel_geometry(positions) {
                            log::warn!("VehicleConfig {asset_path}: {error}");
                            return None;
                        }
                        Some((asset.mass_kg, configured))
                    });
                if runtime.asset.is_none() {
                    log::warn!("VehicleConfig {asset_path} could not be loaded or validated");
                }
            } else {
                runtime.asset = None;
                runtime.mass_applied_to = 0;
            }
        }
        let runtime = cx.rt.local_entry(cx.node, VehicleNodeRuntime::default);
        let (controller, configured_mass) = if runtime.asset_path.is_empty() {
            (cx.baked::<VehicleController>().copied(), None)
        } else {
            runtime.asset.map_or((None, None), |(mass, configured)| {
                (Some(configured), Some(mass))
            })
        };
        let Some(authored_controller) = controller else {
            cx.next();
            return;
        };
        if let Some(mass) = configured_mass {
            let runtime = cx.rt.local_entry(cx.node, VehicleNodeRuntime::default);
            if runtime.mass_applied_to != target {
                if !cx.host.physics_set_body_mass(target, mass) {
                    // A host without physical mass support must not pretend
                    // the config has been applied to the live chassis.
                    cx.next();
                    return;
                }
                cx.rt
                    .local_entry(cx.node, VehicleNodeRuntime::default)
                    .mass_applied_to = target;
            }
        }
        let use_actions = node.param_bool("input.use_actions", false);
        let selector_input = cx.eval_in_f32(6);
        let manual_selector_available =
            use_actions && selector_input > -0.5 && selector_input < 0.5;
        let mut commands = cx.host.vehicle_take_drivetrain_commands(target);
        let runtime = cx.rt.local_entry(cx.node, VehicleNodeRuntime::default);
        if runtime.controls_target != target {
            runtime.controls_target = target;
            runtime.idle = VehicleIdle::default();
            runtime.driver_controls = DrivetrainControls::default();
            runtime.toggle_held = [false; 3];
        }
        for (index, (action, command)) in [
            ("vehicle_toggle_awd", DrivetrainCommand::ToggleAwd),
            (
                "vehicle_toggle_diff_lock",
                DrivetrainCommand::ToggleDiffLock,
            ),
            (
                "vehicle_toggle_parking_brake",
                DrivetrainCommand::ToggleParkingBrake,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let held = use_actions && cx.frame.input.action_down(action);
            if controls_enabled && held && !runtime.toggle_held[index] {
                commands.push(command);
            }
            runtime.toggle_held[index] = held;
        }
        // Initialize before commands, so a first-tick gear request survives
        // the solver's target-change reset.
        if runtime.dynamics.entity != target {
            runtime.dynamics = VehicleWheelDynamics {
                entity: target,
                abs_pressures: [1.0; 4],
                ..Default::default()
            };
        }
        if controls_enabled && use_actions {
            for command in commands {
                if matches!(
                    command,
                    DrivetrainCommand::Automatic | DrivetrainCommand::SelectGear(_)
                ) && !manual_selector_available
                {
                    continue;
                }
                runtime
                    .driver_controls
                    .apply(command, &authored_controller, &mut runtime.dynamics);
            }
        }
        let mut controller = runtime.driver_controls.effective(authored_controller);
        cx.host.vehicle_resource_limits(target, &mut controller);
        let parking_brake =
            runtime.driver_controls.parking_brake || cx.host.vehicle_auxiliary_handbrake(target);
        let allow_idle = !controls_enabled && node.param_bool("idle.sleep", false);
        let runtime = cx.rt.local_entry(cx.node, VehicleNodeRuntime::default);
        if !allow_idle || runtime.dynamics.entity != target {
            if controls_enabled && runtime.idle.contacts.is_some() {
                cx.host.vehicle_wake_body(target);
            }
            runtime.idle = VehicleIdle::default();
        } else if runtime
            .idle
            .can_skip(cx.host, &controller, target, cx.frame.dt)
        {
            cx.host.vehicle_resource_idle_tick(target, cx.frame.dt);
            cx.next();
            return;
        }
        // Old graphs keep connected ports; opt-in reads standard action/axis
        // names from the same BgFrame used by keyboard and gamepad.
        let (throttle, brake, steer, handbrake) = if use_actions {
            (
                cx.frame.input.axis("vehicle_throttle"),
                cx.frame.input.axis("vehicle_brake"),
                cx.frame.input.axis("vehicle_steer"),
                if cx.frame.input.action_down("vehicle_handbrake") {
                    1.0
                } else {
                    0.0
                },
            )
        } else {
            (
                cx.eval_in_f32(1),
                cx.eval_in_f32(2),
                cx.eval_in_f32(3),
                cx.eval_in_f32(7),
            )
        };
        let deadzone = node.param_f32("input.deadzone", 0.08);
        let response = node.param_f32("input.response_curve", 1.3);
        let smoothing = node.param_f32("input.smoothing", 12.0);
        let wanted = if !controls_enabled {
            VehicleInput::default()
        } else if use_actions {
            VehicleInput {
                throttle: shape_vehicle_axis(throttle, deadzone, response, true),
                brake: shape_vehicle_axis(brake, deadzone, response, false),
                steer: shape_vehicle_axis(steer, deadzone, response, true),
            }
        } else {
            // Legacy .geb input ports keep their previous exact semantics.
            VehicleInput {
                throttle,
                brake,
                steer,
            }
            .sanitized()
        };
        let wanted_handbrake = if parking_brake {
            1.0
        } else if !controls_enabled {
            0.0
        } else if use_actions {
            shape_vehicle_axis(handbrake, deadzone, response, false)
        } else {
            handbrake.clamp(0.0, 1.0)
        };
        let visual_entities: [u64; 4] = std::array::from_fn(|i| {
            let override_id = cx.eval_in_entity(8 + i as u32);
            if override_id != 0 {
                override_id
            } else {
                cx.host.vehicle_wheel_mesh(target, i)
            }
        });
        let visual_mounts = controller.wheels;
        let selector = if selector_input <= -0.5 {
            GearSelector::Reverse
        } else if selector_input >= 1.5 {
            GearSelector::Neutral
        } else if selector_input >= 0.5 {
            GearSelector::Drive
        } else {
            GearSelector::Automatic
        };
        let result = {
            // Local to the owning Behavior graph node, not a global map:
            // persists across fixed ticks and resets when Play restarts.
            let dynamics = cx.rt.local_entry(cx.node, VehicleNodeRuntime::default);
            let dynamics = &mut dynamics.dynamics;
            // Disabled driver controls release immediately; do not retain
            // residual throttle after exiting a vehicle.
            let smoothing = if controls_enabled { smoothing } else { 0.0 };
            let filter = |old, new| {
                if !controls_enabled || !use_actions {
                    new
                } else {
                    smooth_vehicle_axis(old, new, smoothing, cx.frame.dt)
                }
            };
            dynamics.input_filtered.throttle =
                filter(dynamics.input_filtered.throttle, wanted.throttle);
            dynamics.input_filtered.brake = filter(dynamics.input_filtered.brake, wanted.brake);
            dynamics.input_filtered.steer = filter(dynamics.input_filtered.steer, wanted.steer);
            dynamics.handbrake_filtered = if parking_brake {
                1.0
            } else {
                filter(dynamics.handbrake_filtered, wanted_handbrake)
            };
            if parking_brake {
                dynamics.input_filtered.throttle = 0.0;
                dynamics.throttle_applied = 0.0;
            }

            // Rising edge from the held action, not frame-pressed, avoids
            // applying one shift several times during multiple fixed steps.
            let up =
                controls_enabled && use_actions && cx.frame.input.action_down("vehicle_shift_up");
            let down =
                controls_enabled && use_actions && cx.frame.input.action_down("vehicle_shift_down");
            let up_edge = up && !dynamics.shift_up_held;
            let down_edge = down && !dynamics.shift_down_held;
            dynamics.shift_up_held = up;
            dynamics.shift_down_held = down;
            if selector != GearSelector::Automatic || !use_actions {
                dynamics.selector = selector;
            } else if (up_edge ^ down_edge)
                && DrivetrainControls::gear_selector_available(&authored_controller)
            {
                if dynamics.selector != GearSelector::Manual {
                    dynamics.requested_gear = dynamics.gear;
                }
                dynamics.selector = GearSelector::Manual;
                dynamics.requested_gear =
                    manual_shift(dynamics.requested_gear, if up_edge { 1 } else { -1 });
            }
            controller.fixed_pre_step_with_controls(
                cx.host,
                target,
                dynamics.input_filtered,
                dynamics.handbrake_filtered,
                cx.frame.dt,
                dynamics,
            )
        };
        if let Some(step) = result {
            if allow_idle {
                cx.rt
                    .local_entry(cx.node, VehicleNodeRuntime::default)
                    .idle
                    .observe(cx.host, target, cx.frame.dt, &step);
            }
            // Snapshot input and force results after the solver has finished;
            // keep the host call separate from mutable runtime borrow.
            let (filtered_input, filtered_handbrake, selector, requested_gear) = {
                let state = cx.rt.local_entry(cx.node, VehicleNodeRuntime::default);
                (
                    state.dynamics.input_filtered,
                    state.dynamics.handbrake_filtered,
                    state.dynamics.selector,
                    state.dynamics.requested_gear,
                )
            };
            let mut report = crate::vehicle_debug::VehicleTelemetry::from_step(
                target,
                &step,
                &controller,
                filtered_input,
                filtered_handbrake,
            );
            report.awd_available =
                use_actions && DrivetrainControls::awd_available(&authored_controller);
            report.diff_lock_available &= use_actions;
            report.parking_brake_available &= use_actions;
            report.gear_selector_available = manual_selector_available
                && DrivetrainControls::gear_selector_available(&authored_controller);
            report.parking_brake = parking_brake;
            report.automatic = selector != GearSelector::Manual;
            report.requested_gear = if report.automatic {
                report.gear
            } else {
                requested_gear.display_index()
            };
            cx.host
                .vehicle_resource_tick(target, &step, cx.frame.dt, controls_enabled);
            cx.host.vehicle_report(report);
            let visuals = std::array::from_fn(|i| BgVehicleWheelVisual {
                entity: visual_entities[i],
                mount: visual_mounts[i].local_position,
                suspension_length: step.wheels[i].suspension_length,
                steer_angle: step.wheels[i].steer_angle,
                rotation_angle: step.wheels[i].rotation_angle,
                spin_delta: step.wheels[i].angular_velocity * cx.frame.dt,
            });
            cx.host.vehicle_wheel_visuals(target, visuals);
        }
        if cx
            .plan
            .incoming_data
            .values()
            .any(|edge| edge.from_node == cx.node && edge.from_port != 0)
        {
            cx.set_payload(result);
        }
        cx.next();
    }

    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let result = cx.payload::<Option<VehicleStepResult>>().copied().flatten();
        if (78..85).contains(&port) {
            return Some(match port {
                78 => BgValue::Vec3(result.map_or(Vec3::ZERO, |s| s.aerodynamic_drag).to_array()),
                79 => BgValue::Vec3(
                    result
                        .map_or(Vec3::ZERO, |s| s.aerodynamic_downforce)
                        .to_array(),
                ),
                80 => BgValue::Bool(result.is_some_and(|s| s.aerodynamic_applied)),
                81..=84 => BgValue::F32(
                    result.map_or(0.0, |s| s.wheels[(port - 81) as usize].anti_roll_force),
                ),
                _ => return None,
            });
        }
        if port == 77 {
            return Some(BgValue::F32(result.map_or(0.0, |s| s.esc_brake_total)));
        }
        if (53..77).contains(&port) {
            let wheel_index = ((port - 53) / 6) as usize;
            let wheel = result.map(|state| state.wheels[wheel_index]);
            return Some(BgValue::F32(match (port - 53) % 6 {
                0 => wheel.map_or(0.0, |w| w.service_brake_torque),
                1 => wheel.map_or(0.0, |w| w.handbrake_torque),
                2 => wheel.map_or(0.0, |w| w.engine_brake_torque),
                3 => wheel.map_or(0.0, |w| w.esc_brake_torque),
                4 => wheel.map_or(1.0, |w| w.abs_pressure),
                5 => wheel.map_or(0.0, |w| w.tcs_cut),
                _ => return None,
            }));
        }
        if (37..53).contains(&port) {
            let wheel_index = ((port - 37) / 4) as usize;
            let wheel = result.map(|state| state.wheels[wheel_index]);
            return Some(BgValue::F32(match (port - 37) % 4 {
                0 => wheel.map_or(0.0, |w| w.angular_velocity),
                1 => wheel.map_or(0.0, |w| w.rotation_angle),
                2 => wheel.map_or(0.0, |w| w.drive_torque),
                3 => wheel.map_or(0.0, |w| w.brake_torque),
                _ => return None,
            }));
        }
        if (32..37).contains(&port) {
            return Some(BgValue::F32(match port {
                32 => result.map_or(0.0, |s| s.engine_rpm),
                33 => result.map_or(0.0, |s| s.gear.display_index() as f32),
                34 => result.map_or(0.0, |s| s.engine_torque),
                35 => result.map_or(0.0, |s| s.gear_ratio),
                36 => result.map_or(0.0, |s| s.steer_input),
                _ => return None,
            }));
        }
        if (24..32).contains(&port) {
            let wheel_index = ((port - 24) / 2) as usize;
            let wheel = result.map(|state| state.wheels[wheel_index]);
            return Some(BgValue::F32(if (port - 24) % 2 == 0 {
                wheel.map_or(0.0, |w| w.slip_ratio)
            } else {
                wheel.map_or(0.0, |w| w.slip_angle)
            }));
        }
        if (4..24).contains(&port) {
            let wheel_index = ((port - 4) / 5) as usize;
            let field = (port - 4) % 5;
            let wheel = result.map(|state| state.wheels[wheel_index]);
            let contact = wheel.and_then(|state| state.contact);
            return Some(match field {
                0 => BgValue::Bool(wheel.is_some_and(|state| state.grounded)),
                1 => BgValue::Vec3(contact.map_or(Vec3::ZERO, |hit| hit.point).to_array()),
                2 => BgValue::Vec3(contact.map_or(Vec3::ZERO, |hit| hit.normal).to_array()),
                3 => BgValue::F32(wheel.map_or(0.0, |state| state.compression)),
                4 => BgValue::F32(wheel.map_or(0.0, |state| state.normal_load)),
                _ => return None,
            });
        }
        Some(match port {
            1 => BgValue::Bool(result.is_some()),
            2 => BgValue::F32(result.map_or(0.0, |r| r.grounded_wheels as f32)),
            3 => BgValue::F32(result.map_or(0.0, |r| r.state.speed)),
            _ => return None,
        })
    }
}

pub fn vehicle_defs() -> Vec<Arc<dyn BgNodeDef>> {
    vec![
        Arc::new(VehicleControllerStep),
        Arc::new(crate::vehicle_possession::VehiclePossession),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::BgParamValue;
    use crate::registry::BgNodeDef;

    #[test]
    fn shaped_vehicle_inputs_preserve_analog_and_keyboard_endpoints() {
        assert_eq!(shape_vehicle_axis(0.03, 0.1, 1.5, true), 0.0);
        assert_eq!(shape_vehicle_axis(-0.02, 0.1, 1.5, true), 0.0);
        assert_eq!(shape_vehicle_axis(1.0, 0.1, 1.5, true), 1.0);
        assert_eq!(shape_vehicle_axis(-1.0, 0.1, 1.5, true), -1.0);
        let analog = shape_vehicle_axis(0.7, 0.1, 1.5, true);
        assert!(analog > 0.0 && analog < 1.0);
        assert_eq!(shape_vehicle_axis(-0.7, 0.1, 1.5, false), 0.0);
        assert_eq!(smooth_vehicle_axis(0.0, 1.0, 0.0, 1.0 / 60.0), 1.0);
        let s = smooth_vehicle_axis(0.0, 1.0, 12.0, 1.0 / 60.0);
        assert!(s > 0.0 && s < 1.0);
        assert!(smooth_vehicle_axis(s, 1.0, 12.0, 1.0 / 60.0) > s);
    }

    #[test]
    fn manual_gear_track_includes_reverse_neutral_and_five_forward_gears() {
        use crate::vehicle::TransmissionGear as G;
        assert_eq!(manual_shift(G::Reverse, 1), G::Neutral);
        assert_eq!(manual_shift(G::Neutral, 1), G::Forward1);
        assert_eq!(manual_shift(G::Forward1, 1), G::Forward2);
        assert_eq!(manual_shift(G::Forward5, 1), G::Forward5);
        assert_eq!(manual_shift(G::Forward1, -1), G::Neutral);
        assert_eq!(manual_shift(G::Reverse, -1), G::Reverse);
    }

    #[test]
    fn vehicle_node_exposes_wheel_tire_steering_and_powertrain_parameters() {
        let def = VehicleControllerStep;
        assert_eq!(
            def.params().len(),
            2 + 4 * 10 + 10 + 23 + 5 + 16 + 10 + 4 + 1
        );
        assert_eq!(
            def.outputs().len(),
            4 + 4 * 5 + 4 * 2 + 5 + 4 * 4 + 4 * 6 + 1 + 7
        );
        assert_eq!(def.inputs().len(), 12);
        let node = def.default_node(9, [0.0, 0.0]);
        assert_eq!(node.param_str("config.asset"), "");
        let config = controller_from_node(&node);
        assert!(config.wheels[0].steer && config.wheels[1].steer);
        assert!(!config.wheels[2].steer && !config.wheels[3].steer);
        assert_eq!(config.wheels[0].local_position.x, -0.90);

        let mut edited = node;
        edited.params.insert(
            "wheel_lf.spring_rate".to_string(),
            BgParamValue::F32(1700.0),
        );
        edited
            .params
            .insert("wheel_rf.radius".to_string(), BgParamValue::F32(0.40));
        edited.params.insert(
            "wheel_lr.local_position".to_string(),
            BgParamValue::Vec3([-0.8, 0.2, 1.0]),
        );
        edited
            .params
            .insert("wheel_rr.brake".to_string(), BgParamValue::Bool(false));
        let config = controller_from_node(&edited);
        assert_eq!(config.wheels[0].spring_rate, 1700.0);
        assert_eq!(config.wheels[1].radius, 0.40);
        assert_eq!(config.wheels[2].local_position, Vec3::new(-0.8, 0.2, 1.0));
        assert!(!config.wheels[3].brake);
        assert_eq!(config.wheels[3].spring_rate, 1200.0);
        edited
            .params
            .insert("tire.sliding_grip".to_string(), BgParamValue::F32(0.55));
        edited
            .params
            .insert("tire.peak_slip_ratio".to_string(), BgParamValue::F32(0.18));
        let config = controller_from_node(&edited);
        assert!((config.tire_model.sliding_grip - 0.55).abs() < 1e-5);
        assert!((config.tire_model.peak_slip_ratio - 0.18).abs() < 1e-5);
        assert_eq!(config.tire_model.friction, 1.15);
        assert!((config.steering.max_angle_rad.to_degrees() - 32.0).abs() < 1e-4);
        assert_eq!(config.steering.max_lateral_accel, 7.0);
        assert_eq!(config.drivetrain.peak_torque_nm, 22.0);
        assert!((config.tire_model.rolling_resistance - 0.015).abs() < 1e-6);
        assert_eq!(config.chassis_mass.inertia_scale, Vec3::ONE);
        assert_eq!(config.chassis_mass.center_of_mass_offset, Vec3::ZERO);
        assert_eq!(config.suspension.front_anti_roll_rate, 450.0);
        assert_eq!(config.drivetrain.drive_layout, DriveLayout::Awd);
        assert_eq!(config.drivetrain.differential, DifferentialMode::Open);
        edited.params.insert(
            "steering.max_angle_deg".to_string(),
            BgParamValue::F32(45.0),
        );
        edited.params.insert(
            "steering.max_lateral_accel".to_string(),
            BgParamValue::F32(6.5),
        );
        edited
            .params
            .insert("gearbox.final_drive".to_string(), BgParamValue::F32(4.2));
        edited
            .params
            .insert("engine.peak_torque_nm".to_string(), BgParamValue::F32(30.0));
        edited
            .params
            .insert("drivetrain.layout".to_string(), BgParamValue::F32(1.0));
        edited
            .params
            .insert("differential.mode".to_string(), BgParamValue::F32(1.0));
        edited
            .params
            .insert("differential.lsd_bias".to_string(), BgParamValue::F32(4.5));
        let config = controller_from_node(&edited);
        assert!((config.steering.max_angle_rad.to_degrees() - 45.0).abs() < 1e-4);
        assert_eq!(config.steering.max_lateral_accel, 6.5);
        assert_eq!(config.drivetrain.final_drive, 4.2);
        assert_eq!(config.drivetrain.peak_torque_nm, 30.0);
        assert_eq!(config.drivetrain.drive_layout, DriveLayout::Rwd);
        assert_eq!(
            config.drivetrain.differential,
            DifferentialMode::LimitedSlip
        );
        assert_eq!(config.drivetrain.lsd_torque_bias_ratio, 4.5);
        assert_eq!(config.brakes.front_bias, 0.60);
        assert_eq!(config.brakes.handbrake_axle, HandbrakeAxle::Rear);
        assert!(!config.assist.abs_enabled);
        assert!(!config.assist.tcs_enabled);
        assert!(!config.assist.esc_enabled);
        edited
            .params
            .insert("brakes.front_bias".to_string(), BgParamValue::F32(0.75));
        edited
            .params
            .insert("brakes.handbrake_axle".to_string(), BgParamValue::F32(0.0));
        edited
            .params
            .insert("assist.abs_enabled".to_string(), BgParamValue::Bool(true));
        edited
            .params
            .insert("assist.tcs_enabled".to_string(), BgParamValue::Bool(true));
        edited
            .params
            .insert("assist.esc_enabled".to_string(), BgParamValue::Bool(true));
        let config = controller_from_node(&edited);
        assert_eq!(config.brakes.front_bias, 0.75);
        assert_eq!(config.brakes.handbrake_axle, HandbrakeAxle::Front);
        assert!(
            config.assist.abs_enabled && config.assist.tcs_enabled && config.assist.esc_enabled
        );
        edited.params.insert(
            "chassis.center_of_mass_offset".to_string(),
            BgParamValue::Vec3([0.0, -0.3, 0.15]),
        );
        edited.params.insert(
            "chassis.inertia_scale".to_string(),
            BgParamValue::Vec3([1.5, 0.7, 1.2]),
        );
        edited
            .params
            .insert("aero.drag_coefficient".to_string(), BgParamValue::F32(0.32));
        edited.params.insert(
            "suspension.front_anti_roll_rate".to_string(),
            BgParamValue::F32(850.0),
        );
        let config = controller_from_node(&edited);
        assert_eq!(
            config.chassis_mass.center_of_mass_offset,
            Vec3::new(0.0, -0.3, 0.15)
        );
        assert_eq!(config.chassis_mass.inertia_scale, Vec3::new(1.5, 0.7, 1.2));
        assert_eq!(config.aerodynamics.drag_coefficient, 0.32);
        assert_eq!(config.suspension.front_anti_roll_rate, 850.0);
    }
}
