//! Repeat-зоны: редакторская пара Input/Output ↔ внутренний `RepeatCore`.
//!
//! Понижение выполняется после разворачивания подграфов и до обоих кодогенов.
//! Поэтому область видимости, вложенные циклы, типы и WGSL остаются общими с
//! RepeatCore, а на холсте состояние передаётся явной цепочкой Input → тело → Output.

use std::collections::BTreeMap;

use crate::shader_graph::{SgEdge, SgError, SgFold, SgNode, SgNodeKind, ShaderGraph};

#[derive(Clone, Copy)]
struct Zone {
    input: u64,
    output: u64,
    accs: u32,
    breakable: bool,
}

#[derive(Clone, Copy)]
struct Half {
    id: u64,
    accs: u32,
    breakable: bool,
    input: bool,
}

fn bad_repeat(node: u64, reason: impl Into<String>) -> SgError {
    SgError::BadRepeat {
        node,
        reason: reason.into(),
    }
}

fn zones(graph: &ShaderGraph) -> Result<BTreeMap<u64, Zone>, SgError> {
    let mut halves: BTreeMap<u64, (Option<Half>, Option<Half>)> = BTreeMap::new();
    for node in &graph.nodes {
        let Some((zone, accs, breakable)) = node.kind.repeat_shape() else {
            continue;
        };
        let input = matches!(node.kind, SgNodeKind::RepeatInput { .. });
        let half = Half {
            id: node.id,
            accs,
            breakable,
            input,
        };
        let pair = halves.entry(zone).or_default();
        let slot = if input { &mut pair.0 } else { &mut pair.1 };
        if slot.replace(half).is_some() {
            return Err(bad_repeat(
                node.id,
                if input {
                    "несколько Repeat Input с одним zone"
                } else {
                    "несколько Repeat Output с одним zone"
                },
            ));
        }
    }

    let mut out = BTreeMap::new();
    for (zone, (input, output)) in halves {
        let (Some(input), Some(output)) = (input, output) else {
            let orphan = input.or(output).expect("запись зоны непуста");
            return Err(bad_repeat(
                orphan.id,
                if orphan.input {
                    "нет парной Repeat Output"
                } else {
                    "нет парной Repeat Input"
                },
            ));
        };
        if input.accs != output.accs || input.breakable != output.breakable {
            return Err(bad_repeat(
                output.id,
                "у Repeat Input и Repeat Output различаются число состояний или Continue",
            ));
        }
        out.insert(
            zone,
            Zone {
                input: input.id,
                output: output.id,
                accs: input.accs,
                breakable: input.breakable,
            },
        );
    }
    Ok(out)
}

/// Каноническая ручная свёртка `Next = State op Body` возвращается во
/// внутренний fold. Это сохраняет прежний WGSL после миграции старых Loop и
/// не оставляет лишнюю вычислительную ноду в кодогене.
fn recognized_folds(
    graph: &ShaderGraph,
    zones: &BTreeMap<u64, Zone>,
) -> BTreeMap<u64, (SgFold, BTreeMap<u32, u64>)> {
    let mut recognized = BTreeMap::new();
    for zone in zones.values() {
        let mut fold = None;
        let mut fold_nodes = BTreeMap::new();
        let mut valid = true;
        for channel in 0..zone.accs {
            let Some(next_edge) = graph
                .edges
                .iter()
                .find(|edge| edge.to_node == zone.output && edge.to_port == channel)
            else {
                valid = false;
                break;
            };
            let Some(candidate) = graph
                .nodes
                .iter()
                .find(|node| node.id == next_edge.from_node)
            else {
                valid = false;
                break;
            };
            let candidate_fold = match candidate.kind {
                SgNodeKind::Add => SgFold::Add,
                SgNodeKind::Min => SgFold::Min,
                SgNodeKind::Max => SgFold::Max,
                _ => {
                    valid = false;
                    break;
                }
            };
            if fold.is_some_and(|current| current != candidate_fold)
                || graph
                    .edges
                    .iter()
                    .filter(|edge| edge.from_node == candidate.id)
                    .count()
                    != 1
            {
                valid = false;
                break;
            }
            let state_edge = graph
                .edges
                .iter()
                .find(|edge| edge.to_node == candidate.id && edge.to_port == 0);
            if !state_edge
                .is_some_and(|edge| edge.from_node == zone.input && edge.from_port == 1 + channel)
                || graph
                    .edges
                    .iter()
                    .filter(|edge| edge.to_node == candidate.id)
                    .count()
                    > 2
            {
                valid = false;
                break;
            }
            fold = Some(candidate_fold);
            fold_nodes.insert(channel, candidate.id);
        }
        if valid && fold_nodes.len() == zone.accs as usize {
            recognized.insert(zone.input, (fold.expect("каналы есть"), fold_nodes));
        }
    }
    recognized
}

