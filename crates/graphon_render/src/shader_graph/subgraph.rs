//! SG10c: подграфы — свёрнутые группы нод внутри того же .gsg.
//!
//! Граница = перерезанные при сворачивании рёбра: снаружи→внутрь — входные
//! пины ноды [`SgNodeKind::Subgraph`] (по уникальному источнику), изнутри
//! наружу — выходные (по уникальному внутреннему источнику). Внутри записи
//! границу держат псевдо-ноды SubIn/SubOut.
//!
//! Кодоген подграфов не знает: [`flatten`] разворачивает записи обратно в
//! плоский граф на входе кодогена. Инвариант (тест): collapse → flatten
//! даёт байт-в-байт тот же WGSL, что исходный граф. Дефолты границы не
//! переносятся: неподключённый вход/выход оставляет внутренним нодам их
//! собственные дефолты (они никуда не переезжали).

use crate::shader_graph::{SgEdge, SgFnPin, SgNode, SgNodeKind, SgSubgraph, ShaderGraph};

/// Свернуть выделенные ноды в подграф. Возвращает id созданной записи
/// (= id ноды Subgraph в основном списке).
pub fn collapse(graph: &mut ShaderGraph, sel: &[u64], name: &str) -> Result<u64, String> {
    let mut ids: Vec<u64> = sel.to_vec();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Err("выделение пусто".into());
    }
    for id in &ids {
        let kind = graph
            .nodes
            .iter()
            .find(|n| n.id == *id)
            .map(|n| &n.kind)
            .ok_or_else(|| format!("нода {id} не в графе"))?;
        if is_output_kind(kind) {
            return Err("выходная нода не сворачивается — она корень графа".into());
        }
        if matches!(kind, SgNodeKind::Subgraph { .. }) {
            return Err("вложенные подграфы не поддержаны — раскрой существующий".into());
        }
        if matches!(
            kind,
            SgNodeKind::VertexOutput | SgNodeKind::FreeVertexOutput
        ) {
            return Err("вершинная стадия не сворачивается".into());
        }
    }
    let inside = |id: u64| ids.binary_search(&id).is_ok();
    // Repeat Input/Output не разделяются границей подграфа: после flatten
    // половина осталась бы без партнёра в другой области модели.
    let zones: std::collections::BTreeSet<u64> = graph
        .nodes
        .iter()
        .filter_map(|node| node.kind.repeat_zone())
        .collect();
    for zone in zones {
        let members: Vec<u64> = graph
            .nodes
            .iter()
            .filter(|node| node.kind.repeat_zone() == Some(zone))
            .map(|node| node.id)
            .collect();
        let selected = members.iter().filter(|id| inside(**id)).count();
        if selected > 0 && selected < members.len() {
            return Err("Repeat-зону нельзя разделить: выдели Input и Output вместе".into());
        }
    }

    // Граница: входные пины — по уникальному источнику (один снаружи-выход
    // кормит несколько внутри-входов через ОДИН пин), выходные — по
    // уникальному внутреннему источнику.
    let mut sub_in: Vec<(u64, u32)> = Vec::new(); // (from_node, from_port)
    let mut sub_out: Vec<(u64, u32)> = Vec::new();
    for e in &graph.edges {
        if inside(e.to_node) && !inside(e.from_node) {
            if !sub_in.contains(&(e.from_node, e.from_port)) {
                sub_in.push((e.from_node, e.from_port));
            }
        }
        if inside(e.from_node) && !inside(e.to_node) {
            if !sub_out.contains(&(e.from_node, e.from_port)) {
                sub_out.push((e.from_node, e.from_port));
            }
        }
    }
    let pin = |src: &(u64, u32), name_hint: &str| SgFnPin {
        name: name_hint.to_string(),
        ty: output_ty_of(graph, src.0, src.1),
        default: String::new(),
    };
    let in_pins: Vec<SgFnPin> = sub_in
        .iter()
        .enumerate()
        .map(|(i, src)| pin(src, &format!("in{}", i + 1)))
        .collect();
    let out_pins: Vec<SgFnPin> = sub_out
        .iter()
        .enumerate()
        .map(|(i, src)| pin(src, &format!("out{}", i + 1)))
        .collect();

    // Новые id — глобально уникальные (основной список + все записи).
    let next = max_node_id(graph) + 1;
    let sub_id = next;
    // Псевдо-ноды границы и запись.
    let mut rec_nodes: Vec<SgNode> = ids
        .iter()
        .filter_map(|id| graph.nodes.iter().find(|n| n.id == *id).cloned())
        .collect();
    let in_node_pos = rec_nodes.first().map(|n| n.pos).unwrap_or([0.0; 2]);
    let out_node_pos = rec_nodes.last().map(|n| n.pos).unwrap_or([0.0; 2]);
    let in_id = next + 1;
    let out_id = next + 2;
    rec_nodes.push(SgNode::new(
        in_id,
        [in_node_pos[0] - 160.0, in_node_pos[1]],
        SgNodeKind::SubIn {
            pins: in_pins.clone(),
        },
    ));
    rec_nodes.push(SgNode::new(
        out_id,
        [out_node_pos[0] + 160.0, out_node_pos[1]],
        SgNodeKind::SubOut {
            pins: out_pins.clone(),
        },
    ));
    let mut rec_edges: Vec<SgEdge> = graph
        .edges
        .iter()
        .filter(|e| inside(e.from_node) && inside(e.to_node))
        .copied()
        .collect();
    // Перерезанные рёбра → через псевдо-ноды.
    for e in &graph.edges {
        let (from_out, to_in) = (inside(e.from_node), inside(e.to_node));
        if !from_out && to_in {
            let i = sub_in
                .iter()
                .position(|s| *s == (e.from_node, e.from_port))
                .expect("источник пина зафиксирован выше");
            rec_edges.push(SgEdge {
                from_node: in_id,
                from_port: i as u32,
                to_node: e.to_node,
                to_port: e.to_port,
            });
        }
        if from_out && !to_in {
            let j = sub_out
                .iter()
                .position(|s| *s == (e.from_node, e.from_port))
                .expect("источник пина зафиксирован выше");
            rec_edges.push(SgEdge {
                from_node: e.from_node,
                from_port: e.from_port,
                to_node: out_id,
                to_port: j as u32,
            });
        }
    }
    graph.subgraphs.push(SgSubgraph {
        id: sub_id,
        name: name.to_string(),
        nodes: rec_nodes,
        edges: rec_edges,
    });
    // Основной список: выделенные — убрать, нода-подграф — в центр тяжести.
    let cx = ids
        .iter()
        .filter_map(|id| graph.nodes.iter().find(|n| n.id == *id))
        .map(|n| n.pos[0])
        .sum::<f32>()
        / ids.len() as f32;
    let cy = ids
        .iter()
        .filter_map(|id| graph.nodes.iter().find(|n| n.id == *id))
        .map(|n| n.pos[1])
        .sum::<f32>()
        / ids.len() as f32;
    // Внешние рёбра границы до чистки.
    let cross_in: Vec<SgEdge> = graph
        .edges
        .iter()
        .filter(|e| !inside(e.from_node) && inside(e.to_node))
        .copied()
        .collect();
    let cross_out: Vec<SgEdge> = graph
        .edges
        .iter()
        .filter(|e| inside(e.from_node) && !inside(e.to_node))
        .copied()
        .collect();
    graph.nodes.retain(|n| !inside(n.id));
    graph
        .edges
        .retain(|e| !(inside(e.from_node) || inside(e.to_node)));
    // Входные пины: одно ребро на пин (источник один, внутри кормит всех).
    for (i, src) in sub_in.iter().enumerate() {
        if cross_in.iter().any(|e| (e.from_node, e.from_port) == *src) {
            graph.edges.push(SgEdge {
                from_node: src.0,
                from_port: src.1,
                to_node: sub_id,
                to_port: i as u32,
            });
        }
    }
    // Выходные пины: все внешние потребители перенаправляются на ноду.
    for e in &cross_out {
        let j = sub_out
            .iter()
            .position(|s| (s.0, s.1) == (e.from_node, e.from_port))
            .expect("источник пина зафиксирован выше");
        graph.edges.push(SgEdge {
            from_node: sub_id,
            from_port: j as u32,
            to_node: e.to_node,
            to_port: e.to_port,
        });
    }
    graph.nodes.push(SgNode::new(
        sub_id,
        [cx, cy],
        SgNodeKind::Subgraph {
            sub: sub_id,
            name: name.to_string(),
            inputs: in_pins,
            outputs: out_pins,
        },
    ));
    graph.canonicalize();
    Ok(sub_id)
}

