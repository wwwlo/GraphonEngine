//! Компиляция графа в план исполнения: резолв дефов реестра, валидация
//! структуры (рёбра в никуда, типы, несколько data-рёбер в один вход,
//! циклы data-подграфа, необъявленные переменные) и параметров по схемам
//! видов, предрасчёт дефов ([`BgNodeDef::bake`]).

use crate::model::{
    BehaviorGraph, BgEdge, BgNode, BgParamOptions, BgParamType, BgParamValue, BgType,
    GraphSignature,
};
use crate::registry::{
    BgNodeAccess, BgNodeDef, BgNodeRegistry, BgSchedule, BgSignatureResolver, NoSignatures,
};
use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

impl BehaviorGraph {
    /// Компиляция с реестром: успех → [`BgPlan`]. Exec-вход, в отличие от
    /// data, принимает НЕСКОЛЬКО рёбер (паттерн «вход в цикл снаружи и
    /// изнутри»); порядок их исполнения — канонический порядок рёбер.
    /// Сигнатуры подграфов недоступны ([`NoSignatures`]) — узлы с
    /// зависящими от параметров портами живут со статическими таблицами.
    pub fn compile(&self, registry: &BgNodeRegistry) -> Result<BgPlan, BgError> {
        self.compile_with(registry, &mut NoSignatures)
    }

