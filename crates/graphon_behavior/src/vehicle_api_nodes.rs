//! Расширенный публичный Vehicle/Physics API Behavior.
//!
//! Ноды в этом модуле не знают о `graphon_app::World`: вся работа идёт
//! исключительно через `BgHost`. Это позволяет реализовать wheel solver
//! как обычный Behavior-план без доступа к внутренностям приложения.

use crate::cx::{own_or, EvalCx, ExecCx};
use crate::host::{BgPhysicsRayHit, BgPhysicsRayQuery, BG_PHYSICS_BATCH_RAYS};
use crate::model::{data_in, data_out, BgNode, BgPort, BgType, BgValue, EXEC_IN, EXEC_NEXT};
use crate::registry::{BgNodeAccess, BgNodeCategory, BgNodeDef};
use glam::{Mat4, Vec3};
use std::sync::Arc;

const READ: BgNodeAccess = BgNodeAccess {
    reads_world: true,
    ..BgNodeAccess::MAIN_THREAD
};
const WRITE: BgNodeAccess = BgNodeAccess {
    writes_world: true,
    ..BgNodeAccess::MAIN_THREAD
};

fn v3(v: [f32; 3]) -> Vec3 {
    Vec3::from_array(v)
}

// -----------------------------------------------------------------------------
// Four-ray batch
// -----------------------------------------------------------------------------

const BATCH_IN: &[BgPort] = &[
    EXEC_IN,
    data_in("луч 0: начало", BgValue::Vec3([0.0, 0.0, 0.0])),
    data_in("луч 0: направление", BgValue::Vec3([0.0, -1.0, 0.0])),
    data_in("луч 1: начало", BgValue::Vec3([0.0, 0.0, 0.0])),
    data_in("луч 1: направление", BgValue::Vec3([0.0, -1.0, 0.0])),
    data_in("луч 2: начало", BgValue::Vec3([0.0, 0.0, 0.0])),
    data_in("луч 2: направление", BgValue::Vec3([0.0, -1.0, 0.0])),
    data_in("луч 3: начало", BgValue::Vec3([0.0, 0.0, 0.0])),
    data_in("луч 3: направление", BgValue::Vec3([0.0, -1.0, 0.0])),
    data_in("длина, м", BgValue::F32(2.0)),
    data_in("маска слоёв", BgValue::F32(65535.0)),
    data_in("исключить (0 = себя)", BgValue::Entity(0)),
];

const BATCH_OUT: &[BgPort] = &[
    EXEC_NEXT,
    data_out("0: попал", BgType::Bool),
    data_out("0: тело", BgType::Entity),
    data_out("0: расстояние", BgType::F32),
    data_out("0: точка", BgType::Vec3),
    data_out("0: нормаль", BgType::Vec3),
    data_out("0: материал uid", BgType::Entity),
    data_out("0: трение", BgType::F32),
    data_out("0: упругость", BgType::F32),
    data_out("1: попал", BgType::Bool),
    data_out("1: тело", BgType::Entity),
    data_out("1: расстояние", BgType::F32),
    data_out("1: точка", BgType::Vec3),
    data_out("1: нормаль", BgType::Vec3),
    data_out("1: материал uid", BgType::Entity),
    data_out("1: трение", BgType::F32),
    data_out("1: упругость", BgType::F32),
    data_out("2: попал", BgType::Bool),
    data_out("2: тело", BgType::Entity),
    data_out("2: расстояние", BgType::F32),
    data_out("2: точка", BgType::Vec3),
    data_out("2: нормаль", BgType::Vec3),
    data_out("2: материал uid", BgType::Entity),
    data_out("2: трение", BgType::F32),
    data_out("2: упругость", BgType::F32),
    data_out("3: попал", BgType::Bool),
    data_out("3: тело", BgType::Entity),
    data_out("3: расстояние", BgType::F32),
    data_out("3: точка", BgType::Vec3),
    data_out("3: нормаль", BgType::Vec3),
    data_out("3: материал uid", BgType::Entity),
    data_out("3: трение", BgType::F32),
    data_out("3: упругость", BgType::F32),
    // Append-only road grip telemetry; existing 1..32 port indexes are stable.
    data_out("0: продольное сцепление шин", BgType::F32),
    data_out("0: боковое сцепление шин", BgType::F32),
    data_out("1: продольное сцепление шин", BgType::F32),
    data_out("1: боковое сцепление шин", BgType::F32),
    data_out("2: продольное сцепление шин", BgType::F32),
    data_out("2: боковое сцепление шин", BgType::F32),
    data_out("3: продольное сцепление шин", BgType::F32),
    data_out("3: боковое сцепление шин", BgType::F32),
];