/// Развернуть одну запись в плоские списки (общий хвост collapse-наоборот,
/// dissolve и flatten): убирает ноду Subgraph, сшивает границу.
fn splice_record(nodes: &mut Vec<SgNode>, edges: &mut Vec<SgEdge>, rec: &SgSubgraph) {
    let Some(sub_idx) = nodes
        .iter()
        .position(|n| matches!(&n.kind, SgNodeKind::Subgraph { sub, .. } if *sub == rec.id))
    else {
        // Битая запись (ноды нет) — внутренности всё равно возвращаем.
        nodes.extend(rec.nodes.iter().cloned());
        edges.extend(rec.edges.iter().copied());
        return;
    };
    let sub_node = nodes.remove(sub_idx);
    let SgNodeKind::Subgraph { .. } = &sub_node.kind else {
        unreachable!("нода под запись — Subgraph");
    };
    let in_id = rec
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::SubIn { .. }))
        .map(|n| n.id);
    let out_id = rec
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::SubOut { .. }))
        .map(|n| n.id);
    // Внешние рёбра ноды-подграфа: порт → противоположный конец.
    let external_in: std::collections::BTreeMap<u32, (u64, u32)> = edges
        .iter()
        .filter(|e| e.to_node == sub_node.id)
        .map(|e| (e.to_port, (e.from_node, e.from_port)))
        .collect();
    let external_out: std::collections::BTreeMap<u32, (u64, u32)> = edges
        .iter()
        .filter(|e| e.from_node == sub_node.id)
        .map(|e| (e.from_port, (e.to_node, e.to_port)))
        .collect();
    edges.retain(|e| e.from_node != sub_node.id && e.to_node != sub_node.id);
    for e in &rec.edges {
        if Some(e.from_node) == in_id {
            // Вход подграфа → внутренний потребитель: снаружи или дефолт.
            if let Some(src) = external_in.get(&e.from_port) {
                edges.push(SgEdge {
                    from_node: src.0,
                    from_port: src.1,
                    to_node: e.to_node,
                    to_port: e.to_port,
                });
            }
            // Дефолт пина не переносится: внутренний потребитель держит
            // свой исходный дефолт (он никуда не переезжал при сворачивании).
            continue;
        }
        if Some(e.to_node) == out_id {
            // Внутренний источник → выход подграфа: наружу или в никуда.
            if let Some(dst) = external_out.get(&e.to_port) {
                edges.push(SgEdge {
                    from_node: e.from_node,
                    from_port: e.from_port,
                    to_node: dst.0,
                    to_port: dst.1,
                });
            }
            continue;
        }
        edges.push(*e);
    }
    nodes.extend(
        rec.nodes
            .iter()
            .filter(|n| !matches!(n.kind, SgNodeKind::SubIn { .. } | SgNodeKind::SubOut { .. }))
            .cloned(),
    );
}

