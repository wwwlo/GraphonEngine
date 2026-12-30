//! Typed Behavior Graph bridge for project-authored .gcs component properties.
//! All nodes use main-thread access: no stale snapshot reads or queued writes
//! can reorder puzzle conditions against interactions in the current tick.

use graphon_behavior::{
    data_in, data_out, exec_port, BgNode, BgNodeAccess, BgNodeCategory, BgNodeDef, BgParamDefault,
    BgParamSpec, BgParamType, BgPort, BgType, BgValue, EvalCx, ExecCx, EXEC_IN, EXEC_NEXT,
};
use std::sync::Arc;

#[derive(Clone, Copy)]
enum Scalar {
    Bool,
    Number,
    Text,
    Entity,
    Vector,
}

impl Scalar {
    fn accepts(self, value: &BgValue) -> bool {
        matches!(
            (self, value),
            (Self::Bool, BgValue::Bool(_))
                | (Self::Number, BgValue::F32(_))
                | (Self::Text, BgValue::Str(_))
                | (Self::Entity, BgValue::Entity(_))
                | (Self::Vector, BgValue::Vec3(_))
        )
    }

    fn inputs(self) -> &'static [BgPort] {
        const BOOL: &[BgPort] = &[
            EXEC_IN,
            data_in("значение", BgValue::Bool(false)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const NUM: &[BgPort] = &[
            EXEC_IN,
            data_in("значение", BgValue::F32(0.0)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const TEXT: &[BgPort] = &[
            EXEC_IN,
            data_in("значение", BgValue::Str(String::new())),
            data_in("цель", BgValue::Entity(0)),
        ];
        const ENTITY: &[BgPort] = &[
            EXEC_IN,
            data_in("значение", BgValue::Entity(0)),
            data_in("цель", BgValue::Entity(0)),
        ];
        const VECTOR: &[BgPort] = &[
            EXEC_IN,
            data_in("значение", BgValue::Vec3([0.0; 3])),
            data_in("цель", BgValue::Entity(0)),
        ];
        match self {
            Self::Bool => BOOL,
            Self::Number => NUM,
            Self::Text => TEXT,
            Self::Entity => ENTITY,
            Self::Vector => VECTOR,
        }
    }

    fn output(self) -> &'static [BgPort] {
        const BOOL: &[BgPort] = &[data_out("флаг", BgType::Bool)];
        const NUM: &[BgPort] = &[data_out("число", BgType::F32)];
        const TEXT: &[BgPort] = &[data_out("строка", BgType::Str)];
        const ENTITY: &[BgPort] = &[data_out("объект", BgType::Entity)];
        const VECTOR: &[BgPort] = &[data_out("вектор", BgType::Vec3)];
        match self {
            Self::Bool => BOOL,
            Self::Number => NUM,
            Self::Text => TEXT,
            Self::Entity => ENTITY,
            Self::Vector => VECTOR,
        }
    }

    fn read_input(self, cx: &mut ExecCx) -> BgValue {
        match self {
            Self::Bool => BgValue::Bool(cx.eval_in_bool(1)),
            Self::Number => BgValue::F32(cx.eval_in_f32(1)),
            Self::Text => BgValue::Str(cx.eval_in_str(1)),
            Self::Entity => BgValue::Entity(cx.eval_in_entity(1)),
            Self::Vector => BgValue::Vec3(cx.eval_in_vec3(1)),
        }
    }
}

const GET_INPUTS: &[BgPort] = &[data_in("цель", BgValue::Entity(0))];
const SET_OUTPUTS: &[BgPort] = &[EXEC_NEXT, exec_port("ошибка")];
const PARAMETERS: &[BgParamSpec] = &[
    BgParamSpec::with_default("component", BgParamType::Str, BgParamDefault::Str(""))
        .with_label("компонент")
        .with_hint("Имя зарегистрированной схемы .gcs"),
    BgParamSpec::with_default("property", BgParamType::Str, BgParamDefault::Str(""))
        .with_label("свойство")
        .with_hint("Имя типизированного свойства"),
];

struct GetProperty {
    kind: &'static str,
    title: &'static str,
    scalar: Scalar,
}

impl BgNodeDef for GetProperty {
    fn kind_id(&self) -> &'static str {
        self.kind
    }
    fn title(&self) -> &'static str {
        self.title
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::MAIN_THREAD
    }
    fn inputs(&self) -> &'static [BgPort] {
        GET_INPUTS
    }
    fn outputs(&self) -> &'static [BgPort] {
        self.scalar.output()
    }
    fn params(&self) -> &'static [BgParamSpec] {
        PARAMETERS
    }
    fn eval_out(&self, node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        if port != 0 {
            return None;
        }
        let entity = cx.eval_in_entity(0);
        let target = if entity == 0 { cx.self_id } else { entity };
        let component = node.param_str_or("component", "");
        let property = node.param_str_or("property", "");
        let result = cx
            .host
            .gameplay_property_get(target, &component, &property)?;
        self.scalar.accepts(&result).then_some(result)
    }
}

