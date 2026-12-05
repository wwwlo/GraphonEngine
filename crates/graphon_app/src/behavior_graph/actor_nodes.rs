//! Действия постановочных актёров.
use std::sync::Arc;

use graphon_behavior::{
    data_in, data_out, exec_port, BgEvent, BgFrame, BgNode, BgNodeCategory, BgNodeDef,
    BgParamDefault, BgParamSpec, BgParamType, BgPort, BgRuntime, BgType, BgValue, EvalCx, ExecCx,
    EXEC_IN, EXEC_NEXT,
};

pub(super) fn actor_defs() -> Vec<Arc<dyn BgNodeDef>> {
    vec![
        Arc::new(TeleportEntity),
        Arc::new(SpawnPrefab),
        Arc::new(OnActorMarker),
        Arc::new(SetActorIkTarget),
    ]
}

struct TeleportEntity;

impl BgNodeDef for TeleportEntity {
    fn kind_id(&self) -> &'static str {
        "teleport-entity"
    }

    fn title(&self) -> &'static str {
        "Телепортировать объект"
    }

    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }

    fn inputs(&self) -> &'static [BgPort] {
        const IN: &[BgPort] = &[
            EXEC_IN,
            data_in("позиция", BgValue::Vec3([0.0; 3])),
            data_in("объект", BgValue::Entity(0)),
            data_in("сбросить скорость", BgValue::Bool(true)),
        ];
        IN
    }

    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[EXEC_NEXT, exec_port("ошибка")];
        OUT
    }

    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let pos = glam::Vec3::from_array(cx.eval_in_vec3(1));
        let entity = cx.eval_in_entity(2);
        let target = if entity == 0 { cx.self_id } else { entity };
        let clear_velocity = cx.eval_in_bool(3);
        if cx.host.teleport(target, pos, clear_velocity) {
            cx.next();
        } else {
            cx.walk_to(1);
        }
    }
}

struct SpawnPrefab;

impl BgNodeDef for SpawnPrefab {
    fn kind_id(&self) -> &'static str {
        "spawn-prefab"
    }

    fn title(&self) -> &'static str {
        "Создать префаб"
    }

    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }

    fn inputs(&self) -> &'static [BgPort] {
        const IN: &[BgPort] = &[
            EXEC_IN,
            data_in("путь .gesp", BgValue::Str(String::new())),
            data_in("позиция", BgValue::Vec3([0.0; 3])),
        ];
        IN
    }

    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[
            EXEC_NEXT,
            exec_port("ошибка"),
            data_out("объект", BgType::Entity),
        ];
        OUT
    }

    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let path = cx.eval_in_str(1);
        let position = glam::Vec3::from_array(cx.eval_in_vec3(2));
        let id = cx.host.spawn_prefab(&path, position);
        cx.set_payload(id);
        if id != 0 {
            cx.next();
        } else {
            cx.walk_to(1);
        }
    }

    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        (port == 2).then(|| BgValue::Entity(cx.payload::<u64>().copied().unwrap_or(0)))
    }
}

struct OnActorMarker;

impl BgNodeDef for OnActorMarker {
    fn kind_id(&self) -> &'static str {
        "on-actor-marker"
    }
    fn title(&self) -> &'static str {
        "Маркер клипа актёра"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn is_event(&self) -> bool {
        true
    }

    fn params(&self) -> &'static [BgParamSpec] {
        const PARAMS: &[BgParamSpec] = &[
            BgParamSpec::with_default("marker", BgParamType::Str, BgParamDefault::Str(""))
                .with_label("маркер"),
            BgParamSpec::with_default("actor", BgParamType::Int, BgParamDefault::Int(0))
                .with_label("актёр (0 — self)"),
        ];
        PARAMS
    }

    fn inputs(&self) -> &'static [BgPort] {
        &[]
    }
    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[
            EXEC_NEXT,
            data_out("актёр", BgType::Entity),
            data_out("маркер", BgType::Str),
            data_out("клип", BgType::F32),
        ];
        OUT
    }

    fn activates_frame(
        &self,
        node: &BgNode,
        frame: &BgFrame,
        self_id: u64,
        rt: &mut BgRuntime,
    ) -> bool {
        let marker = node.param_str("marker");
        let actor = node.param_i64("actor", 0) as u64;
        let actor = if actor == 0 { self_id } else { actor };
        if let Some(event) = frame.events.iter().find(|event| {
            event.sender == actor
                && event
                    .name
                    .strip_prefix("anim-marker:")
                    .is_some_and(|name| marker.is_empty() || marker == name)
        }) {
            rt.payload_set(node.id, event.clone());
            true
        } else {
            false
        }
    }

    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let event = cx.payload::<BgEvent>()?;
        match port {
            1 => Some(BgValue::Entity(event.sender)),
            2 => Some(BgValue::Str(
                event.name.strip_prefix("anim-marker:").unwrap_or("").into(),
            )),
            3 => Some(BgValue::F32(event.f32_of("f32"))),
            _ => None,
        }
    }
}

struct SetActorIkTarget;

impl BgNodeDef for SetActorIkTarget {
    fn kind_id(&self) -> &'static str {
        "set-actor-ik-target"
    }
    fn title(&self) -> &'static str {
        "Цель IK конечности"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Anim
    }

    fn params(&self) -> &'static [BgParamSpec] {
        const PARAMS: &[BgParamSpec] =
            &[
                BgParamSpec::with_default("tip", BgParamType::Str, BgParamDefault::Str(""))
                    .with_label("конечная кость"),
            ];
        PARAMS
    }

    fn inputs(&self) -> &'static [BgPort] {
        const IN: &[BgPort] = &[
            EXEC_IN,
            data_in("актёр", BgValue::Entity(0)),
            data_in("цель (0 — отвод)", BgValue::Entity(0)),
        ];
        IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[EXEC_NEXT, exec_port("ошибка")];
        OUT
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let actor = cx.eval_in_entity(1);
        let actor = if actor == 0 { cx.self_id } else { actor };
        let target = cx.eval_in_entity(2);
        if cx.host.set_actor_ik_target(
            actor,
            node.param_str("tip"),
            (target != 0).then_some(target),
        ) {
            cx.next();
        } else {
            cx.walk_to(1);
        }
    }
}
