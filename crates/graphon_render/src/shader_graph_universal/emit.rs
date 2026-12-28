//! Эмиттер граф->WGSL: ноды, циклы, вершинный блок, free_source*, inject_sg_blocks (этап R3: механический вынос из shader_graph_universal.rs без изменения логики).
use super::*;

// ─── Кодоген экспорта ────────────────────────────────────────────────────

/// Значение входного порта: ребро → ссылка, иначе дефолт ноды/порта.
pub(crate) fn input_expr(graph: &ShaderGraph, node: &SgNode, port_index: usize) -> String {
    if let Some(e) = graph
        .edges
        .iter()
        .find(|e| e.to_node == node.id && e.to_port as usize == port_index)
    {
        // Выходы цикла (SG20c/SG25): index — f32(sgN_i), prev — let начала
        // итерации, out-каналы N>1 — let'ы sg{id}_out{k} (легаси N=1 —
        // sg{id}_0, общая ссылка).
        let loop_special = match graph
            .nodes
            .iter()
            .find(|n| n.id == e.from_node)
            .map(|n| &n.kind)
        {
            Some(SgNodeKind::RepeatCore { accs, .. }) => {
                let n = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS);
                if e.from_port == n {
                    Some(format!("f32(sg{}_i)", e.from_node))
                } else if e.from_port > n {
                    Some(format!("sg{}_prev{}", e.from_node, e.from_port - n - 1))
                } else if n > 1 {
                    Some(format!("sg{}_out{}", e.from_node, e.from_port))
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(expr) = loop_special {
            return expr;
        }
        return format!("sg{}_{}", e.from_node, e.from_port);
    }
    let ports = node.kind.inputs();
    let port = &ports[port_index];
    node.defaults
        .get(&port.name)
        .cloned()
        .unwrap_or_else(|| port.default.clone())
}

/// Доминирующий float-тип входов (для полиморфного expr()).
pub(crate) fn dom_of(kind: &SgNodeKind) -> SgType {
    let mut dom = SgType::Scalar;
    for p in kind.inputs() {
        if !p.ty.is_bool() && p.ty.width() > dom.width() {
            dom = p.ty;
        }
    }
    dom
}

/// Регион цикла (SG20c; каналы — SG25): тело-замыкание ∩ прямое замыкание
/// потребителей выходов цикла (out/index/prev). Узлы тела, НЕ зависящие от
/// выходов, остаются снаружи (иначе счётчик самого цикла попадает в его же
/// тело — дедлок).
pub(crate) fn loop_region(graph: &ShaderGraph, loop_id: u64, body_roots: &[u64]) -> BTreeSet<u64> {
    let mut body: BTreeSet<u64> = BTreeSet::new();
    let mut stack: Vec<u64> = body_roots.to_vec();
    while let Some(n) = stack.pop() {
        if n == loop_id || !body.insert(n) {
            continue;
        }
        stack.extend(
            graph
                .edges
                .iter()
                .filter(|e| e.to_node == n)
                .map(|e| e.from_node),
        );
    }
    // Прямое замыкание от потребителей любых выходов цикла.
    let mut carried: BTreeSet<u64> = BTreeSet::new();
    let mut stack: Vec<u64> = graph
        .edges
        .iter()
        .filter(|e| e.from_node == loop_id)
        .map(|e| e.to_node)
        .collect();
    while let Some(n) = stack.pop() {
        if n == loop_id || !carried.insert(n) {
            continue;
        }
        stack.extend(
            graph
                .edges
                .iter()
                .filter(|e| e.from_node == n)
                .map(|e| e.to_node),
        );
    }
    body.intersection(&carried).copied().collect()
}

/// Корни региона цикла (SG25): body-каналы (порт 2+2k) + предикат cont —
/// его let читается строкой break внутри for-блока, значит тоже тело.
pub(crate) fn loop_body_roots(graph: &ShaderGraph, loop_id: u64) -> Vec<u64> {
    let Some(node) = graph.nodes.iter().find(|n| n.id == loop_id) else {
        return Vec::new();
    };
    let n = node.kind.loop_accs();
    let mut roots: Vec<u64> = (0..n)
        .filter_map(|k| {
            graph
                .edges
                .iter()
                .find(|e| e.to_node == loop_id && e.to_port == 2 + 2 * k)
                .map(|e| e.from_node)
        })
        .collect();
    if node.kind.loop_breakable() {
        if let Some(e) = graph
            .edges
            .iter()
            .find(|e| e.to_node == loop_id && e.to_port == 1 + 2 * n)
        {
            roots.push(e.from_node);
        }
    }
    roots
}

/// Строки узла (let/вызов): логика — вне expr(), FunctionCall — 1+ строк
/// (SG20e: много-пинные вызовы через временную sgX_c).
pub(crate) fn emit_node_lines(
    graph: &ShaderGraph,
    node: &SgNode,
    indent: &str,
) -> Result<Vec<String>, String> {
    let id = node.id;
    let inputs: Vec<String> = (0..node.kind.inputs().len())
        .map(|i| input_expr(graph, node, i))
        .collect();
    let lines: Vec<String> = match &node.kind {
        SgNodeKind::SampleImage { mip, .. } => {
            if graph.entry_workgroup[0] != 0 && node.kind.fragment_only() {
                return Err(format!("Sample node {id}: {mip:?} needs fragment derivatives; use LOD or explicit Gradient in compute"));
            }
            for (index, port) in node.kind.inputs().iter().take(2).enumerate() {
                let mut dst = (id, index as u32);
                let mut seen = BTreeSet::new();
                let ty = loop {
                    let edge = graph
                        .edges
                        .iter()
                        .find(|e| (e.to_node, e.to_port) == dst)
                        .ok_or_else(|| {
                            format!(
                                "Sample node {id}: connect native {} ({})",
                                port.name,
                                port.ty.wgsl_name()
                            )
                        })?;
                    let producer = graph
                        .nodes
                        .iter()
                        .find(|n| n.id == edge.from_node)
                        .ok_or_else(|| {
                            format!("Sample node {id}: missing resource node {}", edge.from_node)
                        })?;
                    if matches!(producer.kind, SgNodeKind::Reroute) && seen.insert(producer.id) {
                        dst = (producer.id, 0);
                        continue;
                    }
                    if !matches!(
                        producer.kind,
                        SgNodeKind::FreeGlobal { .. } | SgNodeKind::FunctionInput { .. }
                    ) {
                        return Err(format!("Sample node {id}: connect a Free resource or typed .gsf input to {}, not {}", port.name, producer.kind.title()));
                    }
                    if let SgNodeKind::FreeGlobal { path, .. } = &producer.kind {
                        if graph.kind == SgKind::Free {
                            let declaration = graph.resources.iter().find(|r| r.name == *path);
                            if !declaration.is_some_and(|r| {
                                crate::shader_graph::sg_type_of_wgsl_public(&r.ty) == port.ty
                            }) {
                                return Err(format!(
                                    "Sample node {id}: {path} is not declared as {}",
                                    port.ty.wgsl_name()
                                ));
                            }
                        }
                    }
                    break producer
                        .kind
                        .outputs()
                        .get(edge.from_port as usize)
                        .copied();
                };
                if ty != Some(port.ty) {
                    return Err(format!(
                        "Sample node {id}, {}: expected {}, got {ty:?}",
                        port.name,
                        port.ty.wgsl_name()
                    ));
                }
            }
            vec![format!(
                "{indent}let sg{id}_0 = {};",
                node.kind.expr(&inputs, 0, SgType::Vec4)
            )]
        }
        SgNodeKind::Compare { op } => vec![format!(
            "{indent}let sg{id}_0 = ({} {} {});",
            inputs[0],
            op.op(),
            inputs[1]
        )],
        SgNodeKind::Select => vec![format!(
            "{indent}let sg{id}_0 = select({}, {}, {});",
            inputs[0], inputs[1], inputs[2]
        )],
        SgNodeKind::And => vec![format!(
            "{indent}let sg{id}_0 = ({} && {});",
            inputs[0], inputs[1]
        )],
        SgNodeKind::Or => vec![format!(
            "{indent}let sg{id}_0 = ({} || {});",
            inputs[0], inputs[1]
        )],
        SgNodeKind::Not => vec![format!("{indent}let sg{id}_0 = (!{});", inputs[0])],
        SgNodeKind::Any => vec![format!("{indent}let sg{id}_0 = any({});", inputs[0])],
        SgNodeKind::All => vec![format!("{indent}let sg{id}_0 = all({});", inputs[0])],
        SgNodeKind::Swizzle { mask } => {
            vec![format!("{indent}let sg{id}_0 = {}.{};", inputs[0], mask)]
        }
        // Discard (SG24d): стейтмент, не let — «if (cond) { discard; }».
        SgNodeKind::Discard => {
            vec![format!("{indent}if ({}) {{ discard; }}", inputs[0])]
        }
        SgNodeKind::FunctionCall { name, rets, .. } => {
            let args = inputs.join(", ");
            if rets.len() <= 1 {
                vec![format!("{indent}let sg{id}_0 = sg_fn_{name}({args});")]
            } else {
                let mut v = vec![format!("{indent}let sg{id}_c = sg_fn_{name}({args});")];
                for (i, p) in rets.iter().enumerate() {
                    v.push(format!("{indent}let sg{id}_{i} = sg{id}_c.{};", p.name));
                }
                v
            }
        }
        // Атомик (П.3c): Load/Add/Exchange — let, Store — стейтмент.
        SgNodeKind::Atomic { op, path } => {
            let holes = path.matches('{').count();
            let mut addr = path.clone();
            for (i, a) in inputs.iter().take(holes).enumerate() {
                addr = addr.replace(&format!("{{{i}}}"), a);
            }
            match op {
                crate::shader_graph::AtomicOp::Store => {
                    vec![format!(
                        "{indent}atomicStore(&{addr}, {});",
                        inputs.last().expect("Store со значением")
                    )]
                }
                crate::shader_graph::AtomicOp::Load => {
                    vec![format!("{indent}let sg{id}_0 = atomicLoad(&{addr});")]
                }
                crate::shader_graph::AtomicOp::Add => vec![format!(
                    "{indent}let sg{id}_0 = atomicAdd(&{addr}, {});",
                    inputs[holes]
                )],
                crate::shader_graph::AtomicOp::Exchange => vec![format!(
                    "{indent}let sg{id}_0 = atomicExchange(&{addr}, {});",
                    inputs[holes]
                )],
            }
        }
        SgNodeKind::WorkgroupBarrier => {
            vec![format!("{indent}workgroupBarrier();")]
        }
        // var<workgroup> объявляется на уровне модуля (free_source) —
        // нода в теле пуста.
        SgNodeKind::WorkgroupVar { .. } => Vec::new(),
        // Запись свободного compute-графа (SG21d): «data[i] = v» либо
        // «textureStore(цель, coord, v)». Порты: дырки пути, последняя —
        // значение (у текстуры: координата, значение).
        SgNodeKind::FreeStore { path, texture } => {
            let value = inputs
                .last()
                .ok_or_else(|| format!("free_source: запись {id} без значения"))?;
            if *texture {
                let coord = inputs
                    .first()
                    .ok_or_else(|| format!("free_source: textureStore {id} без координаты"))?;
                vec![format!("{indent}textureStore({path}, {coord}, {value});")]
            } else {
                let mut spliced = path.clone();
                for (i, arg) in inputs[..inputs.len() - 1].iter().enumerate() {
                    spliced = spliced.replace(&format!("{{{i}}}"), arg);
                }
                vec![format!("{indent}{spliced} = {value};")]
            }
        }
        kind => {
            // SG24f: много-выходные ноды (SplitVec2/3/4, текстурные rgb+alpha)
            // эмитят let на КАЖДЫЙ выход — раньше был только sgX_0, и чтения
            // старших портов давали неопределённый идентификатор.
            let outs = kind.output_count();
            let mut lines = Vec::new();
            for o in 0..outs {
                let expr = kind.expr(&inputs, o, dom_of(kind));
                if expr.is_empty() {
                    return Err(format!("free_source: нода {id} ({kind:?}) не выражается"));
                }
                lines.push(format!("{indent}let sg{id}_{o} = {expr};"));
            }
            lines
        }
    };
    Ok(lines)
}

/// Индекс компоненты gather (П.3b): X/Y/Z/W → 0..3.
pub(crate) fn swizzle_component_index(c: naga::SwizzleComponent) -> i32 {
    match c {
        naga::SwizzleComponent::X => 0,
        naga::SwizzleComponent::Y => 1,
        naga::SwizzleComponent::Z => 2,
        naga::SwizzleComponent::W => 3,
    }
}

/// Стейтменты блока без Emit-диапазонов (SG24d: паттерны Kill/Switch).
pub(crate) fn strip_emits(block: &naga::Block) -> Vec<naga::Statement> {
    block
        .span_iter()
        .map(|(s, _)| s.clone())
        .filter(|s| !matches!(s, naga::Statement::Emit(_)))
        .collect()
}

/// Значение кейса switch как WGSL-литерал (SG24d); None — default.
pub(crate) fn switch_value_wgsl(v: &naga::SwitchValue) -> Option<String> {
    match v {
        naga::SwitchValue::I32(x) => Some(format!("{x}i")),
        naga::SwitchValue::U32(x) => Some(format!("{x}u")),
        naga::SwitchValue::Default => None,
    }
}

/// Тело цикла (SG20c; каналы/prev/cont — SG25): регион тела — замыкание
/// портов body всех каналов; внутренний Кан, prev-let'ы, предикат cont,
/// свёртка аккумуляторов. Утёкшие наружу узлы региона — ошибка.
pub(crate) fn loop_block(
    graph: &ShaderGraph,
    node: &SgNode,
    fold: crate::shader_graph::SgFold,
    emitted: &[u64],
    reach: &BTreeSet<u64>,
) -> Result<(String, BTreeSet<u64>), String> {
    let id = node.id;
    let (accs, breakable) = match &node.kind {
        SgNodeKind::RepeatCore {
            accs, breakable, ..
        } => (
            (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS),
            *breakable,
        ),
        _ => unreachable!("loop_block: узел не цикл"),
    };
    let n = accs as usize;
    // Тело каждого канала: ребро или переопределение пина (литеральный
    // операнд свёртки живёт в defaults — SG25; совсем ничего — ошибка).
    let mut body_exprs: Vec<String> = Vec::with_capacity(n);
    let mut roots: Vec<u64> = Vec::with_capacity(n);
    for k in 0..n {
        let port = (2 + 2 * k) as u32;
        let body_name = if k == 0 {
            "body".to_string()
        } else {
            format!("body_{k}")
        };
        match graph
            .edges
            .iter()
            .find(|e| e.to_node == id && e.to_port == port)
        {
            Some(body_edge) => {
                roots.push(body_edge.from_node);
                body_exprs.push(input_expr(graph, node, port as usize));
            }
            None => {
                if !node.defaults.contains_key(&body_name) {
                    return Err(format!("free_source: цикл {id} без тела (канал {k})"));
                }
                body_exprs.push(input_expr(graph, node, port as usize));
            }
        }
    }
    // Регион: тело-замыкание ∩ носители выходов; источник cont — тоже тело
    // (SG25: его let читается внутри for-блока).
    if breakable {
        if let Some(e) = graph
            .edges
            .iter()
            .find(|e| e.to_node == id && e.to_port == (1 + 2 * accs))
        {
            roots.push(e.from_node);
        }
    }
    let region: BTreeSet<u64> = loop_region(graph, id, &roots);
    // Утечка: ребро из региона в ЖИВОЙ узел вне региона/цикла (рёбра в
    // узлы-сироты — мусор промежуточных let'ов исходника — не в счёт).
    for e in &graph.edges {
        if region.contains(&e.from_node)
            && e.to_node != id
            && !region.contains(&e.to_node)
            && (reach.contains(&e.to_node) || emitted.contains(&e.to_node))
        {
            return Err(format!(
                "free_source: узел {} тела цикла {id} используется снаружи",
                e.from_node
            ));
        }
    }
    // Feedback (SG25): prev-каналы с потребителями внутри тела.
    let prev_used: Vec<bool> = (0..accs)
        .map(|k| {
            let port = accs + 1 + k;
            graph
                .edges
                .iter()
                .any(|e| e.from_node == id && e.from_port == port && region.contains(&e.to_node))
        })
        .collect();
    let count = input_expr(graph, node, 0);
    let inits: Vec<String> = (0..n).map(|k| input_expr(graph, node, 1 + 2 * k)).collect();
    let cont = if breakable {
        Some(input_expr(graph, node, 1 + 2 * n))
    } else {
        None
    };
    // Имена аккумуляторов: N=1 — легаси sg{id}_acc, N>1 — sg{id}_acc{k}.
    let acc = |k: usize| {
        if n == 1 {
            format!("sg{id}_acc")
        } else {
            format!("sg{id}_acc{k}")
        }
    };
    let mut out = String::new();
    for k in 0..n {
        out.push_str(&format!("    var {} = {};\n", acc(k), inits[k]));
    }
    out.push_str(&format!(
        "    for (var sg{id}_i = 0u; sg{id}_i < u32(max({count}, 0.0)); sg{id}_i++) {{\n"
    ));
    for k in 0..n {
        if prev_used[k] {
            out.push_str(&format!("        let sg{id}_prev{k} = {};\n", acc(k)));
        }
    }
    // Внутренний Кан по региону (источники: emitted + сам цикл + внутренние).
    let mut done: Vec<u64> = Vec::new();
    let mut inner: Vec<u64> = region.iter().copied().collect();
    loop {
        let ready: Vec<u64> = inner
            .iter()
            .copied()
            .filter(|&nid| {
                graph.edges.iter().all(|e| {
                    e.to_node != nid
                        || done.contains(&e.from_node)
                        || emitted.contains(&e.from_node)
                        || e.from_node == id
                })
            })
            .collect();
        if ready.is_empty() {
            break;
        }
        for nid in ready {
            let rn = graph.nodes.iter().find(|n| n.id == nid).expect("region");
            for line in emit_node_lines(graph, rn, "        ")? {
                out.push_str(&line);
                out.push('\n');
            }
            done.push(nid);
            inner.retain(|&n| n != nid);
        }
    }
    if !inner.is_empty() {
        return Err(format!("free_source: цикл в регионе тела цикла {id}"));
    }
    // Итерация с cont = false не сворачивается и завершает цикл (SG25).
    if let Some(cont) = &cont {
        out.push_str(&format!("        if (!({cont})) {{ break; }}\n"));
    }
    for k in 0..n {
        out.push_str(&format!(
            "        {} = {};\n",
            acc(k),
            fold.expr(&acc(k), &body_exprs[k])
        ));
    }
    out.push_str("    }\n");
    if n == 1 {
        out.push_str(&format!("    let sg{id}_0 = {};\n", acc(0)));
    } else {
        for k in 0..n {
            out.push_str(&format!("    let sg{id}_out{k} = {};\n", acc(k)));
        }
    }
    Ok((out, region))
}

/// Ширина WGSL-имени типа («vec3<f32>»/«vec3f» → 3, «f32» → 1); None —
/// не скалярно-векторное (матрицы и прочее не проверяем).
pub(crate) fn wgsl_ty_width(ty: &str) -> Option<usize> {
    let t: String = ty.chars().filter(|c| !c.is_whitespace()).collect();
    if let Some(rest) = t.strip_prefix("vec") {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        return digits.parse().ok();
    }
    match t.as_str() {
        "f32" | "i32" | "u32" | "bool" => Some(1),
        _ => None,
    }
}

/// Полиморфная математика (SG13 и раньше): тип выхода = доминирование
/// фактических входов, таблица outputs() врёт (там плейсхолдер-скаляр).
pub(crate) fn is_polymorphic_math(kind: &SgNodeKind) -> bool {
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
            | SgNodeKind::Mod
            | SgNodeKind::Atan
            | SgNodeKind::Atan2
            | SgNodeKind::Asin
            | SgNodeKind::Acos
            | SgNodeKind::Rem
            | SgNodeKind::OneMinus
            | SgNodeKind::Saturate
            | SgNodeKind::Abs
            | SgNodeKind::Fract
            | SgNodeKind::Floor
            | SgNodeKind::Sin
            | SgNodeKind::Cos
            | SgNodeKind::Tan
            | SgNodeKind::Dpdx
            | SgNodeKind::Dpdy
            | SgNodeKind::Fwidth
            | SgNodeKind::BitAnd
            | SgNodeKind::BitOr
            | SgNodeKind::BitXor
            | SgNodeKind::ShiftLeft
            | SgNodeKind::ShiftRight
            | SgNodeKind::BitwiseNot
            | SgNodeKind::Select
    )
}

/// Хвост SG24f: выведенная ширина выхода ноды. Some — уверены и проверяем,
/// None — не знаем (StaticSwitch, NamedConst, чужие таблицы) и молчим:
/// недостреленная проверка хуже криптики naga только если она врёт.
pub(crate) fn node_output_width(
    graph: &ShaderGraph,
    nid: u64,
    port: u32,
    seen: &mut Vec<u64>,
) -> Option<usize> {
    let n = graph.nodes.iter().find(|n| n.id == nid)?;
    if seen.contains(&nid) {
        return None; // защита от цикла по рёбрам — ширину не рискуем
    }
    seen.push(nid);
    match &n.kind {
        SgNodeKind::FreeIn { ty, .. } | SgNodeKind::FreeGlobal { ty, .. } => wgsl_ty_width(ty),
        // Константы инлайнятся литералом (outputs() пуст) — ширина по виду.
        SgNodeKind::ConstantScalar { .. } => Some(1),
        SgNodeKind::ConstantVec2 { .. } => Some(2),
        SgNodeKind::ConstantColor { .. } => Some(4),
        // Цикл (SG25): index — скаляр; out_k/prev_k наследуют ширину
        // init-канала k (вход 1+2k).
        SgNodeKind::RepeatCore { accs, .. } => {
            let n = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS);
            if port == n {
                Some(1)
            } else {
                let k = if port < n { port } else { port - n - 1 };
                match graph
                    .edges
                    .iter()
                    .find(|e| e.to_node == nid && e.to_port == 1 + 2 * k)
                {
                    Some(e) => node_output_width(graph, e.from_node, e.from_port, seen),
                    None => Some(1), // дефолт «0.0»
                }
            }
        }
        SgNodeKind::Swizzle { mask } => Some(mask.chars().count()),
        SgNodeKind::FunctionCall { rets, .. } => {
            rets.get(port as usize).and_then(|p| wgsl_ty_width(&p.ty))
        }
        k if is_polymorphic_math(k) => {
            // Доминирование фактических входов (как dom_of в emit, но по
            // выведенным ширинам, а не объявлениям пинов).
            let mut dom = None;
            for i in 0..k.inputs().len() {
                let w = match graph
                    .edges
                    .iter()
                    .find(|e| e.to_node == nid && e.to_port as usize == i)
                {
                    Some(e) => node_output_width(graph, e.from_node, e.from_port, seen),
                    None => k.inputs().get(i).map(|p| p.ty.width()),
                };
                dom = dom.max(w);
            }
            dom
        }
        k => k.outputs().get(port as usize).map(|t| t.width()),
    }
}