    /// То же с резолвером сигнатур .geb: ноды, чьи порты зависят от
    /// параметров ([`BgNodeDef::resolve_signature`] — «Вызвать граф»),
    /// валидируют рёбра по объявленным входам/выходам вызываемого графа.
    pub fn compile_with(
        &self,
        registry: &BgNodeRegistry,
        res: &mut dyn BgSignatureResolver,
    ) -> Result<BgPlan, BgError> {
        // Виды узлов: каждый kind — в реестре; параметры — по схеме дефа;
        // bake — предрасчёт дефа (кеш узла); резолв сигнатур (динамические
        // порты) — по резолверу.
        let mut node_defs: HashMap<u64, Arc<dyn BgNodeDef>> = HashMap::new();
        let mut node_index: HashMap<u64, usize> = HashMap::new();
        let mut event_nodes: Vec<usize> = Vec::new();
        let mut baked: HashMap<u64, Arc<dyn Any + Send + Sync>> = HashMap::new();
        let mut persistent: Vec<u64> = Vec::new();
        let mut dyn_ports: HashMap<u64, GraphSignature> = HashMap::new();
        let mut schedule = BgSchedule::Frame;
        let mut access = BgNodeAccess::LOCAL;
        for (node_index_in_graph, n) in self.nodes.iter().enumerate() {
            let Some(def) = registry.get(&n.kind) else {
                return Err(BgError::UnknownKind {
                    node: n.id,
                    kind: n.kind.clone(),
                });
            };
            access = access.merge(def.access());
            validate_params(n, &*def)?;
            if let Some(node_schedule) = def.update_schedule() {
                if schedule != BgSchedule::Frame && schedule != node_schedule {
                    return Err(BgError::MixedUpdateSchedule { node: n.id });
                }
                if schedule == BgSchedule::Frame
                    && node_schedule != BgSchedule::Frame
                    && self.nodes.iter().any(|other| {
                        other.id != n.id
                            && registry.get(&other.kind).and_then(|d| d.update_schedule())
                                == Some(BgSchedule::Frame)
                    })
                {
                    return Err(BgError::MixedUpdateSchedule { node: n.id });
                }
                schedule = node_schedule;
            }
            if let Some(b) = def
                .bake(n)
                .map_err(|msg| BgError::Bake { node: n.id, msg })?
            {
                baked.insert(n.id, b);
            }
            if def.has_persistent_tick() {
                persistent.push(n.id);
            }
            if let Some(sig) = def.resolve_signature(n, res) {
                dyn_ports.insert(n.id, sig);
            }
            node_index.entry(n.id).or_insert(node_index_in_graph);
            if def.is_event() {
                event_nodes.push(node_index_in_graph);
            }
            node_defs.insert(n.id, def);
        }
        if schedule != BgSchedule::Frame && access.async_task {
            let node = self
                .nodes
                .iter()
                .find(|n| registry.get(&n.kind).is_some_and(|d| d.access().async_task))
                .map_or(0, |n| n.id);
            return Err(BgError::Bake {
                node,
                msg: "Асинхронные задачи запрещены в Fixed Update".into(),
            });
        }
        // Порты узла (имя, тип): сигнатурные ноды — из резолва, остальные —
        // из статических таблиц дефа.
        let out_port = |id: u64, port: u32| -> Option<(String, BgType)> {
            if let Some(sig) = dyn_ports.get(&id) {
                return sig
                    .outputs
                    .get(port as usize)
                    .map(|p| (p.name.clone(), p.ty));
            }
            node_defs
                .get(&id)?
                .outputs()
                .get(port as usize)
                .map(|p| (p.name.to_string(), p.ty))
        };
        let in_port = |id: u64, port: u32| -> Option<(String, BgType)> {
            if let Some(sig) = dyn_ports.get(&id) {
                return sig
                    .inputs
                    .get(port as usize)
                    .map(|p| (p.name.clone(), p.ty));
            }
            node_defs
                .get(&id)?
                .inputs()
                .get(port as usize)
                .map(|p| (p.name.to_string(), p.ty))
        };
        // Рёбра: цель должна существовать, типы — совпадать, data-вход — один.
        let mut incoming_data: HashMap<(u64, u32), BgEdge> = HashMap::new();
        let mut exec_outs: HashMap<(u64, u32), Vec<BgEdge>> = HashMap::new();
        for e in &self.edges {
            let Some((_, out_ty)) = out_port(e.from_node, e.from_port) else {
                return Err(BgError::BadEdge { edge: *e });
            };
            let Some((inp_name, inp_ty)) = in_port(e.to_node, e.to_port) else {
                return Err(BgError::BadEdge { edge: *e });
            };
            if out_ty != inp_ty {
                return Err(BgError::TypeMismatch {
                    node: e.to_node,
                    port: inp_name,
                    want: inp_ty,
                    got: out_ty,
                });
            }
            if out_ty == BgType::Exec {
                exec_outs
                    .entry((e.from_node, e.from_port))
                    .or_default()
                    .push(*e);
            } else if incoming_data.contains_key(&(e.to_node, e.to_port)) {
                return Err(BgError::FanIn {
                    node: e.to_node,
                    port: inp_name,
                });
            } else {
                incoming_data.insert((e.to_node, e.to_port), *e);
            }
        }
        // Переменные: каждое имя объявлено ровно раз; доступ — по типу.
        let mut vars: HashMap<&str, BgType> = HashMap::new();
        for v in &self.vars {
            if vars.insert(v.name.as_str(), v.value.ty()).is_some() {
                return Err(BgError::DuplicateVar {
                    var: v.name.clone(),
                });
            }
        }
        // Сигнатура «вызова как функции»: имена портов без дублей (вход и
        // выход делят пространство имён); имя может совпадать с объявленной
        // переменной (тогда типы обязаны совпасть) или получить неявный
        // слот переменной (см. BgRuntime::from_graph — полезно для
        // Entity/Str, которым стартовое значение в файле не нужно).
        let mut sig_seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for p in self.inputs.iter().chain(self.outputs.iter()) {
            if !sig_seen.insert(p.name.as_str()) {
                return Err(BgError::SigDuplicate {
                    var: p.name.clone(),
                });
            }
            if let Some(v) = self.vars.iter().find(|v| v.name == p.name) {
                if v.value.ty() != p.ty {
                    return Err(BgError::SigTypeMismatch {
                        var: p.name.clone(),
                        want: p.ty,
                        got: v.value.ty(),
                    });
                }
            } else {
                // Implicit signature slots are real variables in the runtime.
                vars.insert(p.name.as_str(), p.ty);
            }
        }
        // Параметры-переменные (GraphVar*): имя обязано
        // указывать на объявленную переменную правильного типа.
        for n in &self.nodes {
            let Some(def) = node_defs.get(&n.id) else {
                continue;
            };
            for spec in def.params() {
                let want = match spec.options {
                    Some(BgParamOptions::GraphVarF32) => BgType::F32,
                    Some(BgParamOptions::GraphVarBool) => BgType::Bool,
                    Some(BgParamOptions::GraphVarVec3) => BgType::Vec3,
                    _ => continue,
                };
                let Some(BgParamValue::Str(var)) = n.params.get(spec.name) else {
                    continue; // обязательность/тип уже проверены
                };
                match vars.get(var.as_str()) {
                    None => {
                        return Err(BgError::UnknownVar {
                            node: n.id,
                            var: var.clone(),
                        });
                    }
                    Some(&got) if got != want => {
                        return Err(BgError::VarTypeMismatch {
                            node: n.id,
                            var: var.clone(),
                            want,
                            got,
                        });
                    }
                    Some(_) => {}
                }
            }
        }
        // Топопорядок data-подграфа (Kahn по data-рёбрам): зависимости
        // раньше потребителей. Exec-рёбра в порядок не входят. Порты —
        // те же (сигнатурные ноды — по резолву).
        let data_deps_of = |id: u64| -> Vec<u64> {
            self.edges
                .iter()
                .filter(|e| {
                    e.to_node == id
                        && out_port(e.from_node, e.from_port)
                            .map(|(_, ty)| ty != BgType::Exec)
                            .unwrap_or(false)
                })
                .map(|e| e.from_node)
                .collect()
        };
        let mut order: Vec<u64> = Vec::with_capacity(self.nodes.len());
        let mut emitted: std::collections::HashSet<u64> = std::collections::HashSet::new();
        // Итеративный Kahn: повторяем, пока находятся узлы с готовыми зависимостями.
        let mut remaining: Vec<u64> = self.nodes.iter().map(|n| n.id).collect();
        while !remaining.is_empty() {
            let mut progress = false;
            remaining.retain(|&id| {
                if data_deps_of(id).iter().all(|d| emitted.contains(d)) {
                    order.push(id);
                    emitted.insert(id);
                    progress = true;
                    false
                } else {
                    true
                }
            });
            if !progress {
                let node = *remaining.first().expect("непустой остаток");
                return Err(BgError::Cycle { node });
            }
        }
        Ok(BgPlan {
            graph: self.clone(),
            schedule,
            tick_interval: crate::model::normalize_tick_interval(self.tick_interval),
            node_defs,
            node_index,
            event_nodes,
            baked,
            persistent,
            dyn_ports,
            incoming_data,
            // Порядок исполнения нескольких рёбер одного exec-выхода —
            // канонический (по цели).
            exec_outs: exec_outs
                .into_iter()
                .map(|(k, mut v)| {
                    v.sort_by_key(|e| (e.to_node, e.to_port));
                    (k, v)
                })
                .collect(),
            data_order: order,
            access,
            plan_uid: 0,
        })
    }
}