pub struct PhysicsRaycastBatch;

impl BgNodeDef for PhysicsRaycastBatch {
    fn kind_id(&self) -> &'static str {
        "physics-raycast-batch"
    }

    fn title(&self) -> &'static str {
        "Физика: 4 луча одним batch"
    }

    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }

    fn access(&self) -> BgNodeAccess {
        READ
    }

    fn inputs(&self) -> &'static [BgPort] {
        BATCH_IN
    }

    fn outputs(&self) -> &'static [BgPort] {
        BATCH_OUT
    }

    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let max_dist = cx.eval_in_f32(9);
        let mask = cx.eval_in_f32(10);
        let exclude = own_or(cx.self_id, cx.eval_in_entity(11));
        let queries: [BgPhysicsRayQuery; BG_PHYSICS_BATCH_RAYS] =
            std::array::from_fn(|i| BgPhysicsRayQuery {
                origin: v3(cx.eval_in_vec3(1 + (i as u32) * 2)),
                dir: v3(cx.eval_in_vec3(2 + (i as u32) * 2)),
                max_dist,
                mask: if mask.is_finite() {
                    mask.clamp(0.0, 65535.0) as u16
                } else {
                    0
                },
                exclude,
            });
        let hits = cx.host.physics_raycast_batch(queries);
        cx.set_payload::<[Option<BgPhysicsRayHit>; BG_PHYSICS_BATCH_RAYS]>(hits);
        cx.next();
    }

    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        if port == 0 {
            return None;
        }
        if (33..41).contains(&port) {
            let wheel = ((port - 33) / 2) as usize;
            let surface = cx
                .payload::<[Option<BgPhysicsRayHit>; BG_PHYSICS_BATCH_RAYS]>()
                .and_then(|hits| hits[wheel])
                .map_or(Default::default(), |hit| hit.surface);
            let grip = if (port - 33) % 2 == 0 {
                surface.vehicle_grip_longitudinal
            } else {
                surface.vehicle_grip_lateral
            };
            return Some(BgValue::F32(grip.unwrap_or(surface.friction)));
        }
        let offset = port - 1;
        let wheel = (offset / 8) as usize;
        let field = offset % 8;
        if wheel >= BG_PHYSICS_BATCH_RAYS {
            return None;
        }
        let hit = cx
            .payload::<[Option<BgPhysicsRayHit>; BG_PHYSICS_BATCH_RAYS]>()
            .and_then(|hits| hits[wheel]);
        let surface = hit.map_or(Default::default(), |h| h.surface);
        Some(match field {
            0 => BgValue::Bool(hit.is_some()),
            1 => BgValue::Entity(hit.map_or(0, |h| h.target)),
            2 => BgValue::F32(hit.map_or(0.0, |h| h.dist)),
            3 => BgValue::Vec3(hit.map_or(Vec3::ZERO, |h| h.point).to_array()),
            4 => BgValue::Vec3(hit.map_or(Vec3::ZERO, |h| h.normal).to_array()),
            5 => BgValue::Entity(surface.material),
            6 => BgValue::F32(surface.friction),
            7 => BgValue::F32(surface.restitution),
            _ => return None,
        })
    }
}

// -----------------------------------------------------------------------------
// Mass / inertia
// -----------------------------------------------------------------------------

const MASS_IN: &[BgPort] = &[data_in("тело (0 = себя)", BgValue::Entity(0))];
const MASS_OUT: &[BgPort] = &[
    data_out("существует", BgType::Bool),
    data_out("масса, кг", BgType::F32),
    data_out("локальная инерция", BgType::Vec3),
    data_out("обратная локальная инерция", BgType::Vec3),
];

pub struct PhysicsMassProperties;

