//! Behavior-графы GraphonEngine — ядро, отвязанное от мира и редактора.
//!
//! Ядро знает модель графа ([`model`]), компиляцию в план ([`compile`]),
//! реестр видов узлов ([`registry`]) и интерпретатор ([`runtime`]).
//! Конкретный мир адресуется через [`host::BgHost`] — trait вместо прямых
//! `&mut World`: graphon_app реализует его для `World` и регистрирует
//! доменные ноды ([`registry::BgNodeDef`]) поверх яровых встроенных.
//!
//! Формат ассета — `.geb` версии 2: узел = `{id, pos, kind, params}`
//! (карта параметров по схеме вида) — v1 (serde-поля варианта enum)
//! читается конвертером на стороне graphon_app.
//!
//! Слои пакетов: `model` ← `host`/`registry` ← `compile` ← `runtime`/`cx`.
//! Циклов нет; мир и egui сюда не заходят.

pub mod compile;
pub mod cx;
pub mod host;
pub mod host_nodes;
pub mod model;
pub mod nodes;
pub mod registry;
pub mod runtime;

#[cfg(test)]
mod tests;

pub use compile::{BgError, BgPlan};
pub use cx::{EvalCx, ExecCx};
pub use host::{BgEvent, BgFrame, BgHost, BgInput};
pub use model::{
    data_in, data_out, exec_port, BehaviorGraph, BgCustomData, BgEdge, BgNode, BgParamDefault,
    BgParamOptions, BgParamSpec, BgParamType, BgParamValue, BgPort, BgType, BgValue, BgVar,
    BG_VERSION, EXEC_IN, EXEC_NEXT,
};
pub use nodes::core_registry;
pub use registry::{BgNodeCategory, BgNodeDef, BgNodeRegistry};
pub use runtime::{
    format_bg_value, BgDebugSnapshot, BgFiredInfo, BgInstanceSnapshot, BgRayHit, BgRuntime,
    BgTrace, BgTraceEvent, BgTraceEventKind, BG_STEP_LIMIT, BG_TRACE_EVENTS,
};