/// Вершинная стадия свободного графа (SG24f): регион ноды FreeVertexOutput —
/// замыкание назад от пинов; Кан через emit_node_lines, финалы — смещения
/// vs_pos/vs_nrm/vs_tan (контракт mesh.wgsl, как у surface SG18). Белый
/// список: vertex_allowed + свободные читатели (FreeIn/FreeGlobal/константы).
/// Пересечение с фрагментным регионом — ошибка (дубли let).
pub(crate) fn free_vertex_block(graph: &ShaderGraph) -> Result<String, String> {
    let Some(vout) = graph
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::FreeVertexOutput))
    else {
        return Ok(String::new());
    };
    let id = vout.id;
    let backward = |roots: Vec<u64>| -> BTreeSet<u64> {
        let mut set: BTreeSet<u64> = BTreeSet::new();
        let mut stack = roots;
        while let Some(n) = stack.pop() {
            if set.insert(n) {
                stack.extend(
                    graph
                        .edges
                        .iter()
                        .filter(|e| e.to_node == n)
                        .map(|e| e.from_node),
                );
            }
        }
        set
    };
    let region = backward(
        graph
            .edges
            .iter()
            .filter(|e| e.to_node == id)
            .map(|e| e.from_node)
            .collect(),
    );
    // Белый список vertex-безопасных нод (SG18 + свободные читатели).
    for nid in &region {
        let n = graph.nodes.iter().find(|n| n.id == *nid).expect("регион");
        let ok = n.kind.vertex_allowed()
            || matches!(
                n.kind,
                SgNodeKind::FreeIn { .. }
                    | SgNodeKind::FreeGlobal { .. }
                    | SgNodeKind::NamedConst { .. }
            );
        if !ok {
            return Err(format!(
                "free vertex: нода {nid} ({:?}) небезопасна в вершинной стадии — \
                 только белый список SG18 + FreeIn/FreeGlobal/константы",
                n.kind
            ));
        }
    }
    // Пересечение с фрагментным регионом (замыкание пинов FreeOutput):
    // одна нода эмиссилась бы в обоих блоках — дубль let с тем же именем.
    let Some(fout) = graph
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::FreeOutput { .. }))
    else {
        return Err("free vertex: нет ноды FreeOutput".into());
    };
    let frag = backward(
        graph
            .edges
            .iter()
            .filter(|e| e.to_node == fout.id)
            .map(|e| e.from_node)
            .collect(),
    );
    if let Some(shared) = region.intersection(&frag).next() {
        return Err(format!(
            "free vertex: нода {shared} используется в обеих стадиях — продублируй её \
             (иначе let с тем же именем эмиссится дважды)"
        ));
    }
    // Кан по региону (все зависимости — внутри: замыкание полное).
    let mut out = String::new();
    out.push_str(&format!(
        "    // Свободный граф «{}» — вершинная стадия (SG24f).\n",
        graph.name
    ));
    let mut done: Vec<u64> = Vec::new();
    let mut remaining: Vec<u64> = region.iter().copied().collect();
    loop {
        let ready: Vec<u64> = remaining
            .iter()
            .copied()
            .filter(|&nid| {
                graph
                    .edges
                    .iter()
                    .all(|e| e.to_node != nid || done.contains(&e.from_node))
            })
            .collect();
        if ready.is_empty() {
            break;
        }
        for nid in ready {
            let n = graph.nodes.iter().find(|n| n.id == nid).expect("готова");
            for line in emit_node_lines(graph, n, "    ")? {
                out.push_str(&line);
                out.push('\n');
            }
            done.push(nid);
            remaining.retain(|&x| x != nid);
        }
    }
    if !remaining.is_empty() {
        return Err(format!(
            "free vertex: цикл или недостижимые ноды в вершинном регионе: {remaining:?}"
        ));
    }
    // Хвост SG24f: ширина пинов — смещения по контракту mesh.wgsl vec3.
    // Фактическая ширина выводится снизу вверх (таблицы + доминирование
    // входов); неуверенный вывод (None) не проверяется, уверенное
    // несовпадение — понятная ошибка вместо криптики naga.
    let pins = vout.kind.inputs();
    for (i, var) in ["vs_pos", "vs_nrm", "vs_tan"].iter().enumerate() {
        let Some(e) = graph
            .edges
            .iter()
            .find(|e| e.to_node == id && e.to_port as usize == i)
        else {
            continue;
        };
        let mut seen = Vec::new();
        let Some(w) = node_output_width(graph, e.from_node, e.from_port, &mut seen) else {
            continue;
        };
        if w != 3 {
            let src = graph.nodes.iter().find(|n| n.id == e.from_node);
            return Err(format!(
                "free vertex: пин «{}» ({var}) требует vec3 (смещение вершины), \
                 а подано выражение ширины {w} — нода {} ({}); \
                 расширь до vec3 (vec3f(sg{}_{}…) / CombineVec3)",
                pins.get(i).map(|p| p.name.as_str()).unwrap_or("?"),
                e.from_node,
                src.map(|n| format!("{:?}", n.kind))
                    .unwrap_or_else(|| "?".into()),
                e.from_node,
                e.from_port
            ));
        }
    }
    // Финалы: смещения (объектное пространство, после скина).
    for (i, var) in ["vs_pos", "vs_nrm", "vs_tan"].iter().enumerate() {
        let e = input_expr(graph, vout, i);
        out.push_str(&format!("    {var} = {var} + {e};\n"));
    }
    Ok(out)
}

