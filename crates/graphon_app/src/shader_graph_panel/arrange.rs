//! Авто-раскладка «Упорядочить»: адаптер Shader Graph к общему ядру
//! [`graphon_behavior::arrange`]. Snarl NodeId могут быть разреженными после
//! удалений, поэтому все рёбра и write-back идут через явную compact-мапу.
use super::*;
use egui_snarl::NodeId;
use graphon_behavior::arrange::{ArrangeEdge, ArrangeNode};

/// Тот же фиксированный seed, что у behavior-панели: повторный запуск и
/// порядок HashSet проводов не меняют результат.
const ARRANGE_SEED: u64 = 0x5157_4141_5245_4e47;

/// Раскладка текущего вида (основной граф, подграф или тело функции).
/// `subset: None` — все ноды; `Some` — только существующие выделенные.
pub(crate) fn arrange_panel(
    panel: &mut PanelState,
    ui: &egui::Ui,
    subset: Option<&[NodeId]>,
) -> bool {
    let expanded: Option<Vec<NodeId>> = subset.map(|selected| {
        let ids: Vec<u64> = selected
            .iter()
            .filter_map(|id| panel.snarl.get_node(*id).map(|node| node.id))
            .collect();
        let mut by_id = HashMap::new();
        for (nid, _, node) in panel.snarl.nodes_pos_ids() {
            // Сохраняем первое совпадение, как у прежнего find().
            by_id.entry(node.id).or_insert(nid);
        }
        with_repeat_partners(&panel.snarl, &ids)
            .into_iter()
            .filter_map(|id| by_id.get(&id).copied())
            .collect()
    });
    if expanded.as_ref().is_some_and(|ids| ids.len() < 2) {
        return false;
    }
    let subset = expanded.as_deref().or(subset);
    let sizes = arrange_node_sizes(panel, ui);
    let edges = arrange_edges(panel, ui);
    apply_arrange(panel, &sizes, &edges, subset)
}

/// Тестируемое ядро команды: размеры/рёбра даны в компактном порядке
/// `nodes_pos_ids`, а subset содержит настоящие NodeId, не индексы slab.
pub(crate) fn apply_arrange(
    panel: &mut PanelState,
    sizes: &[ArrangeNode],
    edges: &[ArrangeEdge],
    subset: Option<&[NodeId]>,
) -> bool {
    let all_ids: Vec<NodeId> = panel.snarl.nodes_pos_ids().map(|(id, _, _)| id).collect();
    if all_ids.is_empty() || sizes.len() != all_ids.len() {
        return false;
    }
    let work_ids: Vec<NodeId> = match subset {
        None => all_ids.clone(),
        Some(selected) => {
            if selected.len() < 2 {
                return false;
            }
            let selected: std::collections::HashSet<NodeId> = selected.iter().copied().collect();
            all_ids
                .iter()
                .copied()
                .filter(|id| selected.contains(id))
                .collect()
        }
    };
    if work_ids.is_empty() || subset.is_some() && work_ids.len() < 2 {
        return false;
    }
    let work_index: HashMap<NodeId, u32> = work_ids
        .iter()
        .enumerate()
        .map(|(i, &id)| (id, i as u32))
        .collect();
    let all_index: HashMap<NodeId, usize> =
        all_ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
    let work_sizes: Vec<ArrangeNode> = work_ids
        .iter()
        .filter_map(|id| sizes.get(*all_index.get(id)?).copied())
        .collect();
    if work_sizes.len() != work_ids.len() {
        return false;
    }
    let work_edges: Vec<ArrangeEdge> = edges
        .iter()
        .filter_map(|edge| {
            let from_id = *all_ids.get(edge.from as usize)?;
            let to_id = *all_ids.get(edge.to as usize)?;
            Some(ArrangeEdge {
                from: *work_index.get(&from_id)?,
                to: *work_index.get(&to_id)?,
                shift: edge.shift,
            })
        })
        .collect();
    let mean_of = |points: &[[f32; 2]]| {
        let mut center = [0.0; 2];
        for point in points {
            center[0] += point[0];
            center[1] += point[1];
        }
        [
            center[0] / points.len().max(1) as f32,
            center[1] / points.len().max(1) as f32,
        ]
    };
    let before: Vec<[f32; 2]> = work_ids
        .iter()
        .filter_map(|&id| panel.snarl.get_node_info(id))
        .map(|node| [node.pos.x, node.pos.y])
        .collect();
    if before.len() != work_ids.len() {
        return false;
    }
    let old_center = mean_of(&before);
    let arranged = graphon_behavior::arrange::arrange(&work_sizes, &work_edges, ARRANGE_SEED);
    let new_center = mean_of(&arranged);
    let shift = [old_center[0] - new_center[0], old_center[1] - new_center[1]];
    let mut changed = false;
    for (compact, &id) in work_ids.iter().enumerate() {
        let Some(&position) = arranged.get(compact) else {
            continue;
        };
        let position = egui::pos2(position[0] + shift[0], position[1] + shift[1]);
        if let Some(node) = panel.snarl.get_node_info_mut(id) {
            if node.pos != position {
                node.pos = position;
                changed = true;
            }
        }
    }
    changed
}

