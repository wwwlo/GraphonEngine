//! Физический API узлов Behavior (main-thread, только живой Play-world).
//! Для непрерывных сил используйте событие on-pre-physics.
use crate::cx::{own_or, EvalCx, ExecCx};
use crate::host::BgRayHit;
use crate::model::{data_in, data_out, BgNode, BgPort, BgType, BgValue, EXEC_IN, EXEC_NEXT};
use crate::registry::{BgNodeAccess, BgNodeCategory, BgNodeDef};
use glam::Vec3;
use std::sync::Arc;

const READ: BgNodeAccess = BgNodeAccess {
    reads_world: true,
    ..BgNodeAccess::MAIN_THREAD
};
const WRITE: BgNodeAccess = BgNodeAccess {
    writes_world: true,
    ..BgNodeAccess::MAIN_THREAD
};

fn vector(v: [f32; 3]) -> Vec3 {
    Vec3::from_array(v)
}

const STATE_IN: &[BgPort] = &[data_in("тело (0 = себя)", BgValue::Entity(0))];
const STATE_OUT: &[BgPort] = &[
    data_out("существует", BgType::Bool),
    data_out("позиция", BgType::Vec3),
    data_out("скорость, м/с", BgType::Vec3),
    data_out("вращение, рад/с", BgType::Vec3),
    data_out("масса, кг", BgType::F32),
    // Новые выходы в конце сохраняют индексы старых графов.
    data_out("вперёд (-Z)", BgType::Vec3),
    data_out("вправо (+X)", BgType::Vec3),
    data_out("вверх (+Y)", BgType::Vec3),
];

pub struct PhysicsBodyState;
impl BgNodeDef for PhysicsBodyState {
    fn kind_id(&self) -> &'static str {
        "physics-body-state"
    }
    fn title(&self) -> &'static str {
        "Физика: состояние тела"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn access(&self) -> BgNodeAccess {
        READ
    }
    fn inputs(&self) -> &'static [BgPort] {
        STATE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        STATE_OUT
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let target = own_or(cx.self_id, cx.eval_in_entity(0));
        let state = cx.host.physics_body_state(target);
        Some(match port {
            0 => BgValue::Bool(state.is_some()),
            1 => BgValue::Vec3(state.map_or(Vec3::ZERO, |s| s.position).to_array()),
            2 => BgValue::Vec3(state.map_or(Vec3::ZERO, |s| s.linear_velocity).to_array()),
            3 => BgValue::Vec3(state.map_or(Vec3::ZERO, |s| s.angular_velocity).to_array()),
            4 => BgValue::F32(state.map_or(0.0, |s| s.mass)),
            5 => BgValue::Vec3(state.map_or(Vec3::ZERO, |s| s.forward).to_array()),
            6 => BgValue::Vec3(state.map_or(Vec3::ZERO, |s| s.right).to_array()),
            7 => BgValue::Vec3(state.map_or(Vec3::ZERO, |s| s.up).to_array()),
            _ => return None,
        })
    }
}

const POINT_IN: &[BgPort] = &[
    data_in("тело (0 = себя)", BgValue::Entity(0)),
    data_in("точка мира", BgValue::Vec3([0.0, 0.0, 0.0])),
];
const POINT_OUT: &[BgPort] = &[
    data_out("скорость точки, м/с", BgType::Vec3),
    data_out("существует", BgType::Bool),
];
pub struct PhysicsPointVelocity;
impl BgNodeDef for PhysicsPointVelocity {
    fn kind_id(&self) -> &'static str {
        "physics-point-velocity"
    }
    fn title(&self) -> &'static str {
        "Физика: скорость в точке"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn access(&self) -> BgNodeAccess {
        READ
    }
    fn inputs(&self) -> &'static [BgPort] {
        POINT_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        POINT_OUT
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let target = own_or(cx.self_id, cx.eval_in_entity(0));
        let point = vector(cx.eval_in_vec3(1));
        let velocity = if point.is_finite() {
            cx.host.physics_velocity_at_point(target, point)
        } else {
            None
        };
        Some(match port {
            0 => BgValue::Vec3(velocity.unwrap_or(Vec3::ZERO).to_array()),
            1 => BgValue::Bool(velocity.is_some()),
            _ => return None,
        })
    }
}