/// Плоская нормализованная копия графа: subgraphs развёрнуты, Repeat-пары
/// заменены на RepeatCore. Идемпотентно для графа без Repeat.
pub fn prepare_graph(graph: &ShaderGraph) -> Result<ShaderGraph, SgError> {
    lower_repeats(&crate::shader_graph::flatten(graph))
}

/// Заменить каждую корректную пару Repeat Input/Output одним `RepeatCore`.
/// Порты Repeat компактные; межканальные порты RepeatCore перемежаются init/body:
///
/// - Input: `count=0`, `init_k=1+k`; выходы `index=0`, `state_k=1+k`;
/// - Output: входы `next_k=k`, `continue=accs`; выходы `result_k=k`.
pub fn lower_repeats(graph: &ShaderGraph) -> Result<ShaderGraph, SgError> {
    let zones = zones(graph)?;
    if zones.is_empty() {
        return Ok(graph.clone());
    }
    let recognized = recognized_folds(graph, &zones);
    let fold_by_node: BTreeMap<u64, (u64, u32)> = recognized
        .iter()
        .flat_map(|(loop_id, (_, channels))| {
            channels
                .iter()
                .map(move |(channel, node)| (*node, (*loop_id, *channel)))
                .collect::<Vec<_>>()
        })
        .collect();
    let by_node: BTreeMap<u64, (bool, Zone)> = zones
        .values()
        .flat_map(|zone| [(zone.input, (true, *zone)), (zone.output, (false, *zone))])
        .collect();
    let node = |id: u64| {
        graph
            .nodes
            .iter()
            .find(|n| n.id == id)
            .expect("id Repeat-зоны найден при разборе")
    };

    let map_source = |edge: &SgEdge| -> Result<SgEdge, SgError> {
        let mut mapped = *edge;
        let Some(&(input, zone)) = by_node.get(&edge.from_node) else {
            return Ok(mapped);
        };
        mapped.from_node = zone.input;
        mapped.from_port = if input {
            if edge.from_port == 0 {
                SgNodeKind::loop_index_port(zone.accs)
            } else if edge.from_port <= zone.accs {
                SgNodeKind::loop_prev_port(zone.accs, edge.from_port - 1)
            } else {
                return Err(bad_repeat(edge.from_node, "выход за пределами State"));
            }
        } else if edge.from_port < zone.accs {
            edge.from_port
        } else {
            return Err(bad_repeat(edge.from_node, "выход за пределами Result"));
        };
        Ok(mapped)
    };
    let map_target = |edge: &SgEdge| -> Result<SgEdge, SgError> {
        let mut mapped = *edge;
        if let Some((loop_id, channel)) = fold_by_node.get(&edge.to_node) {
            mapped.to_node = *loop_id;
            mapped.to_port = SgNodeKind::loop_body_port(*channel);
            return Ok(mapped);
        }
        let Some(&(input, zone)) = by_node.get(&edge.to_node) else {
            return Ok(mapped);
        };
        mapped.to_node = zone.input;
        mapped.to_port = if input {
            if edge.to_port == 0 {
                0
            } else if edge.to_port <= zone.accs {
                1 + 2 * (edge.to_port - 1)
            } else {
                return Err(bad_repeat(edge.to_node, "вход за пределами Initial"));
            }
        } else if edge.to_port < zone.accs {
            SgNodeKind::loop_body_port(edge.to_port)
        } else if zone.breakable && edge.to_port == zone.accs {
            1 + 2 * zone.accs
        } else {
            return Err(bad_repeat(edge.to_node, "вход за пределами Next/Continue"));
        };
        Ok(mapped)
    };

    let mut out = graph.clone();
    out.edges = graph
        .edges
        .iter()
        .filter(|edge| {
            !fold_by_node.contains_key(&edge.from_node)
                && fold_by_node
                    .get(&edge.to_node)
                    .is_none_or(|_| edge.to_port == 1)
        })
        .map(|edge| map_target(&map_source(edge)?))
        .collect::<Result<Vec<_>, _>>()?;
    out.nodes
        .retain(|node| node.kind.repeat_zone().is_none() && !fold_by_node.contains_key(&node.id));
    for zone in zones.values() {
        let input = node(zone.input);
        let output = node(zone.output);
        let mut lowered = SgNode::new(
            zone.input,
            [
                (input.pos[0] + output.pos[0]) * 0.5,
                (input.pos[1] + output.pos[1]) * 0.5,
            ],
            SgNodeKind::RepeatCore {
                fold: recognized
                    .get(&zone.input)
                    .map_or(SgFold::Set, |(fold, _)| *fold),
                accs: zone.accs,
                breakable: zone.breakable,
            },
        );
        lowered.defaults = input.defaults.clone();
        lowered.defaults.extend(output.defaults.clone());
        if let Some((_, channels)) = recognized.get(&zone.input) {
            for (channel, fold_id) in channels {
                let fold_node = node(*fold_id);
                let body_name = if *channel == 0 {
                    "body".to_string()
                } else {
                    format!("body_{channel}")
                };
                if let Some(default) = fold_node.defaults.get("b") {
                    lowered.defaults.insert(body_name, default.clone());
                }
            }
        }
        lowered.collapsed = input.collapsed;
        lowered.preview_hidden = input.preview_hidden;
        out.nodes.push(lowered);
    }
    out.canonicalize();
    Ok(out)
}