/// Расформировать подграф: внутренности возвращаются в основной список,
/// запись и нода-подграф исчезают.
pub fn dissolve(graph: &mut ShaderGraph, sub_id: u64) -> Result<(), String> {
    let idx = graph
        .subgraphs
        .iter()
        .position(|r| r.id == sub_id)
        .ok_or_else(|| format!("запись подграфа {sub_id} не найдена"))?;
    let rec = graph.subgraphs.remove(idx);
    splice_record(&mut graph.nodes, &mut graph.edges, &rec);
    graph.canonicalize();
    Ok(())
}

/// Плоская копия графа: все записи развёрнуты, нод Subgraph нет. Кодоген
/// работает только с плоским графом; идемпотентно.
pub fn flatten(graph: &ShaderGraph) -> ShaderGraph {
    let mut g = graph.clone();
    if g.subgraphs.is_empty() {
        return g;
    }
    let records = std::mem::take(&mut g.subgraphs);
    let mut nodes = std::mem::take(&mut g.nodes);
    let mut edges = std::mem::take(&mut g.edges);
    for rec in &records {
        splice_record(&mut nodes, &mut edges, rec);
    }
    g.nodes = nodes;
    g.edges = edges;
    g.canonicalize();
    g
}

/// Максимальный id ноды по основному списку И всем записям (аллокация id
/// глобально уникальна — рёбра записей ссылаются в то же пространство).
pub fn max_node_id(graph: &ShaderGraph) -> u64 {
    graph
        .nodes
        .iter()
        .map(|n| n.id)
        .chain(
            graph
                .subgraphs
                .iter()
                .flat_map(|r| r.nodes.iter().map(|n| n.id)),
        )
        .max()
        .unwrap_or(0)
}