struct SetProperty {
    kind: &'static str,
    title: &'static str,
    scalar: Scalar,
}

impl BgNodeDef for SetProperty {
    fn kind_id(&self) -> &'static str {
        self.kind
    }
    fn title(&self) -> &'static str {
        self.title
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn access(&self) -> BgNodeAccess {
        BgNodeAccess::MAIN_THREAD
    }
    fn inputs(&self) -> &'static [BgPort] {
        self.scalar.inputs()
    }
    fn outputs(&self) -> &'static [BgPort] {
        SET_OUTPUTS
    }
    fn params(&self) -> &'static [BgParamSpec] {
        PARAMETERS
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let value = self.scalar.read_input(cx);
        let entity = cx.eval_in_entity(2);
        let target = if entity == 0 { cx.self_id } else { entity };
        let component = node.param_str_or("component", "");
        let property = node.param_str_or("property", "");
        match cx
            .host
            .gameplay_property_set(target, &component, &property, value)
        {
            Ok(()) => cx.next(),
            Err(error) => {
                log::warn!("{} #{}: {}", self.kind, target, error);
                cx.walk_to(1);
            }
        }
    }
}

pub(super) fn gameplay_defs() -> Vec<Arc<dyn BgNodeDef>> {
    [
        (Scalar::Bool, "bool"),
        (Scalar::Number, "number"),
        (Scalar::Text, "string"),
        (Scalar::Entity, "entity"),
        (Scalar::Vector, "vec3"),
    ]
    .into_iter()
    .flat_map(|(scalar, suffix)| {
        let get: Arc<dyn BgNodeDef> = Arc::new(GetProperty {
            kind: match suffix {
                "bool" => "gameplay-get-bool",
                "number" => "gameplay-get-number",
                "string" => "gameplay-get-string",
                "entity" => "gameplay-get-entity",
                _ => "gameplay-get-vec3",
            },
            title: match suffix {
                "bool" => "Компонент: прочитать флаг",
                "number" => "Компонент: прочитать число",
                "string" => "Компонент: прочитать строку",
                "entity" => "Компонент: прочитать объект",
                _ => "Компонент: прочитать вектор",
            },
            scalar,
        });
        let set: Arc<dyn BgNodeDef> = Arc::new(SetProperty {
            kind: match suffix {
                "bool" => "gameplay-set-bool",
                "number" => "gameplay-set-number",
                "string" => "gameplay-set-string",
                "entity" => "gameplay-set-entity",
                _ => "gameplay-set-vec3",
            },
            title: match suffix {
                "bool" => "Компонент: записать флаг",
                "number" => "Компонент: записать число",
                "string" => "Компонент: записать строку",
                "entity" => "Компонент: записать объект",
                _ => "Компонент: записать вектор",
            },
            scalar,
        });
        [get, set]
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gameplay_nodes_are_registered_with_serial_world_access() {
        let registry = super::super::bg_registry();
        for suffix in ["bool", "number", "string", "entity", "vec3"] {
            for action in ["get", "set"] {
                let name = format!("gameplay-{action}-{suffix}");
                let node = registry
                    .get(&name)
                    .unwrap_or_else(|| panic!("missing {name}"));
                assert!(node.access().main_thread_only, "{name}");
                assert!(node.access().barrier, "{name}");
                assert_eq!(node.params().len(), 2);
                assert_eq!(node.inputs().len(), if action == "get" { 1 } else { 3 });
                assert_eq!(node.outputs().len(), if action == "get" { 1 } else { 2 });
            }
        }
    }
}
