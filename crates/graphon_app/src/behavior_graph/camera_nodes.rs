//! Управление камерой и игровым вводом через BgHost.
use std::sync::Arc;

use graphon_behavior::{
    data_in, data_out, exec_port, BgNode, BgNodeCategory, BgNodeDef, BgPort, BgType, BgValue,
    EvalCx, ExecCx, EXEC_IN, EXEC_NEXT,
};

pub(super) fn camera_defs() -> Vec<Arc<dyn BgNodeDef>> {
    vec![
        Arc::new(SetActiveCamera),
        Arc::new(GetActiveCamera),
        Arc::new(GetCameraTransform),
        Arc::new(ControlAction::Player),
        Arc::new(ControlAction::Camera),
        Arc::new(GetControlState),
    ]
}

const ACTION_OUT: &[BgPort] = &[EXEC_NEXT, exec_port("ошибка")];

struct SetActiveCamera;

impl BgNodeDef for SetActiveCamera {
    fn kind_id(&self) -> &'static str {
        "set-active-camera"
    }

    fn title(&self) -> &'static str {
        "Активная камера"
    }

    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }

    fn inputs(&self) -> &'static [BgPort] {
        const IN: &[BgPort] = &[EXEC_IN, data_in("камера", BgValue::Entity(0))];
        IN
    }

    fn outputs(&self) -> &'static [BgPort] {
        ACTION_OUT
    }

    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let target = cx.eval_in_entity(1);
        let camera = if target == 0 { cx.self_id } else { target };
        if cx.host.activate_camera(camera) {
            cx.next();
        } else {
            cx.walk_to(1);
        }
    }
}

struct GetActiveCamera;

impl BgNodeDef for GetActiveCamera {
    fn kind_id(&self) -> &'static str {
        "get-active-camera"
    }

    fn title(&self) -> &'static str {
        "Текущая камера"
    }

    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }

    fn inputs(&self) -> &'static [BgPort] {
        &[]
    }

    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[data_out("камера", BgType::Entity)];
        OUT
    }

    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        (port == 0).then(|| BgValue::Entity(cx.host.active_camera()))
    }
}

struct GetCameraTransform;

impl BgNodeDef for GetCameraTransform {
    fn kind_id(&self) -> &'static str {
        "get-camera-transform"
    }

    fn title(&self) -> &'static str {
        "Поза камеры"
    }

    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }

    fn inputs(&self) -> &'static [BgPort] {
        const IN: &[BgPort] = &[data_in("камера", BgValue::Entity(0))];
        IN
    }

    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[
            data_out("позиция", BgType::Vec3),
            data_out("взгляд", BgType::Vec3),
            data_out("yaw, рад", BgType::F32),
            data_out("pitch, рад", BgType::F32),
            data_out("roll, рад", BgType::F32),
            data_out("валидно", BgType::Bool),
        ];
        OUT
    }

    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let camera = cx.eval_in_entity(0);
        let pose = cx.host.camera_pose(camera);
        let (position, yaw, pitch, roll) = pose.unwrap_or_default();
        let direction = if pose.is_some() {
            crate::world::camera_dir(yaw, pitch)
        } else {
            glam::Vec3::ZERO
        };
        match port {
            0 => Some(BgValue::Vec3(position.to_array())),
            1 => Some(BgValue::Vec3(direction.to_array())),
            2 => Some(BgValue::F32(yaw)),
            3 => Some(BgValue::F32(pitch)),
            4 => Some(BgValue::F32(roll)),
            5 => Some(BgValue::Bool(pose.is_some())),
            _ => None,
        }
    }
}

enum ControlAction {
    Player,
    Camera,
}

impl BgNodeDef for ControlAction {
    fn kind_id(&self) -> &'static str {
        match self {
            Self::Player => "set-player-control",
            Self::Camera => "set-camera-control",
        }
    }

    fn title(&self) -> &'static str {
        match self {
            Self::Player => "Управление игроком",
            Self::Camera => "Управление камерой",
        }
    }

    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }

    fn inputs(&self) -> &'static [BgPort] {
        const IN: &[BgPort] = &[EXEC_IN, data_in("включить", BgValue::Bool(true))];
        IN
    }

    fn outputs(&self) -> &'static [BgPort] {
        ACTION_OUT
    }

    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let enabled = cx.eval_in_bool(1);
        let success = match self {
            Self::Player => cx.host.set_player_control(enabled),
            Self::Camera => cx.host.set_camera_control(enabled),
        };
        if success {
            cx.next();
        } else {
            cx.walk_to(1);
        }
    }
}

struct GetControlState;

impl BgNodeDef for GetControlState {
    fn kind_id(&self) -> &'static str {
        "get-control-state"
    }

    fn title(&self) -> &'static str {
        "Состояние управления"
    }

    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }

    fn inputs(&self) -> &'static [BgPort] {
        &[]
    }

    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[
            data_out("игрок", BgType::Bool),
            data_out("камера", BgType::Bool),
        ];
        OUT
    }

    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        match port {
            0 => Some(BgValue::Bool(cx.host.player_control_enabled())),
            1 => Some(BgValue::Bool(cx.host.camera_control_enabled())),
            _ => None,
        }
    }
}
