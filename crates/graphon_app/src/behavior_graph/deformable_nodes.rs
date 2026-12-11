//! Deformable authoring/runtime nodes. Main-thread access is intentional.
use graphon_behavior::{
    data_in, data_out, exec_port, BgNode, BgNodeCategory, BgNodeDef, BgPort, BgType, BgValue,
    EvalCx, ExecCx, EXEC_IN, EXEC_NEXT,
};
use std::sync::Arc;
pub(super) fn deformable_defs() -> Vec<Arc<dyn BgNodeDef>> {
    vec![
        Arc::new(Query::Exists),
        Arc::new(Query::VertexCount),
        Arc::new(Action::Wind),
        Arc::new(Action::Attachment),
        Arc::new(Action::ResetAnimation),
    ]
}
enum Query {
    Exists,
    VertexCount,
}
impl BgNodeDef for Query {
    fn kind_id(&self) -> &'static str {
        match self {
            Self::Exists => "has-deformable-runtime",
            Self::VertexCount => "deformable-vertex-count",
        }
    }
    fn title(&self) -> &'static str {
        match self {
            Self::Exists => "Has Deformable Runtime",
            Self::VertexCount => "Deformable Vertex Count",
        }
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        const IN: &[BgPort] = &[data_in("entity", BgValue::Entity(0))];
        IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        const EXISTS: &[BgPort] = &[data_out("exists", BgType::Bool)];
        const COUNT: &[BgPort] = &[data_out("vertices", BgType::F32)];
        match self {
            Self::Exists => EXISTS,
            Self::VertexCount => COUNT,
        }
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        if port != 0 {
            return None;
        }
        let id = cx.eval_in_entity(0);
        let id = if id == 0 { cx.self_id } else { id };
        let count = cx.host.deformable_vertex_count(id);
        Some(match self {
            Self::Exists => BgValue::Bool(count.is_some()),
            Self::VertexCount => BgValue::F32(count.unwrap_or(0) as f32),
        })
    }
}
enum Action {
    Wind,
    Attachment,
    ResetAnimation,
}
fn index(x: f32) -> Option<u32> {
    (x.is_finite() && x >= 0.0 && x < 4294967296.0 && x.fract() == 0.0).then_some(x as u32)
}
impl BgNodeDef for Action {
    fn kind_id(&self) -> &'static str {
        match self {
            Self::Wind => "set-deformable-wind",
            Self::Attachment => "set-deformable-attachment",
            Self::ResetAnimation => "reset-deformable-animation",
        }
    }
    fn title(&self) -> &'static str {
        match self {
            Self::Wind => "Set Wind Volume Input",
            Self::Attachment => "Set Deformable Attachment Target",
            Self::ResetAnimation => "Reset Deformable Animation History",
        }
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        const WIND: &[BgPort] = &[
            EXEC_IN,
            data_in("entity", BgValue::Entity(0)),
            data_in("volume index", BgValue::F32(0.0)),
            data_in("velocity", BgValue::Vec3([0.; 3])),
            data_in("turbulence", BgValue::F32(0.0)),
        ];
        const ATTACH: &[BgPort] = &[
            EXEC_IN,
            data_in("entity", BgValue::Entity(0)),
            data_in("vertex", BgValue::F32(0.0)),
            data_in("target", BgValue::Entity(0)),
            data_in("local offset", BgValue::Vec3([0.; 3])),
        ];
        const RESET: &[BgPort] = &[EXEC_IN, data_in("entity", BgValue::Entity(0))];
        match self {
            Self::Wind => WIND,
            Self::Attachment => ATTACH,
            Self::ResetAnimation => RESET,
        }
    }
    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[EXEC_NEXT, exec_port("error")];
        OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let id = cx.eval_in_entity(1);
        let id = if id == 0 { cx.self_id } else { id };
        let ok = match self {
            Self::Wind => {
                let i = index(cx.eval_in_f32(2));
                let v = cx.eval_in_vec3(3);
                let t = cx.eval_in_f32(4);
                i.is_some_and(|i| cx.host.deformable_set_wind(id, i, v, t))
            }
            Self::Attachment => {
                let i = index(cx.eval_in_f32(2));
                let target = cx.eval_in_entity(3);
                let offset = cx.eval_in_vec3(4);
                i.is_some_and(|i| cx.host.deformable_set_attachment(id, i, target, offset))
            }
            Self::ResetAnimation => cx.host.deformable_reset_animation(id),
        };
        if ok {
            cx.next()
        } else {
            cx.walk_to(1)
        }
    }
}
