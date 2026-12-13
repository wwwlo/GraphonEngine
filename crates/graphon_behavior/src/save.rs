//! Сериализация рантайма графов для сейвов (Э2 сейв-системы): плоские
//! поля [`BgRuntime`] (vars/pending/started) пишутся напрямую, локальные
//! состояния нод (`Box<dyn Any>` в `rt.local`) — через хуки
//! `save_local`/`load_local` дефов видов. Деф без хуков — состояние ноды
//! сбросится при загрузке (warn в обе стороны).

use crate::model::{BehaviorGraph, BgValue};
use crate::registry::BgNodeRegistry;
use crate::runtime::{BgContinuation, BgRuntime};
use serde::{Deserialize, Serialize};

/// DTO рантайма инстанса графа (секция `runtime.bg` файла `.gesave`).
#[derive(Clone, PartialEq, Serialize, Deserialize, Debug)]
pub struct BgRuntimeSave {
    pub vars: Vec<BgValue>,
    /// Отложенные продолжения Delay: (абсолютное игровое время, нода).
    pub pending: Vec<(f32, u64)>,
    /// OnStart отработал (повторная активация после загрузки не нужна).
    pub started: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portable_slice_tick: Option<u64>,
    #[serde(default, skip_serializing_if = "BgContinuation::is_empty")]
    pub continuation: BgContinuation,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locals: Vec<BgLocalSave>,
}

/// Локальное состояние одной ноды: id ноды (стабилен в .geb) + значение
/// в формате, который определил `save_local` дефа вида.
#[derive(Clone, PartialEq, Serialize, Deserialize, Debug)]
pub struct BgLocalSave {
    pub node: u64,
    pub value: serde_yaml_ng::Value,
}

/// Снимок рантайма. `ctx` — подпись предупреждений (имя сейва/инстанса).
pub fn save_runtime(
    rt: &BgRuntime,
    graph: &BehaviorGraph,
    reg: &BgNodeRegistry,
    ctx: &str,
) -> BgRuntimeSave {
    let mut locals = Vec::new();
    for (node_id, local) in &rt.local {
        let Some(node) = graph.nodes.iter().find(|n| n.id == *node_id) else {
            log::warn!(
                "сейв {ctx}: ноды {node_id:#x} нет в графе «{}» — состояние пропущено",
                graph.name
            );
            continue;
        };
        let Some(def) = reg.get(&node.kind) else {
            log::warn!(
                "сейв {ctx}: вид «{}» не в реестре — состояние ноды {node_id:#x} пропущено",
                node.kind
            );
            continue;
        };
        match def.save_local(node, &**local, reg) {
            Some(v) => locals.push(BgLocalSave {
                node: *node_id,
                value: v,
            }),
            None => log::warn!(
                "сейв {ctx}: «{}» ({node_id:#x}) состояние не сохраняется — сбросится при загрузке",
                node.kind
            ),
        }
    }
    locals.sort_by_key(|l| l.node);
    BgRuntimeSave {
        vars: rt.vars.clone(),
        pending: rt.pending.clone(),
        started: rt.started,
        portable_slice_tick: rt.portable_slice_tick,
        continuation: rt.continuation.clone(),
        locals,
    }
}

/// Наложение сейва на рантайм. Переменные кладутся с проверкой типа —
/// структура графа могла измениться между записью и загрузкой; лишние
/// слоты и несовпадения — warn, слот остаётся со стартовым значением.
pub fn apply_runtime_save(
    rt: &mut BgRuntime,
    graph: &BehaviorGraph,
    reg: &BgNodeRegistry,
    host: &mut dyn crate::host::BgHost,
    save: &BgRuntimeSave,
    ctx: &str,
) {
    for (i, v) in save.vars.iter().enumerate() {
        match rt.vars.get_mut(i) {
            Some(slot) if slot.ty() == v.ty() => *slot = v.clone(),
            Some(slot) => log::warn!(
                "сейв {ctx}: vars[{i}]: {:?} вместо {} — слот оставлен",
                v,
                slot.ty()
            ),
            None => log::warn!(
                "сейв {ctx}: vars[{i}] лишняя для графа «{}» — пропуск",
                graph.name
            ),
        }
    }
    // Абсолютное игровое время: мир применяет play_time_s после нас.
    rt.pending = save.pending.clone();
    rt.started = save.started;
    rt.portable_slice_tick = save.portable_slice_tick;
    // A resumed child must continue the portable slice on its next tick.
    // Legacy runtimes without a slice retain the mode chosen by their host.
    if save.portable_slice_tick.is_some() || !save.continuation.is_empty() {
        rt.enable_resumable();
    }
    rt.continuation = save.continuation.clone();
    for l in &save.locals {
        let Some(node) = graph.nodes.iter().find(|n| n.id == l.node) else {
            log::warn!(
                "сейв {ctx}: ноды {:#x} нет в графе «{}» — локаль пропущена",
                l.node,
                graph.name
            );
            continue;
        };
        let Some(def) = reg.get(&node.kind) else {
            log::warn!(
                "сейв {ctx}: вид «{}» не в реестре — локаль ноды {:#x} пропущена",
                node.kind,
                l.node
            );
            continue;
        };
        match def.load_local_at_depth(node, l.value.clone(), reg, host, rt.depth) {
            Some(b) => {
                rt.local.insert(l.node, b);
            }
            None => log::warn!(
                "сейв {ctx}: «{}» ({:#x}) состояние не восстанавливается — сброшено",
                node.kind,
                l.node
            ),
        }
    }
}

