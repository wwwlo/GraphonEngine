use super::*;
use egui_snarl::NodeId;

#[derive(Default)]
pub(crate) struct RerouteWireTypes {
    // GraphViewer lives for one frame. Build only if the canvas draws a reroute.
    resolved: Option<HashMap<NodeId, SgType>>,
}

#[derive(Default)]
struct Junction {
    neighbors: Vec<NodeId>,
    input_count: usize,
    source: Option<SgType>,
    sink: SinkHint,
}

#[derive(Default, Clone, Copy)]
enum SinkHint {
    #[default]
    None,
    Typed(SgType),
    Conflict,
}

impl SinkHint {
    fn merge(&mut self, other: Self) {
        *self = match (*self, other) {
            (Self::None, x) | (x, Self::None) => x,
            (Self::Typed(a), Self::Typed(b)) if a == b => Self::Typed(a),
            _ => Self::Conflict,
        };
    }

    fn ty(self) -> Option<SgType> {
        if let Self::Typed(ty) = self {
            Some(ty)
        } else {
            None
        }
    }
}

impl RerouteWireTypes {
    pub(super) fn get(&mut self, graph: &Snarl<SgNode>, node: NodeId) -> Option<SgType> {
        self.resolved
            .get_or_insert_with(|| resolve(graph))
            .get(&node)
            .copied()
    }
}

// One edge pass + one traversal of each reroute component. Never infer one
// pin at a time: Snarl::in_pin/out_pin scan the edge list for each query.
fn resolve(graph: &Snarl<SgNode>) -> HashMap<NodeId, SgType> {
    let mut junctions = HashMap::<NodeId, Junction>::new();
    for (out, input) in graph.wires() {
        let (Some(producer), Some(consumer)) =
            (graph.get_node(out.node), graph.get_node(input.node))
        else {
            continue;
        };
        match (
            matches!(producer.kind, SgNodeKind::Reroute),
            matches!(consumer.kind, SgNodeKind::Reroute),
        ) {
            (true, true) => {
                junctions
                    .entry(out.node)
                    .or_default()
                    .neighbors
                    .push(input.node);
                let next = junctions.entry(input.node).or_default();
                next.neighbors.push(out.node);
                next.input_count += 1;
            }
            (false, true) => {
                let next = junctions.entry(input.node).or_default();
                next.input_count += 1;
                next.source = Some(out_type(producer, out.output as u32));
            }
            (true, false)
                if !is_polymorphic(&consumer.kind)
                    && !matches!(consumer.kind, SgNodeKind::Swizzle { .. }) =>
            {
                if let Some(port) = consumer.kind.inputs().get(input.input) {
                    junctions
                        .entry(out.node)
                        .or_default()
                        .sink
                        .merge(SinkHint::Typed(port.ty));
                }
            }
            _ => {}
        }
    }

    let mut resolved = HashMap::new();
    let mut visited = std::collections::HashSet::new();
    let mut stack = Vec::new();
    let mut members = Vec::new();
    for &first in junctions.keys() {
        if !visited.insert(first) {
            continue;
        }
        members.clear();
        stack.push(first);
        let mut source = None;
        let mut sink = SinkHint::None;
        let mut rooted = false;
        let mut valid = true;
        while let Some(node) = stack.pop() {
            let j = &junctions[&node];
            members.push(node);
            valid &= j.input_count <= 1;
            rooted |= j.input_count == 0 || j.source.is_some();
            source = source.or(j.source);
            sink.merge(j.sink);
            stack.extend(j.neighbors.iter().copied().filter(|n| visited.insert(*n)));
        }
        // A loop without a producer must not invent a type from its consumers.
        // On a rooted tree a real producing port wins over any allowed coercion.
        if rooted && valid {
            if let Some(ty) = source.or_else(|| sink.ty()) {
                resolved.extend(members.iter().map(|&id| (id, ty)));
            }
        }
    }
    resolved
}
