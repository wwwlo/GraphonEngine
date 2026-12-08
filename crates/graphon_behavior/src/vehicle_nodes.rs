//! Behavior wrapper for the four-contact-patch vehicle controller.
//!
//! The graph owns scheduling and input composition. The physics node is an
//! action intended to live under `on-pre-physics` / `BgSchedule::FixedPre`.

use crate::cx::{own_or, EvalCx, ExecCx};
use crate::model::{data_in, data_out, BgNode, BgPort, BgType, BgValue, EXEC_IN, EXEC_NEXT};
use crate::registry::{BgNodeAccess, BgNodeCategory, BgNodeDef};
use crate::vehicle::{VehicleController, VehicleInput, VehicleStepResult};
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
];

const VEHICLE_OUT: &[BgPort] = &[
    EXEC_NEXT,
    data_out("выполнено", BgType::Bool),
    data_out("колёс на земле", BgType::F32),
    data_out("скорость, м/с", BgType::F32),
];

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

    fn inputs(&self) -> &'static [BgPort] {
        VEHICLE_IN
    }

    fn outputs(&self) -> &'static [BgPort] {
        VEHICLE_OUT
    }

    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let target = own_or(cx.self_id, cx.eval_in_entity(4));
        let input = VehicleInput {
            throttle: cx.eval_in_f32(1),
            brake: cx.eval_in_f32(2),
            steer: cx.eval_in_f32(3),
        };
        let result =
            VehicleController::default().fixed_pre_step(cx.host, target, input, cx.frame.dt);
        cx.set_payload::<Option<VehicleStepResult>>(result);
        cx.next();
    }

    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let result = cx
            .payload::<Option<VehicleStepResult>>()
            .copied()
            .flatten();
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
