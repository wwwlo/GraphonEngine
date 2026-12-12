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
        match def.load_local(node, l.value.clone(), reg, host) {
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