/// Рёбра с пин-в-пин сдвигами. Порядок проводов фиксируем: Snarl хранит их
/// в HashSet, а ядро сохраняет shift первого из параллельных рёбер.
fn arrange_edges(panel: &PanelState, ui: &egui::Ui) -> Vec<ArrangeEdge> {
    let ids: Vec<NodeId> = panel.snarl.nodes_pos_ids().map(|(id, _, _)| id).collect();
    let compact: HashMap<NodeId, u32> = ids
        .iter()
        .enumerate()
        .map(|(i, &id)| (id, i as u32))
        .collect();
    let snarl_id = ui.make_persistent_id("shader_graph");
    let spacing_y = ui.spacing().item_spacing.y;
    let node_rows: Vec<_> = ids
        .iter()
        .map(|id| {
            let key = snarl_id.with(("snarl-node", id));
            egui_snarl::ui::stored_node_rows(ui.ctx(), key)
        })
        .collect();
    let pin_y = |id: NodeId, pin: usize| -> Option<f32> {
        let (header, in_rows, out_rows) = node_rows.get(*compact.get(&id)? as usize)?.as_ref()?;
        let row_outer = |row: usize| {
            in_rows
                .get(row)
                .copied()
                .unwrap_or(0.0)
                .max(out_rows.get(row).copied().unwrap_or(0.0))
        };
        let mut y = *header + spacing_y;
        for row in 0..pin {
            y += row_outer(row);
        }
        Some(y + row_outer(pin) / 2.0)
    };
    let mut wires: Vec<_> = panel.snarl.wires().collect();
    wires.sort_by_key(|(from, to)| (from.node.0, from.output, to.node.0, to.input));
    let mut edges: Vec<ArrangeEdge> = wires
        .into_iter()
        .filter_map(|(from, to)| {
            let shift = match (pin_y(from.node, from.output), pin_y(to.node, to.input)) {
                (Some(from_y), Some(to_y)) => from_y - to_y,
                _ => 0.0,
            };
            Some(ArrangeEdge {
                from: *compact.get(&from.node)?,
                to: *compact.get(&to.node)?,
                shift,
            })
        })
        .collect();

    // У Repeat-пары может не быть явного провода между половинами (пустая
    // зона). Служебное ребро фиксирует направление Input → Output и общий Y;
    // тело всё равно ранжируется обычными проводами между этими границами.
    // Реальные рёбра добавлены раньше: при совпадении пары их pin-shift важнее.
    let outputs: HashMap<u64, NodeId> = panel
        .snarl
        .nodes_pos_ids()
        .filter_map(|(id, _, node)| match node.kind {
            SgNodeKind::RepeatOutput { zone, .. } => Some((zone, id)),
            _ => None,
        })
        .collect();
    let mut inputs: Vec<(u64, NodeId)> = panel
        .snarl
        .nodes_pos_ids()
        .filter_map(|(id, _, node)| match node.kind {
            SgNodeKind::RepeatInput { zone, .. } => Some((zone, id)),
            _ => None,
        })
        .collect();
    inputs.sort_by_key(|&(zone, id)| (zone, id.0));
    for (zone, input) in inputs {
        let Some(&output) = outputs.get(&zone) else {
            continue;
        };
        edges.push(ArrangeEdge {
            from: compact[&input],
            to: compact[&output],
            shift: 0.0,
        });
    }
    edges
}

/// Измеренный размер предыдущего кадра важнее оценки: учитывает длинные
/// заголовки, превью, сворачивание и многострочные тела нод.
fn arrange_node_sizes(panel: &PanelState, ui: &egui::Ui) -> Vec<ArrangeNode> {
    let snarl_id = ui.make_persistent_id("shader_graph");
    panel
        .snarl
        .nodes_pos_ids()
        .map(|(id, _, node)| {
            let key = snarl_id.with(("snarl-node", id));
            egui_snarl::ui::stored_node_size(ui.ctx(), key)
                .map(|size| ArrangeNode {
                    width: size.x,
                    height: size.y,
                })
                .unwrap_or_else(|| estimate_node_size(node))
        })
        .collect()
}

/// Консервативная оценка до первого кадра snarl. Пины у collapsed-нод
/// остаются видимыми, поэтому их строки учитываются всегда.
fn estimate_node_size(node: &SgNode) -> ArrangeNode {
    if matches!(node.kind, SgNodeKind::Reroute) {
        return ArrangeNode {
            width: 20.0,
            height: 10.0,
        };
    }
    let rows = node
        .kind
        .inputs()
        .len()
        .max(node.kind.output_count())
        .max(1);
    let body = if node.collapsed {
        0.0
    } else if matches!(node.kind, SgNodeKind::StickyNote { .. }) {
        150.0
    } else {
        28.0
    };
    ArrangeNode {
        width: if matches!(node.kind, SgNodeKind::StickyNote { .. }) {
            256.0
        } else {
            crate::theme::SNARL_NODE_MIN_WIDTH + 16.0
        },
        height: 30.0 + rows as f32 * 18.0 + body,
    }
}