/// Параметры узла — по схеме вида: неизвестные имена, чужие типы
/// (после мягкого приведения), недопустимые значения enum-опций,
/// отсутствующие обязательные.
fn validate_params(node: &BgNode, def: &dyn BgNodeDef) -> Result<(), BgError> {
    let specs = def.params();
    let prefixes = def.param_map_prefixes();
    for (name, value) in &node.params {
        // Открытые карты (например, `params.<имя>` у спавна) — валидны
        // всегда: имена значений деф не знает.
        if prefixes
            .iter()
            .any(|p| name.starts_with(p) && name.len() > p.len())
        {
            continue;
        }
        let Some(spec) = specs.iter().find(|s| s.name == name.as_str()) else {
            return Err(BgError::UnknownParam {
                node: node.id,
                param: name.clone(),
            });
        };
        let Some(coerced) = value.clone().coerce(spec.ty) else {
            return Err(BgError::ParamType {
                node: node.id,
                param: spec.name,
                want: spec.ty,
                got: value.ty(),
            });
        };
        if let Some(BgParamOptions::Enum(allowed)) = spec.options {
            if let BgParamValue::Str(s) = &coerced {
                if !allowed.contains(&s.as_str()) {
                    return Err(BgError::ParamValue {
                        node: node.id,
                        param: spec.name,
                        value: s.clone(),
                        allowed,
                    });
                }
            }
        }
    }
    for spec in specs {
        if spec.default.is_none() && !node.params.contains_key(spec.name) {
            return Err(BgError::MissingParam {
                node: node.id,
                param: spec.name,
            });
        }
    }
    Ok(())
}