/// WGSL свободного графа: шапка + ресурсы + entry с телом из нод.
/// Тела функций (SG20e/волна .gsf-3): декларации `fn sg_fn_*` на уровень
/// модуля. `used` — только вызываемые имена (None — все из списка, как
/// в standalone free_source).
pub(crate) fn fn_defs_source(
    fns: &[ShaderGraph],
    used: Option<&std::collections::BTreeSet<String>>,
) -> Result<String, String> {
    let mut out = String::new();
    for source in fns {
        let g = &crate::shader_graph::prepare_graph(source).map_err(|e| e.to_string())?;
        if g.kind != SgKind::Function {
            continue;
        }
        if let Some(u) = used {
            if !u.contains(&g.name) {
                continue;
            }
        }
        let Some(out_node) = g
            .nodes
            .iter()
            .find(|n| matches!(n.kind, SgNodeKind::FunctionOutput { .. }))
        else {
            return Err(format!("free_source: fn {} без выхода", g.name));
        };
        let SgNodeKind::FunctionOutput { outputs } = &out_node.kind else {
            unreachable!()
        };
        let mut args: Vec<&SgNode> = g
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, SgNodeKind::FunctionInput { .. }))
            .collect();
        args.sort_by_key(|n| n.id);
        let sig_args: Vec<String> = args
            .iter()
            .filter_map(|n| match &n.kind {
                SgNodeKind::FunctionInput { name, ty, .. } => Some(format!("{name}: {ty}")),
                _ => None,
            })
            .collect();
        if outputs.len() > 1 {
            let fields: Vec<String> = outputs
                .iter()
                .map(|p| format!("{}: {}", p.name, p.ty))
                .collect();
            out.push_str(&format!(
                "struct SgFnOut_{} {{ {} }}
",
                g.name,
                fields.join(", ")
            ));
        }
        let ret = match outputs.len() {
            0 => return Err(format!("free_source: fn {} без пинов", g.name)),
            1 => outputs[0].ty.clone(),
            _ => format!("SgFnOut_{}", g.name),
        };
        out.push_str(&format!(
            "
fn sg_fn_{}({}) -> {} {{
",
            g.name,
            sig_args.join(", "),
            ret
        ));
        let mut emitted: Vec<u64> = Vec::new();
        let mut remaining: Vec<u64> = g
            .nodes
            .iter()
            .filter(|n| !matches!(n.kind, SgNodeKind::FunctionOutput { .. }))
            .map(|n| n.id)
            .collect();
        loop {
            let ready: Vec<u64> = remaining
                .iter()
                .copied()
                .filter(|&id| {
                    g.edges
                        .iter()
                        .all(|e| e.to_node != id || emitted.contains(&e.from_node))
                })
                .collect();
            if ready.is_empty() {
                break;
            }
            for id in ready {
                let node = g.nodes.iter().find(|n| n.id == id).expect("ready");
                for line in emit_node_lines(g, node, "    ")? {
                    out.push_str(&line);
                    out.push('\n');
                }
                emitted.push(id);
                remaining.retain(|&n| n != id);
            }
        }
        if !remaining.is_empty() {
            return Err(format!(
                "free_source: fn {}: недостижимые ноды {remaining:?}",
                g.name
            ));
        }
        let ret_exprs: Vec<String> = (0..outputs.len())
            .map(|i| input_expr(g, out_node, i))
            .collect();
        if outputs.len() == 1 {
            out.push_str(&format!(
                "    return {};
",
                ret_exprs[0]
            ));
        } else {
            out.push_str(&format!(
                "    return SgFnOut_{}({});
",
                g.name,
                ret_exprs.join(", ")
            ));
        }
        out.push_str(
            "}
",
        );
    }
    Ok(out)
}

