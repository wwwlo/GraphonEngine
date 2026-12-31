//! Typed local-slot operations for object references and text (no host mutation).
use crate::cx::{EvalCx, ExecCx};
use crate::model::{
    data_in, data_out, BgNode, BgParamOptions, BgParamSpec, BgParamType, BgPort, BgType, BgValue,
    ENTITY_VAL, EXEC_IN, NEXT_OUT,
};
use crate::registry::{BgNodeAccess, BgNodeCategory, BgNodeDef};
use crate::runtime::BgRuntime;
use std::sync::Arc;

struct VariableNode {
    id: &'static str,
    title: &'static str,
    params: &'static [BgParamSpec],
    inputs: &'static [BgPort],
    outputs: &'static [BgPort],
}

impl BgNodeDef for VariableNode {
    fn kind_id(&self) -> &'static str {
        self.id
    }
    fn title(&self) -> &'static str {
        self.title
    }
    fn category(&self) -> BgNodeCategory {
        if self.inputs.is_empty() {
            BgNodeCategory::Data
        } else {
            BgNodeCategory::Actions
        }
    }
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::LOCAL
    }
    fn inputs(&self) -> &'static [BgPort] {
        self.inputs
    }
    fn outputs(&self) -> &'static [BgPort] {
        self.outputs
    }
    fn params(&self) -> &'static [BgParamSpec] {
        self.params
    }
    fn eval_out(&self, node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        if !self.inputs.is_empty() || port != 0 {
            return None;
        }
        let slot = BgRuntime::var_index(cx.plan, node.param_str("var"))?;
        cx.rt.vars.get(slot).cloned()
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        if !self.inputs.is_empty() {
            let value = cx.eval_in(1);
            cx.rt.set_var(cx.plan, node.param_str("var"), value);
            cx.next();
        }
    }
}

pub(super) fn definitions() -> impl Iterator<Item = Arc<dyn BgNodeDef>> {
    const ENTITY: &[BgParamSpec] = &[BgParamSpec::required_with_options(
        "var",
        BgParamType::Str,
        BgParamOptions::GraphVarEntity,
    )];
    const STRING: &[BgParamSpec] = &[BgParamSpec::required_with_options(
        "var",
        BgParamType::Str,
        BgParamOptions::GraphVarStr,
    )];
    const SET_ENTITY: &[BgPort] = &[EXEC_IN, data_in("значение", BgValue::Entity(0))];
    const SET_STRING: &[BgPort] = &[EXEC_IN, data_in("значение", BgValue::Str(String::new()))];
    const TEXT: &[BgPort] = &[data_out("значение", BgType::Str)];
    [
        VariableNode {
            id: "get-var-entity",
            title: "Прочитать ссылку на объект",
            params: ENTITY,
            inputs: &[],
            outputs: ENTITY_VAL,
        },
        VariableNode {
            id: "set-var-entity",
            title: "Записать ссылку на объект",
            params: ENTITY,
            inputs: SET_ENTITY,
            outputs: NEXT_OUT,
        },
        VariableNode {
            id: "get-var-str",
            title: "Прочитать строку",
            params: STRING,
            inputs: &[],
            outputs: TEXT,
        },
        VariableNode {
            id: "set-var-str",
            title: "Записать строку",
            params: STRING,
            inputs: SET_STRING,
            outputs: NEXT_OUT,
        },
    ]
    .into_iter()
    .map(|n| Arc::new(n) as Arc<dyn BgNodeDef>)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{compile_core, e, n, tick_fake, FakeHost, IDLE};
    use crate::{BehaviorGraph, BgError, BgParamValue, BgVar};

    #[test]
    fn typed_reference_and_string_slots_copy_values_and_reject_wrong_declarations() {
        for (suffix, src, dst) in [
            ("entity", BgValue::Entity(u64::MAX - 2), BgValue::Entity(0)),
            (
                "str",
                BgValue::Str("Тест 01".into()),
                BgValue::Str(String::new()),
            ),
        ] {
            let mut g = BehaviorGraph::new("types");
            g.vars = vec![
                BgVar {
                    name: "src".into(),
                    value: src.clone(),
                },
                BgVar {
                    name: "dst".into(),
                    value: dst,
                },
            ];
            g.nodes = vec![
                n(1, "on-start", 0., 0., &[]),
                n(
                    2,
                    &format!("get-var-{suffix}"),
                    0.,
                    0.,
                    &[("var", BgParamValue::Str("src".into()))],
                ),
                n(
                    3,
                    &format!("set-var-{suffix}"),
                    0.,
                    0.,
                    &[("var", BgParamValue::Str("dst".into()))],
                ),
            ];
            g.edges = vec![e(1, 0, 3, 0), e(2, 0, 3, 1)];
            let plan = compile_core(&g).unwrap();
            let mut rt = BgRuntime::from_graph(&g);
            tick_fake(&mut FakeHost::default(), 0., &IDLE, &plan, &mut rt);
            assert_eq!(rt.vars[1], src);
            g.vars[0].value = BgValue::F32(1.);
            assert!(matches!(
                compile_core(&g),
                Err(BgError::VarTypeMismatch { .. })
            ));
        }
    }
}
