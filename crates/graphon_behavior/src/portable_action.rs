//! Validated action graphs with transferable runtime state shared by logical and World hosts.
use crate::runtime::BgPoseChange;
use crate::{
    BehaviorGraph, BgEvent, BgFrame, BgHost, BgInput, BgPlan, BgRuntime, BgRuntimeSave, BgValue,
};
use glam::Vec3;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
pub const PORTABLE_CALL_DEPTH: usize = 8;
pub const PORTABLE_DEP_LIMIT: usize = 64;
type Subplans = BTreeMap<String, Arc<BgPlan>>;
struct BundleSignatures<'a>(&'a BTreeMap<String, BehaviorGraph>);
impl crate::BgSignatureResolver for BundleSignatures<'_> {
    fn graph_signature(&mut self, path: &str) -> Option<crate::GraphSignature> {
        self.0.get(path).map(BehaviorGraph::signature)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortableActionError {
    Unsupported,
    InvalidGraph,
    InvalidContext,
    NoCommand,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortableActionOutcome {
    Pending,
    Advanced,
}

/// The host is a command collector, not a second owner of game state.
pub struct PortableActionPlan {
    graph: BehaviorGraph,
    plan: BgPlan,
    dependencies: BTreeMap<String, BehaviorGraph>,
    subplans: Subplans,
}
impl PortableActionPlan {
    pub fn compile(graph: BehaviorGraph) -> Result<Self, PortableActionError> {
        Self::compile_bundle(graph, BTreeMap::new())
    }

    pub fn compile_bundle(
        graph: BehaviorGraph,
        dependencies: BTreeMap<String, BehaviorGraph>,
    ) -> Result<Self, PortableActionError> {
        if dependencies.len() > PORTABLE_DEP_LIMIT {
            return Err(PortableActionError::Unsupported);
        }
        let mut reachable = BTreeMap::new();
        validate_dependencies(&graph, &dependencies, &mut Vec::new(), &mut reachable)?;
        if reachable.len() != dependencies.len() {
            return Err(PortableActionError::InvalidGraph);
        }
        let mut subplans = BTreeMap::new();
        for (path, child) in &dependencies {
            subplans.insert(
                path.clone(),
                Arc::new(Self::compile_unit(child, &dependencies, false)?),
            );
        }
        let plan = Self::compile_unit(&graph, &dependencies, true)?;
        let has_latent = graph.nodes.iter().any(|n| {
            matches!(
                n.kind.as_str(),
                "while"
                    | "for"
                    | "delay"
                    | "wait"
                    | "run-graph"
                    | "get-position"
                    | "translate"
                    | "set-position"
            )
        });
        let compiled = Self {
            graph,
            plan,
            dependencies,
            subplans,
        };
        if !has_latent {
            let mut runtime = compiled.new_runtime();
            let mut now = 0;
            for _ in 0..2 {
                let mut completed = false;
                for _ in 0..128 {
                    now += 1;
                    if compiled.advance_at(
                        &mut runtime,
                        1,
                        "2",
                        "3",
                        "4",
                        "5",
                        "0",
                        "Abstract",
                        now,
                        50_000,
                    )? == PortableActionOutcome::Advanced
                    {
                        completed = true;
                        break;
                    }
                }
                if !completed {
                    return Err(PortableActionError::InvalidGraph);
                }
            }
        }
        Ok(compiled)
    }

    fn compile_unit(
        graph: &BehaviorGraph,
        dependencies: &BTreeMap<String, BehaviorGraph>,
        root: bool,
    ) -> Result<BgPlan, PortableActionError> {
        if graph.version != crate::BG_VERSION
            || graph.nodes.len() > 64
            || graph.edges.len() > 128
            || graph.combined_var_defaults().len() > 64
            || (root && (!graph.inputs.is_empty() || !graph.outputs.is_empty()))
            || graph
                .combined_var_defaults()
                .iter()
                .any(|v| !portable_value(v))
            || graph
                .inputs
                .iter()
                .chain(&graph.outputs)
                .any(|p| matches!(p.ty, crate::BgType::Exec | crate::BgType::Entity))
        {
            return Err(PortableActionError::Unsupported);
        }
        let allowed = [
            "on-update",
            "on-start",
            "alife-get-intent",
            "alife-advance-action",
            "alife-agent-id",
            "alife-get-goal",
            "alife-execution-state",
            "get-var",
            "set-var",
            "get-var-vec3",
            "set-var-vec3",
            "constant-scalar",
            "constant-bool",
            "add",
            "subtract",
            "multiply",
            "divide",
            "compare",
            "not",
            "and",
            "branch",
            "sequence",
            "while",
            "for",
            "break",
            "continue",
            "delay",
            "wait",
            "run-graph",
            "time",
            "delta-time",
            "get-position",
            "translate",
            "set-position",
        ];
        if graph
            .nodes
            .iter()
            .any(|n| !allowed.contains(&n.kind.as_str()))
        {
            return Err(PortableActionError::Unsupported);
        }
        let updates = graph.nodes.iter().filter(|n| n.kind == "on-update").count();
        let commands = graph
            .nodes
            .iter()
            .filter(|n| n.kind == "alife-advance-action")
            .count();
        if (root && (updates != 1 || commands != 1)) || (!root && (updates > 1 || commands != 0)) {
            return Err(PortableActionError::InvalidGraph);
        }
        let ids: BTreeSet<_> = graph.nodes.iter().map(|n| n.id).collect();
        if ids.len() != graph.nodes.len() {
            return Err(PortableActionError::InvalidGraph);
        }
        // Explicit loop nodes own their back edges. Reject raw graph cycles,
        // which otherwise could grow the continuation without a loop frame.
        let mut indegree: BTreeMap<_, usize> = ids.iter().map(|id| (*id, 0)).collect();
        let mut outgoing = BTreeMap::<u64, Vec<u64>>::new();
        for edge in &graph.edges {
            if !ids.contains(&edge.from_node) {
                return Err(PortableActionError::InvalidGraph);
            }
            *indegree
                .get_mut(&edge.to_node)
                .ok_or(PortableActionError::InvalidGraph)? += 1;
            outgoing
                .entry(edge.from_node)
                .or_default()
                .push(edge.to_node);
        }
        let mut ready: Vec<_> = indegree
            .iter()
            .filter_map(|(&id, &n)| (n == 0).then_some(id))
            .collect();
        let mut visited = 0;
        while let Some(id) = ready.pop() {
            visited += 1;
            if let Some(edges) = outgoing.get(&id) {
                for next in edges {
                    let n = indegree.get_mut(next).unwrap();
                    *n -= 1;
                    if *n == 0 {
                        ready.push(*next);
                    }
                }
            }
        }
        if visited != ids.len() {
            return Err(PortableActionError::InvalidGraph);
        }
        let mut registry = crate::core_registry();
        for def in crate::simulation_nodes::alife_defs() {
            registry.register(def);
        }
        registry.register(Arc::new(crate::nav_nodes::RunGraph));
        registry.register(Arc::new(crate::world_read_nodes::GetPosition));
        registry.register(Arc::new(crate::host_nodes::Translate));
        registry.register(Arc::new(crate::host_nodes::SetPosition));
        let plan = graph
            .compile_with(&registry, &mut BundleSignatures(dependencies))
            .map_err(|_| PortableActionError::InvalidGraph)?;
        // Portable position operations address only the persistent self.
        if graph.nodes.iter().any(|n| match n.kind.as_str() {
            "get-position" => plan.incoming_data.contains_key(&(n.id, 0)),
            "set-position" => plan.incoming_data.contains_key(&(n.id, 2)),
            _ => false,
        }) {
            return Err(PortableActionError::Unsupported);
        }
        let command = graph
            .nodes
            .iter()
            .find(|n| n.kind == "alife-advance-action")
            .map(|n| n.id);
        if plan
            .exec_outs
            .keys()
            .any(|(node, _)| Some(*node) == command)
        {
            return Err(PortableActionError::Unsupported);
        }
        for node in graph.nodes.iter().filter(|n| n.kind == "run-graph") {
            if node.param_str_or("restart", "fresh") != "fresh"
                || !node.param_str_or("entity_var", "").is_empty()
            {
                return Err(PortableActionError::Unsupported);
            }
            let child = dependencies
                .get(node.param_str_or("path", ""))
                .ok_or(PortableActionError::InvalidGraph)?;
            if !child.has_signature() {
                for (key, ty) in [
                    ("f32_var", crate::BgType::F32),
                    ("bool_var", crate::BgType::Bool),
                    ("vec3_var", crate::BgType::Vec3),
                ] {
                    let var = node.param_str_or(key, "");
                    if !var.is_empty()
                        && !child
                            .var_slot(var)
                            .and_then(|i| child.combined_var_defaults().get(i).map(BgValue::ty))
                            .is_some_and(|t| t == ty)
                    {
                        return Err(PortableActionError::InvalidGraph);
                    }
                }
            }
        }
        let has_loop = graph.nodes.iter().any(|n| {
            matches!(
                n.kind.as_str(),
                "while"
                    | "for"
                    | "delay"
                    | "wait"
                    | "run-graph"
                    | "get-position"
                    | "translate"
                    | "set-position"
            )
        });
        let mut visited_scopes = BTreeSet::new();
        for node in &graph.nodes {
            if matches!(node.kind.as_str(), "on-start" | "on-update") {
                validate_loop_scope(&plan, node.id, false, &mut visited_scopes)?;
            }
        }
        if root && has_loop {
            // Validate command cardinality structurally, not by executing
            // arbitrary loops with dummy inputs and a fixed iteration cap.
            let mut memo = BTreeMap::new();
            for node in &graph.nodes {
                let count = command_count(&plan, node.id, &mut memo)?;
                if (node.kind == "on-update" && count != (1, 1))
                    || (node.kind == "on-start" && count != (0, 0))
                {
                    return Err(PortableActionError::InvalidGraph);
                }
            }
            if !graph.edges.iter().any(|e| {
                Some(e.to_node) == command
                    && e.to_port == 1
                    && e.from_port == 1
                    && graph
                        .nodes
                        .iter()
                        .any(|n| n.id == e.from_node && n.kind == "alife-get-intent")
            }) {
                return Err(PortableActionError::InvalidGraph);
            }
        }
        Ok(plan)
    }
    pub fn graph(&self) -> &BehaviorGraph {
        &self.graph
    }
    pub fn dependencies(&self) -> &BTreeMap<String, BehaviorGraph> {
        &self.dependencies
    }
    pub fn subplan(&self, path: &str) -> Option<Arc<BgPlan>> {
        self.subplans.get(path).cloned()
    }

    pub fn new_runtime(&self) -> BgRuntime {
        let mut rt = BgRuntime::from_graph(&self.graph);
        rt.enable_resumable();
        rt
    }

    /// The portable subset has no opaque node locals or async tasks.
    /// Structured loop and wait state is serialized with the continuation.
    pub fn validate_context(&self, save: &BgRuntimeSave) -> Result<(), PortableActionError> {
        self.validate_unit_context(&self.plan, save, 0)
    }
    fn validate_unit_context(
        &self,
        plan: &BgPlan,
        save: &BgRuntimeSave,
        depth: usize,
    ) -> Result<(), PortableActionError> {
        let graph = &plan.graph;
        let defaults = graph.combined_var_defaults();
        if depth > PORTABLE_CALL_DEPTH
            || (depth > 0 && save.portable_slice_tick.is_some())
            || (save.portable_slice_tick.is_some() && !save.started)
            || !save.pending.is_empty()
            || !save.locals.is_empty()
            || save.vars.len() != defaults.len()
            || save
                .vars
                .iter()
                .zip(&defaults)
                .any(|(value, var)| value.ty() != var.ty() || !portable_value(value))
        {
            return Err(PortableActionError::InvalidContext);
        }
        let continuation = &save.continuation;
        if continuation
            .pose
            .as_ref()
            .is_some_and(|p| depth > 0 || !p.valid() || !continuation.is_active())
            || continuation.nodes.len() > 256
            || continuation.work.len() > 32
            || (!continuation.is_active() && !continuation.work.is_empty())
            || (continuation.is_active() && !save.started)
            || continuation.nodes.iter().any(|id| {
                !graph.nodes.iter().any(|n| {
                    n.id == *id
                        && matches!(
                            n.kind.as_str(),
                            "on-start"
                                | "on-update"
                                | "set-var"
                                | "set-var-vec3"
                                | "sequence"
                                | "branch"
                                | "while"
                                | "for"
                                | "break"
                                | "continue"
                                | "delay"
                                | "wait"
                                | "run-graph"
                                | "translate"
                                | "set-position"
                                | "alife-advance-action"
                        )
                })
            })
            || continuation.wait.as_ref().is_some_and(|w| {
                w.tick_micros == 0
                    || w.wake_tick == 0
                    || !graph
                        .nodes
                        .iter()
                        .any(|n| n.id == w.node && matches!(n.kind.as_str(), "delay" | "wait"))
            })
            || continuation.for_frames.len() > continuation.nodes.len()
            || continuation
                .for_frames
                .windows(2)
                .any(|w| w[0].stack_index >= w[1].stack_index)
            || continuation.for_frames.iter().any(|f| {
                !f.valid()
                    || continuation.nodes.get(f.stack_index) != Some(&f.node)
                    || !graph
                        .nodes
                        .iter()
                        .any(|n| n.id == f.node && n.kind == "for")
            })
            || continuation.while_frames.len() > continuation.nodes.len()
            || continuation
                .while_frames
                .windows(2)
                .any(|w| w[0].0 >= w[1].0)
            || continuation.while_frames.iter().any(|&(pos, node)| {
                continuation.nodes.get(pos) != Some(&node)
                    || !graph
                        .nodes
                        .iter()
                        .any(|n| n.id == node && n.kind == "while")
                    || continuation.for_frames.iter().any(|f| f.stack_index == pos)
            })
            || continuation.advance.is_some_and(|id| {
                !graph
                    .nodes
                    .iter()
                    .any(|n| n.id == id && n.kind == "alife-advance-action")
            })
        {
            return Err(PortableActionError::InvalidContext);
        }
        if let Some(call) = &continuation.call {
            let node = plan
                .node(call.node)
                .filter(|n| n.kind == "run-graph")
                .ok_or(PortableActionError::InvalidContext)?;
            if depth >= PORTABLE_CALL_DEPTH
                || continuation.wait.is_some()
                || call.pose_before.as_ref().is_some_and(|p| !p.valid())
                || call.path != node.param_str_or("path", "")
                || continuation.call_outputs.contains_key(&call.node)
                || (call.runtime.started
                    && (!call.runtime.continuation.is_active()
                        || call.runtime.continuation.work != continuation.work))
                || (!call.runtime.started && !call.runtime.continuation.is_empty())
            {
                return Err(PortableActionError::InvalidContext);
            }
            let child = self
                .subplans
                .get(&call.path)
                .ok_or(PortableActionError::InvalidContext)?;
            self.validate_unit_context(child, &call.runtime, depth + 1)?;
        }
        if !continuation.is_active() && !continuation.call_outputs.is_empty() {
            return Err(PortableActionError::InvalidContext);
        }
        for (&node, ports) in &continuation.call_outputs {
            let n = plan
                .node(node)
                .filter(|n| n.kind == "run-graph")
                .ok_or(PortableActionError::InvalidContext)?;
            let child = self
                .subplans
                .get(n.param_str_or("path", ""))
                .ok_or(PortableActionError::InvalidContext)?;
            let expected = call_outputs(plan, node, child, &child.graph.combined_var_defaults())
                .ok_or(PortableActionError::InvalidContext)?;
            if ports.len() != expected.len()
                || ports.iter().any(|(p, v)| {
                    !portable_value(v) || expected.get(p).is_none_or(|e| e.ty() != v.ty())
                })
            {
                return Err(PortableActionError::InvalidContext);
            }
        }
        Ok(())
    }

    pub fn capture_context(&self, rt: &BgRuntime) -> Result<BgRuntimeSave, PortableActionError> {
        if !rt.local.is_empty()
            || !rt.pending.is_empty()
            || rt.async_pending_count() != 0
            || (rt.suspend.is_some() && !rt.resumable)
            || rt.continuation_invalid
        {
            return Err(PortableActionError::InvalidContext);
        }
        let save = BgRuntimeSave {
            vars: rt.vars.clone(),
            pending: Vec::new(),
            started: rt.started,
            portable_slice_tick: rt.portable_slice_tick,
            continuation: rt.continuation.clone(),
            locals: Vec::new(),
        };
        self.validate_context(&save)?;
        Ok(save)
    }

    pub fn restore_context(
        &self,
        rt: &mut BgRuntime,
        save: &BgRuntimeSave,
    ) -> Result<(), PortableActionError> {
        self.validate_context(save)?;
        if !rt.local.is_empty()
            || !rt.pending.is_empty()
            || rt.async_pending_count() != 0
            || (rt.suspend.is_some() && !rt.resumable)
        {
            return Err(PortableActionError::InvalidContext);
        }
        rt.enable_resumable();
        rt.vars.clone_from(&save.vars);
        rt.started = save.started;
        rt.portable_slice_tick = save.portable_slice_tick;
        rt.continuation = save.continuation.clone();
        rt.continuation_invalid = false;
        rt.suspend = None;
        rt.payloads.clear();
        Ok(())
    }

    pub fn advance(
        &self,
        rt: &mut BgRuntime,
        id: u64,
        action: &str,
        token: &str,
        goal: &str,
        work: &str,
        cursor: &str,
        lod: &str,
    ) -> Result<PortableActionOutcome, PortableActionError> {
        self.advance_with_clock(rt, id, action, token, goal, work, cursor, lod, None, None)
            .map(|r| r.0)
    }

    /// The clock is shared with the physical World host. No render time or
    /// wall clock is used for portable waits.
    pub fn advance_at(
        &self,
        rt: &mut BgRuntime,
        id: u64,
        action: &str,
        token: &str,
        goal: &str,
        work: &str,
        cursor: &str,
        lod: &str,
        now: u64,
        tick_micros: u64,
    ) -> Result<PortableActionOutcome, PortableActionError> {
        if tick_micros == 0 {
            return Err(PortableActionError::InvalidContext);
        }
        self.advance_with_clock(
            rt,
            id,
            action,
            token,
            goal,
            work,
            cursor,
            lod,
            Some((now, tick_micros)),
            None,
        )
        .map(|r| r.0)
    }

    /// Logical host receives an authoritative position snapshot and returns
    /// a staged transform only with a successful terminal command.
    pub fn advance_world_at(
        &self,
        rt: &mut BgRuntime,
        id: u64,
        action: &str,
        token: &str,
        goal: &str,
        work: &str,
        cursor: &str,
        lod: &str,
        now: u64,
        tick_micros: u64,
        position: [f32; 3],
    ) -> Result<(PortableActionOutcome, Option<BgPoseChange>), PortableActionError> {
        if tick_micros == 0 || position.iter().any(|v| !v.is_finite()) {
            return Err(PortableActionError::InvalidContext);
        }
        self.advance_with_clock(
            rt,
            id,
            action,
            token,
            goal,
            work,
            cursor,
            lod,
            Some((now, tick_micros)),
            Some(position),
        )
    }

    fn advance_with_clock(
        &self,
        rt: &mut BgRuntime,
        id: u64,
        action: &str,
        token: &str,
        goal: &str,
        work: &str,
        cursor: &str,
        lod: &str,
        clock: Option<(u64, u64)>,
        position: Option<[f32; 3]>,
    ) -> Result<(PortableActionOutcome, Option<BgPoseChange>), PortableActionError> {
        if id == 0 || token.is_empty() {
            return Err(PortableActionError::NoCommand);
        }
        if clock.is_none()
            && std::iter::once(&self.graph)
                .chain(self.dependencies.values())
                .any(|g| {
                    g.nodes
                        .iter()
                        .any(|n| matches!(n.kind.as_str(), "time" | "delta-time"))
                })
        {
            return Err(PortableActionError::InvalidContext);
        }
        let before = self.capture_context(rt)?;
        if let Some((now, _)) = clock {
            if rt.portable_slice_tick.is_some_and(|last| last > now) {
                return Err(PortableActionError::InvalidContext);
            }
            if !rt.portable_slice_ready(now) {
                return Ok((PortableActionOutcome::Pending, None));
            }
        }
        rt.enable_resumable();
        let mut host = LogicalHost {
            id,
            action,
            token,
            goal,
            work,
            cursor,
            lod,
            clock,
            subplans: Some(&self.subplans),
            position,
            committed_pose: None,
            commands: 0,
            invalid: false,
        };
        let frame = BgFrame {
            dt: 0.,
            play_time: 0.,
            root_plan_uid: self.plan.plan_uid,
            input: &NoInput,
            events: &[],
            trace: false,
            debug: None,
        };
        crate::runtime::tick(&mut host, id, &self.plan, rt, &frame);
        let result = if host.invalid || rt.continuation_invalid {
            Err(PortableActionError::NoCommand)
        } else if rt.has_continuation() && host.commands == 0 {
            self.capture_context(rt)
                .map(|_| PortableActionOutcome::Pending)
        } else if !rt.has_continuation() && host.commands == 1 {
            self.capture_context(rt)
                .map(|_| PortableActionOutcome::Advanced)
        } else {
            Err(PortableActionError::NoCommand)
        };
        if result.is_err() {
            self.restore_context(rt, &before)?;
        }
        result.map(|outcome| (outcome, host.committed_pose))
    }
}
/// Collect only declared outputs; no physical Entity handles cross LOD.
pub(crate) fn call_outputs(
    caller: &BgPlan,
    id: u64,
    child: &BgPlan,
    vars: &[BgValue],
) -> Option<BTreeMap<u32, BgValue>> {
    let n = caller.node(id)?;
    let names: Vec<(u32, &str)> = if let Some(sig) = caller.dyn_ports.get(&id) {
        sig.outputs
            .iter()
            .enumerate()
            .skip(2)
            .map(|(i, p)| (i as u32, p.name.as_str()))
            .collect()
    } else {
        [("f32_var", 2), ("bool_var", 3), ("vec3_var", 4)]
            .into_iter()
            .filter_map(|(key, p)| {
                let name = n.param_str_or(key, "");
                (!name.is_empty()).then_some((p, name))
            })
            .collect()
    };
    names
        .into_iter()
        .map(|(port, name)| {
            let v = vars.get(child.graph.var_slot(name)?)?;
            portable_value(v).then(|| (port, v.clone()))
        })
        .collect()
}
/// Validate the dependency DAG; revisit only if reached at greater depth.
fn validate_dependencies(
    graph: &BehaviorGraph,
    deps: &BTreeMap<String, BehaviorGraph>,
    stack: &mut Vec<String>,
    seen: &mut BTreeMap<String, usize>,
) -> Result<(), PortableActionError> {
    for n in graph.nodes.iter().filter(|n| n.kind == "run-graph") {
        let path = n.param_str_or("path", "");
        if path.is_empty()
            || path.len() > 1024
            || stack.len() >= PORTABLE_CALL_DEPTH
            || stack.iter().any(|p| p == path)
        {
            return Err(PortableActionError::InvalidGraph);
        }
        let child = deps.get(path).ok_or(PortableActionError::InvalidGraph)?;
        let depth = stack.len() + 1;
        if seen.get(path).is_some_and(|d| *d >= depth) {
            continue;
        }
        seen.insert(path.to_owned(), depth);
        stack.push(path.to_owned());
        validate_dependencies(child, deps, stack, seen)?;
        stack.pop();
    }
    Ok(())
}
/// Body ports introduce a loop scope; completed ports inherit the
/// enclosing scope. A shared node reached from outside a loop is rejected
/// even if another path reaches it from a valid body.
fn validate_loop_scope(
    plan: &BgPlan,
    id: u64,
    inside: bool,
    visited: &mut BTreeSet<(u64, bool)>,
) -> Result<(), PortableActionError> {
    if !visited.insert((id, inside)) {
        return Ok(());
    }
    let kind = plan
        .node(id)
        .ok_or(PortableActionError::InvalidGraph)?
        .kind
        .as_str();
    if matches!(kind, "break" | "continue") && !inside {
        return Err(PortableActionError::InvalidGraph);
    }
    for (&(source, port), edges) in &plan.exec_outs {
        if source != id {
            continue;
        }
        let nested = inside || (matches!(kind, "while" | "for") && port == 0);
        for edge in edges {
            validate_loop_scope(plan, edge.to_node, nested, visited)?;
        }
    }
    Ok(())
}
/// Saturating minimum/maximum number of terminal commands along any
/// terminating path. Loop bodies must not commit an action (including
/// through nested branches); only their completed path may do so.
fn command_count(
    plan: &BgPlan,
    id: u64,
    memo: &mut BTreeMap<u64, (u8, u8)>,
) -> Result<(u8, u8), PortableActionError> {
    if let Some(&count) = memo.get(&id) {
        return Ok(count);
    }
    fn sum(a: (u8, u8), b: (u8, u8)) -> (u8, u8) {
        ((a.0 + b.0).min(2), (a.1 + b.1).min(2))
    }
    fn port(
        plan: &BgPlan,
        id: u64,
        p: u32,
        memo: &mut BTreeMap<u64, (u8, u8)>,
    ) -> Result<(u8, u8), PortableActionError> {
        let mut count = (0, 0);
        if let Some(edges) = plan.exec_outs.get(&(id, p)) {
            for edge in edges {
                count = sum(count, command_count(plan, edge.to_node, memo)?);
            }
        }
        Ok(count)
    }
    let kind = plan
        .node(id)
        .ok_or(PortableActionError::InvalidGraph)?
        .kind
        .as_str();
    let count = match kind {
        "alife-advance-action" => (1, 1),
        "while" | "for" => {
            if port(plan, id, 0, memo)? != (0, 0) {
                return Err(PortableActionError::InvalidGraph);
            }
            port(plan, id, 1, memo)?
        }
        "run-graph" => {
            let success = port(plan, id, 0, memo)?;
            if plan.exec_outs.contains_key(&(id, 1)) {
                let failure = port(plan, id, 1, memo)?;
                (success.0.min(failure.0), success.1.max(failure.1))
            } else {
                success
            }
        }
        "branch" => {
            let a = port(plan, id, 0, memo)?;
            let b = port(plan, id, 1, memo)?;
            (a.0.min(b.0), a.1.max(b.1))
        }
        "sequence" => sum(port(plan, id, 0, memo)?, port(plan, id, 1, memo)?),
        _ => port(plan, id, 0, memo)?,
    };
    memo.insert(id, count);
    Ok(count)
}
pub(crate) fn portable_value(value: &BgValue) -> bool {
    match value {
        BgValue::F32(v) => v.is_finite(),
        BgValue::Vec3(v) => v.iter().all(|v| v.is_finite()),
        BgValue::Bool(_) | BgValue::Str(_) => true,
        BgValue::Entity(_) => false,
    }
}
struct NoInput;
impl BgInput for NoInput {}
struct LogicalHost<'a> {
    id: u64,
    action: &'a str,
    token: &'a str,
    goal: &'a str,
    work: &'a str,
    cursor: &'a str,
    lod: &'a str,
    clock: Option<(u64, u64)>,
    subplans: Option<&'a Subplans>,
    position: Option<[f32; 3]>,
    committed_pose: Option<BgPoseChange>,
    commands: u8,
    invalid: bool,
}
impl BgHost for LogicalHost<'_> {
    fn alife_agent_id(&self, id: u64) -> String {
        if id == self.id {
            id.to_string()
        } else {
            String::new()
        }
    }
    fn alife_intent(&self, id: u64) -> (String, String) {
        if id == self.id {
            (self.action.into(), self.token.into())
        } else {
            Default::default()
        }
    }
    fn alife_goal(&self, id: u64) -> String {
        if id == self.id {
            self.goal.into()
        } else {
            String::new()
        }
    }
    fn alife_execution_state(&self, id: u64) -> (String, String, String, String) {
        if id == self.id {
            (
                "logical".into(),
                self.lod.into(),
                self.work.into(),
                self.cursor.into(),
            )
        } else {
            Default::default()
        }
    }
    fn alife_portable_subgraph(&self, id: u64, path: &str) -> Option<Arc<BgPlan>> {
        if id != self.id {
            return None;
        }
        self.subplans?.get(path).cloned()
    }
    fn alife_simulation_clock(&self, id: u64) -> Option<(u64, u64)> {
        if id == self.id {
            self.clock
        } else {
            None
        }
    }
    fn alife_portable_position(&self, id: u64) -> Option<[f32; 3]> {
        if id == self.id {
            self.position
        } else {
            None
        }
    }
    fn alife_portable_advance_action(
        &mut self,
        id: u64,
        token: &str,
        pose: Option<&BgPoseChange>,
    ) -> bool {
        if pose.is_some_and(|p| !p.valid() || self.position != Some(p.base)) {
            self.invalid = true;
            return false;
        }
        if !self.alife_advance_action(id, token) {
            return false;
        }
        self.committed_pose = pose.copied();
        true
    }
    fn alife_advance_action(&mut self, id: u64, token: &str) -> bool {
        if id != self.id || token != self.token || self.commands != 0 {
            self.invalid = true;
            return false;
        }
        self.commands = 1;
        true
    }
    fn post_event(&mut self, _: BgEvent) {
        self.invalid = true;
    }
    fn entity_position(&self, _: u64) -> Option<Vec3> {
        None
    }
    fn translate(&mut self, _: u64, _: Vec3) {
        self.invalid = true;
    }
    fn rotate_deg(&mut self, _: u64, _: Vec3) {
        self.invalid = true;
    }
    fn set_enabled(&mut self, _: u64, _: bool) {
        self.invalid = true;
    }
    fn set_position(&mut self, _: u64, _: Vec3) {
        self.invalid = true;
    }
    fn camera_look_at(&mut self, _: Vec3, _: Vec3) {
        self.invalid = true;
    }
    fn move_character(&mut self, _: u64, _: Vec3, _: f32, _: f32, _: f32) -> Option<bool> {
        self.invalid = true;
        None
    }
    fn spawn_script_object(
        &mut self,
        _: &str,
        _: Vec3,
        _: bool,
        _: Option<&str>,
        _: &BTreeMap<String, BgValue>,
    ) -> u64 {
        self.invalid = true;
        0
    }
    fn spawn_light(&mut self, _: Vec3, _: Vec3, _: f32, _: f32) -> u64 {
        self.invalid = true;
        0
    }
    fn destroy_entity(&mut self, _: u64) {
        self.invalid = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn counter_graph() -> BehaviorGraph {
        serde_yaml_ng::from_str(
            r#"
version: 2
name: Persistent Counter
vars:
  - { name: count, value: 0.0 }
  - { name: starts, value: 0.0 }
nodes:
  - { id: 1, pos: [0.0, 0.0], kind: on-update }
  - { id: 2, pos: [0.0, 0.0], kind: alife-advance-action }
  - { id: 3, pos: [0.0, 0.0], kind: alife-get-intent }
  - { id: 4, pos: [0.0, 0.0], kind: set-var, params: { var: count } }
  - { id: 5, pos: [0.0, 0.0], kind: get-var, params: { var: count } }
  - { id: 6, pos: [0.0, 0.0], kind: add }
  - { id: 7, pos: [0.0, 0.0], kind: constant-scalar, params: { value: 1.0 } }
  - { id: 8, pos: [0.0, 0.0], kind: on-start }
  - { id: 9, pos: [0.0, 0.0], kind: set-var, params: { var: starts } }
  - { id: 10, pos: [0.0, 0.0], kind: get-var, params: { var: starts } }
  - { id: 11, pos: [0.0, 0.0], kind: add }
edges:
  - { from_node: 1, from_port: 0, to_node: 4, to_port: 0 }
  - { from_node: 4, from_port: 0, to_node: 2, to_port: 0 }
  - { from_node: 3, from_port: 1, to_node: 2, to_port: 1 }
  - { from_node: 6, from_port: 0, to_node: 4, to_port: 1 }
  - { from_node: 5, from_port: 0, to_node: 6, to_port: 0 }
  - { from_node: 7, from_port: 0, to_node: 6, to_port: 1 }
  - { from_node: 8, from_port: 0, to_node: 9, to_port: 0 }
  - { from_node: 11, from_port: 0, to_node: 9, to_port: 1 }
  - { from_node: 10, from_port: 0, to_node: 11, to_port: 0 }
  - { from_node: 7, from_port: 0, to_node: 11, to_port: 1 }
"#,
        )
        .unwrap()
    }

    #[test]
    fn portable_context_persists_and_roundtrips_without_restarting() {
        let plan = PortableActionPlan::compile(counter_graph()).unwrap();
        let mut a = plan.new_runtime();
        let mut b = plan.new_runtime();
        for _ in 0..3 {
            plan.advance(&mut a, 1, "2", "3", "4", "5", "0", "Abstract")
                .unwrap();
        }
        plan.advance(&mut b, 2, "2", "3", "4", "5", "0", "Strategic")
            .unwrap();
        assert_eq!(a.vars, vec![BgValue::F32(3.), BgValue::F32(1.)]);
        assert_eq!(b.vars, vec![BgValue::F32(1.), BgValue::F32(1.)]);
        let snapshot = plan.capture_context(&a).unwrap();
        let yaml = serde_yaml_ng::to_string(&snapshot).unwrap();
        let snapshot: BgRuntimeSave = serde_yaml_ng::from_str(&yaml).unwrap();
        let mut restored = plan.new_runtime();
        plan.restore_context(&mut restored, &snapshot).unwrap();
        plan.advance(&mut restored, 1, "2", "4", "4", "5", "0", "Reduced")
            .unwrap();
        assert_eq!(restored.vars, vec![BgValue::F32(4.), BgValue::F32(1.)]);
        let mut invalid = snapshot;
        invalid.vars[0] = BgValue::Bool(true);
        assert_eq!(
            plan.restore_context(&mut restored, &invalid),
            Err(PortableActionError::InvalidContext)
        );
        assert_eq!(restored.vars[0], BgValue::F32(4.));
    }

    fn loop_graph() -> BehaviorGraph {
        serde_yaml_ng::from_str(
            r#"
version: 2
name: Nested loops
vars:
  - { name: count, value: 0.0 }
  - { name: sum, value: 0.0 }
nodes:
  - { id: 1, pos: [0.0, 0.0], kind: on-update }
  - { id: 2, pos: [0.0, 0.0], kind: alife-advance-action }
  - { id: 3, pos: [0.0, 0.0], kind: alife-get-intent }
  - { id: 4, pos: [0.0, 0.0], kind: while }
  - { id: 5, pos: [0.0, 0.0], kind: compare, params: { op: Less } }
  - { id: 6, pos: [0.0, 0.0], kind: get-var, params: { var: count } }
  - { id: 7, pos: [0.0, 0.0], kind: constant-scalar, params: { value: 70.0 } }
  - { id: 8, pos: [0.0, 0.0], kind: set-var, params: { var: count } }
  - { id: 9, pos: [0.0, 0.0], kind: add }
  - { id: 10, pos: [0.0, 0.0], kind: constant-scalar, params: { value: 1.0 } }
  - { id: 11, pos: [0.0, 0.0], kind: for }
  - { id: 12, pos: [0.0, 0.0], kind: for }
  - { id: 13, pos: [0.0, 0.0], kind: constant-scalar, params: { value: 3.0 } }
  - { id: 14, pos: [0.0, 0.0], kind: constant-scalar, params: { value: -1.0 } }
  - { id: 15, pos: [0.0, 0.0], kind: set-var, params: { var: sum } }
  - { id: 16, pos: [0.0, 0.0], kind: add }
  - { id: 17, pos: [0.0, 0.0], kind: add }
  - { id: 18, pos: [0.0, 0.0], kind: get-var, params: { var: sum } }
edges:
  - { from_node: 1, from_port: 0, to_node: 4, to_port: 0 }
  - { from_node: 4, from_port: 0, to_node: 8, to_port: 0 }
  - { from_node: 4, from_port: 1, to_node: 11, to_port: 0 }
  - { from_node: 5, from_port: 0, to_node: 4, to_port: 1 }
  - { from_node: 6, from_port: 0, to_node: 5, to_port: 0 }
  - { from_node: 7, from_port: 0, to_node: 5, to_port: 1 }
  - { from_node: 9, from_port: 0, to_node: 8, to_port: 1 }
  - { from_node: 6, from_port: 0, to_node: 9, to_port: 0 }
  - { from_node: 10, from_port: 0, to_node: 9, to_port: 1 }
  - { from_node: 11, from_port: 0, to_node: 12, to_port: 0 }
  - { from_node: 11, from_port: 1, to_node: 2, to_port: 0 }
  - { from_node: 3, from_port: 1, to_node: 2, to_port: 1 }
  - { from_node: 13, from_port: 0, to_node: 12, to_port: 1 }
  - { from_node: 14, from_port: 0, to_node: 12, to_port: 2 }
  - { from_node: 14, from_port: 0, to_node: 12, to_port: 3 }
  - { from_node: 12, from_port: 0, to_node: 15, to_port: 0 }
  - { from_node: 16, from_port: 0, to_node: 15, to_port: 1 }
  - { from_node: 18, from_port: 0, to_node: 16, to_port: 0 }
  - { from_node: 17, from_port: 0, to_node: 16, to_port: 1 }
  - { from_node: 11, from_port: 2, to_node: 17, to_port: 0 }
  - { from_node: 12, from_port: 2, to_node: 17, to_port: 1 }
"#,
        )
        .unwrap()
    }

    #[test]
    fn nested_loops_yield_and_restore_with_exact_indices() {
        let plan = PortableActionPlan::compile(loop_graph()).unwrap();
        let mut rt = plan.new_runtime();
        let mut saw_nested = false;
        let mut finished = false;
        for _ in 0..100 {
            let outcome = plan
                .advance(&mut rt, 1, "2", "3", "4", "5", "0", "Abstract")
                .unwrap();
            assert!(rt.steps <= crate::runtime::BG_PORTABLE_SLICE);
            if outcome == PortableActionOutcome::Advanced {
                finished = true;
                break;
            }
            let saved = plan.capture_context(&rt).unwrap();
            if saved.continuation.for_frames.len() == 2 {
                saw_nested = true;
                let mut bad = saved.clone();
                bad.continuation.for_frames[1].step = 0;
                assert_eq!(
                    plan.restore_context(&mut rt, &bad),
                    Err(PortableActionError::InvalidContext)
                );
            }
            // Transfer to a newly created runtime on every yield.
            let yaml = serde_yaml_ng::to_string(&saved).unwrap();
            let saved = serde_yaml_ng::from_str(&yaml).unwrap();
            let mut next = BgRuntime::from_graph(plan.graph());
            plan.restore_context(&mut next, &saved).unwrap();
            rt = next;
        }
        assert!(finished && saw_nested);
        assert_eq!(rt.vars, vec![BgValue::F32(70.), BgValue::F32(240.)]);
        assert!(rt.continuation.is_empty());
    }

    #[test]
    fn long_while_is_not_rejected_by_compile_time_iteration_cap() {
        let mut graph = loop_graph();
        graph
            .nodes
            .iter_mut()
            .find(|n| n.id == 7)
            .unwrap()
            .params
            .insert("value".into(), crate::BgParamValue::F32(10000.));
        let plan = PortableActionPlan::compile(graph).unwrap();
        let mut rt = plan.new_runtime();
        for _ in 0..150 {
            assert_eq!(
                plan.advance(&mut rt, 1, "2", "3", "4", "5", "0", "Strategic")
                    .unwrap(),
                PortableActionOutcome::Pending
            );
            assert!(rt.steps <= crate::runtime::BG_PORTABLE_SLICE);
        }
        assert!(rt.vars[0] != BgValue::F32(0.));
        let mut done = false;
        for _ in 0..1000 {
            if plan
                .advance(&mut rt, 1, "2", "3", "4", "5", "0", "Full")
                .unwrap()
                == PortableActionOutcome::Advanced
            {
                done = true;
                break;
            }
        }
        assert!(done);
        assert_eq!(rt.vars, vec![BgValue::F32(10000.), BgValue::F32(240.)]);
    }

    #[test]
    fn loop_body_cannot_commit_terminal_action() {
        let mut graph = loop_graph();
        graph.edges.push(crate::BgEdge {
            from_node: 12,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        });
        assert!(matches!(
            PortableActionPlan::compile(graph),
            Err(PortableActionError::InvalidGraph)
        ));
    }

    #[test]
    fn zero_iteration_and_invalid_step() {
        let mut graph = loop_graph();
        // Both outer loop and While have zero iterations.
        graph.edges.push(crate::BgEdge {
            from_node: 6,
            from_port: 0,
            to_node: 11,
            to_port: 2,
        });
        graph
            .edges
            .iter_mut()
            .find(|e| e.from_node == 7 && e.to_node == 5)
            .unwrap()
            .from_node = 6;
        let plan = PortableActionPlan::compile(graph.clone()).unwrap();
        let mut rt = plan.new_runtime();
        assert_eq!(
            plan.advance(&mut rt, 1, "2", "3", "4", "5", "0", "Abstract")
                .unwrap(),
            PortableActionOutcome::Advanced
        );
        assert_eq!(rt.vars, vec![BgValue::F32(0.), BgValue::F32(0.)]);
        graph.edges.push(crate::BgEdge {
            from_node: 6,
            from_port: 0,
            to_node: 11,
            to_port: 3,
        });
        let plan = PortableActionPlan::compile(graph).unwrap();
        let mut rt = plan.new_runtime();
        assert!(plan
            .advance(&mut rt, 1, "2", "3", "4", "5", "0", "Abstract")
            .is_err());
    }

    fn transfer_graph(transfer: &str, while_loop: bool) -> BehaviorGraph {
        let mut graph = loop_graph();
        // Insert Sequence after the increment (While) or sum (inner For).
        // Its second branch increments sum by 1000, and must be skipped.
        let fragment: BehaviorGraph = serde_yaml_ng::from_str(&format!(
            r#"
version: 2
nodes:
  - {{ id: 21, pos: [0.0, 0.0], kind: sequence }}
  - {{ id: 22, pos: [0.0, 0.0], kind: {transfer} }}
  - {{ id: 23, pos: [0.0, 0.0], kind: set-var, params: {{ var: sum }} }}
  - {{ id: 24, pos: [0.0, 0.0], kind: constant-scalar, params: {{ value: 1000.0 }} }}
edges:
  - {{ from_node: 21, from_port: 0, to_node: 22, to_port: 0 }}
  - {{ from_node: 21, from_port: 1, to_node: 23, to_port: 0 }}
  - {{ from_node: 24, from_port: 0, to_node: 23, to_port: 1 }}
"#
        ))
        .unwrap();
        graph.nodes.extend(fragment.nodes);
        graph.edges.extend(fragment.edges);
        graph.edges.push(crate::BgEdge {
            from_node: if while_loop { 8 } else { 15 },
            from_port: 0,
            to_node: 21,
            to_port: 0,
        });
        graph
    }

    #[test]
    fn loop_transfers_unwind_only_nearest_scope_and_survive_checkpoint() {
        for (kind, while_loop, count, sum) in [
            ("break", false, 70., 75.), // sum(i+3), i=0..9
            ("continue", false, 70., 240.),
            ("break", true, 1., 240.),
            ("continue", true, 70., 240.),
        ] {
            let plan = PortableActionPlan::compile(transfer_graph(kind, while_loop)).unwrap();
            let mut rt = plan.new_runtime();
            let mut finished = false;
            for _ in 0..100 {
                let outcome = plan
                    .advance(&mut rt, 1, "2", "3", "4", "5", "0", "Abstract")
                    .unwrap();
                assert!(rt.steps <= crate::runtime::BG_PORTABLE_SLICE);
                if outcome == PortableActionOutcome::Advanced {
                    finished = true;
                    break;
                }
                let saved = plan.capture_context(&rt).unwrap();
                let yaml = serde_yaml_ng::to_string(&saved).unwrap();
                let saved = serde_yaml_ng::from_str(&yaml).unwrap();
                let mut next = BgRuntime::from_graph(plan.graph());
                plan.restore_context(&mut next, &saved).unwrap();
                rt = next;
            }
            assert!(finished, "{kind} while={while_loop}");
            assert_eq!(
                rt.vars,
                vec![BgValue::F32(count), BgValue::F32(sum)],
                "{kind} while={while_loop}"
            );
            assert!(rt.continuation.is_empty());
        }
    }

    #[test]
    fn loop_transfer_outside_body_is_rejected() {
        let mut graph = transfer_graph("break", false);
        // Same control node reachable both inside and outside the loop.
        graph.edges.push(crate::BgEdge {
            from_node: 1,
            from_port: 0,
            to_node: 22,
            to_port: 0,
        });
        assert!(matches!(
            PortableActionPlan::compile(graph),
            Err(PortableActionError::InvalidGraph)
        ));
    }

    #[test]
    fn while_frame_rejects_invalid_marker() {
        let plan = PortableActionPlan::compile(loop_graph()).unwrap();
        let mut rt = plan.new_runtime();
        assert_eq!(
            plan.advance(&mut rt, 1, "2", "3", "4", "5", "0", "Abstract")
                .unwrap(),
            PortableActionOutcome::Pending
        );
        let mut saved = plan.capture_context(&rt).unwrap();
        assert_eq!(saved.continuation.while_frames.len(), 1);
        saved.continuation.while_frames[0].0 = usize::MAX;
        assert_eq!(
            plan.restore_context(&mut rt, &saved),
            Err(PortableActionError::InvalidContext)
        );
    }

    #[test]
    fn synchronous_loop_transfers_match_portable_execution() {
        for (kind, while_loop, count, sum) in [
            ("break", false, 70., 75.),
            ("continue", false, 70., 240.),
            ("break", true, 1., 240.),
            ("continue", true, 70., 240.),
        ] {
            let plan = PortableActionPlan::compile(transfer_graph(kind, while_loop)).unwrap();
            let mut rt = BgRuntime::from_graph(plan.graph());
            let mut host = LogicalHost {
                id: 1,
                action: "2",
                token: "3",
                goal: "4",
                work: "5",
                cursor: "0",
                lod: "Full",
                clock: None,
                subplans: None,
                position: None,
                committed_pose: None,
                commands: 0,
                invalid: false,
            };
            let frame = BgFrame {
                dt: 0.,
                play_time: 0.,
                root_plan_uid: plan.plan.plan_uid,
                input: &NoInput,
                events: &[],
                trace: false,
                debug: None,
            };
            crate::runtime::tick(&mut host, 1, &plan.plan, &mut rt, &frame);
            assert_eq!(host.commands, 1);
            assert_eq!(
                rt.vars,
                vec![BgValue::F32(count), BgValue::F32(sum)],
                "{kind} while={while_loop}"
            );
            assert!(rt.continuation.is_empty());
            assert!(rt.loop_control.is_none());
            assert_eq!(rt.sync_loop_depth, 0);
        }
    }

    fn waiting_graph() -> BehaviorGraph {
        serde_yaml_ng::from_str(
            r#"
version: 2
name: Wait inside For
vars:
  - { name: count, value: 0.0 }
  - { name: seconds, value: 0.2 }
nodes:
  - { id: 1, pos: [0.0, 0.0], kind: on-update }
  - { id: 2, pos: [0.0, 0.0], kind: alife-advance-action }
  - { id: 3, pos: [0.0, 0.0], kind: alife-get-intent }
  - { id: 4, pos: [0.0, 0.0], kind: for }
  - { id: 5, pos: [0.0, 0.0], kind: constant-scalar, params: { value: 3.0 } }
  - { id: 6, pos: [0.0, 0.0], kind: delay, params: { seconds: 0.1 } }
  - { id: 7, pos: [0.0, 0.0], kind: wait }
  - { id: 8, pos: [0.0, 0.0], kind: get-var, params: { var: seconds } }
  - { id: 9, pos: [0.0, 0.0], kind: set-var, params: { var: count } }
  - { id: 10, pos: [0.0, 0.0], kind: get-var, params: { var: count } }
  - { id: 11, pos: [0.0, 0.0], kind: add }
  - { id: 12, pos: [0.0, 0.0], kind: constant-scalar, params: { value: 1.0 } }
edges:
  - { from_node: 1, from_port: 0, to_node: 4, to_port: 0 }
  - { from_node: 5, from_port: 0, to_node: 4, to_port: 2 }
  - { from_node: 4, from_port: 0, to_node: 6, to_port: 0 }
  - { from_node: 4, from_port: 1, to_node: 2, to_port: 0 }
  - { from_node: 3, from_port: 1, to_node: 2, to_port: 1 }
  - { from_node: 6, from_port: 0, to_node: 7, to_port: 0 }
  - { from_node: 8, from_port: 0, to_node: 7, to_port: 1 }
  - { from_node: 7, from_port: 0, to_node: 9, to_port: 0 }
  - { from_node: 11, from_port: 0, to_node: 9, to_port: 1 }
  - { from_node: 10, from_port: 0, to_node: 11, to_port: 0 }
  - { from_node: 12, from_port: 0, to_node: 11, to_port: 1 }
"#,
        )
        .unwrap()
    }

    #[test]
    fn delay_and_wait_preserve_loop_and_deadline_across_hosts() {
        let plan = PortableActionPlan::compile(waiting_graph()).unwrap();
        let mut rt = plan.new_runtime();
        let step = |rt: &mut BgRuntime, tick: u64| {
            plan.advance_at(rt, 1, "2", "3", "4", "5", "0", "Abstract", tick, 50_000)
                .unwrap()
        };
        assert_eq!(step(&mut rt, 10), PortableActionOutcome::Pending);
        assert_eq!(rt.portable_wake_tick(), Some(12));
        let saved = plan.capture_context(&rt).unwrap();
        for _ in 0..10 {
            assert_eq!(step(&mut rt, 11), PortableActionOutcome::Pending);
            assert_eq!(plan.capture_context(&rt).unwrap(), saved);
            assert_eq!(rt.steps, 0);
        }
        let yaml = serde_yaml_ng::to_string(&saved).unwrap();
        let restored = serde_yaml_ng::from_str(&yaml).unwrap();
        let mut physical = BgRuntime::from_graph(plan.graph());
        plan.restore_context(&mut physical, &restored).unwrap();
        let mut host = LogicalHost {
            id: 91,
            action: "2",
            token: "4",
            goal: "4",
            work: "5",
            cursor: "0",
            lod: "Full",
            clock: Some((12, 50_000)),
            subplans: None,
            position: None,
            committed_pose: None,
            commands: 0,
            invalid: false,
        };
        // Render time and delta deliberately disagree with the simulation clock.
        let frame = BgFrame {
            dt: 9.,
            play_time: 999.,
            root_plan_uid: plan.plan.plan_uid,
            input: &NoInput,
            events: &[],
            trace: false,
            debug: None,
        };
        crate::runtime::tick(&mut host, 91, &plan.plan, &mut physical, &frame);
        assert_eq!(host.commands, 0);
        assert_eq!(physical.portable_wake_tick(), Some(16));
        assert_eq!(physical.vars[0], BgValue::F32(0.));
        let saved = plan.capture_context(&physical).unwrap();
        plan.restore_context(&mut rt, &saved).unwrap();
        // Changing the duration during an existing wait must not reschedule it.
        rt.vars[1] = BgValue::F32(0.);
        assert_eq!(step(&mut rt, 15), PortableActionOutcome::Pending);
        assert_eq!(rt.portable_wake_tick(), Some(16));
        assert_eq!(step(&mut rt, 16), PortableActionOutcome::Pending);
        assert_eq!(rt.vars[0], BgValue::F32(1.));
        assert_eq!(rt.portable_wake_tick(), Some(18));
        assert_eq!(step(&mut rt, 18), PortableActionOutcome::Pending);
        assert_eq!(rt.portable_wake_tick(), Some(19));
        assert_eq!(step(&mut rt, 19), PortableActionOutcome::Pending);
        assert_eq!(rt.vars[0], BgValue::F32(2.));
        assert_eq!(rt.portable_wake_tick(), Some(21));
        assert_eq!(step(&mut rt, 21), PortableActionOutcome::Pending);
        assert_eq!(rt.portable_wake_tick(), Some(22));
        assert_eq!(step(&mut rt, 22), PortableActionOutcome::Advanced);
        assert_eq!(rt.vars[0], BgValue::F32(3.));
        assert!(rt.continuation.is_empty());
    }

    #[test]
    fn portable_wait_replacement_and_clock_validation() {
        let plan = PortableActionPlan::compile(waiting_graph()).unwrap();
        let mut rt = plan.new_runtime();
        assert!(plan
            .advance(&mut rt, 1, "2", "3", "4", "5", "0", "Abstract")
            .is_err());
        assert_eq!(
            plan.advance_at(&mut rt, 1, "2", "3", "4", "5", "0", "Abstract", 10, 50_000)
                .unwrap(),
            PortableActionOutcome::Pending
        );
        let saved = plan.capture_context(&rt).unwrap();
        assert!(plan
            .advance_at(&mut rt, 1, "2", "3", "4", "5", "0", "Abstract", 11, 100_000)
            .is_err());
        assert_eq!(plan.capture_context(&rt).unwrap(), saved);
        let mut bad = saved.clone();
        bad.continuation.wait.as_mut().unwrap().node = 999;
        assert_eq!(
            plan.restore_context(&mut rt, &bad),
            Err(PortableActionError::InvalidContext)
        );
        assert_eq!(
            plan.advance_at(&mut rt, 1, "2", "3", "4", "6", "0", "Abstract", 100, 50_000)
                .unwrap(),
            PortableActionOutcome::Pending
        );
        assert_eq!(rt.portable_wake_tick(), Some(102));
        assert_eq!(rt.vars[0], BgValue::F32(0.));
    }

    #[test]
    fn wait_only_graph_accepts_long_delay_without_compile_dry_run() {
        let mut graph: BehaviorGraph = serde_yaml_ng::from_str(include_str!(
            "../../../assets/behaviors/simulation_action.geb"
        ))
        .unwrap();
        let extra: BehaviorGraph = serde_yaml_ng::from_str(
            r#"
version: 2
nodes:
  - { id: 10, pos: [0.0, 0.0], kind: delay, params: { seconds: 3600.0 } }
edges:
  - { from_node: 1, from_port: 0, to_node: 10, to_port: 0 }
  - { from_node: 10, from_port: 0, to_node: 2, to_port: 0 }
"#,
        )
        .unwrap();
        graph
            .edges
            .retain(|e| !(e.from_node == 1 && e.to_node == 2));
        graph.nodes.extend(extra.nodes);
        graph.edges.extend(extra.edges);
        let plan = PortableActionPlan::compile(graph).unwrap();
        let mut rt = plan.new_runtime();
        assert_eq!(
            plan.advance_at(&mut rt, 1, "2", "3", "4", "5", "0", "Abstract", 1, 100_000)
                .unwrap(),
            PortableActionOutcome::Pending
        );
        assert_eq!(rt.portable_wake_tick(), Some(36_001));
        assert_eq!(
            plan.advance_at(&mut rt, 1, "2", "3", "4", "5", "0", "Abstract", 36_001, 100_000)
                .unwrap(),
            PortableActionOutcome::Advanced
        );
    }

    fn call_bundle() -> (BehaviorGraph, BTreeMap<String, BehaviorGraph>) {
        let root: BehaviorGraph = serde_yaml_ng::from_str(
            r#"
version: 2
vars:
  - { name: arg, value: 5.0 }
  - { name: result, value: 0.0 }
nodes:
  - { id: 1, pos: [0.0, 0.0], kind: on-update }
  - { id: 2, pos: [0.0, 0.0], kind: alife-advance-action }
  - { id: 3, pos: [0.0, 0.0], kind: alife-get-intent }
  - { id: 4, pos: [0.0, 0.0], kind: run-graph, params: { path: "middle.geb" } }
  - { id: 5, pos: [0.0, 0.0], kind: get-var, params: { var: arg } }
  - { id: 6, pos: [0.0, 0.0], kind: delay, params: { seconds: 0.05 } }
  - { id: 7, pos: [0.0, 0.0], kind: set-var, params: { var: result } }
edges:
  - { from_node: 1, from_port: 0, to_node: 4, to_port: 0 }
  - { from_node: 5, from_port: 0, to_node: 4, to_port: 1 }
  - { from_node: 4, from_port: 0, to_node: 6, to_port: 0 }
  - { from_node: 6, from_port: 0, to_node: 7, to_port: 0 }
  - { from_node: 4, from_port: 2, to_node: 7, to_port: 1 }
  - { from_node: 7, from_port: 0, to_node: 2, to_port: 0 }
  - { from_node: 3, from_port: 1, to_node: 2, to_port: 1 }
"#,
        )
        .unwrap();
        let middle: BehaviorGraph = serde_yaml_ng::from_str(
            r#"
version: 2
inputs:
  - { name: arg, ty: f32 }
outputs:
  - { name: result, ty: f32 }
nodes:
  - { id: 1, pos: [0.0, 0.0], kind: on-start }
  - { id: 2, pos: [0.0, 0.0], kind: run-graph, params: { path: "leaf.geb" } }
  - { id: 3, pos: [0.0, 0.0], kind: get-var, params: { var: arg } }
  - { id: 4, pos: [0.0, 0.0], kind: set-var, params: { var: result } }
edges:
  - { from_node: 1, from_port: 0, to_node: 2, to_port: 0 }
  - { from_node: 3, from_port: 0, to_node: 2, to_port: 1 }
  - { from_node: 2, from_port: 0, to_node: 4, to_port: 0 }
  - { from_node: 2, from_port: 2, to_node: 4, to_port: 1 }
"#,
        )
        .unwrap();
        let leaf: BehaviorGraph = serde_yaml_ng::from_str(
            r#"
version: 2
inputs:
  - { name: arg, ty: f32 }
outputs:
  - { name: result, ty: f32 }
nodes:
  - { id: 1, pos: [0.0, 0.0], kind: on-update }
  - { id: 2, pos: [0.0, 0.0], kind: for }
  - { id: 3, pos: [0.0, 0.0], kind: constant-scalar, params: { value: 40.0 } }
  - { id: 4, pos: [0.0, 0.0], kind: set-var, params: { var: result } }
  - { id: 5, pos: [0.0, 0.0], kind: add }
  - { id: 6, pos: [0.0, 0.0], kind: get-var, params: { var: arg } }
  - { id: 7, pos: [0.0, 0.0], kind: get-var, params: { var: result } }
  - { id: 8, pos: [0.0, 0.0], kind: delay, params: { seconds: 0.1 } }
edges:
  - { from_node: 1, from_port: 0, to_node: 2, to_port: 0 }
  - { from_node: 3, from_port: 0, to_node: 2, to_port: 2 }
  - { from_node: 2, from_port: 0, to_node: 4, to_port: 0 }
  - { from_node: 2, from_port: 1, to_node: 8, to_port: 0 }
  - { from_node: 5, from_port: 0, to_node: 4, to_port: 1 }
  - { from_node: 6, from_port: 0, to_node: 5, to_port: 0 }
  - { from_node: 7, from_port: 0, to_node: 5, to_port: 1 }
"#,
        )
        .unwrap();
        (
            root,
            BTreeMap::from([("middle.geb".into(), middle), ("leaf.geb".into(), leaf)]),
        )
    }

    #[test]
    fn nested_fresh_calls_keep_arguments_budget_wait_and_outputs() {
        let (root, deps) = call_bundle();
        let plan = PortableActionPlan::compile_bundle(root, deps).unwrap();
        let mut rt = plan.new_runtime();
        let step = |rt: &mut BgRuntime, tick: u64| {
            plan.advance_at(rt, 1, "2", "3", "4", "5", "0", "Abstract", tick, 50_000)
                .unwrap()
        };
        assert_eq!(step(&mut rt, 10), PortableActionOutcome::Pending);
        assert_eq!(rt.steps, crate::runtime::BG_PORTABLE_SLICE);
        let call = rt.continuation.call.as_ref().unwrap();
        assert_eq!(call.runtime.vars[0], BgValue::F32(5.));
        let leaf = call.runtime.continuation.call.as_ref().unwrap();
        assert_eq!(leaf.runtime.vars[0], BgValue::F32(5.));
        assert_eq!(leaf.runtime.continuation.for_frames.len(), 1);
        rt.vars[0] = BgValue::F32(99.);
        let mut bad = plan.capture_context(&rt).unwrap();
        bad.continuation
            .call
            .as_mut()
            .unwrap()
            .runtime
            .continuation
            .call
            .as_mut()
            .unwrap()
            .path = "wrong.geb".into();
        assert_eq!(
            plan.restore_context(&mut rt, &bad),
            Err(PortableActionError::InvalidContext)
        );
        let mut now = 10;
        while rt.portable_wake_tick().is_none() {
            now += 1;
            assert!(now < 20);
            let yaml = serde_yaml_ng::to_string(&plan.capture_context(&rt).unwrap()).unwrap();
            let saved = serde_yaml_ng::from_str(&yaml).unwrap();
            let mut next = plan.new_runtime();
            plan.restore_context(&mut next, &saved).unwrap();
            rt = next;
            assert_eq!(step(&mut rt, now), PortableActionOutcome::Pending);
            assert!(rt.steps <= crate::runtime::BG_PORTABLE_SLICE);
        }
        let wake = rt.portable_wake_tick().unwrap();
        let saved = plan.capture_context(&rt).unwrap();
        assert_eq!(step(&mut rt, wake - 1), PortableActionOutcome::Pending);
        assert_eq!(plan.capture_context(&rt).unwrap(), saved);
        let mut physical = BgRuntime::from_graph(plan.graph());
        plan.restore_context(&mut physical, &saved).unwrap();
        let mut host = LogicalHost {
            id: 91,
            action: "2",
            token: "4",
            goal: "4",
            work: "5",
            cursor: "0",
            lod: "Full",
            clock: Some((wake, 50_000)),
            subplans: Some(&plan.subplans),
            position: None,
            committed_pose: None,
            commands: 0,
            invalid: false,
        };
        let frame = BgFrame {
            dt: 9.,
            play_time: 999.,
            root_plan_uid: plan.plan.plan_uid,
            input: &NoInput,
            events: &[],
            trace: false,
            debug: None,
        };
        crate::runtime::tick(&mut host, 91, &plan.plan, &mut physical, &frame);
        assert_eq!(host.commands, 0);
        assert_eq!(physical.portable_wake_tick(), Some(wake + 1));
        assert!(physical.continuation.call.is_none());
        assert_eq!(
            physical.continuation.call_outputs[&4][&2],
            BgValue::F32(200.)
        );
        let yaml = serde_yaml_ng::to_string(&plan.capture_context(&physical).unwrap()).unwrap();
        plan.restore_context(&mut rt, &serde_yaml_ng::from_str(&yaml).unwrap())
            .unwrap();
        assert_eq!(step(&mut rt, wake + 1), PortableActionOutcome::Advanced);
        assert_eq!(rt.vars, vec![BgValue::F32(99.), BgValue::F32(200.)]);
        assert!(rt.continuation.is_empty());
    }

    #[test]
    fn portable_bundle_rejects_missing_recursive_and_persistent_calls() {
        let (root, deps) = call_bundle();
        assert!(matches!(
            PortableActionPlan::compile(root.clone()),
            Err(PortableActionError::InvalidGraph)
        ));
        let mut recursive = deps.clone();
        let n = recursive
            .get_mut("middle.geb")
            .unwrap()
            .nodes
            .iter_mut()
            .find(|n| n.kind == "run-graph")
            .unwrap();
        n.params
            .insert("path".into(), crate::BgParamValue::Str("middle.geb".into()));
        assert!(matches!(
            PortableActionPlan::compile_bundle(root.clone(), recursive),
            Err(PortableActionError::InvalidGraph)
        ));
        let mut persistent = root.clone();
        persistent
            .nodes
            .iter_mut()
            .find(|n| n.kind == "run-graph")
            .unwrap()
            .params
            .insert(
                "restart".into(),
                crate::BgParamValue::Str("persistent".into()),
            );
        assert!(matches!(
            PortableActionPlan::compile_bundle(persistent, deps),
            Err(PortableActionError::Unsupported)
        ));
    }

    #[test]
    fn portable_time_and_delta_use_simulation_clock_on_both_hosts() {
        let mut graph: BehaviorGraph = serde_yaml_ng::from_str(include_str!(
            "../../../assets/behaviors/simulation_action.geb"
        ))
        .unwrap();
        let fragment: BehaviorGraph = serde_yaml_ng::from_str(
            r#"
version: 2
vars:
  - { name: t, value: 0.0 }
  - { name: dt, value: 0.0 }
nodes:
  - { id: 8, pos: [0.0, 0.0], kind: time }
  - { id: 9, pos: [0.0, 0.0], kind: delta-time }
  - { id: 10, pos: [0.0, 0.0], kind: set-var, params: { var: t } }
  - { id: 11, pos: [0.0, 0.0], kind: set-var, params: { var: dt } }
edges:
  - { from_node: 1, from_port: 0, to_node: 10, to_port: 0 }
  - { from_node: 10, from_port: 0, to_node: 11, to_port: 0 }
  - { from_node: 11, from_port: 0, to_node: 2, to_port: 0 }
  - { from_node: 8, from_port: 0, to_node: 10, to_port: 1 }
  - { from_node: 9, from_port: 0, to_node: 11, to_port: 1 }
"#,
        )
        .unwrap();
        graph
            .edges
            .retain(|e| !(e.from_node == 1 && e.to_node == 2));
        graph.nodes.extend(fragment.nodes);
        graph.edges.extend(fragment.edges);
        graph.vars.extend(fragment.vars);
        let plan = PortableActionPlan::compile(graph).unwrap();
        let mut rt = plan.new_runtime();
        assert!(plan
            .advance(&mut rt, 1, "2", "3", "4", "5", "0", "Abstract")
            .is_err());
        assert_eq!(
            plan.advance_at(&mut rt, 1, "2", "3", "4", "5", "0", "Abstract", 100, 50_000)
                .unwrap(),
            PortableActionOutcome::Advanced
        );
        assert_eq!(rt.vars, vec![BgValue::F32(5.), BgValue::F32(0.05)]);
        let saved = plan.capture_context(&rt).unwrap();
        let mut physical = BgRuntime::from_graph(plan.graph());
        plan.restore_context(&mut physical, &saved).unwrap();
        let mut host = LogicalHost {
            id: 91,
            action: "2",
            token: "4",
            goal: "4",
            work: "5",
            cursor: "0",
            lod: "Full",
            clock: Some((101, 50_000)),
            subplans: Some(&plan.subplans),
            position: None,
            committed_pose: None,
            commands: 0,
            invalid: false,
        };
        let frame = BgFrame {
            dt: 9.,
            play_time: 999.,
            root_plan_uid: plan.plan.plan_uid,
            input: &NoInput,
            events: &[],
            trace: false,
            debug: None,
        };
        crate::runtime::tick(&mut host, 91, &plan.plan, &mut physical, &frame);
        assert_eq!(host.commands, 1);
        assert_eq!(physical.vars, vec![BgValue::F32(5.05), BgValue::F32(0.05)]);
    }

    #[test]
    fn instruction_slice_is_shared_across_frames_and_lod_handoffs() {
        let plan = PortableActionPlan::compile(long_counter_graph()).unwrap();
        let mut rt = plan.new_runtime();
        assert_eq!(
            plan.advance_at(&mut rt, 1, "2", "3", "4", "5", "0", "Abstract", 10, 50_000)
                .unwrap(),
            PortableActionOutcome::Pending
        );
        assert_eq!(rt.steps, crate::runtime::BG_PORTABLE_SLICE);
        let saved = plan.capture_context(&rt).unwrap();
        for _ in 0..10 {
            assert_eq!(
                plan.advance_at(&mut rt, 1, "2", "3", "4", "5", "0", "Abstract", 10, 50_000)
                    .unwrap(),
                PortableActionOutcome::Pending
            );
            assert_eq!(plan.capture_context(&rt).unwrap(), saved);
        }
        let yaml = serde_yaml_ng::to_string(&saved).unwrap();
        let mut physical = BgRuntime::from_graph(plan.graph());
        plan.restore_context(&mut physical, &serde_yaml_ng::from_str(&yaml).unwrap())
            .unwrap();
        let mut host = LogicalHost {
            id: 91,
            action: "2",
            token: "4",
            goal: "4",
            work: "5",
            cursor: "0",
            lod: "Full",
            clock: Some((10, 50_000)),
            subplans: Some(&plan.subplans),
            position: None,
            committed_pose: None,
            commands: 0,
            invalid: false,
        };
        let frame = BgFrame {
            dt: 9.,
            play_time: 999.,
            root_plan_uid: plan.plan.plan_uid,
            input: &NoInput,
            events: &[],
            trace: false,
            debug: None,
        };
        for _ in 0..10 {
            crate::runtime::tick(&mut host, 91, &plan.plan, &mut physical, &frame);
            assert_eq!(host.commands, 0);
            assert_eq!(physical.steps, 0);
            assert_eq!(plan.capture_context(&physical).unwrap(), saved);
        }
        host.clock = Some((11, 50_000));
        crate::runtime::tick(&mut host, 91, &plan.plan, &mut physical, &frame);
        assert_eq!(host.commands, 1);
        assert!(!physical.has_continuation());
        let complete = plan.capture_context(&physical).unwrap();
        crate::runtime::tick(&mut host, 91, &plan.plan, &mut physical, &frame);
        assert_eq!(host.commands, 1);
        assert_eq!(plan.capture_context(&physical).unwrap(), complete);
        assert_eq!(physical.portable_slice_tick, Some(11));
    }

    #[test]
    fn run_graph_failure_branch_handles_invalid_child_without_stale_outputs() {
        let (mut root, mut deps) = call_bundle();
        let leaf = deps.get_mut("leaf.geb").unwrap();
        // Force invalid zero For step using the default result variable.
        leaf.edges.push(crate::BgEdge {
            from_node: 7,
            from_port: 0,
            to_node: 2,
            to_port: 3,
        });
        let unhandled = PortableActionPlan::compile_bundle(root.clone(), deps.clone()).unwrap();
        let mut rt = unhandled.new_runtime();
        assert!(unhandled
            .advance_at(&mut rt, 1, "2", "3", "4", "5", "0", "Abstract", 10, 50_000)
            .is_err());
        assert_eq!(rt.vars, vec![BgValue::F32(5.), BgValue::F32(0.)]);
        // Catch a nested failure at the root and route directly to its
        // explicitly authored terminal action (no output is produced).
        root.edges.push(crate::BgEdge {
            from_node: 4,
            from_port: 1,
            to_node: 2,
            to_port: 0,
        });
        let plan = PortableActionPlan::compile_bundle(root, deps).unwrap();
        let mut rt = plan.new_runtime();
        assert_eq!(
            plan.advance_at(&mut rt, 1, "2", "3", "4", "5", "0", "Abstract", 10, 50_000)
                .unwrap(),
            PortableActionOutcome::Advanced
        );
        assert_eq!(rt.vars, vec![BgValue::F32(5.), BgValue::F32(0.)]);
        assert!(rt.continuation.is_empty());
    }

    #[test]
    fn portable_transform_is_staged_until_terminal_command_and_checks_conflicts() {
        let mut graph: BehaviorGraph = serde_yaml_ng::from_str(include_str!(
            "../../../assets/behaviors/simulation_action.geb"
        ))
        .unwrap();
        let fragment: BehaviorGraph = serde_yaml_ng::from_str(
            r#"
version: 2
vars:
  - { name: target, value: [10.0, 0.0, 20.0] }
  - { name: delta, value: [1.0, 2.0, 3.0] }
  - { name: observed, value: [0.0, 0.0, 0.0] }
nodes:
  - { id: 8, pos: [0.0, 0.0], kind: set-position }
  - { id: 9, pos: [0.0, 0.0], kind: get-var-vec3, params: { var: target } }
  - { id: 10, pos: [0.0, 0.0], kind: delay, params: { seconds: 0.1 } }
  - { id: 11, pos: [0.0, 0.0], kind: translate }
  - { id: 12, pos: [0.0, 0.0], kind: get-var-vec3, params: { var: delta } }
  - { id: 13, pos: [0.0, 0.0], kind: get-position }
  - { id: 14, pos: [0.0, 0.0], kind: set-var-vec3, params: { var: observed } }
edges:
  - { from_node: 1, from_port: 0, to_node: 8, to_port: 0 }
  - { from_node: 9, from_port: 0, to_node: 8, to_port: 1 }
  - { from_node: 8, from_port: 0, to_node: 10, to_port: 0 }
  - { from_node: 10, from_port: 0, to_node: 11, to_port: 0 }
  - { from_node: 12, from_port: 0, to_node: 11, to_port: 1 }
  - { from_node: 11, from_port: 0, to_node: 14, to_port: 0 }
  - { from_node: 13, from_port: 0, to_node: 14, to_port: 1 }
  - { from_node: 14, from_port: 0, to_node: 2, to_port: 0 }
"#,
        )
        .unwrap();
        graph
            .edges
            .retain(|e| !(e.from_node == 1 && e.to_node == 2));
        graph.nodes.extend(fragment.nodes);
        graph.edges.extend(fragment.edges);
        graph.vars.extend(fragment.vars);
        let plan = PortableActionPlan::compile(graph).unwrap();
        let mut rt = plan.new_runtime();
        let base = [3., 0., 4.];
        assert_eq!(
            plan.advance_world_at(
                &mut rt, 1, "2", "3", "4", "5", "0", "Abstract", 10, 50_000, base
            )
            .unwrap(),
            (PortableActionOutcome::Pending, None)
        );
        assert_eq!(
            rt.continuation.pose,
            Some(BgPoseChange {
                base,
                position: [10., 0., 20.]
            })
        );
        let saved = plan.capture_context(&rt).unwrap();
        let yaml = serde_yaml_ng::to_string(&saved).unwrap();
        let mut physical = BgRuntime::from_graph(plan.graph());
        plan.restore_context(&mut physical, &serde_yaml_ng::from_str(&yaml).unwrap())
            .unwrap();
        // Stale base cannot commit, and logical runtime rolls back its slice.
        assert!(plan
            .advance_world_at(
                &mut rt,
                1,
                "2",
                "3",
                "4",
                "5",
                "0",
                "Abstract",
                12,
                50_000,
                [4., 0., 4.]
            )
            .is_err());
        assert_eq!(plan.capture_context(&rt).unwrap(), saved);
        let mut host = LogicalHost {
            id: 91,
            action: "2",
            token: "4",
            goal: "4",
            work: "5",
            cursor: "0",
            lod: "Full",
            clock: Some((12, 50_000)),
            subplans: Some(&plan.subplans),
            position: Some(base),
            committed_pose: None,
            commands: 0,
            invalid: false,
        };
        let frame = BgFrame {
            dt: 9.,
            play_time: 999.,
            root_plan_uid: plan.plan.plan_uid,
            input: &NoInput,
            events: &[],
            trace: false,
            debug: None,
        };
        crate::runtime::tick(&mut host, 91, &plan.plan, &mut physical, &frame);
        assert_eq!(host.commands, 1);
        assert_eq!(
            host.committed_pose,
            Some(BgPoseChange {
                base,
                position: [11., 2., 23.]
            })
        );
        assert_eq!(physical.vars[2], BgValue::Vec3([11., 2., 23.]));
        assert!(physical.continuation.is_empty());
    }

    fn long_counter_graph() -> BehaviorGraph {
        let mut graph = counter_graph();
        let template = graph.nodes.iter().find(|n| n.id == 4).unwrap().clone();
        let exec_edge = graph
            .edges
            .iter()
            .find(|e| e.from_node == 4 && e.to_node == 2)
            .unwrap()
            .clone();
        let data_edge = graph
            .edges
            .iter()
            .find(|e| e.from_node == 6 && e.to_node == 4)
            .unwrap()
            .clone();
        graph
            .edges
            .retain(|e| !(e.from_node == 4 && e.to_node == 2));
        let mut previous = 4;
        for id in 20..60 {
            let mut node = template.clone();
            node.id = id;
            graph.nodes.push(node);
            graph.edges.push(crate::BgEdge {
                from_node: previous,
                to_node: id,
                ..exec_edge.clone()
            });
            graph.edges.push(crate::BgEdge {
                to_node: id,
                ..data_edge.clone()
            });
            previous = id;
        }
        graph.edges.push(crate::BgEdge {
            from_node: previous,
            ..exec_edge
        });
        graph
    }

    #[test]
    fn portable_execution_resumes_exactly_once_after_save_and_handoff() {
        let plan = PortableActionPlan::compile(long_counter_graph()).unwrap();
        let mut runtime = plan.new_runtime();
        assert_eq!(
            plan.advance(&mut runtime, 1, "2", "3", "4", "5", "0", "Abstract")
                .unwrap(),
            PortableActionOutcome::Pending
        );
        let before = plan.capture_context(&runtime).unwrap();
        assert!(before.continuation.is_active());
        assert_eq!(runtime.steps, crate::runtime::BG_PORTABLE_SLICE);
        let yaml = serde_yaml_ng::to_string(&before).unwrap();
        let restored: BgRuntimeSave = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(restored, before);
        let mut physical = BgRuntime::from_graph(plan.graph());
        plan.restore_context(&mut physical, &restored).unwrap();
        let mut host = LogicalHost {
            id: 91,
            action: "2",
            token: "4",
            goal: "4",
            work: "5",
            cursor: "0",
            lod: "Full",
            clock: None,
            subplans: None,
            position: None,
            committed_pose: None,
            commands: 0,
            invalid: false,
        };
        let frame = BgFrame {
            dt: 0.,
            play_time: 0.,
            root_plan_uid: plan.plan.plan_uid,
            input: &NoInput,
            events: &[],
            trace: false,
            debug: None,
        };
        crate::runtime::tick(&mut host, 91, &plan.plan, &mut physical, &frame);
        assert_eq!(host.commands, 1);
        assert!(!physical.has_continuation());
        assert_eq!(physical.vars, vec![BgValue::F32(41.), BgValue::F32(1.)]);
        let mut bad = before;
        bad.continuation.nodes.push(999);
        assert_eq!(
            plan.restore_context(&mut physical, &bad),
            Err(PortableActionError::InvalidContext)
        );
    }

    #[test]
    fn sequence_retains_second_branch_after_yield() {
        let mut graph = long_counter_graph();
        let mut sequence = graph.nodes.iter().find(|n| n.id == 1).unwrap().clone();
        sequence.id = 12;
        sequence.kind = "sequence".into();
        graph.nodes.push(sequence);
        let edge = graph
            .edges
            .iter_mut()
            .find(|e| e.from_node == 1 && e.to_node == 4)
            .unwrap();
        edge.to_node = 12;
        let edge = graph
            .edges
            .iter_mut()
            .find(|e| e.from_node == 59 && e.to_node == 2)
            .unwrap();
        edge.from_node = 12;
        edge.from_port = 1;
        graph.edges.push(crate::BgEdge {
            from_node: 12,
            from_port: 0,
            to_node: 4,
            to_port: 0,
        });
        let plan = PortableActionPlan::compile(graph).unwrap();
        let mut runtime = plan.new_runtime();
        assert_eq!(
            plan.advance(&mut runtime, 1, "2", "3", "4", "5", "0", "Abstract")
                .unwrap(),
            PortableActionOutcome::Pending
        );
        assert!(runtime.continuation.nodes.contains(&2));
        assert_eq!(
            plan.advance(&mut runtime, 1, "2", "3", "4", "5", "0", "Abstract")
                .unwrap(),
            PortableActionOutcome::Advanced
        );
        assert_eq!(runtime.vars, vec![BgValue::F32(41.), BgValue::F32(1.)]);
    }

    #[test]
    fn replacement_invocation_discards_unfinished_execution() {
        let plan = PortableActionPlan::compile(long_counter_graph()).unwrap();
        let mut runtime = plan.new_runtime();
        assert_eq!(
            plan.advance(&mut runtime, 1, "2", "3", "4", "5", "0", "Abstract")
                .unwrap(),
            PortableActionOutcome::Pending
        );
        let old_count = match runtime.vars[0] {
            BgValue::F32(value) => value,
            _ => panic!("counter"),
        };
        assert_eq!(
            plan.advance(&mut runtime, 1, "2", "4", "4", "6", "0", "Abstract")
                .unwrap(),
            PortableActionOutcome::Pending
        );
        assert_eq!(runtime.continuation.work, "6");
        assert_eq!(runtime.vars[0], BgValue::F32(old_count + 31.));
        assert_eq!(
            plan.advance(&mut runtime, 1, "2", "4", "4", "6", "0", "Abstract")
                .unwrap(),
            PortableActionOutcome::Advanced
        );
        assert_eq!(runtime.vars[0], BgValue::F32(old_count + 41.));
    }

    #[test]
    fn portable_graph_accepts_shared_asset_and_rejects_world_nodes() {
        let graph: BehaviorGraph = serde_yaml_ng::from_str(include_str!(
            "../../../assets/behaviors/simulation_action.geb"
        ))
        .unwrap();
        let plan = PortableActionPlan::compile(graph.clone()).unwrap();
        let mut runtime = plan.new_runtime();
        plan.advance(
            &mut runtime,
            u64::MAX,
            "8001",
            "18446744073709551615",
            "8501",
            "123",
            "4",
            "Abstract",
        )
        .unwrap();
        let mut bad = graph.clone();
        bad.nodes[0].kind = "move-character".into();
        assert!(matches!(
            PortableActionPlan::compile(bad),
            Err(PortableActionError::Unsupported)
        ));
        let mut disconnected = graph;
        disconnected.edges.clear();
        assert!(PortableActionPlan::compile(disconnected).is_err());
    }
}