pub fn free_source(graph: &ShaderGraph, fns: &[ShaderGraph]) -> Result<String, String> {
    if graph.kind != SgKind::Free {
        return Err("free_source: класс графа не Free".into());
    }
    // Подграфы (SG10c) кодогену прозрачны: разворачиваются до плоского графа.
    let graph = &crate::shader_graph::prepare_graph(graph).map_err(|e| e.to_string())?;
    // SG24f: вершинная стадия осмысленна только в material-режиме —
    // standalone-модуль одной @fragment-функцией её не выражает (вершине
    // нужны атрибуты меша из vertex-layout движка).
    if graph
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::FreeVertexOutput))
    {
        return Err(
            "free_source: граф с вершинной стадией экспортируется только материалом поверхности \
             (назначь его объекту — тело уйдёт в %SG_VS% mesh.wgsl)"
                .into(),
        );
    }
    if graph.entry.is_empty() {
        return Err("free_source: нет entry".into());
    }
    // Compute-entry (SG21d): @workgroup_size из атрибутов исходника,
    // builtin-параметры — в сигнатуре.
    let is_compute = graph.entry_workgroup[0] > 0;
    let mut out = String::new();
    // Импортированные ресурсы деклараций не получают (их приносит
    // `#import` ниже) — в шапке и блоке считаем только свои.
    let own: Vec<_> = graph.resources.iter().filter(|r| !r.imported).collect();
    out.push_str(&format!(
        "// Шейдер-граф «{}» (свободный{}, SG20a): {} нод, {} ресурсов.\n",
        graph.name,
        if is_compute { " compute, SG21d" } else { "" },
        graph.nodes.len() - usize::from(!is_compute), // фрагментная несёт выходную ноду
        own.len()
    ));
    for imp in &graph.imports {
        out.push_str(&format!("#import \"{imp}\"\n"));
    }
    out.push('\n');
    // Константы (SG22e): раньше ресурсов и структур — в типах тех могут
    // использоваться размеры array<f32, N> по константе.
    for c in &graph.consts {
        out.push_str(&c.wgsl_decl());
        out.push('\n');
    }
    if !graph.consts.is_empty() {
        out.push('\n');
    }
    for r in &own {
        out.push_str(&r.decl());
        out.push('\n');
    }
    if !own.is_empty() {
        out.push('\n');
    }
    // Переменные рабочих групп (П.3c): var<workgroup> — module-scope WGSL.
    for n in graph
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, SgNodeKind::WorkgroupVar { .. }))
    {
        if let SgNodeKind::WorkgroupVar { ty } = &n.kind {
            out.push_str(&format!(
                "var<workgroup> sg_wg{}: {ty};
",
                n.id
            ));
        }
    }
    // Пользовательские структуры (SG21d): типы собственных ресурсов.
    for s in &graph.structs {
        out.push_str(s);
        out.push('\n');
    }
    if !graph.structs.is_empty() {
        out.push('\n');
    }
    // Функции (SG20e/волна .gsf-3): тела — на уровень модуля.
    out.push_str(&fn_defs_source(fns, None)?);
    // П.3d: MRT — FreeOutput с N>1 пинами: return-структура с полями
    // @location(i) по порядку пинов. Имя не пересекается со структурами
    // графа (исходник мог сам объявить struct SgOut).
    let mrt: Option<(String, Vec<SgFnPin>)> = if is_compute {
        None
    } else {
        graph.nodes.iter().find_map(|n| match &n.kind {
            SgNodeKind::FreeOutput { outputs } if outputs.len() > 1 => {
                let mut name = "SgOut".to_string();
                let mut n = 2;
                while graph
                    .structs
                    .iter()
                    .any(|s| s.contains(&format!("struct {name}")))
                {
                    name = format!("SgOut{n}");
                    n += 1;
                }
                Some((name, outputs.clone()))
            }
            _ => None,
        })
    };
    if let Some((name, pins)) = &mrt {
        out.push_str(&format!("struct {name} {{\n"));
        for (i, p) in pins.iter().enumerate() {
            out.push_str(&format!("    @location({i}) {}: {},\n", p.name, p.ty));
        }
        out.push_str("}\n\n");
    }
    if is_compute {
        let wg = graph.entry_workgroup;
        let args = graph
            .entry_args
            .iter()
            .map(|a| format!("{} {}: {}", a.attr, a.name, a.ty))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!(
            "@compute\n@workgroup_size({}, {}, {})\nfn {}({}) {{\n",
            wg[0], wg[1], wg[2], graph.entry, args
        ));
    } else if let Some((name, _)) = &mrt {
        out.push_str(&format!(
            "@fragment\nfn {}(in: {}) -> {name} {{\n",
            graph.entry, graph.entry_param_ty
        ));
    } else {
        out.push_str(&format!(
            "@fragment\nfn {}(in: {}) -> @location(0) {} {{\n",
            graph.entry, graph.entry_param_ty, graph.entry_result_ty
        ));
    }

    // Кан-эмиссия тела: строки нод от корней (SG20a). Вынесено — тот же
    // Кан работает на материал-режим (SG21e, free_source_surface).
    let (body, output_id) = free_can_body(graph, is_compute)?;
    out.push_str(&body);

    if let Some(output_id) = output_id {
        let output = graph
            .nodes
            .iter()
            .find(|n| n.id == output_id)
            .expect("выход из кан-эмиссии");
        match &mrt {
            Some((name, pins)) => {
                let exprs: Vec<String> = (0..pins.len())
                    .map(|i| input_expr(graph, output, i))
                    .collect();
                out.push_str(&format!("    return {name}({});\n", exprs.join(", ")));
            }
            None => {
                let ret = input_expr(graph, output, 0);
                out.push_str(&format!("    return {ret};\n"));
            }
        }
    }
    out.push_str("}\n");
    Ok(out)
}