impl BgNodeDef for PhysicsMassProperties {
    fn kind_id(&self) -> &'static str {
        "physics-mass-properties"
    }

    fn title(&self) -> &'static str {
        "Физика: масса и inertia"
    }

    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }

    fn access(&self) -> BgNodeAccess {
        READ
    }

    fn inputs(&self) -> &'static [BgPort] {
        MASS_IN
    }

    fn outputs(&self) -> &'static [BgPort] {
        MASS_OUT
    }

    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let target = own_or(cx.self_id, cx.eval_in_entity(0));
        let props = cx.host.physics_mass_properties(target);
        Some(match port {
            0 => BgValue::Bool(props.is_some()),
            1 => BgValue::F32(props.map_or(0.0, |p| p.mass)),
            2 => BgValue::Vec3(props.map_or(Vec3::ZERO, |p| p.local_inertia).to_array()),
            3 => BgValue::Vec3(
                props
                    .map_or(Vec3::ZERO, |p| p.local_inverse_inertia)
                    .to_array(),
            ),
            _ => return None,
        })
    }
}

// -----------------------------------------------------------------------------
// Local/world conversion
// -----------------------------------------------------------------------------

const TRANSFORM_VEC_IN: &[BgPort] = &[
    data_in("сущность (0 = себя)", BgValue::Entity(0)),
    data_in("вектор", BgValue::Vec3([0.0, 0.0, 0.0])),
];
const TRANSFORM_VEC_OUT: &[BgPort] = &[
    data_out("результат", BgType::Vec3),
    data_out("существует", BgType::Bool),
];

macro_rules! transform_vec_node {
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
                BgNodeCategory::Data
            }

            fn access(&self) -> BgNodeAccess {
                READ
            }

            fn inputs(&self) -> &'static [BgPort] {
                TRANSFORM_VEC_IN
            }

            fn outputs(&self) -> &'static [BgPort] {
                TRANSFORM_VEC_OUT
            }

            fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
                let target = own_or(cx.self_id, cx.eval_in_entity(0));
                let value = v3(cx.eval_in_vec3(1));
                let result = cx.host.$method(target, value);
                Some(match port {
                    0 => BgValue::Vec3(result.unwrap_or(Vec3::ZERO).to_array()),
                    1 => BgValue::Bool(result.is_some()),
                    _ => return None,
                })
            }
        }
    };
}

transform_vec_node!(
    LocalToWorldPoint,
    "local-to-world-point",
    "Transform: local → world point",
    local_to_world_point
);
transform_vec_node!(
    WorldToLocalPoint,
    "world-to-local-point",
    "Transform: world → local point",
    world_to_local_point
);
transform_vec_node!(
    LocalToWorldDirection,
    "local-to-world-direction",
    "Transform: local → world direction",
    local_to_world_direction
);
transform_vec_node!(
    WorldToLocalDirection,
    "world-to-local-direction",
    "Transform: world → local direction",
    world_to_local_direction
);

// -----------------------------------------------------------------------------
// Local transform write for child visuals
// -----------------------------------------------------------------------------

const SET_LOCAL_IN: &[BgPort] = &[
    EXEC_IN,
    data_in("позиция local", BgValue::Vec3([0.0, 0.0, 0.0])),
    data_in("поворот local, °", BgValue::Vec3([0.0, 0.0, 0.0])),
    data_in("масштаб local", BgValue::Vec3([1.0, 1.0, 1.0])),
    data_in("сущность (0 = себя)", BgValue::Entity(0)),
];
const SET_LOCAL_OUT: &[BgPort] = &[EXEC_NEXT, data_out("применено", BgType::Bool)];

pub struct SetLocalTransform;

