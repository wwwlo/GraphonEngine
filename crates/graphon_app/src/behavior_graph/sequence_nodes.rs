//! Ноды управления постановочной последовательностью через BgHost.

use std::sync::Arc;

use graphon_behavior::{
    data_in, data_out, exec_port, BgEvent, BgFrame, BgNode, BgNodeCategory, BgNodeDef,
    BgParamDefault, BgParamSpec, BgParamType, BgPort, BgRuntime, BgType, BgValue, EvalCx,
    ExecCx, EXEC_IN, EXEC_NEXT,
};

pub(super) fn sequence_defs() -> Vec<Arc<dyn BgNodeDef>> {
    vec![
        Arc::new(SequenceAction::Play),
        Arc::new(SequenceAction::Stop),
        Arc::new(SequenceAction::Pause),
        Arc::new(SequenceAction::Resume),
        Arc::new(SequenceAction::Seek),
        Arc::new(IsSequencePlaying),
        Arc::new(SequenceEvent {
            kind: "on-sequence-started",
            event: "sequence-started",
            title: "При запуске последовательности",
        }),
        Arc::new(SequenceEvent {
            kind: "on-sequence-finished",
            event: "sequence-finished",
            title: "При завершении последовательности",
        }),
        Arc::new(SequenceEvent {
            kind: "on-sequence-stopped",
            event: "sequence-stopped",
            title: "При остановке последовательности",
        }),
    ]
}

const ACTION_IN: &[BgPort] = &[EXEC_IN];
const SEEK_IN: &[BgPort] = &[EXEC_IN, data_in("время, с", BgValue::F32(0.0))];
const ACTION_OUT: &[BgPort] = &[EXEC_NEXT, exec_port("ошибка")];
const PATH_PARAM: &[BgParamSpec] = &[BgParamSpec::with_default(
    "sequence",
    BgParamType::Str,
    BgParamDefault::Str(""),
)
.with_label("последовательность")
.with_hint("sequences/intro.geseq")];

enum SequenceAction {
    Play,
    Stop,
    Pause,
    Resume,
    Seek,
}

impl BgNodeDef for SequenceAction {
    fn kind_id(&self) -> &'static str {
        match self {
            Self::Play => "play-sequence",
            Self::Stop => "stop-sequence",
            Self::Pause => "pause-sequence",
            Self::Resume => "resume-sequence",
            Self::Seek => "seek-sequence",
        }
    }

    fn title(&self) -> &'static str {
        match self {
            Self::Play => "Запустить последовательность",
            Self::Stop => "Остановить последовательность",
            Self::Pause => "Пауза последовательности",
            Self::Resume => "Продолжить последовательность",
            Self::Seek => "Время последовательности",
        }
    }

    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }

    fn inputs(&self) -> &'static [BgPort] {
        if matches!(self, Self::Seek) {
            SEEK_IN
        } else {
            ACTION_IN
        }
    }

    fn outputs(&self) -> &'static [BgPort] {
        ACTION_OUT
    }

    fn params(&self) -> &'static [BgParamSpec] {
        if matches!(self, Self::Play) {
            PATH_PARAM
        } else {
            &[]
        }
    }

    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let success = match self {
            Self::Play => cx.host.sequence_start(node.param_str("sequence")),
            Self::Stop => cx.host.sequence_stop(),
            Self::Pause => cx.host.sequence_pause(),
            Self::Resume => cx.host.sequence_resume(),
            Self::Seek => {
                let time = cx.eval_in_f32(1);
                cx.host.sequence_seek_time(time)
            }
        };
        if success {
            cx.next();
        } else {
            log::warn!("{}: операция недоступна", self.kind_id());
            cx.walk_to(1);
        }
    }
}

struct IsSequencePlaying;

impl BgNodeDef for IsSequencePlaying {
    fn kind_id(&self) -> &'static str {
        "is-sequence-playing"
    }

    fn title(&self) -> &'static str {
        "Последовательность играет"
    }

    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }

    fn inputs(&self) -> &'static [BgPort] {
        &[]
    }

    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[data_out("играет", BgType::Bool)];
        OUT
    }

    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        (port == 0).then(|| BgValue::Bool(cx.host.sequence_is_playing()))
    }
}

struct SequenceEvent {
    kind: &'static str,
    event: &'static str,
    title: &'static str,
}

impl SequenceEvent {
    fn event_path<'a>(&self, name: &'a str) -> Option<&'a str> {
        let suffix = name.strip_prefix(self.event)?;
        if suffix.is_empty() {
            Some("")
        } else {
            suffix.strip_prefix(':')
        }
    }
}

impl BgNodeDef for SequenceEvent {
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
        let filter = crate::world::graph_rel_key(node.param_str("sequence"));
        for event in frame.events {
            let Some(path) = self.event_path(&event.name) else {
                continue;
            };
            if (!filter.is_empty() && filter != path)
                || (event.target != 0 && event.target != self_id)
            {
                continue;
            }
            rt.payload_set(node.id, event.clone());
            return true;
        }
        false
    }

    fn inputs(&self) -> &'static [BgPort] {
        &[]
    }

    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[
            EXEC_NEXT,
            data_out("время, с", BgType::F32),
            data_out("позиция камеры", BgType::Vec3),
            data_out("камера", BgType::Entity),
            data_out("путь", BgType::Str),
        ];
        OUT
    }

    fn params(&self) -> &'static [BgParamSpec] {
        PATH_PARAM
    }

    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let event = cx.payload::<BgEvent>()?;
        match port {
            1 => Some(BgValue::F32(event.f32_of("f32"))),
            2 => Some(BgValue::Vec3(event.vec3_of("vec3"))),
            3 => Some(BgValue::Entity(event.entity_of("entity"))),
            4 => Some(BgValue::Str(
                self.event_path(&event.name)
                    .unwrap_or_default()
                    .to_string(),
            )),
            _ => None,
        }
    }
}