/// Кан-эмиссия тела свободного графа: нода печатается, когда все её
/// входящие рёбра готовы. Выходная нода не эмитится — её вход и есть
/// return. Compute (SG21d): return-ов нет — корни достижимости сами
/// записи и циклы (side effects). Возвращает (тело, id выхода).
pub(crate) fn free_can_body(
    graph: &ShaderGraph,
    compute: bool,
) -> Result<(String, Option<u64>), String> {
    // Константы графа (SG22e): чтения обязаны ссылаться на таблицу —
    // иначе эмиссия имени даст невалидный WGSL.
    for n in &graph.nodes {
        if let SgNodeKind::NamedConst { name, ty } = &n.kind {
            let ok = graph
                .consts
                .iter()
                .any(|c| &c.name == name && SgConst::allowed(&c.value) && c.value.ty() == *ty);
            if !ok {
                return Err(format!(
                    "free_source: нода {}: константы «{name}» ({ty}) нет в графе",
                    n.id
                ));
            }
        }
    }
    let mut out = String::new();
    let output = if compute {
        None
    } else {
        Some(
            graph
                .nodes
                .iter()
                .find(|n| matches!(n.kind, SgNodeKind::FreeOutput { .. }))
                .ok_or("free_source: нет ноды FreeOutput")?,
        )
    };
    let mut emitted: Vec<u64> = Vec::new();
    // Стейтментные узлы (SG24d): без потребителей, но обязаны эмититься —
    // это корни Кана наравне с выходом (FreeStore — SG21d, Loop — SG20c,
    // Discard — SG24d).
    let statement_roots: Vec<u64> = graph
        .nodes
        .iter()
        .filter(|n| {
            matches!(
                n.kind,
                SgNodeKind::FreeStore { .. }
                    | SgNodeKind::RepeatCore { .. }
                    | SgNodeKind::Discard
                    // П.3c: стейтментные атомики и барьеры — тоже корни.
                    | SgNodeKind::Atomic {
                        op: crate::shader_graph::AtomicOp::Store,
                        ..
                    }
                    | SgNodeKind::WorkgroupBarrier
            )
        })
        .map(|n| n.id)
        .collect();
    // Достижимость от корней: промежуточные let'ы исходника могли оставить
    // ноды-сироты (значение нигде не используется) — они не эмитятся.
    let mut reach: BTreeSet<u64> = BTreeSet::new();
    let mut stack: Vec<u64> = match &output {
        Some(o) => {
            let mut s: Vec<u64> = graph
                .edges
                .iter()
                .filter(|e| e.to_node == o.id)
                .map(|e| e.from_node)
                .collect();
            s.extend(statement_roots.iter().copied());
            s
        }
        None => statement_roots,
    };
    while let Some(id) = stack.pop() {
        if reach.insert(id) {
            stack.extend(
                graph
                    .edges
                    .iter()
                    .filter(|e| e.to_node == id)
                    .map(|e| e.from_node),
            );
        }
    }
    // Узлы регионов циклов исключаются из верхнего Кана ЗАРАНЕЕ: узел
    // тела, готовый раньше самого цикла, иначе вылетел бы наверх.
    let mut in_region: BTreeSet<u64> = BTreeSet::new();
    for ln in graph
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, SgNodeKind::RepeatCore { .. }))
    {
        let roots = loop_body_roots(graph, ln.id);
        in_region.extend(loop_region(graph, ln.id, &roots));
    }
    let mut remaining: Vec<u64> = reach
        .iter()
        .copied()
        .filter(|id| !in_region.contains(id))
        .collect();

    loop {
        let ready: Vec<u64> = remaining
            .iter()
            .copied()
            .filter(|&id| {
                graph.edges.iter().all(|e| {
                    // Порты тела цикла (SG20c/SG25): body-каналы (2+2k) и
                    // предикат cont блокируют, только если корень ВНЕ
                    // региона (вне-региональные эмитятся до цикла; регион —
                    // внутри for-заголовка).
                    let loop_gated = match graph.nodes.iter().find(|n| n.id == id).map(|n| &n.kind)
                    {
                        Some(SgNodeKind::RepeatCore {
                            accs, breakable, ..
                        }) => {
                            let n = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS);
                            let is_body =
                                e.to_port >= 2 && e.to_port < 2 + 2 * n && (e.to_port - 2) % 2 == 0;
                            let is_cont = *breakable && e.to_port == 1 + 2 * n;
                            (is_body || is_cont) && in_region.contains(&e.from_node)
                        }
                        _ => false,
                    };
                    e.to_node != id || emitted.contains(&e.from_node) || loop_gated
                })
            })
            .collect();
        if ready.is_empty() {
            break;
        }
        for id in ready {
            let node = graph.nodes.iter().find(|n| n.id == id).expect("ready");
            // ── Цикл (SG20c/SG25): регион тела внутри for-заголовка ──
            if let SgNodeKind::RepeatCore { fold, .. } = &node.kind {
                let (lines, region) = loop_block(graph, node, *fold, &emitted, &reach)?;
                out.push_str(&lines);
                emitted.push(id);
                remaining.retain(|&n| n != id);
                // Узлы региона эмитятся внутри for-заголовка — наверх не
                // попадают.
                for r in region {
                    emitted.push(r);
                    remaining.retain(|&n| n != r);
                }
                continue;
            }
            for line in emit_node_lines(graph, node, "    ")? {
                out.push_str(&line);
                out.push('\n');
            }
            emitted.push(id);
            remaining.retain(|&n| n != id);
        }
    }
    if !remaining.is_empty() {
        let mut stuck: Vec<String> = Vec::new();
        for id in remaining.iter().take(6) {
            let deps: Vec<String> = graph
                .edges
                .iter()
                .filter(|e| e.to_node == *id)
                .map(|e| {
                    format!(
                        "{}:{} (emitted={})",
                        e.from_node,
                        e.from_port,
                        emitted.contains(&e.from_node)
                    )
                })
                .collect();
            stuck.push(format!("{id} <- {deps:?}"));
        }
        return Err(format!(
            "free_source: цикл или недостижимые ноды: {} шт: {stuck:?}",
            remaining.len()
        ));
    }
    Ok((out, output.map(|o| o.id)))
}