impl BgNodeDef for SetLocalTransform {
    fn kind_id(&self) -> &'static str {
        "set-local-transform"
    }

    fn title(&self) -> &'static str {
        "Transform: задать local"
    }

    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }

    fn access(&self) -> BgNodeAccess {
        WRITE
    }

    fn inputs(&self) -> &'static [BgPort] {
        SET_LOCAL_IN
    }

    fn outputs(&self) -> &'static [BgPort] {
        SET_LOCAL_OUT
    }

    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let position = v3(cx.eval_in_vec3(1));
        let rotation_deg = v3(cx.eval_in_vec3(2));
        let rotation = Vec3::new(
            rotation_deg.x.to_radians(),
            rotation_deg.y.to_radians(),
            rotation_deg.z.to_radians(),
        );
        let scale = v3(cx.eval_in_vec3(3));
        let target = own_or(cx.self_id, cx.eval_in_entity(4));
        let finite = position.is_finite() && rotation.is_finite() && scale.is_finite();
        let applied = if finite {
            let local = Mat4::from_translation(position)
                * Mat4::from_rotation_y(rotation.y)
                * Mat4::from_rotation_x(rotation.x)
                * Mat4::from_rotation_z(rotation.z)
                * Mat4::from_scale(scale);
            cx.host.set_entity_local_transform(target, local)
        } else {
            false
        };
        cx.set_payload(applied);
        cx.next();
    }

    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        (port == 1).then(|| BgValue::Bool(cx.payload::<bool>().copied().unwrap_or(false)))
    }
}

// -----------------------------------------------------------------------------
// Debug draw
// -----------------------------------------------------------------------------

const DEBUG_RAY_IN: &[BgPort] = &[
    EXEC_IN,
    data_in("начало", BgValue::Vec3([0.0, 0.0, 0.0])),
    data_in("направление", BgValue::Vec3([0.0, -1.0, 0.0])),
    data_in("длина", BgValue::F32(1.0)),
    data_in("цвет RGB", BgValue::Vec3([0.2, 0.8, 1.0])),
    data_in("время, с", BgValue::F32(0.0)),
];
const DEBUG_FORCE_IN: &[BgPort] = &[
    EXEC_IN,
    data_in("точка", BgValue::Vec3([0.0, 0.0, 0.0])),
    data_in("сила", BgValue::Vec3([0.0, 0.0, 0.0])),
    data_in("масштаб", BgValue::F32(0.002)),
    data_in("цвет RGB", BgValue::Vec3([1.0, 0.5, 0.1])),
    data_in("время, с", BgValue::F32(0.0)),
];
const DEBUG_CONTACT_IN: &[BgPort] = &[
    EXEC_IN,
    data_in("точка", BgValue::Vec3([0.0, 0.0, 0.0])),
    data_in("нормаль", BgValue::Vec3([0.0, 1.0, 0.0])),
    data_in("размер", BgValue::F32(0.25)),
    data_in("цвет RGB", BgValue::Vec3([0.2, 1.0, 0.2])),
    data_in("время, с", BgValue::F32(0.0)),
];
const DEBUG_OUT: &[BgPort] = &[EXEC_NEXT];

macro_rules! debug_draw_node {
    ($name:ident, $kind:literal, $title:literal, $inputs:ident, $method:ident) => {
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
                $inputs
            }

            fn outputs(&self) -> &'static [BgPort] {
                DEBUG_OUT
            }

            fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
                let first = v3(cx.eval_in_vec3(1));
                let second = v3(cx.eval_in_vec3(2));
                let amount = cx.eval_in_f32(3);
                let color = v3(cx.eval_in_vec3(4));
                let duration = cx.eval_in_f32(5);
                cx.host.$method(first, second, amount, color, duration);
                cx.next();
            }
        }
    };
}

debug_draw_node!(
    DebugDrawRay,
    "debug-draw-ray",
    "Debug: луч",
    DEBUG_RAY_IN,
    debug_draw_ray
);
debug_draw_node!(
    DebugDrawForce,
    "debug-draw-force",
    "Debug: сила",
    DEBUG_FORCE_IN,
    debug_draw_force
);
debug_draw_node!(
    DebugDrawContact,
    "debug-draw-contact",
    "Debug: контакт",
    DEBUG_CONTACT_IN,
    debug_draw_contact
);

pub fn vehicle_api_defs() -> Vec<Arc<dyn BgNodeDef>> {
    vec![
        Arc::new(PhysicsRaycastBatch),
        Arc::new(PhysicsMassProperties),
        Arc::new(LocalToWorldPoint),
        Arc::new(WorldToLocalPoint),
        Arc::new(LocalToWorldDirection),
        Arc::new(WorldToLocalDirection),
        Arc::new(SetLocalTransform),
        Arc::new(DebugDrawRay),
        Arc::new(DebugDrawForce),
        Arc::new(DebugDrawContact),
    ]
}