#[derive(Clone, Copy)]
struct CoreExpansion {
    output: u64,
    fold: SgFold,
    accs: u32,
}

/// Развернуть внутренние RepeatCore в пользовательские Repeat-пары. Для
/// Set тело подключается к Next напрямую; Add/Min/Max выражаются обычной
/// бинарной нодой `State op Body` перед Repeat Output.
pub fn expand_repeat_cores(graph: &ShaderGraph) -> ShaderGraph {
    let mut out = graph.clone();
    let extra: u64 = graph
        .nodes
        .iter()
        .chain(graph.subgraphs.iter().flat_map(|group| &group.nodes))
        .filter_map(|node| match node.kind {
            SgNodeKind::RepeatCore { fold, accs, .. } => Some(
                1 + if fold == SgFold::Set {
                    0
                } else {
                    accs.clamp(1, crate::shader_graph::MAX_LOOP_ACCS) as u64
                },
            ),
            _ => None,
        })
        .sum();
    if extra == 0 {
        out.canonicalize();
        return out;
    }
    let max = crate::shader_graph::max_node_id(graph);
    // Expand only if every required ID (and the next cursor) fits. Keep
    // invalid/exhausted source graphs intact so migration can reject them.
    if max
        .checked_add(extra)
        .and_then(|n| n.checked_add(1))
        .is_none()
    {
        log::warn!("Repeat expansion skipped: node ID space exhausted");
        return out;
    }
    let mut next = max + 1;
    expand_core_lists(&mut out.nodes, &mut out.edges, &mut next);
    for rec in &mut out.subgraphs {
        expand_core_lists(&mut rec.nodes, &mut rec.edges, &mut next);
    }
    out.canonicalize();
    out
}