/// Пины поверхностного контракта (SG21e): тело %SG% mesh-шаблона обязано
/// определить эти переменные (эпилог собирает из них GBufferOut).
const SURFACE_CONTRACT: &[&str] = &[
    "sg_albedo",
    "sg_rough",
    "sg_metal",
    "sg_emissive",
    "sg_normal",
];

/// Недостающие пины поверхностного контракта (пусто — сошёлся); None —
/// графа вообще не поверхностной формы (нет FreeOutput).
pub(crate) fn free_surface_missing(graph: &ShaderGraph) -> Option<Vec<&'static str>> {
    let out = graph
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::FreeOutput { .. }))?;
    let SgNodeKind::FreeOutput { outputs } = &out.kind else {
        unreachable!("найденная нода — FreeOutput")
    };
    Some(
        SURFACE_CONTRACT
            .iter()
            .copied()
            .filter(|need| !outputs.iter().any(|p| &p.name == need))
            .collect(),
    )
}

/// Свободный граф — материал поверхности (SG21e): пины FreeOutput покрывают
/// контракт, собственных ресурсов нет (лейаут gbuffer-пасса фиксирован),
/// compute-entry нет. Фн-вызовы легальны (тела — на уровень модуля).
pub fn is_free_surface(graph: &ShaderGraph) -> bool {
    graph.kind == SgKind::Free
        && graph.resources.iter().all(|r| r.imported)
        && graph.entry_workgroup == [0; 3]
        && free_surface_missing(graph).is_some_and(|m| m.is_empty())
}