/// WGSL-имя типа выхода (узел, порт) — для пинов границы. Ширино-полиморфная
/// арифметика (Multiply и пр.) даёт доминирующую ширину входов; честно
/// скалярные (Dot/Length/Distance) остаются скалярами — их static-таблица
/// точна. Точность всё равно проверяет naga.
fn output_ty_of(graph: &ShaderGraph, node_id: u64, port: u32) -> String {
    let Some(node) = graph.nodes.iter().find(|n| n.id == node_id) else {
        return "f32".into();
    };
    let scalar = crate::shader_graph::SgType::Scalar;
    let ty = node
        .kind
        .outputs()
        .get(port as usize)
        .copied()
        .unwrap_or(scalar);
    if ty == scalar && width_polymorphic(&node.kind) {
        // Доминирующая ширина ФАКТИЧЕСКИХ входов: порт полиморфной ноды в
        // статической таблице — скаляр, ширинаKnown по рёбрам (один уровень
        // назад; глубже — точность всё равно проверяет naga).
        let mut w = 1;
        for e in &graph.edges {
            if e.to_node != node_id {
                continue;
            }
            let src = graph
                .nodes
                .iter()
                .find(|n| n.id == e.from_node)
                .map(|n| {
                    n.kind
                        .outputs()
                        .get(e.from_port as usize)
                        .copied()
                        .unwrap_or(scalar)
                })
                .unwrap_or(scalar);
            if !src.is_bool() {
                w = w.max(src.width());
            }
        }
        return crate::shader_graph::SgType::from_width(w)
            .wgsl_name()
            .to_string();
    }
    ty.wgsl_name().to_string()
}

/// Арифметика/функции, чей выход повторяет доминирующую ширину входов
/// (в отличие от Dot/Length/Distance — те всегда скаляр).
fn width_polymorphic(kind: &SgNodeKind) -> bool {
    matches!(
        kind,
        SgNodeKind::Add
            | SgNodeKind::Subtract
            | SgNodeKind::Multiply
            | SgNodeKind::Divide
            | SgNodeKind::Min
            | SgNodeKind::Max
            | SgNodeKind::Power
            | SgNodeKind::Lerp
            | SgNodeKind::SmoothStep
            | SgNodeKind::Remap
            | SgNodeKind::Clamp
            | SgNodeKind::Mod
            | SgNodeKind::Sqrt
            | SgNodeKind::Exp
            | SgNodeKind::Exp2
            | SgNodeKind::Log
            | SgNodeKind::Log2
            | SgNodeKind::InverseSqrt
            | SgNodeKind::Sign
            | SgNodeKind::Ceil
            | SgNodeKind::Round
            | SgNodeKind::Trunc
            | SgNodeKind::Atan
            | SgNodeKind::Atan2
            | SgNodeKind::Asin
            | SgNodeKind::Acos
            | SgNodeKind::Dpdx
            | SgNodeKind::Dpdy
            | SgNodeKind::Fwidth
            | SgNodeKind::OneMinus
            | SgNodeKind::Saturate
            | SgNodeKind::Abs
            | SgNodeKind::Fract
            | SgNodeKind::Floor
            | SgNodeKind::Sin
            | SgNodeKind::Cos
            | SgNodeKind::Tan
            | SgNodeKind::Normalize
            | SgNodeKind::Step
            | SgNodeKind::Reflect
            | SgNodeKind::Fresnel
    )
}

/// Вид ноды может быть свёрнут в подграф: не выход (корень графа), не
/// вершинная стадия, не уже подграф (вложение не поддержано), не заметка
/// (оформление холста, в записи нечего делать).
pub fn collapsible(kind: &SgNodeKind) -> bool {
    !is_output_kind(kind)
        && !matches!(
            kind,
            SgNodeKind::Subgraph { .. }
                | SgNodeKind::VertexOutput
                | SgNodeKind::FreeVertexOutput
                | SgNodeKind::StickyNote { .. }
        )
}

