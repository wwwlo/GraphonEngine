//! Behavior Graph: адресные события и управление Interactable.
use graphon_behavior::{
    data_in, data_out, exec_port, BgEvent, BgFrame, BgNode, BgNodeCategory, BgNodeDef, BgPort,
    BgRuntime, BgType, BgValue, EvalCx, ExecCx, EXEC_IN, EXEC_NEXT,
};
use std::sync::Arc;

pub(super) fn interaction_defs() -> Vec<Arc<dyn BgNodeDef>> {
    vec![
        Arc::new(InteractionEvent {
            kind: "on-interact",
            event: "interact",
            title: "При взаимодействии",
        }),
        Arc::new(InteractionEvent {
            kind: "on-interaction-press",
            event: "interaction-press",
            title: "При нажатии",
        }),
        Arc::new(InteractionEvent {
            kind: "on-interaction-pickup",
            event: "interaction-pickup",
            title: "При попытке подобрать",
        }),
        Arc::new(InteractionEvent {
            kind: "on-interaction-use",
            event: "interaction-use",
            title: "При использовании",
        }),
        Arc::new(InteractionEvent {
            kind: "on-interaction-inspect",
            event: "interaction-inspect",
            title: "При осмотре",
        }),
        Arc::new(InteractionEvent {
            kind: "on-interaction-failed",
            event: "interaction-failed",
            title: "При отказе взаимодействия",
        }),
        Arc::new(InteractionEvent {
            kind: "on-interaction-focus-enter",
            event: "interaction-focus-enter",
            title: "При наведении на объект",
        }),
        Arc::new(InteractionEvent {
            kind: "on-interaction-focus-exit",
            event: "interaction-focus-exit",
            title: "При уходе с объекта",
        }),
        Arc::new(GetInteractionFocus),
        Arc::new(SetInteractableEnabled),
    ]
}

struct InteractionEvent {
    kind: &'static str,
    event: &'static str,
    title: &'static str,
}

impl BgNodeDef for InteractionEvent {
    fn kind_id(&self) -> &'static str {
        self.kind
    }

    fn title(&self) -> &'static str {
        self.title
    }

    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }

    fn is_event(&self) -> bool {
        true
    }

    fn activates_frame(
        &self,
        node: &BgNode,
        frame: &BgFrame,
        self_id: u64,
        rt: &mut BgRuntime,
    ) -> bool {
        if let Some(event) = frame
            .events
            .iter()
            .find(|event| event.name == self.event && event.target == self_id)
        {
            rt.payload_set(node.id, event.clone());
            true
        } else {
            false
        }
    }

    fn inputs(&self) -> &'static [BgPort] {
        &[]
    }

    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[
            EXEC_NEXT,
            data_out("персонаж", BgType::Entity),
            data_out("расстояние", BgType::F32),
            data_out("точка", BgType::Vec3),
            data_out("коллайдер", BgType::Entity),
        ];
        OUT
    }

    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let event = cx.payload::<BgEvent>()?;
        match port {
            1 => Some(BgValue::Entity(event.sender)),
            2 => Some(BgValue::F32(event.f32_of("f32"))),
            3 => Some(BgValue::Vec3(event.vec3_of("vec3"))),
            4 => Some(BgValue::Entity(event.entity_of("entity"))),
            _ => None,
        }
    }
}

struct GetInteractionFocus;

impl BgNodeDef for GetInteractionFocus {
    fn kind_id(&self) -> &'static str {
        "get-interaction-focus"
    }

    fn title(&self) -> &'static str {
        "Объект взаимодействия"
    }

    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }

    fn inputs(&self) -> &'static [BgPort] {
        &[]
    }

    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[
            data_out("объект", BgType::Entity),
            data_out("подсказка", BgType::Str),
        ];
        OUT
    }

    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        match port {
            0 => Some(BgValue::Entity(cx.host.focused_interactable())),
            1 => Some(BgValue::Str(cx.host.interaction_prompt())),
            _ => None,
        }
    }
}

struct SetInteractableEnabled;

impl BgNodeDef for SetInteractableEnabled {
    fn kind_id(&self) -> &'static str {
        "set-interactable-enabled"
    }

    fn title(&self) -> &'static str {
        "Включить взаимодействие"
    }

    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }

    fn inputs(&self) -> &'static [BgPort] {
        const IN: &[BgPort] = &[
            EXEC_IN,
            data_in("включить", BgValue::Bool(true)),
            data_in("цель", BgValue::Entity(0)),
        ];
        IN
    }

    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[EXEC_NEXT, exec_port("ошибка")];
        OUT
    }

    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let enabled = cx.eval_in_bool(1);
        let entity = cx.eval_in_entity(2);
        let target = if entity == 0 { cx.self_id } else { entity };
        if cx.host.set_interactable_enabled(target, enabled) {
            cx.next();
        } else {
            cx.walk_to(1);
        }
    }
}