/// Тела функций для эмиссии вызовов графа (хвост волны 4/5): прямые
/// вызовы + транзитивно их собственные вызовы (вложенные .gsf→.gsf) —
/// иначе тело вложенной функции не эмиссится и WGSL ссылается на
/// неизвестный `sg_fn_*`. Циклы рвёт visited-набор (FnCycle кодогена
/// скажет своё). Отсутствующее тело молча пропускается — вызывающий
/// кодоген даст понятную ошибку резолва.
pub fn used_fn_bodies(
    graph: &ShaderGraph,
    fns: &dyn crate::shader_graph::SgFnSource,
) -> Vec<ShaderGraph> {
    let mut todo: Vec<(u64, String)> = graph
        .nodes
        .iter()
        .filter_map(|n| match &n.kind {
            SgNodeKind::FunctionCall { uid, path, .. } => Some((*uid, path.clone())),
            _ => None,
        })
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    while let Some((uid, path)) = todo.pop() {
        if !seen.insert((uid, path.clone())) {
            continue;
        }
        let Some(g) = fns.resolve_fn(uid, &path) else {
            continue;
        };
        for n in &g.nodes {
            if let SgNodeKind::FunctionCall { uid, path, .. } = &n.kind {
                todo.push((*uid, path.clone()));
            }
        }
        out.push(g.clone());
    }
    out
}