fn expand_core_lists(nodes: &mut Vec<SgNode>, edges: &mut Vec<SgEdge>, next: &mut u64) {
    let cores: Vec<SgNode> = nodes
        .iter()
        .filter(|node| matches!(node.kind, SgNodeKind::RepeatCore { .. }))
        .cloned()
        .collect();
    if cores.is_empty() {
        return;
    }
    let mut expansions = BTreeMap::new();
    for core in &cores {
        let SgNodeKind::RepeatCore {
            fold,
            accs,
            breakable: _,
        } = core.kind
        else {
            unreachable!()
        };
        let accs = accs.clamp(1, crate::shader_graph::MAX_LOOP_ACCS);
        let output = *next;
        *next += 1;
        expansions.insert(core.id, CoreExpansion { output, fold, accs });
        if fold != SgFold::Set {
            *next += accs.clamp(1, crate::shader_graph::MAX_LOOP_ACCS) as u64;
        }
    }

    for edge in edges.iter_mut() {
        if let Some(expansion) = expansions.get(&edge.from_node).copied() {
            if edge.from_port < expansion.accs {
                edge.from_node = expansion.output;
            } else {
                edge.from_port -= expansion.accs;
            }
        }
        if let Some(expansion) = expansions.get(&edge.to_node).copied() {
            if edge.to_port == 0 {
                continue;
            }
            let n = expansion.accs;
            if edge.to_port <= 2 * n {
                if edge.to_port % 2 == 1 {
                    edge.to_port = (edge.to_port + 1) / 2;
                } else {
                    let channel = edge.to_port / 2 - 1;
                    if expansion.fold == SgFold::Set {
                        edge.to_node = expansion.output;
                        edge.to_port = channel;
                    } else {
                        let fold_index = expansion.output + 1 + channel as u64;
                        edge.to_node = fold_index;
                        edge.to_port = 1;
                    }
                }
            } else {
                edge.to_node = expansion.output;
                edge.to_port = n;
            }
        }
    }

    let old_nodes = std::mem::take(nodes);
    let old_edges = std::mem::take(edges);
    let mut additions = Vec::new();
    for core in &old_nodes {
        if !matches!(core.kind, SgNodeKind::RepeatCore { .. }) {
            nodes.push(core.clone());
            continue;
        }
        let SgNodeKind::RepeatCore {
            fold,
            accs,
            breakable,
        } = core.kind
        else {
            unreachable!()
        };
        let accs = accs.clamp(1, crate::shader_graph::MAX_LOOP_ACCS);
        let expansion = expansions[&core.id];
        let mut input = SgNode::new(
            core.id,
            core.pos,
            SgNodeKind::RepeatInput {
                zone: core.id,
                accs,
                breakable,
            },
        );
        input.defaults = core
            .defaults
            .iter()
            .filter(|(name, _)| name.as_str() == "count" || name.starts_with("init"))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        input.collapsed = core.collapsed;
        input.preview_hidden = core.preview_hidden;
        nodes.push(input);
        let mut output = SgNode::new(
            expansion.output,
            [core.pos[0] + 320.0, core.pos[1]],
            SgNodeKind::RepeatOutput {
                zone: core.id,
                accs,
                breakable,
            },
        );
        output.defaults = core
            .defaults
            .iter()
            .filter(|(name, _)| {
                name.as_str() == "cont" || fold == SgFold::Set && name.starts_with("body")
            })
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        nodes.push(output);
        if fold == SgFold::Set {
            continue;
        }
        let kind = match fold {
            SgFold::Add => SgNodeKind::Add,
            SgFold::Min => SgNodeKind::Min,
            SgFold::Max => SgNodeKind::Max,
            SgFold::Set => unreachable!(),
        };
        let second_input = kind.inputs()[1].name.clone();
        for channel in 0..accs {
            let fold_id = expansion.output + 1 + channel as u64;
            let mut fold_node = SgNode::new(
                fold_id,
                [core.pos[0] + 160.0, core.pos[1] + channel as f32 * 80.0],
                kind.clone(),
            );
            let body_name = if channel == 0 {
                "body".to_string()
            } else {
                format!("body_{channel}")
            };
            if let Some(default) = core.defaults.get(&body_name) {
                fold_node
                    .defaults
                    .insert(second_input.clone(), default.clone());
            }
            additions.push(SgEdge {
                from_node: core.id,
                from_port: 1 + channel,
                to_node: fold_id,
                to_port: 0,
            });
            additions.push(SgEdge {
                from_node: fold_id,
                from_port: 0,
                to_node: expansion.output,
                to_port: channel,
            });
            nodes.push(fold_node);
        }
    }
    *edges = old_edges;
    edges.extend(additions);
}