/// Canonical public alias. The historical node kind
/// `physics-point-velocity` remains registered for existing .geb assets.
pub struct PhysicsVelocityAtPoint;
impl BgNodeDef for PhysicsVelocityAtPoint {
    fn kind_id(&self) -> &'static str {
        "physics-velocity-at-point"
    }
    fn title(&self) -> &'static str {
        "Физика: скорость в точке"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn access(&self) -> BgNodeAccess {
        READ
    }
    fn inputs(&self) -> &'static [BgPort] {
        POINT_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        POINT_OUT
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let target = own_or(cx.self_id, cx.eval_in_entity(0));
        let point = vector(cx.eval_in_vec3(1));
        let velocity = if point.is_finite() {
            cx.host.physics_velocity_at_point(target, point)
        } else {
            None
        };
        Some(match port {
            0 => BgValue::Vec3(velocity.unwrap_or(Vec3::ZERO).to_array()),
            1 => BgValue::Bool(velocity.is_some()),
            _ => return None,
        })
    }
}

const VECTOR_IN: &[BgPort] = &[
    EXEC_IN,
    data_in("вектор мира", BgValue::Vec3([0.0, 0.0, 0.0])),
    data_in("тело (0 = себя)", BgValue::Entity(0)),
];
const WRITE_OUT: &[BgPort] = &[EXEC_NEXT, data_out("применено", BgType::Bool)];
macro_rules! vector_action {
    ($name:ident, $kind:literal, $title:literal, $method:ident) => {
        pub struct $name;
        impl BgNodeDef for $name {
            fn kind_id(&self) -> &'static str {
                $kind
            }
            fn title(&self) -> &'static str {
                $title
            }
            fn category(&self) -> BgNodeCategory {
                BgNodeCategory::Actions
            }
            fn access(&self) -> BgNodeAccess {
                WRITE
            }
            fn inputs(&self) -> &'static [BgPort] {
                VECTOR_IN
            }
            fn outputs(&self) -> &'static [BgPort] {
                WRITE_OUT
            }
            fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
                let v = vector(cx.eval_in_vec3(1));
                let target = own_or(cx.self_id, cx.eval_in_entity(2));
                let applied = v.is_finite() && cx.host.$method(target, v);
                cx.set_payload(applied);
                cx.next();
            }
            fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
                (port == 1).then(|| BgValue::Bool(cx.payload::<bool>().copied().unwrap_or(false)))
            }
        }
    };
}
vector_action!(
    PhysicsApplyForce,
    "physics-apply-force",
    "Физика: сила",
    physics_apply_force
);
vector_action!(
    PhysicsApplyTorque,
    "physics-apply-torque",
    "Физика: момент",
    physics_apply_torque
);
vector_action!(
    PhysicsApplyImpulse,
    "physics-apply-impulse",
    "Физика: импульс",
    physics_apply_impulse
);

const FORCE_POINT_IN: &[BgPort] = &[
    EXEC_IN,
    data_in("сила, Н", BgValue::Vec3([0.0, 0.0, 0.0])),
    data_in("точка мира", BgValue::Vec3([0.0, 0.0, 0.0])),
    data_in("тело (0 = себя)", BgValue::Entity(0)),
];
pub struct PhysicsForceAtPoint;
impl BgNodeDef for PhysicsForceAtPoint {
    fn kind_id(&self) -> &'static str {
        "physics-force-at-point"
    }
    fn title(&self) -> &'static str {
        "Физика: сила в точке"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn access(&self) -> BgNodeAccess {
        WRITE
    }
    fn inputs(&self) -> &'static [BgPort] {
        FORCE_POINT_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        WRITE_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let force = vector(cx.eval_in_vec3(1));
        let point = vector(cx.eval_in_vec3(2));
        let target = own_or(cx.self_id, cx.eval_in_entity(3));
        let applied = force.is_finite()
            && point.is_finite()
            && cx.host.physics_apply_force_at_point(target, force, point);
        cx.set_payload(applied);
        cx.next();
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        (port == 1).then(|| BgValue::Bool(cx.payload::<bool>().copied().unwrap_or(false)))
    }
}