// ─── Ошибки ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub enum BgError {
    /// Вид узла не зарегистрирован в реестре.
    UnknownKind { node: u64, kind: String },
    /// Ребро ссылается на несуществующий узел или порт.
    BadEdge { edge: BgEdge },
    /// Тип источника не совпадает с типом входа.
    TypeMismatch {
        node: u64,
        port: String,
        want: BgType,
        got: BgType,
    },
    /// Несколько data-рёбер в один вход (значение неоднозначно).
    FanIn { node: u64, port: String },
    /// Цикл в data-подграфе — вычисление не сходится.
    Cycle { node: u64 },
    /// Чтение переменной, не объявленной в графе (параметр GraphVar*).
    UnknownVar { node: u64, var: String },
    /// Переменная объявлена дважды.
    DuplicateVar { var: String },
    /// Имя порта сигнатуры объявлено дважды (вход и выход — одно
    /// пространство имён переменных).
    SigDuplicate { var: String },
    /// Порт сигнатуры совпадает по имени с объявленной переменной, но
    /// тип не тот.
    SigTypeMismatch {
        var: String,
        want: BgType,
        got: BgType,
    },
    /// Доступ к переменной не того типа (f32-нода к vec3-переменной).
    VarTypeMismatch {
        node: u64,
        var: String,
        want: BgType,
        got: BgType,
    },
    /// Параметр, которого нет в схеме вида.
    UnknownParam { node: u64, param: String },
    /// Параметр другого типа (после мягкого приведения Int↔F32).
    ParamType {
        node: u64,
        param: &'static str,
        want: BgParamType,
        got: BgParamType,
    },
    /// Строковый параметр вне допустимого списка enum-опций.
    ParamValue {
        node: u64,
        param: &'static str,
        value: String,
        allowed: &'static [&'static str],
    },
    /// Обязательный параметр без значения.
    MissingParam { node: u64, param: &'static str },
    /// Ошибка предрасчёта дефа ([`BgNodeDef::bake`]).
    Bake { node: u64, msg: String },
    /// В одном графе смешаны события frame и fixed update.
    MixedUpdateSchedule { node: u64 },
}

impl fmt::Display for BgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BgError::UnknownKind { node, kind } => {
                write!(f, "узел {node}: вид «{kind}» не зарегистрирован в реестре")
            }
            BgError::BadEdge { edge } => write!(
                f,
                "ребро {:#x}.{} → {:#x}.{} ведёт в никуда",
                edge.from_node, edge.from_port, edge.to_node, edge.to_port
            ),
            BgError::TypeMismatch {
                node,
                port,
                want,
                got,
            } => {
                write!(
                    f,
                    "узел {node}, вход «{port}»: ожидается {want}, приходит {got}"
                )
            }
            BgError::FanIn { node, port } => {
                write!(
                    f,
                    "узел {node}: во вход «{port}» ведут несколько data-рёбер"
                )
            }
            BgError::Cycle { node } => write!(f, "цикл в data-подграфе через узел {node}"),
            BgError::UnknownVar { node, var } => {
                write!(f, "узел {node}: переменная «{var}» не объявлена в графе")
            }
            BgError::DuplicateVar { var } => write!(f, "переменная «{var}» объявлена дважды"),
            BgError::SigDuplicate { var } => write!(
                f,
                "сигнатура: порт «{var}» объявлен дважды (вход и выход — одно имя)"
            ),
            BgError::SigTypeMismatch { var, want, got } => write!(
                f,
                "сигнатура: порт «{var}» — {want}, а переменная с этим именем хранит {got}"
            ),
            BgError::VarTypeMismatch {
                node,
                var,
                want,
                got,
            } => write!(
                f,
                "узел {node}: переменная «{var}» хранит {got}, а нода работает с {want}"
            ),
            BgError::UnknownParam { node, param } => {
                write!(
                    f,
                    "узел {node}: параметр «{param}» не предусмотрен видом ноды"
                )
            }
            BgError::ParamType {
                node,
                param,
                want,
                got,
            } => {
                write!(
                    f,
                    "узел {node}: параметр «{param}» — {got}, а вид ноды ждёт {want}"
                )
            }
            BgError::ParamValue {
                node,
                param,
                value,
                allowed,
            } => {
                write!(
                    f,
                    "узел {node}: параметр «{param}» = «{value}» — жду одно из {allowed:?}"
                )
            }
            BgError::MissingParam { node, param } => {
                write!(f, "узел {node}: нет обязательного параметра «{param}»")
            }
            BgError::Bake { node, msg } => {
                write!(f, "узел {node}: {msg}")
            }
            BgError::MixedUpdateSchedule { node } => {
                write!(
                    f,
                    "узел {node}: on-update и on-fixed-update несовместимы в одном графе"
                )
            }
        }
    }
}

impl std::error::Error for BgError {}

// ─── План исполнения ─────────────────────────────────────────────────────