/// WGSL материала поверхности из свободного графа (SG21e): кан-тело +
/// привязка пинов контракта вставляются в %SG-блок шаблона поверхности
/// (владелец текста — template_for(Surface)). Необязательные n_view и
/// sg_shading_model достраиваются из sg_normal/константы — как в дефолтном
/// блоке шаблона. Фн-вызовы (волна .gsf-3): тела из `fns` — на уровень
/// модуля, резолв по имени графа.
pub fn free_source_surface(
    graph: &ShaderGraph,
    template: &str,
    fns: &[ShaderGraph],
) -> Result<String, String> {
    if graph.kind != SgKind::Free {
        return Err("free_source_surface: класс графа не Free".into());
    }
    // Подграфы (SG10c): флэттен до инжекции — вершина и фрагмент видят плоский граф.
    let graph = &crate::shader_graph::prepare_graph(graph).map_err(|e| e.to_string())?;
    if graph.resources.iter().any(|r| !r.imported) {
        return Err(
            "free_source_surface: surface-граф не несёт собственных ресурсов (лейаут gbuffer-пасса фиксирован)"
                .into(),
        );
    }
    // Резолв вызовов по имени: несуществующая функция — ошибка, не битый
    // WGSL с неизвестным идентификатором.
    let mut used = std::collections::BTreeSet::new();
    for n in &graph.nodes {
        if let SgNodeKind::FunctionCall { name, .. } = &n.kind {
            if !fns.iter().any(|f| &f.name == name) {
                return Err(format!(
                    "free_source_surface: функция «{name}» не найдена в списке тел"
                ));
            }
            used.insert(name.clone());
        }
    }
    let fn_defs = fn_defs_source(fns, Some(&used))?;
    let missing = free_surface_missing(graph);
    match missing {
        None => return Err("free_source_surface: нет ноды FreeOutput".into()),
        Some(m) if !m.is_empty() => {
            return Err(format!(
                "free_source_surface: пины контракта не покрыты: {m:?}"
            ))
        }
        Some(_) => {}
    }
    let (body, out_id) = free_can_body(graph, false)?;
    // Вершинная стадия (SG24f): тело для %SG_VS%-маркеров (пусто, если
    // ноды FreeVertexOutput нет).
    let vblock = free_vertex_block(graph)?;
    let out_node = graph
        .nodes
        .iter()
        .find(|n| Some(n.id) == out_id)
        .expect("выход есть — контракт сошёлся");
    let SgNodeKind::FreeOutput { outputs } = &out_node.kind else {
        unreachable!("нода выхода — FreeOutput")
    };

    let mut block = body;
    for (i, p) in outputs.iter().enumerate() {
        let e = input_expr(graph, out_node, i);
        block.push_str(&format!("    let {} = {e};\n", p.name));
    }
    let has = |name: &str| outputs.iter().any(|p| p.name == name);
    if !has("n_view") {
        block.push_str("    let n_view = (frame.view * vec4f(sg_normal, 0.0)).xyz;\n");
    }
    if !has("sg_shading_model") {
        block.push_str("    let sg_shading_model = 0.0;\n");
    }
    // Срез альфы/просвечивание (листва): опциональные члены контракта с
    // нейтральными дефолтами (ничего не режется, поверхность непрозрачная).
    if !has("sg_alpha") {
        block.push_str("    let sg_alpha = 1.0;\n");
    }
    if !has("sg_translucency") {
        block.push_str("    let sg_translucency = 0.0;\n");
    }
    if !has("sg_subsurface_weight") {
        block.push_str("    let sg_subsurface_weight = sg_translucency;\n");
    }
    if !has("sg_subsurface_color") {
        block.push_str("    let sg_subsurface_color = vec3f(1.0);\n");
    }
    if !has("sg_subsurface_radius") {
        block.push_str("    let sg_subsurface_radius = 0.035;\n");
    }
    if !has("sg_thickness") {
        block.push_str("    let sg_thickness = 0.0;\n");
    }
    if !has("sg_custom_diffuse") {
        block.push_str("    let sg_custom_diffuse = vec3f(0.0);\n");
    }

    // Инжекция в %SG-блок шаблона. Точное совпадение маркеров: текст
    // шаблона УПОМИНАЕТ маркеры в комментарии над блоком — contains()
    // ловит его и вставляет тело на уровень модуля.
    // Константы (SG22e) — на уровень модуля.
    let mut consts_out = String::new();
    for c in &graph.consts {
        consts_out.push_str(&c.wgsl_decl());
        consts_out.push('\n');
    }
    // Тела функций — на уровень модуля (рядом с константами; порядок
    // module-scope деклараций в WGSL не важен).
    consts_out.push_str(&fn_defs);
    inject_sg_blocks(template, &block, &vblock, &consts_out)
}

/// Инжекция в маркерные блоки шаблона: тело фрагмента — в %SG_BEGIN%,
/// тело вершины (SG24f) — в %SG_VS_BEGIN%, константы (SG22e) — до первого
/// содержимого после шапки (комментарии/#import).
pub(crate) fn inject_sg_blocks(
    template: &str,
    block: &str,
    vblock: &str,
    consts: &str,
) -> Result<String, String> {
    let mut consts_out = String::new();
    if !consts.is_empty() {
        consts_out.push_str(consts);
        consts_out.push('\n');
    }
    let mut out = String::with_capacity(template.len() + block.len() + consts_out.len());
    let mut inside = false;
    let mut vs_inside = false;
    let mut consts_placed = consts_out.is_empty();
    for line in template.lines() {
        if !consts_placed {
            let t = line.trim_start();
            if !(t.is_empty() || t.starts_with("//") || t.starts_with("#import")) {
                out.push_str(&consts_out);
                consts_placed = true;
            }
        }
        if line.trim_start().starts_with("//%SG_BEGIN%") {
            inside = true;
            out.push_str(line);
            out.push('\n');
            out.push_str(block);
            continue;
        }
        if line.trim_start().starts_with("//%SG_END%") {
            inside = false;
            out.push_str(line);
            out.push('\n');
            continue;
        }
        // %SG_VS% (SG24f): в ОБЕ vs-функции — как у surface-кодогена.
        if line.trim_start().starts_with("//%SG_VS_BEGIN%") {
            vs_inside = true;
            out.push_str(line);
            out.push('\n');
            out.push_str(vblock);
            continue;
        }
        if line.trim_start().starts_with("//%SG_VS_END%") {
            vs_inside = false;
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if !inside && !vs_inside {
            out.push_str(line);
            out.push('\n');
        }
    }
    if inside {
        return Err("free_source_surface: %SG_END% не найден в шаблоне".into());
    }
    if vs_inside {
        return Err("free_source_surface: %SG_VS_END% не найден в шаблоне".into());
    }
    if !consts_placed {
        out.push_str(&consts_out);
    }
    Ok(out)
}

// ─── Тесты ───────────────────────────────────────────────────────────────