/// Runtime suspension requires lossless persistent state, unlike the
/// backwards-compatible best-effort save path. Root variables carry explicit
/// type tags because the authored BgValue YAML is intentionally untagged.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum SuspendedBgValue {
    F32(f32),
    Bool(bool),
    Vec3([f32; 3]),
    Entity(u64),
    Str(String),
}
impl From<&BgValue> for SuspendedBgValue {
    fn from(v: &BgValue) -> Self {
        match v {
            BgValue::F32(v) => Self::F32(*v),
            BgValue::Bool(v) => Self::Bool(*v),
            BgValue::Vec3(v) => Self::Vec3(*v),
            BgValue::Entity(v) => Self::Entity(*v),
            BgValue::Str(v) => Self::Str(v.clone()),
        }
    }
}
impl From<&SuspendedBgValue> for BgValue {
    fn from(v: &SuspendedBgValue) -> Self {
        match v {
            SuspendedBgValue::F32(v) => Self::F32(*v),
            SuspendedBgValue::Bool(v) => Self::Bool(*v),
            SuspendedBgValue::Vec3(v) => Self::Vec3(*v),
            SuspendedBgValue::Entity(v) => Self::Entity(*v),
            SuspendedBgValue::Str(v) => Self::Str(v.clone()),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BgSuspensionCheckpoint {
    resumable: bool,
    vars: Vec<SuspendedBgValue>,
    // Kept empty in the legacy vars field; nested continuation values are
    // admitted only if they survive a real YAML roundtrip unchanged.
    runtime: BgRuntimeSave,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BgSuspensionError {
    ActiveExecution,
    MissingLocalState,
    InvalidRuntime,
    LossySerialization,
    Serialization(String),
}
impl BgSuspensionCheckpoint {
    /// Call only after all frame/fixed jobs and command buffers have drained.
    /// No async job, debugger stop or synchronous call stack may be lost.
    pub fn capture(
        rt: &BgRuntime,
        graph: &BehaviorGraph,
        reg: &BgNodeRegistry,
    ) -> Result<Self, BgSuspensionError> {
        if rt.async_pending_count() != 0
            || rt.suspend.is_some()
            || rt.skip_node.is_some()
            || rt.sync_loop_depth != 0
            || rt.loop_control.is_some()
            || rt.continuation_invalid
            || rt.depth != 0
        {
            return Err(BgSuspensionError::ActiveExecution);
        }
        let mut runtime = save_runtime(rt, graph, reg, "Simulation LOD suspension");
        if runtime.locals.len() != rt.local.len() {
            return Err(BgSuspensionError::MissingLocalState);
        }
        let vars = runtime.vars.iter().map(SuspendedBgValue::from).collect();
        runtime.vars.clear();
        let checkpoint = Self {
            resumable: rt.is_resumable(),
            vars,
            runtime,
        };
        checkpoint.runtime_for_graph(graph)?;
        let yaml = serde_yaml_ng::to_string(&checkpoint)
            .map_err(|e| BgSuspensionError::Serialization(e.to_string()))?;
        let decoded: Self = serde_yaml_ng::from_str(&yaml)
            .map_err(|e| BgSuspensionError::Serialization(e.to_string()))?;
        if decoded != checkpoint {
            return Err(BgSuspensionError::LossySerialization);
        }
        Ok(checkpoint)
    }
    pub fn resumable(&self) -> bool {
        self.resumable
    }
    /// Strict variable layout and local-node ownership preflight; actual
    /// node load hooks/portable plan validation still belong to the host.
    pub fn runtime_for_graph(
        &self,
        graph: &BehaviorGraph,
    ) -> Result<BgRuntimeSave, BgSuspensionError> {
        let defaults = graph.combined_var_defaults();
        let vars: Vec<BgValue> = self.vars.iter().map(BgValue::from).collect();
        let finite = |v: &BgValue| match v {
            BgValue::F32(v) => v.is_finite(),
            BgValue::Vec3(v) => v.iter().all(|v| v.is_finite()),
            _ => true,
        };
        let mut locals = std::collections::BTreeSet::new();
        if !self.runtime.vars.is_empty()
            || vars.len() != defaults.len()
            || vars
                .iter()
                .zip(defaults)
                .any(|(v, d)| v.ty() != d.ty() || !finite(v))
            || (!self.resumable
                && (!self.runtime.continuation.is_empty()
                    || self.runtime.portable_slice_tick.is_some()))
            || self.runtime.pending.iter().any(|(due, id)| {
                !due.is_finite() || *due < 0. || !graph.nodes.iter().any(|n| n.id == *id)
            })
            || self
                .runtime
                .locals
                .iter()
                .any(|l| !locals.insert(l.node) || !graph.nodes.iter().any(|n| n.id == l.node))
        {
            return Err(BgSuspensionError::InvalidRuntime);
        }
        let mut runtime = self.runtime.clone();
        runtime.vars = vars;
        Ok(runtime)
    }
}
#[cfg(test)]
mod suspension_tests {
    use super::*;
    use crate::model::BgVar;
    #[test]
    fn typed_suspension_preserves_full_width_entity_and_values() {
        let mut graph = BehaviorGraph::new("suspension");
        graph.vars = vec![
            BgVar {
                name: "target".into(),
                value: BgValue::Entity(0),
            },
            BgVar {
                name: "count".into(),
                value: BgValue::F32(0.),
            },
        ];
        let mut rt = BgRuntime::from_graph(&graph);
        rt.vars[0] = BgValue::Entity(u64::MAX - 5);
        rt.vars[1] = BgValue::F32(1.25);
        rt.started = true;
        let checkpoint =
            BgSuspensionCheckpoint::capture(&rt, &graph, &BgNodeRegistry::new()).unwrap();
        let yaml = serde_yaml_ng::to_string(&checkpoint).unwrap();
        let decoded: BgSuspensionCheckpoint = serde_yaml_ng::from_str(&yaml).unwrap();
        let save = decoded.runtime_for_graph(&graph).unwrap();
        assert_eq!(save.vars, rt.vars);
        assert!(save.started);
        graph.vars[0].value = BgValue::F32(0.);
        assert_eq!(
            decoded.runtime_for_graph(&graph),
            Err(BgSuspensionError::InvalidRuntime)
        );
    }
    #[test]
    fn suspension_rejects_lost_locals_and_preserves_nested_entity_types() {
        let graph = BehaviorGraph::new("reject");
        let reg = BgNodeRegistry::new();
        let mut rt = BgRuntime::from_graph(&graph);
        rt.local.insert(100, Box::new(1u32));
        assert_eq!(
            BgSuspensionCheckpoint::capture(&rt, &graph, &reg),
            Err(BgSuspensionError::MissingLocalState)
        );
        rt.local.clear();
        rt.skip_node = Some(1);
        assert_eq!(
            BgSuspensionCheckpoint::capture(&rt, &graph, &reg),
            Err(BgSuspensionError::ActiveExecution)
        );
        rt.skip_node = None;
        rt.enable_resumable();
        rt.continuation
            .call_outputs
            .insert(1, [(0, BgValue::Entity(7))].into_iter().collect());
        let checkpoint = BgSuspensionCheckpoint::capture(&rt, &graph, &reg).unwrap();
        let restored = checkpoint.runtime_for_graph(&graph).unwrap();
        assert_eq!(restored.continuation, rt.continuation);
    }

    #[test]
    fn runtime_yaml_distinguishes_entity_from_legacy_numeric_values() {
        let saved = vec![BgValue::Entity(u64::MAX - 3), BgValue::F32(7.)];
        let yaml = serde_yaml_ng::to_string(&saved).unwrap();
        assert_eq!(
            serde_yaml_ng::from_str::<Vec<BgValue>>(&yaml).unwrap(),
            saved
        );
        assert_eq!(
            serde_yaml_ng::from_str::<BgValue>("7").unwrap(),
            BgValue::F32(7.)
        );
    }
}