/// Canonical public alias. The historical node kind
/// `physics-force-at-point` remains registered for existing .geb assets.
pub struct PhysicsApplyForceAtPoint;
impl BgNodeDef for PhysicsApplyForceAtPoint {
    fn kind_id(&self) -> &'static str {
        "physics-apply-force-at-point"
    }
    fn title(&self) -> &'static str {
        "Физика: сила в точке"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn access(&self) -> BgNodeAccess {
        WRITE
    }
    fn inputs(&self) -> &'static [BgPort] {
        FORCE_POINT_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        WRITE_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let force = vector(cx.eval_in_vec3(1));
        let point = vector(cx.eval_in_vec3(2));
        let target = own_or(cx.self_id, cx.eval_in_entity(3));
        let applied = force.is_finite()
            && point.is_finite()
            && cx.host.physics_apply_force_at_point(target, force, point);
        cx.set_payload(applied);
        cx.next();
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        (port == 1).then(|| BgValue::Bool(cx.payload::<bool>().copied().unwrap_or(false)))
    }
}

const RAY_IN: &[BgPort] = &[
    EXEC_IN,
    data_in("начало", BgValue::Vec3([0.0, 0.0, 0.0])),
    data_in("направление", BgValue::Vec3([0.0, -1.0, 0.0])),
    data_in("длина, м", BgValue::F32(2.0)),
    data_in("маска слоёв", BgValue::F32(65535.0)),
    data_in("исключить (0 = себя)", BgValue::Entity(0)),
];
const RAY_OUT: &[BgPort] = &[
    EXEC_NEXT,
    data_out("попал", BgType::Bool),
    data_out("тело", BgType::Entity),
    data_out("расстояние, м", BgType::F32),
    data_out("точка", BgType::Vec3),
    data_out("нормаль", BgType::Vec3),
    // Append-only: старые графы сохраняют индексы 0..5.
    data_out("материал uid", BgType::Entity),
    data_out("трение", BgType::F32),
    data_out("упругость", BgType::F32),
];
pub struct PhysicsRaycast;
impl BgNodeDef for PhysicsRaycast {
    fn kind_id(&self) -> &'static str {
        "physics-raycast"
    }
    fn title(&self) -> &'static str {
        "Физика: луч по слоям"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn access(&self) -> BgNodeAccess {
        READ
    }
    fn inputs(&self) -> &'static [BgPort] {
        RAY_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        RAY_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let origin = vector(cx.eval_in_vec3(1));
        let dir = vector(cx.eval_in_vec3(2));
        let max_dist = cx.eval_in_f32(3);
        let mask = cx.eval_in_f32(4);
        let exclude = own_or(cx.self_id, cx.eval_in_entity(5));
        let hit = if origin.is_finite()
            && dir.is_finite()
            && max_dist.is_finite()
            && max_dist > 0.0
            && mask.is_finite()
        {
            cx.host.physics_raycast(
                origin,
                dir,
                max_dist,
                mask.clamp(0.0, 65535.0) as u16,
                exclude,
            )
        } else {
            None
        };
        cx.set_payload::<Option<BgRayHit>>(hit);
        cx.next();
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let hit = cx.payload::<Option<BgRayHit>>().and_then(|h| *h);
        let surface = hit
            .and_then(|h| cx.host.physics_surface(h.target))
            .unwrap_or_default();
        Some(match port {
            1 => BgValue::Bool(hit.is_some()),
            2 => BgValue::Entity(hit.map_or(0, |h| h.target)),
            3 => BgValue::F32(hit.map_or(0.0, |h| h.dist)),
            4 => BgValue::Vec3(hit.map_or(Vec3::ZERO, |h| h.point).to_array()),
            5 => BgValue::Vec3(hit.map_or(Vec3::ZERO, |h| h.normal).to_array()),
            6 => BgValue::Entity(surface.material),
            7 => BgValue::F32(surface.friction),
            8 => BgValue::F32(surface.restitution),
            _ => return None,
        })
    }
}

pub fn physics_defs() -> Vec<Arc<dyn BgNodeDef>> {
    vec![
        Arc::new(PhysicsBodyState),
        Arc::new(PhysicsPointVelocity),
        Arc::new(PhysicsVelocityAtPoint),
        Arc::new(PhysicsApplyForce),
        Arc::new(PhysicsApplyTorque),
        Arc::new(PhysicsApplyImpulse),
        Arc::new(PhysicsForceAtPoint),
        Arc::new(PhysicsApplyForceAtPoint),
        Arc::new(PhysicsRaycast),
    ]
}