/// Скомпилированный граф: таблицы для интерпретатора. Пересобирается при
/// загрузке ассета и после правки в редакторе; сам граф неизменен.
pub struct BgPlan {
    pub graph: BehaviorGraph,
    /// Расписание корневого графа (по событию update).
    pub schedule: BgSchedule,
    /// Период тика Frame-графа в секундах (0 — каждый кадр); fixed-
    /// расписание значение игнорирует.
    pub tick_interval: f32,
    /// Деф каждого узла (kind_id реестра), выровнено по id узлов.
    pub node_defs: HashMap<u64, Arc<dyn BgNodeDef>>,
    /// id узла → позиция в graph.nodes; first-wins, как у BehaviorGraph::node.
    pub(crate) node_index: HashMap<u64, usize>,
    /// Позиции событийных узлов: tick не сканирует весь граф.
    pub(crate) event_nodes: Vec<usize>,
    /// Кеш предрасчёта дефов ([`BgNodeDef::bake`]): id узла → типизированный
    /// результат; деф забирает через [`crate::cx::ExecCx::baked`].
    pub baked: HashMap<u64, Arc<dyn Any + Send + Sync>>,
    /// Узлы с персистентным тиком ([`BgNodeDef::has_persistent_tick`]):
    /// ядро зовёт их `tick_persistent` в прологе каждого кадра.
    pub persistent: Vec<u64>,
    /// Узлы с резолвнутой сигнатурой ([`BgNodeDef::resolve_signature`]):
    /// полный список портов (exec первыми) вместо статических таблиц.
    /// Рантайм по нему же разбирает порты («Вызвать граф» — имена
    /// переменных подграфа); пусто — нода живёт по статическим таблицам.
    pub dyn_ports: HashMap<u64, GraphSignature>,
    /// data-вход: (узел, порт) → ребро-источник (exec-рёбра тут не живут).
    pub incoming_data: HashMap<(u64, u32), BgEdge>,
    /// exec-выход: (узел, порт) → рёбра-продолжения в порядке исполнения.
    pub exec_outs: HashMap<(u64, u32), Vec<BgEdge>>,
    /// Узлы в порядке вычисления data-подграфа (зависимости раньше).
    pub data_order: Vec<u64>,
    /// Сводная декларация доступа всех нод. Используется scheduler'ом:
    /// только явно LOCAL-планы могут исполняться без World на worker.
    pub access: BgNodeAccess,
    /// Идентификатор ассета .geb (uid из asset_db). 0 — план собран вне
    /// мира (тесты, внутренняя компиляция): отладчик адресуется по
    /// экземпляру, watch-закладка без ключа не строится. Мир ставит поле
    /// после компиляции (bg_plan кеш).
    pub plan_uid: u64,
}

impl BgPlan {
    /// Период Frame-тика с учётом расстояния сущности до активной камеры.
    pub fn tick_interval_at(&self, camera_distance: f32) -> f32 {
        crate::model::effective_tick_interval(
            self.tick_interval,
            self.graph.lod_distance,
            self.graph.lod_interval,
            camera_distance,
        )
    }

    /// Узел по id за O(1); при дубликатах id сохраняется первый узел графа.
    pub fn node(&self, id: u64) -> Option<&BgNode> {
        self.node_index
            .get(&id)
            .and_then(|index| self.graph.nodes.get(*index))
    }

    /// План не вызывает BgHost и безопасен для параллельного локального тика.
    pub fn worker_local_only(&self) -> bool {
        self.access.worker_local_only()
    }

    pub fn worker_read_only(&self) -> bool {
        self.access.worker_read_only()
    }

    pub fn worker_deferred_self_write(&self) -> bool {
        self.access.worker_deferred_self_write()
    }

    pub fn worker_deferred_write(&self) -> bool {
        self.access.worker_deferred_write()
    }
}

impl Clone for BgPlan {
    fn clone(&self) -> Self {
        BgPlan {
            graph: self.graph.clone(),
            schedule: self.schedule,
            tick_interval: self.tick_interval,
            node_defs: self.node_defs.clone(),
            node_index: self.node_index.clone(),
            event_nodes: self.event_nodes.clone(),
            baked: self.baked.clone(),
            persistent: self.persistent.clone(),
            dyn_ports: self.dyn_ports.clone(),
            incoming_data: self.incoming_data.clone(),
            exec_outs: self.exec_outs.clone(),
            data_order: self.data_order.clone(),
            access: self.access,
            plan_uid: self.plan_uid,
        }
    }
}

impl fmt::Debug for BgPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BgPlan")
            .field("graph", &self.graph)
            .field("tick_interval", &self.tick_interval)
            .field("node_defs", &self.node_defs.len())
            .field("event_nodes", &self.event_nodes)
            .field("baked", &self.baked.len())
            .field("persistent", &self.persistent)
            .field("dyn_ports", &self.dyn_ports.len())
            .field("incoming_data", &self.incoming_data.len())
            .field("exec_outs", &self.exec_outs.len())
            .field("data_order", &self.data_order)
            .field("access", &self.access)
            .finish()
    }
}
