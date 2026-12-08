//! Behavior wrapper for the four-contact-patch vehicle controller.
//!
//! The graph owns scheduling and input composition. The physics node is an
//! action intended to live under `on-pre-physics` / `BgSchedule::FixedPre`.

use crate::cx::{own_or, EvalCx, ExecCx};
use crate::model::{
    data_in, data_out, BgNode, BgParamDefault, BgParamSpec, BgParamType, BgPort, BgType, BgValue,
    EXEC_IN, EXEC_NEXT,
};
use crate::registry::{BgNodeAccess, BgNodeCategory, BgNodeDef};
use crate::vehicle::{VehicleController, VehicleInput, VehicleStepResult, VehicleWheelDynamics};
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
];

// Each wheel has independent, editable node parameters. They default to
// VehicleController's physical calibration and remain omitted from old .geb
// assets until explicitly changed. No dynamic string allocation in FixedPre.
const VEHICLE_PARAMS: &[BgParamSpec] = &[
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
    BgParamSpec::with_default(
        "tire.friction",
        BgParamType::F32,
        BgParamDefault::F32(1.15),
    )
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
        BgParamDefault::F32(1.5),
    )
    .with_label("rolling resistance")
    .with_range(0.0, 100.0),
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
    let tire = &mut controller.tire_model;
    tire.friction = setting(node, "tire.friction", tire.friction, 0.0, 4.0);
    tire.peak_slip_ratio = setting(
        node, "tire.peak_slip_ratio", tire.peak_slip_ratio, 0.01, 2.0
    );
    tire.peak_slip_angle = setting(
        node, "tire.peak_slip_angle", tire.peak_slip_angle, 0.01, 1.0
    );
    tire.sliding_grip = setting(node, "tire.sliding_grip", tire.sliding_grip, 0.0, 1.0);
    tire.rolling_resistance = setting(
        node, "tire.rolling_resistance", tire.rolling_resistance, 0.0, 100.0
    );
    tire.wheel_inertia_factor = setting(
        node, "tire.wheel_inertia_factor", tire.wheel_inertia_factor, 0.05, 10.0
    );
    tire.reference_speed = setting(
        node, "tire.reference_speed", tire.reference_speed, 0.05, 5.0
    );
    tire.max_angular_speed = setting(
        node, "tire.max_angular_speed", tire.max_angular_speed, 10.0, 2000.0
    );
    let assist = &mut controller.assist;
    assist.traction_control = setting(
        node, "assist.traction_control", assist.traction_control, 0.0, 1.0
    );
    assist.stability_assist = setting(
        node, "assist.stability_assist", assist.stability_assist, 0.0, 4.0
    );
    controller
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

    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let target = own_or(cx.self_id, cx.eval_in_entity(4));
        let throttle = cx.eval_in_f32(1);
        let brake = cx.eval_in_f32(2);
        let steer = cx.eval_in_f32(3);
        let input = if cx.eval_in_bool(5) {
            VehicleInput {
                throttle,
                brake,
                steer,
            }
        } else {
            VehicleInput::default()
        };
        let controller = controller_from_node(node);
        let result = {
            // Local to the owning Behavior graph node, not a global map:
            // persists across fixed ticks and resets when Play restarts.
            let dynamics = cx
                .rt
                .local_entry(cx.node, VehicleWheelDynamics::default);
            controller.fixed_pre_step_with_dynamics(
                cx.host,
                target,
                input,
                cx.frame.dt,
                dynamics,
            )
        };
        cx.set_payload::<Option<VehicleStepResult>>(result);
        cx.next();
    }

    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let result = cx
            .payload::<Option<VehicleStepResult>>()
            .copied()
            .flatten();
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
    vec![Arc::new(VehicleControllerStep)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::BgParamValue;
    use crate::registry::BgNodeDef;

    #[test]
    fn vehicle_node_exposes_all_forty_per_wheel_parameters() {
        let def = VehicleControllerStep;
        assert_eq!(def.params().len(), 4 * 10 + 10);
        assert_eq!(def.outputs().len(), 4 + 4 * 5 + 4 * 2);
        let node = def.default_node(9, [0.0, 0.0]);
        let config = controller_from_node(&node);
        assert!(config.wheels[0].steer && config.wheels[1].steer);
        assert!(!config.wheels[2].steer && !config.wheels[3].steer);
        assert_eq!(config.wheels[0].local_position.x, -0.90);

        let mut edited = node;
        edited.params.insert(
            "wheel_lf.spring_rate".to_string(),
            BgParamValue::F32(1700.0),
        );
        edited.params.insert(
            "wheel_rf.radius".to_string(),
            BgParamValue::F32(0.40),
        );
        edited.params.insert(
            "wheel_lr.local_position".to_string(),
            BgParamValue::Vec3([-0.8, 0.2, 1.0]),
        );
        edited.params.insert(
            "wheel_rr.brake".to_string(),
            BgParamValue::Bool(false),
        );
        let config = controller_from_node(&edited);
        assert_eq!(config.wheels[0].spring_rate, 1700.0);
        assert_eq!(config.wheels[1].radius, 0.40);
        assert_eq!(config.wheels[2].local_position, Vec3::new(-0.8, 0.2, 1.0));
        assert!(!config.wheels[3].brake);
        assert_eq!(config.wheels[3].spring_rate, 1200.0);
        edited.params.insert(
            "tire.sliding_grip".to_string(),
            BgParamValue::F32(0.55),
        );
        edited.params.insert(
            "tire.peak_slip_ratio".to_string(),
            BgParamValue::F32(0.18),
        );
        let config = controller_from_node(&edited);
        assert!((config.tire_model.sliding_grip - 0.55).abs() < 1e-5);
        assert!((config.tire_model.peak_slip_ratio - 0.18).abs() < 1e-5);
        assert_eq!(config.tire_model.friction, 1.15);
    }
}