/// Выходные ноды — корни графа, в подграф не сворачиваются.
fn is_output_kind(kind: &SgNodeKind) -> bool {
    matches!(
        kind,
        SgNodeKind::SurfaceOutput
            | SgNodeKind::GlassOutput
            | SgNodeKind::PostOutput
            | SgNodeKind::ParticleOutput
            | SgNodeKind::ComputeOutput
            | SgNodeKind::FunctionOutput { .. }
            | SgNodeKind::FreeOutput { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader_graph::{fragment_source, SgEdge, SgKind, SgType, SG_VERSION};

    const MESH_WGSL: &str = include_str!("../../../../shaders/mesh.wgsl");

    fn n(id: u64, x: f32, y: f32, kind: SgNodeKind) -> SgNode {
        SgNode::new(id, [x, y], kind)
    }

    fn e(from_node: u64, from_port: u32, to_node: u64, to_port: u32) -> SgEdge {
        SgEdge {
            from_node,
            from_port,
            to_node,
            to_port,
        }
    }

    /// Демо-граф: альбедо = ObjectAlbedo × sin(uv.x), выход подключён.
    fn surface_graph() -> ShaderGraph {
        ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "подграф-демо".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 40.0, 40.0, SgNodeKind::ObjectAlbedo),
                n(2, 260.0, 40.0, SgNodeKind::Multiply),
                n(3, 40.0, 160.0, SgNodeKind::Uv),
                n(4, 200.0, 160.0, SgNodeKind::SplitVec2),
                n(5, 340.0, 160.0, SgNodeKind::Sin),
                n(9, 480.0, 40.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![
                e(1, 0, 2, 0), // альбедо → множитель
                e(3, 0, 4, 0), // uv → split
                e(4, 0, 5, 0), // uv.x → sin
                e(5, 0, 2, 1), // sin → множитель
                e(2, 0, 9, 0), // произведение → sg_albedo
            ],
            subgraphs: Vec::new(),
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
            post_stage: Default::default(),
            render_state: crate::shader_graph::SgRenderState::default(),
            probe: None,
        }
    }

    /// Инвариант SG10c: сворачивание прозрачно для кодогена — WGSL с
    /// подграфом (флэттен внутри кодогена) байт-в-байт равен исходному.
    #[test]
    fn collapse_codegen_equivalence() {
        let g0 = surface_graph();
        let src0 = fragment_source(MESH_WGSL, Some(&g0)).unwrap();

        // Сворачиваем математику (Uv/Split/Sin/Multiply): вход — альбедо,
        // выход — sg_albedo.
        let mut g1 = g0.clone();
        let sub = collapse(&mut g1, &[2, 3, 4, 5], "волны").expect("сворачивание");
        assert_eq!(g1.nodes.iter().filter(|n| n.id == sub).count(), 1);
        let SgNodeKind::Subgraph {
            inputs, outputs, ..
        } = &g1.nodes.iter().find(|n| n.id == sub).unwrap().kind
        else {
            panic!("нода-подграф");
        };
        assert_eq!(inputs.len(), 1, "вход: альбедо");
        assert_eq!(outputs.len(), 1, "выход: произведение");
        // Рёбра границы: альбедо → подграф, подграф → выход.
        assert!(g1
            .edges
            .iter()
            .any(|e| e.from_node == 1 && e.to_node == sub && e.to_port == 0));
        assert!(g1
            .edges
            .iter()
            .any(|e| e.from_node == sub && e.from_port == 0 && e.to_node == 9));

        // Кодоген графа С записью (флэттен внутри surface_block).
        let src1 = fragment_source(MESH_WGSL, Some(&g1)).unwrap();
        assert_eq!(src0, src1, "WGSL обязан совпасть байт-в-байт");
        crate::shader_graph::codegen::validate_wgsl(&src1).unwrap();

        // Явный flatten — тот же результат, идемпотентен.
        let flat = flatten(&g1);
        assert!(flat.subgraphs.is_empty());
        assert!(flat
            .nodes
            .iter()
            .all(|n| !matches!(n.kind, SgNodeKind::Subgraph { .. })));
        assert_eq!(fragment_source(MESH_WGSL, Some(&flat)).unwrap(), src0);
    }

    /// Расформировать — граф возвращается в исходное множество нод и рёбер.
    #[test]
    fn dissolve_restores_original() {
        let g0 = surface_graph();
        let mut g1 = g0.clone();
        let sub = collapse(&mut g1, &[2, 3, 4, 5], "волны").unwrap();
        dissolve(&mut g1, sub).expect("расформировать");
        let mut a = g0;
        a.canonicalize();
        let mut b = g1;
        b.canonicalize();
        assert_eq!(a.nodes.len(), b.nodes.len());
        assert_eq!(a.edges, b.edges, "рёбра совпадают канонически");
        for (x, y) in a.nodes.iter().zip(b.nodes.iter()) {
            assert_eq!(x.id, y.id);
            assert_eq!(format!("{:?}", x.kind), format!("{:?}", y.kind));
        }
    }

    /// Сериализация: запись подграфа ездит через .gsg туда и обратно.
    #[test]
    fn gsg_roundtrip_keeps_subgraphs() {
        let mut g = surface_graph();
        collapse(&mut g, &[3, 4, 5], "волны").expect("сворачивание");
        let text = g.to_gsg_string().expect("сериализация");
        let back = ShaderGraph::from_gsg_str(&text).expect("разбор");
        assert_eq!(back.subgraphs.len(), 1);
        assert_eq!(back.subgraphs[0].name, "волны");
        assert_eq!(back.subgraphs[0].nodes.len(), 5, "3 ноды + SubIn + SubOut");
        // И кодоген после раундтрипа не меняется.
        let src0 = fragment_source(MESH_WGSL, Some(&surface_graph())).unwrap();
        assert_eq!(fragment_source(MESH_WGSL, Some(&back)).unwrap(), src0);
    }

    /// Неподключённый вход подграфа: внутренний потребитель остаётся на
    /// своём дефолте, кодоген совпадает с графом без ребра.
    #[test]
    fn unconnected_boundary_input_keeps_inside_defaults() {
        let mut g0 = surface_graph();
        // Убираем ребро альбедо→множитель: вход подграфа не подключён.
        g0.edges.retain(|e| !(e.from_node == 1 && e.to_node == 2));
        let src0 = fragment_source(MESH_WGSL, Some(&g0)).unwrap();

        let mut g1 = g0.clone();
        collapse(&mut g1, &[2, 3, 4, 5], "волны").unwrap();
        let src1 = fragment_source(MESH_WGSL, Some(&g1)).unwrap();
        assert_eq!(src0, src1);
    }

    /// Отказы: пустое выделение, выходная нода, вложенный подграф.
    #[test]
    fn collapse_refusals() {
        let mut g = surface_graph();
        assert!(collapse(&mut g, &[], "x").is_err());
        assert!(
            collapse(&mut g, &[9], "x").is_err(),
            "выход не сворачивается"
        );
        let sub = collapse(&mut g, &[3, 4], "x").unwrap();
        assert!(collapse(&mut g, &[sub], "y").is_err(), "вложение запрещено");
    }

    /// Свободный граф: free_source тоже прозрачен к подграфам (флэттен
    /// внутри), WGSL совпадает и валиден naga.
    #[test]
    fn free_graph_codegen_equivalence() {
        let src_in = r#"
#import "common.wgsl"

@group(1) @binding(0) var g_albedo_ao: texture_2d<f32>;
@group(1) @binding(5) var linear_sampler: sampler;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let t = frame.params.x * 2.0;
    let tint = mix(vec3f(0.04), vec3f(in.uv, 0.5), frame.params.y);
    return vec4f(tint, 1.0);
}
"#;
        let (g0, _) =
            crate::shader_graph_universal::wgsl_to_free_graph(src_in, "фри").expect("импорт");
        let src0 = crate::shader_graph_universal::free_source(&g0, &[]).unwrap();

        // Сворачиваем всё, кроме входа и выхода (ids после лоузера — от 1).
        let ids: Vec<u64> = g0
            .nodes
            .iter()
            .filter(|n| {
                !matches!(
                    n.kind,
                    SgNodeKind::FreeIn { .. } | SgNodeKind::FreeOutput { .. }
                )
            })
            .map(|n| n.id)
            .collect();
        let mut g1 = g0.clone();
        collapse(&mut g1, &ids, "тело").expect("сворачивание");
        let src1 = crate::shader_graph_universal::free_source(&g1, &[]).unwrap();
        assert_eq!(src0, src1, "free_source с подграфом = исходный WGSL");
        crate::shader_graph::validate_wgsl(&src1).expect("модуль валиден naga");
    }

    /// Типы пинов границы берутся из типов источников.
    #[test]
    fn boundary_pin_types() {
        let mut g = surface_graph();
        collapse(&mut g, &[2, 5], "множ").unwrap();
        let sub = g
            .nodes
            .iter()
            .find(|n| matches!(n.kind, SgNodeKind::Subgraph { .. }))
            .unwrap();
        let SgNodeKind::Subgraph {
            inputs, outputs, ..
        } = &sub.kind
        else {
            unreachable!()
        };
        assert_eq!(inputs[0].ty, SgType::Vec3.wgsl_name(), "ObjectAlbedo vec3");
        assert_eq!(outputs[0].ty, SgType::Vec3.wgsl_name(), "Multiply vec3");
    }
}
